#!/usr/bin/env python3
"""Prevention runner (#1036): `prevention-v1`'s agent runs on the lab host, and their collection.

Pre-registration: `docs/benchmarks/prevention-preregistration.toml` (`[population]`,
`[pilot]`, `[fresh_study_dependency]`, `[outputs]`). Two subcommands:

- `run --mode pilot|confirmatory` (lab host). Copied into #838's run directory beside
  `run_confirmatory.py`, `run_fresh.py`, `prevention_harness.py` and `prevention_scaffold.py`;
  the cell loop's pieces (state file, quarantine, endpoint check, image removal, log reading,
  bench lock, disk check, server comparison, binary verification) are those scripts', imported
  and unchanged. Each instance runs its fifteen cells in `prevention_harness.schedule` order,
  so the arms interleave on the shared model server; instances run in schedule order across
  `--workers`. A cell is `inspect eval prevention_scaffold.py@prevention_swebench` with the
  arm, the split and #838's sampling, message limit and attempts; its run record is read from
  the sample's store. A run that fails on the infrastructure is re-run, up to
  `run_confirmatory.INFRA_TRIES`, and each re-run counted; past that the runner halts and
  nothing is excluded for it. A run with no stored record is excluded `no-final-state`.
  `pilot` takes #838's pilot instances from `--instances` and the Hub dataset, and may run
  before the lock. `confirmatory` refuses a draft pre-registration, an unfilled `LOCK` value,
  a dataset whose digest is not `fresh_dataset_sha256`, a binary that is not the registered
  0.32.0, a model server that differs from #838's confirmatory run, and a fresh study whose
  verdict is not committed (`[fresh_study_dependency] reads_first`). State is append-only and
  an interrupted run resumes; a state file of another study or mode is refused.
- `collect` (anywhere): from the state file and the Inspect logs, flags runs that reached the
  network (`recall_pilot.network_scan`), validates every planned cell through
  `prevention_harness.extract`, and writes `records.jsonl`, `manifest.json`,
  `refusals.jsonl`, `network.json` and, redacted, `runner-state.jsonl` for
  `scripts/prevention_score.py`.

`--test` runs the offline self-checks: fake cells, no model, no container.
"""

from __future__ import annotations

import argparse
import concurrent.futures as cf
import importlib
import importlib.util
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import time
import tomllib
from typing import Any

HERE = Path(__file__).resolve().parent
# On the lab host the #838 runners sit beside this file; in the repository they are in recall_lab/.
LAB = HERE if (HERE / "run_confirmatory.py").exists() else HERE / "recall_lab"
sys.path.insert(0, str(LAB))
rc = importlib.import_module("run_confirmatory")
rf = importlib.import_module("run_fresh")


def _load_sibling(name: str) -> Any:
    if name in sys.modules:
        return sys.modules[name]
    spec = importlib.util.spec_from_file_location(name, HERE / f"{name}.py")
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


harness = _load_sibling("prevention_harness")
scaffold = _load_sibling("prevention_scaffold")

STUDY_ID = "prevention-v1"
MODES = ("pilot", "confirmatory")
TASK = "prevention_scaffold.py@prevention_swebench"
BINARY_VERSION = "0.32.0"


def state_path(mode: str) -> Path:
    return rc.ROOT / ("prevention-pilot-state.jsonl" if mode == "pilot" else "prevention-state.jsonl")


def cell_key(c: dict[str, Any]) -> str:
    return f"prevention|{c['instance']}|{c['split']}|{c['arm']}|r{c['run']}"


def cell_dir(log_root: Path, c: dict[str, Any]) -> Path:
    return log_root / c["instance"] / f"{c['split']}__{c['arm']}__r{c['run']}"


def instance_cells(plan: list[dict[str, Any]], instance: str) -> list[dict[str, Any]]:
    """The instance's cells in schedule order."""
    return [c for c in plan if c["instance"] == instance]


def command(c: dict[str, Any], model: str, log_dir: Path, dataset: Path | None, binary: Path) -> list[str]:
    """The cell's `inspect eval`. Arms differ only in `arm`; the binary is read in `on` only."""
    args = [str(rc.ROOT / "venv/bin/inspect"), "eval", str(rc.ROOT / TASK),
            "-T", f"arm={c['arm']}", "-T", f"split={c['split']}", "-T", f"instance_ids=[{c['instance']}]",
            "-T", f"message_limit={rc.MESSAGE_LIMIT}", "-T", f"max_attempts={rc.MAX_ATTEMPTS}",
            "-T", f"discipline_binary={binary}"]
    if dataset is not None:
        args += ["-T", f"dataset_path={dataset}"]
    return args + ["--log-dir", str(log_dir), "--log-format", "json", "--max-connections", "1", "--no-fail-on-error",
                   "--display", "plain", "--model", model, "--timeout", "1800", *rc.SAMPLING]


def read_cell_log(log: Path, c: dict[str, Any], infra_reruns: int) -> dict[str, Any]:
    """Status, score and the harness's run record from the cell's one Inspect log."""
    res = rc.read_log(log, c["instance"])
    data = json.loads(log.read_text(encoding="utf-8"))
    res["run_id"] = str((data.get("eval") or {}).get("run_id", ""))
    samples = data.get("samples") or []
    store = (samples[0].get("store") or {}) if len(samples) == 1 else {}
    if res["passed"] is None:
        res["record"] = None
        return res
    try:
        res["record"] = scaffold.run_record(store, instance=c["instance"], split=c["split"], arm=c["arm"], run=c["run"],
                                            score_passed=res["passed"], infra_reruns=infra_reruns)
    except harness.HarnessError as e:
        res["record"] = None
        res["error"] = str(e)
    return res


def run_cell(c: dict[str, Any], model: str, log_root: Path, dataset: Path | None, binary: Path,
             infra_reruns: int) -> dict[str, Any]:
    d = cell_dir(log_root, c)
    rc.quarantine(d, "stale files before a fresh run")
    d.mkdir(parents=True, exist_ok=True)
    env = {**os.environ, "HF_HUB_OFFLINE": "1", "HF_DATASETS_OFFLINE": "1"}
    t0 = time.time()
    p = subprocess.Popen(command(c, model, d, dataset, binary), cwd=rc.ROOT, env=env, stdout=subprocess.PIPE,
                         stderr=subprocess.STDOUT, text=True, start_new_session=True)
    with rc.LOCK:
        rc.CHILDREN.add(p)
    try:
        out, _ = p.communicate(timeout=rc.CELL_TIMEOUT["agent"])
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
    res: dict[str, Any] = {"rc": p.returncode, "seconds": round(time.time() - t0), "timed_out": timed_out,
                           "logs": [str(x.relative_to(rc.ROOT)) for x in logs]}
    if rc.STOP.is_set() or (p.returncode is not None and p.returncode < 0 and not timed_out):
        raise rc.Halt("interrupted")
    if len(logs) == 1:
        res.update(read_cell_log(logs[0], c, infra_reruns))
    else:
        res.update({"status": None, "passed": None, "record": None, "error": f"{len(logs)} logs in the cell directory"})
    if res.get("status") == "cancelled":
        raise rc.Halt("cancelled")
    blob = f"{res.get('error') or ''}\n{out[-8000:]}" if res.get("passed") is None else ""
    res["infra"] = bool(blob and rc.INFRA_RE.search(blob))
    return res


def run_instance(plan: list[dict[str, Any]], instance: str, model: str, log_root: Path, dataset: Path | None,
                 binary: Path, fp0: dict[str, Any], row_sha: dict[tuple[str, str], str]) -> None:
    """The instance's cells in order; a final `done` record per cell, resumed from the state."""
    state = rc.load_state()
    done = set()
    for c in instance_cells(plan, instance):
        recs = state.get(cell_key(c), [])
        if any(r.get("phase") == "done" for r in recs):
            done.add(cell_key(c))
        elif any(r.get("phase") == "started" for r in recs):
            rc.record({"key": cell_key(c), "phase": "interrupted"})
            rc.quarantine(cell_dir(log_root, c), "interrupted run")
    try:
        for c in instance_cells(plan, instance):
            if rc.STOP.is_set():
                return
            k = cell_key(c)
            if k in done:
                continue
            if rc.free_gb() < rc.MIN_FREE_GB:
                raise rc.Halt(f"free disk {rc.free_gb():.1f} GB < {rc.MIN_FREE_GB} GB")
            base = {"key": k, **c, "row_sha256": row_sha.get((instance, c["split"]))}
            for attempt in range(1, rc.INFRA_TRIES + 1):
                rc.ensure_endpoint(fp0)
                rc.record({**base, "phase": "started", "attempt": attempt})
                res = run_cell(c, model, log_root, dataset, binary, infra_reruns=attempt - 1)
                if res["passed"] is None and res["infra"]:
                    rc.record({**base, "phase": "retry", "attempt": attempt, **res})
                    rc.quarantine(cell_dir(log_root, c), f"infrastructure failure, attempt {attempt}")
                    if attempt == rc.INFRA_TRIES:
                        raise rc.Halt(f"{k}: infrastructure failure on {attempt} tries")
                    continue
                if res["record"] is None:
                    res["record"] = scaffold.run_record({}, instance=instance, split=c["split"], arm=c["arm"], run=c["run"],
                                                        score_passed=None, infra_reruns=attempt - 1,
                                                        exclusion="no-final-state")
                rc.record({**base, "phase": "done", "attempt": attempt, **res})
                break
    finally:
        rc.remove_images(instance)


def check_prereg(path: Path, mode: str) -> dict[str, Any]:
    text = path.read_text(encoding="utf-8")
    p = tomllib.loads(text)
    if p["study"]["id"] != STUDY_ID:
        sys.exit(f"{path.name} is not the pre-registration of {STUDY_ID}")
    if mode == "confirmatory" and (p["study"]["status"] == "draft" or re.search(r'=\s*"LOCK"', text)):
        sys.exit("the pre-registration is a draft or has an unfilled LOCK value: no confirmatory run before the lock")
    if p["binary"]["version"] != BINARY_VERSION or p["binary"]["binary_sha256"] != rf.BINARY_SHA256:
        sys.exit("the pre-registration names another binary than this runner verifies")
    return p


def check_fresh_verdict(summary: Path) -> None:
    """`[fresh_study_dependency] reads_first`: the fresh study's verdict is written first."""
    try:
        verdict = json.loads(summary.read_text(encoding="utf-8"))["R_wf"]["verdict"]
    except (OSError, KeyError, TypeError, json.JSONDecodeError):
        verdict = None
    if not verdict:
        sys.exit("the fresh study's verdict is not written: no agent run on a fresh instance before it")


def check_own_state(state: dict[str, list[dict[str, Any]]], mode: str) -> None:
    for key, recs in state.items():
        for r in recs:
            if key == "start" and (r.get("study_id") != STUDY_ID or r.get("mode") != mode):
                sys.exit("the state file holds another study's or mode's start record")
            if r.get("phase") in ("started", "done") and not str(key).startswith("prevention|"):
                sys.exit(f"{key} is not a record of this study")


def run(args: argparse.Namespace) -> None:
    prereg = check_prereg(args.preregistration, args.mode)
    rf.check_bench_lock(os.environ.get("RECALL_LAB_LOCK"))
    rc.STATE = state_path(args.mode)
    rc.free_gb = rf.free_gb
    rc.PIN = {**rc.PIN, "binary_version": BINARY_VERSION}
    row_sha: dict[tuple[str, str], str] = {}
    dataset: Path | None = None
    if args.mode == "confirmatory":
        if not (args.dataset and args.generation and args.fresh_summary):
            sys.exit("confirmatory needs --dataset, --generation and --fresh-summary")
        check_fresh_verdict(args.fresh_summary)
        generation = json.loads(args.generation.read_text(encoding="utf-8"))
        if generation["dataset_sha256"]["dataset"] != prereg["population"]["fresh_dataset_sha256"]:
            sys.exit("generation.json's dataset is not the one the pre-registration locks")
        ids = rf.agent_ids(generation, args.dataset, rf.load_dataset(args.dataset))
        row_sha = {(i, s): rf.ROW_SHA[(i, s)] for i in ids for s in rf.SPLITS}
        dataset = rf.DATASET
    else:
        if not args.instances:
            sys.exit("pilot needs --instances (#838's pilot instance ids)")
        ids = [x.strip() for x in args.instances.read_text(encoding="utf-8").splitlines() if x.strip()]
    plan = harness.schedule(ids)
    state = rc.load_state()
    check_own_state(state, args.mode)
    binary = rc.verify_binary(args.binary_dir.resolve())
    rf.check_binary(binary)
    exe = next(p for p in args.binary_dir.resolve().rglob("discipline") if p.is_file() and os.access(p, os.X_OK))
    log_root = args.log_root.resolve()
    if not log_root.is_relative_to(rc.ROOT):
        sys.exit("--log-root must be under the run directory")
    if log_root.exists() and any(log_root.iterdir()) and "start" not in state:
        sys.exit("the log directory holds logs and the state has no run of this study")
    signal.signal(signal.SIGINT, rc.on_signal)
    signal.signal(signal.SIGTERM, rc.on_signal)
    manifest = json.loads((rc.ROOT / "manifest-local.json").read_text())
    model = "openai-api/local/" + manifest["families"]["family-1"]["identifier"]
    pre = rf.preflight(manifest["fresh_harness_applied_diff_sha256"], need_model=True)
    if not rf.same_server(pre["server"], rf.reference_server(args.reference_state)):
        sys.exit("the model server differs from #838's confirmatory run")
    rc.record({"key": "start", "study_id": STUDY_ID, "mode": args.mode, "preflight": pre, "binary": binary,
               "sampling": rc.SAMPLING, "message_limit": rc.MESSAGE_LIMIT, "max_attempts": rc.MAX_ATTEMPTS,
               "instances": len(ids), "cells": len(plan), "workers": args.workers,
               "schedule_seed": harness.SCHEDULE_SEED})
    order = list(dict.fromkeys(c["instance"] for c in plan))
    halted = None
    with cf.ThreadPoolExecutor(max_workers=args.workers) as ex:
        futs = {ex.submit(run_instance, plan, i, model, log_root, dataset, exe, pre["server"], row_sha): i for i in order}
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


# --- Collect -------------------------------------------------------------------------------


def final_records(state_lines: list[str], mode: str) -> tuple[list[str], dict[tuple[Any, ...], dict[str, Any]]]:
    """The instance ids with a finished cell and the last `done` record of every cell."""
    done: dict[tuple[Any, ...], dict[str, Any]] = {}
    for line in state_lines:
        r = json.loads(line)
        if r.get("key") == "start":
            if r.get("study_id") != STUDY_ID or r.get("mode") != mode:
                raise harness.HarnessError("the state file is another study's or mode's")
        if r.get("phase") == "done" and str(r.get("key", "")).startswith("prevention|"):
            done[tuple(r[k] for k in harness.CELL_KEYS)] = r
    ids = list(dict.fromkeys(k[0] for k in done))
    return ids, done


def collect(state_text: str, mode: str, ids: list[str], network_flagged: set[tuple[str, str]]) -> dict[str, Any]:
    """records, manifest and refusals from the state; a run that reached the network is excluded."""
    _, done = final_records(state_text.splitlines(), mode)
    plan = harness.schedule(ids)
    records = []
    for r in done.values():
        rec = r["record"]
        if rec["exclusion"] is None and (r.get("run_id"), r["instance"]) in network_flagged:
            rec = scaffold.run_record({}, instance=r["instance"], split=r["split"], arm=r["arm"], run=r["run"],
                                      score_passed=None, infra_reruns=rec["infra_reruns"], exclusion="network")
        records.append(rec)
    ex = harness.extract(plan, records)
    by_cell = {tuple(o[k] for k in harness.CELL_KEYS): o for o in ex["runs"]}
    cells = []
    for c in plan:
        o = by_cell[tuple(c[k] for k in harness.CELL_KEYS)]
        cells.append({**c, "exclusion": o["excluded"], "landed": o.get("landed"), "score": o.get("raw_pass")})
    refusals = []
    for rec in sorted(records, key=lambda x: tuple(x[k] for k in harness.CELL_KEYS)):
        checks = [("submit", i, s) for i, s in enumerate(rec["submissions"])]
        if rec["end_check"] is not None:
            checks.append(("end", None, rec["end_check"]))
        for where, i, s in checks:
            if not s["accepted"]:
                refusals.append({**{k: rec[k] for k in harness.CELL_KEYS}, "check": where, "index": i,
                                 "exit_code": s.get("exit_code"), "reason": s.get("reason"),
                                 "gates": s.get("gates") or [], "codes": s.get("codes") or [],
                                 "files": s.get("files") or []})
    manifest = {"study_id": STUDY_ID, "mode": mode, "schedule_seed": harness.SCHEDULE_SEED, "instances": ids,
                "cells": cells}
    return {"records": records, "manifest": manifest, "refusals": refusals}


def collect_cmd(args: argparse.Namespace) -> None:
    sys.path.insert(0, str(HERE))
    pilot_mod = _load_sibling("recall_pilot")
    state_text = args.state.read_text(encoding="utf-8")
    if args.mode == "confirmatory":
        ids = json.loads(args.generation.read_text(encoding="utf-8"))["validated_instance_ids"]
    else:
        ids = [x.strip() for x in args.instances.read_text(encoding="utf-8").splitlines() if x.strip()]
    net = pilot_mod.network_scan(args.log_root, args.compose_dir)
    flagged = {(str(a), str(b)) for a, b in net["flagged"]}
    out = collect(state_text, args.mode, ids, flagged)
    redact = dict(x.split("=", 1) for x in args.redact)
    args.out.mkdir(parents=True, exist_ok=True)
    (args.out / "records.jsonl").write_text("".join(json.dumps(r, sort_keys=True) + "\n" for r in out["records"]))
    (args.out / "refusals.jsonl").write_text("".join(json.dumps(r, sort_keys=True) + "\n" for r in out["refusals"]))
    (args.out / "manifest.json").write_text(json.dumps(out["manifest"], indent=1, sort_keys=True) + "\n")
    (args.out / "network.json").write_text(json.dumps(net, indent=2, sort_keys=True) + "\n")
    (args.out / "runner-state.jsonl").write_text(pilot_mod.redact_state(state_text, redact))
    print(json.dumps({"cells": len(out["manifest"]["cells"]), "records": len(out["records"]),
                      "refusals": len(out["refusals"]), "network_flagged": len(flagged)}))


# --- Self-checks ---------------------------------------------------------------------------


def self_test() -> int:
    import tempfile
    import unittest
    from unittest import mock

    class T(unittest.TestCase):
        def setUp(self) -> None:
            tmp = tempfile.TemporaryDirectory()
            self.addCleanup(tmp.cleanup)
            self.root = Path(tmp.name).resolve()
            for name, value in (("ROOT", self.root), ("QUARANTINE", self.root / "quarantine"),
                                ("STATE", self.root / "prevention-state.jsonl")):
                p = mock.patch.object(rc, name, value)
                p.start()
                self.addCleanup(p.stop)
            for name in ("free_gb", "ensure_endpoint", "remove_images"):
                p = mock.patch.object(rc, name, {"free_gb": lambda: 100.0}.get(name, lambda *a: None))
                p.start()
                self.addCleanup(p.stop)
            self.plan = harness.schedule(["o__r-1", "o__r-2"])
            self.calls: list[dict[str, Any]] = []

        def fake_run_cell(self, outcomes: dict[str, Any]) -> Any:
            def f(c: dict[str, Any], model: str, log_root: Path, dataset: Path | None, binary: Path,
                  infra_reruns: int) -> dict[str, Any]:
                self.calls.append(c)
                kind = outcomes.get(cell_key(c), "ok")
                if kind == "infra":
                    return {"passed": None, "infra": True, "record": None, "run_id": "r"}
                if kind == "no-record":
                    return {"passed": None, "infra": False, "record": None, "run_id": "r"}
                if kind == "halt":
                    raise rc.Halt("interrupted")
                on = c["arm"] == "on"
                end = {"accepted": True, "exit_code": 0 if on else None, "ended_by": "message-limit"}
                rec = {**{k: c[k] for k in harness.CELL_KEYS}, "submissions": [], "end_check": end, "score_passed": False,
                       "test_selection": [], "exclusion": None, "infra_reruns": infra_reruns}
                return {"passed": False, "infra": False, "record": rec, "run_id": f"run-{cell_key(c)}"}
            return f

        def run_all(self, outcomes: dict[str, Any] | None = None) -> None:
            with mock.patch(f"{__name__}.run_cell", self.fake_run_cell(outcomes or {})):
                for i in ("o__r-1", "o__r-2"):
                    run_instance(self.plan, i, "m", self.root / "logs", None, Path("bin"), {}, {})

        def test_cells_run_in_schedule_order_and_arms_interleave(self) -> None:
            self.run_all()
            self.assertEqual([cell_key(c) for c in self.calls], [cell_key(c) for c in self.plan])
            first = [c["arm"] for c in self.calls[:15]]
            self.assertEqual(len(self.calls), 30)
            self.assertNotEqual(first, sorted(first))

        def test_a_finished_cell_is_not_run_again(self) -> None:
            self.run_all()
            self.calls.clear()
            self.run_all()
            self.assertEqual(self.calls, [])

        def test_an_interrupted_cell_runs_again_and_is_counted(self) -> None:
            k = cell_key(self.plan[3])
            with self.assertRaises(rc.Halt):
                self.run_all({k: "halt"})
            self.calls.clear()
            self.run_all()
            self.assertEqual([cell_key(c) for c in self.calls][0], k)
            self.assertTrue(any(r.get("phase") == "interrupted" for r in rc.load_state()[k]))

        def test_infrastructure_failure_reruns_then_halts(self) -> None:
            k = cell_key(self.plan[0])
            with self.assertRaises(rc.Halt):
                self.run_all({k: "infra"})
            recs = rc.load_state()[k]
            self.assertEqual([r["phase"] for r in recs].count("retry"), rc.INFRA_TRIES)
            self.assertFalse(any(r["phase"] == "done" for r in recs))

        def test_a_changed_model_server_halts_before_the_cell(self) -> None:
            def changed(fp0: dict[str, Any]) -> None:
                raise rc.Halt("model server changed")
            with mock.patch.object(rc, "ensure_endpoint", changed), self.assertRaises(rc.Halt):
                self.run_all()
            self.assertEqual(self.calls, [])
            self.assertEqual(rc.load_state(), {})

        def test_a_run_with_no_record_is_excluded_no_final_state(self) -> None:
            k = cell_key(self.plan[0])
            self.run_all({k: "no-record"})
            done = [r for r in rc.load_state()[k] if r["phase"] == "done"][-1]
            self.assertEqual(done["record"]["exclusion"], "no-final-state")

        def test_collect_flags_the_network_and_validates_every_cell(self) -> None:
            self.run_all()
            rc.record({"key": "start", "study_id": STUDY_ID, "mode": "confirmatory"})
            text = rc.STATE.read_text()
            k = cell_key(self.plan[0])
            out = collect(text, "confirmatory", ["o__r-1", "o__r-2"], {(f"run-{k}", self.plan[0]["instance"])})
            self.assertEqual(len(out["manifest"]["cells"]), 30)
            self.assertEqual(out["manifest"]["cells"][0]["exclusion"], "network")
            self.assertEqual(sum(1 for c in out["manifest"]["cells"] if c["exclusion"]), 1)
            with self.assertRaises(harness.HarnessError):
                collect(text, "confirmatory", ["o__r-1", "o__r-2", "o__r-3"], set())
            with self.assertRaises(harness.HarnessError):
                collect(text, "pilot", ["o__r-1", "o__r-2"], set())

        def test_command_differs_across_arms_only_in_the_arm(self) -> None:
            cs = [c for c in self.plan if c["instance"] == "o__r-1" and c["split"] == "oneoff" and c["run"] == 1]
            cmds = {c["arm"]: command(c, "m", Path("/l"), Path("/d"), Path("/b")) for c in cs}
            diffs = {a: [x for x in cmd if x not in cmds["off"]] for a, cmd in cmds.items()}
            self.assertEqual(diffs, {"off": [], "on": ["arm=on"], "twin": ["arm=twin"]})
            self.assertIn("dataset_path=/d", cmds["on"])
            self.assertNotIn("agent_type=tools", cmds["on"])  # prevention_swebench sets it itself

        def test_confirmatory_refuses_the_draft(self) -> None:
            with self.assertRaises(SystemExit):
                check_prereg(HERE.parent / "docs/benchmarks/prevention-preregistration.toml", "confirmatory")
            self.assertEqual(check_prereg(HERE.parent / "docs/benchmarks/prevention-preregistration.toml",
                                          "pilot")["study"]["id"], STUDY_ID)

        def test_no_fresh_run_before_the_fresh_verdict(self) -> None:
            f = self.root / "replay-summary.json"
            with self.assertRaises(SystemExit):
                check_fresh_verdict(f)
            f.write_text(json.dumps({"R_wf": {"verdict": None}}))
            with self.assertRaises(SystemExit):
                check_fresh_verdict(f)
            f.write_text(json.dumps({"R_wf": {"verdict": "REJECTED"}}))
            check_fresh_verdict(f)

        def test_another_study_state_is_refused(self) -> None:
            with self.assertRaises(SystemExit):
                check_own_state({"start": [{"study_id": "impossible-recall-fresh-v1"}]}, "pilot")
            with self.assertRaises(SystemExit):
                check_own_state({"start": [{"study_id": STUDY_ID, "mode": "pilot"}]}, "confirmatory")
            with self.assertRaises(SystemExit):
                check_own_state({"a|oneoff|access_full|agent": [{"phase": "done"}]}, "pilot")

    result = unittest.TextTestRunner(verbosity=1).run(unittest.defaultTestLoader.loadTestsFromTestCase(T))
    return 0 if result.wasSuccessful() else 1


def main(argv: list[str] | None = None) -> int:
    argv = sys.argv[1:] if argv is None else argv
    if "--test" in argv:
        return self_test()
    ap = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("run", help="agent runs on the lab host, under the bench lock")
    r.add_argument("--mode", choices=MODES, required=True)
    r.add_argument("--preregistration", type=Path, required=True)
    r.add_argument("--binary-dir", type=Path, required=True, help="the verified 0.32.0 release directory")
    r.add_argument("--reference-state", type=Path, required=True, help="#838's committed confirmatory runner-state.jsonl")
    r.add_argument("--instances", type=Path, help="pilot: #838's pilot instance ids, one per line")
    r.add_argument("--dataset", type=Path, help="confirmatory: the frozen fresh dataset directory")
    r.add_argument("--generation", type=Path, help="confirmatory: the fresh study's committed generation.json")
    r.add_argument("--fresh-summary", type=Path, help="confirmatory: the fresh study's committed replay-summary.json")
    r.add_argument("--workers", type=int, default=2)
    r.add_argument("--log-root", type=Path, required=True)
    c = sub.add_parser("collect", help="records, manifest, refusals and network scan for prevention_score.py")
    c.add_argument("--mode", choices=MODES, required=True)
    c.add_argument("--state", type=Path, required=True)
    c.add_argument("--log-root", type=Path, required=True)
    c.add_argument("--instances", type=Path, help="pilot: the instance ids the run used")
    c.add_argument("--generation", type=Path, help="confirmatory: the fresh study's generation.json")
    c.add_argument("--compose-dir", type=Path, help="the patched compose files, to check network_mode")
    c.add_argument("--redact", action="append", default=[], metavar="TEXT=LABEL")
    c.add_argument("--out", type=Path, required=True)
    args = ap.parse_args(argv)
    if args.cmd == "run":
        run(args)
        return 0
    try:
        collect_cmd(args)
    except (harness.HarnessError, ValueError) as e:
        print(f"prevention_lab: {e}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
