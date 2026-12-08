//! `scripts/precision_v8_human.py` builds the labelling page and the scorer of
//! `agent-pr-precision-v8-human` (`docs/benchmarks/precision-preregistration-v8-human.toml`,
//! #1076). Its self-checks run here: the kappa interval against pinned reference values, the
//! page's blinding, and the scorer on synthetic labels; and the committed page must be the one
//! the committed v8 packet gives.

mod common;

use std::path::Path;

fn run_script(args: &[&str]) {
    let out = common::script_command("python3")
        .arg("-I")
        .arg("scripts/precision_v8_human.py")
        .args(args)
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")))
        .output()
        .expect("run python3");
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn the_v8_human_script_self_checks_pass() {
    run_script(&["--test"]);
}

#[test]
fn the_committed_labelling_page_is_the_one_the_packet_gives() {
    run_script(&["page", "--check"]);
}

#[test]
fn the_preregistration_declares_one_author_rater_and_every_item() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("docs/benchmarks/precision-preregistration-v8-human.toml");
    let doc: toml::Value =
        toml::from_str(&std::fs::read_to_string(&path).unwrap()).expect("parses");
    assert_eq!(doc["study"]["status"].as_str(), Some("locked-pre-data"));
    assert_eq!(doc["study"]["design"].as_str(), Some("post-hoc"));
    assert_eq!(doc["rater"]["raters"].as_integer(), Some(1));
    assert_eq!(
        doc["rater"]["rater_is_project_author"].as_bool(),
        Some(true)
    );
    assert_eq!(doc["items"]["total_items"].as_integer(), Some(276));
    assert_eq!(doc["thresholds"]["structural_floor"].as_float(), Some(0.90));
    assert_eq!(doc["thresholds"]["heuristic_floor"].as_float(), Some(0.80));
    assert_eq!(
        doc["thresholds"]["min_acceptable_kappa"].as_float(),
        Some(0.75)
    );
    let packet: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("docs/benchmarks/results-v8/rater-packet.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(packet["items"].as_array().unwrap().len(), 276);
}
