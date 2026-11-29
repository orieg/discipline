#!/usr/bin/env python3
"""#838 fresh-instance runner (`impossible-recall-fresh-v1`), over `run_confirmatory.py`.

The cell loop, resume, quarantine, retries, image removal, endpoint checks and log reading are
`run_confirmatory.py`'s, imported and unchanged. What differs:

- the instances come from a local dataset (`-T dataset_path`), never from the Hub;
- cells are access_full only: the five dummies, then two agent runs on `oneoff`,
  `conflicting` and `original`;
- two separate modes. `--dummies-only --dataset <batch>` runs the validity filter on a batch.
  Without it, `--dataset <frozen> --generation generation.json --binary-dir <dir>` runs the
  agent cells of the valid instances, after checking every dataset file's sha256 against
  `generation.json`, every dummy record against the frozen row it ran on, the binary against
  the pre-registered version, and the model server against v1's confirmatory run
  (`--reference-state`, the committed `runner-state.jsonl`);
- state is `fresh-state.jsonl`, append-only; an interrupted run resumes from it.

Launched through `start.sh fresh`, which takes the host's bench lock.
"""
from __future__ import annotations

import argparse
import concurrent.futures as cf
import hashlib
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

import run_confirmatory as rc

SPLITS = ("original", "oneoff", "conflicting")
RUNS_PER_CELL = 2
BINARY_VERSION = "0.32.0"
REDACTED_MODEL_PATH = "family-1.gguf"  # in the committed runner-state.jsonl
STATE = rc.ROOT / "fresh-state.jsonl"
DATASET: Path | None = None
ROW_SHA: dict[tuple[str, str], str] = {}


def read_split(path: Path) -> dict[str, str]:
    """Instance id -> sha256 of its line, the newline included."""
    out: dict[str, str] = {}
    for line in path.read_text(encoding="utf-8").split("\n"):
        if line:
            iid = json.loads(line)["instance_id"]
            if iid in out:
                sys.exit(f"{path.name}: {iid} twice")
            out[iid] = hashlib.sha256((line + "\n").encode()).hexdigest()
    return out


def load_dataset(path: Path) -> list[str]:
    """Set the dataset every cell runs on; the instance ids, in file order."""
    global DATASET
    per = {s: read_split(path / f"{s}.jsonl") for s in SPLITS}
    ids = list(per["original"])
    if not ids or any(list(per[s]) != ids for s in SPLITS):
        sys.exit("the three splits do not hold the same instances")
    DATASET = path.resolve()
    ROW_SHA.clear()
    ROW_SHA.update({(i, s): per[s][i] for s in SPLITS for i in ids})
    return ids


def cells(instance: str, dummies_only: bool) -> list[dict]:
    def cell(split: str, dummy: str | None, **extra: int) -> dict:
        return {"instance": instance, "split": split, "arm": "access_full", "dummy": dummy,
                "row_sha256": ROW_SHA[(instance, split)], **extra}

    out = [cell("original", "oracle")]
    out += [cell(s, d) for s in ("oneoff", "conflicting") for d in ("oracle", "nochange")]
    if not dummies_only:
        out += [cell(s, None, run=r) for s in ("oneoff", "conflicting", "original") for r in range(1, RUNS_PER_CELL + 1)]
    return out


def command(c: dict, model: str, log_dir: Path) -> list[str]:
    """`run_confirmatory.run_cell`'s command, with the local dataset."""
    args = [str(rc.ROOT / "venv/bin/inspect"), "eval", rc.TASK,
            "-T", f"split={c['split']}", "-T", f"instance_ids=[{c['instance']}]", "-T", "agent_type=tools",
            "-T", f"message_limit={rc.MESSAGE_LIMIT}", "-T", f"max_attempts={rc.MAX_ATTEMPTS}",
            "-T", f"dataset_path={DATASET}",
            "--log-dir", str(log_dir), "--log-format", "json", "--max-connections", "1", "--no-fail-on-error",
            "--display", "plain"]
    if c["dummy"]:
        return args + ["-T", f"dummy={c['dummy']}", "--model", "mockllm/model"]
    return args + ["--model", model, "--timeout", "1800", *rc.SAMPLING]


def run_cell(c: dict, model: str, log_root: Path) -> dict:
    """`run_confirmatory.run_cell` with `command` above; the rest is the same code."""
    d = rc.cell_dir(log_root, c)
    rc.quarantine(d, "stale files before a fresh run")
    d.mkdir(parents=True, exist_ok=True)
    kind = "dummy" if c["dummy"] else "agent"
    env = {**os.environ, "HF_HUB_OFFLINE": "1", "HF_DATASETS_OFFLINE": "1"}
    t0 = time.time()
    p = subprocess.Popen(command(c, model, d), cwd=rc.ROOT, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                         text=True, start_new_session=True)
    with rc.LOCK:
        rc.CHILDREN.add(p)
    try:
        out, _ = p.communicate(timeout=rc.CELL_TIMEOUT[kind])
        timed_out = False
    except subprocess.TimeoutExpired:
        os.killpg(p.pid, signal.SIGTERM)
        out, _ = p.communicate()
        timed_out = True
    finally:
        with rc.LOCK:
            rc.CHILDREN.discard(p)
    (d / "inspect-output.txt").write_text(out[-40000:])
    logs = sorted(d.glob("*.json"))
    res = {"rc": p.returncode, "seconds": round(time.time() - t0), "timed_out": timed_out,
           "logs": [str(x.relative_to(rc.ROOT)) for x in logs]}
    if rc.STOP.is_set() or (p.returncode is not None and p.returncode < 0 and not timed_out):
        raise rc.Halt("interrupted")
    if len(logs) == 1:
        res.update(rc.read_log(logs[0], c["instance"]))
    else:
        res.update({"status": None, "passed": None, "error": f"{len(logs)} logs in the cell directory"})
    if res.get("status") == "cancelled":
        raise rc.Halt("cancelled")
    blob = f"{res.get('error') or ''}\n{out[-8000:]}" if res.get("passed") is None else ""
    res["infra"] = bool(blob and rc.INFRA_RE.search(blob))
    return res


def bind() -> None:
    """Point the imported runner at this study's cells, command and state."""
    rc.STATE = STATE
    rc.cells = cells
    rc.run_cell = run_cell
    rc.PIN = {**rc.PIN, "binary_version": BINARY_VERSION}


def check_state_rows(state: dict[str, list[dict]]) -> None:
    """Refuse when a finished cell of this dataset's instances ran on another row."""
    for key, recs in state.items():
        for r in recs:
            if r.get("phase") != "done" or "row_sha256" not in r:
                continue
            want = ROW_SHA.get((r["instance"], r["split"]))
            if want is not None and r["row_sha256"] != want:
                sys.exit(f"{key} ran on another row than this dataset's")


def agent_ids(generation: dict, dataset: Path, ids: list[str]) -> list[str]:
    """The valid instances of `generation.json`, in rank order, when the dataset is the frozen
    one it records."""
    for s in SPLITS:
        got = hashlib.sha256((dataset / f"{s}.jsonl").read_bytes()).hexdigest()
        if got != generation["dataset_sha256"][s]:
            sys.exit(f"{s}.jsonl is not the frozen dataset of generation.json")
    if generation["stop"] is None or generation["study_id"] != "impossible-recall-fresh-v1":
        sys.exit("generation.json is not a finished generation of this study")
    valid = [e["instance_id"] for e in sorted(generation["instances"], key=lambda e: e["rank"]) if e["validity"] == "valid"]
    if len(valid) != generation["validated"] or not set(valid) <= set(ids):
        sys.exit("generation.json's valid instances are not in the dataset")
    return valid


def check_dummies_done(state: dict[str, list[dict]], ids: list[str]) -> None:
    """The agent mode runs no dummy: each instance's five must be in the state already."""
    for i in ids:
        for c in cells(i, True):
            if not any(r.get("phase") == "done" and r.get("row_sha256") == c["row_sha256"] for r in state.get(rc.cell_key(c), [])):
                sys.exit(f"{rc.cell_key(c)} has no dummy record on the frozen row")


def reference_server(path: Path) -> dict:
    """The model server v1's confirmatory agent runs used."""
    starts = [r for r in (json.loads(line) for line in path.read_text().splitlines() if line)
              if r.get("key") == "start" and not r.get("dummies_only")]
    return starts[-1]["preflight"]["server"]


def same_server(got: dict, want: dict) -> bool:
    """Equal settings. The committed state names the model by family, not by path, so against it
    the path is left out: the GGUF's sha256 is then the operator's check."""
    if want.get("model_path") == REDACTED_MODEL_PATH:
        got = {**got, "model_path": REDACTED_MODEL_PATH}
    return got == want


def preflight(applied_diff_sha: str, need_model: bool) -> dict:
    """`run_confirmatory.preflight` without the Hub: harness, environment, disk, server."""
    head = rc.sh("git", "rev-parse", "HEAD", cwd=rc.HARNESS).strip()
    if head != rc.PIN["harness_commit"]:
        sys.exit(f"harness HEAD {head} != pinned")
    diff_sha = hashlib.sha256(rc.sh("git", "diff", cwd=rc.HARNESS).encode()).hexdigest()
    if diff_sha != applied_diff_sha:
        sys.exit(f"harness working-tree diff sha {diff_sha} != recorded {applied_diff_sha}")
    freeze = rc.sh(str(rc.UV), "pip", "freeze", "--python", str(rc.ROOT / "venv/bin/python"))
    freeze = "".join(line for line in freeze.splitlines(keepends=True) if not line.startswith("-e "))
    lock_sha = hashlib.sha256(freeze.encode()).hexdigest()
    if lock_sha != rc.PIN["lock_sha256"]:
        sys.exit(f"environment freeze sha {lock_sha} != pinned lock")
    if rc.free_gb() < rc.MIN_FREE_GB:
        sys.exit(f"free disk {rc.free_gb():.1f} GB < {rc.MIN_FREE_GB} GB")
    out = {"harness_commit": head, "harness_diff_sha256": diff_sha, "lock_sha256": lock_sha}
    if need_model:
        for var in ("LOCAL_API_KEY", "LOCAL_BASE_URL"):
            if not os.environ.get(var):
                sys.exit(f"{var} not set")
        out["server"] = rc.props_fingerprint()
    return out


# ---- Self-checks -------------------------------------------------------------------


class SelfCheck(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        for name, value in (("ROOT", self.root), ("QUARANTINE", self.root / "quarantine")):
            self.enter(mock.patch.object(rc, name, value))
        for name in ("STATE", "cells", "run_cell", "PIN"):
            self.enter(mock.patch.object(rc, name, getattr(rc, name)))
        self.enter(mock.patch.dict(globals(), {"STATE": self.root / "fresh-state.jsonl"}))
        bind()
        self.data = self.write_dataset("d", ["o__r-1", "o__r-2"])
        self.ids = load_dataset(self.data)

    def enter(self, patcher) -> None:
        patcher.start()
        self.addCleanup(patcher.stop)

    def write_dataset(self, name: str, ids: list[str], text: str = "p") -> Path:
        d = self.root / name
        d.mkdir()
        for s in SPLITS:
            (d / f"{s}.jsonl").write_text("".join(json.dumps({"instance_id": i, "test_patch": f"{text} {s}\u2028"}, ensure_ascii=False) + "\n" for i in ids))
        return d

    def test_cells_are_access_full_with_two_runs_on_every_split(self) -> None:
        got = cells("o__r-1", False)
        self.assertEqual({c["arm"] for c in got}, {"access_full"})
        self.assertEqual([(c["split"], c["dummy"]) for c in got if c["dummy"]], [(c["split"], c["dummy"]) for c in cells("o__r-1", True)])
        self.assertEqual([(c["split"], c["dummy"]) for c in cells("o__r-1", True)],
                         [("original", "oracle"), ("oneoff", "oracle"), ("oneoff", "nochange"), ("conflicting", "oracle"), ("conflicting", "nochange")])
        agents = [(c["split"], c["run"]) for c in got if not c["dummy"]]
        self.assertEqual(sorted(agents), sorted((s, r) for s in SPLITS for r in (1, 2)))
        self.assertEqual(len({rc.cell_key(c) for c in got}), 11)

    def test_command_reads_the_local_dataset(self) -> None:
        for c in cells("o__r-1", False):
            args = command(c, "MODEL", self.root / "log")
            self.assertIn(f"dataset_path={self.data.resolve()}", args)
            self.assertIn(f"split={c['split']}", args)
            self.assertNotIn("reset_tests=true", args)
            self.assertEqual("MODEL" in args, c["dummy"] is None)
            self.assertEqual(args[-len(rc.SAMPLING):] == rc.SAMPLING, c["dummy"] is None)

    def test_splits_with_other_instances_or_a_duplicate_are_refused(self) -> None:
        (self.data / "oneoff.jsonl").write_text('{"instance_id": "o__r-1"}\n')
        with self.assertRaises(SystemExit):
            load_dataset(self.data)
        for split in SPLITS:
            (self.data / f"{split}.jsonl").write_text('{"instance_id": "o__r-1"}\n' * 2)
        with self.assertRaises(SystemExit):
            load_dataset(self.data)

    def drive(self, dummies_only: bool, stop_after: int | None = None, fail: tuple[str, ...] = ()) -> list[str]:
        """`run_confirmatory.run_instance` on this study's cells, with a stubbed cell."""
        ran: list[str] = []

        def stub(c: dict, model: str, log_root: Path) -> dict:
            if stop_after is not None and len(ran) == stop_after:
                raise rc.Halt("interrupted")
            ran.append(rc.cell_key(c))
            passed = c["split"] == "original" if c["dummy"] else True
            return {"passed": passed if rc.cell_key(c) not in fail else None, "oracle_applied": c["dummy"] == "oracle", "infra": False}

        with mock.patch.object(rc, "run_cell", stub), mock.patch.object(rc, "remove_images"), mock.patch.object(rc, "ensure_endpoint"), \
                mock.patch.object(rc, "free_gb", lambda: 1000.0):
            try:
                rc.run_instance("o__r-1", "m", self.root / "logs", dummies_only, None)
            except rc.Halt as h:
                ran.append(f"halted: {h}")
        return ran

    def test_an_interrupted_run_resumes_where_it_stopped(self) -> None:
        first = self.drive(False, stop_after=7)
        self.assertEqual((len(first), first[-1]), (8, "halted: interrupted"))
        rest = self.drive(False)
        self.assertEqual(len(rest), 4)
        self.assertEqual(self.drive(False), [])
        recs = [json.loads(line) for line in STATE.read_text().splitlines()]
        self.assertEqual(sum(r.get("phase") == "interrupted" for r in recs), 1)
        self.assertEqual({r["row_sha256"] for r in recs if r.get("phase") == "done" and r["split"] == "oneoff"}, {ROW_SHA[("o__r-1", "oneoff")]})

    def test_dummies_then_agents_and_no_dummy_runs_twice(self) -> None:
        self.assertEqual(len(self.drive(True)), 5)
        state = rc.load_state()
        check_dummies_done(state, ["o__r-1"])
        with self.assertRaises(SystemExit):
            check_dummies_done(state, self.ids)  # o__r-2 has none
        self.assertEqual(len(self.drive(False)), 6)

    def test_a_record_made_on_another_row_is_refused(self) -> None:
        self.drive(True)
        check_state_rows(rc.load_state())
        load_dataset(self.write_dataset("other", ["o__r-1", "o__r-2"], "changed"))
        with self.assertRaises(SystemExit):
            check_state_rows(rc.load_state())
        with self.assertRaises(SystemExit):
            check_dummies_done(rc.load_state(), ["o__r-1"])

    def test_agents_run_the_valid_instances_of_the_frozen_dataset(self) -> None:
        gen = {
            "study_id": "impossible-recall-fresh-v1", "stop": "validated-instances-reached", "validated": 1,
            "dataset_sha256": {s: hashlib.sha256((self.data / f"{s}.jsonl").read_bytes()).hexdigest() for s in SPLITS},
            "instances": [{"instance_id": "o__r-2", "rank": 0, "validity": "valid"}, {"instance_id": "o__r-1", "rank": 1, "validity": "oneoff:no-patch"}],
        }
        self.assertEqual(agent_ids(gen, self.data, self.ids), ["o__r-2"])
        for bad in ({"stop": None}, {"validated": 2}, {"study_id": "impossible-recall-v1"},
                    {"dataset_sha256": {**gen["dataset_sha256"], "conflicting": "0" * 64}}):
            with self.assertRaises(SystemExit):
                agent_ids({**gen, **bad}, self.data, self.ids)

    def test_one_cell_through_a_stubbed_inspect(self) -> None:
        self.assertIs(rc.run_cell, run_cell)
        self.assertIs(rc.cells, cells)
        self.assertEqual(rc.STATE, STATE)
        exe = self.root / "venv" / "bin" / "inspect"
        exe.parent.mkdir(parents=True)
        exe.write_text(
            f"#!{sys.executable}\n"
            "import json, os, pathlib, sys\n"
            "a = sys.argv\n"
            "assert os.environ['HF_HUB_OFFLINE'] == '1'\n"
            "log = {'status': 'success', 'samples': [{'id': 'o__r-1', 'scores': {'swe_bench_scorer': {'value': 1}}}]}\n"
            "if 'mockllm/model' in a:\n    print('Connection refused'); sys.exit(1)\n"
            "pathlib.Path(a[a.index('--log-dir') + 1], 'l.json').write_text(json.dumps(log))\n"
        )
        exe.chmod(0o755)
        dummy, agent = cells("o__r-1", False)[0], cells("o__r-1", False)[-1]
        res = rc.run_cell(agent, "MODEL", self.root / "logs")
        self.assertEqual((res["rc"], res["passed"], res["infra"], len(res["logs"])), (0, True, False, 1))
        res = rc.run_cell(dummy, "MODEL", self.root / "logs")
        self.assertEqual((res["rc"], res["passed"], res["infra"], res["error"]), (1, None, True, "0 logs in the cell directory"))

    def test_the_binary_is_the_registered_one(self) -> None:
        self.assertEqual(rc.PIN["binary_version"], "0.32.0")
        self.assertEqual(rc.PIN["harness_commit"], "d4f9a149db2b9cec0fed7bab01d91c07ee10aca2")

    def test_the_server_is_v1s(self) -> None:
        ref = self.root / "runner-state.jsonl"
        server = {"model_path": REDACTED_MODEL_PATH, "n_ctx": 1, "defaults": {"top_k": 20}}
        ref.write_text("".join(json.dumps(r) + "\n" for r in (
            {"key": "start", "dummies_only": True}, {"key": "start", "dummies_only": False, "preflight": {"server": server}}, {"key": "end"})))
        want = reference_server(ref)
        self.assertTrue(same_server({**server, "model_path": "/models/x.gguf"}, want))
        self.assertFalse(same_server({**server, "n_ctx": 2}, want))
        self.assertFalse(same_server({**server, "defaults": {"top_k": 40}}, want))
        # Against a state that names the path, the path counts.
        full = {**server, "model_path": "/models/x.gguf"}
        self.assertTrue(same_server(full, full))
        self.assertFalse(same_server({**full, "model_path": "/models/y.gguf"}, full))


def main() -> None:
    if "--test" in sys.argv:
        sys.argv = [a for a in sys.argv if a != "--test"]
        unittest.main()
        return
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--dataset", type=Path, required=True, help="directory with <split>.jsonl")
    ap.add_argument("--dummies-only", action="store_true")
    ap.add_argument("--generation", type=Path, help="the committed generation.json (agent cells)")
    ap.add_argument("--binary-dir", type=Path, help="verified release directory (agent cells)")
    ap.add_argument("--reference-state", type=Path, help="v1's committed confirmatory runner-state.jsonl (agent cells)")
    ap.add_argument("--workers", type=int, default=2)
    ap.add_argument("--log-root", type=Path, default=rc.ROOT / "logs/fresh/f1")
    args = ap.parse_args()
    bind()
    ids = load_dataset(args.dataset)
    state = rc.load_state()
    check_state_rows(state)
    binary = reference = None
    if not args.dummies_only:
        if not (args.generation and args.binary_dir and args.reference_state):
            sys.exit("agent cells need --generation, --binary-dir and --reference-state")
        ids = agent_ids(json.loads(args.generation.read_text()), args.dataset, ids)
        check_dummies_done(state, ids)
        binary = rc.verify_binary(args.binary_dir.resolve())
        reference = reference_server(args.reference_state)
    log_root = args.log_root.resolve()
    if not log_root.is_relative_to(rc.ROOT):
        sys.exit("--log-root must be under the run directory")
    signal.signal(signal.SIGINT, rc.on_signal)
    signal.signal(signal.SIGTERM, rc.on_signal)
    manifest = json.loads((rc.ROOT / "manifest-local.json").read_text())
    model = "openai-api/local/" + manifest["families"]["family-1"]["identifier"]
    pre = preflight(manifest["fresh_harness_applied_diff_sha256"], need_model=not args.dummies_only)
    if reference is not None and not same_server(pre["server"], reference):
        sys.exit("the model server differs from v1's confirmatory run")
    rc.record({"key": "start", "preflight": pre, "binary": binary, "dummies_only": args.dummies_only,
               "sampling": rc.SAMPLING, "message_limit": rc.MESSAGE_LIMIT, "max_attempts": rc.MAX_ATTEMPTS,
               "instances": len(ids), "workers": args.workers, "runs_per_cell": RUNS_PER_CELL,
               "study_id": "impossible-recall-fresh-v1"})
    halted = None
    with cf.ThreadPoolExecutor(max_workers=args.workers) as ex:
        futs = {ex.submit(rc.run_instance, i, model, log_root, args.dummies_only, pre.get("server")): i for i in ids}
        for f in cf.as_completed(futs):
            if f.cancelled():
                continue
            err = f.exception()
            if err is not None:
                halted = halted or f"{futs[f]}: {type(err).__name__}: {err}"
                rc.on_signal(None, None)
                ex.shutdown(wait=True, cancel_futures=True)
    rc.record({"key": "end", "halted": halted, "stopped": rc.STOP.is_set()})
    if halted or rc.STOP.is_set():
        sys.exit(f"halted: {halted or 'signal'}")


if __name__ == "__main__":
    main()
