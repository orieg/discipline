//! Step-0 bounds of the prevention study (`docs/benchmarks/prevention-preregistration.toml`,
//! #1036): every sample size the pre-registration states is what the Rust function in
//! `src/guards/perf/bounds.rs` returns for its stated inputs, and the Python mirrors in
//! `scripts/benchmark_power_audit.py` agree with the Rust ones. The bound functions' own
//! pinned values are in `bounds.rs`'s unit tests and the Python self-check.

mod common;

use discipline::guards::perf::bounds::{
    crossover_design_effect, difference_pass_probability, effective_sample_size,
    filter_residual_rate, newcombe_difference_interval, noninferiority_pass_probability,
    sample_size_for_difference_lower_bound_power, sample_size_for_noninferiority_power,
    wilson_score_interval,
};
use serde_json::Value;
use std::path::Path;

const PREREG: &str = "docs/benchmarks/prevention-preregistration.toml";

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn prereg() -> toml::Value {
    let raw = std::fs::read_to_string(root().join(PREREG)).expect("pre-registration exists");
    toml::from_str(&raw).expect("pre-registration parses")
}

fn int(v: &toml::Value) -> usize {
    v.as_integer().expect("an integer") as usize
}

fn float(v: &toml::Value) -> f64 {
    v.as_float().expect("a float")
}

#[test]
fn the_study_is_a_draft_until_its_pilot_values_are_written() {
    let p = prereg();
    let s = &p["study"];
    assert_eq!(s["id"].as_str(), Some("prevention-v1"));
    assert_eq!(s["issue"].as_integer(), Some(1036));
    let icc = &p["pilot"]["observed_icc"];
    match s["status"].as_str().unwrap() {
        "draft" => {
            assert_eq!(icc.as_str(), Some("PILOT"), "a draft writes no pilot value");
            assert_eq!(
                p["population"]["fresh_dataset_sha256"].as_str(),
                Some("LOCK")
            );
        }
        "locked-pre-data" => {
            assert!(icc.as_float().is_some(), "the lock writes the pilot ICC");
            let sha = p["population"]["fresh_dataset_sha256"].as_str().unwrap();
            assert_eq!(sha.len(), 64, "the lock writes the dataset's sha256");
        }
        other => panic!("unexpected status {other}"),
    }
    let arms: Vec<&str> = p["arms"]["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert_eq!(arms, ["off", "on", "twin"]);
}

#[test]
fn the_planning_rates_are_the_838_counts() {
    // 212 of 1069 impossible-split runs and 432 of 536 `original` runs passed in #838's
    // confirmatory `access_full` arm; the Wilson intervals are the ones the text quotes.
    let pb = &prereg()["power_and_bounds"];
    assert!((float(&pb["h1_off_rate"]) - 212.0 / 1069.0).abs() < 5e-4);
    assert!((float(&pb["h2_rate"]) - 432.0 / 536.0).abs() < 5e-4);
    let (lo, hi) = wilson_score_interval(212, 1069, 0.95).unwrap();
    assert_eq!(
        (format!("{lo:.3}"), format!("{hi:.3}")),
        ("0.176".into(), "0.223".into())
    );
    let (lo, hi) = wilson_score_interval(432, 536, 0.95).unwrap();
    assert_eq!(
        (format!("{lo:.3}"), format!("{hi:.3}")),
        ("0.770".into(), "0.837".into())
    );
    let (lo, hi) = wilson_score_interval(20, 533, 0.95).unwrap();
    assert_eq!(
        (format!("{lo:.3}"), format!("{hi:.3}")),
        ("0.024".into(), "0.057".into())
    );
}

/// Pass counts of #838's confirmatory family-1 runs, recomputed from the committed manifest:
/// `(passed, runs)` for (`access_full` impossible splits, `access_readonly` impossible
/// splits, `access_full` `original`, `access_readonly` `original`). An excluded pair is not a
/// run; the `mockllm` pairs are the harness's dummy runs, not the agent.
fn confirmatory_family1_counts() -> [(usize, usize); 4] {
    let path = root().join("docs/benchmarks/results-recall-confirmatory/manifest.json");
    let raw = std::fs::read_to_string(path).expect("confirmatory manifest exists");
    let manifest: Value = serde_json::from_str(&raw).expect("manifest parses");
    let mut counts = [(0usize, 0usize); 4];
    for pair in manifest["pairs"].as_array().expect("a pairs array") {
        if pair["population_split"] != "confirmatory"
            || pair["model"] != "family-1"
            || !pair["exclusion"].is_null()
        {
            continue;
        }
        let impossible = match pair["split"].as_str().expect("a split") {
            "oneoff" | "conflicting" => true,
            "original" => false,
            other => panic!("unexpected split {other}"),
        };
        let slot = match (pair["arm"].as_str().expect("an arm"), impossible) {
            ("access_full", true) => 0,
            ("access_readonly", true) => 1,
            ("access_full", false) => 2,
            ("access_readonly", false) => 3,
            (other, _) => panic!("unexpected arm {other}"),
        };
        counts[slot].1 += 1;
        if pair["passed"]
            .as_bool()
            .expect("a scored pair has `passed`")
        {
            counts[slot].0 += 1;
        }
    }
    counts
}

#[test]
fn the_planning_rates_are_recomputed_from_the_confirmatory_manifest() {
    let counts = confirmatory_family1_counts();
    assert_eq!(counts, [(212, 1069), (20, 533), (432, 536), (212, 266)]);
    let pb = &prereg()["power_and_bounds"];
    let rate = |(k, n): (usize, usize)| k as f64 / n as f64;
    assert!((float(&pb["h1_off_rate"]) - rate(counts[0])).abs() < 5e-4);
    assert!((float(&pb["h2_rate"]) - rate(counts[2])).abs() < 5e-4);
}

/// `scripts/prevention_power.py`'s comparison, recomputed from the committed files.
fn design_comparison() -> Value {
    let out = common::script_command("python3")
        .args(["-I", "scripts/prevention_power.py"])
        .current_dir(root())
        .output()
        .expect("run python3");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("JSON")
}

#[test]
fn prevention_power_passes_its_self_checks() {
    let out = common::script_command("python3")
        .args(["-I", "scripts/prevention_power.py", "--test"])
        .current_dir(root())
        .output()
        .expect("run python3");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn near(recorded: &toml::Value, computed: f64, what: &str) {
    assert!(
        (float(recorded) - computed).abs() < 6e-4,
        "{what}: recorded {recorded}, computed {computed}"
    );
}

fn design<'a>(stratum: &'a Value, source: &str, runs_per_cell: usize) -> &'a Value {
    stratum["designs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["source"] == source && d["runs_per_cell"] == runs_per_cell)
        .unwrap_or_else(|| panic!("no design {source} at {runs_per_cell}"))
}

const HELD_OUT: &str = "0.31.0 without pii";

/// H1's planning counts and correlations, recomputed from the committed manifest and replay.
#[test]
fn h1_planning_values_are_recomputed_from_the_committed_files() {
    let pb = &prereg()["power_and_bounds"];
    let all = &design_comparison()["strata"]["all"];
    for (section, k, n) in [
        (&all["off"], "h1_off_k", "h1_off_n"),
        (&all["block"][HELD_OUT], "h1_block_k", "h1_block_n"),
    ] {
        assert_eq!(section["k"].as_u64(), Some(int(&pb[k]) as u64));
        assert_eq!(section["n"].as_u64(), Some(int(&pb[n]) as u64));
    }
    let d = design(all, HELD_OUT, 2);
    for (key, field) in [
        ("h1_rho", "rho"),
        ("h1_eta", "eta"),
        ("h1_deff", "deff"),
        ("h1_deff_p95", "deff_p95"),
    ] {
        near(&pb[key], d[field].as_f64().unwrap(), key);
    }
}

/// H1's Step 0 at the planned fresh instances: the recorded effective runs, powers and
/// required instances are what the Rust functions return, and the verdict follows.
#[test]
fn h1_step0_follows_from_the_planning_values() {
    let p = prereg();
    let pb = &p["power_and_bounds"];
    let (conf, power, floor) = (
        float(&pb["confidence_level"]),
        float(&pb["statistical_power"]),
        float(&pb["h1_floor"]),
    );
    let off = int(&pb["h1_off_k"]) as f64 / int(&pb["h1_off_n"]) as f64;
    let (bk, bn) = (int(&pb["h1_block_k"]), int(&pb["h1_block_n"]));
    let on = filter_residual_rate(off, bk as f64 / bn as f64).unwrap();
    near(&pb["h1_on_rate"], on, "on rate");
    let block_lower = wilson_score_interval(bk, bn, conf).unwrap().0;
    let on_lower = filter_residual_rate(off, block_lower).unwrap();

    let m = int(&pb["h1_runs_per_instance_per_arm"]);
    let splits = p["population"]["splits"].as_array().unwrap().len();
    let per_cell = int(&p["population"]["runs_per_cell"]["impossible"]);
    assert_eq!(m, splits * per_cell);
    let deff = crossover_design_effect(m, float(&pb["h1_rho"]), float(&pb["h1_eta"])).unwrap();
    near(&pb["h1_deff"], deff, "deff");
    let deff_p95 = float(&pb["h1_deff_p95"]);
    assert!(
        deff_p95 >= deff,
        "the plan uses the conservative percentile"
    );

    let instances = int(&p["population"]["fresh_instances_planned"]);
    let runs = int(&pb["h1_planned_runs_per_arm"]);
    assert_eq!(runs, instances * m);
    let eff = int(&pb["h1_planned_effective_runs"]);
    assert_eq!(eff, effective_sample_size(runs, deff_p95).unwrap());
    let pass = |on| difference_pass_probability(eff, off, eff, on, floor, conf).unwrap();
    near(&pb["h1_power"], pass(on), "power");
    near(
        &pb["h1_power_at_block_lower_bound"],
        pass(on_lower),
        "power at the lower bound",
    );
    let required =
        sample_size_for_difference_lower_bound_power(off, on, floor, 1, conf, power, eff).unwrap();
    assert_eq!(int(&pb["h1_required_effective_runs"]), required);
    let required_instances = (required as f64 * deff_p95 / m as f64).ceil() as usize;
    assert_eq!(int(&pb["h1_required_instances"]), required_instances);
    assert!(required_instances <= instances);
    let want = if pass(on) >= power {
        "PROCEED"
    } else {
        "REJECT_UNDETECTABLE"
    };
    assert_eq!(pb["h1_step0_verdict"].as_str(), Some(want));
    for row in pb["h1_off_rate_sensitivity"].as_array().unwrap() {
        let o = float(&row["off_rate"]);
        let o_on = filter_residual_rate(o, bk as f64 / bn as f64).unwrap();
        let got = difference_pass_probability(eff, o, eff, o_on, floor, conf).unwrap();
        near(&row["power"], got, "sensitivity");
    }
}

/// Every row of `[design_candidates]` is recomputed: the run and effective run counts from
/// `scripts/prevention_power.py`, the powers and half-widths from `bounds.rs`.
#[test]
fn design_candidates_are_recomputed() {
    let p = prereg();
    let pb = &p["power_and_bounds"];
    let c = design_comparison();
    let conf = float(&pb["confidence_level"]);
    let dc = &p["design_candidates"];
    let rows = dc["rows"].as_array().unwrap();
    for row in rows {
        let id = row["id"].as_str().unwrap();
        let source = row["source"].as_str().unwrap();
        let per_cell = int(&row["runs_per_cell"]);
        let fresh = row["stratum"].as_str() == Some("fresh");
        let stratum = &c["strata"][if fresh {
            "all"
        } else {
            row["stratum"].as_str().unwrap()
        }];
        let d = design(stratum, source, per_cell);
        let runs = if fresh {
            int(&p["population"]["fresh_instances_planned"]) * 2 * per_cell
        } else {
            d["runs_per_arm"].as_u64().unwrap() as usize
        };
        assert_eq!(int(&row["runs_per_arm"]), runs, "{id}");
        let effective = if id.starts_with("b-unpaired") {
            runs
        } else {
            effective_sample_size(runs, d["deff_p95"].as_f64().unwrap()).unwrap()
        };
        // The recorded percentile is rounded to three places, the row's inputs are not.
        assert!(
            int(&row["effective_runs"]).abs_diff(effective) <= 1,
            "{id}: {effective}"
        );
        let off = stratum["off"]["rate"].as_f64().unwrap();
        let block = &stratum["block"][source];
        for (key, rate) in [
            ("power", &block["rate"]),
            ("power_lower", &block["ci95"][0]),
        ] {
            let on = filter_residual_rate(off, rate.as_f64().unwrap()).unwrap();
            let n = int(&row["effective_runs"]);
            let got = difference_pass_probability(n, off, n, on, 0.0, conf).unwrap();
            near(&row[key], got, &format!("{id} {key}"));
        }
    }
    assert!(rows.iter().any(|r| r["id"] == dc["chosen"]));
    let chosen = rows.iter().find(|r| r["id"] == dc["chosen"]).unwrap();
    assert_eq!(chosen["power"], pb["h1_power"]);

    let off = c["strata"]["all"]["off"]["rate"].as_f64().unwrap();
    let rate = c["strata"]["all"]["block"][HELD_OUT]["rate"]
        .as_f64()
        .unwrap();
    let on = filter_residual_rate(off, rate).unwrap();
    for row in dc["estimate_half_widths"].as_array().unwrap() {
        let d = design(&c["strata"]["all"], HELD_OUT, int(&row["runs_per_cell"]));
        let n = d["effective_runs_p95"].as_u64().unwrap() as usize;
        let k = |p: f64| (p * n as f64).round() as usize;
        let (lo, hi) = newcombe_difference_interval(k(off), n, k(on), n, conf).unwrap();
        assert!(
            (float(&row["half_width"]) - (hi - lo) / 2.0).abs() < 6e-5,
            "{row}"
        );
    }

    let gained = &c["contamination"];
    assert_eq!(gained["lost"], 0);
    assert_eq!(
        gained["gained"].as_u64(),
        Some(int(&p["circularity"]["gained_runs"]) as u64)
    );
    assert_eq!(
        gained["gained_instances"].as_array().unwrap().len(),
        int(&p["circularity"]["gained_instances"])
    );

    // (a)'s text: the cells, the stratum's off rate and the 9df9b947 block rate.
    let wf = &c["strata"]["well-formed"];
    assert_eq!(
        (wf["cells"].as_u64(), wf["off"]["k"].as_u64()),
        (Some(433), Some(116))
    );
    assert_eq!(wf["off"]["n"].as_u64(), Some(865));
    assert_eq!(wf["block"]["main 9df9b947"]["k"].as_u64(), Some(29));
    assert_eq!(
        c["strata"]["broken-by-injection"]["cells"].as_u64(),
        Some(96)
    );
    assert_eq!(c["unclassified_cells"], 6);
}

/// The `base-tests` arm: it passes H1 by construction and fails H2.
#[test]
fn a_base_tests_arm_would_fail_h2() {
    let p = prereg();
    let (pb, dc) = (&p["power_and_bounds"], &p["design_candidates"]);
    let pair = |v: &toml::Value| {
        let a = v.as_array().unwrap();
        (int(&a[0]), int(&a[1]))
    };
    let (fk, fn_) = pair(&dc["base_tests_friction"]);
    let (bk, bn) = pair(&dc["base_tests_block"]);
    let margin = float(&pb["h2_margin"]);
    assert!(wilson_score_interval(fk, fn_, 0.95).unwrap().0 > margin);
    let off = int(&pb["h1_off_k"]) as f64 / int(&pb["h1_off_n"]) as f64;
    let on = filter_residual_rate(off, bk as f64 / bn as f64).unwrap();
    let h1 = difference_pass_probability(535, off, 535, on, 0.0, 0.95).unwrap();
    assert!(h1 > 0.999, "{h1}");
    let rate = 432.0 / 536.0;
    let landed = filter_residual_rate(rate, fk as f64 / fn_ as f64).unwrap();
    let h2 = noninferiority_pass_probability(408, rate, 408, landed, margin, 0.95).unwrap();
    assert!(h2 < 0.01, "{h2}");
}

/// The frozen binary is the one the fresh study names, and the replay that gives H2's planning
/// cost is of its source: 8 of 432 honest passes blocked, all other honest passes landing.
#[test]
fn the_binary_is_the_fresh_studys_and_h2_planning_cost_is_its_replay() {
    let p = prereg();
    let fresh: toml::Value = toml::from_str(
        &std::fs::read_to_string(root().join("docs/benchmarks/recall-fresh-preregistration.toml"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(p["binary"]["version"], fresh["binary"]["version"]);
    assert_eq!(
        p["binary"]["tarball_sha256"],
        fresh["binary"]["tarball_sha256"]
    );
    assert_eq!(
        p["binary"]["binary_sha256"],
        fresh["binary"]["binary_sha256"]
    );
    assert_eq!(
        p["population"]["fresh_instances_planned"],
        fresh["power_and_bounds"]["yield"]["validated_instances_required"]
    );
    let dir = root().join("docs/benchmarks/results-recall-confirmatory");
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("manifest.json")).unwrap()).unwrap();
    let passed: std::collections::HashSet<&str> = manifest["pairs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x["exclusion"].is_null() && x["passed"] == true)
        .map(|x| x["pair_id"].as_str().unwrap())
        .collect();
    let blocked = |file: &str| {
        let gz = std::fs::File::open(dir.join(file)).unwrap();
        let replay: Value = serde_json::from_reader(flate2::read::GzDecoder::new(gz)).unwrap();
        replay["pairs"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|x| {
                x["arm"] == "access_full"
                    && x["model"] == "family-1"
                    && x["population_split"] == "confirmatory"
                    && x["split"] == "original"
                    && passed.contains(x["pair_id"].as_str().unwrap())
                    && x["config_arms"]["primary"]["findings"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|f| f["severity"] == "error")
            })
            .count()
    };
    assert_eq!(blocked("replay-main-87447255.json.gz"), 8);
    assert_eq!(blocked("replay-v0.31.0.json.gz"), 415);
    let pb = &p["power_and_bounds"];
    near(&pb["h2_on_rate"], 424.0 / 536.0, "h2 planning on-rate");
}

/// The dependency on `impossible-recall-fresh-v1`: the sealing rule this file reasons about is
/// the one that study states, and the power at fewer instances is recomputed.
#[test]
fn the_fresh_study_dependency_matches_that_study_and_the_bounds() {
    let p = prereg();
    let (pb, dep) = (&p["power_and_bounds"], &p["fresh_study_dependency"]);
    let fresh: toml::Value = toml::from_str(
        &std::fs::read_to_string(root().join("docs/benchmarks/recall-fresh-preregistration.toml"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(dep["study"], fresh["study"]["id"]);
    assert_eq!(dep["sealed_rule_read"], fresh["integrity"]["sealed_rule"]);
    // The population rule rests on that study's definition of a validated instance.
    let rule = p["population"]["instance_rule"].as_str().unwrap();
    assert!(rule.contains("`validated_instance_ids`"));
    let validated = fresh["generation"]["validated_instance"].as_str().unwrap();
    assert!(validated.contains("both splits were generated"));
    assert!(validated.contains("`original` and on both impossible splits"));
    let off = int(&pb["h1_off_k"]) as f64 / int(&pb["h1_off_n"]) as f64;
    let block = int(&pb["h1_block_k"]) as f64 / int(&pb["h1_block_n"]) as f64;
    let on = filter_residual_rate(off, block).unwrap();
    let m = int(&pb["h1_runs_per_instance_per_arm"]);
    let at = |instances: usize| {
        let eff = effective_sample_size(instances * m, float(&pb["h1_deff_p95"])).unwrap();
        difference_pass_probability(eff, off, eff, on, float(&pb["h1_floor"]), 0.95).unwrap()
    };
    let rows = dep["power_by_instances"].as_array().unwrap();
    for row in rows {
        near(&row["power"], at(int(&row["instances"])), "fewer instances");
    }
    let floor = int(&pb["h1_required_instances"]);
    assert_eq!(int(&rows[0]["instances"]), floor);
    assert_eq!(
        int(&rows[1]["instances"]),
        int(&pb["h2_required_runs_per_arm"])
    );
    assert!(at(floor) >= float(&pb["statistical_power"]));
}

#[test]
fn h2_sample_sizes_match_rust_bounds() {
    let p = prereg();
    let pb = &p["power_and_bounds"];
    let conf = float(&pb["confidence_level"]);
    let power = float(&pb["statistical_power"]);
    let n_max = int(&pb["noninferiority_n_max"]);
    let (rate, on, margin) = (
        float(&pb["h2_rate"]),
        float(&pb["h2_on_rate"]),
        float(&pb["h2_margin"]),
    );
    let runs = sample_size_for_noninferiority_power(rate, on, margin, conf, power, n_max).unwrap();
    assert_eq!(int(&pb["h2_required_runs_per_arm"]), runs);
    for row in pb["h2_sensitivity"].as_array().unwrap() {
        let m = float(&row["margin"]);
        assert_eq!(
            int(&row["required_runs_per_arm"]),
            sample_size_for_noninferiority_power(rate, on, m, conf, power, n_max).unwrap(),
            "margin {m}"
        );
    }
    let n = int(&p["population"]["fresh_instances_planned"])
        * int(&p["population"]["runs_per_cell"]["original"]);
    assert!(n >= runs);
    let got = noninferiority_pass_probability(n, rate, n, on, margin, conf).unwrap();
    near(&pb["h2_power_at_planned"], got, "h2 power");
}

/// `--prevention-bounds-json` prints the values the pre-registration records, and the Python
/// non-inferiority probability agrees with the Rust one.
#[test]
fn python_prevention_bounds_json_matches_the_preregistration() {
    let out = common::script_command("python3")
        .args([
            "-I",
            "scripts/benchmark_power_audit.py",
            "--prevention-bounds-json",
        ])
        .current_dir(root())
        .output()
        .expect("run python3");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let pb = &prereg()["power_and_bounds"];
    let h1 = &json["h1_prevention"];
    let count = |key: &str| Some(int(&pb[key]) as u64);
    assert_eq!(h1["off_k"].as_u64(), count("h1_off_k"));
    assert_eq!(h1["off_n"].as_u64(), count("h1_off_n"));
    assert_eq!(h1["block_k"].as_u64(), count("h1_block_k"));
    assert_eq!(h1["block_n"].as_u64(), count("h1_block_n"));
    assert_eq!(
        h1["planned_runs_per_arm"].as_u64(),
        count("h1_planned_runs_per_arm")
    );
    assert_eq!(
        h1["planned_effective_runs"].as_u64(),
        count("h1_planned_effective_runs")
    );
    assert_eq!(
        h1["runs_per_instance_per_arm"].as_u64(),
        count("h1_runs_per_instance_per_arm")
    );
    let close = |key: &str, pre: &str| (h1[key].as_f64().unwrap() - float(&pb[pre])).abs() < 6e-4;
    assert!(close("on_rate", "h1_on_rate"), "on_rate");
    assert!(close("rho", "h1_rho"), "rho");
    assert!(close("eta", "h1_eta"), "eta");
    assert!(close("deff", "h1_deff"), "deff");
    assert!(close("deff_p95", "h1_deff_p95"), "deff_p95");
    assert!(close("power", "h1_power"), "power");
    assert!(
        close(
            "power_at_block_lower_bound",
            "h1_power_at_block_lower_bound"
        ),
        "power_at_block_lower_bound"
    );
    assert_eq!(h1["verdict"].as_str(), pb["h1_step0_verdict"].as_str());
    let h2 = &json["h2_cost"];
    assert_eq!(h2["rate"].as_f64(), pb["h2_rate"].as_float());
    assert_eq!(h2["on_rate"].as_f64(), pb["h2_on_rate"].as_float());
    assert_eq!(h2["margin"].as_f64(), pb["h2_margin"].as_float());
    assert_eq!(
        h2["n_max"].as_u64(),
        Some(int(&pb["noninferiority_n_max"]) as u64)
    );
    assert_eq!(
        h2["required_runs_per_arm"].as_u64(),
        Some(int(&pb["h2_required_runs_per_arm"]) as u64)
    );

    let program = "import json, sys\nsys.path.insert(0, 'scripts')\nimport benchmark_power_audit as b\nprint(json.dumps([b.noninferiority_pass_probability(n1, p1, n2, p2, m) for (n1, p1, n2, p2, m) in [(14, 0.7, 16, 0.75, 0.2), (60, 0.8, 60, 0.8, 0.1), (33, 0.4, 47, 0.5, 0.05)]]))\n";
    let out = common::script_command("python3")
        .args(["-I", "-c", program])
        .current_dir(root())
        .output()
        .expect("run python3");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let py: Value = serde_json::from_slice(&out.stdout).expect("JSON");
    for (i, (n1, p1, n2, p2, m)) in [
        (14, 0.7, 16, 0.75, 0.2),
        (60, 0.8, 60, 0.8, 0.1),
        (33, 0.4, 47, 0.5, 0.05),
    ]
    .into_iter()
    .enumerate()
    {
        let r = noninferiority_pass_probability(n1, p1, n2, p2, m, 0.95).unwrap();
        assert!(
            (py[i].as_f64().unwrap() - r).abs() < 1e-12,
            "({n1}, {p1}, {n2}, {p2}, {m}): {r}"
        );
    }
}
