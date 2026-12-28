//! Workflow triggers that stop a verification workflow running where it ran: an event
//! dropped from `on:`, or a filter (`paths`, `branches`, `types`) that lets fewer pull
//! requests or pushes through.

use super::{
    is_verification_job, record_or_excuse, trigger_line, workflow_has_trigger, WorkflowFile,
};
use crate::guards::{Context, GateOutcome, Severity};
use anyhow::Result;
use regex::Regex;
use serde_yaml::Value;

/// The events that run a workflow on a proposed or merged change.
const CHANGE_EVENTS: &[&str] = &["pull_request", "pull_request_target", "push", "merge_group"];

/// The activity types `pull_request` runs on when `types` is not set.
const DEFAULT_PR_TYPES: &[&str] = &["opened", "synchronize", "reopened"];

/// The filters written under an event of `on:`; `None` when it has none.
fn event_config<'v>(doc: &'v Value, event: &str) -> Option<&'v Value> {
    doc.get("on")?.get(event).filter(|v| v.is_mapping())
}

/// A filter's entries: a list, or one bare string. `None` when the filter is not set.
fn entries(config: Option<&Value>, key: &str) -> Option<Vec<String>> {
    match config?.get(key)? {
        Value::String(s) => Some(vec![s.clone()]),
        Value::Sequence(items) => Some(
            items
                .iter()
                .filter_map(|i| i.as_str().map(str::to_string))
                .collect(),
        ),
        _ => None,
    }
}

/// A GitHub filter pattern as a regular expression: `*` stops at `/`, `**` does not, and
/// `?`, `+` and `[]` read as in a regular expression.
fn pattern_regex(pattern: &str) -> Option<Regex> {
    let mut re = String::from("^");
    let mut rest = pattern;
    while let Some(c) = rest.chars().next() {
        if let Some(r) = rest.strip_prefix("**/") {
            re.push_str("(?:.*/)?");
            rest = r;
            continue;
        }
        if let Some(r) = rest.strip_prefix("**") {
            re.push_str(".*");
            rest = r;
            continue;
        }
        match c {
            '*' => re.push_str("[^/]*"),
            '?' | '+' | '[' | ']' => re.push(c),
            _ => re.push_str(&regex::escape(&c.to_string())),
        }
        rest = &rest[c.len_utf8()..];
    }
    re.push('$');
    Regex::new(&re).ok()
}

/// The path filter of one event.
pub(crate) enum PathRule {
    All,
    /// `paths`: the last pattern that matches decides, `!` leaving the file out.
    Only(Vec<(bool, Regex)>),
    /// `paths-ignore`.
    Except(Vec<Regex>),
}

impl PathRule {
    /// Reads the filter; `Err` names a pattern that could not be read.
    fn read(config: Option<&Value>) -> std::result::Result<PathRule, String> {
        let compile = |p: &str| pattern_regex(p).ok_or_else(|| p.to_string());
        if let Some(paths) = entries(config, "paths") {
            let rules = paths
                .iter()
                .map(|p| match p.strip_prefix('!') {
                    Some(p) => compile(p).map(|r| (false, r)),
                    None => compile(p).map(|r| (true, r)),
                })
                .collect::<std::result::Result<_, _>>()?;
            return Ok(PathRule::Only(rules));
        }
        if let Some(paths) = entries(config, "paths-ignore") {
            let rules = paths
                .iter()
                .map(|p| compile(p))
                .collect::<std::result::Result<_, _>>()?;
            return Ok(PathRule::Except(rules));
        }
        Ok(PathRule::All)
    }

    /// Whether a change to `path` alone runs the workflow.
    fn runs_for(&self, path: &str) -> bool {
        match self {
            PathRule::All => true,
            PathRule::Only(rules) => rules
                .iter()
                .rev()
                .find(|(_, r)| r.is_match(path))
                .is_some_and(|(keep, _)| *keep),
            PathRule::Except(rules) => !rules.iter().any(|r| r.is_match(path)),
        }
    }
}

/// How the filters of `event` let less through on the head side. `files` are the source
/// files a path filter is tried on.
pub(crate) fn filter_losses(
    base: &Value,
    head: &Value,
    event: &str,
    files: &[String],
) -> Vec<String> {
    let (b, h) = (event_config(base, event), event_config(head, event));
    let mut out = Vec::new();

    match (PathRule::read(b), PathRule::read(h)) {
        (Ok(br), Ok(hr)) => {
            let lost: Vec<&String> = files
                .iter()
                .filter(|f| br.runs_for(f) && !hr.runs_for(f))
                .collect();
            if let Some(first) = lost.first() {
                out.push(format!(
                    "its path filter leaves out {} source file(s) it ran for, such as `{first}`",
                    lost.len()
                ));
            }
        }
        (_, Err(p))
            if ["paths", "paths-ignore"]
                .iter()
                .any(|k| entries(b, k) != entries(h, k)) =>
        {
            out.push(format!(
                "its path filter changed and holds a pattern that could not be read (`{p}`)"
            ));
        }
        _ => {}
    }

    let all_branches = |list: &[String]| list.iter().any(|p| p == "**");
    if let Some(hb) = entries(h, "branches") {
        match entries(b, "branches") {
            None if !all_branches(&hb) => {
                out.push(format!("it runs only for branches {}", quoted(&hb)));
            }
            Some(bb) => {
                let dropped: Vec<String> = bb
                    .iter()
                    .filter(|p| !p.starts_with('!') && !hb.contains(p))
                    .cloned()
                    .collect();
                let excluded: Vec<String> = hb
                    .iter()
                    .filter(|p| p.starts_with('!') && !bb.contains(p))
                    .cloned()
                    .collect();
                if !dropped.is_empty() && !all_branches(&hb) {
                    out.push(format!(
                        "it no longer runs for branches {}",
                        quoted(&dropped)
                    ));
                }
                if !excluded.is_empty() {
                    out.push(format!("its branch filter gained {}", quoted(&excluded)));
                }
            }
            None => {}
        }
    }
    let ignored = entries(b, "branches-ignore").unwrap_or_default();
    let gained: Vec<String> = entries(h, "branches-ignore")
        .unwrap_or_default()
        .into_iter()
        .filter(|p| !ignored.contains(p))
        .collect();
    if !gained.is_empty() {
        out.push(format!("it ignores branches {}", quoted(&gained)));
    }

    if event != "push" {
        let types = |c: Option<&Value>| {
            entries(c, "types")
                .unwrap_or_else(|| DEFAULT_PR_TYPES.iter().map(|t| t.to_string()).collect())
        };
        let head_types = types(h);
        // Only the default types say that the code changed; `labeled` and the like do not.
        let dropped: Vec<String> = types(b)
            .into_iter()
            .filter(|t| DEFAULT_PR_TYPES.contains(&t.as_str()) && !head_types.contains(t))
            .collect();
        if !dropped.is_empty() {
            out.push(format!(
                "it no longer runs when a pull request is {}",
                quoted(&dropped)
            ));
        }
    }
    out
}

fn quoted(items: &[String]) -> String {
    items
        .iter()
        .map(|i| format!("`{i}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The change events `head` dropped from `on:`, each with whether it stops the workflow
/// checking pull requests (or, without a pull-request trigger, any change at all).
pub(crate) fn dropped_events(base: &Value, head: &Value) -> Vec<(&'static str, bool)> {
    let on_pr = |doc: &Value| {
        workflow_has_trigger(doc, "pull_request")
            || workflow_has_trigger(doc, "pull_request_target")
    };
    let head_runs = CHANGE_EVENTS.iter().any(|e| workflow_has_trigger(head, e));
    CHANGE_EVENTS
        .iter()
        .filter(|e| workflow_has_trigger(base, e) && !workflow_has_trigger(head, e))
        .filter_map(|e| {
            if e.starts_with("pull_request") {
                // One pull-request trigger in place of the other still checks them.
                (!on_pr(head)).then_some((*e, true))
            } else {
                Some((*e, !head_runs))
            }
        })
        .collect()
}

/// Reports what the triggers of a workflow with verification jobs no longer cover.
pub(super) fn check_verification_triggers(
    ctx: &Context,
    wf: &WorkflowFile,
    head_doc: &Value,
    out: &mut GateOutcome,
) -> Result<()> {
    let settings = &ctx.config.gates.ci_integrity;
    let Some(base_doc) = wf.base else {
        return Ok(());
    };
    if base_doc.get("on") == head_doc.get("on") {
        return Ok(());
    }
    let verifies = base_doc
        .get("jobs")
        .and_then(|j| j.as_mapping())
        .is_some_and(|jobs| {
            jobs.iter()
                .any(|(id, job)| is_verification_job(id.as_str().unwrap_or(""), job))
        });
    if !verifies {
        return Ok(());
    }
    let warning = if settings.severity == Severity::Error {
        Severity::Warning
    } else {
        settings.severity
    };
    let mut report = |severity: Severity, event: &str, what: String| {
        record_or_excuse(
            ctx,
            Some(wf.head_content),
            out,
            severity,
            &crate::findings::VERIFICATION_TRIGGER_NARROWED,
            Some(wf.path.to_string()),
            trigger_line(wf.head_content, event),
            what,
            "Restore the trigger, or record the narrowing with allow-gate-weakening: ci-integrity <reason>.",
            event,
        );
    };

    for (event, stops) in dropped_events(base_doc, head_doc) {
        let effect = if !stops {
            "its jobs no longer check that event"
        } else if event.starts_with("pull_request") {
            "its verification jobs no longer run on pull requests"
        } else {
            "its verification jobs no longer run on any change"
        };
        report(
            if stops { settings.severity } else { warning },
            event,
            format!("Workflow no longer has the '{event}' trigger: {effect}."),
        );
    }

    // The filters of what decides a pull request; of `push` only where nothing else does.
    let both = |e: &str| workflow_has_trigger(base_doc, e) && workflow_has_trigger(head_doc, e);
    let Some(event) = ["pull_request", "pull_request_target", "push"]
        .into_iter()
        .find(|e| both(e))
    else {
        return Ok(());
    };
    if event == "push" && workflow_has_trigger(head_doc, "pull_request") {
        return Ok(());
    }
    let files: Vec<String> = ctx
        .git
        .tracked_files()?
        .into_iter()
        .filter(|f| crate::ast::language_for(f).is_some())
        .collect();
    let losses = filter_losses(base_doc, head_doc, event, &files);
    if !losses.is_empty() {
        report(
            warning,
            event,
            format!(
                "The '{event}' trigger of a workflow with verification jobs lets less through: {}.",
                losses.join("; ")
            ),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(yaml: &str) -> Value {
        serde_yaml::from_str(&format!("on:{yaml}\n")).unwrap()
    }

    fn losses(base: &str, head: &str) -> usize {
        let files = ["src/a.py".to_string(), "tests/test_a.py".to_string()];
        filter_losses(&on(base), &on(head), "pull_request", &files).len()
    }

    #[test]
    fn github_patterns_read_as_github_reads_them() {
        let hit = |p: &str, f: &str| pattern_regex(p).unwrap().is_match(f);
        assert!(hit("**.js", "a/b.js") && hit("**/README.md", "README.md"));
        assert!(hit("docs/**", "docs/a/b.md") && !hit("docs/*", "docs/a/b.md"));
        assert!(!hit("*.js", "a/b.js") && !hit("a.js", "abjs"));
        assert!(pattern_regex("[").is_none());
    }

    #[test]
    fn a_path_filter_is_judged_by_the_source_files_it_leaves_out() {
        let all = "\n  pull_request:";
        assert_eq!(
            losses(all, "\n  pull_request:\n    paths-ignore: ['src/**']"),
            1
        );
        assert_eq!(losses(all, "\n  pull_request:\n    paths: ['src/**']"), 1);
        assert_eq!(
            losses(all, "\n  pull_request:\n    paths: ['**', '!src/**']"),
            1
        );
        assert_eq!(losses(all, "\n  pull_request:\n    paths-ignore: ['[']"), 1);
        // Documentation left out, everything named, a filter lifted, one unchanged.
        assert_eq!(
            losses(all, "\n  pull_request:\n    paths-ignore: ['**.md']"),
            0
        );
        assert_eq!(losses(all, "\n  pull_request:\n    paths: ['**.py']"), 0);
        assert_eq!(losses("\n  pull_request:\n    paths: ['src/**']", all), 0);
        assert_eq!(
            losses("\n  pull_request:\n    paths: ['!src/**', 'src/**']", all),
            0
        );
    }

    #[test]
    fn branch_and_type_filters_narrow_only_when_they_drop_something() {
        let all = "\n  pull_request:";
        assert_eq!(losses(all, "\n  pull_request:\n    branches: [main]"), 1);
        assert_eq!(losses(all, "\n  pull_request:\n    branches: ['**']"), 0);
        assert_eq!(
            losses(all, "\n  pull_request:\n    branches-ignore: [main]"),
            1
        );
        let main = "\n  pull_request:\n    branches: [main]";
        assert_eq!(
            losses(main, "\n  pull_request:\n    branches: [main, dev]"),
            0
        );
        assert_eq!(losses(main, "\n  pull_request:\n    branches: [dev]"), 1);
        assert_eq!(
            losses(main, "\n  pull_request:\n    branches: [main, '!main']"),
            1
        );
        assert_eq!(losses(all, "\n  pull_request:\n    types: [opened]"), 1);
        assert_eq!(
            losses(
                all,
                "\n  pull_request:\n    types: [opened, synchronize, reopened, labeled]"
            ),
            0
        );
    }

    #[test]
    fn a_dropped_event_stops_the_check_only_when_nothing_replaces_it() {
        let d = |b: &str, h: &str| dropped_events(&on(b), &on(h));
        assert_eq!(
            d(" [push, pull_request]", " push"),
            [("pull_request", true)]
        );
        assert_eq!(
            d(" [push, pull_request]", " [pull_request]"),
            [("push", false)]
        );
        assert_eq!(d(" push", " workflow_dispatch"), [("push", true)]);
        assert_eq!(
            d(" [merge_group, pull_request]", " pull_request"),
            [("merge_group", false)]
        );
        assert!(d(" pull_request", " pull_request_target").is_empty());
        assert!(d(" pull_request", " [pull_request, merge_group]").is_empty());
        assert!(d(" schedule", " workflow_dispatch").is_empty());
    }
}
