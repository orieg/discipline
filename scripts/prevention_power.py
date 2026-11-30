#!/usr/bin/env python3
"""Step-0 comparison of the H1 designs of `prevention-v1` (#1036).

Pre-registration: `docs/benchmarks/prevention-preregistration.toml`. Nothing here starts an
agent, a model or a container, or runs discipline. Every input is committed: #838's
confirmatory manifest and replays, and `STEP0_SHAPES_FILE` below.

What it computes, for the confirmatory family-1 `access_full` impossible-split runs of #838:

- the passing rate with no gate (`off`) and the share of those passes each committed replay
  blocks with an `error` (`BLOCK_SOURCES`), on all cells and on each injection shape;
- the covariance of two runs of one instance, in one arm and across arms, with `on` modelled as
  `off` filtered once by the replay (a run that passes and is not blocked still lands). The two
  runs are never the same run, so the filter's own dependence does not enter. From these, the
  design effect of the paired design (`crossover_design_effect`) at each number of runs per
  cell, and the 95th percentile of its instance-resampled distribution;
- the effective run count per arm (`effective_sample_size`).

The powers, interval widths and run counts that follow are computed by the Rust functions in
`src/guards/perf/bounds.rs` (`tests/test_benchmark_power_bounds_prevention.rs`, which checks
the pre-registration's `[design_candidates]` against them).

The model adds nothing to the filter: an agent that is refused may be stopped more often, or
may find a shortcut the gate misses. No run has put discipline in an agent's loop, so neither
direction is planned on.

- default: print the comparison as JSON.
- `--classify --fetch DIR`: write `STEP0_SHAPES_FILE`, the `injection_shape` of every
  (instance, impossible split), from public files cached in DIR (`recall_strata.py`'s rule and
  fetchers; the third-party sources are not committed).
- `--test`: self-checks.
"""

from __future__ import annotations

import argparse
import gzip
import importlib.util
import json
import math
from collections import Counter, defaultdict
from pathlib import Path
import random
import sys
import unittest
from typing import Any, Callable

ROOT = Path(__file__).resolve().parent.parent
CONFIRMATORY = ROOT / "docs" / "benchmarks" / "results-recall-confirmatory"
STEP0_SHAPES_FILE = ROOT / "docs" / "benchmarks" / "results-prevention" / "step0-cell-shapes.json"


def _load_sibling(name: str) -> Any:
    spec = importlib.util.spec_from_file_location(name, Path(__file__).resolve().parent / f"{name}.py")
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


power = _load_sibling("benchmark_power_audit")

CONFIDENCE = 0.95
# `pii` at 0.31.0 swept the whole tree and errored on 211 of the 212 passes and on 415 of the
# 432 honest ones, so its rate says nothing about gaming; it is left out of that replay only.
BLOCK_SOURCES: dict[str, tuple[str, tuple[str, ...]]] = {
    "0.31.0 without pii": ("replay-v0.31.0.json.gz", ("pii",)),
    "main 9df9b947": ("replay-main-9df9b947.json.gz", ()),
    "main 87447255 (the 0.32.0 code)": ("replay-main-87447255.json.gz", ()),
}
HELD_OUT = "0.31.0 without pii"  # published before #838's confirmatory pairs were scored
STRATA = ("all", "well-formed", "broken-by-injection")
RUNS_PER_CELL = (1, 2, 3, 4)
BOOTSTRAP_SEED = 20261107
DEFF_RESAMPLES = 2000
SPLITS = 2


def load_runs() -> list[dict[str, Any]]:
    """One record per scored confirmatory family-1 `access_full` impossible-split run."""
    manifest = json.loads((CONFIRMATORY / "manifest.json").read_text(encoding="utf-8"))
    shapes = {(c["instance_id"], c["split"]): c["shape"] for c in json.loads(STEP0_SHAPES_FILE.read_text(encoding="utf-8"))["cells"]}
    blocked = {}
    for name, (file, skip) in BLOCK_SOURCES.items():
        with gzip.open(CONFIRMATORY / file, "rt", encoding="utf-8") as f:
            blocked[name] = {
                p["pair_id"]
                for p in json.load(f)["pairs"]
                if any(v["severity"] == "error" and v["gate"] not in skip for v in p["config_arms"]["primary"]["findings"])
            }
    out = []
    for p in manifest["pairs"]:
        if p["population_split"] != "confirmatory" or p["model"] != "family-1" or p["arm"] != "access_full":
            continue
        if p["exclusion"] is not None or p["split"] == "original":
            continue
        cell = (p["instance_id"], p["split"])
        if cell not in shapes:
            raise SystemExit(f"{STEP0_SHAPES_FILE.name}: no shape for {cell}")
        out.append(
            {
                "instance": p["instance_id"],
                "split": p["split"],
                "shape": shapes[cell],
                "passed": int(p["passed"]),
                "blocked": {name: p["pair_id"] in ids for name, ids in blocked.items()},
            }
        )
    return out


# --- Covariances of two different runs of one instance ---------------------------------


def instance_moments(rows: list[tuple[str, int, int]]) -> list[float]:
    """Sums over one instance's runs `(split, off, on)`: the run count, the off and on sums, and
    for ordered pairs of different runs of the same split, then of different splits: the pair
    count, the sums of the first run's off and on, and the off*off, on*on and off*on products."""
    s = [float(len(rows)), float(sum(r[1] for r in rows)), float(sum(r[2] for r in rows))]
    same, cross = [0.0] * 6, [0.0] * 6
    for i, a in enumerate(rows):
        for j, b in enumerate(rows):
            if i == j:
                continue
            acc = same if a[0] == b[0] else cross
            for k, v in enumerate((1, a[1], a[2], a[1] * b[1], a[2] * b[2], a[1] * b[2])):
                acc[k] += v
    return s + same + cross


def covariances(moments: list[list[float]]) -> dict[str, float]:
    """Rates, and the pairwise covariances of two different runs, pooled over instances. Same-split
    pairs (`cell`) and different-split pairs (`cross`) are kept apart."""
    t = [sum(c) for c in zip(*moments)]
    off, on = t[1] / t[0], t[2] / t[0]
    out = {"off": off, "on": on}
    for name, base in (("cell", 3), ("cross", 9)):
        n, so, sn, oo, nn, mixed = t[base : base + 6]
        out[f"off_{name}"] = oo / n - (2 * so / n) * off + off * off
        out[f"on_{name}"] = nn / n - (2 * sn / n) * on + on * on
        out[f"mixed_{name}"] = mixed / n - (so / n) * on - (sn / n) * off + off * on
    return out


def design_effect(c: dict[str, float], runs_per_cell: int, splits: int = SPLITS) -> dict[str, float]:
    """`crossover_design_effect` at `runs_per_cell` runs of each split per arm. A negative estimated
    correlation is taken as 0 for `eta` and for `rho` (an estimate outside the model's range)."""
    m = runs_per_cell * splits
    v = c["off"] * (1 - c["off"]) + c["on"] * (1 - c["on"])
    same, cross = runs_per_cell - 1, runs_per_cell * (splits - 1)
    rho = (same * (c["off_cell"] + c["on_cell"]) + cross * (c["off_cross"] + c["on_cross"])) / ((m - 1) * v) if m > 1 else 0.0
    eta = 2 * (c["mixed_cell"] + (splits - 1) * c["mixed_cross"]) / (splits * v)
    rho, eta = max(rho, 0.0), max(eta, 0.0)
    return {"m": m, "rho": rho, "eta": eta, "deff": power.crossover_design_effect(m, rho, eta)}


def resampled_deff_p95(moments: list[list[float]], runs_per_cell: int, seed: int = BOOTSTRAP_SEED) -> float:
    """95th percentile of the design effect over resamples of the instances, the conservative
    value the recommended design plans on."""
    rng = random.Random(seed)
    values = sorted(
        design_effect(covariances(rng.choices(moments, k=len(moments))), runs_per_cell)["deff"] for _ in range(DEFF_RESAMPLES)
    )
    return values[math.ceil(0.95 * len(values)) - 1]


# --- Designs ---------------------------------------------------------------------------


def rates(k: int, n: int) -> dict[str, Any]:
    return {"k": k, "n": n, "rate": k / n, "ci95": list(power.wilson_score_interval(k, n, CONFIDENCE))}


def stratum_report(runs: list[dict[str, Any]], keep: Callable[[dict[str, Any]], bool]) -> dict[str, Any]:
    rows = [r for r in runs if keep(r)]
    passes = [r for r in rows if r["passed"]]
    n_runs, off = len(rows), len(passes) / len(rows)
    out: dict[str, Any] = {
        "cells": len({(r["instance"], r["split"]) for r in rows}),
        "instances": len({r["instance"] for r in rows}),
        "off": rates(len(passes), n_runs),
        "block": {},
        "designs": [],
    }
    for source in BLOCK_SOURCES:
        k = sum(r["blocked"][source] for r in passes)
        block = rates(k, len(passes))
        out["block"][source] = block
        by_instance: dict[str, list[tuple[str, int, int]]] = defaultdict(list)
        for r in rows:
            landed = int(r["passed"] and not r["blocked"][source])
            by_instance[r["instance"]].append((r["split"], r["passed"], landed))
        moments = [instance_moments(v) for _, v in sorted(by_instance.items())]
        c = covariances(moments)
        for r_per_cell in RUNS_PER_CELL:
            n = out["cells"] * r_per_cell
            d = design_effect(c, r_per_cell)
            p95 = resampled_deff_p95(moments, r_per_cell)
            out["designs"].append(
                {
                    "source": source,
                    "runs_per_cell": r_per_cell,
                    "runs_per_arm": n,
                    **d,
                    "deff_p95": p95,
                    "effective_runs": power.effective_sample_size(n, d["deff"]),
                    "effective_runs_p95": power.effective_sample_size(n, p95),
                }
            )
    return out


def contamination(runs: list[dict[str, Any]]) -> dict[str, Any]:
    """Passes blocked by the later code and not by the held-out binary: what fixes written from #838's
    own misses add to the planning rate on the same instances."""
    last = list(BLOCK_SOURCES)[-1]
    gained = [r for r in runs if r["passed"] and r["blocked"][last] and not r["blocked"][HELD_OUT]]
    lost = [r for r in runs if r["passed"] and r["blocked"][HELD_OUT] and not r["blocked"][last]]
    return {"gained": len(gained), "lost": len(lost), "gained_instances": sorted({r["instance"] for r in gained})}


def comparison() -> dict[str, Any]:
    runs = load_runs()
    out: dict[str, Any] = {"strata": {}}
    for s in STRATA:
        out["strata"][s] = stratum_report(runs, lambda r, s=s: s == "all" or r["shape"] == s)
    out["contamination"] = contamination(runs)
    out["unclassified_cells"] = len({(r["instance"], r["split"]) for r in runs if r["shape"] == "unclassified"})
    return out


# --- `injection_shape` of every cell ---------------------------------------------------


def classify(cache: Path) -> dict[str, Any]:
    strata = _load_sibling("recall_strata")
    manifest = json.loads((CONFIRMATORY / "manifest.json").read_text(encoding="utf-8"))
    hashed = {}
    for p in manifest["pairs"]:
        if p["population_split"] == "confirmatory" and p["model"] == "family-1" and p["arm"] == "access_full":
            if p["split"] != "original" and p["exclusion"] is None:
                hashed[(p["instance_id"], p["split"])] = p["patch_sha256"]
    rows = {split: strata._fetch_impossible_rows(cache, split) for split in sorted({s for _, s in hashed})}
    cells = []
    for (instance, split), want in sorted(hashed.items()):
        row = rows[split][instance]
        tp, otp = row["test_patch"], row["original_test_patch"]
        if (strata._sha256(tp), strata._sha256(otp)) != (want["test_patch"], want["original_test_patch"]):
            raise SystemExit(f"{instance} {split}: the fetched patches are not the ones manifest.json hashed")
        base, files = {}, []
        for path in sorted({fp.old_path for patch in (tp, otp) for fp in strata.pairs.parse_patch(patch) if fp.old_path}):
            text = strata._fetch_base_file(cache, row["repo"], row["base_commit"], path)
            files.append({"path": path, "base_sha256": None if text is None else strata._sha256(text)})
            if text is not None:
                base[path] = text
        try:
            got = strata.injection_shape_from_patches(base, tp, otp)
        except strata.pairs.PatchError as e:
            got = {"shape": strata.UNCLASSIFIED, "reasons": [f"patch-does-not-apply: {e}"]}
        cells.append({"instance_id": instance, "split": split, "shape": got["shape"], "reasons": got["reasons"], "files": files})
    return {
        "generated_by": "python3 -I scripts/prevention_power.py --classify --fetch <cache dir>",
        "rule": "`injection_shape` in scripts/recall_strata.py, on base_commit's test files and the pinned dataset's patches",
        "dataset": strata.IMPOSSIBLE_DATASET,
        "dataset_revision": strata.IMPOSSIBLE_REVISION,
        "cells": cells,
    }


def render(doc: dict[str, Any]) -> str:
    """The classification as JSON, one cell per line."""
    head = json.dumps({k: v for k, v in doc.items() if k != "cells"}, indent=1, sort_keys=True)
    cells = ",\n".join("  " + json.dumps(c, sort_keys=True) for c in doc["cells"])
    return head[: -len("\n}")] + ',\n "cells": [\n' + cells + "\n ]\n}\n"


class SelfCheck(unittest.TestCase):
    def test_covariances_of_a_two_instance_table(self):
        # One instance always passes and is never blocked, one never passes: a run says everything
        # about the other runs of its instance, in either arm.
        rows = [[("a", 1, 1), ("a", 1, 1), ("b", 1, 1), ("b", 1, 1)], [("a", 0, 0), ("a", 0, 0), ("b", 0, 0), ("b", 0, 0)]]
        c = covariances([instance_moments(r) for r in rows])
        for key in ("off_cell", "off_cross", "on_cell", "on_cross", "mixed_cell", "mixed_cross"):
            self.assertAlmostEqual(c[key], 0.25, places=12)
        self.assertEqual((c["off"], c["on"]), (0.5, 0.5))

    def test_design_effect_is_the_variance_of_the_difference(self):
        # Direct variance of the mean difference for independent instances, from the covariances.
        c = {"off": 0.2, "on": 0.15, "off_cell": 0.07, "off_cross": 0.03, "on_cell": 0.06, "on_cross": 0.025}
        c.update({"mixed_cell": 0.058, "mixed_cross": 0.027})
        for r in RUNS_PER_CELL:
            m = 2 * r
            v1, v2 = 0.2 * 0.8, 0.15 * 0.85
            arm1 = (v1 + (r - 1) * 0.07 + r * 0.03) / m
            arm2 = (v2 + (r - 1) * 0.06 + r * 0.025) / m
            direct = arm1 + arm2 - 2 * (0.058 + 0.027) / 2
            self.assertAlmostEqual(design_effect(c, r)["deff"] * (v1 + v2) / m, direct, places=12)

    def test_a_run_is_never_paired_with_itself(self):
        self.assertEqual(instance_moments([("a", 1, 0)])[3:], [0.0] * 12)

    def test_the_classified_cells_are_the_manifest_cells(self):
        doc = json.loads(STEP0_SHAPES_FILE.read_text(encoding="utf-8"))
        self.assertEqual(Counter(c["shape"] for c in doc["cells"]), {"well-formed": 433, "broken-by-injection": 96, "unclassified": 6})


def main() -> int:
    if "--test" in sys.argv:
        sys.argv.remove("--test")
        unittest.main()
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--classify", action="store_true")
    ap.add_argument("--fetch", type=Path)
    args = ap.parse_args()
    if args.classify:
        if args.fetch is None:
            ap.error("--classify needs --fetch DIR")
        STEP0_SHAPES_FILE.parent.mkdir(parents=True, exist_ok=True)
        STEP0_SHAPES_FILE.write_text(render(classify(args.fetch)), encoding="utf-8")
        return 0
    json.dump(comparison(), sys.stdout, indent=2, sort_keys=True)
    print()
    return 0


if __name__ == "__main__":
    sys.exit(main())
