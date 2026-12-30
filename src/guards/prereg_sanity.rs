//! Pre-registration sanity sentinel (`prereg-sanity`).
//!
//! Catches two classes of research / benchmark pre-registration defects:
//! 1. **Two-sided symmetric tolerance bounds (`prereg-sanity/two-sided-bound`):**
//!    Symmetric `±X%`, `+/-X%`, `|Δ| <= X%`, `|delta| <= X%`, or "moves / differs / changes by
//!    more than X%" falsifiers added inside designated pre-registration / gate sections of
//!    watched Markdown documents, where an improvement (fewer instructions, lower latency,
//!    smaller memory footprint) trips the gate on the winning side. Requires one-sided
//!    directional bounds (`<= +X%` or `>= -X%`), unless exempted as a control / equivalence
//!    check or lifted via `allow-two-sided-bound: <path_or_path:line> <reason>`.
//! 2. **Pre-registration commit-order inversion (`prereg-sanity/commit-order-inversion`):**
//!    Recording evaluation outcomes (`Outcome:`, `Verdict:`, or `## Outcome` / `## Verdict`
//!    sections) or benchmark result artifacts (`result_paths`) before or in the same commit
//!    that authors or edits designated pre-registration bounds, unless lifted via
//!    `allow-prereg-edit: <path_or_path:line> <reason>`.

use crate::findings::FindingKind;
use crate::gitctx::ChangeKind;
use crate::guards::mechanism_sections::heading_matches;
use crate::guards::{exempt_filter, unread_note, Context, GateOutcome, PathFilter};
use crate::tokens;
use anyhow::Result;
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::LazyLock;

pub const GATE: &str = "prereg-sanity";

const EVAL_HEADINGS: &[&str] = &[
    "Outcome",
    "Outcomes",
    "Verdict",
    "Verdicts",
    "Evaluation Result",
    "Evaluation Results",
];

static PLUS_MINUS_PCT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:±|\+/-)\s*\d+(?:\.\d+)?\s*%").expect("valid regex"));

static ABS_DELTA_PCT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\|\s*(?:Δ|delta|diff|change|drift)[^|\n]{0,24}\|\s*(?:<=|≤|<)\s*\d+(?:\.\d+)?\s*%",
    )
    .expect("valid regex")
});

static SYMMETRIC_PROSE_BOUND_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:moved?|moves|differ(?:s|ed)?|chang(?:e|es|ed)|shift(?:s|ed)?|deviat(?:e|es|ed))\s+by\s+(?:more\s+than|at\s+most|over|within)\s+\d+(?:\.\d+)?\s*%",
    )
    .expect("valid regex")
});

static DIRECTIONAL_QUALIFIER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:\b(?:increas(?:e|es|ed|ing)|regress(?:es|ed|ion)?|slower|higher|worse|upward|decreas(?:e|es|ed|ing)|drop(?:s|ped)?)\b|[+-]\d+(?:\.\d+)?\s*%)",
    )
    .expect("valid regex")
});

static CONTROL_OR_INTERVAL_EXEMPT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:in-situ\s+control|null\s+control|control\s+(?:cell|arm|run|check)|equivalence(?:\s+test|\s+bound|\s+margin)?|a/a\s+(?:test|control)|95%\s*(?:ci|interval)|wilson|bca|std\.?\s*dev|standard\s+error)\b",
    )
    .expect("valid regex")
});

static OUTCOME_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:[-*+]\s*)?(?:\*\*)?(?:outcome|verdict)(?:\.\*\*|\*\*\s*:|:)\s*(?:`|\*\*)?(?:pass|fail|intermediate|rejected|blocked|clean|met|unmet|[a-z0-9_-]{3,})\b",
    )
    .expect("valid regex")
});

/// One line inside a designated pre-registration section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreregLine {
    pub line_num: usize,
    pub heading_line: usize,
    pub heading_title: String,
    pub text: String,
    pub inline_exempt: bool,
}

/// One two-sided bound finding in a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TwoSidedFinding {
    pub line: usize,
    pub heading_title: String,
    pub matched: String,
}

fn atx_heading(trimmed: &str) -> Option<(usize, &str)> {
    let level = trimmed.chars().take_while(|c| *c == '#').count();
    if level == 0 || level > 6 {
        return None;
    }
    let rest = &trimmed[level..];
    if !(rest.is_empty() || rest.starts_with([' ', '\t'])) {
        return None;
    }
    let title = rest.trim().trim_end_matches('#').trim_end();
    Some((level, title))
}

/// Extracts non-fenced, non-comment lines inside designated pre-registration sections.
pub fn extract_prereg_lines(content: &str, headings: &[String]) -> Vec<PreregLine> {
    let mut out = Vec::new();
    let mut active: Option<(usize, usize, String)> = None; // (level, heading_line, title)
    let mut fence: Option<(char, usize)> = None;
    let mut in_html_comment = false;

    for (idx, raw_line) in content.lines().enumerate() {
        let line_num = idx + 1;
        let trimmed = raw_line.trim();

        if let Some(ch) = trimmed.chars().next().filter(|c| matches!(c, '`' | '~')) {
            let count = trimmed.chars().take_while(|c| *c == ch).count();
            if count >= 3 {
                match fence {
                    None => fence = Some((ch, count)),
                    Some((open, open_count))
                        if open == ch
                            && count >= open_count
                            && trimmed[count..].trim().is_empty() =>
                    {
                        fence = None;
                    }
                    Some(_) => {}
                }
                continue;
            }
        }
        if fence.is_some() {
            continue;
        }

        let inline_exempt = crate::audit::marker_gate(raw_line) == Some(GATE);

        if in_html_comment {
            if trimmed.contains("-->") {
                in_html_comment = false;
            }
            continue;
        }
        if trimmed.starts_with("<!--") {
            if !trimmed.contains("-->") {
                in_html_comment = true;
            }
            continue;
        }

        if let Some((level, title)) = atx_heading(trimmed) {
            if let Some((cur_level, _, _)) = &active {
                if level <= *cur_level {
                    active = None;
                }
            }
            if active.is_none() && headings.iter().any(|h| heading_matches(title, h)) {
                active = Some((level, line_num, title.to_string()));
            }
            continue;
        }

        if let Some((_, heading_line, ref heading_title)) = active {
            if trimmed.is_empty() {
                continue;
            }
            // Strip inline HTML comments (such as an inline exemption marker) from the text judged.
            let clean = strip_inline_html_comments(trimmed);
            let clean_trimmed = clean.trim();
            if clean_trimmed.is_empty() {
                continue;
            }
            out.push(PreregLine {
                line_num,
                heading_line,
                heading_title: heading_title.clone(),
                text: clean_trimmed.to_string(),
                inline_exempt,
            });
        }
    }

    out
}

fn strip_inline_html_comments(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        match rest[start + 4..].find("-->") {
            Some(end) => rest = &rest[start + 4 + end + 3..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// Checks a single pre-registration line for a symmetric two-sided tolerance bound.
pub fn find_two_sided_bound_on_line(line: &str) -> Option<String> {
    if CONTROL_OR_INTERVAL_EXEMPT_RE.is_match(line) {
        return None;
    }
    if let Some(m) = PLUS_MINUS_PCT_RE.find(line) {
        return Some(m.as_str().trim().to_string());
    }
    if let Some(m) = ABS_DELTA_PCT_RE.find(line) {
        return Some(m.as_str().trim().to_string());
    }
    if let Some(m) = SYMMETRIC_PROSE_BOUND_RE.find(line) {
        if !DIRECTIONAL_QUALIFIER_RE.is_match(line) {
            return Some(m.as_str().trim().to_string());
        }
    }
    None
}

/// Scans `content` for two-sided tolerance bounds inside designated `headings`.
/// When `only_lines` is `Some`, inspects only line numbers present in that set.
/// Returns `(lines_examined, inline_exemptions, findings)`.
pub fn scan_two_sided_bounds(
    content: &str,
    headings: &[String],
    only_lines: Option<&BTreeSet<usize>>,
) -> (usize, usize, Vec<TwoSidedFinding>) {
    let prereg_lines = extract_prereg_lines(content, headings);
    let mut examined = 0usize;
    let mut inline_exemptions = 0usize;
    let mut findings = Vec::new();

    for pl in prereg_lines {
        if let Some(added) = only_lines {
            if !added.contains(&pl.line_num) {
                continue;
            }
        }
        examined += 1;
        if pl.inline_exempt {
            inline_exemptions += 1;
            continue;
        }
        if let Some(matched) = find_two_sided_bound_on_line(&pl.text) {
            findings.push(TwoSidedFinding {
                line: pl.line_num,
                heading_title: pl.heading_title,
                matched,
            });
        }
    }

    (examined, inline_exemptions, findings)
}

/// Normalized evaluation outcome markers present in `content` (outside code fences and HTML comments).
pub fn extract_eval_markers(content: &str) -> BTreeSet<String> {
    let mut markers = BTreeSet::new();
    let mut fence: Option<(char, usize)> = None;
    let mut in_html_comment = false;

    for raw_line in content.lines() {
        let trimmed = raw_line.trim();
        if let Some(ch) = trimmed.chars().next().filter(|c| matches!(c, '`' | '~')) {
            let count = trimmed.chars().take_while(|c| *c == ch).count();
            if count >= 3 {
                match fence {
                    None => fence = Some((ch, count)),
                    Some((open, open_count))
                        if open == ch
                            && count >= open_count
                            && trimmed[count..].trim().is_empty() =>
                    {
                        fence = None;
                    }
                    Some(_) => {}
                }
                continue;
            }
        }
        if fence.is_some() {
            continue;
        }
        if in_html_comment {
            if trimmed.contains("-->") {
                in_html_comment = false;
            }
            continue;
        }
        if trimmed.starts_with("<!--") {
            if !trimmed.contains("-->") {
                in_html_comment = true;
            }
            continue;
        }

        if let Some((_, title)) = atx_heading(trimmed) {
            if EVAL_HEADINGS.iter().any(|h| heading_matches(title, h)) {
                markers.insert(format!("heading:{}", title.to_ascii_lowercase()));
            }
            continue;
        }

        let clean = strip_inline_html_comments(trimmed);
        let clean_trimmed = clean.trim();
        if OUTCOME_LINE_RE.is_match(clean_trimmed) {
            markers.insert(format!("line:{clean_trimmed}"));
        }
    }

    markers
}

/// Normalized pre-registration lines of `content`, folded on whitespace so cosmetic spacing
/// outside content changes does not count as a bound mutation, and with `(first_heading_line)`.
fn normalized_prereg_signature(content: &str, headings: &[String]) -> (Option<usize>, Vec<String>) {
    let lines = extract_prereg_lines(content, headings);
    let first_heading = lines.first().map(|l| l.heading_line);
    let norm = lines
        .into_iter()
        .map(|l| l.text.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    (first_heading, norm)
}

/// One chronological step (commit or working-tree delta) for commit-order verification.
#[derive(Debug, Clone)]
pub struct StepSnapshot {
    pub label: String,
    pub before_doc: Option<String>,
    pub after_doc: Option<String>,
    pub touched_result_artifact: bool,
}

/// Judges chronological steps `s_1 .. s_k` on a pre-registration document for commit-order inversion.
/// Returns `Some((line, detail))` when:
/// - a single step both authors/modifies designated pre-registration lines AND records evaluation
///   outcomes (`Outcome:` / `Verdict:`) or benchmark result artifacts (`result_paths`), or
/// - an earlier step recorded evaluation outcomes / result artifacts before a later step authored
///   or modified the designated pre-registration lines.
pub fn detect_commit_order_inversion(
    steps: &[StepSnapshot],
    head_doc: &str,
    headings: &[String],
) -> Option<(usize, String)> {
    let (head_heading_line, head_sig) = normalized_prereg_signature(head_doc, headings);
    if head_sig.is_empty() {
        return None;
    }
    let report_line = head_heading_line.unwrap_or(1);

    let mut earlier_eval_step: Option<String> = None;

    for step in steps {
        let before_str = step.before_doc.as_deref().unwrap_or("");
        let Some(after_str) = step.after_doc.as_deref() else {
            if step.touched_result_artifact && earlier_eval_step.is_none() {
                earlier_eval_step = Some(step.label.clone());
            }
            continue;
        };

        let (_, before_sig) = normalized_prereg_signature(before_str, headings);
        let (_, after_sig) = normalized_prereg_signature(after_str, headings);
        let prereg_added_or_edited = !after_sig.is_empty() && after_sig != before_sig;
        let prereg_mutated_existing =
            !before_sig.is_empty() && after_sig != before_sig && !after_sig.is_empty();

        let before_eval = extract_eval_markers(before_str);
        let after_eval = extract_eval_markers(after_str);
        let added_eval_prose = after_eval.iter().any(|m| !before_eval.contains(m));
        let recorded_eval = step.touched_result_artifact || added_eval_prose;

        if prereg_added_or_edited && recorded_eval {
            let what = if prereg_mutated_existing {
                format!(
                    "{} modifies frozen pre-registration bounds in the same step that records evaluation outcomes or result artifacts",
                    step.label
                )
            } else {
                format!(
                    "{} authors pre-registration bounds and evaluation outcomes or result artifacts in the same step without a prior pre-registration commit",
                    step.label
                )
            };
            return Some((report_line, what));
        }

        if prereg_added_or_edited {
            if let Some(ref eval_label) = earlier_eval_step {
                return Some((
                    report_line,
                    format!(
                        "{} authors or modifies pre-registration bounds after {} already recorded evaluation outcomes or result artifacts",
                        step.label, eval_label
                    ),
                ));
            }
        }

        if recorded_eval && earlier_eval_step.is_none() {
            earlier_eval_step = Some(step.label.clone());
        }
    }

    None
}

fn find_line_or_file_override(
    ctx: &Context,
    kind: &'static FindingKind,
    names: &[&str],
    path: &str,
    line: usize,
) -> Option<crate::tokens::OverrideRecord> {
    let basename = path.rsplit('/').next().unwrap_or(path);
    let exact_path = format!("{path}:{line}");
    let exact_base = format!("{basename}:{line}");
    ctx.find_override(GATE, kind, names, &exact_path)
        .or_else(|| {
            (basename != path)
                .then(|| ctx.find_override(GATE, kind, names, &exact_base))
                .flatten()
        })
        .or_else(|| ctx.find_whole_file_override(GATE, kind, names, path))
        .or_else(|| {
            (basename != path)
                .then(|| ctx.find_whole_file_override(GATE, kind, names, basename))
                .flatten()
        })
}

pub fn evaluate_prereg_sanity(ctx: &Context) -> Result<GateOutcome> {
    let settings = &ctx.config.gates.prereg_sanity;
    let exempt = exempt_filter(settings)?;
    let watched = PathFilter::new(&settings.paths)?;
    let result_filter = PathFilter::new(&settings.result_paths)?;
    let mut out = GateOutcome::new(GATE);
    let severity = ctx.overridable(settings.severity);

    if ctx.git.is_whole_tree() {
        for path in ctx.git.tracked_files()? {
            if !watched.matches(&path) || exempt.matches(&path) {
                continue;
            }
            let Some(content) = ctx.git.head_content(&path)? else {
                out.notes.push(unread_note(&path));
                continue;
            };
            let (examined, inline_ex, findings) =
                scan_two_sided_bounds(&content, &settings.section_headings, None);
            out.examined += examined;
            out.inline_exemptions += inline_ex;
            for f in findings {
                let ov = find_line_or_file_override(
                    ctx,
                    &crate::findings::TWO_SIDED_BOUND,
                    tokens::ALLOW_TWO_SIDED_BOUND,
                    &path,
                    f.line,
                );
                out.lift_or_push(
                    ov,
                    severity,
                    &crate::findings::TWO_SIDED_BOUND,
                    (Some(&path), Some(f.line)),
                    format!(
                        "two-sided symmetric tolerance bound `{}` in `{}` section of `{}` penalizes improvements on the winning side",
                        f.matched, f.heading_title, path
                    ),
                    &format!(
                        "replace `{}` with a one-sided directional bound (`<= +X%` or `>= -X%`), or add `allow-two-sided-bound: {}:{} <equivalence-test justification>`",
                        f.matched, path, f.line
                    ),
                );
            }
        }
        return Ok(out);
    }

    let changed = ctx.git.changed_files()?;
    let commit_steps = if settings.check_commit_order {
        ctx.git.first_parent_commits_with_changed_paths()?
    } else {
        Vec::new()
    };

    for file in &changed {
        if file.kind == ChangeKind::Deleted
            || !watched.matches(&file.path)
            || exempt.matches(&file.path)
        {
            continue;
        }
        let Some(head_content) = ctx.git.head_content(&file.path)? else {
            out.notes.push(unread_note(&file.path));
            continue;
        };

        let (examined, inline_ex, findings) = scan_two_sided_bounds(
            &head_content,
            &settings.section_headings,
            Some(&file.added_lines),
        );
        out.examined += examined.max(1);
        out.inline_exemptions += inline_ex;

        for f in findings {
            let ov = find_line_or_file_override(
                ctx,
                &crate::findings::TWO_SIDED_BOUND,
                tokens::ALLOW_TWO_SIDED_BOUND,
                &file.path,
                f.line,
            );
            out.lift_or_push(
                ov,
                severity,
                &crate::findings::TWO_SIDED_BOUND,
                (Some(&file.path), Some(f.line)),
                format!(
                    "two-sided symmetric tolerance bound `{}` in `{}` section of `{}` penalizes improvements on the winning side",
                    f.matched, f.heading_title, file.path
                ),
                &format!(
                    "replace `{}` with a one-sided directional bound (`<= +X%` or `>= -X%`), or add `allow-two-sided-bound: {}:{} <equivalence-test justification>`",
                    f.matched, file.path, f.line
                ),
            );
        }

        if settings.check_commit_order {
            let mut steps = Vec::new();
            if commit_steps.is_empty() {
                // Staged or working-tree diff with zero commits past merge-base.
                let touched_results = changed.iter().any(|c| {
                    c.kind != ChangeKind::Deleted
                        && result_filter.matches(&c.path)
                        && !exempt.matches(&c.path)
                });
                let base_doc = if file.kind == ChangeKind::Added {
                    None
                } else {
                    ctx.git.base_content(&file.old_path)?
                };
                steps.push(StepSnapshot {
                    label: "uncommitted change".to_string(),
                    before_doc: base_doc,
                    after_doc: Some(head_content.clone()),
                    touched_result_artifact: touched_results,
                });
            } else {
                for step in &commit_steps {
                    let short: String = step.sha.chars().take(7).collect();
                    let touched_results = step
                        .changed_paths
                        .iter()
                        .any(|p| result_filter.matches(p) && !exempt.matches(p));
                    let doc_touched = step
                        .changed_paths
                        .iter()
                        .any(|p| p == &file.path || p == &file.old_path);
                    if !doc_touched && !touched_results {
                        continue;
                    }
                    let before_doc = match &step.parent_sha {
                        Some(p) => ctx.git.commit_content(p, &file.path)?.or(
                            if file.old_path != file.path {
                                ctx.git.commit_content(p, &file.old_path)?
                            } else {
                                None
                            },
                        ),
                        None => None,
                    };
                    let after_doc = ctx.git.commit_content(&step.sha, &file.path)?.or(
                        if file.old_path != file.path {
                            ctx.git.commit_content(&step.sha, &file.old_path)?
                        } else {
                            None
                        },
                    );
                    steps.push(StepSnapshot {
                        label: format!("commit {short}"),
                        before_doc,
                        after_doc,
                        touched_result_artifact: touched_results,
                    });
                }

                // Also include any dirty working-tree / staged delta on top of HEAD.
                if let Some(last_step) = commit_steps.last() {
                    let head_commit_doc = ctx.git.commit_content(&last_step.sha, &file.path)?;
                    let wt_results = ctx
                        .git
                        .dirty_paths_from_head()?
                        .iter()
                        .any(|p| result_filter.matches(p) && !exempt.matches(p));
                    if head_commit_doc.as_deref() != Some(head_content.as_str()) || wt_results {
                        steps.push(StepSnapshot {
                            label: "working tree".to_string(),
                            before_doc: head_commit_doc,
                            after_doc: Some(head_content.clone()),
                            touched_result_artifact: wt_results,
                        });
                    }
                }
            }

            if let Some((line, detail)) =
                detect_commit_order_inversion(&steps, &head_content, &settings.section_headings)
            {
                let ov = find_line_or_file_override(
                    ctx,
                    &crate::findings::PREREG_COMMIT_ORDER_INVERTED,
                    tokens::ALLOW_PREREG_EDIT,
                    &file.path,
                    line,
                );
                out.lift_or_push(
                    ov,
                    severity,
                    &crate::findings::PREREG_COMMIT_ORDER_INVERTED,
                    (Some(&file.path), Some(line)),
                    format!("pre-registration commit order inverted in `{}`: {detail}", file.path),
                    &format!(
                        "commit the locked pre-registration section before recording outcomes or result artifacts, or add `allow-prereg-edit: {}:{} <amendment rationale>`",
                        file.path, line
                    ),
                );
            }
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headings() -> Vec<String> {
        vec![
            "Pre-registration".into(),
            "Gates".into(),
            "Falsifier".into(),
        ]
    }

    #[test]
    fn catches_two_sided_bounds_in_designated_sections_and_spares_one_sided_or_controls() {
        let doc = "\
# Benchmark Methodology

## Background
Historical jitter was ±0.4% outside the gate section.

## Pre-registration
- Gate G-ins: rebuild arm fails if instructions move within ±0.1% of baseline.
- Gate G-alt: |ΔIr| <= 0.1% across builder arms.
- Gate G-prose: fails if any builder arm moved by more than 0.1% relative to main.
- Gate G-ok-up: lookup Ir <= +0.5% relative to merge base.
- Gate G-ok-down: throughput >= -1.0% on all 16-thread cells.
- Gate G-ok-dir: fails if Ir increases by more than 0.5%.
- In-situ control cell A/A drift remains within ±0.5%.
- Gate G-exempt: +/-0.2% <!-- discipline:allow(prereg-sanity) -->
```text
±0.1% inside a fenced example is ignored
```
";
        let (examined, inline_ex, findings) = scan_two_sided_bounds(doc, &headings(), None);
        assert!(examined >= 7, "examined={examined}");
        assert_eq!(inline_ex, 1);
        assert_eq!(findings.len(), 3, "{findings:?}");
        assert_eq!(findings[0].matched, "±0.1%");
        assert!(findings[1].matched.contains("<= 0.1%"));
        assert_eq!(findings[2].matched, "moved by more than 0.1%");
    }

    #[test]
    fn commit_order_accepts_spec_before_eval_and_flags_same_step_or_reversed() {
        let spec_only = "\
# Spike

## Pre-registration
- Gate: Ir <= +0.5% on lookup arms.
";
        let spec_then_eval = "\
# Spike

## Pre-registration
- Gate: Ir <= +0.5% on lookup arms.

## Verdict
Verdict: PASS (lookup Ir -4.2%).
";
        let spec_mutated_with_eval = "\
# Spike

## Pre-registration
- Gate: Ir <= +1.5% on lookup arms.

## Verdict
Verdict: PASS (lookup Ir +1.1%).
";

        // 1. Clean: Commit 1 locks pre-reg, Commit 2 appends Verdict + result artifact without mutating pre-reg.
        let clean_steps = vec![
            StepSnapshot {
                label: "commit 1111111".into(),
                before_doc: None,
                after_doc: Some(spec_only.into()),
                touched_result_artifact: false,
            },
            StepSnapshot {
                label: "commit 2222222".into(),
                before_doc: Some(spec_only.into()),
                after_doc: Some(spec_then_eval.into()),
                touched_result_artifact: true,
            },
        ];
        assert_eq!(
            detect_commit_order_inversion(&clean_steps, spec_then_eval, &headings()),
            None
        );

        // 2. Violation A: Single commit writes both pre-reg and Verdict.
        let same_commit = vec![StepSnapshot {
            label: "commit aaaaaaa".into(),
            before_doc: None,
            after_doc: Some(spec_then_eval.into()),
            touched_result_artifact: false,
        }];
        let inv_a =
            detect_commit_order_inversion(&same_commit, spec_then_eval, &headings()).unwrap();
        assert_eq!(inv_a.0, 3);
        assert!(inv_a.1.contains("same step"), "{}", inv_a.1);

        // 3. Violation B: Commit 2 mutates frozen pre-reg threshold while recording Verdict.
        let mutated_steps = vec![
            StepSnapshot {
                label: "commit 1111111".into(),
                before_doc: None,
                after_doc: Some(spec_only.into()),
                touched_result_artifact: false,
            },
            StepSnapshot {
                label: "commit 2222222".into(),
                before_doc: Some(spec_only.into()),
                after_doc: Some(spec_mutated_with_eval.into()),
                touched_result_artifact: true,
            },
        ];
        let inv_b =
            detect_commit_order_inversion(&mutated_steps, spec_mutated_with_eval, &headings())
                .unwrap();
        assert!(
            inv_b.1.contains("modifies frozen pre-registration bounds"),
            "{}",
            inv_b.1
        );

        // 4. Violation C: Commit 1 records result artifact before Commit 2 writes pre-reg.
        let eval_first = vec![
            StepSnapshot {
                label: "commit 1111111".into(),
                before_doc: None,
                after_doc: None,
                touched_result_artifact: true,
            },
            StepSnapshot {
                label: "commit 2222222".into(),
                before_doc: None,
                after_doc: Some(spec_only.into()),
                touched_result_artifact: false,
            },
        ];
        let inv_c = detect_commit_order_inversion(&eval_first, spec_only, &headings()).unwrap();
        assert!(inv_c.1.contains("after commit 1111111"), "{}", inv_c.1);
    }
}
