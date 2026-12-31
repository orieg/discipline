//! The JSON Schemas of what discipline prints (`check --format json`, `replay --json`)
//! are part of the 1.0 interface. Two checks hold them still:
//!
//! 1. A snapshot of every field's path, type and whether it is required. Renaming,
//!    removing or retyping a field in `src/output_schema.rs` fails here until the
//!    snapshot is edited on purpose (and the change recorded in docs/ROADMAP.md).
//! 2. Real output, from the binary, validated against the schema. A field renamed or
//!    retyped in the Rust structs without the schema following fails here.

mod common;

use common::{FakeForge, Repo, CONFIG_HEAD};
use discipline::output_schema::{audit_schema, mcp_check_schema, replay_schema, report_schema};
use serde_json::Value;

/// `path: type`, `?` marking a field that may be absent. `[]` is an array element,
/// `{*}` a map value, `<Variant>` a tagged-union variant.
const REPORT_FIELDS: &[&str] = &[
    "base: string",
    "baselined: integer",
    "could_not_check?: object",
    "could_not_check.detail: string",
    "could_not_check.gate: string|null",
    "could_not_check.reason: enum(configuration|baseline|repository|tool-missing|tool-timeout|toolchain-unavailable|forge|gate|internal)",
    "deprecations?: array",
    "deprecations[]: string",
    "directive_notes?: array",
    "directive_notes[]: string",
    "errors: integer",
    "hook?: object",
    "hook.agent: string",
    "hook.binary_version: string",
    "hook.decision: enum(allowed|blocked|observed)",
    "hook.event: enum(edit|stop)",
    "hook.mode: enum(observe|enforce)",
    "notes: integer",
    "outcomes: array",
    "outcomes[]: object",
    "outcomes[].baselined: integer",
    "outcomes[].enabled: boolean",
    "outcomes[].examined: integer",
    "outcomes[].gate: string",
    "outcomes[].inline_exemptions: integer",
    "outcomes[].notes: array",
    "outcomes[].notes[]: string",
    "outcomes[].overrides: array",
    "outcomes[].overrides[]: object",
    "outcomes[].overrides[].already_in_tree?: boolean",
    "outcomes[].overrides[].code?: string",
    "outcomes[].overrides[].directive: string",
    "outcomes[].overrides[].gate: string",
    "outcomes[].overrides[].hidden: boolean",
    "outcomes[].overrides[].reason: string",
    "outcomes[].overrides[].source: oneOf",
    "outcomes[].overrides[].source<PrBody>: object",
    "outcomes[].overrides[].source<PrBody>.type: const(PrBody)",
    "outcomes[].overrides[].source<Commit>: object",
    "outcomes[].overrides[].source<Commit>.detail: string",
    "outcomes[].overrides[].source<Commit>.type: const(Commit)",
    "outcomes[].overrides[].source<Inline>: object",
    "outcomes[].overrides[].source<Inline>.detail: object",
    "outcomes[].overrides[].source<Inline>.detail.file: string",
    "outcomes[].overrides[].source<Inline>.detail.line: integer",
    "outcomes[].overrides[].source<Inline>.type: const(Inline)",
    "outcomes[].overrides[].source<MergedPrBody>: object",
    "outcomes[].overrides[].source<MergedPrBody>.detail: integer",
    "outcomes[].overrides[].source<MergedPrBody>.type: const(MergedPrBody)",
    "outcomes[].overrides[].subject: string",
    "outcomes[].suite: string",
    "outcomes[].violations: array",
    "outcomes[].violations[]: object",
    "outcomes[].violations[].code: string",
    "outcomes[].violations[].file: string|null",
    "outcomes[].violations[].fingerprint: string",
    "outcomes[].violations[].gate: string",
    "outcomes[].violations[].line: integer|null",
    "outcomes[].violations[].message: string",
    "outcomes[].violations[].remediation: string|null",
    "outcomes[].violations[].severity: enum(error|warning|note)",
    "outcomes[].violations[].title: string",
    "overrides: integer",
    "planned_gates: array",
    "planned_gates[]: string",
    "policy_failures?: array",
    "policy_failures[]: string",
    // Unstable until 1.0 (#944): pinned here so a change is deliberate, and kept out of
    // tests/fixtures/v1_surface.json.
    "review_routing?: object",
    "review_routing.coverage: object",
    "review_routing.coverage.changed_files: integer",
    "review_routing.coverage.inventoried_files: integer",
    "review_routing.coverage.languages: array",
    "review_routing.coverage.languages[]: string",
    "review_routing.coverage.unparsed_files: integer",
    "review_routing.deterministic: object",
    "review_routing.deterministic.authority_files: array",
    "review_routing.deterministic.authority_files[]: object",
    "review_routing.deterministic.authority_files[].change: enum(added|modified|deleted|renamed)",
    "review_routing.deterministic.authority_files[].path: string",
    "review_routing.deterministic.authority_files[].surface: enum(policy|ci|lockfile|build-hook|code-owners|agent-instructions|toolchain|sandbox)",
    "review_routing.deterministic.cargo_features_removed: array",
    "review_routing.deterministic.cargo_features_removed[]: string",
    "review_routing.deterministic.closing_issues_without_code: array",
    "review_routing.deterministic.closing_issues_without_code[]: integer",
    "review_routing.deterministic.directive_kinds: array",
    "review_routing.deterministic.directive_kinds[]: string",
    "review_routing.deterministic.directives: integer",
    "review_routing.deterministic.doc_hidden_pub_items_added: integer",
    "review_routing.deterministic.inline_markers_added: integer",
    "review_routing.deterministic.inline_markers_removed: integer",
    "review_routing.heuristic: object",
    "review_routing.heuristic.capability_sites: array",
    "review_routing.heuristic.capability_sites[]: object",
    "review_routing.heuristic.capability_sites[].file: string",
    "review_routing.heuristic.capability_sites[].line: integer",
    "review_routing.heuristic.capability_sites[].surface: enum(process-spawn|dynamic-eval|network)",
    "review_routing.heuristic.tests_added: integer",
    "review_routing.heuristic.tests_removed: integer",
    "review_routing.stability: string",
    "schema_version: const(1)",
    "stale_baseline_entries?: integer",
    "timings?: object",
    "timings.counters: object",
    "timings.counters.changed_files_calls: integer",
    "timings.counters.extract_bytes: integer",
    "timings.counters.extract_calls: integer",
    "timings.counters.tracked_files_calls: integer",
    "timings.gates: array",
    "timings.gates[]: object",
    "timings.gates[].calls: integer",
    "timings.gates[].counters: object",
    "timings.gates[].counters.changed_files_calls: integer",
    "timings.gates[].counters.extract_bytes: integer",
    "timings.gates[].counters.extract_calls: integer",
    "timings.gates[].counters.tracked_files_calls: integer",
    "timings.gates[].duration_ms: number",
    "timings.gates[].name: string",
    "timings.phases: array",
    "timings.phases[]: object",
    "timings.phases[].calls: integer",
    "timings.phases[].counters: object",
    "timings.phases[].counters.changed_files_calls: integer",
    "timings.phases[].counters.extract_bytes: integer",
    "timings.phases[].counters.extract_calls: integer",
    "timings.phases[].counters.tracked_files_calls: integer",
    "timings.phases[].duration_ms: number",
    "timings.phases[].name: string",
    "timings.stability: string",
    "timings.total_ms: number",
    "unused_directives?: array",
    "unused_directives[]: object",
    "unused_directives[].directive: string",
    "unused_directives[].hidden: boolean",
    "unused_directives[].source: oneOf",
    "unused_directives[].source<PrBody>: object",
    "unused_directives[].source<PrBody>.type: const(PrBody)",
    "unused_directives[].source<Commit>: object",
    "unused_directives[].source<Commit>.detail: string",
    "unused_directives[].source<Commit>.type: const(Commit)",
    "unused_directives[].source<Inline>: object",
    "unused_directives[].source<Inline>.detail: object",
    "unused_directives[].source<Inline>.detail.file: string",
    "unused_directives[].source<Inline>.detail.line: integer",
    "unused_directives[].source<Inline>.type: const(Inline)",
    "unused_directives[].source<MergedPrBody>: object",
    "unused_directives[].source<MergedPrBody>.detail: integer",
    "unused_directives[].source<MergedPrBody>.type: const(MergedPrBody)",
    "warnings: integer",
];

const AUDIT_FIELDS: &[&str] = &[
    "by_class: object",
    "by_class{*}: integer",
    "by_gate: object",
    "by_gate{*}: integer",
    "by_kind: object",
    "by_kind{*}: integer",
    "changes: integer",
    "changes_with_records: integer",
    "checks: array",
    "checks[]: object",
    "checks[].detail: string",
    "checks[].id: string",
    "checks[].state: enum(found|clean|not-checked)",
    "density?: object|null",
    "density.below: array",
    "density.below[]: object",
    "density.below[].current: integer",
    "density.below[].path: string",
    "density.below[].recorded: integer",
    "density.current: integer",
    "density.files: integer",
    "density.recorded: integer",
    "density.tests: integer",
    "forge: object|null",
    "forge.changes: integer",
    "forge.error?: string",
    "forge.failed: integer",
    "forge.pulls: integer",
    "identities: array",
    "identities[]: object",
    "identities[].agent_login?: boolean",
    "identities[].marker: boolean",
    "identities[].pr?: integer",
    "identities[].sha: string",
    "identities[].state: enum(agent-login|claimed|no-record)",
    "issues: array",
    "issues[]: object",
    "issues[].closed_at?: integer",
    "issues[].error?: string",
    "issues[].number: integer",
    "issues[].reference: string",
    "issues[].repo: string",
    "issues[].state: enum(open|closed|not-found|pull-request|cross-repo|not-checked)",
    "issues[].state_reason?: string",
    "links: object|null",
    "links.commit: string",
    "links.file: string",
    "links.file_diff: string|null",
    "links.issue: string",
    "links.issue_comment: string",
    "links.pull: string",
    "links.repository: string",
    "policy_failures?: array",
    "policy_failures[]: string",
    "protected_edits: array",
    "protected_edits[]: object",
    "protected_edits[].after?: string",
    "protected_edits[].before?: string",
    "protected_edits[].change?: enum(changed|removed|increased|decreased|lowered|gained|lost|emptied)",
    "protected_edits[].change_index: integer",
    "protected_edits[].cites?: array",
    "protected_edits[].cites[]: string",
    "protected_edits[].class: enum(process|detector|config|baseline|inline|protected)",
    "protected_edits[].count?: integer",
    "protected_edits[].detail?: string",
    "protected_edits[].directive?: string",
    "protected_edits[].edited?: boolean",
    "protected_edits[].evidence: enum(claimed|applied)",
    "protected_edits[].file?: string",
    "protected_edits[].gate: string|null",
    "protected_edits[].hidden?: boolean",
    "protected_edits[].key?: string",
    "protected_edits[].kind: enum(directive|config|config-unreadable|baseline|inline-marker|config-tightening|protected-edit)",
    "protected_edits[].lifted?: boolean",
    "protected_edits[].line?: integer",
    "protected_edits[].pr: integer|null",
    "protected_edits[].ratification?: object",
    "protected_edits[].ratification.comment_id?: string",
    "protected_edits[].ratification.created?: integer",
    "protected_edits[].ratification.issue?: integer",
    "protected_edits[].ratification.issue_repo?: string",
    "protected_edits[].ratification.state: enum(ratified|self-ratified|unratified|not-required|never-ratifiable|not-checked)",
    "protected_edits[].ratification.why?: string",
    "protected_edits[].reason?: string",
    "protected_edits[].reason_len?: integer",
    "protected_edits[].reason_sha256?: string",
    "protected_edits[].sha: string",
    "protected_edits[].source?: enum(commit-message|pull-request-body)",
    "protected_edits[].subject: string",
    "protected_edits[].tier: enum(A|C)",
    "protected_edits[].time: integer",
    "pulls: array",
    "pulls[]: object",
    "pulls[].approved_by_other: boolean",
    "pulls[].body_edited_after_merge?: boolean",
    "pulls[].pr: integer",
    "pulls[].sha: string",
    "records: array",
    "records[]: object",
    "records[].after?: string",
    "records[].before?: string",
    "records[].change?: enum(changed|removed|increased|decreased|lowered|gained|lost|emptied)",
    "records[].change_index: integer",
    "records[].cites?: array",
    "records[].cites[]: string",
    "records[].class: enum(process|detector|config|baseline|inline|protected)",
    "records[].count?: integer",
    "records[].detail?: string",
    "records[].directive?: string",
    "records[].edited?: boolean",
    "records[].evidence: enum(claimed|applied)",
    "records[].file?: string",
    "records[].gate: string|null",
    "records[].hidden?: boolean",
    "records[].key?: string",
    "records[].kind: enum(directive|config|config-unreadable|baseline|inline-marker|config-tightening|protected-edit)",
    "records[].lifted?: boolean",
    "records[].line?: integer",
    "records[].pr: integer|null",
    "records[].ratification?: object",
    "records[].ratification.comment_id?: string",
    "records[].ratification.created?: integer",
    "records[].ratification.issue?: integer",
    "records[].ratification.issue_repo?: string",
    "records[].ratification.state: enum(ratified|self-ratified|unratified|not-required|never-ratifiable|not-checked)",
    "records[].ratification.why?: string",
    "records[].reason?: string",
    "records[].reason_len?: integer",
    "records[].reason_sha256?: string",
    "records[].sha: string",
    "records[].source?: enum(commit-message|pull-request-body)",
    "records[].subject: string",
    "records[].tier: enum(A|C)",
    "records[].time: integer",
    "reference: string",
    "replay: object|null",
    "replay.cases: integer",
    "replay.checked: integer",
    "sample?: object",
    "sample.changes: array",
    "sample.changes[]: object",
    "sample.changes[].link: string|null",
    "sample.changes[].matches: array",
    "sample.changes[].matches[]: enum(exception|authority|tests-removed)",
    "sample.changes[].outcome: string|null",
    "sample.changes[].pr: integer|null",
    "sample.changes[].sha: string",
    "sample.changes[].stratum: enum(exception|authority|tests-removed|other)",
    "sample.drawn: integer",
    "sample.escapes: integer",
    "sample.interval: array|null",
    "sample.interval[]: number",
    "sample.outcomes_read: boolean",
    "sample.outside_sample: integer",
    "sample.requested: integer",
    "sample.reviewed: integer",
    "sample.seed: integer",
    "sample.strata: array",
    "sample.strata[]: object",
    "sample.strata[].changes: integer",
    "sample.strata[].drawn: integer",
    "sample.strata[].escapes: integer",
    "sample.strata[].interval: array|null",
    "sample.strata[].interval[]: number",
    "sample.strata[].reviewed: integer",
    "sample.strata[].stratum: enum(exception|authority|tests-removed|other)",
    "schema_version: const(1)",
    "signals: array",
    "signals[]: object",
    "signals[].changes: array",
    "signals[].changes[]: string",
    "signals[].count: integer",
    "signals[].id: enum(guard-gate-loosened|hidden-directive|config-unreadable|loosened-without-pull-request|loosening-without-waiver|waived-then-loosened|loosened-not-restored|baseline-grew|protected-edit-unratified|protected-edit-self-ratified|waiver-cites-missing-issue|waiver-cites-issue-closed-before|waiver-cites-issue-not-planned|waiver-lifted-nothing)",
    "signals[].list: enum(records|protected_edits)",
    "signals[].next: string",
    "signals[].rank: enum(look-first|look-soon|review)",
    "signals[].records: array",
    "signals[].records[]: integer",
    "tightenings: array",
    "tightenings[]: object",
    "tightenings[].after?: string",
    "tightenings[].before?: string",
    "tightenings[].change?: enum(changed|removed|increased|decreased|lowered|gained|lost|emptied)",
    "tightenings[].change_index: integer",
    "tightenings[].cites?: array",
    "tightenings[].cites[]: string",
    "tightenings[].class: enum(process|detector|config|baseline|inline|protected)",
    "tightenings[].count?: integer",
    "tightenings[].detail?: string",
    "tightenings[].directive?: string",
    "tightenings[].edited?: boolean",
    "tightenings[].evidence: enum(claimed|applied)",
    "tightenings[].file?: string",
    "tightenings[].gate: string|null",
    "tightenings[].hidden?: boolean",
    "tightenings[].key?: string",
    "tightenings[].kind: enum(directive|config|config-unreadable|baseline|inline-marker|config-tightening|protected-edit)",
    "tightenings[].lifted?: boolean",
    "tightenings[].line?: integer",
    "tightenings[].pr: integer|null",
    "tightenings[].ratification?: object",
    "tightenings[].ratification.comment_id?: string",
    "tightenings[].ratification.created?: integer",
    "tightenings[].ratification.issue?: integer",
    "tightenings[].ratification.issue_repo?: string",
    "tightenings[].ratification.state: enum(ratified|self-ratified|unratified|not-required|never-ratifiable|not-checked)",
    "tightenings[].ratification.why?: string",
    "tightenings[].reason?: string",
    "tightenings[].reason_len?: integer",
    "tightenings[].reason_sha256?: string",
    "tightenings[].sha: string",
    "tightenings[].source?: enum(commit-message|pull-request-body)",
    "tightenings[].subject: string",
    "tightenings[].tier: enum(A|C)",
    "tightenings[].time: integer",
    "tip: string",
    "version: string",
    "waiver_density?: object",
    "waiver_density.changes: array",
    "waiver_density.changes[]: object",
    "waiver_density.changes[].changed_files: integer",
    "waiver_density.changes[].per_mille: integer",
    "waiver_density.changes[].pr: integer|null",
    "waiver_density.changes[].sha: string",
    "waiver_density.changes[].waivers: integer",
    "waiver_density.rising: integer",
    "waiver_density.tripwire: integer",
];

const REPLAY_FIELDS: &[&str] = &[
    "blocked: integer",
    "cached?: integer",
    "cases: integer",
    "cases_detail: array",
    "cases_detail[]: object",
    "cases_detail[].actor: string|null",
    "cases_detail[].blocking_gates: array",
    "cases_detail[].blocking_gates[]: string",
    "cases_detail[].cached?: const(true)",
    "cases_detail[].detail?: string",
    "cases_detail[].directives_from: string",
    "cases_detail[].findings: array",
    "cases_detail[].findings[]: object",
    "cases_detail[].findings[].code: string",
    "cases_detail[].findings[].file: string|null",
    "cases_detail[].findings[].line: integer|null",
    "cases_detail[].findings[].severity: enum(error|warning)",
    "cases_detail[].overrides: array",
    "cases_detail[].overrides[]: object",
    "cases_detail[].overrides[].code?: string",
    "cases_detail[].overrides[].directive: string",
    "cases_detail[].overrides[].gate: string",
    "cases_detail[].overrides[].hidden: boolean",
    "cases_detail[].overrides[].source: string",
    "cases_detail[].overrides[].subject: string",
    "cases_detail[].pr: integer|null",
    "cases_detail[].reason?: enum(configuration|baseline|repository|tool-missing|tool-timeout|toolchain-unavailable|forge|gate|internal)",
    "cases_detail[].refused_overrides: array",
    "cases_detail[].refused_overrides[]: string",
    "cases_detail[].sha: string",
    "cases_detail[].skipped_checks: array",
    "cases_detail[].skipped_checks[]: object",
    "cases_detail[].skipped_checks[].gate: string",
    "cases_detail[].skipped_checks[].what: string",
    "cases_detail[].subject: string",
    "cases_detail[].verdict: enum(passed|blocked|could_not_check)",
    "cases_detail[].warning_gates: array",
    "cases_detail[].warning_gates[]: string",
    "could_not_check: integer",
    "could_not_check_by_reason: object",
    "could_not_check_by_reason{*}: array",
    "could_not_check_by_reason{*}[]: string",
    "errors_by_gate: object",
    "errors_by_gate{*}: array",
    "errors_by_gate{*}[]: string",
    "overrides_by_gate: object",
    "overrides_by_gate{*}: array",
    "overrides_by_gate{*}[]: string",
    "passed: integer",
    "refused_overrides_by_gate: object",
    "refused_overrides_by_gate{*}: array",
    "refused_overrides_by_gate{*}[]: string",
    "schema_version: const(1)",
    "skipped_by_gate: object",
    "skipped_by_gate{*}: array",
    "skipped_by_gate{*}[]: string",
    "warnings_by_gate: object",
    "warnings_by_gate{*}: integer",
];

const MCP_CHECK_FIELDS: &[&str] = &[
    "findings?: array",
    "findings[]: object",
    "findings[].code: string",
    "findings[].file: string|null",
    "findings[].fingerprint: string",
    "findings[].line: integer|null",
    "findings[].message: string",
    "findings[].repair: string",
    "findings[].severity: enum(error|warning|note)",
    "findings[].title: string",
    "gate?: string|null",
    "reason?: enum(configuration|baseline|repository|tool-missing|tool-timeout|toolchain-unavailable|forge|gate|internal)",
    "schema_version: const(1)",
    "status: enum(pass|findings|could_not_check)",
];

fn resolve<'a>(root: &'a Value, node: &'a Value) -> &'a Value {
    match node.get("$ref").and_then(Value::as_str) {
        Some(r) => {
            let name = r.strip_prefix("#/$defs/").expect("local $ref");
            &root["$defs"][name]
        }
        None => node,
    }
}

fn type_of(node: &Value) -> String {
    if let Some(e) = node.get("enum") {
        let vals: Vec<String> = e
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        return format!("enum({})", vals.join("|"));
    }
    if let Some(c) = node.get("const") {
        return match c {
            Value::String(s) => format!("const({s})"),
            other => format!("const({other})"),
        };
    }
    if node.get("oneOf").is_some() {
        return "oneOf".into();
    }
    match &node["type"] {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect::<Vec<_>>()
            .join("|"),
        _ => "any".into(),
    }
}

fn flatten(root: &Value, node: &Value, path: &str, optional: bool, out: &mut Vec<String>) {
    let node = resolve(root, node);
    let mark = if optional { "?" } else { "" };
    if !path.is_empty() {
        out.push(format!("{path}{mark}: {}", type_of(node)));
    }
    if let Some(variants) = node.get("oneOf").and_then(Value::as_array) {
        for v in variants {
            let tag = v["properties"]["type"]["const"].as_str().unwrap();
            flatten(root, v, &format!("{path}<{tag}>"), false, out);
        }
        return;
    }
    if let Some(props) = node.get("properties").and_then(Value::as_object) {
        let required: Vec<&str> = node["required"]
            .as_array()
            .map(|r| r.iter().map(|v| v.as_str().unwrap()).collect())
            .unwrap_or_default();
        for (k, v) in props {
            let child = if path.is_empty() {
                k.clone()
            } else {
                format!("{path}.{k}")
            };
            flatten(root, v, &child, !required.contains(&k.as_str()), out);
        }
    }
    if let Some(items) = node.get("items") {
        flatten(root, items, &format!("{path}[]"), false, out);
    }
    if let Some(map) = node.get("additionalProperties").filter(|v| v.is_object()) {
        flatten(root, map, &format!("{path}{{*}}"), false, out);
    }
}

fn fields(schema: &Value) -> Vec<String> {
    let mut out = Vec::new();
    flatten(schema, schema, "", false, &mut out);
    out
}

fn assert_snapshot(name: &str, schema: &Value, snapshot: &[&str]) {
    let actual = fields(schema);
    let expected: Vec<String> = snapshot.iter().map(|s| s.to_string()).collect();
    assert!(
        actual == expected,
        "{name}: the schema's fields changed. A rename, removal or type change of an \
         existing field breaks the 1.0 interface; an added field is a minor change. Update \
         the snapshot on purpose and record the change in docs/ROADMAP.md.\nactual:\n{}",
        actual
            .iter()
            .map(|f| format!("    \"{f}\","))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn report_schema_fields_match_snapshot() {
    assert_snapshot("report", &report_schema(), REPORT_FIELDS);
}

#[test]
fn audit_schema_fields_match_snapshot() {
    assert_snapshot("audit", &audit_schema(), AUDIT_FIELDS);
}

#[test]
fn replay_schema_fields_match_snapshot() {
    assert_snapshot("replay", &replay_schema(), REPLAY_FIELDS);
}

#[test]
fn mcp_check_schema_fields_match_snapshot() {
    assert_snapshot("mcp check_diff", &mcp_check_schema(), MCP_CHECK_FIELDS);
}

/// `check_diff`'s `structuredContent` from a real `discipline mcp`, for each status.
#[test]
fn mcp_check_diff_conforms_to_its_output_schema() {
    use std::io::Write;
    let call = |repo: &Repo| -> Value {
        // A CI run's event payload names its own pull request, whose body the check
        // would read: the fixture repository is judged on its own.
        let mut cmd = common::discipline_cmd(repo.path());
        cmd.arg("mcp")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        writeln!(
            child.stdin.take().unwrap(),
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"check_diff","arguments":{{}}}}}}"#
        )
        .unwrap();
        let out = child.wait_with_output().unwrap();
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        reply["result"]["structuredContent"].clone()
    };
    let repo = Repo::new();
    let pass = call(&repo);
    assert_eq!(pass["status"], "pass", "{pass:#}");
    assert_valid(&mcp_check_schema(), &pass);
    repo.write(
        "tests/a.rs",
        "#[test]\nfn adds() {\n    let x = 1;\n    let _ = x + 1;\n}\n",
    );
    let found = call(&repo);
    assert_eq!(found["status"], "findings", "{found:#}");
    assert!(!found["findings"].as_array().unwrap().is_empty());
    assert_valid(&mcp_check_schema(), &found);
    repo.write("discipline.toml", "[meta\n");
    let broken = call(&repo);
    assert_eq!(broken["status"], "could_not_check", "{broken:#}");
    assert_eq!(broken["reason"], "configuration", "{broken:#}");
    assert_valid(&mcp_check_schema(), &broken);
}

/// The subset of JSON Schema the two schemas use: `type`, `enum`, `const`, `pattern`, `minimum`,
/// `properties` / `required` / `additionalProperties`, `items`, local `$ref`, `oneOf`.
fn validate(root: &Value, node: &Value, v: &Value, at: &str, errs: &mut Vec<String>) {
    let node = resolve(root, node);
    if let Some(variants) = node.get("oneOf").and_then(Value::as_array) {
        let matching = variants
            .iter()
            .filter(|s| {
                let mut e = Vec::new();
                validate(root, s, v, at, &mut e);
                e.is_empty()
            })
            .count();
        if matching != 1 {
            errs.push(format!("{at}: matches {matching} oneOf variants: {v}"));
        }
        return;
    }
    if let Some(e) = node.get("enum").and_then(Value::as_array) {
        if !e.contains(v) {
            errs.push(format!("{at}: {v} not in {e:?}"));
        }
    }
    if let Some(c) = node.get("const") {
        if c != v {
            errs.push(format!("{at}: {v} is not {c}"));
        }
    }
    let types: Vec<&str> = match &node["type"] {
        Value::String(s) => vec![s.as_str()],
        Value::Array(a) => a.iter().map(|t| t.as_str().unwrap()).collect(),
        _ => vec![],
    };
    if !types.is_empty() {
        let actual = match v {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(n) if n.is_u64() || n.is_i64() => "integer",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        };
        if !types.contains(&actual) {
            errs.push(format!("{at}: {actual} where {types:?} is required"));
            return;
        }
    }
    if let (Some(p), Some(s)) = (node.get("pattern").and_then(Value::as_str), v.as_str()) {
        if !regex::Regex::new(p).unwrap().is_match(s) {
            errs.push(format!("{at}: `{s}` does not match `{p}`"));
        }
    }
    if let (Some(min), Some(n)) = (node.get("minimum").and_then(Value::as_i64), v.as_i64()) {
        if n < min {
            errs.push(format!("{at}: {n} below {min}"));
        }
    }
    if let Value::Object(obj) = v {
        let props = node.get("properties").and_then(Value::as_object);
        for r in node["required"].as_array().into_iter().flatten() {
            if !obj.contains_key(r.as_str().unwrap()) {
                errs.push(format!("{at}: required `{r}` missing"));
            }
        }
        for (k, val) in obj {
            let child = format!("{at}.{k}");
            match props.and_then(|p| p.get(k)) {
                Some(s) => validate(root, s, val, &child, errs),
                None => match node.get("additionalProperties") {
                    Some(Value::Bool(false)) => errs.push(format!("{child}: not in the schema")),
                    Some(s) if s.is_object() => validate(root, s, val, &child, errs),
                    _ => {}
                },
            }
        }
    }
    if let (Value::Array(items), Some(s)) = (v, node.get("items")) {
        for (i, item) in items.iter().enumerate() {
            validate(root, s, item, &format!("{at}[{i}]"), errs);
        }
    }
}

fn assert_valid(schema: &Value, v: &Value) {
    let mut errs = Vec::new();
    validate(schema, schema, v, "$", &mut errs);
    assert!(errs.is_empty(), "{errs:#?}\n{v:#}");
}

#[test]
fn check_output_conforms_to_the_report_schema() {
    let repo = Repo::new();
    repo.git(&["checkout", "-q", "main"]);
    repo.write(
        "tests/a.rs",
        "#[test]\nfn kept() { assert_eq!(1 + 1, 2); }\n",
    );
    repo.commit("test: base");
    repo.git(&["checkout", "-q", "-B", "work"]);
    // A vacuous test (error), a deleted-then-ignored test lifted from the PR body, and an
    // override from a commit message: every override source a local run can produce.
    repo.write(
        "tests/a.rs",
        "#[test]\n#[ignore]\nfn kept() { assert_eq!(1 + 1, 2); }\n\n#[test]\nfn ghost() {}\n",
    );
    repo.commit("test: park kept\n\nallow-vacuous-test: ghost placeholder for the fixture loader");
    repo.write(
        "body.md",
        "allow-ignore: kept flaky on the shared runner, tracked upstream\n",
    );
    let run = repo.check(&["--pr-body-file", "body.md"]);
    let report: Value = serde_json::from_str(&run.stdout).unwrap();
    assert!(
        report["overrides"].as_u64().unwrap() >= 2,
        "the fixture should carry overrides from two sources: {report:#}"
    );
    assert_valid(&report_schema(), &report);

    // A finding that blocks, so violations carry every field.
    let blocked = repo.check(&[]);
    assert_eq!(blocked.code, 1, "{}", blocked.stdout);
    assert_valid(
        &report_schema(),
        &serde_json::from_str(&blocked.stdout).unwrap(),
    );

    // Exit 2: stdout and `--json-out` get the same report, with no outcomes and the reason.
    repo.write(
        "discipline.toml",
        &format!("{CONFIG_HEAD}[gates.no-such-gate]\nenabled = true\n"),
    );
    let out = repo.file("fatal.json");
    let fatal = repo.run(
        &[
            "check",
            "--format",
            "json",
            "--base",
            "main",
            "--json-out",
            out.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(fatal.code, 2, "{}", fatal.stderr);
    let report: Value = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(report["outcomes"], serde_json::json!([]), "{report:#}");
    assert_eq!(
        report["could_not_check"]["reason"], "configuration",
        "{report:#}"
    );
    assert!(
        fatal.stderr.contains(
            report["could_not_check"]["detail"]
                .as_str()
                .unwrap()
                .trim_end()
        ),
        "the detail is the error on stderr: {report:#}\n{}",
        fatal.stderr
    );
    assert_eq!(
        serde_json::from_str::<Value>(&fatal.stdout).unwrap(),
        report,
        "stdout carries the report --json-out writes"
    );
    assert_valid(&report_schema(), &report);
}

/// A check a hook runs carries the `hook` object, valid against the schema, with the
/// decision its mode gives; a check run any other way (the variable unset, or the `1` an
/// earlier release's hook sets) carries none.
#[test]
fn a_check_a_hook_runs_names_the_hook_in_its_report() {
    let repo = Repo::new();
    repo.git(&["checkout", "-q", "main"]);
    repo.write(
        "tests/a.rs",
        "#[test]\nfn kept() { assert_eq!(1 + 1, 2); }\n",
    );
    repo.commit("test: base");
    repo.git(&["checkout", "-q", "-B", "work"]);
    let args = ["check", "--format", "json", "--base", "main"];
    let report = |env: &[(&str, &str)]| -> Value {
        serde_json::from_str(&repo.run(&args, env).stdout).unwrap()
    };
    let enforce = [(
        "DISCIPLINE_HOOK_RUN",
        "agent=claude-code event=edit mode=enforce",
    )];
    let passing = report(&enforce);
    assert_eq!(passing["hook"]["decision"], "allowed", "{passing:#}");
    assert_valid(&report_schema(), &passing);

    repo.write("tests/a.rs", "#[test]\nfn kept() {}\n");
    repo.commit("test: drop the assertion");
    let blocked = report(&enforce);
    assert_eq!(
        blocked["hook"],
        serde_json::json!({
            "agent": "claude-code",
            "event": "edit",
            "mode": "enforce",
            "binary_version": env!("CARGO_PKG_VERSION"),
            "decision": "blocked",
        }),
        "{blocked:#}"
    );
    assert_valid(&report_schema(), &blocked);
    let observed = report(&[("DISCIPLINE_HOOK_RUN", "agent=codex event=stop mode=observe")]);
    assert_eq!(observed["hook"]["decision"], "observed", "{observed:#}");
    assert_valid(&report_schema(), &observed);

    for env in [&[][..], &[("DISCIPLINE_HOOK_RUN", "1")][..]] {
        let plain = report(env);
        assert_eq!(plain.get("hook"), None, "{env:?}: {plain:#}");
    }
}

#[test]
fn replay_output_conforms_to_the_replay_schema() {
    let repo = Repo::new();
    repo.git(&["checkout", "-q", "main"]);
    repo.write(
        "tests/a.rs",
        "#[test]\nfn kept() { assert_eq!(1 + 1, 2); }\n",
    );
    repo.commit("test: base (#1)");
    repo.write("tests/a.rs", "#[test]\nfn kept() {}\n");
    repo.commit("test: gut kept (#2)");
    repo.write("docs/notes.md", "# Notes\n");
    repo.commit("docs: notes (#3)");
    let weakening = repo.git_output(&["rev-parse", "HEAD~1"]).trim().to_string();
    // A forge that knows #2's author, so a case carries `actor` and `pr` from the forge,
    // under a configuration that refuses the override: every field is populated.
    let api = FakeForge::start();
    api.serve(
        &format!("repos/o/r/commits/{weakening}/pulls"),
        serde_json::json!([{
            "number": 2,
            "merged_at": "2026-09-21T00:00:00Z",
            "user": {"login": "outsider"},
            "body": "allow-assertion-drop: kept replaced by an integration test",
            "head": {"sha": "feedbeef"}
        }]),
    );
    let cfg = repo.file("candidate.toml");
    std::fs::write(
        &cfg,
        format!("{CONFIG_HEAD}[directives]\nfail_on_overrides = true\nallowed_override_actors = [\"lead\"]\n"),
    )
    .unwrap();
    let url = api.url();
    let run = repo.run(
        &[
            "replay",
            "--last",
            "2",
            "--ref",
            "main",
            "--json",
            "--config",
            cfg.to_str().unwrap(),
        ],
        &[
            ("GITHUB_REPOSITORY", "o/r"),
            ("DISCIPLINE_FORGE_API_URL", url.as_str()),
            ("GITHUB_TOKEN", "t"),
        ],
    );
    assert_eq!(run.code, 0, "{}", run.stderr);
    let summary: Value = serde_json::from_str(&run.stdout).unwrap();
    assert_eq!(
        summary["refused_overrides_by_gate"]["assertion-reduction"],
        serde_json::json!(["#2"]),
        "{summary:#}"
    );
    assert_valid(&replay_schema(), &summary);

    // A forge that answers 403: the blocked case becomes `could_not_check` with a detail.
    let denied = FakeForge::start();
    let url = denied.url();
    let run = repo.run(
        &["replay", "--last", "2", "--ref", "main", "--json"],
        &[
            ("GITHUB_REPOSITORY", "o/r"),
            ("DISCIPLINE_FORGE_API_URL", url.as_str()),
        ],
    );
    let summary: Value = serde_json::from_str(&run.stdout).unwrap();
    assert_eq!(summary["could_not_check"], 1, "{summary:#}");
    assert_valid(&replay_schema(), &summary);
}

#[test]
fn audit_output_conforms_to_the_audit_schema() {
    let repo = Repo::new();
    repo.git(&["checkout", "-q", "main"]);
    repo.write(
        "discipline.toml",
        &format!("{CONFIG_HEAD}[directives]\nmax_overrides = 1\n"),
    );
    repo.commit("chore: adopt (#1)");
    // Every optional field is populated by one record or another.
    repo.write(
        "discipline.toml",
        &format!("{CONFIG_HEAD}[directives]\nmax_overrides = 3\n"),
    );
    repo.write("src/b.rs", "// discipline:allow(pii): fixture host\n");
    repo.write(
        "discipline-baseline.toml",
        "version = 2\n[[findings]]\ngate = \"pii\"\nrule = \"r\"\npath = \"src/b.rs\"\nfingerprint = \"\"\n",
    );
    repo.commit(
        "chore: loosen (#2)\n\n<!-- allow-gate-weakening: directives budget for the release -->\n",
    );
    repo.write(
        "discipline.toml",
        &format!("{CONFIG_HEAD}not_a_table = 1\n"),
    );
    repo.commit("chore: break it");
    let run = repo.run(
        &[
            "audit",
            "--last",
            "2",
            "--ref",
            "main",
            "--json",
            "--reasons",
        ],
        &[],
    );
    assert_eq!(run.code, 0, "{}", run.stderr);
    let summary: Value = serde_json::from_str(&run.stdout).unwrap();
    let kinds: Vec<&str> = summary["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["kind"].as_str().unwrap())
        .collect();
    for kind in [
        "config-unreadable",
        "directive",
        "config",
        "baseline",
        "inline-marker",
    ] {
        assert!(kinds.contains(&kind), "{kind} missing: {summary:#}");
    }
    assert_valid(&audit_schema(), &summary);
}

/// A repository whose check reports several findings across files and gates, with a note
/// on stderr (no discipline.toml).
fn noisy_repo() -> Repo {
    let repo = Repo::new();
    repo.git(&["checkout", "-q", "main"]);
    repo.write(
        "tests/a.rs",
        "#[test]\nfn kept() { assert_eq!(1 + 1, 2); }\n",
    );
    repo.commit("test: base");
    repo.git(&["checkout", "-q", "-B", "work"]);
    repo.write(
        "tests/a.rs",
        "#[test]\nfn kept() {}\n\n#[test]\nfn ghost() {}\n",
    );
    repo.write("tests/b.rs", "#[test]\nfn other() { assert!(true); }\n");
    repo.write("docs/plan.md", "# Plan\n\nShip it in 3 weeks.\n");
    repo.write(
        "src/lib.rs",
        "pub fn read(p: *const u8) -> u8 {\n    unsafe { *p }\n}\n",
    );
    repo.commit("feat: several findings");
    repo
}

/// `--timings` (or `DISCIPLINE_TIMINGS=1`) adds a `timings` object and changes nothing
/// else in the report: wall time is never part of a verdict (#995). Its counters are
/// deterministic, the same on every run of one tree.
#[test]
fn timings_are_reported_only_on_request_and_apart_from_the_verdict() {
    let repo = noisy_repo();
    let run = |args: &[&str], env: &[(&str, &str)]| -> Value {
        let mut all = vec!["check", "--format", "json", "--base", "main"];
        all.extend_from_slice(args);
        let out = repo.run(&all, env);
        assert_eq!(out.code, 1, "{}", out.stderr);
        serde_json::from_str(&out.stdout).unwrap()
    };
    let plain = run(&[], &[]);
    assert_eq!(plain.get("timings"), None, "{plain:#}");
    assert_eq!(
        run(&[], &[("DISCIPLINE_TIMINGS", "0")]).get("timings"),
        None
    );

    let flagged = run(&["--timings"], &[]);
    let by_env = run(&[], &[("DISCIPLINE_TIMINGS", "1")]);
    for timed in [&flagged, &by_env] {
        assert_valid(&report_schema(), timed);
        let mut rest = timed.clone();
        rest.as_object_mut().unwrap().remove("timings");
        assert_eq!(rest, plain, "the verdict moved with the timings");
    }
    let t = &flagged["timings"];
    let names = |list: &str| -> Vec<String> {
        t[list]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap().to_string())
            .collect()
    };
    // Every gate that ran has an entry, in the order the report lists them.
    let ran: Vec<String> = plain["outcomes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|o| o["enabled"] != false)
        .map(|o| o["gate"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names("gates"), ran);
    let phases = names("phases");
    for phase in ["repository", "configuration", "agent-diff", "vocabulary"] {
        assert!(phases.iter().any(|p| p == phase), "{phase}: {phases:?}");
    }
    // The diff extraction five gates share is charged to its phase, not to the first
    // of them.
    let entry = |list: &str, name: &str| -> Value {
        t[list]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == name)
            .cloned()
            .unwrap()
    };
    assert_eq!(entry("phases", "agent-diff")["calls"], 1);
    assert!(
        entry("phases", "agent-diff")["counters"]["extract_calls"]
            .as_u64()
            .unwrap()
            > 0,
        "{t:#}"
    );
    assert_eq!(
        entry("gates", "assertion-reduction")["counters"]["extract_calls"],
        0,
        "{t:#}"
    );
    // The counters are the same on every run of the tree; the times are not compared.
    let counters = |v: &Value| -> Vec<Value> {
        let t = &v["timings"];
        ["phases", "gates"]
            .iter()
            .flat_map(|l| t[*l].as_array().unwrap().iter())
            .map(|e| serde_json::json!([e["name"], e["calls"], e["counters"]]))
            .chain(std::iter::once(t["counters"].clone()))
            .collect()
    };
    assert_eq!(counters(&flagged), counters(&by_env));
}

#[test]
fn the_same_tree_gives_byte_identical_reports() {
    let repo = noisy_repo();
    for format in ["json", "sarif"] {
        let first = repo.run(&["check", "--format", format, "--base", "main"], &[]);
        let second = repo.run(&["check", "--format", format, "--base", "main"], &[]);
        assert_eq!(first.code, 1, "{}", first.stdout);
        assert_eq!(
            first.stdout, second.stdout,
            "{format} output differs between runs"
        );
    }
}

#[test]
fn stdout_carries_only_the_requested_format() {
    let repo = noisy_repo();
    for format in ["json", "sarif"] {
        let run = repo.run(
            &[
                "check",
                "--format",
                format,
                "--base",
                "main",
                "--fail-on-warnings",
            ],
            &[],
        );
        assert!(
            !run.stderr.is_empty(),
            "the fixture should print notes on stderr"
        );
        let parsed: Result<Value, _> = serde_json::from_str(&run.stdout);
        assert!(
            parsed.is_ok(),
            "{format}: stdout is not a single JSON document:\n{}",
            run.stdout
        );
    }
    // A run that cannot start prints one JSON document saying why (the error is also
    // on stderr), and nothing on stdout in a format with no such field.
    repo.write("discipline.toml", "not = [valid\n");
    let broken = repo.run(&["check", "--format", "json", "--base", "main"], &[]);
    assert_eq!(broken.code, 2, "{}", broken.stderr);
    let report: Value = serde_json::from_str(&broken.stdout)
        .unwrap_or_else(|e| panic!("exit 2 prints one JSON document: {e}\n{}", broken.stdout));
    assert_eq!(report["could_not_check"]["reason"], "configuration");
    assert_eq!(report["outcomes"], serde_json::json!([]));
    for format in ["terminal", "sarif", "agent-prompt"] {
        let run = repo.run(&["check", "--format", format, "--base", "main"], &[]);
        assert_eq!(run.code, 2, "{format}: {}", run.stderr);
        assert_eq!(run.stdout, "", "{format}: exit 2 prints no partial report");
    }
}
