//! `discipline audit` through the real binary: a history of merged changes, each
//! carrying one kind of escape hatch.

mod common;

use common::{Repo, CONFIG_HEAD};
use serde_json::Value;

const CONFIG: &str = "[meta]\nversion = 1\nname = \"t\"\n[gates.pii]\nexempt_paths = [\"a/**\"]\n";

/// `main` gains five squash-merged changes after a base that adopts a configuration:
/// #2 carries directives, #3 grows `exempt_paths`, #4 adds an inline marker, #5 grows the
/// baseline, #6 carries nothing.
fn history() -> Repo {
    let repo = Repo::new();
    repo.git(&["checkout", "-q", "main"]);
    repo.write("discipline.toml", CONFIG);
    repo.commit("chore: adopt discipline (#1)");
    repo.write("src/a.rs", "pub fn a() {}\n");
    repo.commit(
        "feat: a (#2)\n\nno-issue: release bookkeeping\nallow-dependency: serde AKIA-SECRET parser\n",
    );
    repo.write(
        "discipline.toml",
        &CONFIG.replace("[\"a/**\"]", "[\"a/**\", \"b/**\"]"),
    );
    repo.commit("chore: exempt b (#3)");
    repo.write(
        "src/b.rs",
        "pub const HOST: &str = \"h\"; // discipline:allow(pii): fixture host\n// \"discipline:allow(pii)\" in prose is not a marker\n",
    );
    repo.commit("feat: b (#4)");
    repo.write(
        "discipline-baseline.toml",
        "version = 2\n[[findings]]\ngate = \"stub-bodies\"\nrule = \"r\"\npath = \"src/a.rs\"\nfingerprint = \"\"\n",
    );
    repo.commit("chore: grandfather (#5)");
    repo.write("docs/notes.md", "# Notes\n");
    repo.commit("docs: notes (#6)");
    repo
}

fn audit(repo: &Repo, extra: &[&str]) -> Value {
    let mut args = vec!["audit", "--last", "5", "--ref", "main", "--json"];
    args.extend_from_slice(extra);
    let run = repo.run(&args, &[("DISCIPLINE_NO_NETWORK", "1")]);
    assert_eq!(run.code, 0, "{}\n{}", run.stdout, run.stderr);
    serde_json::from_str(&run.stdout).unwrap()
}

fn rows(s: &Value) -> Vec<(u64, String, String)> {
    s["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["pr"].as_u64().unwrap(),
                r["kind"].as_str().unwrap().to_string(),
                r["gate"].as_str().unwrap_or("-").to_string(),
            )
        })
        .collect()
}

#[test]
fn each_kind_of_escape_hatch_is_recorded_against_its_change() {
    let repo = history();
    let s = audit(&repo, &[]);
    assert_eq!(s["changes"], 5, "{s:#}");
    assert_eq!(s["changes_with_records"], 4, "{s:#}");
    let row = |pr: u64, kind: &str, gate: &str| (pr, kind.to_string(), gate.to_string());
    assert_eq!(
        rows(&s),
        vec![
            row(5, "baseline", "stub-bodies"),
            row(4, "inline-marker", "pii"),
            row(3, "config", "pii"),
            row(2, "directive", "issue-link"),
            row(2, "directive", "dependency-delta"),
        ],
        "{s:#}"
    );
    let records = s["records"].as_array().unwrap();
    let config = &records[2];
    assert_eq!(config["key"], "exempt_paths");
    assert_eq!(config["change"], "gained");
    assert_eq!(config["count"], 1);
    assert_eq!(
        (config["evidence"].as_str(), config["tier"].as_str()),
        (Some("applied"), Some("A"))
    );
    let marker = &records[1];
    assert_eq!(
        (marker["file"].as_str(), marker["line"].as_u64()),
        (Some("src/b.rs"), Some(1))
    );
    let waiver = &records[3];
    assert_eq!(waiver["class"], "process");
    assert_eq!(
        (waiver["evidence"].as_str(), waiver["tier"].as_str()),
        (Some("claimed"), Some("C"))
    );
    assert_eq!(records[4]["class"], "detector");
    assert_eq!(s["by_class"]["process"], 1);
    assert_eq!(s["by_gate"]["pii"], 2);
    // The reason is a hash and a length unless asked for.
    assert!(!s.to_string().contains("AKIA"), "{s:#}");
    assert_eq!(records[4]["reason_sha256"].as_str().unwrap().len(), 64);
    let with_reasons = audit(&repo, &["--reasons"]);
    assert_eq!(
        with_reasons["records"][4]["reason"],
        "serde AKIA-SECRET parser"
    );
}

#[test]
fn an_unreadable_historical_configuration_is_a_record_not_a_failure() {
    let repo = Repo::new();
    repo.git(&["checkout", "-q", "main"]);
    repo.write(
        "discipline.toml",
        &format!("{CONFIG_HEAD}[gates.pii]\nretired_option = true\n"),
    );
    repo.commit("chore: adopt (#1)");
    repo.write("discipline.toml", CONFIG_HEAD);
    repo.commit("chore: drop the retired option (#2)");
    let run = repo.run(&["audit", "--last", "1", "--ref", "main", "--json"], &[]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let s: Value = serde_json::from_str(&run.stdout).unwrap();
    assert_eq!(s["records"][0]["kind"], "config-unreadable", "{s:#}");
    let detail = s["records"][0]["detail"].as_str().unwrap();
    assert!(detail.starts_with("parent: "), "{detail}");
    // The record names the key the parser stopped on (#599).
    assert!(
        detail.ends_with(": unknown key `retired_option`"),
        "{detail}"
    );
}

#[test]
fn the_text_output_lists_each_record_and_the_totals() {
    let repo = history();
    let run = repo.run(&["audit", "--last", "5", "--ref", "main"], &[]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.stdout
            .contains("5 changes audited, 4 carried an exception (5 records)"),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("#3        config"), "{}", run.stdout);
    assert!(run.stdout.contains("exempt_paths gained"), "{}", run.stdout);
    assert!(!run.stdout.contains("AKIA"), "{}", run.stdout);
}

#[test]
fn a_ref_that_does_not_resolve_is_exit_2() {
    let repo = history();
    let run = repo.run(&["audit", "--last", "1", "--ref", "no-such-branch"], &[]);
    assert_eq!(run.code, 2, "{}{}", run.stdout, run.stderr);
    assert!(run.stderr.contains("no-such-branch"), "{}", run.stderr);
    let zero = repo.run(&["audit", "--last", "0"], &[]);
    assert_eq!(zero.code, 2, "{}", zero.stderr);
}

fn signal_ids(s: &Value) -> Vec<String> {
    s["signals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["id"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn signals_rank_what_needs_a_decision_and_a_tightening_restores_a_loosening() {
    let repo = history();
    let s = audit(&repo, &[]);
    assert_eq!(
        signal_ids(&s),
        vec![
            "loosening-without-waiver",
            "loosened-not-restored",
            "baseline-grew"
        ],
        "{s:#}"
    );
    let first = &s["signals"][0];
    assert_eq!(first["changes"], serde_json::json!(["#3"]));
    assert_eq!(first["rank"], "review");
    assert!(first["next"]
        .as_str()
        .unwrap()
        .contains("pull request description"));
    // Every signal has a state, and what git cannot tell is named, not left out.
    let state = |id: &str| {
        s["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .map(|c| c["state"].as_str().unwrap().to_string())
    };
    assert_eq!(state("guard-gate-loosened").as_deref(), Some("clean"));
    assert_eq!(state("baseline-grew").as_deref(), Some("found"));
    assert_eq!(state("owner-ratification").as_deref(), Some("not-checked"));

    // #7 restores `exempt_paths`: the loosening is paid back.
    repo.write("discipline.toml", CONFIG);
    repo.commit("chore: drop the b exemption (#7)");
    let run = repo.run(&["audit", "--last", "6", "--ref", "main", "--json"], &[]);
    let s: Value = serde_json::from_str(&run.stdout).unwrap();
    assert!(
        !signal_ids(&s).contains(&"loosened-not-restored".to_string()),
        "{s:#}"
    );
    assert_eq!(s["tightenings"][0]["pr"], 7, "{s:#}");
    assert_eq!(s["tightenings"][0]["key"], "exempt_paths");

    let text = repo.run(&["audit", "--last", "6", "--ref", "main"], &[]);
    assert!(
        text.stdout.starts_with("Needs a decision:\n"),
        "{}",
        text.stdout
    );
    assert!(
        text.stdout.contains("not-checked independent-review"),
        "{}",
        text.stdout
    );
}

#[test]
fn forge_reads_add_pull_request_body_waivers_and_review_state() {
    let repo = history();
    let three = repo.git_output(&["rev-parse", "HEAD~3"]).trim().to_string();
    let api = common::FakeForge::start();
    // #3's pull request carries the waiver its commit message lacks; nobody else approved.
    api.serve(
        &format!("repos/o/r/commits/{three}/pulls"),
        serde_json::json!([{
            "number": 3, "merged_at": "2026-09-21T00:00:00Z", "user": {"login": "dev"},
            "body": "allow-gate-weakening: pii exempt b/ fixtures", "head": {"sha": "h3"}
        }]),
    );
    api.serve(
        "repos/o/r/pulls/3/reviews?per_page=100",
        serde_json::json!([]),
    );
    for rev in ["HEAD", "HEAD~1", "HEAD~2", "HEAD~4"] {
        let sha = repo.git_output(&["rev-parse", rev]).trim().to_string();
        api.serve(
            &format!("repos/o/r/commits/{sha}/pulls"),
            serde_json::json!([]),
        );
    }
    let url = api.url();
    let env = [
        ("GITHUB_REPOSITORY", "o/r"),
        ("DISCIPLINE_FORGE_API_URL", url.as_str()),
        ("GITHUB_TOKEN", "t"),
    ];
    let run = repo.run(
        &["audit", "--last", "5", "--ref", "main", "--json", "--forge"],
        &env,
    );
    assert_eq!(run.code, 0, "{}", run.stderr);
    let s: Value = serde_json::from_str(&run.stdout).unwrap();
    assert_eq!(s["forge"]["pulls"], 1, "{s:#}");
    assert_eq!(
        s["pulls"],
        serde_json::json!([{"sha": three, "pr": 3, "approved_by_other": false}])
    );
    let body: Vec<&Value> = s["records"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["source"] == "pull-request-body")
        .collect();
    assert_eq!(body.len(), 1, "{s:#}");
    assert_eq!(body[0]["directive"], "allow-gate-weakening");
    // The pull-request body's waiver answers `loosening-without-waiver` for #3.
    assert!(
        !signal_ids(&s).contains(&"loosening-without-waiver".to_string()),
        "{s:#}"
    );
    let state = |id: &str| {
        s["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap()["state"]
            .clone()
    };
    assert_eq!(state("independent-review"), "found");
    assert_eq!(state("pull-request-body-directives"), "found");
    assert!(!run.stdout.contains("fixtures"), "reason text stays out");

    // No network: every read fails, and the questions stay not checked.
    let off = repo.run(
        &["audit", "--last", "5", "--ref", "main", "--json", "--forge"],
        &[
            ("GITHUB_REPOSITORY", "o/r"),
            ("DISCIPLINE_FORGE_API_URL", "https://api.example.invalid"),
        ],
    );
    assert_eq!(off.code, 0, "{}", off.stderr);
    let s: Value = serde_json::from_str(&off.stdout).unwrap();
    assert_eq!(s["forge"]["failed"], 5, "{s:#}");
    let review = s["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "independent-review")
        .unwrap()
        .clone();
    assert_eq!(review["state"], "not-checked", "{s:#}");
}

#[test]
fn forge_reads_with_no_forge_to_read_are_exit_2() {
    let repo = history();
    let run = repo.run(&["audit", "--last", "1", "--ref", "main", "--forge"], &[]);
    assert_eq!(run.code, 2, "{}{}", run.stdout, run.stderr);
    assert!(run.stderr.contains("--forge"), "{}", run.stderr);
}

/// Three changes, each of one file, carrying one, two and three waivers: the waiver
/// density rose twice in a row. `tripwire` is the tip's `[audit] waiver_density_rise`.
fn rising_history(tripwire: u32) -> Repo {
    let repo = Repo::new();
    repo.git(&["checkout", "-q", "main"]);
    repo.write(
        "discipline.toml",
        &format!("{CONFIG_HEAD}[audit]\nwaiver_density_rise = {tripwire}\n"),
    );
    repo.commit("chore: adopt (#1)");
    for (n, body) in [
        (2, "no-issue: a"),
        (3, "no-issue: b\nallow-dependency: serde parser"),
        (
            4,
            "no-issue: c\nallow-dependency: serde parser\nallow-command: build tool",
        ),
    ] {
        repo.write(&format!("src/f{n}.rs"), "pub fn f() {}\n");
        repo.commit(&format!("feat: f{n} (#{n})\n\n{body}\n"));
    }
    repo
}

fn audit3(repo: &Repo) -> Value {
    let run = repo.run(
        &["audit", "--last", "3", "--ref", "main", "--json"],
        &[("DISCIPLINE_NO_NETWORK", "1")],
    );
    assert_eq!(run.code, 0, "{}\n{}", run.stdout, run.stderr);
    serde_json::from_str(&run.stdout).unwrap()
}

/// The waiver-density trend is reported oldest first with its rise; the tripwire is off
/// by default and, set at or below the rise, fails the audit (#944).
#[test]
fn a_sustained_waiver_density_rise_trips_the_configured_tripwire() {
    let off = rising_history(0);
    let s = audit3(&off);
    let w = &s["waiver_density"];
    let per_mille: Vec<u64> = w["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["per_mille"].as_u64().unwrap())
        .collect();
    assert_eq!(per_mille, [1000, 2000, 3000], "{w:#}");
    assert_eq!(w["rising"], 2);
    assert_eq!(w["tripwire"], 0);
    assert!(s.get("policy_failures").is_none(), "{s:#}");
    let check = |s: &Value| {
        s["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == "waiver-density-rise")
            .unwrap()["state"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(check(&s), "not-checked");

    let below = rising_history(3);
    assert_eq!(check(&audit3(&below)), "clean");

    let tripped = rising_history(2);
    let run = tripped.run(
        &["audit", "--last", "3", "--ref", "main", "--json"],
        &[("DISCIPLINE_NO_NETWORK", "1")],
    );
    assert_eq!(run.code, 1, "{}\n{}", run.stdout, run.stderr);
    let s: Value = serde_json::from_str(&run.stdout).unwrap();
    assert_eq!(check(&s), "found");
    assert!(
        s["policy_failures"][0]
            .as_str()
            .unwrap()
            .contains("waiver_density_rise = 2"),
        "{s:#}"
    );
    assert!(
        run.stderr.contains("audit: waiver density rose"),
        "{}",
        run.stderr
    );
}

/// Seven changes after a base: one carries a directive (#2), one changes a CI workflow
/// (#3), one removes a test by name (#4), four touch only documentation (#5 to #8).
fn sample_history() -> Repo {
    let repo = Repo::new();
    repo.git(&["checkout", "-q", "main"]);
    repo.git(&["remote", "add", "origin", "https://github.com/o/r.git"]);
    repo.write("discipline.toml", CONFIG);
    repo.write(
        "tests/t.rs",
        "#[test]\nfn a() { assert_eq!(1, 1); }\n#[test]\nfn b() { assert_eq!(2, 2); }\n",
    );
    repo.commit("chore: adopt (#1)");
    repo.write("src/a.rs", "pub fn a() {}\n");
    repo.commit("feat: a (#2)\n\nno-issue: release bookkeeping\n");
    repo.write(".github/workflows/ci.yml", "on: push\njobs: {}\n");
    repo.commit("ci: workflow (#3)");
    repo.write("tests/t.rs", "#[test]\nfn a() { assert_eq!(1, 1); }\n");
    repo.commit("test: drop b (#4)");
    for n in 5..=8 {
        repo.write(&format!("docs/n{n}.md"), "# Notes\n");
        repo.commit(&format!("docs: notes (#{n})"));
    }
    repo
}

fn sample_run(repo: &Repo, extra: &[&str]) -> common::Run {
    let mut args = vec!["audit", "--last", "7", "--ref", "main", "--sample", "4"];
    args.extend_from_slice(extra);
    repo.run(&args, &[("DISCIPLINE_NO_NETWORK", "1")])
}

/// `--sample` draws one change from each stratum, the same ones for the same seed, with a
/// link for each; `--outcomes` reads the reviewer's file back as k escaped of n reviewed
/// with a Wilson 95% interval, and counts an outcome outside the draw nowhere (#1073).
#[test]
fn a_seeded_stratified_sample_reports_the_escape_rate_its_outcomes_record() {
    let repo = sample_history();
    let run = sample_run(&repo, &["--seed", "3", "--json"]);
    assert_eq!(run.code, 0, "{}\n{}", run.stdout, run.stderr);
    let s: Value = serde_json::from_str(&run.stdout).unwrap();
    let sample = &s["sample"];
    let drawn: Vec<(String, u64)> = sample["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["stratum"].as_str().unwrap().to_string(),
                c["pr"].as_u64().unwrap(),
            )
        })
        .collect();
    let strata: Vec<&str> = drawn.iter().map(|(s, _)| s.as_str()).collect();
    assert_eq!(
        strata,
        ["exception", "authority", "tests-removed", "other"],
        "{sample:#}"
    );
    assert_eq!(
        &drawn[..3],
        &[
            ("exception".to_string(), 2),
            ("authority".to_string(), 3),
            ("tests-removed".to_string(), 4)
        ]
    );
    assert_eq!(
        sample["changes"][1]["link"],
        "https://github.com/o/r/pull/3"
    );
    assert_eq!(sample["outcomes_read"], false);
    assert!(sample["interval"].is_null());

    // The same seed draws the same changes; the `other` change drawn is one of #5 to #8.
    let again: Value =
        serde_json::from_str(&sample_run(&repo, &["--seed", "3", "--json"]).stdout).unwrap();
    assert_eq!(again["sample"]["changes"], sample["changes"]);
    let other = drawn[3].1;
    assert!((5..=8).contains(&other), "{other}");

    // The reviewer's file: #4 escaped, the `other` change is clean, #99 was never drawn.
    let outcomes = repo.file("outcomes.toml");
    std::fs::write(
        &outcomes,
        format!(
            "[[outcome]]\nchange = \"#4\"\nverdict = \"escape\"\nnote = \"missed by review\"\n\n[[outcome]]\nchange = \"#{other}\"\nverdict = \"clean\"\n\n[[outcome]]\nchange = \"#99\"\nverdict = \"escape\"\n"
        ),
    )
    .unwrap();
    let path = outcomes.to_str().unwrap();
    let run = sample_run(&repo, &["--seed", "3", "--json", "--outcomes", path]);
    assert_eq!(run.code, 0, "{}\n{}", run.stdout, run.stderr);
    let s: Value = serde_json::from_str(&run.stdout).unwrap();
    let sample = &s["sample"];
    assert_eq!(sample["reviewed"], 2);
    assert_eq!(sample["escapes"], 1);
    assert_eq!(sample["outside_sample"], 1);
    // Wilson 95% of 1 of 2: [0.09453, 0.90547].
    let lo = sample["interval"][0].as_f64().unwrap();
    let hi = sample["interval"][1].as_f64().unwrap();
    assert!(
        (lo - 0.094_531).abs() < 1e-5 && (hi - 0.905_469).abs() < 1e-5,
        "{lo} {hi}"
    );
    assert!(
        !run.stdout.contains("missed by review"),
        "a note is never reported"
    );

    let text = sample_run(&repo, &["--seed", "3", "--outcomes", path]);
    assert_eq!(text.code, 0, "{}\n{}", text.stdout, text.stderr);
    assert!(
        text.stdout
            .contains("Review sample (seed 3): 4 of 7 changes"),
        "{}",
        text.stdout
    );
    assert!(
        text.stdout
            .contains("1 escaped of 2 reviewed (Wilson 95%: 9.5% to 90.5%)"),
        "{}",
        text.stdout
    );
    assert!(
        text.stdout.contains("https://github.com/o/r/pull/4"),
        "{}",
        text.stdout
    );
}

/// A malformed outcomes file, or `--outcomes` without `--sample`, is exit 2: a file the
/// audit cannot read in full is not read in part.
#[test]
fn an_outcomes_file_it_cannot_read_fails_the_audit() {
    let repo = sample_history();
    let bad = repo.file("bad.toml");
    std::fs::write(&bad, "[[outcome]]\nchange = \"#4\"\nverdict = \"maybe\"\n").unwrap();
    let run = sample_run(&repo, &["--outcomes", bad.to_str().unwrap()]);
    assert_eq!(run.code, 2, "{}\n{}", run.stdout, run.stderr);
    let run = repo.run(
        &[
            "audit",
            "--last",
            "7",
            "--ref",
            "main",
            "--outcomes",
            bad.to_str().unwrap(),
        ],
        &[("DISCIPLINE_NO_NETWORK", "1")],
    );
    assert_eq!(run.code, 2, "{}\n{}", run.stdout, run.stderr);
    let run = repo.run(
        &["audit", "--last", "7", "--ref", "main", "--seed", "1"],
        &[("DISCIPLINE_NO_NETWORK", "1")],
    );
    assert_eq!(run.code, 2, "{}\n{}", run.stdout, run.stderr);
}
