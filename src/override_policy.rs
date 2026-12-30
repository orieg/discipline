//! Run-level limits on directive overrides.
//!
//! A directive in the PR body or a commit body is written by the author of the change it
//! excuses. `fail_on_overrides` refuses every one, and every inline marker the change
//! writes; the two options here sit between that and accepting them all: a budget, and an
//! approval read from the forge. A second budget bounds the inline markers a change writes.

use crate::config::DirectivesConfig;
use crate::could_not_check::{tag, Reason};
use crate::forge::{self, Forge, ForgeApi};
use crate::gitctx::ChangedFile;
use crate::refusals::{PolicyFailure, RefusalKind};
use crate::tokens::{OverrideRecord, OverrideSource};
use anyhow::{anyhow, Result};
use serde_json::Value;

/// The pull request a run is checking, as the forge's event payload describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullContext {
    pub number: u64,
    /// The login that opened the pull request, when the run's context names it (an
    /// Actions event payload's `pull_request.user.login`, a merged pull request read
    /// from the forge). `None` on a GitLab merge-request pipeline, which names only the
    /// login that started the pipeline: [`PullContext::author_on`] reads it from the forge.
    pub author: Option<String>,
    /// The pull request's head commit. On a `pull_request` event `HEAD` is a merge
    /// commit, so this is read from the payload, never from the checkout.
    pub head_sha: String,
}

/// Read the pull-request fields an Actions-shaped event payload carries.
pub fn pull_context(event: &Value) -> Option<PullContext> {
    let pr = event.get("pull_request")?;
    Some(PullContext {
        number: pr.get("number")?.as_u64()?,
        author: Some(pr.get("user")?.get("login")?.as_str()?.to_string()),
        head_sha: pr.get("head")?.get("sha")?.as_str()?.to_string(),
    })
}

impl PullContext {
    /// The pull request's author: the one the context names, else the one the forge
    /// names ([`forge::pull_author`]). `Err` (tagged `forge`, exit 2) when the forge
    /// cannot say: a check that compares logins with the author never guesses it, and
    /// never takes the pipeline starter for it.
    pub fn author_on(&self, api: &dyn ForgeApi, forge: &Forge) -> Result<String> {
        match &self.author {
            Some(login) => Ok(login.clone()),
            None => forge::pull_author(api, forge, self.number).map_err(|e| {
                tag(
                    Reason::Forge,
                    anyhow!("cannot read the author of {}: {e}", self.describe(forge)),
                )
            }),
        }
    }

    /// `merge request !7` on GitLab, `pull request #7` elsewhere.
    pub fn describe(&self, forge: &Forge) -> String {
        match forge.kind {
            forge::ForgeKind::GitLab => format!("merge request !{}", self.number),
            _ => format!("pull request #{}", self.number),
        }
    }
}

/// Whether the change writes the override `o`. A directive (PR body, commit message,
/// merged pull request body) is always the change's own. An inline marker is when it is on
/// a line the change adds (a modified line is an added one in the diff) of a file in
/// `changed`, or in the pull request body. A marker on a line the change leaves as it is
/// was written by an earlier change; a gate that scans the whole tree (`pii`,
/// `time-estimates`, `shell-secrets`) applies it on every run. Where the base is the empty
/// tree (`--staged` before the first commit) every line is added, so every marker is the
/// change's.
pub fn written_by_change(o: &OverrideRecord, changed: &[ChangedFile]) -> bool {
    match &o.source {
        OverrideSource::Inline { file, line } => {
            let file = file.trim_start_matches("./");
            crate::guards::is_pr_body_label(file)
                || changed
                    .iter()
                    .any(|f| f.path == file && f.added_lines.contains(line))
        }
        _ => true,
    }
}

/// The inline overrides among `overrides` whose marker the change writes
/// ([`written_by_change`]). Directive overrides are not counted here.
pub fn inline_overrides_added<'a>(
    overrides: impl IntoIterator<Item = &'a OverrideRecord>,
    changed: &[ChangedFile],
) -> usize {
    overrides
        .into_iter()
        .filter(|o| matches!(o.source, OverrideSource::Inline { .. }))
        .filter(|o| written_by_change(o, changed))
        .count()
}

/// Sets `already_in_tree` on each override the change does not write
/// ([`written_by_change`]), and clears it on the others. `fail_on_overrides` refuses only
/// the change's own; the others stay applied and listed.
pub fn mark_markers_already_in_tree<'a>(
    overrides: impl IntoIterator<Item = &'a mut OverrideRecord>,
    changed: &[ChangedFile],
) {
    for o in overrides {
        o.already_in_tree = !written_by_change(o, changed);
    }
}

/// Why this run's directive overrides or inline overrides are refused; empty when they stand.
/// `inline_overrides` is the count of inline markers the change writes
/// ([`inline_overrides_added`]), not of every marker the run applied.
///
/// `Err` means the policy could not be evaluated (no pull-request context, forge
/// unreachable): the caller exits 2, never passes.
pub fn judge(
    cfg: &DirectivesConfig,
    directive_overrides: usize,
    inline_overrides: usize,
    pull: Option<&PullContext>,
    forge: &dyn Fn() -> Result<Forge, String>,
    api: &dyn ForgeApi,
) -> Result<Vec<PolicyFailure>> {
    if directive_overrides > 0
        && !cfg.require_approval
        && !cfg.approval_required_directives.is_empty()
    {
        return Err(tag(
            Reason::Configuration,
            anyhow!(
                "`directives.approval_required_directives` requires applied directive names; \
                 call `judge_with_directives`"
            ),
        ));
    }
    judge_inner(
        cfg,
        directive_overrides,
        &[],
        inline_overrides,
        pull,
        forge,
        api,
    )
}

pub fn judge_with_directives(
    cfg: &DirectivesConfig,
    applied_directives: &[String],
    inline_overrides: usize,
    pull: Option<&PullContext>,
    forge: &dyn Fn() -> Result<Forge, String>,
    api: &dyn ForgeApi,
) -> Result<Vec<PolicyFailure>> {
    judge_inner(
        cfg,
        applied_directives.len(),
        applied_directives,
        inline_overrides,
        pull,
        forge,
        api,
    )
}

fn canonical_directive(name: &str) -> String {
    crate::tokens::spec_for_directive(name.trim())
        .map(|s| s.canonical.to_string())
        .unwrap_or_else(|| name.trim().to_ascii_lowercase())
}

fn judge_inner(
    cfg: &DirectivesConfig,
    directive_overrides: usize,
    applied_directives: &[String],
    inline_overrides: usize,
    pull: Option<&PullContext>,
    forge: &dyn Fn() -> Result<Forge, String>,
    api: &dyn ForgeApi,
) -> Result<Vec<PolicyFailure>> {
    let mut failures = Vec::new();
    if let Some(max) = cfg.max_inline_overrides {
        if inline_overrides > max {
            failures.push(PolicyFailure::new(
                RefusalKind::MaxInlineOverrides,
                format!("{inline_overrides} inline override(s) on lines this change adds; `directives.max_inline_overrides` allows {max}"),
            ));
        }
    }
    if directive_overrides == 0 {
        return Ok(failures);
    }
    if let Some(max) = cfg.max_overrides {
        if directive_overrides > max {
            failures.push(PolicyFailure::new(
                RefusalKind::MaxOverrides,
                format!("{directive_overrides} directive override(s) applied; `directives.max_overrides` allows {max}"),
            ));
        }
    }
    let mut triggering: Vec<String> = if cfg.approval_required_directives.is_empty() {
        Vec::new()
    } else {
        let required: Vec<String> = cfg
            .approval_required_directives
            .iter()
            .map(|d| canonical_directive(d))
            .collect();
        applied_directives
            .iter()
            .map(|d| canonical_directive(d))
            .filter(|d| required.iter().any(|r| r == d))
            .collect()
    };
    triggering.sort();
    triggering.dedup();
    let needs_approval = cfg.require_approval || !triggering.is_empty();
    if needs_approval {
        let rule_label = if cfg.require_approval {
            "`directives.require_approval`".to_string()
        } else {
            format!(
                "`directives.approval_required_directives` (triggered by {})",
                triggering.join(", ")
            )
        };
        if cfg.allowed_override_actors.is_empty() {
            return Err(tag(
                Reason::Configuration,
                anyhow!("{rule_label} is set but `allowed_override_actors` names no reviewer"),
            ));
        }
        if let Some(bad) = cfg.allowed_override_actors.iter().find(|a| {
            let t = a.trim();
            t.is_empty() || t.contains('*') || t.chars().any(char::is_whitespace)
        }) {
            return Err(tag(
                Reason::Configuration,
                anyhow!(
                    "`directives.allowed_override_actors` contains an invalid or wildcard login (`{bad}`); list explicit reviewer logins only"
                ),
            ));
        }
        let pull = pull.ok_or_else(|| {
            tag(
                Reason::Configuration,
                anyhow!(
                    "{rule_label} needs a pull-request event payload \
                     (GITHUB_EVENT_PATH or the Gitea / Forgejo equivalent); none was found"
                ),
            )
        })?;
        let forge =
            forge().map_err(|e| tag(Reason::Forge, anyhow!("cannot identify the forge: {e}")))?;
        let author = pull.author_on(api, &forge)?;
        let author_trimmed = author.trim();
        if author_trimmed.is_empty() {
            // Nothing could tell the author's own approval apart from a reviewer's.
            return Err(tag(
                Reason::Forge,
                anyhow!(
                    "{rule_label}: the author of {} is not known, so their own approval cannot be told apart",
                    pull.describe(&forge)
                ),
            ));
        }
        let approvers =
            forge::pull_approvers(api, &forge, pull.number, &pull.head_sha).map_err(|e| {
                tag(
                    Reason::Forge,
                    anyhow!("cannot read reviews of pull request #{}: {e}", pull.number),
                )
            })?;
        let approved = approvers.iter().any(|login| {
            let login_trimmed = login.trim();
            !login_trimmed.is_empty()
                && !login_trimmed.eq_ignore_ascii_case(author_trimmed)
                && cfg
                    .allowed_override_actors
                    .iter()
                    .any(|a| a.trim().eq_ignore_ascii_case(login_trimmed))
        });
        if !approved {
            let msg = if cfg.require_approval {
                format!(
                    "{directive_overrides} directive override(s) await an approving review of {} by one of: {} \
                     (the author's own approval does not count)",
                    &pull.head_sha[..pull.head_sha.len().min(10)],
                    cfg.allowed_override_actors.join(", ")
                )
            } else {
                format!(
                    "{directive_overrides} directive override(s) ({}) await an approving review of {} by one of: {} \
                     (the author's own approval does not count)",
                    triggering.join(", "),
                    &pull.head_sha[..pull.head_sha.len().min(10)],
                    cfg.allowed_override_actors.join(", ")
                )
            };
            failures.push(PolicyFailure::new(RefusalKind::ApprovalRequired, msg));
        }
    }
    Ok(failures)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::{CannedApi, ForgeKind};

    fn forge() -> Result<Forge, String> {
        Ok(Forge {
            kind: ForgeKind::GitHub,
            url: "https://github.com".into(),
            repo: "o/r".into(),
        })
    }

    fn api(reviews: Value) -> CannedApi {
        let mut api = CannedApi::default();
        api.responses.insert(
            "github:repos/o/r/pulls/7/reviews?per_page=100".into(),
            reviews,
        );
        api
    }

    fn pull() -> PullContext {
        PullContext {
            number: 7,
            author: Some("agent".into()),
            head_sha: "abc123".into(),
        }
    }

    fn approved_by(login: &str) -> Value {
        serde_json::json!([{"user": {"login": login}, "state": "APPROVED", "commit_id": "abc123"}])
    }

    #[test]
    fn the_budget_counts_overrides_and_ignores_a_run_without_any() {
        let cfg = DirectivesConfig {
            max_overrides: Some(1),
            ..Default::default()
        };
        let none = api(Value::Null);
        assert!(judge(&cfg, 0, 0, None, &forge, &none).unwrap().is_empty());
        assert!(judge(&cfg, 1, 0, None, &forge, &none).unwrap().is_empty());
        let over = judge(&cfg, 2, 0, None, &forge, &none).unwrap();
        assert_eq!(over.len(), 1);
        assert!(over[0].text.contains("allows 1"), "{over:?}");
    }

    #[test]
    fn the_inline_budget_counts_inline_overrides() {
        let cfg = DirectivesConfig {
            max_inline_overrides: Some(1),
            ..Default::default()
        };
        let none = api(Value::Null);
        assert!(judge(&cfg, 0, 0, None, &forge, &none).unwrap().is_empty());
        assert!(judge(&cfg, 0, 1, None, &forge, &none).unwrap().is_empty());
        let over = judge(&cfg, 0, 2, None, &forge, &none).unwrap();
        assert_eq!(over.len(), 1);
        assert!(
            over[0].text.contains(
                "2 inline override(s) on lines this change adds; `directives.max_inline_overrides` allows 1"
            ),
            "{over:?}"
        );
    }

    fn inline(file: &str, line: usize) -> OverrideRecord {
        OverrideRecord {
            gate: "time-estimates".into(),
            code: None,
            subject: format!("{file}:{line}"),
            directive: "discipline:allow(time-estimates)".into(),
            reason: "inline exemption marker".into(),
            source: OverrideSource::Inline {
                file: file.into(),
                line,
            },
            hidden: true,
            already_in_tree: false,
        }
    }

    fn changed(path: &str, added: &[usize]) -> ChangedFile {
        ChangedFile {
            path: path.into(),
            old_path: path.into(),
            kind: crate::gitctx::ChangeKind::Modified,
            added_lines: added.iter().copied().collect(),
        }
    }

    /// Only a marker on a line the change adds, or in the pull request body, is the
    /// change's own: one on an unchanged line of a changed file, or in a file the change
    /// does not touch, is not counted, and neither is a directive override.
    #[test]
    fn the_inline_budget_counts_only_the_markers_the_change_writes() {
        let mut directive = inline("docs/plan.md", 1);
        directive.source = OverrideSource::PrBody;
        let records = [
            inline("docs/plan.md", 2),
            inline("docs/plan.md", 3),
            inline("./docs/plan.md", 4),
            inline("docs/old.md", 2),
            inline("<PR body>", 1),
            directive,
        ];
        let change = [
            changed("docs/plan.md", &[2, 4]),
            changed("src/lib.rs", &[2]),
        ];
        assert_eq!(inline_overrides_added(&records, &change), 3);
        assert_eq!(inline_overrides_added(&records[..4], &[]), 0);
        assert_eq!(
            inline_overrides_added(&records, &[changed("docs/old.md", &[1, 2])]),
            2
        );
    }

    /// `fail_on_overrides` refuses what the change writes: a marker on a line it adds, one
    /// in the pull request body, and every directive. A marker on an unchanged line, or in
    /// a file the change does not touch, is marked as already in the tree; a second
    /// marking with another change clears the flag it no longer holds.
    #[test]
    fn markers_on_unchanged_lines_are_marked_already_in_tree() {
        let mut commit = inline("docs/plan.md", 9);
        commit.source = OverrideSource::Commit("abc1234".into());
        let mut merged = inline("docs/plan.md", 9);
        merged.source = OverrideSource::MergedPrBody(7);
        let mut records = vec![
            inline("docs/plan.md", 2),
            inline("docs/plan.md", 3),
            inline("docs/old.md", 2),
            inline("<PR body>", 1),
            commit,
            merged,
        ];
        mark_markers_already_in_tree(&mut records, &[changed("docs/plan.md", &[2])]);
        let flags: Vec<bool> = records.iter().map(|o| o.already_in_tree).collect();
        assert_eq!(flags, [false, true, true, false, false, false]);

        mark_markers_already_in_tree(&mut records, &[changed("docs/old.md", &[2])]);
        let flags: Vec<bool> = records.iter().map(|o| o.already_in_tree).collect();
        assert_eq!(flags, [true, true, false, false, false, false]);

        // Serialized only when set.
        let json = serde_json::to_value(&records[1..3]).unwrap();
        assert_eq!(json[0]["already_in_tree"], true);
        assert!(json[1].get("already_in_tree").is_none(), "{json}");
    }

    #[test]
    fn approval_must_come_from_a_listed_reviewer_who_is_not_the_author() {
        let cfg = DirectivesConfig {
            require_approval: true,
            allowed_override_actors: vec!["Lead".into(), "agent".into()],
            ..Default::default()
        };
        let p = pull();
        let ok = judge(&cfg, 1, 0, Some(&p), &forge, &api(approved_by("lead"))).unwrap();
        assert!(ok.is_empty(), "{ok:?}");
        for refused in ["agent", "stranger"] {
            let got = judge(&cfg, 1, 0, Some(&p), &forge, &api(approved_by(refused))).unwrap();
            assert_eq!(got.len(), 1, "{refused}: {got:?}");
        }
        let none = judge(&cfg, 1, 0, Some(&p), &forge, &api(serde_json::json!([]))).unwrap();
        assert_eq!(none.len(), 1);
    }

    /// A context that names no author (a GitLab merge-request pipeline) has it read from
    /// the forge: the author's approval is refused even though the context never named
    /// them, a reviewer's stands, and an author the forge cannot give is exit 2.
    #[test]
    fn an_author_the_context_does_not_name_is_read_from_the_forge() {
        let cfg = DirectivesConfig {
            require_approval: true,
            allowed_override_actors: vec!["lead".into(), "agent".into()],
            ..Default::default()
        };
        let unnamed = PullContext {
            author: None,
            ..pull()
        };
        let with_author = |reviews: Value, author: Value| {
            let mut a = api(reviews);
            a.responses.insert(
                "github:repos/o/r/pulls/7".into(),
                serde_json::json!({"user": author}),
            );
            a
        };
        let agent = serde_json::json!({"login": "agent"});
        let refused = judge(
            &cfg,
            1,
            0,
            Some(&unnamed),
            &forge,
            &with_author(approved_by("agent"), agent.clone()),
        )
        .unwrap();
        assert_eq!(refused.len(), 1, "{refused:?}");
        let stands = judge(
            &cfg,
            1,
            0,
            Some(&unnamed),
            &forge,
            &with_author(approved_by("lead"), agent),
        )
        .unwrap();
        assert!(stands.is_empty(), "{stands:?}");

        let reason =
            |r: Result<Vec<PolicyFailure>>| crate::could_not_check::classify(&r.unwrap_err()).0;
        // The forge does not answer for the pull request, or names no author.
        assert_eq!(
            reason(judge(
                &cfg,
                1,
                0,
                Some(&unnamed),
                &forge,
                &api(approved_by("lead"))
            )),
            Reason::Forge
        );
        assert_eq!(
            reason(judge(
                &cfg,
                1,
                0,
                Some(&unnamed),
                &forge,
                &with_author(approved_by("lead"), Value::Null)
            )),
            Reason::Forge
        );
        // A context whose author is empty cannot tell the author's approval apart.
        let empty = PullContext {
            author: Some(String::new()),
            ..pull()
        };
        assert_eq!(
            reason(judge(
                &cfg,
                1,
                0,
                Some(&empty),
                &forge,
                &api(approved_by("lead"))
            )),
            Reason::Forge
        );
    }

    #[test]
    fn an_unevaluable_approval_policy_is_an_error_never_a_pass() {
        let cfg = DirectivesConfig {
            require_approval: true,
            allowed_override_actors: vec!["lead".into()],
            ..Default::default()
        };
        let p = pull();
        let reason =
            |r: Result<Vec<PolicyFailure>>| crate::could_not_check::classify(&r.unwrap_err()).0;
        use crate::could_not_check::Reason;
        // No pull-request payload.
        assert_eq!(
            reason(judge(&cfg, 1, 0, None, &forge, &api(approved_by("lead")))),
            Reason::Configuration
        );
        // Forge cannot be reached.
        assert_eq!(
            reason(judge(&cfg, 1, 0, Some(&p), &forge, &CannedApi::default())),
            Reason::Forge
        );
        // Forge cannot be identified.
        let unknown = || Err("no remote".to_string());
        assert_eq!(
            reason(judge(
                &cfg,
                1,
                0,
                Some(&p),
                &unknown,
                &api(approved_by("lead"))
            )),
            Reason::Forge
        );
        // Nobody could ever approve.
        let empty = DirectivesConfig {
            require_approval: true,
            ..Default::default()
        };
        assert_eq!(
            reason(judge(
                &empty,
                1,
                0,
                Some(&p),
                &forge,
                &api(approved_by("lead"))
            )),
            Reason::Configuration
        );
        // Without overrides there is nothing to approve and nothing to look up.
        assert!(judge(&cfg, 0, 0, None, &unknown, &CannedApi::default())
            .unwrap()
            .is_empty());
    }

    #[test]
    fn pull_context_reads_the_event_head_not_the_checkout() {
        let event = serde_json::json!({"pull_request": {
            "number": 7, "user": {"login": "agent"}, "head": {"sha": "abc123"}}});
        assert_eq!(pull_context(&event), Some(pull()));
        assert_eq!(pull_context(&serde_json::json!({"push": {}})), None);
    }

    #[test]
    fn test_invalid_allowed_override_actors_rejected() {
        let p = pull();
        let reason =
            |r: Result<Vec<PolicyFailure>>| crate::could_not_check::classify(&r.unwrap_err()).0;
        for invalid in [
            vec!["".into()],
            vec!["   ".into()],
            vec!["*".into()],
            vec!["lead".into(), "*".into()],
        ] {
            let cfg = DirectivesConfig {
                require_approval: true,
                allowed_override_actors: invalid.clone(),
                ..Default::default()
            };
            assert_eq!(
                reason(judge(
                    &cfg,
                    1,
                    0,
                    Some(&p),
                    &forge,
                    &api(approved_by("lead"))
                )),
                Reason::Configuration,
                "expected Configuration error for invalid actors: {invalid:?}"
            );
        }
    }

    #[test]
    fn approval_required_directives_gates_only_listed_directives_and_names_trigger() {
        let cfg = DirectivesConfig {
            require_approval: false,
            approval_required_directives: vec![
                "allow-regression".into(),
                "allow-gate-weakening".into(),
            ],
            allowed_override_actors: vec!["lead".into(), "agent".into()],
            ..Default::default()
        };
        let p = pull();
        // Routine directive not in the list passes without touching the forge or PR payload.
        let routine = vec!["removes".to_string()];
        assert!(judge_with_directives(
            &cfg,
            &routine,
            0,
            None,
            &|| Err("must not call forge".into()),
            &CannedApi::default()
        )
        .unwrap()
        .is_empty());

        // Listed directive without approval fails and names the triggering directive.
        let gated = vec!["removes".to_string(), "allow-regression".to_string()];
        let refused = judge_with_directives(
            &cfg,
            &gated,
            0,
            Some(&p),
            &forge,
            &api(serde_json::json!([])),
        )
        .unwrap();
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(
            refused[0].text.contains("allow-regression"),
            "refusal should name the triggering directive: {}",
            refused[0].text
        );
        assert!(
            !refused[0].text.contains("removes"),
            "refusal should not blame non-listed directives: {}",
            refused[0].text
        );

        // Author's own approval is still rejected; non-author listed reviewer approves.
        let self_approved = judge_with_directives(
            &cfg,
            &gated,
            0,
            Some(&p),
            &forge,
            &api(approved_by("agent")),
        )
        .unwrap();
        assert_eq!(self_approved.len(), 1);
        let lead_approved =
            judge_with_directives(&cfg, &gated, 0, Some(&p), &forge, &api(approved_by("lead")))
                .unwrap();
        assert!(lead_approved.is_empty(), "{lead_approved:?}");

        // Deprecated alias in applied_directives matches canonical entry in config.
        let alias_cfg = DirectivesConfig {
            approval_required_directives: vec!["removes".into()],
            allowed_override_actors: vec!["lead".into()],
            ..Default::default()
        };
        let alias_applied = vec!["deletes".to_string()];
        let alias_refused = judge_with_directives(
            &alias_cfg,
            &alias_applied,
            0,
            Some(&p),
            &forge,
            &api(serde_json::json!([])),
        )
        .unwrap();
        assert_eq!(alias_refused.len(), 1);
        assert!(alias_refused[0].text.contains("removes"));

        // Missing PR payload fails closed with Configuration error naming the directive.
        let err = judge_with_directives(&cfg, &gated, 0, None, &forge, &api(approved_by("lead")))
            .unwrap_err();
        assert_eq!(
            crate::could_not_check::classify(&err).0,
            Reason::Configuration
        );
        assert!(
            err.to_string().contains("allow-regression"),
            "error should name triggering directive: {err}"
        );
    }
}
