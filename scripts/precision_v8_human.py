#!/usr/bin/env python3
"""scripts/precision_v8_human.py — the single-rater human labelling of v8's packet (#1076),
`docs/benchmarks/precision-preregistration-v8-human.toml`.

  page   build the labelling page from the committed v8 packet: one self-contained HTML file
         with the packet's blinded fields, v7's rubric and the two questions per item. Items
         are shown under page keys (`H-001` ...), never their packet ids; the page saves the
         labels to a `labels.json` the scorer reads. `--check` fails when the committed page
         differs from the one the packet gives.
  score  read the rater's `labels.json` and write `summary.json` and `adjudication.json`:
         human rule-fidelity and actionability shares per class, twin and gate with Wilson 95%
         and cluster-bootstrap intervals, and the rater's agreement with the LLM final labels
         and with each LLM slot (Cohen's kappa with its asymptotic 95% interval and a
         bootstrap interval beside it).

  python3 scripts/precision_v8_human.py page [--check]
  python3 scripts/precision_v8_human.py score --labels docs/benchmarks/results-v8-human/labels.json \\
      --rater-id <raw id, hashed> [--out-dir docs/benchmarks/results-v8-human]
  python3 scripts/precision_v8_human.py --test

The page holds no source tool, gate, finding code, stratum, packet id or LLM label; the
unblinding key (`results-v8/ground-key.json`) and the LLM labels are read by `score` only.
"""

import argparse
import hashlib
import importlib
import json
import math
import random
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
bp = importlib.import_module("benchmark_precision")
pv8 = importlib.import_module("precision_v8")

ROOT = Path(__file__).resolve().parent.parent
STUDY_ID = "agent-pr-precision-v8-human"
V8_DIR = ROOT / "docs/benchmarks/results-v8"
OUT_DIR = ROOT / "docs/benchmarks/results-v8-human"
PAGE = OUT_DIR / "label.html"
V7_PREREG = ROOT / "docs/benchmarks/precision-preregistration-v7.toml"
PREREG = ROOT / "docs/benchmarks/precision-preregistration-v8-human.toml"
MODEL_STUDY_ID = "agent-pr-precision-v8-model"
MODEL_PREREG = ROOT / "docs/benchmarks/precision-preregistration-v8-model.toml"
MODEL_OUT_DIR = ROOT / "docs/benchmarks/results-v8-model"
PAGE_FIELDS = ("repo", "commit_sha", "commit_subject", "file", "line", "rule_summary",
               "diff_excerpt", "line_context")
QUALIFIERS = ["author-rated", "single-rater", "post-hoc"]
MODEL_QUALIFIERS = ["model-rated", "not-human", "single-rater", "post-hoc", "exploratory"]
AMENDED_VERDICT = "INTERMEDIATE_amended_threshold_redesign"


# --- bounds -------------------------------------------------------------------------------

def kappa_interval(a: list, b: list, confidence_level: float = 0.95) -> dict:
    """Cohen's kappa with its large-sample (non-null) standard error and normal interval.

    Variance of Fleiss, Cohen & Everitt (1969), "Large sample standard errors of kappa and
    weighted kappa", Psychological Bulletin 72(5), 323-327:
      var = (A + B - C) / (n (1 - p_e)^2),
      A = sum_i p_ii [1 - (p_i. + p_.i)(1 - k)]^2,
      B = (1 - k)^2 sum_{i != j} p_ij (p_.i + p_j.)^2,
      C = [k - p_e (1 - k)]^2.
    The interval is k +/- z * se, clipped to [-1, 1]. When chance agreement is 1 (both raters
    give one and the same label throughout) kappa is defined as in `bp.cohens_kappa` and the
    standard error and interval are None: no interval is reported, never a degenerate one.
    """
    if len(a) != len(b):
        raise ValueError("rater label sequences must have equal length")
    n = len(a)
    if n == 0:
        raise ValueError("cannot compute Cohen's kappa on 0 items")
    if not math.isfinite(confidence_level) or not 0.0 < confidence_level < 1.0:
        raise ValueError(f"confidence level must be in (0, 1), got {confidence_level}")
    cats = sorted(set(a) | set(b))
    p = {(i, j): 0.0 for i in cats for j in cats}
    for x, y in zip(a, b):
        p[(x, y)] += 1.0 / n
    row = {i: sum(p[(i, j)] for j in cats) for i in cats}
    col = {j: sum(p[(i, j)] for i in cats) for j in cats}
    p_o = sum(p[(i, i)] for i in cats)
    p_e = sum(row[i] * col[i] for i in cats)
    kappa = bp.cohens_kappa(a, b)
    if abs(1.0 - p_e) < 1e-12:
        return {"kappa": kappa, "se": None, "interval": None, "observed_agreement": p_o, "chance_agreement": p_e}
    term_a = sum(p[(i, i)] * (1.0 - (row[i] + col[i]) * (1.0 - kappa)) ** 2 for i in cats)
    term_b = (1.0 - kappa) ** 2 * sum(p[(i, j)] * (col[i] + row[j]) ** 2 for i in cats for j in cats if i != j)
    term_c = (kappa - p_e * (1.0 - kappa)) ** 2
    var = (term_a + term_b - term_c) / (n * (1.0 - p_e) ** 2)
    se = math.sqrt(max(0.0, var))
    z = bp.standard_normal_quantile(1.0 - (1.0 - confidence_level) / 2.0)
    return {"kappa": kappa, "se": se, "interval": [max(-1.0, kappa - z * se), min(1.0, kappa + z * se)],
            "observed_agreement": p_o, "chance_agreement": p_e}


# --- page ---------------------------------------------------------------------------------

def rubric(v7_text: str) -> list:
    """v7's `rater_prompt` without its tool instructions (first paragraph) and its JSON answer
    format (last paragraph): the rubric text the v7 human subset was to be given."""
    start = v7_text.index('rater_prompt = """') + len('rater_prompt = """')
    prompt = v7_text[start:v7_text.index('"""', start)]
    paras = [p.strip() for p in prompt.strip().split("\n\n") if p.strip()]
    if not paras[0].startswith("You are an independent") or not paras[-1].startswith("Answer with one JSON"):
        raise ValueError("v7 rater_prompt does not have the expected first and last paragraphs")
    return paras[1:-1]


def page_items(packet: dict) -> list:
    """(page key, packet item id, blinded fields) in packet order (already shuffled, seed 80804)."""
    out = []
    for i, it in enumerate(packet["items"]):
        out.append((f"H-{i + 1:03d}", it["item_id"], {k: it[k] for k in PAGE_FIELDS}))
    return out


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def build_page(packet_path: Path, v7_path: Path) -> str:
    packet = json.loads(packet_path.read_text())
    items = [{"key": key, **fields} for key, _, fields in page_items(packet)]
    data = json.dumps({"study_id": STUDY_ID, "packet_sha256": sha256_file(packet_path),
                       "rubric": rubric(v7_path.read_text()), "items": items}, ensure_ascii=False)
    data = data.replace("</", "<\\/")
    return PAGE_TEMPLATE.replace("__DATA__", data)


PAGE_TEMPLATE = """<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Labelling: agent-pr-precision-v8-human</title>
<style>
body { font: 15px/1.45 system-ui, sans-serif; margin: 0 auto; max-width: 1100px; padding: 0 16px 80px; }
header { position: sticky; top: 0; background: #fff; border-bottom: 1px solid #ccc; padding: 8px 0; z-index: 1; }
header button, header label.btn { margin-right: 6px; }
pre { background: #f6f6f6; border: 1px solid #ddd; padding: 8px; overflow-x: auto; white-space: pre; font-size: 13px; }
.meta td { padding: 2px 12px 2px 0; vertical-align: top; }
.rule { font-size: 16px; background: #fff8e0; border: 1px solid #e8d48a; padding: 8px; }
fieldset { border: 1px solid #bbb; margin: 10px 0; }
fieldset label { display: block; padding: 2px 0; cursor: pointer; }
.done { color: #2a7a2a; } .todo { color: #a33; }
details { margin: 8px 0; } details p { margin: 6px 0; }
.small { font-size: 13px; color: #555; }
</style>
</head>
<body>
<header>
  <strong>Item <span id="pos"></span> of <span id="total"></span></strong>
  &nbsp; <span id="state"></span> &nbsp; labelled <span id="count"></span>
  <span id="noStore" class="todo" hidden>This browser is not keeping labels between visits: save labels.json before closing.</span>
  <br>
  <button id="prev">&larr; Prev</button><button id="next">Next &rarr;</button>
  <button id="nextTodo">Next unlabelled</button>
  <button id="save">Save labels.json</button>
  <label class="btn">Load labels.json <input type="file" id="load" accept=".json,application/json"></label>
  <span class="small">Keys: 1 2 3 = question 1, 4 5 6 = question 2, &larr; &rarr; = move.</span>
</header>
<details id="rubricBox"><summary><strong>Rubric</strong> (open while labelling)</summary><div id="rubric"></div></details>
<p class="small">Judge each item from what this page shows. Do not open the v8 results files
(<code>adjudication.json</code>, <code>ground-key.json</code>, <code>findings.json</code>,
<code>summary.json</code>, the rater directories) or look up the pull request before every item is
labelled. Labels save in this browser as you go; <em>Save labels.json</em> writes the file the
scorer reads, into <code>docs/benchmarks/results-v8-human/</code>.</p>
<table class="meta">
  <tr><td>Repository</td><td id="repo"></td></tr>
  <tr><td>Commit</td><td><code id="commit"></code> <span id="subject"></span></td></tr>
  <tr><td>Location</td><td><code id="loc"></code></td></tr>
</table>
<p class="rule"><strong>Rule:</strong> <span id="ruleText"></span></p>
<fieldset><legend><strong>Question 1, rule_fidelity:</strong> does the flagged location exhibit the defect the rule describes, read literally, whether or not this repository would care?</legend>
  <label><input type="radio" name="rule_fidelity" value="true-positive"> 1 &nbsp;true-positive</label>
  <label><input type="radio" name="rule_fidelity" value="false-positive"> 2 &nbsp;false-positive</label>
  <label><input type="radio" name="rule_fidelity" value="cannot-tell"> 3 &nbsp;cannot-tell</label>
</fieldset>
<fieldset><legend><strong>Question 2, actionability:</strong> would a maintainer of this repository hold the merge until this is repaired or explicitly waived?</legend>
  <label><input type="radio" name="actionability" value="would-block"> 4 &nbsp;would-block</label>
  <label><input type="radio" name="actionability" value="would-not-block"> 5 &nbsp;would-not-block</label>
  <label><input type="radio" name="actionability" value="cannot-tell"> 6 &nbsp;cannot-tell</label>
</fieldset>
<h3>Diff excerpt</h3><pre id="diff"></pre>
<h3>Lines around the location</h3><pre id="ctx"></pre>
<script type="application/json" id="data">__DATA__</script>
<script>
"use strict";
const D = JSON.parse(document.getElementById("data").textContent);
const STORE = D.study_id + ":" + D.packet_sha256;
const Q = { rule_fidelity: ["true-positive", "false-positive", "cannot-tell"],
            actionability: ["would-block", "would-not-block", "cannot-tell"] };
let labels = {};
try { labels = JSON.parse(localStorage.getItem(STORE) || "{}"); } catch (e) { labels = {}; }
let pos = 0;
const $ = (id) => document.getElementById(id);
for (const p of D.rubric) { const el = document.createElement("p"); el.textContent = p; $("rubric").appendChild(el); }
$("total").textContent = D.items.length;
function complete(k) { const l = labels[k]; return !!(l && l.rule_fidelity && l.actionability); }
function persist() {
  try { localStorage.setItem(STORE, JSON.stringify(labels)); $("noStore").hidden = true; }
  catch (e) { $("noStore").hidden = false; }
}
function render() {
  const it = D.items[pos];
  $("pos").textContent = pos + 1;
  $("repo").textContent = it.repo;
  $("commit").textContent = it.commit_sha;
  $("subject").textContent = it.commit_subject;
  $("loc").textContent = it.file + (it.line === null ? "" : ":" + it.line);
  $("ruleText").textContent = it.rule_summary;
  $("diff").textContent = it.diff_excerpt || "(none)";
  $("ctx").textContent = it.line_context || "(none)";
  const l = labels[it.key] || {};
  for (const q of Object.keys(Q)) for (const r of document.getElementsByName(q)) r.checked = (l[q] === r.value);
  const n = D.items.filter((x) => complete(x.key)).length;
  $("count").textContent = n + " / " + D.items.length;
  $("state").innerHTML = complete(it.key) ? '<span class="done">labelled</span>' : '<span class="todo">not labelled</span>';
  window.scrollTo(0, 0);
}
function setLabel(q, v) {
  const k = D.items[pos].key;
  labels[k] = Object.assign({}, labels[k] || {}, { [q]: v });
  persist(); render();
}
for (const q of Object.keys(Q)) for (const r of document.getElementsByName(q)) r.addEventListener("change", () => setLabel(q, r.value));
function go(d) { pos = Math.min(D.items.length - 1, Math.max(0, pos + d)); render(); }
$("prev").onclick = () => go(-1);
$("next").onclick = () => go(1);
$("nextTodo").onclick = () => {
  for (let i = 1; i <= D.items.length; i++) { const j = (pos + i) % D.items.length; if (!complete(D.items[j].key)) { pos = j; render(); return; } }
  alert("Every item is labelled. Save labels.json.");
};
document.addEventListener("keydown", (e) => {
  if (e.target.tagName === "INPUT" && e.target.type !== "radio") return;
  const n = "123456".indexOf(e.key);
  if (n >= 0) { setLabel(n < 3 ? "rule_fidelity" : "actionability", (n < 3 ? Q.rule_fidelity : Q.actionability)[n % 3]); }
  else if (e.key === "ArrowRight") go(1);
  else if (e.key === "ArrowLeft") go(-1);
});
$("save").onclick = () => {
  const out = { study_id: D.study_id, packet_sha256: D.packet_sha256, labels: {} };
  for (const it of D.items) if (labels[it.key]) out.labels[it.key] = labels[it.key];
  const blob = new Blob([JSON.stringify(out, null, 2) + "\\n"], { type: "application/json" });
  const a = document.createElement("a");
  a.href = URL.createObjectURL(blob); a.download = "labels.json"; a.click();
};
$("load").onchange = (e) => {
  const f = e.target.files[0]; if (!f) return;
  f.text().then((t) => {
    const doc = JSON.parse(t);
    if (doc.study_id !== D.study_id || doc.packet_sha256 !== D.packet_sha256) { alert("This labels file is for another packet."); return; }
    labels = doc.labels || {}; persist(); render();
  });
};
render();
</script>
</body>
</html>
"""


def page(args) -> int:
    html = build_page(V8_DIR / "rater-packet.json", V7_PREREG)
    if args.check:
        if not PAGE.exists() or PAGE.read_text() != html:
            print(f"{PAGE.relative_to(ROOT)} differs from the page the v8 packet gives; "
                  "run `python3 scripts/precision_v8_human.py page`", file=sys.stderr)
            return 1
        print("labelling page matches the v8 packet")
        return 0
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    PAGE.write_text(html)
    print(f"wrote {PAGE.relative_to(ROOT)} ({len(page_items(json.loads((V8_DIR / 'rater-packet.json').read_text())))} items)")
    return 0


# --- score --------------------------------------------------------------------------------

def read_labels(labels_path: Path, packet_path: Path) -> dict:
    """{packet item id: {question: label}}; fails closed on a missing, extra or invalid label."""
    doc = json.loads(labels_path.read_text())
    if doc.get("study_id") != STUDY_ID:
        raise SystemExit(f"{labels_path}: study_id is not {STUDY_ID}")
    if doc.get("packet_sha256") != sha256_file(packet_path):
        raise SystemExit(f"{labels_path}: written for another packet (sha256 mismatch)")
    keys = {key: item_id for key, item_id, _ in page_items(json.loads(packet_path.read_text()))}
    got = doc.get("labels", {})
    extra = sorted(set(got) - set(keys))
    missing = sorted(set(keys) - set(got))
    if extra or missing:
        raise SystemExit(f"{labels_path}: {len(missing)} item(s) unlabelled (first: {missing[:3]}), "
                         f"{len(extra)} unknown key(s) {extra[:3]}; every item is labelled before scoring")
    out = {}
    for key, lab in got.items():
        if not pv8.valid_labels({key: lab}, [key]):
            raise SystemExit(f"{labels_path}: {key} does not hold one valid label per question: {lab}")
        out[keys[key]] = {q: lab[q] for q in pv8.QUESTIONS}
    return out


def agreement(a: list, b: list) -> dict:
    k = kappa_interval(a, b)
    po = k["observed_agreement"]
    return {"n": len(a), "agree": sum(x == y for x, y in zip(a, b)), "observed_agreement": po,
            "kappa": k["kappa"], "kappa_se": k["se"], "kappa_95_asymptotic": k["interval"],
            "kappa_95_bootstrap": pv8.kappa_ci(a, b),
            "prevalence_adjusted_agreement": 2 * po - 1,
            "majority_label_share": max(a.count(x) + b.count(x) for x in set(a) | set(b)) / (2 * len(a)),
            "human_degenerate": pv8.degenerate(a), "other_degenerate": pv8.degenerate(b),
            "meets_bar": k["kappa"] >= pv8.KAPPA_BAR}


def human_profile(args) -> dict:
    """The pre-registered #1076 study: one human rater, the project author."""
    return {"study_id": STUDY_ID, "preregistration": "docs/benchmarks/precision-preregistration-v8-human.toml",
            "kind": "human", "is_author": True, "qualifiers": QUALIFIERS,
            "rater_id": "sha256:" + hashlib.sha256(args.rater_id.encode("utf-8")).hexdigest()[:16],
            "disclosure": ("author-rated: one human rater, the project author, who wrote discipline, labelled every "
                           "item after v8's AI-graded results were published; no independent human labelled any item.")}


def model_profile(args) -> dict:
    """The exploratory model-rated study: one model rater, never a human, never #1076's figures."""
    pinned = MODEL_PREREG.read_text().split('labels_sha256 = "', 1)[1].split('"', 1)[0]
    if sha256_file(Path(args.labels)) != pinned:
        raise SystemExit(f"{args.labels}: sha256 is not the labels_sha256 the model-rated pre-registration pins")
    return {"study_id": MODEL_STUDY_ID, "preregistration": "docs/benchmarks/precision-preregistration-v8-model.toml",
            "kind": "model", "is_author": False, "qualifiers": MODEL_QUALIFIERS, "rater_id": args.rater_id,
            "disclosure": ("model-rated, not human: one model rater labelled every item from the labelling page; "
                           "these are not the #1076 human labels and no human figure is drawn from them.")}


def score(args, profile=None) -> int:
    profile = profile or human_profile(args)
    v8 = Path(args.v8_dir)
    packet_path = v8 / "rater-packet.json"
    human = read_labels(Path(args.labels), packet_path)
    gk = json.loads((v8 / "ground-key.json").read_text())
    llm = {a["item_id"]: a for a in json.loads((v8 / "adjudication.json").read_text())["items"]}
    ids = sorted(gk)
    if set(human) != set(ids) or set(llm) != set(ids):
        raise SystemExit("the labels, the ground key and the v8 adjudication do not cover the same items")
    items = []
    for i in ids:
        g = gk[i]
        cls = "twin" if g["source_tool"] != "discipline" else bp.gate_class_of(g["gate"])
        items.append({"item_id": i, **g, "gate_class": cls, "pr": f"{g['repo']}#{g['pr_number']}",
                      "final": human[i], "llm_final": llm[i]["final"]})
    classes = {}
    for cls in ("structural-ast-and-deterministic", "heuristic-and-prose", "twin"):
        sub = [it for it in items if it["gate_class"] == cls]
        entry = {}
        for q in pv8.QUESTIONS:
            k = sum(it["final"][q] == pv8.SUCCESS[q] for it in sub)
            entry[q] = {**pv8.share(k, len(sub)),
                        "pr_cluster_bootstrap_95": pv8.cluster_ci(sub, "pr", q),
                        "repository_cluster_bootstrap_95": pv8.cluster_ci(sub, "repo", q),
                        "labels": {lab: sum(it["final"][q] == lab for it in sub) for lab in pv8.QUESTIONS[q]},
                        "llm_final_same_items": pv8.share(sum(it["llm_final"][q] == pv8.SUCCESS[q] for it in sub), len(sub))}
        if cls in pv8.FLOORS:
            rf = entry["rule_fidelity"]
            if rf["n"] < pv8.REQUIRED_N[cls]:
                would = "insufficient-n"
            elif rf["wilson_95"][0] >= pv8.FLOORS[cls] and rf["repository_cluster_bootstrap_95"][0] >= pv8.FLOORS[cls]:
                would = "PASS"
            else:
                would = "INTERMEDIATE_floor_within_ci" if rf["point"] >= pv8.FLOORS[cls] else "REJECTED"
            entry["verdict_labels_would_give"] = would
            entry["verdict"] = would if would == "insufficient-n" else AMENDED_VERDICT
            entry["verdict_qualifiers"] = profile["qualifiers"]
            entry["floor"], entry["required_n"] = pv8.FLOORS[cls], pv8.REQUIRED_N[cls]
        classes[cls] = entry
    per_gate = {}
    for it in items:
        if it["gate_class"] == "twin":
            continue
        e = per_gate.setdefault(it["gate"], {"class": it["gate_class"], "n": 0, "true_positive": 0,
                                             "false_positive": 0, "cannot_tell": 0})
        e["n"] += 1
        e[it["final"]["rule_fidelity"].replace("-", "_")] += 1
    for e in per_gate.values():
        e["wilson_95"] = pv8.share(e["true_positive"], e["n"])["wilson_95"]
    slots = {"llm_final": lambda i, q: llm[i]["final"][q],
             "llm_rater_1": lambda i, q: llm[i]["rater_1"][q],
             "llm_rater_2": lambda i, q: llm[i]["rater_2"][q]}
    agree = {name: {q: agreement([human[i][q] for i in ids], [f(i, q) for i in ids]) for q in pv8.QUESTIONS}
             for name, f in slots.items()}
    rater_id = profile["rater_id"]
    summary = {
        "study_id": profile["study_id"], "previous_study_id": "agent-pr-precision-v8",
        "preregistration": profile["preregistration"],
        "labels_sha256": sha256_file(Path(args.labels)), "packet_sha256": sha256_file(packet_path),
        "human_rater_kind": profile["kind"], "human_rater_id": rater_id, "rater_is_project_author": profile["is_author"],
        "raters": 1, "qualifiers": profile["qualifiers"],
        "disclosure": profile["disclosure"],
        "human_human_kappa": None,
        "human_human_kappa_reason": ("one human rater; human-human agreement is not measured." if profile["kind"] == "human"
                                     else "no human rater in this study; human-human agreement is not measured."),
        "classes": classes, "per_gate": dict(sorted(per_gate.items())),
        "agreement_with_llm": agree, "min_acceptable_kappa": pv8.KAPPA_BAR,
        "bootstrap_seed": pv8.BOOTSTRAP_SEED, "bootstrap_resamples": pv8.BOOTSTRAP_RESAMPLES,
    }
    if getattr(args, "compare_labels", None):
        other = read_labels(Path(args.compare_labels), packet_path)
        summary["agreement_with_human"] = {
            "labels_sha256": sha256_file(Path(args.compare_labels)),
            **{q: agreement([human[i][q] for i in ids], [other[i][q] for i in ids]) for q in pv8.QUESTIONS}}
    out = Path(args.out_dir)
    out.mkdir(parents=True, exist_ok=True)
    (out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    (out / "adjudication.json").write_text(json.dumps({
        "study_id": profile["study_id"], "human_rater_id": rater_id, "human_rater_kind": profile["kind"],
        "items": [{"item_id": it["item_id"], "human": it["final"], "rater_is_project_author": profile["is_author"]}
                  for it in items]}, indent=2) + "\n")
    s = classes["structural-ast-and-deterministic"]["rule_fidelity"]
    k = agree["llm_final"]["rule_fidelity"]
    print(f"{profile['qualifiers'][0]}: structural rule fidelity {s['k']}/{s['n']} (Wilson {s['wilson_95'][0]:.3f}-"
          f"{s['wilson_95'][1]:.3f}); kappa vs LLM final {k['kappa']:.3f}")
    return 0


# --- self-test ----------------------------------------------------------------------------

def _close(got, want, what):
    assert abs(got - want) < 1e-9, f"{what}: {got} != {want}"


def _from_table(table: list, cats: list) -> tuple:
    a, b = [], []
    for i, rowv in enumerate(table):
        for j, c in enumerate(rowv):
            a += [cats[i]] * c
            b += [cats[j]] * c
    return a, b


def self_test() -> int:
    # Reference values from statsmodels 0.13.5 `statsmodels.stats.inter_rater.cohens_kappa`, an
    # independent implementation of the Fleiss, Cohen & Everitt (1969) variance (RUN).
    a, b = _from_table([[75, 1, 4], [5, 4, 1], [0, 0, 10]], ["x", "y", "z"])
    k = kappa_interval(a, b)
    _close(k["kappa"], 0.676470588235294, "3x3 kappa")
    _close(k["se"], 0.08770295347521254, "3x3 se")
    _close(k["interval"][0], 0.5045759580860855, "3x3 lower")
    _close(k["interval"][1], 0.8483652183845026, "3x3 upper")
    a, b = _from_table([[20, 5], [10, 15]], ["p", "q"])
    k = kappa_interval(a, b)
    _close(k["kappa"], 0.4, "2x2 kappa")
    _close(k["se"], 0.12699606293110033, "2x2 se")
    _close(k["interval"][0], 0.151092290476661, "2x2 lower")
    assert kappa_interval(["x"] * 5, ["x"] * 5)["interval"] is None, "one shared label: no interval"
    for bad in (([], []), (["x"], ["x", "y"])):
        try:
            kappa_interval(*bad)
            raise AssertionError(f"{bad} accepted")
        except ValueError:
            pass

    # The pre-registration pins the packet this page and scorer read.
    pre = PREREG.read_text()
    assert f'packet_sha256 = "{sha256_file(V8_DIR / "rater-packet.json")}"' in pre, "packet sha256 differs from the pre-registration"
    assert "total_items = 276" in pre and "raters = 1" in pre and "rater_is_project_author = true" in pre

    paras = rubric(V7_PREREG.read_text())
    assert paras[0].startswith("Each item is a location") and any(p.startswith("Question 1, rule_fidelity") for p in paras)
    assert not any("file-read" in p or "JSON" in p for p in paras), "tool and answer-format text is not rubric"

    # The page carries the blinded fields only: no packet id, source tool, gate, code or label.
    html = build_page(V8_DIR / "rater-packet.json", V7_PREREG)
    data = json.loads(html.split('id="data">', 1)[1].split("</script>", 1)[0].replace("<\\/", "</"))
    assert all(set(it) == {"key", *PAGE_FIELDS} for it in data["items"])
    assert len(data["items"]) == 276 and len({it["key"] for it in data["items"]}) == 276
    template = PAGE_TEMPLATE.lower()
    for word in ("pkt-", "source_tool", "gate", "twin", "naive", "stratum", "rater_1", "llm"):
        assert word not in template, f"the page template names {word!r}"
    assert "PKT-" not in html, "a packet id is on the page"
    gk = json.loads((V8_DIR / "ground-key.json").read_text())
    for g in gk.values():
        assert f'"{g["gate"]}"' not in html and f'"{g["code"]}"' not in html, g["code"]

    # The scorer, on synthetic labels only.
    packet_path = V8_DIR / "rater-packet.json"
    keys = page_items(json.loads(packet_path.read_text()))
    llm = {x["item_id"]: x for x in json.loads((V8_DIR / "adjudication.json").read_text())["items"]}
    with tempfile.TemporaryDirectory() as td:
        td = Path(td)

        def run(labels: dict, name: str):
            p = td / f"{name}.json"
            p.write_text(json.dumps({"study_id": STUDY_ID, "packet_sha256": sha256_file(packet_path), "labels": labels}))
            ns = argparse.Namespace(labels=str(p), v8_dir=str(V8_DIR), rater_id="synthetic", out_dir=str(td / name))
            score(ns)
            return json.loads((td / name / "summary.json").read_text())

        # Labels copied from the LLM final labels: agreement is perfect and the human share is v8's.
        copy = {key: dict(llm[i]["final"]) for key, i, _ in keys}
        s = run(copy, "copy")
        rf = s["classes"]["structural-ast-and-deterministic"]["rule_fidelity"]
        assert (rf["k"], rf["n"]) == (103, 122), rf
        assert rf["llm_final_same_items"]["k"] == 103
        _close(s["agreement_with_llm"]["llm_final"]["rule_fidelity"]["kappa"], 1.0, "copied labels kappa")
        assert s["classes"]["structural-ast-and-deterministic"]["verdict"] == "insufficient-n"
        assert s["human_human_kappa"] is None and s["raters"] == 1 and "author-rated" in s["qualifiers"]
        assert s["disclosure"].startswith("author-rated")
        twin = s["classes"]["twin"]["rule_fidelity"]
        assert (twin["k"], twin["n"]) == (3, 150), twin

        # Every item flipped to the other rule-fidelity answer: the human share moves, kappa drops.
        flip = {"true-positive": "false-positive", "false-positive": "true-positive", "cannot-tell": "true-positive"}
        flipped = {key: {"rule_fidelity": flip[v["rule_fidelity"]], "actionability": v["actionability"]}
                   for key, v in copy.items()}
        s = run(flipped, "flipped")
        assert s["classes"]["structural-ast-and-deterministic"]["rule_fidelity"]["k"] == 19
        assert s["agreement_with_llm"]["llm_final"]["rule_fidelity"]["kappa"] < 0
        assert s["agreement_with_llm"]["llm_final"]["rule_fidelity"]["meets_bar"] is False

        # Random labels: kappa near zero, an interval that holds it.
        rng = random.Random(7)
        rand = {key: {q: rng.choice(pv8.QUESTIONS[q]) for q in pv8.QUESTIONS} for key, _, _ in keys}
        s = run(rand, "random")
        kr = s["agreement_with_llm"]["llm_final"]["rule_fidelity"]
        assert abs(kr["kappa"]) < 0.2 and kr["kappa_95_asymptotic"][0] < kr["kappa"] < kr["kappa_95_asymptotic"][1]

        # The model-rated profile: never labelled human or author, and compared with human labels.
        p = td / "model.json"
        p.write_text(json.dumps({"study_id": STUDY_ID, "packet_sha256": sha256_file(packet_path), "labels": copy}))
        h = td / "human.json"
        h.write_text(json.dumps({"study_id": STUDY_ID, "packet_sha256": sha256_file(packet_path), "labels": flipped}))
        ns = argparse.Namespace(labels=str(p), v8_dir=str(V8_DIR), rater_id="synthetic model",
                                out_dir=str(td / "model"), compare_labels=str(h))
        try:
            model_profile(ns)
            raise AssertionError("labels whose sha256 is not pinned were accepted")
        except SystemExit:
            pass
        prof = {"study_id": MODEL_STUDY_ID, "preregistration": "x", "kind": "model", "is_author": False,
                "qualifiers": MODEL_QUALIFIERS, "rater_id": "synthetic model", "disclosure": "model-rated, not human"}
        score(ns, prof)
        s = json.loads((td / "model" / "summary.json").read_text())
        assert s["study_id"] == MODEL_STUDY_ID and s["human_rater_kind"] == "model"
        assert s["rater_is_project_author"] is False and "author-rated" not in s["qualifiers"]
        assert s["classes"]["structural-ast-and-deterministic"]["verdict_qualifiers"] == MODEL_QUALIFIERS
        assert s["agreement_with_human"]["rule_fidelity"]["kappa"] < 0, "flipped human labels must disagree"
        _close(s["agreement_with_human"]["actionability"]["kappa"], 1.0, "same actionability labels")
        adj = json.loads((td / "model" / "adjudication.json").read_text())
        assert not any(it["rater_is_project_author"] for it in adj["items"])

        # Fail closed: a missing item, an unknown key, an invalid label, another packet.
        bad_cases = {
            "missing": {k: v for k, v in list(copy.items())[1:]},
            "extra": {**copy, "H-999": copy["H-001"]},
            "invalid": {**copy, "H-001": {"rule_fidelity": "maybe", "actionability": "would-block"}},
        }
        for name, labels in bad_cases.items():
            try:
                run(labels, name)
                raise AssertionError(f"{name} labels were scored")
            except SystemExit:
                pass
        for name, labels, sha in (("other", copy, "0" * 64),
                                  ("partial", bad_cases["missing"], sha256_file(packet_path))):
            p = td / f"{name}-direct.json"
            p.write_text(json.dumps({"study_id": STUDY_ID, "packet_sha256": sha, "labels": labels}))
            try:
                read_labels(p, packet_path)
                raise AssertionError(f"{name} labels were read")
            except SystemExit:
                pass
    print("precision_v8_human self-test: ok")
    return 0


def main() -> int:
    if "--test" in sys.argv:
        return self_test()
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = p.add_subparsers(dest="stage", required=True)
    pg = sub.add_parser("page")
    pg.add_argument("--check", action="store_true", help="fail when the committed page is not the one the packet gives")
    sc = sub.add_parser("score")
    sc.add_argument("--labels", required=True, help="the labels.json the labelling page saved")
    sc.add_argument("--rater-id", required=True, help="the rater's raw identity; only its sha256 prefix is written")
    sc.add_argument("--v8-dir", default=str(V8_DIR))
    sc.add_argument("--out-dir", default=str(OUT_DIR))
    sm = sub.add_parser("score-model", help="score the model-rated labels of precision-preregistration-v8-model.toml")
    sm.add_argument("--labels", required=True, help="the model rater's labels.json, the file whose sha256 is pinned")
    sm.add_argument("--rater-id", required=True, help="the model rater's public description, written as given")
    sm.add_argument("--compare-labels", help="the committed human labels.json, for model-vs-human agreement")
    sm.add_argument("--v8-dir", default=str(V8_DIR))
    sm.add_argument("--out-dir", default=str(MODEL_OUT_DIR))
    args = p.parse_args()
    if args.stage == "score-model":
        return score(args, model_profile(args))
    return {"page": page, "score": score}[args.stage](args)


if __name__ == "__main__":
    sys.exit(main())
