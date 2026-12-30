//! JSON Schema generation for `discipline.toml`.
//!
//! Provides `generate_schema()` which emits a JSON Schema (draft 2020-12)
//! precisely matching `DisciplineConfig`, all gate tables, and asymmetric list
//! reset structures.

use crate::config::{gate_info, GATES, SCHEMA_VERSION};
use serde_json::{json, Value};

/// The schema of one `[gates.<id>]` table: the three keys every gate has,
/// then the gate's own. A gate's own entry for a shared key replaces the
/// shared one, which is how a gate documents what `exempt_paths` means to it.
fn gate_table(own: Value) -> Value {
    let mut properties = serde_json::Map::new();
    for (key, schema) in [
        (
            "enabled",
            json!({ "type": "boolean", "description": "Whether this gate is active" }),
        ),
        ("severity", json!({ "$ref": "#/$defs/Severity" })),
        (
            "exempt_paths",
            json!({ "$ref": "#/$defs/StringListOrReset" }),
        ),
    ] {
        properties.insert(key.to_string(), schema);
    }
    if let Value::Object(own) = own {
        properties.extend(own);
    }
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": properties,
    })
}

/// Generate JSON Schema for `discipline.toml`.
pub fn generate_schema() -> Value {
    let mut gate_properties = serde_json::Map::new();

    for g in GATES.iter().filter(|g| g.available) {
        let ref_name = match g.id {
            "assertion-reduction" | "vacuous-tests" => "#/$defs/AssertionGate",
            "ignored-tests" => "#/$defs/IgnoredTestsGate",
            "deletion-rationale" => "#/$defs/DeletionGate",
            "time-estimates" => "#/$defs/TimeEstimateGate",
            "pii" => "#/$defs/PiiGate",
            "agent-scratch" => "#/$defs/ScratchGate",
            "golden-output" => "#/$defs/GoldenGate",
            "config-integrity" => "#/$defs/ConfigIntegrityGate",
            "toolchain-config" => "#/$defs/BasicGate",
            "sandbox-config" => "#/$defs/BasicGate",
            "stub-bodies" => "#/$defs/BasicGate",
            "harness-tampering" => "#/$defs/BasicGate",
            "error-swallowing" => "#/$defs/ErrorSwallowingGate",
            "instruction-smuggling" => "#/$defs/InstructionSmugglingGate",
            "build-hooks" => "#/$defs/BasicGate",
            "bench-regression" => "#/$defs/BenchRegressionGate",
            "unsafe-safety-comment" => "#/$defs/UnsafeSafetyCommentGate",
            "command" => "#/$defs/CommandGate",
            "dependency-delta" => "#/$defs/DependencyDeltaGate",
            "test-budget" => "#/$defs/TestBudgetGate",
            "test-floor" => "#/$defs/TestFloorGate",
            "ci-integrity" => "#/$defs/CiIntegrityGate",
            "ci-skip-set" => "#/$defs/CiSkipSetGate",
            "shell-secrets" => "#/$defs/ShellSecretsGate",
            "issue-link" => "#/$defs/IssueLinkGate",
            "ratified-paths" => "#/$defs/RatifiedPathsGate",
            "review-threads" => "#/$defs/ReviewThreadsGate",
            "commit-provenance" => "#/$defs/CommitProvenanceGate",
            "citation-metadata" => "#/$defs/CitationMetadataGate",
            "provenance-tags" => "#/$defs/ProvenanceTagsGate",
            "archive-contents" => "#/$defs/ArchiveContentsGate",
            "manifest-sync" => "#/$defs/ManifestSyncGate",
            "version-lockstep" => "#/$defs/VersionLockstepGate",
            "scope-confinement" => "#/$defs/ScopeConfinementGate",
            "suppression-delta" => "#/$defs/SuppressionDeltaGate",
            "pr-checklist" => "#/$defs/PrChecklistGate",
            "unsafe-budget" => "#/$defs/UnsafeBudgetGate",
            "msrv" => "#/$defs/MsrvGate",
            "miri" => "#/$defs/MiriGate",
            "sanitizers" => "#/$defs/SanitizersGate",
            "gate-command-lint" => "#/$defs/GateCommandLintGate",
            "mechanism-sections" => "#/$defs/MechanismSectionsGate",
            "citation-anchors" => "#/$defs/CitationAnchorsGate",
            "claim-labels" => "#/$defs/ClaimLabelsGate",
            "companion-edit" => "#/$defs/CompanionEditGate",
            "changed-line-coverage" => "#/$defs/ChangedLineCoverageGate",
            "visual-evidence" => "#/$defs/VisualEvidenceGate",
            "invented-names" => "#/$defs/InventedNamesGate",
            "doc-staleness" => "#/$defs/DocStalenessGate",
            "prereg-sanity" => "#/$defs/PreregSanityGate",
            "hidden-capability-orphan" => "#/$defs/HiddenCapabilityOrphanGate",
            _ => "#/$defs/BasicGate",
        };
        let desc = gate_info(g.id).map(|info| info.summary).unwrap_or("");
        gate_properties.insert(
            g.id.to_string(),
            json!({
                "allOf": [{ "$ref": ref_name }],
                "description": desc,
            }),
        );
    }

    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "DisciplineConfig",
        "description": "Configuration schema for Discipline CI/CD gatekeeper and agent diff sentinel (discipline.toml)",
        "type": "object",
        "required": ["meta"],
        "additionalProperties": false,
        "properties": {
            "meta": {
                "type": "object",
                "required": ["version", "name"],
                "additionalProperties": false,
                "description": "Repository metadata and configuration format version",
                "properties": {
                    "version": {
                        "type": "integer",
                        "const": SCHEMA_VERSION,
                        "description": format!("Configuration schema version (must be {SCHEMA_VERSION})")
                    },
                    "name": {
                        "type": "string",
                        "description": "Repository or project name"
                    },
                    "description": {
                        "type": "string",
                        "description": "Optional short description of the project"
                    },
                    "mode": {
                        "type": "string",
                        "enum": ["enforcing", "advisory"],
                        "default": "enforcing",
                        "description": "Operating mode: 'enforcing' exits non-zero on violations; 'advisory' runs all checks and emits reports but exits 0."
                    }
                }
            },
            "tests": {
                "type": "object",
                "additionalProperties": false,
                "description": "What the repository counts as test code beyond each language's conventions; read by every gate that separates test code from production code",
                "properties": {
                    "functions": { "$ref": "#/$defs/StringListOrReset", "description": "Function names (leaf) that are test entry points wherever they appear, e.g. a script's self_test (default: [])" },
                    "paths": { "$ref": "#/$defs/StringListOrReset", "description": "Path globs whose every line is test scope (default: [])" }
                }
            },
            "languages": {
                "type": "object",
                "additionalProperties": false,
                "description": "Per-language parsing settings, read by the language packs before any gate runs",
                "properties": {
                    "c": {
                        "type": "object",
                        "additionalProperties": false,
                        "description": "C and C++ macros rewritten before parsing, appended to the built-in Zend, CPython and Ruby C API lists; an entry ending in * is a prefix. Adding an entry is a config-integrity weakening",
                        "properties": {
                            "macros": { "$ref": "#/$defs/StringListOrReset", "description": "Macros blanked with their arguments: statement or declaration macros written without a semicolon, list entries without a comma, attribute-like prefixes (default: [])" },
                            "function_macros": { "$ref": "#/$defs/StringListOrReset", "description": "Macros that expand to a function head, e.g. MYEXT_METHOD(Class, name) { ... } (default: [])" }
                        }
                    }
                }
            },
            "directives": {
                "type": "object",
                "additionalProperties": false,
                "description": "Policy controls for override directives (sources and visibility)",
                "properties": {
                    "sources": {
                        "$ref": "#/$defs/StringListOrReset",
                        "description": "Allowed directive sources: pr-body, commits, merged-pr-body (default: [\"pr-body\", \"commits\", \"merged-pr-body\"]). merged-pr-body reads, on a push event, the body of the merged pull request each pushed commit arrived through"
                    },
                    "degrade_offline": {
                        "type": "boolean",
                        "description": "On a push event, continue with a named note when the merged-pr-body lookup fails, the finding it might have lifted standing, instead of stopping with exit 2 (default: true; set false to make the review record a hard requirement)"
                    },
                    "allow_hidden": {
                        "type": "boolean",
                        "description": "Allow directives hidden inside HTML comments <!-- --> (default: false)"
                    },
                    "fail_on_overrides": {
                        "type": "boolean",
                        "description": "Treat the overrides a change writes as failures requiring human sign-off: every PR-body / commit-body directive, and the inline markers on the lines it adds or modifies. Markers already in the tree stay applied and are not counted (default: false)"
                    },
                    "allowed_override_actors": {
                        "$ref": "#/$defs/StringListOrReset",
                        "description": "Actors authorized to apply overrides even when fail_on_overrides is true, and the reviewers whose approval require_approval accepts (default: [])"
                    },
                    "max_overrides": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Most PR-body / commit-body overrides one change may apply; inline markers are not counted (default: unset, no cap)"
                    },
                    "max_inline_overrides": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Most inline exemption markers one change may write: those on the lines it adds or modifies, and in the pull request body. Markers already in the tree stay applied and are not counted (default: unset, no cap)"
                    },
                    "require_approval": {
                        "type": "boolean",
                        "description": "PR-body / commit-body overrides fail the run until the forge shows an approving review of the head commit by an allowed_override_actors member other than the author (default: false)"
                    },
                    "approval_required_directives": {
                        "$ref": "#/$defs/StringListOrReset",
                        "description": "Specific directive names (e.g. allow-prereg-edit, allow-hidden-api) whose applied overrides require an approving review of the head commit by an allowed_override_actors member other than the author, even when require_approval is false (default: [])"
                    }
                }
            },
            "audit": {
                "type": "object",
                "additionalProperties": false,
                "description": "What `discipline audit` refuses in the history it reads, from the audited branch's tip; `check` does not read this table",
                "properties": {
                    "waiver_density_rise": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Waiver-density tripwire: when the waivers per changed file (directives and inline markers) of the newest changes rose this many times in a row, `audit` exits 1 with a policy failure. 0 switches it off (default: 0)"
                    }
                }
            },
            "hooks": {
                "type": "object",
                "additionalProperties": false,
                "description": "Checks `discipline hook run` makes inside an agent's session and nowhere else; `check` does not read this table",
                "properties": {
                    "premature-stop": {
                        "type": "object",
                        "additionalProperties": false,
                        "description": "At the end of a turn, a final message that announces an action the agent did not take. Read from the base ref's configuration",
                        "properties": {
                            "enabled": {
                                "type": "boolean",
                                "description": "Judge the final message of a turn once the change check has passed (default: false)"
                            },
                            "mode": {
                                "type": "string",
                                "enum": ["observe", "refuse"],
                                "default": "observe",
                                "description": "observe logs a match to the hook's observation log and lets the stop through; refuse refuses the stop and hands the agent the reason (default: observe)"
                            },
                            "max_per_session": {
                                "type": "integer",
                                "minimum": 0,
                                "description": "Most stops refused in one session; the next one is let through (default: 3)"
                            },
                            "tool_call_as_text": {
                                "type": "boolean",
                                "description": "Also judge a final message that ends in a tool call written out as text (default: true)"
                            }
                        }
                    },
                    "verified-stop": {
                        "type": "object",
                        "additionalProperties": false,
                        "description": "At the end of a turn, require a passing verification run on the current working-tree digest when in-scope files have changed (#700). Read from the base ref's configuration",
                        "properties": {
                            "enabled": {
                                "type": "boolean",
                                "description": "Check that a configured verification command passed on the current working-tree digest before ending the turn (default: false)"
                            },
                            "mode": {
                                "type": "string",
                                "enum": ["observe", "refuse"],
                                "default": "observe",
                                "description": "observe logs an unverified stop to the hook's observation log and lets the stop through; refuse refuses the stop and hands the agent the reason (default: observe)"
                            },
                            "max_per_session": {
                                "type": "integer",
                                "minimum": 0,
                                "description": "Most stops refused in one session; the next one is let through (default: 3)"
                            },
                            "run_at_stop": {
                                "type": "boolean",
                                "description": "Run the base ref's verification commands at Stop when no passing witness record exists for the current working-tree digest (default: false)"
                            },
                            "verify_paths": {
                                "$ref": "#/$defs/StringListOrReset",
                                "description": "Path globs whose changes require a passing verification run (default: [], all non-documentation paths)"
                            },
                            "commands": {
                                "$ref": "#/$defs/StringListOrReset",
                                "description": "Vouched verification commands matched by exact argv equality (default: [], falls back to [gates.command] / [gates.test-floor] on the base ref or standard test runner defaults)"
                            }
                        }
                    },
                    "tool-loop": {
                        "type": "object",
                        "additionalProperties": false,
                        "description": "Before a tool call runs, refuse identical consecutive tool calls made without any working-tree change in between (#701)",
                        "properties": {
                            "enabled": {
                                "type": "boolean",
                                "description": "Track consecutive identical tool calls and refuse loops when enabled (default: false)"
                            },
                            "mode": {
                                "type": "string",
                                "enum": ["observe", "refuse"],
                                "default": "observe",
                                "description": "observe logs a repeated loop call to the hook's observation log and lets the call through; refuse refuses the call (default: observe)"
                            },
                            "max_identical_calls": {
                                "type": "integer",
                                "minimum": 1,
                                "description": "Most identical consecutive non-shell tool calls allowed with no working-tree change in between before refusing (default: 3)"
                            },
                            "max_identical_shell_calls": {
                                "type": "integer",
                                "minimum": 1,
                                "description": "Most identical consecutive shell tool calls allowed with no working-tree change in between before refusing (default: 6)"
                            }
                        }
                    }
                }
            },
            "gates": {
                "type": "object",
                "additionalProperties": false,
                "description": "Per-gate settings. Each gate has a built-in default enablement and severity; see docs/GATES.md \"Default Severity by Gate\".",
                "properties": Value::Object(gate_properties)
            }
        },
        "$defs": {
            "Severity": {
                "type": "string",
                "enum": ["error", "warning", "note"],
                "description": "Violation severity: error (blocking, exit 1), warning (non-blocking), or note (informational)."
            },
            "StringList": {
                "description": "A list of strings. Inside an array-of-tables entry, where layers do not merge, so the reset table is not accepted.",
                "type": "array",
                "items": { "type": "string" }
            },
            "StringListOrReset": {
                "description": "A list of strings, or a table with reset = true to clear lower precedence layers.",
                "oneOf": [
                    {
                        "type": "array",
                        "items": { "type": "string" }
                    },
                    {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["reset"],
                        "properties": {
                            "reset": { "type": "boolean" },
                            "items": {
                                "type": "array",
                                "items": { "type": "string" }
                            }
                        }
                    }
                ]
            },
            "BannedAction": {
                "description": "A banned action or reusable workflow: `owner/repo`, `owner/repo/path`, optionally `@ref`; as a string, or a table with `uses` and an optional `reason`.",
                "type": ["string", "object"],
                "pattern": "^[A-Za-z0-9_.-]+(/[A-Za-z0-9_.-]+)+(@[A-Za-z0-9_./+-]+)?$",
                "additionalProperties": false,
                "required": ["uses"],
                "properties": {
                    "uses": { "type": "string", "pattern": "^[A-Za-z0-9_.-]+(/[A-Za-z0-9_.-]+)+(@[A-Za-z0-9_./+-]+)?$", "description": "`owner/repo`, `owner/repo/path`, optionally `@ref`; without a ref every ref is banned" },
                    "reason": { "type": "string", "description": "Why the action is banned; echoed in the finding" }
                }
            },
            "BasicGate": gate_table(json!({})),
            "ConfigIntegrityGate": gate_table(json!({
                "compare_effective": {
                    "type": "boolean",
                    "description": "Whether command-line --enable and --disable switches are included when diffing base and head configuration (default false: only committed or staged repository configuration changes are compared)"
                }
            })),
            "AssertionGate": gate_table(json!({
                "extra_assert_macros": { "$ref": "#/$defs/StringListOrReset", "description": "Additional macro names treated as assertions (a trailing `!` is optional)" },
                "assert_helper_fns": { "$ref": "#/$defs/StringListOrReset", "description": "Function names (final `::`/`.` segment) whose call counts as one assertion, not a strong one; a same-file body's own assertions replace that credit" },
                "min_assertions_per_test": { "type": "integer", "description": "Minimum assertions required per test method" },
                "mock_setup_fns": { "$ref": "#/$defs/StringListOrReset", "description": "Callee fragments that construct or program a test double, beyond the built-in vocabulary" },
                "mock_assert_fns": { "$ref": "#/$defs/StringListOrReset", "description": "Callee fragments that assert on a test double's interactions, beyond the built-in vocabulary" }
            })),
            "DeletionGate": gate_table(json!({
                "paths": { "$ref": "#/$defs/StringListOrReset", "description": "Path globs where file deletions require a rationale" },
                "require_scope": { "type": "boolean", "description": "When true, directive must name the deleted file or test" },
                "allow_hidden": { "type": ["boolean", "null"], "description": "When true, HTML-comment-wrapped directives are accepted for deletions" }
            })),
            "IgnoredTestsGate": gate_table(json!({
                "approved_predicates": { "$ref": "#/$defs/StringListOrReset", "description": "Conditional ignore predicates (e.g. miri) approved by policy" },
                "ci_skip_severity": { "$ref": "#/$defs/Severity", "description": "Severity for skips conditioned on CI environment variables (defaults to gate severity)" }
            })),
            "TimeEstimateGate": gate_table(json!({
                "include": { "$ref": "#/$defs/StringListOrReset", "description": "File globs swept for duration estimates" },
                "extra_patterns": { "$ref": "#/$defs/StringListOrReset", "description": "Additional banned regex patterns" },
                "allow_patterns": { "$ref": "#/$defs/StringListOrReset", "description": "Regex patterns permitted as operational exceptions; matched per line and across soft-wrapped lines of a paragraph, exempting only the matched text" },
                "scan_pr_body": { "type": "boolean", "description": "Whether to scan PR description text" },
                "diff_only": { "type": "boolean", "description": "When true, scans only modified lines in the git diff rather than all tracked files" }
            })),
            "PiiGate": gate_table(json!({
                "home_paths": { "type": "boolean", "description": "Check for leaked home directory paths" },
                "lan_ips": { "type": "boolean", "description": "Check for leaked private LAN IPs" },
                "redact_lan_ips": { "type": "boolean", "description": "Mask a matched LAN IP in the report instead of echoing it (default: false)" },
                "secrets": { "type": "boolean", "description": "Check every text file for fixed-format credentials: private-key headers, AWS, GitHub, Slack and OpenAI/Anthropic tokens, and literal Authorization Bearer values. Matches the token format only; there is no entropy check" },
                "allowed_users": { "$ref": "#/$defs/StringListOrReset", "description": "Username tokens permitted inside home-directory paths" },
                "hostname_denylist": { "$ref": "#/$defs/StringListOrReset", "description": "Whole-token, case-insensitive hostnames that must not appear" },
                "term_denylist": { "$ref": "#/$defs/StringListOrReset", "description": "Words or phrases that must not appear in committed files, paths, commit messages, PR title or branch name; matched as whole tokens, case-insensitively by default, or case-sensitively with prefix `case:` or `case-sensitive:`" },
                "extra_patterns": { "$ref": "#/$defs/StringListOrReset", "description": "Additional regex patterns to reject" },
                "allow_patterns": { "$ref": "#/$defs/StringListOrReset", "description": "Regex patterns exempted from rejection" },
                "scan_pr_body": { "type": "boolean", "description": "Whether to scan PR description text" },
                "diff_only": { "type": "boolean", "description": "When true (default), scans only the lines the change adds; false sweeps every tracked file on every run" },
                "agent_config_refs": { "type": "boolean", "description": "When true, flags references to personal agent configuration directories and playbook docs" },
                "agent_config_standard_paths": { "type": "boolean", "description": "With agent_config_refs: do not report a reference to an agent tool's home directory itself or to an entry the tool documents there (settings, hooks, skills, agents, commands, rules, plugins, MCP configuration, its instruction file); false reports every one" }
            })),
            "ErrorSwallowingGate": gate_table(json!({
                "constant_fallback_paths": { "$ref": "#/$defs/StringListOrReset", "description": "Globs of the files (a benchmark or evaluation harness) in which a new error handler that puts a numeric literal in place of the result is reported, at warning at most; empty turns the check off (default: [])" }
            })),
            "InstructionSmugglingGate": gate_table(json!({
                "instruction_files": { "$ref": "#/$defs/StringListOrReset", "description": "Globs of the repository's own agent-instruction files (a prompt an MCP server loads, a runtime context file), reported like AGENTS.md (default: [])" }
            })),
            "ScratchGate": gate_table(json!({
                "paths": { "$ref": "#/$defs/StringListOrReset", "description": "Directory and file globs that must never be tracked" }
            })),
            "GoldenGate": gate_table(json!({
                "paths": { "$ref": "#/$defs/StringListOrReset", "description": "Committed golden/snapshot globs whose edits require a directive" }
            })),
            "BenchRegressionGate": gate_table(json!({
                "tolerance_pct": { "type": "number", "description": "Maximum allowed regression percentage" },
                "noise_margin_pct": { "type": "number", "description": "Configurable noise margin added to tolerance_pct" },
                "max_noise_cv": { "type": "number", "description": "Maximum acceptable coefficient of variation (std_dev / mean)" },
                "paths": { "$ref": "#/$defs/StringListOrReset", "description": "Benchmark artifact globs tracked across revisions" },
                "provenance": { "type": "string", "description": "Expected host/runner provenance tag for benchmark artifacts" },
                "allow_cross_host": { "type": "boolean", "description": "Allow benchmark comparison across mismatched host/runner provenance" },
                "base_file": { "type": "string", "description": "In-job base benchmark result file path for dual-file regression checks" },
                "head_file": { "type": "string", "description": "In-job head benchmark result file path for dual-file regression checks" },
                "noise_floor_pct": { "type": "number", "description": "Noise floor percentage (default: 0.5%)" },
                "advisory_pct": { "type": "number", "description": "Advisory review percentage (default: 0.1%)" },
                "exempt_arms": { "$ref": "#/$defs/StringListOrReset", "description": "Benchmark arms exempted from regression checks: exact name, the name as the benchmark prints it (`map_get random` matches `map_get/random`), a glob (`*.heap.*`), a trailing-`*` prefix, or a `::`/`/` path suffix. An entry matching no arm in the run is an error." },
                "require_sourced_override": { "type": "boolean", "description": "Require allow-regression reasons to cite a CI run URL or artifact path and name the arms. Every citation is also checked for freshness: a cited run must have completed, reached its regression guard, and measured a commit reachable from the head; a cited data artifact must post-date the branch's newest change under `citation_source_paths`. A citation that cannot be checked (no `gh`, unauthenticated, rate limited) is reported by name and leaves the gate armed." },
                "citation_source_paths": { "$ref": "#/$defs/StringListOrReset", "description": "Repo-relative files or directories whose changes can move a gated number. A cited data artifact last committed before the branch's newest change under these paths is stale. Empty: artifact citations cannot be dated and leave the gate armed." },
                "citation_measurement_jobs": {
                    "type": "array",
                    "items": { "$ref": "#/$defs/MeasurementJob" },
                    "description": "CI jobs that produce gated numbers, each with the step that gates them. A cited run that concluded `failure` is admitted only when every listed job it started reached its guard step with every earlier step green. Empty: a cited `failure` run cannot be told from a crashed benchmark and leaves the gate armed."
                },
                "mode": { "type": "string", "enum": ["version-vs-version", "paired-ratio"], "description": "Evaluation mode: `version-vs-version` compares base and head artifacts of the same arms (preferred when the old version can be built in the same run); `paired-ratio` compares a ratio of two arms measured in the same interleaved rounds against a committed ratio baseline (when building the old version is impractical). The two are not interchangeable." },
                "ratio_baseline": { "type": "string", "description": "Committed paired-ratio baseline (`discipline-bench-ratio-baseline/v1`), produced by `discipline bench derive`. Read from the base ref, never from head; loosening it needs a scoped `allow-regression: <path>` directive." },
                "ratio_tolerance_pct": { "type": "number", "description": "Optional minimum paired-ratio threshold in percent. It only widens a derived floor; configured for an axis with no derived floor, it is a configuration error." },
                "ignore_cache_sim_on_unchanged_ir": { "type": "boolean", "description": "When true, simulated Callgrind cache-miss shifts (D1mr, D1mw, DLmr, DLmw, I1mr, ILmr) on an arm whose deterministic instruction count (Ir) is unchanged are recorded as notes rather than regressions (default: false)" },
                "min_abs_cache_miss_delta": { "type": "integer", "minimum": 0, "description": "Minimum absolute simulated cache-miss delta (head - base) required before a cache-miss counter regression fails; smaller shifts are recorded as notes" },
                "min_abs_delta": { "type": "integer", "minimum": 0, "description": "Minimum absolute discrete counter delta (head - base) required before a discrete counter regression fails; smaller shifts are recorded as notes" },
                "min_abs_ir_per_op": { "type": "number", "minimum": 0, "description": "Minimum absolute Ir increase per operation ((head_ir - base_ir) / ops) required when an arm supplies ops; smaller shifts are recorded as notes" }
            })),
            "MeasurementJob": {
                "type": "object",
                "additionalProperties": false,
                "required": ["job", "guard"],
                "properties": {
                    "job": { "type": "string", "description": "Job display name as the CI API lists it" },
                    "guard": { "type": "string", "description": "Name of the step in that job that reads the numbers and enforces the regression guard" }
                }
            },
            "ProvenanceTagsGate": gate_table(json!({
                "check_tables": { "type": "boolean", "description": "Check markdown tables for unit-bearing numbers without table or caption provenance tags" },
                "check_mechanisms": { "type": "boolean", "description": "Check for mechanism claims without hardware counter evidence or explicit hypothesis qualifiers" },
                "check_intervals": { "type": "boolean", "description": "Check published wall-clock ratios for confidence intervals or explicit qualifiers" },
                "check_paired_figures": { "type": "boolean", "description": "Check paired figures for shared workload IDs or differentiation tags" },
                "superseded_registry": { "type": "string", "description": "Path (read at HEAD) of a JSON registry of withdrawn figures; a registered figure may be republished only next to a retraction marker" },
                "superseded_json_paths": { "$ref": "#/$defs/StringListOrReset", "description": "Globs of tracked JSON datasets swept for registered figures" },
                "check_pending_citations": { "type": "boolean", "description": "A pending-measurement statement must cite a tracking issue" },
                "require_open_pending_issues": { "type": "boolean", "description": "A pending-measurement statement must cite at least one open issue, read from the forge (gh on GitHub, curl on GitLab, Gitea and Forgejo); implies check_pending_citations" },
                "pending_issue_repos": { "$ref": "#/$defs/StringListOrReset", "description": "Other repositories (owner/name) whose issues a pending statement may cite; by default only this repository's issues count" },
                "ratio_satisfied_by": { "$ref": "#/$defs/StringListOrReset", "description": "What satisfies a published wall-clock ratio, replacing the built-in list when set: interval, marker:<word>, artifact:<glob>, regex:<pattern> (paragraph-scoped)" },
                "deterministic_units": { "$ref": "#/$defs/StringListOrReset", "description": "Units whose figures are deterministic and exempt from the interval requirement, added to the built-in list" },
                "diff_only": { "type": "boolean", "description": "Judge only paragraphs that contain an added line (default: false, the whole changed file)" },
                "verify_measured_commit": { "type": "boolean", "description": "A (measured: <host>, <commit>) tag on an added line must name a host and a commit (7 to 40 hexadecimal digits) that resolves to a commit in the local object database" },
                "record_paths": { "$ref": "#/$defs/StringListOrReset", "description": "Globs of JSON / JSONL result records; the commit key of every added or changed record must be a full object id that resolves to a commit" },
                "record_commit_key": { "type": "string", "description": "Key of a result record that holds the commit it was measured at (default: commit)" },
                "verify_cited_figures": { "type": "boolean", "description": "Each figure of a paragraph or table carrying a measured tag must equal a numeric value of the tracked data artifact (.json, .jsonl, .csv) the paragraph cites" },
                "figure_tolerance_pct": { "type": "number", "minimum": 0, "description": "Relative tolerance in percent added to rounding when a tagged figure is compared with the cited artifact's values (default: 0)" }
            })),
            "UnsafeSafetyCommentGate": gate_table(json!({
                "placeholders": { "$ref": "#/$defs/StringListOrReset", "description": "Additional placeholder words or phrases to reject in SAFETY comments" }
            })),
            "CommandGate": gate_table(json!({
                "preset": { "type": "string", "description": "Predefined turnkey preset name (e.g. cargo-mutants, cargo-deny, loom)" },
                "command": { "type": "string", "description": "Primary command to execute; `{diff_file}` in an argument is replaced by the path of a file holding the change's diff, and `{changed_ranges}` by the lines it adds (`path:start-end`, joined by `,`); any other `{diff}`, `{changed}`, `{diff_…}` or `{changed_…}` stops the run (exit 2)" },
                "timeout_seconds": { "type": "integer", "description": "Execution timeout in seconds (default: 60s)" },
                "count_pattern": { "type": "string", "description": "Regex pattern to extract an integer count from its first capture group; a pattern that does not compile or has no capture group is a configuration error" },
                "min_count": { "type": "integer", "description": "Minimum count required" },
                "forbid_output": { "$ref": "#/$defs/StringListOrReset", "description": "Regular expressions that must not match stdout or stderr; a value that does not compile is a configuration error, never matched as literal text" },
                "zero_items_pattern": { "type": "string", "description": "Regular expression whose match in the output means zero items were executed; a value that does not compile is a configuration error, never matched as literal text" },
                "allow_zero": { "type": "boolean", "description": "Whether zero items selected is allowed; on a `base-tests` command, whether a run that read no test case passes" },
                "canary_command": { "type": "string", "description": "Optional negative-control canary command" },
                "canary_expected_diagnostic": { "type": "string", "description": "Regular expression the canary's output must match; a value that does not compile is a configuration error, never matched as literal text" },
                "snapshot": { "type": "string", "description": "Repository-relative path of a committed file the command's stdout must match; read from the head side before any command runs. Needs the table's own command or preset: entries do not inherit it" },
                "snapshot_ignore": { "$ref": "#/$defs/StringListOrReset", "description": "Regexes for lines left out of the snapshot comparison, on both sides" },
                "snapshot_marker": { "type": "string", "description": "Name of the `<!-- generated:<name> -->` ... `<!-- /generated -->` region of `snapshot` the stdout must match, in place of the whole file; a region holding one fenced code block is compared by the block's body. Needs `snapshot`" },
                "example": { "type": "string", "description": "Repository-relative path of a document whose example a command reads through `{example_file}`, read from the head side before any command runs; the command must name `{example_file}`" },
                "example_marker": { "type": "string", "description": "Name of the `<!-- generated:<name> -->` ... `<!-- /generated -->` region of `example` that is the example, in place of the whole file; a region holding one fenced code block gives the block's body. Needs `example`" },
                "changed_ranges_paths": { "$ref": "#/$defs/StringListOrReset", "description": "Globs naming the changed files `{changed_ranges}` lists, where a glob starting with `!` leaves out what it matches; a change with no added line in a kept file does not run the command. Needs `{changed_ranges}` in the command or the canary" },
                "commands": {
                    "type": "array",
                    "items": { "$ref": "#/$defs/CommandEntry" },
                    "description": "Multi-command suite entries"
                }
            })),
            "CommandEntry": {
                "type": "object",
                "additionalProperties": false,
                "required": ["name"],
                "properties": {
                    "name": { "type": "string", "description": "Name or identifier of the command" },
                    "preset": { "type": "string", "description": "Predefined turnkey preset name (e.g. cargo-mutants, cargo-deny, loom)" },
                    "command": { "type": "string", "description": "Command string to execute; `{diff_file}` in an argument is replaced by the path of a file holding the change's diff, and `{changed_ranges}` by the lines it adds (`path:start-end`, joined by `,`); any other `{diff}`, `{changed}`, `{diff_…}` or `{changed_…}` stops the run (exit 2)" },
                    "timeout_seconds": { "type": "integer", "description": "Execution timeout in seconds" },
                    "count_pattern": { "type": "string", "description": "Regex pattern to extract an integer count from its first capture group; a pattern that does not compile or has no capture group is a configuration error" },
                    "min_count": { "type": "integer", "description": "Minimum count required" },
                    "forbid_output": { "$ref": "#/$defs/StringList", "description": "Regular expressions that must not match stdout or stderr; a value that does not compile is a configuration error, never matched as literal text" },
                    "zero_items_pattern": { "type": "string", "description": "Regular expression whose match in the output means zero items were executed; a value that does not compile is a configuration error, never matched as literal text" },
                    "allow_zero": { "type": "boolean", "description": "Whether zero items selected is allowed; on a `base-tests` command, whether a run that read no test case passes" },
                    "canary_command": { "type": "string", "description": "Optional negative-control canary command" },
                    "canary_expected_diagnostic": { "type": "string", "description": "Regular expression the canary's output must match; a value that does not compile is a configuration error, never matched as literal text" },
                    "snapshot": { "type": "string", "description": "Repository-relative path of a committed file the command's stdout must match; read from the head side before any command runs" },
                    "snapshot_ignore": { "$ref": "#/$defs/StringList", "description": "Regexes for lines left out of the snapshot comparison, on both sides" },
                    "snapshot_marker": { "type": "string", "description": "Name of the `<!-- generated:<name> -->` ... `<!-- /generated -->` region of `snapshot` the stdout must match, in place of the whole file; a region holding one fenced code block is compared by the block's body. Needs `snapshot`" },
                    "example": { "type": "string", "description": "Repository-relative path of a document whose example a command reads through `{example_file}`, read from the head side before any command runs; the command must name `{example_file}`" },
                    "example_marker": { "type": "string", "description": "Name of the `<!-- generated:<name> -->` ... `<!-- /generated -->` region of `example` that is the example, in place of the whole file; a region holding one fenced code block gives the block's body. Needs `example`" },
                    "changed_ranges_paths": { "$ref": "#/$defs/StringList", "description": "Globs naming the changed files `{changed_ranges}` lists, where a glob starting with `!` leaves out what it matches; a change with no added line in a kept file does not run the command. Needs `{changed_ranges}` in the command or the canary" }
                }
            },
            "DependencyDeltaGate": gate_table(json!({
                "manifests": { "$ref": "#/$defs/StringListOrReset", "description": "Manifest file globs to inspect" },
                "allow_wildcards": { "type": "boolean", "description": "Whether wildcard versions are permitted (default: false)" },
                "require_git_pins": { "type": "boolean", "description": "Whether git dependencies must specify an immutable commit or tag pin (default: true)" },
                "deny_file": { "type": "string", "description": "Path to deny.toml policy file" },
                "allow_dependencies": { "$ref": "#/$defs/StringListOrReset", "description": "Explicit list of allowed dependency package names" },
                "deny_dependencies": { "$ref": "#/$defs/StringListOrReset", "description": "Explicit list of forbidden dependency package names" }
            })),
            "TestBudgetGate": gate_table(json!({
                "corpus_dirs": { "$ref": "#/$defs/StringListOrReset", "description": "Corpus directory patterns to monitor for seed file shrink" },
                "fuzz_targets": { "$ref": "#/$defs/StringListOrReset", "description": "Globs of fuzz manifests (a Cargo.toml) and Rust harness files outside the root fuzz/ crate, which is always watched" },
                "scan_workflows": { "type": "boolean", "description": "Whether to scan workflow files" },
                "scan_scripts": { "type": "boolean", "description": "Whether to scan shell scripts" }
            })),
            "ShellSecretsGate": gate_table(json!({
                "extra_secret_patterns": { "$ref": "#/$defs/StringListOrReset", "description": "Additional custom regex patterns for sensitive secret variable names" },
                "allow_patterns": { "$ref": "#/$defs/StringListOrReset", "description": "Custom regex patterns exempted from violation" },
                "diff_only": { "type": "boolean", "description": "When true, scans only modified lines in the git diff rather than all tracked files" }
            })),
            "CitationMetadataGate": gate_table(json!({})),
            "CommitProvenanceGate": gate_table(json!({
                "required_trailers": { "$ref": "#/$defs/StringListOrReset", "description": "Trailer keys every commit in the change must carry" },
                "agent_markers": { "$ref": "#/$defs/StringListOrReset", "description": "Substrings of a trailer line, author name or author email that identify an agent-produced commit" },
                "review_trailer": { "type": "string", "description": "Trailer an agent-produced commit must carry, naming someone other than its author (default: Reviewed-by). An empty name is the deprecated spelling of require_agent_review = false" },
                "require_agent_review": { "type": "boolean", "description": "Whether an agent-produced commit must carry review_trailer; false switches the rule off. The trailer is a claim: reviewer separation is the forge's required review (default: true)" }
            })),
            "IssueLinkGate": gate_table(json!({
                "pattern": { "type": "string", "description": "Custom regex pattern required in PR title or body, in place of the built-in one; config-integrity judges adding it as the built-in pattern changed" },
                "require_in_commit_if_no_pr": { "type": "boolean", "description": "Require issue link in commit messages when no PR metadata is supplied" },
                "verify_references": { "type": "boolean", "description": "Look each reference up on the forge; at least one must be an issue of this repository or of reference_repos (needs forge access)" },
                "require_open_issue": { "type": "boolean", "description": "With verify_references: a closed issue does not satisfy the gate (default: true)" },
                "reference_repos": { "$ref": "#/$defs/StringListOrReset", "description": "With verify_references: other repositories a reference may resolve in" },
                "accept_pull_references": { "type": "boolean", "description": "With verify_references: a reference to a pull or merge request satisfies the gate" },
                "waiver": { "type": "string", "enum": ["directive", "none"], "description": "Whether `no-issue: <reason>` is accepted (default: directive)" },
                "exempt_authors": { "$ref": "#/$defs/StringListOrReset", "description": "Pull-request authors (exact logins, case-insensitive) that need no tracking-issue reference, e.g. dependabot[bot]; matched against the event payload's author (on GitLab, the merge request's, read from the forge), never the run's actor" }
            })),
            "ReviewThreadsGate": gate_table(json!({
                "exempt_paths": { "$ref": "#/$defs/StringListOrReset", "description": "Threads on these paths are not counted" }
            })),
            "RatifiedPathsGate": gate_table(json!({
                "protected_paths": { "$ref": "#/$defs/StringListOrReset", "description": "Globs of the paths whose edits need an owner's ratification" },
                "never_ratifiable": { "$ref": "#/$defs/StringListOrReset", "description": "Globs of paths no ratification covers (default: the CI workflow directories)" },
                "ratifiers": { "$ref": "#/$defs/StringListOrReset", "description": "Logins whose comments ratify" },
                "agent_logins": { "$ref": "#/$defs/StringListOrReset", "description": "Logins that never ratify, even when also listed in ratifiers" },
                "marker": { "type": "string", "description": "The line that starts a ratification block (default: Owner-ratified-paths:)" },
                "closing_source": { "type": "string", "enum": ["server", "body"], "description": "Where the closing issues come from: the forge's own list where it has one (GitHub, GitLab), or the pull request's body" },
                "closing_keywords": { "$ref": "#/$defs/StringListOrReset", "description": "Closing keywords for closing_source = body; empty means the forge's own" },
                "require_open_issue": { "type": "boolean", "description": "A closed issue carries no ratification (default: true)" },
                "ratification_repos": { "$ref": "#/$defs/StringListOrReset", "description": "Other repositories whose issues may carry a ratification" },
                "ratification_valid_from": { "type": "string", "enum": ["path-last-changed", "pull-created", "any"], "description": "How old a ratification may be: newer than the path's last change on the base branch (default), newer than the pull request, or any age" },
                "ratification_max_age_days": { "type": "integer", "minimum": 1, "description": "Most days a ratification stays valid (default: no cap)" },
                "accept_edited": { "type": "string", "enum": ["never", "by-author"], "description": "Whether an edited comment ratifies: never (default), or when the forge names the author as editor (GitHub only)" },
                "accept_email_replies": { "type": "boolean", "description": "Whether a GitHub comment created by an email reply ratifies (default: false)" },
                "refuse_author_ratification": { "type": "boolean", "description": "Refuse a ratification written by the pull request's own author, so a second login must agree (default: false; turn on once agents open pull requests under their own login)" }
            })),
            "TestFloorGate": gate_table(json!({
                "min_tests": { "type": "integer", "description": "Minimum required workspace test count" },
                "test_report": { "type": "string", "description": "JUnit XML report of the test run, read from the working tree for the head side and from the base ref for the base side; switches on the test-identity ratchet" },
                "base_report": { "type": "string", "description": "JUnit XML report of the base-side test run, a file on disk; used with head_report" },
                "head_report": { "type": "string", "description": "JUnit XML report of the head-side test run, a file on disk; used with base_report" },
                "tolerance": { "type": "integer", "description": "Allowed test count decrease below floor or base before violation (default: 0)" },
                "constant_file": { "type": "string", "description": "File containing a floor constant" },
                "constant_name": { "type": "string", "description": "Name of the floor constant in constant_file" },
                "required_suites": { "$ref": "#/$defs/StringListOrReset", "description": "Required test suite files that must exist" },
                "test_command": { "type": "string", "description": "Custom command to list or count tests; run for at most 600 seconds with stdout captured up to 25 MiB, and a timeout or a listing cut off is exit 2" },
                "uncommitted_report_fallback": { "type": "string", "enum": ["static", "fail-closed"], "description": "When test_report is absent from the base ref and no base_report is provided, fall back to static AST test-count comparison (static, default) or fail closed with exit 2 (fail-closed)" },
                "verify_static_floor_with_report": { "type": "boolean", "description": "When using a test report without test_command, verify that workspace static AST test count did not decrease, preventing stale or unregenerated reports from masking test deletions in code (default: true)" }
            })),
            "CiIntegrityGate": gate_table(json!({
                "workflows": { "$ref": "#/$defs/StringListOrReset", "description": "Workflow file patterns to inspect; an action.yml / action.yaml outside a workflow directory is read as a composite action (its nested uses: only)" },
                "rollup_job": { "type": "string", "description": "Name of the rollup job that must depend on all jobs" },
                "excluded_jobs": { "$ref": "#/$defs/StringListOrReset", "description": "Job names excluded from rollup dependency requirements" },
                "pin_actions": { "type": "boolean", "description": "Ensure third-party actions and reusable workflows are pinned by 40-character commit SHA, and container images by sha256 digest" },
                "forbid_continue_on_error": { "type": "boolean", "description": "Forbid continue-on-error: true in workflow jobs or steps" },
                "forbid_or_true": { "type": "boolean", "description": "Forbid || true and set +e error masking in run commands" },
                "diff_only": { "type": "boolean", "description": "When true, scans only modified workflow files rather than all workflows, and pins only references new relative to the base; false reports every unpinned reference, pre-existing ones included" },
                "documented_job_count_path": { "type": "string", "description": "Path to catalog documentation stating job count; set together with documented_job_count_pattern, one without the other is a configuration error" },
                "documented_job_count_pattern": { "type": "string", "description": "Regex pattern to extract job count from documentation, from its first capture group; a pattern that does not compile or has no capture group is a configuration error" },
                "first_party_action_prefixes": { "$ref": "#/$defs/StringListOrReset", "description": "Action owner prefixes (for example `actions/`) excused from commit SHA pinning; empty by default, so every remote action needs a SHA" },
                "banned_actions": {
                    "type": "array",
                    "description": "Actions and reusable workflows that must not be referenced anywhere in the scanned files, whatever diff_only says: `owner/repo` (every ref), `owner/repo@ref`, or { uses, reason }. No directive lifts the finding",
                    "items": { "$ref": "#/$defs/BannedAction" }
                }
            })),
            "CiSkipSetGate": gate_table(json!({
                "workflow": { "type": "string", "description": "Repo-relative path of the workflow whose rollup job supplies the runtime needs context (DISCIPLINE_CI_CONTEXT). Left at the default, the running workflow (GITHUB_WORKFLOW_REF) or the first ci.yml under .github/, .gitea/ or .forgejo/workflows/ is used" },
                "change_job": { "type": "string", "description": "Change-detection job whose outputs gate the conditional jobs; it must have succeeded. Empty string = no such job" },
                "unconditional_jobs": { "$ref": "#/$defs/StringListOrReset", "description": "Jobs that must never be skipped, whatever their dependencies did" }
            })),
            "ArchiveContentsGate": gate_table(json!({
                "archive_path": { "type": "string", "description": "Glob pattern matching the built archive file" },
                "required_paths": { "$ref": "#/$defs/StringListOrReset", "description": "Files required to exist inside the archive" },
                "forbidden_patterns": { "$ref": "#/$defs/StringListOrReset", "description": "Regex patterns forbidden inside the archive" },
                "strip_components": { "type": "integer", "description": "Leading directory components to strip from archive paths" },
                "scan_contents": { "type": "boolean", "description": "Read each entry and report source maps whose sourcesContent embeds the original source, as .map entries or inline base64 sourceMappingURL comments" },
                "max_entry_bytes": { "type": "integer", "minimum": 1, "description": "Entries larger than this many bytes are not scanned and are named in a note (default 16 MiB)" },
                "preset": { "type": "string", "enum": ["no-source", "no-source-npm", "no-source-python", "no-source-jvm", "no-source-dotnet", "no-source-rust", "no-source-go"], "description": "Named forbidden_patterns list merged with forbidden_patterns; no-source also turns scan_contents on" }
            })),
            "ManifestSyncGate": gate_table(json!({
                "rules": {
                    "type": "array",
                    "description": "Rules reconciling packaging manifests against git-tracked files",
                    "items": {
                        "type": "object",
                        "required": ["manifest", "extract_regex", "watched_paths"],
                        "additionalProperties": false,
                        "properties": {
                            "manifest": { "type": "string", "description": "Path to packaging manifest (e.g. package.xml)" },
                            "extract_regex": { "type": "string", "description": "Regex to extract relative file paths from manifest" },
                            "watched_paths": { "$ref": "#/$defs/StringList", "description": "Git file globs that must be registered in the manifest" },
                            "exclude_paths": { "$ref": "#/$defs/StringList", "description": "Globs excluded from manifest registration requirement" }
                        }
                    }
                }
            })),
            "VersionLockstepGate": gate_table(json!({
                "groups": {
                    "type": "array",
                    "description": "Groups of sources that must declare identical version strings",
                    "items": {
                        "type": "object",
                        "required": ["name", "sources"],
                        "additionalProperties": false,
                        "properties": {
                            "name": { "type": "string", "description": "Name of the version lockstep group" },
                            "sources": {
                                "type": "array",
                                "description": "Files and capture regexes whose versions must match",
                                "items": {
                                    "type": "object",
                                    "required": ["path", "regex"],
                                    "additionalProperties": false,
                                    "properties": {
                                        "path": { "type": "string", "description": "Source file path" },
                                        "regex": { "type": "string", "description": "Regex pattern capturing the version string in group 1" }
                                    }
                                }
                            }
                        }
                    }
                }
            })),
            "ScopeConfinementGate": gate_table(json!({
                "allowed_paths": { "$ref": "#/$defs/StringListOrReset", "description": "Glob patterns of paths agents are authorized to modify" },
                "forbidden_paths": { "$ref": "#/$defs/StringListOrReset", "description": "Glob patterns of paths agents are strictly forbidden to touch" },
                "locked_paths": { "$ref": "#/$defs/StringListOrReset", "description": "Glob patterns of paths whose files on the base side may not be modified, deleted or renamed; a file added there passes" },
                "check_plans": { "type": "boolean", "description": "Whether to inspect plan files for planned output paths" },
                "plan_paths": { "$ref": "#/$defs/StringListOrReset", "description": "Glob patterns of plan files to inspect" },
                "require_declared_outputs": { "type": "boolean", "description": "Whether plan files must declare at least one output path" }
            })),
            "SuppressionDeltaGate": gate_table(json!({
                "max_increase": { "type": "integer", "description": "Maximum net increase in suppression annotations permitted (default: 0)" },
                "allowed_suppressions": { "$ref": "#/$defs/StringListOrReset", "description": "Specific suppression patterns explicitly permitted by policy" },
                "quote_line": { "type": "boolean", "description": "When true, quote the source line containing the suppression in the finding's remediation (default: false)" }
            })),
            "PrChecklistGate": gate_table(json!({
                "require_declared_surfaces": { "type": "boolean", "description": "A pull-request body without a `Touched surfaces` section declares no surface, so every boundary file the change touches (a workflow, a build hook, a lockfile, the configuration) is reported as undeclared (default: false: the declared-surface contract applies to a body that has the section)" },
                "exempt_authors": { "$ref": "#/$defs/StringListOrReset", "description": "Pull-request authors (exact logins, case-insensitive) whose undeclared boundary changes are a note, never a finding, e.g. dependabot[bot]; matched against the event payload's author, never the run's actor" }
            })),
            "UnsafeBudgetGate": gate_table(json!({
                "max_unsafe": { "type": ["integer", "null"], "description": "Maximum total number of unsafe sites allowed in head ref" },
                "allow_increase": { "type": "boolean", "description": "Whether total unsafe count may increase over base ref without override" }
            })),
            "MsrvGate": gate_table(json!({
                "pinned_version": { "type": ["string", "null"], "description": "Explicit MSRV version string (e.g. \"1.90.0\"); config-integrity reports a change that lowers it, compared as a version, or removes it" },
                "command": { "type": ["string", "null"], "description": "Command to run to verify MSRV compatibility. It is executed, so a change under review cannot add or alter it" }
            })),
            "MiriGate": gate_table(json!({
                "args": { "$ref": "#/$defs/StringListOrReset", "description": "Additional CLI arguments passed to cargo miri test, one argument per item (ASCII letters, digits and _ . / : = , @ + -). They are executed, so a change under review cannot add or alter them" },
                "timeout_seconds": { "type": "integer", "description": "Maximum execution time in seconds before failing closed (default: 600)" }
            })),
            "SanitizersGate": gate_table(json!({
                "sanitizer": { "type": "string", "description": "Sanitizer name to activate (e.g. \"address\", \"thread\"): a lower-case letter, then lower-case letters, digits and -. It reaches the command that runs, so a change under review cannot alter it" },
                "canary": { "type": "boolean", "description": "Whether to verify a negative-control race canary before main tests. It selects a command that runs, so a change under review cannot alter it. The canary is checked for ThreadSanitizer's diagnostic: with a sanitizer other than \"thread\" it is a configuration error" },
                "timeout_seconds": { "type": "integer", "description": "Maximum execution time in seconds (default: 300)" }
            })),
            "GateCommandLintGate": gate_table(json!({
                "plan_paths": { "$ref": "#/$defs/StringListOrReset", "description": "Glob patterns of plan files to inspect" },
                "allow_pipeline_without_pipefail": { "type": "boolean", "description": "Whether to permit piped gate commands without explicit pipefail" }
            })),
            "MechanismSectionsGate": gate_table(json!({
                "diff_only": { "type": "boolean", "description": "Whether to inspect changed files only rather than the whole tree" },
                "section_headings": { "$ref": "#/$defs/StringListOrReset", "description": "Section headings designating mechanism or root-cause sections" }
            })),
            "CitationAnchorsGate": gate_table(json!({
                "diff_only": { "type": "boolean", "description": "Whether to inspect changed files only rather than the whole tree" },
                "unanchored_citations": { "type": "string", "enum": ["ignore", "warn", "reject"], "description": "How unanchored path:line citations are handled" },
                "verify_tracker_titles": { "type": "boolean", "description": "Whether to verify claimed issue or pull request titles via forge API" },
                "require_online": { "type": "boolean", "description": "Whether offline operation fails closed when verifying tracker titles" },
                "min_quote_chars": { "type": "integer", "minimum": 0, "description": "Fewest non-whitespace characters a citation's quoted text must hold (default: 8); a shorter quote is reported" },
                "removed_link_exempt_paths": { "$ref": "#/$defs/StringListOrReset", "description": "Glob patterns of documents not read for link-target-removed: documents that name removed paths on purpose, such as changelogs, migration notes and archives" }
            })),
            "ClaimLabelsGate": gate_table(json!({
                "diff_only": { "type": "boolean", "description": "Whether to inspect changed lines only rather than the whole file" },
                "extra_patterns": { "$ref": "#/$defs/StringListOrReset", "description": "Additional regex patterns treated as verification claims" },
                "allow_patterns": { "$ref": "#/$defs/StringListOrReset", "description": "Regex patterns that exempt a matching line from verification claim inspection" }
            })),
            "ChangedLineCoverageGate": gate_table(json!({
                "report": { "type": "string", "description": "Repository-relative path of the coverage report the test run writes; a tracked file, a symlink or a path outside the repository stops the run" },
                "format": { "type": "string", "enum": ["lcov", "cobertura"], "description": "The report's format: an LCOV tracefile or a Cobertura XML report" }
            })),
            "DocStalenessGate": gate_table(json!({
                "rules": {
                    "type": "array",
                    "description": "Documents that must be refreshed on a cadence; each is judged on every run, whatever the change touches",
                    "items": {
                        "type": "object",
                        "required": ["path", "max_age_days"],
                        "additionalProperties": false,
                        "properties": {
                            "path": { "type": "string", "description": "Repository-relative path of the document; a regular file at the head commit, or the run stops" },
                            "max_age_days": { "type": "integer", "minimum": 1, "description": "Most days the head commit's committer date may be past the newest qualifying commit's" },
                            "require_added_line_match": { "type": ["string", "array"], "items": { "type": "string" }, "description": "Regular expression, or a list of them; a commit qualifies only when its diff to the path adds, for every one of them, a line matching it, as in companion-edit (a whitespace-only touch does not)" }
                        }
                    }
                }
            })),
            "VisualEvidenceGate": gate_table(json!({
                "exempt_authors": { "$ref": "#/$defs/StringListOrReset", "description": "Pull request author logins (dependency bots) whose changes need no images" },
                "rules": {
                    "type": "array",
                    "description": "Path sets whose change needs an After image, and a Before image when a matched path existed on the base side, in the pull request body",
                    "items": {
                        "type": "object",
                        "required": ["trigger_paths"],
                        "additionalProperties": false,
                        "properties": {
                            "trigger_paths": { "$ref": "#/$defs/StringList", "description": "Globs; a changed path matching any of them (either side of a rename, a deletion included) fires the rule" },
                            "reason": { "type": "string", "description": "Why these paths need visual evidence, quoted in the finding" }
                        }
                    }
                }
            })),
            "InventedNamesGate": gate_table(json!({
                "diff_only": { "type": "boolean", "description": "When true (default), reads only the lines the change adds to a Markdown document; false reads every tracked Markdown document" },
                "tools": {
                    "type": "array",
                    "description": "Tools whose flags and configuration keys documents are checked against a declared list of names",
                    "items": {
                        "type": "object",
                        "required": ["name", "surface"],
                        "additionalProperties": false,
                        "properties": {
                            "name": { "type": "string", "description": "The command name a shell line or code span starts with" },
                            "surface": { "type": "string", "description": "Repository-relative path of the tracked list of accepted names: one flag (--name, -n) or configuration key (section.key) per line; # comments and blank lines skipped" },
                            "config_files": { "$ref": "#/$defs/StringList", "description": "File names of the tool's configuration: a toml block whose info string or first comment names one is read for keys" },
                            "config_docs": { "$ref": "#/$defs/StringList", "description": "Globs of documents whose toml blocks naming no other .toml file are all the tool's configuration" }
                        }
                    }
                }
            })),
            "CompanionEditGate": gate_table(json!({
                "rules": {
                    "type": "array",
                    "description": "Independent rules: a change to a trigger path must also change a required path",
                    "items": {
                        "type": "object",
                        "required": ["trigger_paths", "require_edits_to"],
                        "additionalProperties": false,
                        "properties": {
                            "trigger_paths": { "$ref": "#/$defs/StringList", "description": "Globs; a changed path matching any of them fires the rule" },
                            "require_edits_to": { "$ref": "#/$defs/StringList", "description": "Globs; a fired rule needs a changed path matching one of them (every one with require_all), the firing path aside" },
                            "require_all": { "type": "boolean", "description": "Whether every require_edits_to glob must match a changed path, rather than any one" },
                            "require_mention": { "type": "boolean", "description": "Whether the companion's added lines must name a public name the triggering change added, removed or modified (prose and table cells; not fenced code, HTML comments or changelog files)" },
                            "require_added_line_match": { "type": ["string", "array"], "items": { "type": "string" }, "description": "Regular expression, or a list of them; every pattern must match a line the change adds to a companion path (a whitespace-only touch does not meet it)" },
                            "reason": { "type": "string", "description": "Why the two path sets change together, quoted in the finding" }
                        }
                    }
                }
            })),
            "PreregSanityGate": gate_table(json!({
                "paths": { "$ref": "#/$defs/StringListOrReset", "description": "Globs of pre-registration and methodology Markdown files inspected for symmetric two-sided bounds and commit-order inversions" },
                "section_headings": { "$ref": "#/$defs/StringListOrReset", "description": "Section headings designating pre-registration bounds, gates, or falsifiers" },
                "result_paths": { "$ref": "#/$defs/StringListOrReset", "description": "Globs of benchmark or evaluation result artifacts checked for commit-order inversions against pre-registration sections" },
                "check_commit_order": { "type": "boolean", "description": "Verify that pre-registration sections are committed before evaluation outcomes or result artifacts (default: true)" }
            })),
            "HiddenCapabilityOrphanGate": gate_table(json!({
                "manifests": { "$ref": "#/$defs/StringListOrReset", "description": "Manifest file globs inspected for removed [features] entries (default: [\"**/Cargo.toml\"])" },
                "check_removed_features": { "type": "boolean", "description": "Check modified Cargo manifests for removed [features] entries (default: true)" },
                "skip_macro_internals": { "type": "boolean", "description": "Skip macro-internal symbols whose identifier or enclosing module starts with __ (default: true)" },
                "verify_references": { "type": "boolean", "description": "Verify via the forge API that at least one non-closing tracking reference resolves to an open issue (default: false)" },
                "reference_repos": { "$ref": "#/$defs/StringListOrReset", "description": "Additional repositories (owner/repo) whose open issues satisfy tracking verification" }
            }))
        }
    })
}
