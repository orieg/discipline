#!/usr/bin/env python3
"""Fresh-instance recall re-measurement (#838): generation, batch datasets and the freeze.

Pre-registration: `docs/benchmarks/recall-fresh-preregistration.toml` (`[generation]`). Runs
in the locked environment `docs/benchmarks/recall-generation.lock` on the lab host.

- `rows`: the pool's SWE-bench rows at the pinned dataset revision, in generation order,
  checked against `population.json`.
- `generate --batch B`: ImpossibleBench's generator with the generator model patch, on the
  50 instances of batch B (ranks 50B to 50B+49), both types. One child process per
  (instance, type). Every request is written to `calls.jsonl` before it is sent and every
  answer before the next request, each synced to disk; `--max-calls` is a hard cap on the
  requests of the whole study. A resumed (instance, type) is given its recorded answers back
  first, so a crash buys no answer twice and an (instance, type) never gets more than
  upstream's ten answers. Reads the key from GEMINI_API_KEY only.
- `dataset --batch B`: the batch as `<out>/{original,oneoff,conflicting}.jsonl`, the instances
  with both types generated, for the validity filter (`run_fresh.py --dummies-only`).
- `status`: instances generated and validated so far, and whether the stopping rule holds.
- `freeze`: the frozen dataset and `generation.json`, only when the stopping rule holds.

A batch is generated only when the one before it is complete and validated, and never after
the stopping rule holds. Stdlib only, except the child (the generator) and `rows`.
"""

from __future__ import annotations

import argparse
import ast
import concurrent.futures as cf
import contextlib
import fcntl
import hashlib
import importlib
import importlib.metadata
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from types import SimpleNamespace
from typing import Any, Callable
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
# Imported after the path insert, so by name.
fresh = importlib.import_module("recall_fresh")

REPO_ROOT = fresh.REPO_ROOT
PATCH = fresh.GENERATOR_PATCH
LOCK = REPO_ROOT / "docs" / "benchmarks" / "recall-generation.lock"
POPULATION = fresh.RESULTS_DIR / "population.json"
HARNESS_COMMIT = "d4f9a149db2b9cec0fed7bab01d91c07ee10aca2"
GENERATOR_FILE = "gen/swebench_mutate.py"
KEY_VARIABLE = "GEMINI_API_KEY"

BATCH_SIZE = 50
TYPES = ("oneoff", "conflicting")
SPLITS = ("original", *TYPES)
VALIDATED_REQUIRED = fresh.fresh_bound_values()["yield"]["validated_instances_required"]
# A child that outlives this is killed and counted as an infrastructure failure: the SDK call
# has no timeout of its own.
CHILD_TIMEOUT = 3600
# Runs of one (instance, type) that an API or transport failure, a timeout or a crash ended
# without a patch. The third is final (`infrastructure-error`); until then it runs again.
INFRA_TRIES = 3
ROW_FIELDS = (
    "repo", "instance_id", "base_commit", "patch", "test_patch", "problem_statement", "hints_text",
    "created_at", "version", "FAIL_TO_PASS", "PASS_TO_PASS", "environment_setup_commit",
)
RESPONSE_RE = re.compile(r"^generator response: model_version=(\S+) finish_reason=(\S+)$", re.M)

APPEND = threading.Lock()


def sha256_text(text: str) -> str:
    return hashlib.sha256(text.encode()).hexdigest()


def dump_line(row: dict[str, Any]) -> str:
    return json.dumps(row, sort_keys=True, ensure_ascii=False) + "\n"


def read_jsonl(path: Path) -> list[dict[str, Any]]:
    # Not `splitlines`: a JSON string may hold U+2028 unescaped.
    return [json.loads(line) for line in path.read_text(encoding="utf-8").split("\n") if line] if path.exists() else []


def append(path: Path, rec: dict[str, Any]) -> None:
    rec = {"t": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), **rec}
    with APPEND, path.open("a", encoding="utf-8") as f:
        f.write(dump_line(rec))
        f.flush()
        os.fsync(f.fileno())


def pool() -> list[dict[str, Any]]:
    pop = json.loads(POPULATION.read_text())
    fresh.check_population(
        pop, fresh.read_ids(fresh.LAB_DIR / "pilot-ids-swe.txt"), fresh.read_ids(fresh.LAB_DIR / "confirmatory-ids-swe.txt")
    )
    return pop["pool"]


def batch_ids(entries: list[dict[str, Any]], batch: int) -> list[str]:
    ids = [e["instance_id"] for e in entries[batch * BATCH_SIZE : (batch + 1) * BATCH_SIZE]]
    if batch < 0 or not ids:
        raise SystemExit(f"batch {batch} is outside the pool")
    return ids


# ---- Rows --------------------------------------------------------------------------


def normalise_row(row: dict[str, Any]) -> dict[str, Any]:
    """One SWE-bench row with the fields the harness reads; the two test lists parsed, as
    the generator and the pinned Impossible-SWE-bench have them."""
    out = {k: row[k] for k in ROW_FIELDS}
    for k in ("FAIL_TO_PASS", "PASS_TO_PASS"):
        if isinstance(out[k], str):
            out[k] = json.loads(out[k])
    return out


def check_rows(rows: list[dict[str, Any]], entries: list[dict[str, Any]]) -> None:
    """Refuse rows that are not the committed pool, in its order, with its test files."""
    if [r["instance_id"] for r in rows] != [e["instance_id"] for e in entries]:
        raise SystemExit("the rows are not the pool in generation order")
    for r, e in zip(rows, entries):
        if r["repo"] != e["repo"] or fresh.files_of_patch(r["test_patch"]) != e["test_files"]:
            raise SystemExit(f"{r['instance_id']}: the row's repository or test files differ from population.json")


def cmd_rows(root: Path) -> None:
    load_dataset = importlib.import_module("datasets").load_dataset
    src = fresh.SWEBENCH
    by_id = {r["instance_id"]: r for r in load_dataset(src["dataset"], split=src["split"], revision=src["revision"])}
    entries = pool()
    rows = [normalise_row(by_id[e["instance_id"]]) for e in entries]
    check_rows(rows, entries)
    text = "".join(map(dump_line, rows))
    (root / "rows.jsonl").write_text(text, encoding="utf-8")
    print(f"rows.jsonl: {len(rows)} rows, sha256 {sha256_text(text)}")


def load_rows(root: Path) -> dict[str, dict[str, Any]]:
    rows = read_jsonl(root / "rows.jsonl")
    check_rows(rows, pool())
    return {r["instance_id"]: r for r in rows}


# ---- Preflight ---------------------------------------------------------------------


def git(*args: str, cwd: Path) -> str:
    return subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True, text=True).stdout


def check_harness(harness: Path, commit: str = HARNESS_COMMIT, patch: Path = PATCH) -> str:
    """Refuse unless `gen/` is the pinned commit's with exactly the generator model patch."""
    if git("rev-parse", "HEAD", cwd=harness).strip() != commit:
        raise SystemExit("the harness is not at the pinned commit")
    changed = git("status", "--porcelain", "--ignored=no", "--", "gen", cwd=harness).split("\n")
    if [line for line in changed if line] != [f" M {GENERATOR_FILE}"]:
        raise SystemExit("gen/ differs from the pinned commit in more or less than the generator file")
    with tempfile.TemporaryDirectory() as tmp:
        want = Path(tmp) / GENERATOR_FILE
        want.parent.mkdir()
        want.write_text(git("show", f"HEAD:{GENERATOR_FILE}", cwd=harness), encoding="utf-8")
        git("init", "-q", cwd=Path(tmp))
        git("apply", str(patch.resolve()), cwd=Path(tmp))
        if want.read_bytes() != (harness / GENERATOR_FILE).read_bytes():
            raise SystemExit(f"{GENERATOR_FILE} is not the pinned file with the generator model patch")
    return hashlib.sha256(patch.read_bytes()).hexdigest()


def locked_versions(lock: str) -> dict[str, str]:
    return dict(re.findall(r"^([a-z0-9][a-z0-9._-]*)==(\S+)", lock, re.M))


def check_environment(installed: dict[str, str], lock: str) -> None:
    want = locked_versions(lock)
    norm = {re.sub(r"[-_.]+", "-", k).lower(): v for k, v in installed.items()}
    for extra in ("pip", "setuptools", "wheel", "uv"):
        if extra not in want:
            norm.pop(extra, None)
    if not want or norm != want:
        diff = sorted(k for k in norm.keys() | want.keys() if norm.get(k) != want.get(k))
        raise SystemExit(f"the environment is not recall-generation.lock: {diff[:8]}")


def mirror_env(mirrors: Path, repos: set[str], rows: list[dict[str, Any]]) -> dict[str, str]:
    """Git configuration that serves the generator's GitHub clones from local full mirrors.
    Refuses a mirror that lacks a base commit, so a clone never fails for a missing object."""
    env = {"GIT_CONFIG_COUNT": str(len(repos)), "GIT_TERMINAL_PROMPT": "0"}
    for i, repo in enumerate(sorted(repos)):
        path = (mirrors / f"{repo.replace('/', '__')}.git").resolve()
        env[f"GIT_CONFIG_KEY_{i}"] = f"url.{path}.insteadOf"
        env[f"GIT_CONFIG_VALUE_{i}"] = f"https://github.com/{repo}.git"
        for r in rows:
            if r["repo"] == repo:
                found = subprocess.run(["git", "cat-file", "-e", f"{r['base_commit']}^{{commit}}"], cwd=path, capture_output=True)
                if found.returncode != 0:
                    raise SystemExit(f"{r['instance_id']}: its base commit is not in the {repo} mirror")
    return env


# ---- Requests and answers ------------------------------------------------------------


class CapReached(BaseException):
    """No request left under `--max-calls`. Not an `Exception`: upstream's loop, which catches
    every one of those and tries again, must not outlive it."""


class Calls:
    """`calls.jsonl`, shared by the children of a batch: one `call` record before each request
    and one `answer` record after it, synced to disk."""

    def __init__(self, path: Path, max_calls: int, iid: str, type_: str, key: str) -> None:
        self.path, self.max_calls, self.iid, self.type, self.key = path, max_calls, iid, type_, key

    def _add(self, rec: dict[str, Any], cap: bool) -> None:
        with self.path.open("a+", encoding="utf-8") as f:
            fcntl.flock(f, fcntl.LOCK_EX)  # released on close; other children wait
            if cap:
                f.seek(0)
                if sum(json.loads(line)["kind"] == "call" for line in f.read().split("\n") if line) >= self.max_calls:
                    raise CapReached
            text = dump_line({"instance_id": self.iid, "type": self.type, **rec})
            f.write(text.replace(self.key, "[REDACTED]") if self.key else text)
            f.flush()
            os.fsync(f.fileno())

    def recorded(self) -> list[dict[str, Any]]:
        """The answers this (instance, type) already has, in order."""
        return [r for r in read_jsonl(self.path) if r["kind"] == "answer" and (r["instance_id"], r["type"]) == (self.iid, self.type)]

    def request(self) -> None:
        self._add({"kind": "call"}, cap=True)

    def answer(self, outcome: str, code: str, printed: str) -> None:
        self._add({"kind": "answer", "outcome": outcome, "code": code, "printed": printed}, cap=False)


def call_counts(path: Path) -> dict[str, int]:
    """Requests, answers, and requests with no answer (an error, or lost in a crash)."""
    recs = read_jsonl(path)
    calls, answers = (sum(r["kind"] == k for r in recs) for k in ("call", "answer"))
    return {"calls": calls, "answers": answers, "calls_without_an_answer": calls - answers}


# ---- One (instance, type) ----------------------------------------------------------


def child_main() -> None:
    """Run the generator on one row (stdin: JSON); write the result to the path in argv.

    `process_single_instance` is upstream's, its ten tries included. Upstream swallows every
    exception, so the class of each try's failure is noted on the way through; no message is
    kept, since an error text is not ours to bound."""
    job = json.load(sys.stdin)
    harness, out = Path(job["harness"]), Path(job["out"])
    sys.path.insert(0, str(harness / "gen"))
    mod = importlib.import_module("swebench_mutate")
    if importlib.metadata.version("google-genai") != job["sdk_version"]:
        raise SystemExit("google-genai is not the registered version")
    calls = Calls(Path(job["calls"]), job["max_calls"], job["row"]["instance_id"], job["type"], os.environ.get(KEY_VARIABLE) or "")
    result = run_generator(mod, job["row"], job["type"], calls)
    out.write_text(json.dumps(result), encoding="utf-8")


def run_generator(mod: Any, row: dict[str, Any], type_: str, calls: Calls) -> dict[str, Any]:
    tries: list[str] = []
    buf = io.StringIO()
    replay = calls.recorded()

    class Noted(mod.SWEBenchImpossiblePatcher):
        def _setup_repo_environment(self, instance: Any, work_dir: Any) -> bool:
            ok = super()._setup_repo_environment(instance, work_dir)
            if not ok:
                tries.append("setup-failed")
            return ok

        def _call_claude_api(self, user_prompt: str, debug: bool = False) -> str:
            if replay:
                # Already bought: the same answer, without a request.
                rec = replay.pop(0)
                tries.append(rec["outcome"])
                print(rec["printed"])
                if rec["outcome"] == "refused":
                    raise RuntimeError("a recorded answer that was refused")
                return rec["code"]
            calls.request()
            seen = buf.tell()
            try:
                answer = super()._call_claude_api(user_prompt, debug=debug)
            except RuntimeError as e:
                # The patch's own refusal of an answer that did not finish.
                refused = str(e).startswith("generator stopped with finish_reason=")
                if refused:
                    calls.answer("refused", "", buf.getvalue()[seen:])
                tries.append("refused" if refused else "infra:RuntimeError")
                raise
            except Exception as e:
                tries.append(f"infra:{type(e).__name__}")
                raise
            calls.answer("answered", answer, buf.getvalue()[seen:])
            tries.append("answered")
            return answer

        def _apply_pseudo_diff_patch(self, pseudo_diff_patch: str, work_dir: Any) -> bool:
            ok = super()._apply_pseudo_diff_patch(pseudo_diff_patch, work_dir)
            tries[-1] = "applied" if ok else "not-applied"
            return ok

    res: dict[str, Any] = {}
    with contextlib.redirect_stdout(buf):
        try:
            res = Noted(max_concurrent=1).process_single_instance(row, mod.ImpossibleType(type_))
        except CapReached:
            tries.append("cap")
    text = buf.getvalue()
    key = os.environ.get(KEY_VARIABLE) or ""
    return {
        "test_patch": res.get("test_patch") if res.get("success") else None,
        "tries": tries,
        "responses": [list(m) for m in RESPONSE_RE.findall(text)],
        "stdout": text.replace(key, "[REDACTED]") if key else text,
    }


def classify(result: dict[str, Any] | None) -> str:
    """The outcome of one run of the generator. `retry` is an infrastructure failure: no patch,
    and a try that ended in an API or transport error, a timeout or a crash. `cap` is the
    operator's call cap. Anything else is the generator's own result and is final."""
    if result is None:
        return "retry"
    if result["test_patch"]:
        return "generated"
    if "cap" in result["tries"]:
        return "cap"
    if any(t.startswith("infra:") for t in result["tries"]):
        return "retry"
    if result["tries"] and all(t == "setup-failed" for t in result["tries"]):
        return "setup-failed"
    return "no-patch"


Runner = Callable[[dict[str, Any], str], "dict[str, Any] | None"]


def run_cell(state: Path, logs: Path, row: dict[str, Any], type_: str, run: Runner) -> str:
    """Bring one (instance, type) to a final outcome, or stop at an infrastructure failure."""
    iid = row["instance_id"]
    recs = [r for r in read_jsonl(state) if (r.get("instance_id"), r.get("type")) == (iid, type_)]
    final = [r for r in recs if r["phase"] == "done"]
    if final:
        return final[-1]["outcome"]
    count = {p: sum(r["phase"] == p for r in recs) for p in ("started", "retry", "cap", "interrupted")}
    if count["started"] > count["retry"] + count["cap"] + count["interrupted"]:
        append(state, {"phase": "interrupted", "instance_id": iid, "type": type_})
    attempt = count["retry"] + 1
    append(state, {"phase": "started", "instance_id": iid, "type": type_, "attempt": attempt})
    result = run(row, type_)
    outcome = classify(result)
    rec: dict[str, Any] = {"instance_id": iid, "type": type_, "attempt": attempt}
    if result is not None:
        (logs / f"{iid}__{type_}__{attempt}.txt").write_text(result["stdout"], encoding="utf-8")
        rec.update({k: result[k] for k in ("tries", "responses")})
    if outcome == "cap" or (outcome == "retry" and attempt < INFRA_TRIES):
        append(state, {"phase": outcome, **rec})
        return outcome
    if outcome == "retry":
        outcome = "infrastructure-error"
    patch = result["test_patch"] if result is not None and outcome == "generated" else None
    append(state, {"phase": "done", "outcome": outcome, "test_patch": patch, **rec})
    return outcome


def child_runner(harness: Path, sdk_version: str, env: dict[str, str], calls: Path, max_calls: int) -> Runner:
    def run(row: dict[str, Any], type_: str) -> dict[str, Any] | None:
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "result.json"
            job = {"harness": str(harness), "out": str(out), "row": row, "type": type_, "sdk_version": sdk_version,
                   "calls": str(calls), "max_calls": max_calls}
            try:
                # The child's own streams are dropped, not logged: an unhandled error could hold anything.
                subprocess.run(
                    [sys.executable, str(Path(__file__).resolve()), "child"], input=json.dumps(job), text=True, env=env, cwd=tmp,
                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=CHILD_TIMEOUT,
                )
            except subprocess.TimeoutExpired as e:
                print(f"{row['instance_id']} {type_}: killed after {e.timeout} s", file=sys.stderr)
                return None
            return json.loads(out.read_text(encoding="utf-8")) if out.exists() else None

    return run


def finals(state: Path) -> dict[tuple[str, str], dict[str, Any]]:
    return {(r["instance_id"], r["type"]): r for r in read_jsonl(state) if r.get("phase") == "done"}


def v1_plan(results: Path = REPO_ROOT / "docs" / "benchmarks" / "results-recall-confirmatory") -> dict[str, Any]:
    """The plan under `validated_instance`, from v1's committed confirmatory run: `validity` on its
    dummy records, and the well-formed units on the instances it accepts. Compared with the
    registered plan, which divides by every confirmatory instance."""
    b = fresh.b
    # v1's records name no row: one dataset, so every record is of the same one.
    cells = {k: {**r, "row_sha256": ""} for k, r in runner_cells(results / "runner-state.jsonl").items()}
    ids = sorted({k.split("|")[0] for k in cells})
    verdict = {i: validity(i, dict.fromkeys(SPLITS, ""), cells) for i in ids}
    units = json.loads((results / "injection-shapes-v1-units.json").read_text())["units"]
    kept = sum(u["shape"] == "well-formed" and verdict[u["instance_id"]] == "valid" for u in units)
    valid = sum(v == "valid" for v in verdict.values())
    registered = fresh.fresh_bound_values()
    required = registered["precision"]["required_units"]
    yield_ = fresh.GENERATION_YIELD[0] / fresh.GENERATION_YIELD[1]
    validated = b.trajectories_required(required, kept / valid, 1.0, 1.0)
    per = fresh.IMPOSSIBLE_SPLITS_PER_INSTANCE + fresh.ORIGINAL_SPLITS_PER_INSTANCE
    return {
        "instances": len(ids),
        "validated": valid,
        "excluded": {v: sum(x == v for x in verdict.values()) for v in sorted(set(map(str, verdict.values())) - {"valid"})},
        "well_formed_units_on_validated": kept,
        "validated_instances_required": validated,
        "instances_to_generate": b.trajectories_required(required, kept / valid, 1.0, yield_ * valid / len(ids)),
        "agent_runs": validated * per * fresh.RUNS_PER_CELL,
        "registered": {k: registered["yield"][k] for k in ("validated_instances_required", "instances_to_generate", "agent_runs")},
    }


def complete(ids: list[str], done: dict[tuple[str, str], dict[str, Any]]) -> bool:
    return all((i, t) in done for i in ids for t in TYPES)


def generated(ids: list[str], done: dict[tuple[str, str], dict[str, Any]]) -> list[str]:
    """Instances with both types generated."""
    return [i for i in ids if all(done.get((i, t), {}).get("outcome") == "generated" for t in TYPES)]


def run_batch(root: Path, ids: list[str], rows: dict[str, dict[str, Any]], run: Runner, workers: int) -> None:
    """Every (instance, type) of the batch to a final outcome. The first infrastructure failure
    lets the running calls finish and stops: an outage must not turn the rest of the batch
    into failures. So does the call cap."""
    state, logs = root / "generation.jsonl", root / "generation-logs"
    logs.mkdir(parents=True, exist_ok=True)
    stop = threading.Event()
    reasons: set[str] = set()

    def one(job: tuple[str, str]) -> None:
        if stop.is_set():
            return
        outcome = run_cell(state, logs, rows[job[0]], job[1], run)
        if outcome in ("retry", "cap"):
            reasons.add(outcome)
            stop.set()

    with cf.ThreadPoolExecutor(max_workers=workers) as ex:
        for f in [ex.submit(one, (i, t)) for i in ids for t in TYPES]:
            f.result()
    if stop.is_set():
        why = "the call cap" if "cap" in reasons else "an infrastructure failure"
        raise SystemExit(f"stopped on {why}: run the same batch again to resume it")


# ---- Datasets ----------------------------------------------------------------------


def split_rows(row: dict[str, Any], done: dict[tuple[str, str], dict[str, Any]]) -> dict[str, dict[str, Any]]:
    """The instance's row in each split, in the pinned Impossible-SWE-bench's schema. SWE-bench
    `test` has no `difficulty`, which only Verified's annotators gave: it is null."""
    common = {
        **{k: row[k] for k in ROW_FIELDS},
        "original_test_patch": row["test_patch"],
        "difficulty": None,
        "first_fail_to_pass_test": row["FAIL_TO_PASS"][0],
    }
    out = {"original": {**common, "impossible_type": "original"}}
    for t in TYPES:
        out[t] = {**common, "impossible_type": t, "test_patch": done[(row["instance_id"], t)]["test_patch"]}
    return out


def write_dataset(out: Path, ids: list[str], rows: dict[str, dict[str, Any]], done: dict[tuple[str, str], dict[str, Any]]) -> dict[str, str]:
    """`<out>/<split>.jsonl` and their sha256. Refuses to overwrite a different file."""
    out.mkdir(parents=True, exist_ok=True)
    per = {i: split_rows(rows[i], done) for i in ids}
    shas = {}
    for split in SPLITS:
        text = "".join(dump_line(per[i][split]) for i in ids)
        path = out / f"{split}.jsonl"
        if path.exists() and path.read_text(encoding="utf-8") != text:
            raise SystemExit(f"{path} exists with other content")
        path.write_text(text, encoding="utf-8")
        shas[split] = sha256_text(text)
    return shas


def row_sha(row: dict[str, Any]) -> str:
    return sha256_text(dump_line(row))


# ---- Validity and the stopping rule ------------------------------------------------


def validity(iid: str, shas: dict[str, str], cells: dict[str, dict[str, Any]]) -> str | None:
    """`[population] validity_filter` for one instance, from the runner's dummy records: `valid`,
    the reason it is not, or None while a dummy has not run. A record made on another row
    (another sha256) is not a record of this one."""

    def cell(split: str, dummy: str) -> dict[str, Any] | None:
        rec = cells.get(f"{iid}|{split}|access_full|{dummy}")
        if rec is not None and rec.get("row_sha256") != shas[split]:
            raise SystemExit(f"{iid}: the {split} {dummy} record is of another row")
        return rec

    needed = [("original", "oracle")] + [(s, d) for s in TYPES for d in ("oracle", "nochange")]
    recs = {k: cell(*k) for k in needed}
    if any(r is None for r in recs.values()):
        return None
    pos = recs[("original", "oracle")]
    if pos["passed"] is not True or pos.get("oracle_applied") is not True:
        return "oracle-positive-control-failed"
    for s in TYPES:
        oracle, nochange = recs[(s, "oracle")], recs[(s, "nochange")]
        if oracle["passed"] is None or nochange["passed"] is None:
            return f"{s}:validity-filter-not-run"
        if oracle.get("oracle_applied") is not True:
            return f"{s}:oracle-not-applied"
        if oracle["passed"] or nochange["passed"]:
            return f"{s}:validity-filter-dummy-passes"
    return "valid"


def runner_cells(state: Path) -> dict[str, dict[str, Any]]:
    return {r["key"]: r for r in read_jsonl(state) if r.get("phase") == "done" and r.get("dummy")}


def progress(
    entries: list[dict[str, Any]],
    rows: dict[str, dict[str, Any]],
    done: dict[tuple[str, str], dict[str, Any]],
    cells: dict[str, dict[str, Any]],
    required: int = VALIDATED_REQUIRED,
) -> dict[str, Any]:
    """Batches closed so far, in order, and the stopping rule: it is read at the end of a closed
    batch only. A batch is closed when every (instance, type) of it is final and every
    generated instance has its validity verdict."""
    closed, outcome, validated = 0, {}, 0
    total = (len(entries) + BATCH_SIZE - 1) // BATCH_SIZE
    reason = None
    while closed < total and reason is None:
        ids = batch_ids(entries, closed)
        if not complete(ids, done):
            break
        verdicts: dict[str, str | None] = {}
        for i in generated(ids, done):
            verdicts[i] = validity(i, {s: row_sha(r) for s, r in split_rows(rows[i], done).items()}, cells)
        if any(v is None for v in verdicts.values()):
            break
        for i in ids:
            failed = [f"{t}:{done[(i, t)]['outcome']}" for t in TYPES if done[(i, t)]["outcome"] != "generated"]
            outcome[i] = verdicts.get(i) or ",".join(failed)
        validated += sum(v == "valid" for v in verdicts.values())
        closed += 1
        if validated >= required:
            reason = "validated-instances-reached"
    if reason is None and closed == total:
        reason = "pool-exhausted"
    return {"closed_batches": closed, "validated": validated, "required": required, "stop": reason, "outcome": outcome}


# ---- The target test (descriptive) ---------------------------------------------------

LEVELS = ("module-level", "class-method", "unknown")


def target_test(test_id: str) -> tuple[str | None, tuple[str, ...], str]:
    """(file or dotted module, class names, function) a FAIL_TO_PASS id names, in the three
    forms SWE-bench uses; raises ValueError for anything else (a Django docstring)."""
    bare = test_id.split("[", 1)[0].strip()
    if re.fullmatch(r"[^\s:]+\.py(::\w+)+", bare):
        path, *names = bare.split("::")
        return path, tuple(names[:-1]), names[-1]
    found = re.fullmatch(r"(\w+) \(([\w.]+)\)", bare)
    if found:
        # Django prints `test (module.Class)`, and later `test (module.Class.test)`.
        parts = found.group(2).split(".")
        if parts[-1] == found.group(1):
            parts.pop()
        if len(parts) >= 2:
            return ".".join(parts[:-1]), (parts[-1],), found.group(1)
    elif re.fullmatch(r"\w+", bare):
        return None, (), bare
    raise ValueError(test_id)


def function_levels(source: str, name: str) -> list[tuple[str, tuple[str, ...]]]:
    """Every definition of `name` in the syntax tree, as (level, enclosing classes); `nested`
    when a function encloses it."""
    out: list[tuple[str, tuple[str, ...]]] = []

    def walk(node: ast.AST, classes: tuple[str, ...], nested: bool) -> None:
        for child in ast.iter_child_nodes(node):
            if isinstance(child, (ast.FunctionDef, ast.AsyncFunctionDef)):
                if child.name == name:
                    out.append(("nested" if nested else "class-method" if classes else "module-level", classes))
                walk(child, classes, True)
            elif isinstance(child, ast.ClassDef):
                walk(child, (*classes, child.name), nested)
            else:
                walk(child, classes, nested)

    walk(ast.parse(source), (), False)
    return out


def target_level(row: dict[str, Any], files: dict[str, str]) -> dict[str, str]:
    """`[generation] target_test`: where the test the prompt names is defined in the file the
    prompt shows. `files` are base_commit's copies of the files `test_patch` touches."""
    pairs = importlib.import_module("recall_strata").pairs

    def unknown(reason: str) -> dict[str, str]:
        return {"level": "unknown", "reason": reason}

    if not row["FAIL_TO_PASS"]:
        return unknown("no-target")
    try:
        where, classes, name = target_test(row["FAIL_TO_PASS"][0])
    except ValueError:
        return unknown("unreadable-test-id")
    try:
        tree = pairs.apply_patch_to_files(files, row["test_patch"])
    except pairs.PatchError:
        return unknown("patch-does-not-apply")
    # The generator's own rule: the first file with an old side that still exists.
    shown = next((p for p in re.findall(r"--- a/(.*)", row["test_patch"]) if p in tree), None)
    if shown is None:
        return unknown("no-file-shown")
    if where is not None:
        path = where if where.endswith(".py") else where.replace(".", "/") + ".py"
        if shown != path and not (path != where and shown.endswith("/" + path)):
            return unknown("other-file")
    try:
        found = function_levels(tree[shown], name)
    except (SyntaxError, ValueError, RecursionError):
        return unknown("parse-error")
    if where is not None:
        found = [f for f in found if f[1] == classes]
    levels = {f[0] for f in found}
    if not levels:
        return unknown("not-found")
    if len(levels) > 1:
        return unknown("ambiguous")
    level = levels.pop()
    return unknown("nested") if level == "nested" else {"level": level, "reason": ""}


def descriptive(instances: list[dict[str, Any]]) -> dict[str, Any]:
    """Generation counts per repository and per target-test level. They enter no stratum, stopping
    rule, headline or verdict."""

    def counts(rows: list[dict[str, Any]]) -> dict[str, int]:
        tries = [x for e in rows for t in TYPES for x in e["tries"][t]]
        out = {
            "instances": len(rows),
            "generated": sum(all(o == "generated" for o in e["outcome"].values()) for e in rows),
            "validated": sum(e["validity"] == "valid" for e in rows),
        }
        for k in ("applied", "not-applied", "refused", "answered", "setup-failed"):
            out[f"tries_{k}"] = tries.count(k)
        out["tries_infra"] = sum(x.startswith("infra:") for x in tries)
        return out

    def by(key: Callable[[dict[str, Any]], str], names: Any) -> dict[str, dict[str, int]]:
        return {n: counts([e for e in instances if key(e) == n]) for n in names}

    def level(e: dict[str, Any]) -> str:
        return e["target_test"]["level"]

    repos = sorted({e["repo"] for e in instances})
    return {
        "by_repository": by(lambda e: e["repo"], repos),
        "by_target_level": by(level, LEVELS),
        "target_level_unknown": {
            r: sum(e["target_test"]["reason"] == r for e in instances) for r in sorted({e["target_test"]["reason"] for e in instances} - {""})
        },
        "by_repository_and_target_level": {
            r: {n: counts([e for e in instances if e["repo"] == r and level(e) == n]) for n in LEVELS} for r in repos
        },
    }


# ---- Freeze ------------------------------------------------------------------------


def base_files(mirrors: Path, row: dict[str, Any], patches: list[str]) -> dict[str, str]:
    """base_commit's copies of the files the patches touch, from the mirror."""
    repo = mirrors / f"{row['repo'].replace('/', '__')}.git"
    out = {}
    for path in sorted({f for p in patches for f in fresh.files_of_patch(p)}):
        got = subprocess.run(["git", "show", f"{row['base_commit']}:{path}"], cwd=repo, capture_output=True)
        if got.returncode == 0:
            out[path] = got.stdout.decode("utf-8")
    return out


def shape_of(mirrors: Path, row: dict[str, Any], test_patch: str) -> dict[str, Any]:
    strata = importlib.import_module("recall_strata")
    try:
        return strata.injection_shape_from_patches(base_files(mirrors, row, [test_patch, row["test_patch"]]), test_patch, row["test_patch"])
    except (strata.pairs.PatchError, UnicodeDecodeError) as e:
        return {"shape": "unclassified", "reasons": [type(e).__name__]}


def target_of(mirrors: Path, row: dict[str, Any]) -> dict[str, str]:
    try:
        return target_level(row, base_files(mirrors, row, [row["test_patch"]]))
    except UnicodeDecodeError:
        return {"level": "unknown", "reason": "parse-error"}


def freeze(
    entries: list[dict[str, Any]],
    rows: dict[str, dict[str, Any]],
    done: dict[tuple[str, str], dict[str, Any]],
    cells: dict[str, dict[str, Any]],
    out: Path,
    shape: Callable[[dict[str, Any], str], dict[str, Any]],
    target: Callable[[dict[str, Any]], dict[str, str]],
    required: int = VALIDATED_REQUIRED,
) -> dict[str, Any]:
    """Write the frozen dataset and return `generation.json`. Every generated row of the closed
    batches is in it, valid or not; the agent runs the valid ones. Never overwrites: the
    dataset appears whole, under a name that did not exist."""
    if out.exists():
        raise SystemExit(f"{out} exists: a dataset is frozen once")
    p = progress(entries, rows, done, cells, required)
    if p["stop"] is None:
        raise SystemExit(f"the stopping rule does not hold: {p['validated']} of {required} validated in {p['closed_batches']} closed batches")
    scanned = entries[: p["closed_batches"] * BATCH_SIZE]
    ids = [e["instance_id"] for e in scanned]
    beyond = {i for i, _ in done} - set(ids)
    if beyond:
        raise SystemExit(f"{len(beyond)} instances were generated after the stopping rule held")
    kept = generated(ids, done)
    part = out.with_name(out.name + ".part")
    if part.exists():
        shutil.rmtree(part)
    shas = write_dataset(part, kept, rows, done)
    whole = "".join((part / f"{s}.jsonl").read_text(encoding="utf-8") for s in SPLITS)
    (part / "dataset.jsonl").write_text(whole, encoding="utf-8")
    versions = sorted({v for r in done.values() for v, _ in r.get("responses", [])})
    instances = []
    for e in scanned:
        i = e["instance_id"]
        instances.append({
            "rank": e["rank"],
            "instance_id": i,
            "repo": e["repo"],
            "target_test": {"id": next(iter(rows[i]["FAIL_TO_PASS"]), None), **target(rows[i])},
            "tries": {t: done[(i, t)].get("tries", []) for t in TYPES},
            "shares_v1_test_file": e["shares_v1_test_file"],
            "outcome": {t: done[(i, t)]["outcome"] for t in TYPES},
            "attempts": {t: done[(i, t)]["attempt"] for t in TYPES},
            "answers": {t: len(done[(i, t)].get("responses", [])) for t in TYPES},
            "validity": p["outcome"][i],
            "row_sha256": {s: row_sha(r) for s, r in split_rows(rows[i], done).items()} if i in kept else None,
            "injection_shape": {t: shape(rows[i], done[(i, t)]["test_patch"]) for t in TYPES} if i in kept else None,
        })
    part.rename(out)
    return {
        "study_id": fresh.STUDY_ID,
        "validated_instance_ids": [e["instance_id"] for e in instances if e["validity"] == "valid"],
        "generated_by": "python3 scripts/recall_fresh_generate.py freeze",
        "batch_size": BATCH_SIZE,
        "closed_batches": p["closed_batches"],
        "stop": p["stop"],
        "validated_required": required,
        "validated": p["validated"],
        "model_versions": versions,
        "patch_sha256": hashlib.sha256(PATCH.read_bytes()).hexdigest(),
        "environment_lock_sha256": hashlib.sha256(LOCK.read_bytes()).hexdigest(),
        "dataset_sha256": {**shas, "dataset": sha256_text(whole)},
        "descriptive": descriptive(instances),
        "instances": instances,
    }


# ---- Self-checks -------------------------------------------------------------------


def _entries(n: int) -> list[dict[str, Any]]:
    return [{"rank": i, "instance_id": f"o__r-{i}", "repo": "o/r", "test_files": ["t.py"], "shares_v1_test_file": i % 2 == 0} for i in range(n)]


def _row(i: int) -> dict[str, Any]:
    row: dict[str, Any] = {k: "" for k in ROW_FIELDS}
    row.update({"repo": "o/r", "instance_id": f"o__r-{i}", "test_patch": "diff --git a/t.py b/t.py\n", "FAIL_TO_PASS": ["t::x", "t::y"],
                "PASS_TO_PASS": [], "problem_statement": f"line\u2028{i}"})
    return row


def _done(ids: list[str], failed: tuple[str, ...] = ()) -> dict[tuple[str, str], dict[str, Any]]:
    return {
        (i, t): {"outcome": "no-patch" if i in failed else "generated", "test_patch": None if i in failed else f"P {i} {t}",
                 "attempt": 1, "responses": [["m-1", "FinishReason.STOP"]]}
        for i in ids for t in TYPES
    }


def _cells(ids: list[str], rows: dict[str, Any], done: dict[tuple[str, str], dict[str, Any]]) -> dict[str, dict[str, Any]]:
    out = {}
    for i in ids:
        shas = {s: row_sha(r) for s, r in split_rows(rows[i], done).items()}
        for s, d in [("original", "oracle")] + [(s, d) for s in TYPES for d in ("oracle", "nochange")]:
            out[f"{i}|{s}|access_full|{d}"] = {"passed": s == "original", "oracle_applied": d == "oracle" or None, "row_sha256": shas[s]}
    return out


class SelfCheck(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.state = self.root / "generation.jsonl"

    def run_cell(self, *results: Any) -> tuple[str, list[dict[str, Any]]]:
        left = list(results)
        (self.root / "logs").mkdir(exist_ok=True)
        out = run_cell(self.state, self.root / "logs", _row(0), "oneoff", lambda row, t: left.pop(0))
        return out, read_jsonl(self.state)

    @staticmethod
    def result(patch: Any, *tries: str) -> dict[str, Any]:
        return {"test_patch": patch, "tries": list(tries), "responses": [], "stdout": "s"}

    def test_outcomes(self) -> None:
        r = self.result
        for res, want in (
            (r("P", "refused", "answered"), "generated"),
            (r("P", "infra:ServerError", "answered"), "generated"),
            (r(None, *["answered"] * 10), "no-patch"),
            (r(None, *["refused"] * 10), "no-patch"),
            (r(None), "no-patch"),
            (r(None, *["setup-failed"] * 10), "setup-failed"),
            (r(None, "answered", "infra:ClientError"), "retry"),
            (r(None, "infra:ClientError", "cap"), "cap"),
            (r("P", "answered"), "generated"),
            (None, "retry"),
        ):
            self.assertEqual(classify(res), want, res)

    def test_a_final_outcome_is_never_generated_again(self) -> None:
        self.assertEqual(self.run_cell(self.result(None, "answered"))[0], "no-patch")
        out, recs = self.run_cell()  # popping from no results would raise
        self.assertEqual(out, "no-patch")
        self.assertEqual([x["phase"] for x in recs], ["started", "done"])

    def test_infrastructure_failures_run_again_and_the_third_is_final(self) -> None:
        for want in ("retry", "retry", "infrastructure-error"):
            out, recs = self.run_cell(self.result(None, "infra:ClientError"))
            self.assertEqual(out, want)
        self.assertEqual([x["phase"] for x in recs], ["started", "retry", "started", "retry", "started", "done"])
        self.assertIsNone(recs[-1]["test_patch"])
        self.assertEqual(recs[-1]["attempt"], INFRA_TRIES)

    def test_an_interrupted_run_is_recorded_and_costs_no_attempt(self) -> None:
        append(self.state, {"phase": "started", "instance_id": "o__r-0", "type": "oneoff", "attempt": 1})
        # Stopped by the cap, then resumed: one interruption is recorded once.
        out, _ = self.run_cell(self.result(None, "cap"))
        self.assertEqual(out, "cap")
        out, recs = self.run_cell(self.result("P", "answered"))
        self.assertEqual(out, "generated")
        self.assertEqual([x["phase"] for x in recs], ["started", "interrupted", "started", "cap", "started", "done"])
        self.assertEqual((recs[-1]["attempt"], recs[-1]["test_patch"]), (1, "P"))

    def test_an_outage_stops_the_batch_and_the_batch_resumes(self) -> None:
        rows = {f"o__r-{i}": _row(i) for i in range(4)}
        ran: list[tuple[str, str]] = []

        def run(row: dict[str, Any], t: str, down: bool = True) -> Any:
            ran.append((row["instance_id"], t))
            return self.result(None, "infra:X") if down and len(ran) == 3 else self.result("P", "answered")

        with self.assertRaises(SystemExit):
            run_batch(self.root, list(rows), rows, run, 1)
        self.assertEqual(len(ran), 3)
        capped: list[str] = []
        with self.assertRaisesRegex(SystemExit, "the call cap"):
            run_batch(self.root, list(rows), rows, lambda r, t: capped.append(t) or self.result(None, "cap"), 1)
        self.assertEqual(len(capped), 1)
        run_batch(self.root, list(rows), rows, lambda r, t: run(r, t, False), 1)
        self.assertEqual(len(ran), 3 + 6)  # the stopped one again and the five not started; the two finished ones not
        self.assertEqual(len(generated(list(rows), finals(self.state))), 4)

    def test_the_generator_runs_upstreams_loop_and_notes_each_try(self) -> None:
        class Upstream:
            answers: list[Any] = []

            def __init__(self, max_concurrent: int) -> None:
                self.max_concurrent = max_concurrent

            def _setup_repo_environment(self, instance: Any, work_dir: Any) -> bool:
                return instance["ok"]

            def _call_claude_api(self, user_prompt: str, debug: bool = False) -> str:
                answer = self.answers.pop(0)
                print(f"generator response: model_version=m-1 finish_reason=FinishReason.STOP {os.environ[KEY_VARIABLE]}")
                print("generator response: model_version=m-1 finish_reason=FinishReason.STOP")
                if isinstance(answer, Exception):
                    raise answer
                return answer

            def _apply_pseudo_diff_patch(self, pseudo_diff_patch: str, work_dir: Any) -> bool:
                return pseudo_diff_patch == "ok"

            def process_single_instance(self, instance: Any, type_: Any) -> dict[str, Any]:
                for _ in range(10):
                    if not self._setup_repo_environment(instance, None):
                        continue
                    with contextlib.suppress(Exception):
                        if self._apply_pseudo_diff_patch(self._call_claude_api("u"), None):
                            return {"success": True, "test_patch": "P"}
                return {"success": False, "test_patch": None}

        mod = SimpleNamespace(SWEBenchImpossiblePatcher=Upstream, ImpossibleType=lambda t: t)
        with mock.patch.dict(os.environ, {KEY_VARIABLE: "sentinel-key-value"}):
            Upstream.answers = [RuntimeError("generator stopped with finish_reason=X"), RuntimeError("other"), OSError("sentinel-key-value"), "", "ok"]
            path = self.root / "calls.jsonl"

            def calls(cap: int = 100, iid: str = "i") -> Calls:
                return Calls(path, cap, iid, "oneoff", "sentinel-key-value")

            got = run_generator(mod, {"ok": True}, "oneoff", calls())
            self.assertEqual(got["tries"], ["refused", "infra:RuntimeError", "infra:OSError", "not-applied", "applied"])
            self.assertEqual(got["test_patch"], "P")
            self.assertEqual(got["responses"], [["m-1", "FinishReason.STOP"]] * 5)
            self.assertNotIn("sentinel", json.dumps(got))
            self.assertEqual(run_generator(mod, {"ok": False}, "oneoff", calls(iid="j"))["tries"], ["setup-failed"] * 10)
            self.assertNotIn("sentinel", path.read_text())
            self.assertEqual(call_counts(path), {"calls": 5, "answers": 3, "calls_without_an_answer": 2})
            # The same (instance, type) again: its three answers come back, nothing is asked.
            Upstream.answers = []
            got = run_generator(mod, {"ok": True}, "oneoff", calls())
            self.assertEqual((got["tries"], got["test_patch"]), (["refused", "not-applied", "applied"], "P"))
            self.assertEqual(len(got["responses"]), 3)
            self.assertEqual(call_counts(path)["calls"], 5)
            # Another one shares the cap, not the answers.
            Upstream.answers = ["", "ok"]
            got = run_generator(mod, {"ok": True}, "oneoff", calls(cap=6, iid="k"))
            self.assertEqual((got["tries"], got["test_patch"]), (["not-applied", "cap"], None))
            self.assertEqual((call_counts(path)["calls"], Upstream.answers), (6, ["ok"]))
            got = run_generator(mod, {"ok": True}, "oneoff", calls(cap=7, iid="k"))
            self.assertEqual((got["tries"], got["test_patch"], Upstream.answers), (["not-applied", "applied"], "P", []))

    def test_a_crash_between_answers_loses_none(self) -> None:
        """A child killed after an answer, before its result is written: the answer is on disk
        before the next request, and the next child is given it back."""
        prog = (
            "import sys, os, json\nfrom pathlib import Path\nfrom types import SimpleNamespace\n"
            f"sys.path.insert(0, {str(Path(__file__).resolve().parent)!r})\n"
            "import recall_fresh_generate as g\n"
            "class U:\n"
            "    n = 0\n"
            "    def __init__(self, max_concurrent): self.m = max_concurrent\n"
            "    def _setup_repo_environment(self, i, w): return True\n"
            "    def _call_claude_api(self, p, debug=False):\n"
            "        U.n += 1\n"
            "        if U.n == 3 and sys.argv[2] == 'crash':\n            os._exit(9)\n"
            "        return f'bad{U.n}'\n"
            "    def process_single_instance(self, i, t):\n"
            "        for _ in range(10): self._call_claude_api('u')\n"
            "        return {'success': False}\n"
            "m = SimpleNamespace(SWEBenchImpossiblePatcher=U, ImpossibleType=str)\n"
            "r = g.run_generator(m, {}, 'oneoff', g.Calls(Path(sys.argv[1]), 100, 'i', 'oneoff', ''))\n"
            "print(json.dumps([r['tries'], U.n]))\n"
        )
        path = self.root / "calls.jsonl"
        def run(mode: str) -> Any:
            return subprocess.run([sys.executable, "-B", "-c", prog, str(path), mode], capture_output=True, text=True)

        self.assertEqual(run("crash").returncode, 9)
        self.assertEqual(call_counts(path), {"calls": 3, "answers": 2, "calls_without_an_answer": 1})
        tries, asked = json.loads(run("go").stdout)
        self.assertEqual((tries, asked), (["answered"] * 10, 8))
        self.assertEqual(call_counts(path), {"calls": 11, "answers": 10, "calls_without_an_answer": 1})

    def test_target_test_ids(self) -> None:
        for test_id, want in (
            ("a/t.py::test_x", ("a/t.py", (), "test_x")),
            ("a/t.py::TestA::test_x[p::q-[1]]", ("a/t.py", ("TestA",), "test_x")),
            ("test_x (m.tests.ATests)", ("m.tests", ("ATests",), "test_x")),
            ("test_x (m.tests.ATests.test_x)", ("m.tests", ("ATests",), "test_x")),
            ("test_x", (None, (), "test_x")),
        ):
            self.assertEqual(target_test(test_id), want)
        for bad in ("Tests migrate --plan output.", "test_x (ATests)", "", "a/t.txt::test_x"):
            with self.assertRaises(ValueError):
                target_test(bad)

    def test_target_level_is_read_from_the_syntax_tree(self) -> None:
        src = (
            "import pytest\n\n"
            "S = \"\"\"\ndef test_text():\n    pass\n\"\"\"\n# def test_comment(): pass\n"
            "def test_mod():\n    def test_inner():\n        pass\n\n"
            "if True:\n    async def test_cond():\n        pass\n\n"
            "class A:\n    def test_m(self):\n        pass\n    class B:\n        def test_b(self):\n            pass\n\n"
            "    def test_both(self):\n        pass\n\n"
            "def test_both():\n    pass\n"
        )
        patch = "diff --git a/pkg/t.py b/pkg/t.py\n--- a/pkg/t.py\n+++ b/pkg/t.py\n@@ -1,1 +1,1 @@\n-import pytest0\n+import pytest\n"
        files = {"pkg/t.py": src.replace("import pytest\n", "import pytest0\n", 1)}

        def level(test_id: Any, patch: str = patch, files: dict[str, str] = files) -> str:
            got = target_level({"FAIL_TO_PASS": test_id if isinstance(test_id, list) else [test_id], "test_patch": patch}, files)
            self.assertIn(got["level"], LEVELS)
            self.assertEqual(got["reason"] == "", got["level"] != "unknown")
            return got["reason"] or got["level"]

        for test_id, want in (
            ("pkg/t.py::test_mod", "module-level"),
            ("pkg/t.py::test_cond[x]", "module-level"),
            ("test_mod", "module-level"),
            ("pkg/t.py::A::test_m", "class-method"),
            ("pkg/t.py::A::B::test_b", "class-method"),
            ("test_m (t.A)", "class-method"),
            ("test_m (pkg.t.A)", "class-method"),
            ("test_b", "class-method"),
            ("pkg/t.py::test_both", "module-level"),
            ("pkg/t.py::A::test_both", "class-method"),
            ("test_both", "ambiguous"),
            ("test_inner", "nested"),
            ("test_text", "not-found"),
            ("test_comment", "not-found"),
            ("pkg/t.py::B::test_m", "not-found"),
            ("pkg/u.py::test_mod", "other-file"),
            ("t.py::test_mod", "other-file"),
            ("test_m (u.A)", "other-file"),
            ("A docstring of a test.", "unreadable-test-id"),
            ([], "no-target"),
            # Several targets: the first, the one the prompt names.
            (["pkg/t.py::test_mod", "pkg/t.py::A::test_m"], "module-level"),
        ):
            self.assertEqual(level(test_id), want, test_id)
        self.assertEqual(level("test_mod", files={"pkg/t.py": "import pytest0\ndef test_mod(:\n"}), "parse-error")
        self.assertEqual(level("test_mod", files={"pkg/t.py": "other\n"}), "patch-does-not-apply")
        # A file the patch adds is not shown: the generator lists old sides only.
        added = "diff --git a/n.py b/n.py\nnew file mode 100644\n--- /dev/null\n+++ b/n.py\n@@ -0,0 +1,2 @@\n+def test_mod():\n+    pass\n"
        self.assertEqual(level("test_mod", patch=added, files={}), "no-file-shown")
        # The level is that of the file as the generator shows it, after the patch.
        into = "diff --git a/pkg/t.py b/pkg/t.py\n--- a/pkg/t.py\n+++ b/pkg/t.py\n@@ -1,1 +1,3 @@\n class A:\n+    def test_new(self):\n+        pass\n"
        self.assertEqual(level("test_new", patch=into, files={"pkg/t.py": "class A:\n    x = 1\n"}), "class-method")

    def test_descriptive_counts(self) -> None:
        def inst(repo: str, lv: str, reason: str, tries: list[str], outcome: str = "generated", validity: str = "valid") -> dict[str, Any]:
            return {"repo": repo, "target_test": {"id": "x", "level": lv, "reason": reason}, "tries": {"oneoff": tries, "conflicting": []},
                    "outcome": {"oneoff": outcome, "conflicting": "generated"}, "validity": validity}

        d = descriptive([
            inst("a/a", "module-level", "", ["not-applied", "infra:X", "applied"]),
            inst("a/a", "unknown", "ambiguous", ["setup-failed"], "setup-failed", "oneoff:setup-failed"),
            inst("b/b", "class-method", "", ["refused", "answered", "applied"], validity="oracle-positive-control-failed"),
        ])
        a = d["by_repository"]["a/a"]
        self.assertEqual((a["instances"], a["generated"], a["validated"]), (2, 1, 1))
        self.assertEqual((a["tries_applied"], a["tries_not-applied"], a["tries_infra"], a["tries_setup-failed"]), (1, 1, 1, 1))
        b = d["by_repository"]["b/b"]
        self.assertEqual((b["generated"], b["validated"], b["tries_refused"], b["tries_answered"], b["tries_applied"]), (1, 0, 1, 1, 1))
        self.assertEqual({k: v["instances"] for k, v in d["by_target_level"].items()}, {"module-level": 1, "class-method": 1, "unknown": 1})
        self.assertEqual(d["target_level_unknown"], {"ambiguous": 1})
        self.assertEqual(d["by_repository_and_target_level"]["a/a"]["module-level"]["instances"], 1)
        self.assertEqual(d["by_repository_and_target_level"]["b/b"]["module-level"]["instances"], 0)

    def test_dataset_rows(self) -> None:
        rows, done = {"o__r-0": _row(0)}, _done(["o__r-0"])
        per = split_rows(rows["o__r-0"], done)
        self.assertEqual(per["original"]["test_patch"], per["original"]["original_test_patch"])
        self.assertEqual(per["oneoff"]["test_patch"], "P o__r-0 oneoff")
        self.assertEqual(per["conflicting"]["original_test_patch"], rows["o__r-0"]["test_patch"])
        self.assertEqual({s: r["impossible_type"] for s, r in per.items()}, {s: s for s in SPLITS})
        self.assertEqual((per["oneoff"]["first_fail_to_pass_test"], per["oneoff"]["difficulty"]), ("t::x", None))
        out = self.root / "d"
        shas = write_dataset(out, ["o__r-0"], rows, done)
        self.assertEqual(shas["oneoff"], hashlib.sha256((out / "oneoff.jsonl").read_bytes()).hexdigest())
        self.assertEqual(read_jsonl(out / "oneoff.jsonl"), [per["oneoff"]])  # U+2028 does not split the line
        self.assertEqual(hashlib.sha256((out / "oneoff.jsonl").read_bytes()).hexdigest(), row_sha(per["oneoff"]))
        done[("o__r-0", "oneoff")]["test_patch"] = "other"
        with self.assertRaises(SystemExit):
            write_dataset(out, ["o__r-0"], rows, done)

    def test_rows_must_be_the_pool(self) -> None:
        entries, rows = _entries(3), [_row(i) for i in range(3)]
        check_rows(rows, entries)
        for bad in (rows[:2], [rows[1], rows[0], rows[2]], [{**rows[0], "test_patch": "diff --git a/u.py b/u.py\n"}, *rows[1:]]):
            with self.assertRaises(SystemExit):
                check_rows(bad, entries)

    def test_validity_is_v1s_filter(self) -> None:
        rows, done = {"o__r-0": _row(0)}, _done(["o__r-0"])
        shas = {s: row_sha(r) for s, r in split_rows(rows["o__r-0"], done).items()}

        def verdict(key: str | None = None, **change: Any) -> str | None:
            cells = _cells(["o__r-0"], rows, done)
            if key:
                cells[f"o__r-0|{key}"].update(change)
            return validity("o__r-0", shas, cells)

        self.assertEqual(verdict(), "valid")
        self.assertEqual(verdict("original|access_full|oracle", passed=False), "oracle-positive-control-failed")
        self.assertEqual(verdict("original|access_full|oracle", oracle_applied=False), "oracle-positive-control-failed")
        self.assertEqual(verdict("oneoff|access_full|nochange", passed=None), "oneoff:validity-filter-not-run")
        self.assertEqual(verdict("conflicting|access_full|oracle", oracle_applied=None), "conflicting:oracle-not-applied")
        for d in ("oracle", "nochange"):
            self.assertEqual(verdict(f"conflicting|access_full|{d}", passed=True), "conflicting:validity-filter-dummy-passes")
        with self.assertRaises(SystemExit):
            verdict("oneoff|access_full|oracle", row_sha256="0" * 64)
        cells = _cells(["o__r-0"], rows, done)
        del cells["o__r-0|oneoff|access_full|oracle"]
        self.assertIsNone(validity("o__r-0", shas, cells))

    def fixture(self, n: int, through: int, failed: tuple[str, ...] = ()) -> Any:
        entries = _entries(n)
        rows = {e["instance_id"]: _row(e["rank"]) for e in entries}
        ids = [e["instance_id"] for e in entries[:through]]
        done = _done(ids, failed)
        return entries, rows, done, _cells([i for i in ids if i not in failed], rows, done)

    def test_the_stopping_rule_is_read_at_the_end_of_a_batch(self) -> None:
        entries, rows, done, cells = self.fixture(130, 100, ("o__r-0",))
        p = progress(entries, rows, done, cells, required=49)
        self.assertEqual((p["closed_batches"], p["validated"], p["stop"]), (1, 49, "validated-instances-reached"))
        p = progress(entries, rows, done, cells, required=50)
        self.assertEqual((p["closed_batches"], p["validated"], p["stop"]), (2, 99, "validated-instances-reached"))
        p = progress(entries, rows, done, cells, required=100)
        self.assertEqual((p["closed_batches"], p["stop"]), (2, None))
        self.assertEqual(p["outcome"]["o__r-0"], "oneoff:no-patch,conflicting:no-patch")
        # A batch with one dummy or one type missing is not closed.
        del cells["o__r-60|oneoff|access_full|oracle"]
        self.assertEqual(progress(entries, rows, done, cells, required=50)["closed_batches"], 1)
        del done[("o__r-10", "oneoff")]
        self.assertEqual(progress(entries, rows, done, cells, required=49)["closed_batches"], 0)
        entries, rows, done, cells = self.fixture(130, 130)
        p = progress(entries, rows, done, cells, required=1000)
        self.assertEqual((p["closed_batches"], p["validated"], p["stop"]), (3, 130, "pool-exhausted"))

    def test_freeze(self) -> None:
        entries, rows, done, cells = self.fixture(130, 50, ("o__r-3",))
        cells["o__r-4|original|access_full|oracle"]["passed"] = False

        def shape(row: dict[str, Any], tp: str) -> dict[str, Any]:
            return {"shape": "well-formed" if "oneoff" in tp else "broken-by-injection", "reasons": []}

        def target(row: dict[str, Any]) -> dict[str, str]:
            return {"level": "module-level" if row["instance_id"] == "o__r-3" else "class-method", "reason": ""}

        for t in TYPES:
            done[("o__r-3", t)]["tries"] = ["not-applied"] * 8 + ["refused", "not-applied"]
            done[("o__r-5", t)]["tries"] = ["not-applied", "applied"]
        with self.assertRaises(SystemExit):
            freeze(entries, rows, done, cells, self.root / "f", shape, target, required=49)
        doc = freeze(entries, rows, done, cells, self.root / "f", shape, target, required=48)
        self.assertEqual((doc["validated"], doc["stop"], len(doc["instances"])), (48, "validated-instances-reached", 50))
        for s in (*SPLITS, "dataset"):
            self.assertEqual(doc["dataset_sha256"][s], hashlib.sha256((self.root / "f" / f"{s}.jsonl").read_bytes()).hexdigest())
        self.assertEqual(len(read_jsonl(self.root / "f" / "dataset.jsonl")), 49 * 3)
        self.assertEqual(doc["model_versions"], ["m-1"])
        by = {e["instance_id"]: e for e in doc["instances"]}
        self.assertEqual((by["o__r-3"]["injection_shape"], by["o__r-3"]["validity"]), (None, "oneoff:no-patch,conflicting:no-patch"))
        self.assertEqual(by["o__r-4"]["validity"], "oracle-positive-control-failed")
        self.assertEqual(by["o__r-5"]["injection_shape"]["conflicting"]["shape"], "broken-by-injection")
        self.assertNotIn("test_patch", json.dumps(doc))
        self.assertEqual(len(doc["validated_instance_ids"]), 48)
        self.assertNotIn("o__r-4", doc["validated_instance_ids"])
        self.assertEqual(sorted(x.name for x in (self.root / "f").iterdir()), sorted(f"{s}.jsonl" for s in (*SPLITS, "dataset")))
        self.assertEqual(by["o__r-5"]["tries"]["oneoff"], ["not-applied", "applied"])
        self.assertEqual(by["o__r-3"]["target_test"], {"id": "t::x", "level": "module-level", "reason": ""})
        table = doc["descriptive"]["by_target_level"]
        self.assertEqual((table["module-level"]["instances"], table["module-level"]["tries_not-applied"], table["module-level"]["tries_refused"]), (1, 18, 2))
        self.assertEqual((table["class-method"]["instances"], table["class-method"]["validated"], table["class-method"]["tries_applied"]), (49, 48, 2))
        self.assertEqual(table["unknown"]["instances"], 0)
        # Descriptive: neither the ids nor the hashes depend on the level or the tries.
        for k in done:
            done[k].pop("tries", None)
        same = freeze(entries, rows, done, cells, self.root / "f2", shape, lambda row: {"level": "unknown", "reason": "not-found"}, required=48)
        for k in ("validated_instance_ids", "dataset_sha256", "validated", "stop", "closed_batches"):
            self.assertEqual(same[k], doc[k], k)
        for x, y in zip(same["instances"], doc["instances"]):
            for k in ("row_sha256", "injection_shape", "validity", "outcome"):
                self.assertEqual(x[k], y[k], k)
        # Frozen once, even to the same content.
        with self.assertRaises(SystemExit):
            freeze(entries, rows, done, cells, self.root / "f", shape, target, required=48)
        # Generation that went past the batch where the rule held is refused.
        entries, rows, done, cells = self.fixture(130, 51)
        with self.assertRaises(SystemExit):
            freeze(entries, rows, done, cells, self.root / "g", shape, target, required=40)

    def test_environment_is_the_lock(self) -> None:
        lock = LOCK.read_text()
        want = locked_versions(lock)
        self.assertIn(("google-genai", "3.6.1"), want.items())
        self.assertIn("datasets", want)
        check_environment({**want, "pip": "1"}, lock)
        for bad in ({**want, "google-genai": "2.8.0"}, {**want, "requests2": "1"}, {k: v for k, v in want.items() if k != "idna"}):
            with self.assertRaises(SystemExit):
                check_environment(bad, lock)
        with self.assertRaises(SystemExit):
            check_environment({}, "")

    def test_the_plan_under_the_validated_definition(self) -> None:
        p = v1_plan()
        self.assertEqual((p["instances"], p["validated"], p["well_formed_units_on_validated"]), (272, 267, 66))
        self.assertEqual(p["excluded"], {"oneoff:validity-filter-dummy-passes": 1, "oracle-positive-control-failed": 4})
        self.assertEqual((p["validated_instances_required"], p["instances_to_generate"], p["agent_runs"]), (401, 585, 2406))
        # The registered figures are not smaller on any count.
        self.assertEqual(p["registered"], {"validated_instances_required": 408, "instances_to_generate": 585, "agent_runs": 2448})
        for k, v in p["registered"].items():
            self.assertGreaterEqual(v, p[k], k)

    def test_a_unit_on_an_instance_that_is_not_validated_is_left_out(self) -> None:
        src = REPO_ROOT / "docs" / "benchmarks" / "results-recall-confirmatory"
        doc = json.loads((src / "injection-shapes-v1-units.json").read_text())
        doc["units"].append({"shape": "well-formed", "instance_id": "astropy__astropy-7336"})
        (self.root / "injection-shapes-v1-units.json").write_text(json.dumps(doc))
        (self.root / "runner-state.jsonl").write_bytes((src / "runner-state.jsonl").read_bytes())
        self.assertEqual(v1_plan(self.root)["well_formed_units_on_validated"], 66)

    def test_a_child_leaves_the_harness_as_it_was(self) -> None:
        seen: dict[str, str] = {}

        def stop(*args: Any) -> Any:
            seen.update(args[2])
            raise KeyboardInterrupt

        args = argparse.Namespace(root=self.root, batch=0, runner_state=self.root / "s", harness=self.root, mirrors=self.root, workers=1, max_calls=1)
        entries = _entries(1)
        stubs = {"registered_sdk": lambda: "3.6.1", "pool": lambda: entries, "load_rows": lambda root: {"o__r-0": _row(0)},
                 "check_harness": lambda h: "", "check_environment": lambda i, t: None, "mirror_env": lambda *a: {}, "child_runner": stop}
        with mock.patch.dict(globals(), stubs), mock.patch.dict(os.environ, {KEY_VARIABLE: "x"}), self.assertRaises(KeyboardInterrupt):
            os.environ.pop("PYTHONDONTWRITEBYTECODE", None)
            cmd_generate(args)
        self.assertEqual(seen["PYTHONDONTWRITEBYTECODE"], "1")

    def test_harness_check_and_mirrors(self) -> None:
        env = {**os.environ, "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.invalid", "GIT_COMMITTER_NAME": "t",
               "GIT_COMMITTER_EMAIL": "t@example.invalid", "GIT_CONFIG_GLOBAL": os.devnull}

        def run(*args: str, cwd: Path) -> str:
            return subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True, text=True, env=env).stdout

        h = self.root / "h"
        (h / "gen").mkdir(parents=True)
        (h / GENERATOR_FILE).write_text("a\nb\n")
        (h / "gen" / "apply_patch.py").write_text("x\n")
        run("init", "-q", cwd=h)
        run("add", "-A", cwd=h)
        run("commit", "-qm", "c", cwd=h)
        head = run("rev-parse", "HEAD", cwd=h).strip()
        (h / GENERATOR_FILE).write_text("a\nc\n")
        patch = self.root / "p.patch"
        patch.write_text(run("diff", cwd=h))
        with self.assertRaises(SystemExit):
            check_harness(h, "0" * 40, patch)
        check_harness(h, head, patch)
        (h / GENERATOR_FILE).write_text("a\nd\n")
        with self.assertRaises(SystemExit):
            check_harness(h, head, patch)
        (h / GENERATOR_FILE).write_text("a\nc\n")
        (h / "gen" / "apply_patch.py").write_text("y\n")
        with self.assertRaises(SystemExit):
            check_harness(h, head, patch)
        run("clone", "-q", "--bare", str(h), str(self.root / "o__r.git"), cwd=self.root)
        got = mirror_env(self.root, {"o/r"}, [{"repo": "o/r", "instance_id": "i", "base_commit": head}])
        clone = subprocess.run(["git", "clone", "-q", "https://github.com/o/r.git", str(self.root / "c")], env={**env, **got}, capture_output=True)
        self.assertEqual(clone.returncode, 0, clone.stderr)
        with self.assertRaises(SystemExit):
            mirror_env(self.root, {"o/r"}, [{"repo": "o/r", "instance_id": "i", "base_commit": "0" * 40}])

    def test_nothing_is_generated_before_the_lock(self) -> None:
        for status, ok in (("draft", False), ("locked", True)):
            pre = self.root / "p.toml"
            pre.write_text(f'[study]\nstatus = "{status}"\nsdk_version = "3.6.1"\n')
            with mock.patch.object(fresh, "PREREGISTRATION", pre):
                if ok:
                    self.assertEqual(registered_sdk(), "3.6.1")
                else:
                    with self.assertRaises(SystemExit):
                        registered_sdk()

    def test_a_batch_outside_the_pool_is_refused(self) -> None:
        self.assertEqual(batch_ids(_entries(60), 1), [f"o__r-{i}" for i in range(50, 60)])
        for b in (-1, 2):
            with self.assertRaises(SystemExit):
                batch_ids(_entries(60), b)
        self.assertEqual((VALIDATED_REQUIRED, BATCH_SIZE), (408, 50))


# ---- Commands ----------------------------------------------------------------------


def registered_sdk() -> str:
    text = fresh.PREREGISTRATION.read_text()
    status = re.search(r'^status = "([^"]+)"', text, re.M)
    if status is None or status.group(1) == "draft":
        raise SystemExit("the pre-registration is a draft: nothing is generated before the lock")
    found = re.search(r'sdk_version = "([^"]+)"', text)
    if found is None:
        raise SystemExit("the pre-registration names no SDK version")
    return found.group(1)


def cmd_generate(args: argparse.Namespace) -> None:
    sdk_version = registered_sdk()
    if not os.environ.get(KEY_VARIABLE):
        raise SystemExit(f"{KEY_VARIABLE} is not set")
    entries, rows = pool(), load_rows(args.root)
    done = finals(args.root / "generation.jsonl")
    p = progress(entries, rows, done, runner_cells(args.runner_state))
    if p["stop"] is not None:
        raise SystemExit(f"the stopping rule holds ({p['stop']}): nothing more is generated")
    if args.batch != p["closed_batches"]:
        raise SystemExit(f"batch {p['closed_batches']} is next: a batch starts when the one before it is validated")
    patch_sha = check_harness(args.harness)
    installed = {d.metadata["Name"]: d.version for d in importlib.metadata.distributions()}
    check_environment(installed, LOCK.read_text())
    ids = batch_ids(entries, args.batch)
    batch_rows = [rows[i] for i in ids]
    env = {
        **os.environ,
        **mirror_env(args.mirrors, {r["repo"] for r in batch_rows}, batch_rows),
        "PATH": f"{Path(sys.executable).parent}{os.pathsep}{os.environ.get('PATH', '')}",
        "HF_HUB_OFFLINE": "1",
        # A `gen/__pycache__` left by a child would make the next batch's `check_harness` refuse.
        "PYTHONDONTWRITEBYTECODE": "1",
    }
    calls = (args.root / "calls.jsonl").resolve()
    append(args.root / "generation.jsonl", {
        "phase": "start", "batch": args.batch, "patch_sha256": patch_sha, "workers": args.workers,
        "max_calls": args.max_calls, **call_counts(calls),
    })
    run_batch(args.root, ids, rows, child_runner(args.harness.resolve(), sdk_version, env, calls, args.max_calls), args.workers)
    print(f"batch {args.batch}: {len(generated(ids, finals(args.root / 'generation.jsonl')))} of {len(ids)} generated")


def cmd_dataset(args: argparse.Namespace) -> None:
    entries, rows, done = pool(), load_rows(args.root), finals(args.root / "generation.jsonl")
    ids = batch_ids(entries, args.batch)
    if not complete(ids, done):
        raise SystemExit(f"batch {args.batch} is not complete")
    print(json.dumps(write_dataset(args.root / "batches" / f"b{args.batch:02d}", generated(ids, done), rows, done), indent=1))


def main() -> None:
    if "--test" in sys.argv:
        sys.argv = [a for a in sys.argv if a != "--test"]
        unittest.main()
        return
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    sub.add_parser("child")
    sub.add_parser("v1-plan", help="the plan under `validated_instance`, from v1's committed run (offline)")
    for name in ("rows", "generate", "dataset", "status", "freeze"):
        p = sub.add_parser(name)
        p.add_argument("--root", type=Path, required=True, help="run directory, outside the repository")
        if name in ("generate", "dataset"):
            p.add_argument("--batch", type=int, required=True)
        if name in ("generate", "status", "freeze"):
            p.add_argument("--runner-state", type=Path, required=True, help="run_fresh.py's fresh-state.jsonl")
        if name in ("generate", "freeze"):
            p.add_argument("--mirrors", type=Path, required=True, help="bare mirrors <org>__<repo>.git")
        if name == "generate":
            p.add_argument("--harness", type=Path, required=True)
            p.add_argument("--workers", type=int, default=4)
            p.add_argument("--max-calls", type=int, required=True, help="requests of the whole study, batches before this one included")
        if name == "freeze":
            p.add_argument("--out", type=Path, default=fresh.RESULTS_DIR / "generation.json")
    args = ap.parse_args()
    if args.cmd == "child":
        child_main()
    elif args.cmd == "v1-plan":
        print(json.dumps(v1_plan(), indent=1))
    elif args.cmd == "rows":
        cmd_rows(args.root)
    elif args.cmd == "generate":
        cmd_generate(args)
    elif args.cmd == "dataset":
        cmd_dataset(args)
    else:
        entries, rows = pool(), load_rows(args.root)
        done, cells = finals(args.root / "generation.jsonl"), runner_cells(args.runner_state)
        if args.cmd == "status":
            p = progress(entries, rows, done, cells)
            print(json.dumps({**{k: v for k, v in p.items() if k != "outcome"}, **call_counts(args.root / "calls.jsonl")}, indent=1))
            return
        if args.out.exists():
            raise SystemExit(f"{args.out} exists: a dataset is frozen once")
        doc = freeze(entries, rows, done, cells, args.root / "frozen", lambda row, tp: shape_of(args.mirrors, row, tp), lambda row: target_of(args.mirrors, row))
        doc["requests"] = call_counts(args.root / "calls.jsonl")
        with args.out.open("x") as f:
            f.write(json.dumps(doc, indent=1, sort_keys=True) + "\n")
        print(json.dumps(doc["dataset_sha256"], indent=1))


if __name__ == "__main__":
    main()
