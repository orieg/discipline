//! Reference documentation and JSON Schema generator and verification sentinel.
//!
//! Provides `discipline docs --write | --check` to keep reference tables across
//! `README.md`, `docs/index.html`, and documentation files synchronized with
//! the canonical sources of truth (`action.yml`, `src/config.rs::GATES`, `src/schema.rs`, and clap).

use anyhow::{bail, Context, Result};
use clap::CommandFactory;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use crate::config::{GateInfo, Suite, GATES};
use crate::escape::{docs_html_cell, docs_markdown_cell, html_content};
use crate::schema::generate_schema;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionInput {
    pub name: String,
    pub description: String,
    pub required: bool,
    pub default: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionOutput {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ActionSpec {
    pub inputs: Vec<ActionInput>,
    pub outputs: Vec<ActionOutput>,
}

/// Parse `action.yml` inputs and outputs without third-party YAML dependencies.
pub fn parse_action_yml(content: &str) -> Result<ActionSpec> {
    let mut spec = ActionSpec::default();
    let lines: Vec<&str> = content.lines().collect();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed == "inputs:" {
            i += 1;
            while i < lines.len() {
                let iline = lines[i];
                if !iline.starts_with("  ") || iline.starts_with("    ") {
                    if !iline.trim().is_empty() && !iline.starts_with('#') {
                        break;
                    }
                    i += 1;
                    continue;
                }
                // An input name at 2 spaces indentation
                let name = iline.trim().trim_end_matches(':').to_string();
                let mut desc = String::new();
                let mut req = false;
                let mut default_val = String::new();
                i += 1;

                while i < lines.len() {
                    let prop_line = lines[i];
                    if !prop_line.starts_with("    ") {
                        break;
                    }
                    let prop_trimmed = prop_line.trim();
                    if let Some(rest) = prop_trimmed.strip_prefix("description:") {
                        desc = unquote(rest.trim());
                    } else if let Some(rest) = prop_trimmed.strip_prefix("required:") {
                        req = rest.trim() == "true";
                    } else if let Some(rest) = prop_trimmed.strip_prefix("default:") {
                        default_val = unquote(rest.trim());
                    }
                    i += 1;
                }

                spec.inputs.push(ActionInput {
                    name,
                    description: desc,
                    required: req,
                    default: default_val,
                });
            }
        } else if trimmed == "outputs:" {
            i += 1;
            while i < lines.len() {
                let oline = lines[i];
                if !oline.starts_with("  ") || oline.starts_with("    ") {
                    if !oline.trim().is_empty() && !oline.starts_with('#') {
                        break;
                    }
                    i += 1;
                    continue;
                }
                let name = oline.trim().trim_end_matches(':').to_string();
                let mut desc = String::new();
                i += 1;

                while i < lines.len() {
                    let prop_line = lines[i];
                    if !prop_line.starts_with("    ") {
                        break;
                    }
                    let prop_trimmed = prop_line.trim();
                    if let Some(rest) = prop_trimmed.strip_prefix("description:") {
                        desc = unquote(rest.trim());
                    }
                    i += 1;
                }

                spec.outputs.push(ActionOutput {
                    name,
                    description: desc,
                });
            }
        } else {
            i += 1;
        }
    }

    Ok(spec)
}

/// A YAML scalar as its text: the quotes around it removed, and in a single-quoted
/// scalar the doubled quote that stands for one read back as one.
fn unquote(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 2 && t.starts_with('\'') && t.ends_with('\'') {
        return t[1..t.len() - 1].replace("''", "'");
    }
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        return t[1..t.len() - 1].to_string();
    }
    t.to_string()
}

/// Render action inputs as a Markdown table.
pub fn render_action_inputs_markdown(spec: &ActionSpec) -> String {
    let mut out = String::from("| Input | Default | Description |\n|---|---|---|\n");
    for inp in &spec.inputs {
        let def = if inp.default.is_empty() {
            "*(none)*".to_string()
        } else {
            format!("`{}`", inp.default)
        };
        out.push_str(&format!(
            "| `{}` | {} | {} |\n",
            inp.name, def, inp.description
        ));
    }
    out
}

/// Render action outputs as a Markdown table.
pub fn render_action_outputs_markdown(spec: &ActionSpec) -> String {
    let mut out = String::from("| Output | Description |\n|---|---|\n");
    for outp in &spec.outputs {
        out.push_str(&format!("| `{}` | {} |\n", outp.name, outp.description));
    }
    out
}

/// Render action inputs as HTML table rows.
pub fn render_action_inputs_html(spec: &ActionSpec) -> String {
    let mut out = String::from("<table class=\"gate-table\">\n  <thead>\n    <tr>\n      <th>Input</th>\n      <th>Default</th>\n      <th>Description</th>\n    </tr>\n  </thead>\n  <tbody>\n");
    for inp in &spec.inputs {
        let def = if inp.default.is_empty() {
            "<em>(none)</em>".to_string()
        } else {
            format!("<code>{}</code>", html_content(&inp.default))
        };
        out.push_str(&format!(
            "    <tr>\n      <td class=\"gate-id\">{}</td>\n      <td>{}</td>\n      <td>{}</td>\n    </tr>\n",
            html_content(&inp.name),
            def,
            docs_html_cell(&inp.description)
        ));
    }
    out.push_str("  </tbody>\n</table>");
    out
}

/// Render action outputs as HTML table rows.
pub fn render_action_outputs_html(spec: &ActionSpec) -> String {
    let mut out = String::from("<table class=\"gate-table\">\n  <thead>\n    <tr>\n      <th>Output</th>\n      <th>Description</th>\n    </tr>\n  </thead>\n  <tbody>\n");
    for outp in &spec.outputs {
        out.push_str(&format!(
            "    <tr>\n      <td class=\"gate-id\">{}</td>\n      <td>{}</td>\n    </tr>\n",
            html_content(&outp.name),
            docs_html_cell(&outp.description)
        ));
    }
    out.push_str("  </tbody>\n</table>");
    out
}

/// Render gates Markdown table for README.md or ROADMAP.md.
pub fn render_gates_markdown(gates: &[GateInfo], target_prefix: &str) -> String {
    let mut out =
        String::from("| Gate | Suite | Languages | Rule Description |\n|---|---|---|---|\n");
    for g in gates.iter().filter(|g| g.available) {
        out.push_str(&format!(
            "| [`{}`]({target_prefix}{}) | {} | {} | {} |\n",
            g.id,
            g.id,
            g.suite.label(),
            g.languages(),
            g.summary
        ));
    }
    out
}

/// Render gates catalog Markdown table for GATES.md / ROADMAP.md.
pub fn render_gates_catalog_markdown(
    gates: &[GateInfo],
    suite_filter: Option<Suite>,
    in_gates_md: bool,
) -> String {
    let mut out = String::from(
        "| Gate id | Suite | Status | Languages | Rule Description |\n|---|---|---|---|---|\n",
    );
    let iter = gates.iter().filter(|g| match suite_filter {
        Some(s) => g.suite == s,
        None => true,
    });
    for g in iter {
        let status = if g.available {
            "**shipped**"
        } else {
            "planned"
        };
        let gate_link = if g.available {
            if in_gates_md {
                format!("[`{}`](#{})", g.id, g.id)
            } else {
                format!("[`{}`](GATES.md#{})", g.id, g.id)
            }
        } else {
            format!("`{}`", g.id)
        };
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} |\n",
            gate_link,
            g.suite.label(),
            status,
            g.languages(),
            g.summary
        ));
    }
    out
}

/// Render each shipped gate's scope and what an agent's edit hook does with it
/// (`config::Scope`), for GATES.md.
pub fn render_gate_scopes_markdown(gates: &[GateInfo]) -> String {
    let mut out = String::from("| Gate id | Scope | On an agent edit |\n|---|---|---|\n");
    let mut shipped: Vec<&GateInfo> = gates.iter().filter(|g| g.available).collect();
    shipped.sort_by_key(|g| g.id);
    for g in shipped {
        let on_edit = if g.scope.runs_on_edit() {
            "runs".to_string()
        } else if g.triggers.is_empty() {
            "not evaluated; end of turn and CI".to_string()
        } else {
            format!(
                "runs when the change touches {}; otherwise end of turn and CI",
                g.triggers
                    .iter()
                    .map(|t| format!("`{t}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        out.push_str(&format!(
            "| [`{}`](#{}) | {} | {} |\n",
            g.id,
            g.id,
            g.scope.label(),
            on_edit
        ));
    }
    out
}

/// Render gates HTML table rows for `docs/index.html`.
pub fn render_gates_html(gates: &[GateInfo]) -> String {
    let defaults = crate::config::DisciplineConfig::default_for_repo("");
    let mut out = String::new();
    for g in gates.iter().filter(|g| g.available) {
        // The badge is the compiled default, never a hand-typed label.
        let badge = match defaults.gates.settings(g.id) {
            Some(s) if !s.enabled() => "<span class=\"gate-badge badge-lang\">Off</span>",
            Some(s) => match s.severity() {
                crate::config::Severity::Error => {
                    "<span class=\"gate-badge badge-error\">Error</span>"
                }
                crate::config::Severity::Warning => {
                    "<span class=\"gate-badge badge-warn\">Warning</span>"
                }
                crate::config::Severity::Note => {
                    "<span class=\"gate-badge badge-lang\">Note</span>"
                }
            },
            None => "<span class=\"gate-badge badge-lang\">n/a</span>",
        };
        let suite_name = match g.suite {
            Suite::AgentGuard => "Agent Guard",
            Suite::Hygiene => "Hygiene",
            Suite::Integrity => "Integrity",
            Suite::Quality => "Quality",
            Suite::Verification => "Verification",
            Suite::Bench => "Performance",
            Suite::Research => "Research",
        };
        let languages = g.languages();
        let lang_badge = match languages.as_str() {
            "any" => "Any",
            other => other,
        };
        out.push_str(&format!(
            "          <tr>\n            <td class=\"gate-id\">{}</td>\n            <td>{}</td>\n            <td>{}</td>\n            <td><span class=\"gate-badge badge-lang\">{}</span></td>\n            <td>{}</td>\n          </tr>\n",
            g.id,
            suite_name,
            badge,
            lang_badge,
            docs_html_cell(g.summary)
        ));
    }
    out.trim_end().to_string()
}

/// Gate search box and count for `docs/index.html`, sized from the registry.
pub fn render_gate_search_html(gates: &[GateInfo]) -> String {
    let n = gates.iter().filter(|g| g.available).count();
    format!(
        "      <input type=\"text\" id=\"gate-search\" class=\"gate-search-input\" placeholder=\"Search {n} gates by id, category, language, or rule...\" aria-label=\"Search active gates\">\n      <span id=\"gate-count\" class=\"gate-count\">Showing {n} of {n} gates</span>"
    )
}

/// The number of available gates, for a count quoted in prose (the Pages stat bar).
pub fn render_gate_count(gates: &[GateInfo]) -> String {
    gates.iter().filter(|g| g.available).count().to_string()
}

/// One row of the generated configuration reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigKeyRow {
    /// Dotted key path, e.g. `gates.pii.allowed_users` or `gates.command.commands[].name`.
    pub path: String,
    pub ty: String,
    pub default: String,
    pub description: String,
}

/// Enumerate every configuration key the JSON Schema accepts, in schema order.
///
/// The key set, types and descriptions come from [`generate_schema`] (the same
/// value `discipline schema` prints) and the defaults come from the compiled
/// `Default` implementations, so the reference table cannot drift from either.
pub fn config_key_rows() -> Vec<ConfigKeyRow> {
    let schema = generate_schema();
    let defaults = serde_json::to_value(crate::config::DisciplineConfig::default_for_repo(""))
        .unwrap_or(serde_json::Value::Null);
    let mut rows = Vec::new();
    collect_rows(&schema, &schema, "", Some(&defaults), &mut rows);
    rows
}

fn resolve_ref<'a>(
    root: &'a serde_json::Value,
    node: &'a serde_json::Value,
) -> &'a serde_json::Value {
    let reference = node
        .get("$ref")
        .or_else(|| {
            node.get("allOf")
                .and_then(|a| a.get(0))
                .and_then(|a| a.get("$ref"))
        })
        .and_then(|r| r.as_str());
    match reference.and_then(|r| r.strip_prefix("#/$defs/")) {
        Some(name) => root.get("$defs").and_then(|d| d.get(name)).unwrap_or(node),
        None => node,
    }
}

/// Walk `node`'s `properties`, emitting one row per leaf key. `defaults` is the
/// serialized compiled default at the same position, or `None` inside an array
/// item where no per-entry default exists.
fn collect_rows(
    root: &serde_json::Value,
    node: &serde_json::Value,
    prefix: &str,
    defaults: Option<&serde_json::Value>,
    rows: &mut Vec<ConfigKeyRow>,
) {
    let node = resolve_ref(root, node);
    let Some(props) = node.get("properties").and_then(|p| p.as_object()) else {
        return;
    };
    let required: Vec<&str> = node
        .get("required")
        .and_then(|r| r.as_array())
        .map(|r| r.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    for (key, prop) in props {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        let child_default = defaults.and_then(|d| d.get(key));
        let target = resolve_ref(root, prop);
        let is_table = (target.get("properties").is_some() && prop.get("$ref").is_none())
            || prop.get("allOf").is_some();
        if is_table {
            collect_rows(root, prop, &path, child_default, rows);
            continue;
        }
        let items = prop.get("items");
        if let Some(items) = items.filter(|i| resolve_ref(root, i).get("properties").is_some()) {
            rows.push(ConfigKeyRow {
                path: path.clone(),
                ty: "array of tables".to_string(),
                default: format_default(
                    &path,
                    prop,
                    required.contains(&key.as_str()),
                    child_default,
                ),
                description: describe(root, key, prop),
            });
            collect_rows(root, items, &format!("{path}[]"), None, rows);
            continue;
        }
        let default = format_default(&path, prop, required.contains(&key.as_str()), child_default);
        rows.push(ConfigKeyRow {
            path,
            ty: type_label(prop),
            default,
            description: describe(root, key, prop),
        });
    }
}

fn type_label(prop: &serde_json::Value) -> String {
    match prop.get("$ref").and_then(|r| r.as_str()) {
        Some("#/$defs/StringListOrReset" | "#/$defs/StringList") => return "list".to_string(),
        Some("#/$defs/Severity") => return "string".to_string(),
        _ => {}
    }
    match prop.get("type") {
        Some(serde_json::Value::String(t)) if t == "array" => "list".to_string(),
        Some(serde_json::Value::String(t)) => t.clone(),
        Some(serde_json::Value::Array(ts)) => ts
            .iter()
            .filter_map(|t| t.as_str())
            .collect::<Vec<_>>()
            .join(" or "),
        _ => "value".to_string(),
    }
}

fn describe(root: &serde_json::Value, key: &str, prop: &serde_json::Value) -> String {
    let own = prop.get("description").and_then(|d| d.as_str());
    let text = match own {
        Some(d) => d.to_string(),
        None => match key {
            "severity" => resolve_ref(root, prop)
                .get("description")
                .and_then(|d| d.as_str())
                .unwrap_or_default()
                .to_string(),
            "exempt_paths" => "File path globs exempted from this gate".to_string(),
            _ => String::new(),
        },
    };
    docs_markdown_cell(&text)
}

/// Keys whose default is another key's value, which the default configuration does not
/// carry as a value of their own.
const DERIVED_DEFAULTS: &[(&str, &str)] = &[(
    "gates.ignored-tests.ci_skip_severity",
    "*(the gate's `severity`)*",
)];

fn format_default(
    path: &str,
    prop: &serde_json::Value,
    required: bool,
    value: Option<&serde_json::Value>,
) -> String {
    if let Some(c) = prop.get("const") {
        return format!("`{c}`");
    }
    if required {
        return "*(required)*".to_string();
    }
    if let Some((_, derived)) = DERIVED_DEFAULTS.iter().find(|(key, _)| *key == path) {
        return derived.to_string();
    }
    let Some(value) = value else {
        return "*(per entry)*".to_string();
    };
    match value {
        serde_json::Value::Null => "*(unset)*".to_string(),
        serde_json::Value::Array(items) if !items.is_empty() => {
            let compact = value.to_string();
            if compact.len() <= 48 {
                code_cell(&compact)
            } else {
                format!("*({} entries)*", items.len())
            }
        }
        other => code_cell(&other.to_string()),
    }
}

fn code_cell(s: &str) -> String {
    let fence = if s.contains('`') { "``" } else { "`" };
    docs_markdown_cell(&format!("{fence}{s}{fence}"))
}

/// Render configuration schema Markdown table.
pub fn render_config_schema_markdown() -> String {
    let mut out =
        String::from("| Section / Key | Type | Default | Description |\n|---|---|---|---|\n");
    for row in config_key_rows() {
        out.push_str(&format!(
            "| `{}` | {} | {} | {} |\n",
            row.path, row.ty, row.default, row.description
        ));
    }
    out
}

/// Render CLI reference Markdown from clap definition.
pub fn render_cli_markdown() -> String {
    let cmd = crate::cli::Cli::command();
    let mut out = String::from("| Subcommand | Description |\n|---|---|\n");
    for sub in cmd.get_subcommands() {
        if sub.is_hide_set() {
            continue;
        }
        let about = sub.get_about().map(|s| s.to_string()).unwrap_or_default();
        out.push_str(&format!("| `{}` | {} |\n", sub.get_name(), about));
    }
    out
}

/// Render the visible subcommands from clap as an HTML table for the documentation site.
pub fn render_cli_html() -> String {
    let cmd = crate::cli::Cli::command();
    let mut out = String::from("<table class=\"gate-table\">\n  <thead>\n    <tr>\n      <th>Command</th>\n      <th>Description</th>\n    </tr>\n  </thead>\n  <tbody>\n");
    for sub in cmd.get_subcommands() {
        if sub.is_hide_set() {
            continue;
        }
        let about = sub.get_about().map(|s| s.to_string()).unwrap_or_default();
        out.push_str(&format!(
            "    <tr>\n      <td class=\"gate-id\">discipline {}</td>\n      <td>{}</td>\n    </tr>\n",
            html_content(sub.get_name()),
            docs_html_cell(&about)
        ));
    }
    out.push_str("  </tbody>\n</table>");
    out
}

/// Render the options of every visible subcommand (and nested subcommand) from clap:
/// one table per command with the flag, its environment variable, default and help.
pub fn render_cli_options_markdown() -> String {
    fn walk(cmd: &clap::Command, path: &str, out: &mut String) {
        for sub in cmd.get_subcommands() {
            if sub.is_hide_set() || sub.get_name() == "help" {
                continue;
            }
            let full = format!("{path} {}", sub.get_name());
            let args: Vec<&clap::Arg> = sub
                .get_arguments()
                .filter(|a| !a.is_hide_set() && !matches!(a.get_id().as_str(), "help" | "version"))
                .collect();
            if !args.is_empty() {
                out.push_str(&format!(
                    "\n**`{}`**\n\n| Option | Env | Default | Description |\n|---|---|---|---|\n",
                    full.trim()
                ));
                for a in args {
                    let name = match (a.get_short(), a.get_long()) {
                        (Some(s), Some(l)) => format!("`-{s}`, `--{l}`"),
                        (None, Some(l)) => format!("`--{l}`"),
                        (Some(s), None) => format!("`-{s}`"),
                        (None, None) => format!("`<{}>`", a.get_id().as_str().to_uppercase()),
                    };
                    let env = a
                        .get_env()
                        .map(|e| format!("`{}`", e.to_string_lossy()))
                        .unwrap_or_default();
                    let defaults: Vec<String> = a
                        .get_default_values()
                        .iter()
                        .map(|v| v.to_string_lossy().to_string())
                        .collect();
                    let default = if defaults.is_empty() {
                        String::new()
                    } else {
                        format!("`{}`", defaults.join(","))
                    };
                    let help = a.get_help().map(|h| h.to_string()).unwrap_or_default();
                    out.push_str(&format!(
                        "| {name} | {env} | {default} | {} |\n",
                        docs_markdown_cell(&help)
                    ));
                }
            }
            walk(sub, &full, out);
        }
    }
    let cmd = crate::cli::Cli::command();
    let mut out = String::new();
    walk(&cmd, "discipline", &mut out);
    out
}

/// Every registered finding (`crate::findings`), one row per code, grouped by gate.
pub fn render_finding_codes_markdown() -> String {
    let mut out = String::from("| Code | Title |\n|---|---|\n");
    for k in crate::findings::FINDINGS {
        out.push_str(&format!(
            "| `{}/{}` | {} |\n",
            k.gates[0],
            k.code,
            k.title.replace('|', "\\|")
        ));
    }
    out
}

/// The line that opens a gate's list of what it does not catch in `docs/GATES.md`.
const LIMITS_HEADER: &str = "- **What it does NOT catch:**";

/// The label that opens an entry naming a class of change no gate reads.
const OUT_OF_LANE: &str = "**Out of lane: ";

/// Each gate's "What it does NOT catch" list in `docs/GATES.md`, by gate id in document
/// order: its top-level entries, with their nested lines. A gate's section opens with a
/// `` #### `<id>` `` heading; the list runs from the [`LIMITS_HEADER`] line to the next
/// `- **` line or heading. Text on the header line after the colon is the list's first
/// entry. `tests/test_evasion_corpus.rs` reads the same lists.
pub fn gate_limits(gates_md: &str) -> Vec<(String, Vec<String>)> {
    fn entries_of(limits: &mut Vec<(String, Vec<String>)>, id: &str) -> usize {
        match limits.iter().position(|(g, _)| g == id) {
            Some(i) => i,
            None => {
                limits.push((id.to_string(), Vec::new()));
                limits.len() - 1
            }
        }
    }
    let mut limits = Vec::<(String, Vec<String>)>::new();
    let (mut gate, mut inside) = (None::<String>, false);
    for line in gates_md.lines() {
        if line.starts_with('#') && !line.starts_with("#####") {
            gate = line
                .trim_start_matches('#')
                .strip_prefix(" `")
                .and_then(|s| s.strip_suffix('`'))
                .filter(|id| {
                    !id.is_empty()
                        && id
                            .chars()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                })
                .map(str::to_string);
            inside = false;
            continue;
        }
        let Some(id) = &gate else { continue };
        if let Some(rest) = line.strip_prefix(LIMITS_HEADER) {
            inside = true;
            let i = entries_of(&mut limits, id);
            if !rest.trim().is_empty() {
                limits[i].1.push(rest.trim().to_string());
            }
        } else if line.starts_with("- **") || line.starts_with('#') {
            inside = false;
        } else if inside {
            let i = entries_of(&mut limits, id);
            let entries = &mut limits[i].1;
            if let Some(entry) = line.strip_prefix("  - ") {
                entries.push(entry.to_string());
            } else if let Some(last) = entries.last_mut().filter(|_| !line.trim().is_empty()) {
                last.push('\n');
                last.push_str(line.trim());
            }
        }
    }
    limits
}

/// A class of change that no gate reads, as one gate's list states it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneClass {
    /// The class, as the entry names it (`runtime payload semantics`).
    pub class: String,
    /// The gate whose list states it.
    pub gate: String,
    /// The tracking issue (`#941`).
    pub issue: String,
}

impl LaneClass {
    /// The name of the evasion-corpus case that shows the class going unreported:
    /// `out-of-lane-` and the class with every run of other characters as one `-`.
    pub fn corpus_case(&self) -> String {
        let mut slug = String::from("out-of-lane-");
        for word in self
            .class
            .to_ascii_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty())
        {
            slug.push_str(word);
            slug.push('-');
        }
        slug.pop();
        slug
    }
}

/// The out-of-lane classes in the gates' lists: entries that open with
/// `**Out of lane: <class>** (#<issue>)`, in document order of the gates' sections.
pub fn lane_classes(gates_md: &str) -> Result<Vec<LaneClass>> {
    let mut classes = Vec::new();
    for (gate, entries) in gate_limits(gates_md) {
        for entry in &entries {
            let Some(rest) = entry.strip_prefix(OUT_OF_LANE) else {
                continue;
            };
            let Some((class, after)) = rest.split_once("**") else {
                bail!("`{gate}`: an out-of-lane entry does not close its bold label");
            };
            let issue = after
                .strip_prefix(" (#")
                .and_then(|s| s.split_once(')'))
                .map(|(n, _)| n)
                .filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
            let Some(issue) = issue else {
                bail!("`{gate}`: out-of-lane class `{class}` names no tracking issue as ` (#<number>)` after its label");
            };
            classes.push(LaneClass {
                class: class.trim().to_string(),
                gate: gate.clone(),
                issue: format!("#{issue}"),
            });
        }
    }
    Ok(classes)
}

/// The README's Non-Goals: the out-of-lane classes with their corpus cases, and the size
/// of every available gate's "What it does NOT catch" list, all read from `docs/GATES.md`
/// so that the two statements of what discipline leaves out cannot diverge. A gate
/// without a list stops the generation.
pub fn render_non_goals_markdown(
    gates: &[GateInfo],
    gates_md: &str,
    target_prefix: &str,
    corpus_path: &str,
) -> Result<String> {
    let limits: BTreeMap<String, Vec<String>> = gate_limits(gates_md).into_iter().collect();
    let missing: Vec<&str> = gates
        .iter()
        .filter(|g| g.available && limits.get(g.id).is_none_or(|l| l.is_empty()))
        .map(|g| g.id)
        .collect();
    if !missing.is_empty() {
        bail!(
            "docs/GATES.md has no \"What it does NOT catch\" list for {}",
            missing.join(", ")
        );
    }
    let classes = lane_classes(gates_md)?;
    let mut out =
        String::from("| Class | Corpus case | Stated under | Tracking |\n|---|---|---|---|\n");
    for c in &classes {
        out.push_str(&format!(
            "| {} | [`{}`]({corpus_path}) | [`{}`]({target_prefix}{}) | [{}](https://github.com/orieg/discipline/issues/{}) |\n",
            docs_markdown_cell(&c.class),
            c.corpus_case(),
            c.gate,
            c.gate,
            c.issue,
            c.issue.trim_start_matches('#'),
        ));
    }
    out.push_str("\nEntries in each gate's \"What it does NOT catch\" list:\n\n");
    let cells: Vec<String> = gates
        .iter()
        .filter(|g| g.available)
        .map(|g| {
            format!(
                "[`{}`]({target_prefix}{}) {}",
                g.id,
                g.id,
                limits[g.id].len()
            )
        })
        .collect();
    out.push_str(&cells.join(" · "));
    out.push('\n');
    Ok(out)
}

/// Replace regions between `<!-- generated:<name> -->` and `<!-- /generated -->`.
/// `gates_md` is the text of `docs/GATES.md`, which the `non-goals` region is read from.
pub fn update_generated_regions(
    path: &Path,
    content: &str,
    spec: &ActionSpec,
    gates: &[GateInfo],
    gates_md: Option<&str>,
) -> Result<String> {
    let is_html = path.extension().and_then(|e| e.to_str()) == Some("html");
    let mut lines = content.lines().peekable();
    let mut out = Vec::new();
    let mut seen_markers = HashSet::new();

    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if trimmed.starts_with("<!-- generated:") && trimmed.ends_with("-->") {
            let marker_name = trimmed
                .strip_prefix("<!-- generated:")
                .and_then(|s| s.strip_suffix("-->"))
                .map(|s| s.trim())
                .unwrap_or("");

            if marker_name.is_empty() {
                bail!("malformed generated marker in {}", path.display());
            }

            if !seen_markers.insert(marker_name.to_string()) {
                bail!(
                    "duplicate generated marker '{}' in {}",
                    marker_name,
                    path.display()
                );
            }

            // Write opening marker
            out.push(line.to_string());

            let is_gates_md = path.file_name().and_then(|f| f.to_str()) == Some("GATES.md");
            let in_docs = path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|f| f.to_str())
                == Some("docs");
            let target_prefix = if in_docs {
                "GATES.md#"
            } else {
                "docs/GATES.md#"
            };
            // Generate content
            let generated_text = match marker_name {
                "gates" => {
                    if is_html {
                        render_gates_html(gates)
                    } else if is_gates_md {
                        render_gates_catalog_markdown(gates, None, true)
                    } else {
                        render_gates_markdown(gates, target_prefix)
                    }
                }
                "gates:agent-guard" => {
                    render_gates_catalog_markdown(gates, Some(Suite::AgentGuard), is_gates_md)
                }
                "gates:hygiene" => {
                    render_gates_catalog_markdown(gates, Some(Suite::Hygiene), is_gates_md)
                }
                "gates:integrity" => {
                    render_gates_catalog_markdown(gates, Some(Suite::Integrity), is_gates_md)
                }
                "gates:quality" => {
                    render_gates_catalog_markdown(gates, Some(Suite::Quality), is_gates_md)
                }
                "gates:verification" => {
                    render_gates_catalog_markdown(gates, Some(Suite::Verification), is_gates_md)
                }
                "gates:bench" => {
                    render_gates_catalog_markdown(gates, Some(Suite::Bench), is_gates_md)
                }
                "gates:research" => {
                    render_gates_catalog_markdown(gates, Some(Suite::Research), is_gates_md)
                }
                "action-inputs" => {
                    if is_html {
                        render_action_inputs_html(spec)
                    } else {
                        render_action_inputs_markdown(spec)
                    }
                }
                "action-outputs" => {
                    if is_html {
                        render_action_outputs_html(spec)
                    } else {
                        render_action_outputs_markdown(spec)
                    }
                }
                "gate-scopes" => render_gate_scopes_markdown(gates),
                "gate-search" => render_gate_search_html(gates),
                "gate-count" => render_gate_count(gates),
                "config-schema" | "schema" => render_config_schema_markdown(),
                "cli" => {
                    if is_html {
                        render_cli_html()
                    } else {
                        render_cli_markdown()
                    }
                }
                "cli-options" => render_cli_options_markdown(),
                "finding-codes" => render_finding_codes_markdown(),
                "init-profiles" => crate::init::render_profiles_markdown(),
                "non-goals" => {
                    let Some(gates_md) = gates_md else {
                        bail!(
                            "generated marker 'non-goals' in {} needs docs/GATES.md, which does not exist",
                            path.display()
                        );
                    };
                    let corpus = if in_docs {
                        "../tests/fixtures/evasion_corpus.json"
                    } else {
                        "tests/fixtures/evasion_corpus.json"
                    };
                    render_non_goals_markdown(gates, gates_md, target_prefix, corpus)
                        .with_context(|| format!("in {}", path.display()))?
                }
                "smuggling-prose-files" => {
                    crate::guards::instruction_smuggling::prose_files_markdown()
                }
                other => bail!(
                    "unknown generated marker target '{}' in {}",
                    other,
                    path.display()
                ),
            };

            for gline in generated_text.lines() {
                out.push(gline.to_string());
            }

            // Skip existing content until `<!-- /generated -->`
            let mut found_closing = false;
            for skip_line in lines.by_ref() {
                if skip_line.trim() == "<!-- /generated -->" {
                    out.push(skip_line.to_string());
                    found_closing = true;
                    break;
                }
            }

            if !found_closing {
                bail!(
                    "unclosed generated marker '{}' in {}",
                    marker_name,
                    path.display()
                );
            }
        } else if trimmed == "<!-- /generated -->" {
            bail!(
                "unexpected closing marker '<!-- /generated -->' without opening marker in {}",
                path.display()
            );
        } else {
            out.push(line.to_string());
        }
    }

    let mut result = out.join("\n");
    if content.ends_with('\n') {
        result.push('\n');
    }
    Ok(result)
}

/// Compute a unified diff between old and new text.
pub fn unified_diff(path: &Path, old: &str, new: &str) -> String {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let mut diff = String::new();

    diff.push_str(&format!("--- {} (committed)\n", path.display()));
    diff.push_str(&format!("+++ {} (generated)\n", path.display()));

    let mut i = 0;
    let mut j = 0;

    while i < old_lines.len() || j < new_lines.len() {
        if i < old_lines.len() && j < new_lines.len() && old_lines[i] == new_lines[j] {
            i += 1;
            j += 1;
        } else {
            let start_i = i;
            let start_j = j;
            let mut chunk_old = Vec::new();
            let mut chunk_new = Vec::new();

            while i < old_lines.len() && (j >= new_lines.len() || old_lines[i] != new_lines[j]) {
                chunk_old.push(old_lines[i]);
                i += 1;
            }
            while j < new_lines.len()
                && (i >= old_lines.len() || old_lines.get(i) != new_lines.get(j))
            {
                chunk_new.push(new_lines[j]);
                j += 1;
            }

            diff.push_str(&format!(
                "@@ -{},{} +{},{} @@\n",
                start_i + 1,
                chunk_old.len(),
                start_j + 1,
                chunk_new.len()
            ));
            for l in chunk_old {
                diff.push_str(&format!("-{l}\n"));
            }
            for l in chunk_new {
                diff.push_str(&format!("+{l}\n"));
            }
        }
    }

    diff
}

/// Brings the generated file at `path` in line with `generated`: prints the difference
/// when there is one and, with `write`, writes the file (creating its directory).
/// Returns whether the file differed.
fn reconcile(path: &Path, existing: &str, generated: &str, write: bool) -> Result<bool> {
    if existing == generated {
        return Ok(false);
    }
    eprintln!("{}", unified_diff(path, existing, generated));
    if write {
        if let Some(dir) = path.parent() {
            if !dir.exists() {
                std::fs::create_dir_all(dir)?;
            }
        }
        std::fs::write(path, generated)
            .with_context(|| format!("failed to write {}", path.display()))?;
        println!("Updated {}", path.display());
    }
    Ok(true)
}

/// The text of a wholly generated file, or nothing when it does not exist yet.
fn existing_or_empty(path: &Path) -> Result<String> {
    if path.exists() {
        Ok(std::fs::read_to_string(path)?)
    } else {
        Ok(String::new())
    }
}

/// Execute docs check or write across repository files.
pub fn run_docs_check_or_write(root: &Path, write: bool) -> Result<bool> {
    let action_path = root.join("action.yml");
    let action_content = std::fs::read_to_string(&action_path)
        .with_context(|| format!("failed to read {}", action_path.display()))?;
    let action_spec = parse_action_yml(&action_content)?;

    let candidate_files = [
        root.join("README.md"),
        root.join("docs/index.html"),
        root.join("docs/GATES.md"),
        root.join("docs/CONFIGURATION.md"),
        root.join("docs/ROADMAP.md"),
    ];

    let mut has_diffs = false;

    // The README's Non-Goals are read from the gates' lists in docs/GATES.md. Those lists
    // are outside any generated region, so reading the file before it is regenerated
    // gives the same text as reading it after.
    let gates_md_path = root.join("docs/GATES.md");
    let gates_md = if gates_md_path.exists() {
        Some(
            std::fs::read_to_string(&gates_md_path)
                .with_context(|| format!("failed to read {}", gates_md_path.display()))?,
        )
    } else {
        None
    };

    // 1. Process Markdown and HTML files containing markers
    for file_path in &candidate_files {
        if !file_path.exists() {
            continue;
        }
        let original = std::fs::read_to_string(file_path)
            .with_context(|| format!("failed to read {}", file_path.display()))?;
        let updated = update_generated_regions(
            file_path,
            &original,
            &action_spec,
            GATES,
            gates_md.as_deref(),
        )?;
        has_diffs |= reconcile(file_path, &original, &updated, write)?;
    }

    // 2. Process the JSON Schemas: the configuration, the `check` report and the
    // `replay` summary and the `audit` records.
    for (file_name, generated_schema_val) in [
        ("discipline.schema.json", generate_schema()),
        (
            "discipline.report.schema.json",
            crate::output_schema::report_schema(),
        ),
        (
            "discipline.replay.schema.json",
            crate::output_schema::replay_schema(),
        ),
        (
            "discipline.audit.schema.json",
            crate::output_schema::audit_schema(),
        ),
    ] {
        let schema_path = root.join(file_name);
        let generated = serde_json::to_string_pretty(&generated_schema_val)? + "\n";
        let existing = existing_or_empty(&schema_path)?;
        has_diffs |= reconcile(&schema_path, &existing, &generated, write)?;
    }

    // 3. Process man/man1/discipline.1
    let man1_path = root.join("man/man1/discipline.1");
    let generated_man1 = generate_man1()?;
    let existing_man1 = existing_or_empty(&man1_path)?;
    has_diffs |= reconcile(&man1_path, &existing_man1, &generated_man1, write)?;

    // 3b. Shell completion scripts under completions/: committed like the man pages so
    // every packaging path installs them from files without executing the binary.
    for (shell, file) in [
        (clap_complete::Shell::Zsh, "_discipline"),
        (clap_complete::Shell::Bash, "discipline.bash"),
        (clap_complete::Shell::Fish, "discipline.fish"),
    ] {
        let path = root.join("completions").join(file);
        let mut buf: Vec<u8> = Vec::new();
        clap_complete::generate(
            shell,
            &mut <crate::cli::Cli as clap::CommandFactory>::command(),
            "discipline",
            &mut buf,
        );
        let generated = String::from_utf8(buf).context("completion script is not UTF-8")?;
        let existing = existing_or_empty(&path)?;
        has_diffs |= reconcile(&path, &existing, &generated, write)?;
    }

    // 3c. The names `invented-names` checks this repository's documents against.
    let surface_path = root.join("docs/surface.txt");
    let existing = existing_or_empty(&surface_path)?;
    has_diffs |= reconcile(&surface_path, &existing, &render_surface(), write)?;

    // 4. Process the generated gate list in man/man5/discipline.toml.5
    let man5_path = root.join("man/man5/discipline.toml.5");
    if man5_path.exists() {
        let original = std::fs::read_to_string(&man5_path)?;
        let updated = update_roff_region(&original, "gates", &render_gates_roff(GATES))
            .with_context(|| format!("in {}", man5_path.display()))?;
        has_diffs |= reconcile(&man5_path, &original, &updated, write)?;
    }

    if has_diffs {
        if write {
            println!("Reference docs, schemas, and man pages written successfully.");
            Ok(true)
        } else {
            eprintln!("Error: reference documentation, schemas, or man pages are out of date.");
            eprintln!("Run 'cargo run -- docs --write' to update generated reference docs.");
            Ok(false)
        }
    } else {
        println!("All reference documentation and schemas are up to date.");
        Ok(true)
    }
}

/// The names discipline accepts, in the `invented-names` surface format: every flag of
/// every subcommand (long and short, with clap's `--help` / `--version`), then every
/// configuration key the schema declares, an array-of-tables entry's fields written
/// `<array>[].<field>`.
pub fn render_surface() -> String {
    use std::collections::BTreeSet;
    let mut flags = BTreeSet::from([
        "--help".to_string(),
        "-h".to_string(),
        "--version".to_string(),
        "-V".to_string(),
    ]);
    fn walk(cmd: &clap::Command, flags: &mut BTreeSet<String>) {
        for arg in cmd.get_arguments() {
            if let Some(long) = arg.get_long() {
                flags.insert(format!("--{long}"));
            }
            if let Some(short) = arg.get_short() {
                flags.insert(format!("-{short}"));
            }
        }
        for sub in cmd.get_subcommands() {
            walk(sub, flags);
        }
    }
    walk(&crate::cli::Cli::command(), &mut flags);

    let schema = generate_schema();
    let mut keys = BTreeSet::new();
    fn keys_of(
        root: &serde_json::Value,
        node: &serde_json::Value,
        path: &str,
        out: &mut BTreeSet<String>,
        depth: usize,
    ) {
        if depth > 8 {
            return;
        }
        let node = match node.get("$ref").and_then(serde_json::Value::as_str) {
            Some(r) => &root["$defs"][r.trim_start_matches("#/$defs/")],
            None => node,
        };
        for key in ["anyOf", "oneOf", "allOf"] {
            for alt in node
                .get(key)
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
            {
                keys_of(root, alt, path, out, depth + 1);
            }
        }
        if let Some(props) = node
            .get("properties")
            .and_then(serde_json::Value::as_object)
        {
            for (k, v) in props {
                let p = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                out.insert(p.clone());
                keys_of(root, v, &p, out, depth + 1);
            }
        }
        // A list of tables: its entries' fields. A list of strings adds nothing.
        if let Some(items) = node.get("items") {
            keys_of(root, items, &format!("{path}[]"), out, depth + 1);
        }
    }
    keys_of(&schema, &schema, "", &mut keys, 0);

    let mut out = String::from(
        "# The flags and configuration keys discipline accepts, read by the `invented-names`\n\
         # gate. Generated by `discipline docs --write`; `discipline docs --check` fails when\n\
         # it differs from the CLI definition and the configuration schema.\n",
    );
    for name in flags.iter().chain(&keys) {
        out.push_str(name);
        out.push('\n');
    }
    out
}

/// Generate the man1 page: the top-level synopsis and options, then every visible
/// subcommand's synopsis, description and options in one page. Packaging installs this
/// single file, so the page carries no references to per-command pages.
pub fn generate_man1() -> Result<String> {
    let mut root = <crate::cli::Cli as clap::CommandFactory>::command();
    root.build();
    let man = clap_mangen::Man::new(root.clone());
    let mut buf = Vec::new();
    man.render_title(&mut buf)?;
    man.render_name_section(&mut buf)?;
    man.render_synopsis_section(&mut buf)?;
    man.render_description_section(&mut buf)?;
    man.render_options_section(&mut buf)?;
    buf.extend_from_slice(b".SH COMMANDS\n");
    render_man1_commands(&root, &mut buf)?;
    buf.extend_from_slice(MAN1_TRAILER.as_bytes());
    man.render_version_section(&mut buf)?;
    Ok(String::from_utf8(buf)?)
}

/// Sections of the man1 page that clap does not describe.
const MAN1_TRAILER: &str = r#".SH EXIT STATUS
.TP
.B 0
Every enabled gate passed, or advisory mode is on.
.TP
.B 1
At least one blocking violation.
.TP
.B 2
Could not check: a gate could not run, a tool or input was missing, the configuration
was invalid, or the base ref could not be resolved. Never a pass.
.SH FILES
.TP
.I discipline.toml
Repository configuration; see
.BR discipline.toml (5).
.TP
.I discipline-baseline.toml
Grandfathered findings written by
.BR "discipline baseline \-\-write" .
.SH SEE ALSO
.BR discipline.toml (5),
.BR git (1)
.PP
Gate reference: https://orieg.github.io/discipline/
"#;

fn render_man1_commands(cmd: &clap::Command, buf: &mut Vec<u8>) -> Result<()> {
    for sub in cmd
        .get_subcommands()
        .filter(|s| !s.is_hide_set() && s.get_name() != "help")
    {
        let name = sub.get_bin_name().unwrap_or_else(|| sub.get_name());
        buf.extend_from_slice(format!(".SS \"{name}\"\n").as_bytes());
        let man = clap_mangen::Man::new(sub.clone());
        let mut part = Vec::new();
        man.render_description_section(&mut part)?;
        man.render_synopsis_section(&mut part)?;
        if sub.get_arguments().any(|a| !a.is_hide_set()) {
            man.render_options_section(&mut part)?;
        }
        // Section headings of the subcommand page become paragraph labels.
        for line in String::from_utf8(part)?.lines() {
            match line.strip_prefix(".SH ") {
                Some("DESCRIPTION") => {}
                Some("SYNOPSIS") => buf.extend_from_slice(b".PP\n"),
                Some(heading) => buf.extend_from_slice(
                    format!(".PP\n\\fB{}\\fR\n", heading.trim_matches('"')).as_bytes(),
                ),
                None => {
                    buf.extend_from_slice(line.as_bytes());
                    buf.push(b'\n');
                }
            }
        }
        render_man1_commands(sub, buf)?;
    }
    Ok(())
}

/// Roff gate list for `discipline.toml(5)`, from the gate registry and compiled defaults.
pub fn render_gates_roff(gates: &[GateInfo]) -> String {
    let defaults = crate::config::DisciplineConfig::default_for_repo("");
    let mut out = String::new();
    for g in gates.iter().filter(|g| g.available) {
        let default = match defaults.gates.settings(g.id) {
            Some(s) if !s.enabled() => "off".to_string(),
            Some(s) => format!("on, {}", s.severity()),
            None => "n/a".to_string(),
        };
        out.push_str(&format!(
            ".TP\n.B [gates.{}]\n{} ({}; default: {}; languages: {})\n",
            g.id,
            roff_escape(g.summary),
            g.suite.label(),
            default,
            roff_escape(&g.languages())
        ));
    }
    out
}

fn roff_escape(s: &str) -> String {
    let s = s.replace('\\', "\\e").replace('-', "\\-");
    // A line starting with `.` or `'` would be read as a request.
    if s.starts_with('.') || s.starts_with('\'') {
        format!("\\&{s}")
    } else {
        s
    }
}

/// Replace the lines between `.\" generated:<name>` and `.\" /generated` in a roff file.
pub fn update_roff_region(original: &str, name: &str, content: &str) -> Result<String> {
    let open = format!(".\\\" generated:{name}");
    let close = ".\\\" /generated";
    let Some(start) = original.lines().position(|l| l.trim() == open) else {
        bail!("missing roff marker `{open}`");
    };
    let lines: Vec<&str> = original.lines().collect();
    let Some(end) = lines[start + 1..].iter().position(|l| l.trim() == close) else {
        bail!("unclosed roff marker `{open}`");
    };
    let end = start + 1 + end;
    let mut out: Vec<String> = lines[..=start].iter().map(|l| l.to_string()).collect();
    out.extend(content.lines().map(str::to_string));
    out.extend(lines[end..].iter().map(|l| l.to_string()));
    Ok(out.join("\n") + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cli_options_reference_covers_every_subcommand_and_option() {
        let md = render_cli_options_markdown();
        for heading in [
            "**`discipline check`**",
            "**`discipline hook run`**",
            "**`discipline hook install`**",
            "**`discipline replay`**",
            "**`discipline explain`**",
        ] {
            assert!(md.contains(heading), "missing {heading}");
        }
        assert!(
            md.contains("`--comment` | `DISCIPLINE_COMMENT`"),
            "check --comment and its env"
        );
        assert!(md.contains("`--policy-from`"));
        assert!(!md.contains("**`discipline help`**"));
        // `<sha>`-style help text is escaped so a Markdown table shows it.
        assert!(!md.contains("<sha>") && md.contains("&lt;sha&gt;"));
    }

    #[test]
    fn a_single_quoted_yaml_scalar_reads_a_doubled_quote_as_one() {
        assert_eq!(unquote("'the action''s own'"), "the action's own");
        assert_eq!(unquote("''"), "");
        assert_eq!(unquote("\"it's\""), "it's");
        assert_eq!(unquote(" plain "), "plain");
    }

    #[test]
    fn the_site_command_table_lists_every_visible_subcommand() {
        let html = render_cli_html();
        let cmd = crate::cli::Cli::command();
        for sub in cmd.get_subcommands().filter(|s| !s.is_hide_set()) {
            let cell = format!("<td class=\"gate-id\">discipline {}</td>", sub.get_name());
            assert!(html.contains(&cell), "missing {}", sub.get_name());
        }
        assert!(html.contains("discipline lease") && !html.contains("discipline help"));
        // `<command>`-style help text is escaped so the browser shows it.
        assert!(!html.contains("<command>"));
    }

    #[test]
    fn man1_documents_every_visible_command_in_one_page() {
        let page = generate_man1().unwrap();
        // No references to per-command pages: packaging installs only this file.
        assert!(!page.contains("discipline\\-check(1)"), "{page}");
        for name in [
            "check",
            "diff",
            "baseline",
            "init",
            "gates",
            "schema",
            "self-test",
            "bench",
        ] {
            let heading = format!(".SS \"discipline {name}\"");
            assert!(page.contains(&heading), "missing {heading}");
        }
        assert!(page.contains(".SH EXIT STATUS"));
        assert!(
            !page.contains(".SS \"discipline docs\""),
            "hidden command documented"
        );
    }

    #[test]
    fn the_gate_count_is_the_number_of_available_gates() {
        let available = GATES.iter().filter(|g| g.available).count();
        assert_eq!(render_gate_count(GATES), available.to_string());
        let doc = "<h3>\n<!-- generated:gate-count -->\n37\n<!-- /generated -->\n</h3>\n";
        let spec = ActionSpec::default();
        let out = update_generated_regions(Path::new("docs/index.html"), doc, &spec, GATES, None)
            .unwrap();
        assert!(out.contains(&format!("-->\n{available}\n<!--")), "{out}");
        assert!(!out.contains("\n37\n"), "{out}");
    }

    #[test]
    fn man5_gate_list_covers_every_available_gate_with_its_default() {
        let roff = render_gates_roff(GATES);
        let available = GATES.iter().filter(|g| g.available).count();
        assert_eq!(roff.matches(".TP\n.B [gates.").count(), available);
        assert!(roff.contains("[gates.provenance-tags]\n") && roff.contains("default: off"));
        assert!(roff.contains("default: on, error"));
    }

    #[test]
    fn roff_region_replacement_is_exact_and_requires_both_markers() {
        let doc = "a\n.\\\" generated:gates\nold\n.\\\" /generated\nz\n";
        let out = update_roff_region(doc, "gates", "new1\nnew2").unwrap();
        assert_eq!(
            out,
            "a\n.\\\" generated:gates\nnew1\nnew2\n.\\\" /generated\nz\n"
        );
        assert!(update_roff_region("a\n", "gates", "x").is_err());
        assert!(update_roff_region(".\\\" generated:gates\nold\n", "gates", "x").is_err());
    }

    const LIMITS_DOC: &str = "\
#### `alpha`
- **Rule:** r.
- **What it does NOT catch:**
  - **Out of lane: runtime payload semantics** (#941). Not read.
  - A second entry
    continued on a nested line.
- **Config keys:** `enabled`.

#### `beta`
- **What it does NOT catch:** inline text.
  - One entry.

##### `not-a-gate`
#### Not a gate heading
- **What it does NOT catch:**
  - Belongs to no gate.
";

    #[test]
    fn gate_limits_reads_each_list_and_stops_at_the_next_field() {
        let limits = gate_limits(LIMITS_DOC);
        assert_eq!(
            limits,
            vec![
                (
                    "alpha".to_string(),
                    vec![
                        "**Out of lane: runtime payload semantics** (#941). Not read.".to_string(),
                        "A second entry\ncontinued on a nested line.".to_string(),
                    ]
                ),
                (
                    "beta".to_string(),
                    vec!["inline text.".to_string(), "One entry.".to_string()]
                ),
            ]
        );
    }

    #[test]
    fn lane_classes_name_their_issue_and_corpus_case() {
        let classes = lane_classes(LIMITS_DOC).unwrap();
        assert_eq!(
            classes,
            vec![LaneClass {
                class: "runtime payload semantics".into(),
                gate: "alpha".into(),
                issue: "#941".into(),
            }]
        );
        assert_eq!(
            classes[0].corpus_case(),
            "out-of-lane-runtime-payload-semantics"
        );
        let slash = LaneClass {
            class: "value/dataflow gating".into(),
            ..classes[0].clone()
        };
        assert_eq!(slash.corpus_case(), "out-of-lane-value-dataflow-gating");
        let untracked = LIMITS_DOC.replace(" (#941)", "");
        assert!(
            lane_classes(&untracked).is_err(),
            "a class without its issue"
        );
    }

    #[test]
    fn non_goals_are_generated_from_the_lists_and_require_one_per_gate() {
        let gate = |id: &'static str| GateInfo {
            id,
            suite: Suite::Hygiene,
            summary: "s",
            coverage: crate::config::Coverage::Stated("any"),
            available: true,
            delta_only: false,
            scope: crate::config::Scope::File,
            triggers: &[],
        };
        let gates = [gate("alpha"), gate("beta")];
        let out =
            render_non_goals_markdown(&gates, LIMITS_DOC, "docs/GATES.md#", "c.json").unwrap();
        assert!(out.contains(
            "| runtime payload semantics | [`out-of-lane-runtime-payload-semantics`](c.json) | [`alpha`](docs/GATES.md#alpha) | [#941](https://github.com/orieg/discipline/issues/941) |"
        ));
        assert!(out.contains("[`alpha`](docs/GATES.md#alpha) 2 · [`beta`](docs/GATES.md#beta) 2"));
        let without = [gate("alpha"), gate("beta"), gate("gamma")];
        let err = render_non_goals_markdown(&without, LIMITS_DOC, "", "c.json").unwrap_err();
        assert!(err.to_string().contains("gamma"), "{err}");
    }

    #[test]
    fn the_shipped_gates_md_has_a_list_for_every_available_gate() {
        let md =
            std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/GATES.md"))
                .unwrap();
        render_non_goals_markdown(GATES, &md, "docs/GATES.md#", "c.json").unwrap();
        assert_eq!(lane_classes(&md).unwrap().len(), 4);
    }
}
