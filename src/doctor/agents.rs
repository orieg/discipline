//! Agent checks: the repository permission of an agent login, the hook files of each
//! agent tool, and the `agent-sandbox` settings.

use super::{access_hint, get, read, Finding, Protection, Status};
use crate::forge::{gitlab_project_id, Forge, ForgeApi, ForgeKind};
use std::path::Path;

/// The repository role of `login` and whether it is a site administrator, as far as the
/// token can see. GitHub, Gitea and Forgejo: `collaborators/{login}/permission`; GitLab:
/// the user's membership, inherited ones included.
pub fn agent_permission(
    api: &dyn ForgeApi,
    forge: &Forge,
    login: &str,
) -> Result<(String, bool), String> {
    match forge.kind {
        ForgeKind::GitLab => {
            let users = get(
                api,
                forge,
                &format!("users?username={}", crate::forge::encode_segment(login)),
            )?;
            let Some(user) = users.as_array().and_then(|u| u.first()) else {
                return Ok(("none".into(), false));
            };
            let admin = user.get("is_admin").and_then(|v| v.as_bool()) == Some(true);
            let uid = user.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
            let role = match api.get(
                forge,
                &format!(
                    "projects/{}/members/all/{uid}",
                    gitlab_project_id(&forge.repo)
                ),
            )? {
                None => "none".to_string(),
                Some(m) => match m.get("access_level").and_then(|v| v.as_u64()) {
                    Some(50..) => "owner",
                    Some(40..=49) => "maintainer",
                    Some(30..=39) => "developer",
                    Some(_) => "reporter",
                    None => "unknown",
                }
                .to_string(),
            };
            Ok((role, admin))
        }
        _ => match api.get(
            forge,
            &format!(
                "repos/{}/collaborators/{}/permission",
                forge.repo,
                crate::forge::encode_segment(login)
            ),
        )? {
            None => Ok(("none".into(), false)),
            Some(v) => {
                let role = v
                    .get("role_name")
                    .and_then(|r| r.as_str())
                    .filter(|r| !r.is_empty())
                    .or_else(|| v.get("permission").and_then(|r| r.as_str()))
                    .unwrap_or("unknown")
                    .to_ascii_lowercase();
                let admin = ["site_admin", "is_admin"].iter().any(|k| {
                    v.pointer(&format!("/user/{k}")).and_then(|b| b.as_bool()) == Some(true)
                });
                Ok((role, admin))
            }
        },
    }
}

/// `agent-permission`: an agent login that is a site administrator or holds admin, owner,
/// maintain or maintainer rights can act as, or rewrite the comments of, the owner whose
/// ratification `ratified-paths` reads.
pub fn agent_permission_findings(
    api: &dyn ForgeApi,
    forge: &Forge,
    agent_logins: &[String],
) -> Vec<Finding> {
    agent_logins
        .iter()
        .map(|login| match agent_permission(api, forge, login) {
            Err(e) => Finding::new(
                "agent-permission",
                Status::Unknown,
                format!("could not read the permissions of agent login `{login}`: {e}"),
            )
            .fix(access_hint(forge.kind, &e)),
            Ok((role, admin)) => {
                let privileged = matches!(role.as_str(), "admin" | "owner" | "maintain" | "maintainer");
                if admin || privileged {
                    Finding::new(
                        "agent-permission",
                        Status::Fail,
                        format!(
                            "agent login `{login}` is {}; it could act as, or edit the comments of, the owner whose ratification `ratified-paths` reads",
                            if admin { "a site administrator".to_string() } else { format!("a repository {role}") }
                        ),
                    )
                    .fix("Give agent accounts write access at most, and never site-administrator rights.")
                } else {
                    Finding::new(
                        "agent-permission",
                        Status::Pass,
                        format!("agent login `{login}` has `{role}` access and is not an administrator"),
                    )
                }
            }
        })
        .collect()
}

/// `copilot-trust`: whether Copilot CLI on this machine runs the repository's Copilot
/// discipline hook, which it skips without a message in a folder it does not trust. `None`
/// without a repository hook or without Copilot CLI configuration (a CI runner, or a
/// machine where Copilot CLI has not run).
/// A generated agent hook file: agent, path, and whether its text has the pre-tool entry.
type HookFile = (crate::hook::Agent, &'static str, Option<fn(&str) -> bool>);

/// Several agents in one repository (docs/ROADMAP.md, Phase 13 Step 4):
///
/// - `ref-guard`: with more than one worktree, the lease guard (`discipline lease
///   install-guard`) is what stops one session moving another's branch. A warning when
///   it is missing; information with a single worktree.
/// - `leases`: a lease file that does not parse makes the guard refuse every branch
///   update in every worktree (a failure); leases whose holder stopped refreshing them
///   are listed (information).
/// - `pretool-hook`: a generated agent hook file without its pre-tool entry, which a file
///   written before that entry existed lacks (information: the entry needs a discipline
///   release that has `hook run --event pre-tool`). An observe-mode file logs and does not
///   refuse.
/// - `hook-mode`: the mode of each agent hook file (pass when enforcing, warning when observe,
///   naming the file and how to switch; unknown when unreadable; warning when no check or
///   stop entry is present).
/// - `hook-binary`: once for the hook files the repository ships, whether `discipline` is
///   on `PATH`, which each of their commands runs by name. Without it every hook prints a
///   line on stderr and exits 0, so it never blocks and checks nothing: a warning, which
///   `--strict` fails on (#937).
pub fn multi_agent_findings(root: &Path) -> Vec<Finding> {
    multi_agent_findings_on(root, std::env::var_os("PATH").as_deref())
}

/// [`multi_agent_findings`] with the `PATH` the hooks would search.
pub fn multi_agent_findings_on(root: &Path, path: Option<&std::ffi::OsStr>) -> Vec<Finding> {
    let mut out = Vec::new();
    let Ok(repo) = crate::gitctx::discover_repository(root) else {
        return out;
    };
    let linked = git2::Repository::open(repo.commondir())
        .ok()
        .and_then(|m| m.worktrees().ok().map(|w| w.len()))
        .unwrap_or(0);
    let hooks = match repo
        .config()
        .ok()
        .and_then(|c| c.get_path("core.hooksPath").ok())
    {
        Some(p) if p.is_absolute() => p,
        Some(p) => root.join(p),
        None => repo.commondir().join("hooks"),
    };
    let guard = std::fs::read_to_string(hooks.join("reference-transaction"))
        .is_ok_and(|t| t.contains(crate::lease::GUARD_MARKER));
    out.push(match (guard, linked) {
        (true, _) => Finding::new(
            "ref-guard",
            Status::Pass,
            "the lease guard refuses a branch update another worktree's session has leased",
        ),
        (false, 0) => Finding::new(
            "ref-guard",
            Status::Info,
            "one worktree: the lease guard matters once several agents share the repository (optional)",
        )
        .fix("Run `discipline lease install-guard` when agents work in several worktrees."),
        (false, n) => Finding::new(
            "ref-guard",
            Status::Warn,
            format!(
                "{} worktrees and no lease guard: one session can move a branch another is working on (a rebase with --update-refs, branch -f, reset)",
                n + 1
            ),
        )
        .fix("Run `discipline lease install-guard`, and have each session take its branches with `discipline lease take`."),
    });
    if let Ok((store, _)) = crate::lease::open(root) {
        match store.list() {
            Err(e) => out.push(
                Finding::new(
                    "leases",
                    Status::Fail,
                    format!("a lease cannot be read ({e:#}); the lease guard refuses every branch update until it can"),
                )
                .fix(format!("Remove or repair the file under {}.", store.dir.display())),
            ),
            Ok(all) if !all.is_empty() => {
                let now = crate::lease::now();
                let stale: Vec<String> = all
                    .iter()
                    .filter(|(_, l)| !l.is_live(now))
                    .map(|(k, l)| format!("`{k}` ({})", l.agent))
                    .collect();
                out.push(if stale.is_empty() {
                    Finding::new("leases", Status::Pass, format!("{} live lease(s)", all.len()))
                } else {
                    Finding::new(
                        "leases",
                        Status::Info,
                        format!("stale lease(s), holder no longer refreshing: {}", stale.join(", ")),
                    )
                    .fix("Run `discipline lease release` in that worktree, or remove the worktree; a stale lease claims nothing.")
                });
            }
            Ok(_) => {}
        }
    }
    let files: [HookFile; 7] = [
        (
            crate::hook::Agent::ClaudeCode,
            ".claude/settings.json",
            Some(|t| t.contains("\"PreToolUse\"") && t.contains("--event pre-tool")),
        ),
        (
            crate::hook::Agent::Copilot,
            ".github/hooks/discipline.json",
            Some(|t| t.contains("\"preToolUse\"") && t.contains("--event pre-tool")),
        ),
        (
            crate::hook::Agent::Agy,
            ".agents/hooks.json",
            Some(|t| t.contains("\"PreToolUse\"") && t.contains("--event pre-tool")),
        ),
        (
            crate::hook::Agent::Opencode,
            ".opencode/plugins/discipline.js",
            Some(|t| t.contains("tool.execute.before") && t.contains("--event pre-tool")),
        ),
        (
            crate::hook::Agent::Qwen,
            ".qwen/settings.json",
            Some(|t| t.contains("\"PreToolUse\"") && t.contains("--event pre-tool")),
        ),
        (
            crate::hook::Agent::Codex,
            ".codex/hooks.json",
            Some(|t| t.contains("\"PreToolUse\"") && t.contains("--event pre-tool")),
        ),
        (crate::hook::Agent::Cursor, ".cursor/hooks.json", None),
    ];
    let mut shipped: Vec<&str> = Vec::new();
    for (agent, rel, has) in files {
        let Some(text) = read(root, rel) else {
            continue;
        };
        if !text.contains("discipline hook run") {
            continue;
        }
        shipped.push(rel);
        let agent_id = agent.id();
        let is_observe = crate::hook::generated_mode(agent, false, &text) == Some(true)
            || text.contains("--event pre-tool --observe")
            || (agent == crate::hook::Agent::Opencode && text.contains(" --observe"));
        if let Some(has) = has {
            out.push(if has(&text) {
                Finding::new(
                    "pretool-hook",
                    Status::Pass,
                    if is_observe {
                        format!("`{rel}` logs an edit outside the session's worktree before it runs")
                    } else {
                        format!("`{rel}` refuses an edit outside the session's worktree before it runs")
                    },
                )
            } else {
                Finding::new(
                    "pretool-hook",
                    Status::Info,
                    format!("`{rel}` has no pre-tool entry: {agent_id} can edit another worktree before any check runs"),
                )
                .fix(format!(
                    "Once the installed discipline has `hook run --event pre-tool`, regenerate it: `discipline hook install --agent {agent_id} --upgrade` (a file with hooks or settings of its own is not rewritten: merge the entry it prints)."
                ))
            });
        }
        if !has_check_or_stop(agent, &text) {
            out.push(
                Finding::new(
                    "hook-mode",
                    Status::Warn,
                    format!("`{rel}` has no check or stop entry: {agent_id} can make changes without any check running"),
                )
                .fix(format!("Run `discipline hook install --agent {agent_id} --upgrade` to add the check entry.")),
            );
        } else {
            out.push(match crate::hook::generated_mode(agent, false, &text) {
                Some(true) => Finding::new(
                    "hook-mode",
                    Status::Warn,
                    format!("`{rel}` is in observe mode: it logs what it would block without blocking"),
                )
                .fix(format!("To switch to enforcing, run `discipline hook install --agent {agent_id} --enforce`.")),
                Some(false) => Finding::new(
                    "hook-mode",
                    Status::Pass,
                    format!("`{rel}` is in enforcing mode"),
                ),
                None => Finding::new(
                    "hook-mode",
                    Status::Unknown,
                    format!("the mode of `{rel}` could not be read: it was edited or is not a recognised hook file"),
                )
                .fix(format!("Regenerate with `discipline hook install --agent {agent_id} --upgrade --force` or repair the file.")),
            });
        }
    }
    out.extend(hook_binary_finding(&shipped, path));
    out
}

/// `hook-binary` for the hook files `shipped`, against the directories of `path`.
fn hook_binary_finding(shipped: &[&str], path: Option<&std::ffi::OsStr>) -> Option<Finding> {
    if shipped.is_empty() {
        return None;
    }
    let files = shipped
        .iter()
        .map(|f| format!("`{f}`"))
        .collect::<Vec<_>>()
        .join(", ");
    Some(match executable_on(path, "discipline") {
        Some(found) => Finding::new(
            "hook-binary",
            Status::Pass,
            format!("the hooks in {files} find `discipline` on PATH ({})", found.display()),
        ),
        None => Finding::new(
            "hook-binary",
            Status::Warn,
            format!("the hooks in {files} run `discipline` from PATH and there is none on PATH: each hook says so on stderr and exits 0, so no change is checked and nothing is blocked"),
        )
        .fix("Install discipline (https://orieg.github.io/discipline/) where the agents run, or put the directory that holds it on PATH; `discipline hook log` lists each run the hooks recorded."),
    })
}

/// The first executable file named `name` in the directories of `path`.
fn executable_on(path: Option<&std::ffi::OsStr>, name: &str) -> Option<std::path::PathBuf> {
    let file = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    std::env::split_paths(path?)
        .filter(|d| !d.as_os_str().is_empty())
        .map(|d| d.join(&file))
        .find(|p| is_executable(p))
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(p: &Path) -> bool {
    p.is_file()
}

fn has_check_or_stop(agent: crate::hook::Agent, text: &str) -> bool {
    let run = format!("discipline hook run --agent {}", agent.id());
    text.lines().any(|line| {
        line.contains(&run)
            && !line.contains("--event pre-tool")
            && !line.contains("--event session-start")
    })
}

/// `agent-sandbox`: the modes and switches in each agent's settings that run it with less
/// containment than its defaults (`sandbox_config::posture`). The repository's own files
/// warn, since every session in the repository inherits them; the user's files are
/// information, since they are that person's choice. Lists (allowed commands, MCP servers)
/// are not posture and are left to the `sandbox-config` gate, which judges their growth.
pub fn agent_sandbox_findings(root: &Path, home: Option<&Path>) -> Vec<Finding> {
    use crate::guards::sandbox_config::{posture, PROJECT_SETTINGS, USER_SETTINGS};
    let mut out = Vec::new();
    let mut read_any = false;
    let mut scan = |base: &Path,
                    files: &[(&str, &str)],
                    shown: &str,
                    status: Status,
                    out: &mut Vec<Finding>| {
        for (agent, rel) in files {
            let Ok(text) = std::fs::read_to_string(base.join(rel)) else {
                continue;
            };
            read_any = true;
            let path = format!("{shown}{rel}");
            match posture(rel, &text) {
                None => out.push(Finding::new(
                    "agent-sandbox",
                    status,
                    format!("`{path}` ({agent}) does not parse, so its sandbox settings could not be read"),
                ).fix("Fix the file so it parses.")),
                Some(loose) if !loose.is_empty() => out.push(
                    Finding::new(
                        "agent-sandbox",
                        status,
                        format!(
                            "`{path}` runs {agent} with less containment than its defaults: {}",
                            loose.join("; ")
                        ),
                    )
                    .fix(if status == Status::Warn {
                        "Every session in this repository inherits these settings: remove them, or keep them in a user-level file for the person who wants them."
                    } else {
                        "Your own choice; run the agent inside a container or VM with no credentials and a network allow-list when these are on."
                    }),
                ),
                Some(_) => {}
            }
        }
    };
    scan(root, PROJECT_SETTINGS, "", Status::Warn, &mut out);
    if let Some(home) = home {
        scan(home, USER_SETTINGS, "~/", Status::Info, &mut out);
    }
    if out.is_empty() && read_any {
        out.push(Finding::new(
            "agent-sandbox",
            Status::Pass,
            "no agent settings file runs an agent with less containment than its defaults",
        ));
    }
    out
}

pub fn copilot_trust_finding(root: &Path, home: Option<&Path>) -> Option<Finding> {
    let hook = crate::hook::copilot_repo_hook(root)?;
    let hook = hook
        .strip_prefix(root)
        .unwrap_or(&hook)
        .display()
        .to_string();
    let home = home?;
    if crate::hook::copilot_trusts(home, root)? {
        return Some(Finding::new(
            "copilot-trust",
            Status::Pass,
            format!("Copilot CLI trusts this folder, so it runs {hook}"),
        ));
    }
    if let Some(user) = crate::hook::copilot_user_hook(home) {
        return Some(Finding::new(
            "copilot-trust",
            Status::Info,
            format!(
                "Copilot CLI does not trust this folder, so it skips {hook}; the user-level hook {} checks it instead",
                user.display()
            ),
        ));
    }
    let note = crate::hook::copilot_untrusted_note(home, root)?;
    Some(
        Finding::new(
            "copilot-trust",
            Status::Warn,
            format!("Copilot CLI does not trust this folder, so {hook} never runs"),
        )
        .fix(note),
    )
}

/// What a configuration claims about agents: the settings that presume a reviewer the
/// agent is not. `ratified-paths` `agent_logins` names logins whose word never counts, and
/// `directives.require_approval` waits for an approval by someone other than the author.
/// `None` when the configuration claims neither.
pub fn agent_policy_claim(config: &crate::config::DisciplineConfig) -> Option<String> {
    let mut claims = Vec::new();
    if !config.gates.ratified_paths.agent_logins.is_empty() {
        claims.push("`ratified-paths` `agent_logins` is set");
    }
    if config.directives.require_approval {
        claims.push("`directives.require_approval` is on");
    } else if !config.directives.approval_required_directives.is_empty() {
        claims.push("`directives.approval_required_directives` is set");
    }
    (!claims.is_empty()).then(|| claims.join(" and "))
}

/// What the forge said about the default branch's rules, for [`agent_policy_finding`].
pub enum ProtectionRead<'a> {
    /// `doctor --local-only`: the forge was not asked.
    NotAsked,
    /// The forge could not be read: no forge identified, no default branch, no rules.
    Unreadable(&'a str),
    Read(&'a Protection),
}

/// `agent-policy` (#942): an agent-aware policy ([`agent_policy_claim`]) presumes that a
/// person other than the agent stands between an agent's change and the default branch.
/// It holds when a required rule covers the referee surfaces (`referee`: the gate
/// configuration and the workflows that run discipline): an approving review of every
/// pull request, a code-owner review with `CODEOWNERS` owning each of them
/// (`owners_cover`), a signed-commit rule, or (Gitea, Forgejo) protected file patterns
/// that keep each of them out of a pull request. A pass when one is observed; a warning,
/// which `--strict` fails on, when none is or when the token cannot see the settings that
/// would decide it (`could not check`, as for every hidden setting); unknown when the
/// forge cannot be read; information under `--local-only`. `None`
/// when the configuration makes no such claim. The forge reads are the protection reads
/// `doctor` already makes; this adds none.
pub fn agent_policy_finding(
    claim: Option<&str>,
    protection: ProtectionRead,
    referee: &[String],
    owners_cover: bool,
) -> Option<Finding> {
    let claim = claim?;
    let surfaces = referee.join(", ");
    let p = match protection {
        ProtectionRead::NotAsked => {
            return Some(Finding::new(
                "agent-policy",
                Status::Info,
                format!("{claim}; whether a required review or signature rule covers {surfaces} is read from the forge, which `--local-only` does not ask"),
            ));
        }
        ProtectionRead::Unreadable(e) => {
            return Some(Finding::new(
                "agent-policy",
                Status::Unknown,
                format!("{claim}; whether a required review or signature rule covers {surfaces} could not be read: {e}"),
            ));
        }
        ProtectionRead::Read(p) => p,
    };
    let protected_files = p.protected_file_patterns.as_ref().is_some_and(|patterns| {
        !referee.is_empty()
            && referee.iter().all(|path| {
                let path = path.to_lowercase();
                patterns
                    .iter()
                    .filter_map(|pat| super::protection_findings::forge_file_glob(pat))
                    .any(|g| g.is_match(&path))
            })
    });
    let reviewed = p.pull_request_required && p.required_approvals.is_some_and(|n| n >= 1);
    let owner_reviewed = p.pull_request_required && p.code_owner_review && owners_cover;
    let rule = if reviewed {
        Some(format!(
            "a pull request needs {} approving review(s)",
            p.required_approvals.unwrap_or(1)
        ))
    } else if owner_reviewed {
        Some("code owners must approve, and CODEOWNERS owns each of them".to_string())
    } else if p.signatures_required {
        Some("signed commits are required".to_string())
    } else if protected_files {
        Some("they are protected files no pull request can change".to_string())
    } else {
        None
    };
    if let Some(rule) = rule {
        return Some(Finding::new(
            "agent-policy",
            Status::Pass,
            format!("{claim}; a required rule covers {surfaces}: {rule}"),
        ));
    }
    // A setting this token cannot see could be the rule that holds.
    let hidden = p.protected
        && ((p.pull_request_required && p.required_approvals.is_none())
            || (p.pull_request_required && owners_cover && p.hidden.contains("code-owner-review"))
            || (p.protected_file_patterns.is_none() && p.hidden.contains("workflow-protection")));
    if hidden {
        return Some(
            Finding::new(
                "agent-policy",
                Status::Warn,
                format!("{claim}; could not check (hidden): the rules that would cover {surfaces} (approving reviews, code-owner review, protected files) are not visible to this token"),
            )
            .fix("The rules are visible to an admin token."),
        );
    }
    Some(
        Finding::new(
            "agent-policy",
            Status::Warn,
            format!("{claim}, which presumes a reviewer distinct from the agent; no required review or signature rule covers {surfaces}, so a change to them merges on its author's word"),
        )
        .fix("The claim is enforced by a required approving review, a required code-owner review with CODEOWNERS owning these paths, or a signed-commit rule on the default branch (docs/guides/ci-platforms.md, Repository Protection)."),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doctor::test_support::*;
    use crate::forge::CannedApi;

    fn referee() -> Vec<String> {
        vec![
            "discipline.toml".to_string(),
            ".github/workflows/ci.yml".to_string(),
        ]
    }

    fn claim_of(toml: &str) -> Option<String> {
        agent_policy_claim(&crate::config::DisciplineConfig::from_toml_str(toml).unwrap())
    }

    #[test]
    fn agent_policy_claim_reads_agent_logins_and_require_approval() {
        assert_eq!(claim_of("[meta]\nversion = 1\n"), None);
        assert!(claim_of("[directives]\nrequire_approval = true\n")
            .unwrap()
            .contains("require_approval"));
        assert!(
            claim_of("[gates.ratified-paths]\nagent_logins = [\"agent\"]\n")
                .unwrap()
                .contains("agent_logins")
        );
        // No claim, no finding, whatever the forge says.
        assert!(agent_policy_finding(
            None,
            ProtectionRead::Read(&Protection::default()),
            &referee(),
            false
        )
        .is_none());
    }

    #[test]
    fn agent_policy_enforced_passes() {
        let claim = Some("`directives.require_approval` is on");
        let status = |p: &Protection, owners: bool| {
            agent_policy_finding(claim, ProtectionRead::Read(p), &referee(), owners)
                .unwrap()
                .status
        };
        let base = Protection {
            protected: true,
            pull_request_required: true,
            ..Default::default()
        };
        // An approving review of every pull request.
        let reviewed = Protection {
            required_approvals: Some(1),
            ..base.clone()
        };
        assert_eq!(status(&reviewed, false), Status::Pass);
        // A code-owner review, when CODEOWNERS owns the referee surfaces.
        let owners = Protection {
            required_approvals: Some(0),
            code_owner_review: true,
            ..base.clone()
        };
        assert_eq!(status(&owners, true), Status::Pass);
        // A signed-commit rule.
        let signed = Protection {
            required_approvals: Some(0),
            signatures_required: true,
            ..base.clone()
        };
        assert_eq!(status(&signed, false), Status::Pass);
        // Gitea / Forgejo protected file patterns covering every referee surface.
        let files = Protection {
            required_approvals: Some(0),
            protected_file_patterns: Some(vec![
                "discipline.toml".into(),
                ".github/workflows/**".into(),
            ]),
            ..base.clone()
        };
        assert_eq!(status(&files, false), Status::Pass);
    }

    #[test]
    fn agent_policy_not_enforced_is_a_strict_failure() {
        let claim = Some("`ratified-paths` `agent_logins` is set");
        let finding = |p: &Protection, owners: bool| {
            agent_policy_finding(claim, ProtectionRead::Read(p), &referee(), owners).unwrap()
        };
        let none = Protection {
            protected: true,
            pull_request_required: true,
            required_approvals: Some(0),
            ..Default::default()
        };
        let f = finding(&none, true);
        assert_eq!(f.status, Status::Warn, "{f:?}");
        assert!(f.summary.contains("discipline.toml"), "{}", f.summary);
        let report = super::super::Report {
            platform: "github".into(),
            forge_url: None,
            repository: None,
            branch: None,
            findings: vec![f],
        };
        assert_eq!(report.exit_code(false), 0);
        assert_eq!(report.exit_code(true), 1);
        // A code-owner review counts only when CODEOWNERS owns the surfaces.
        let owners_unowned = Protection {
            code_owner_review: true,
            ..none.clone()
        };
        assert_eq!(finding(&owners_unowned, false).status, Status::Warn);
        // Protected file patterns that leave a workflow open do not cover it (#428).
        let open = Protection {
            protected_file_patterns: Some(vec![
                "discipline.toml".into(),
                ".github/workflows/*".into(),
            ]),
            ..none.clone()
        };
        assert_eq!(finding(&open, false).status, Status::Warn);
        // An approval rule without the pull-request requirement binds nothing.
        let direct = Protection {
            pull_request_required: false,
            required_approvals: Some(1),
            ..none.clone()
        };
        assert_eq!(finding(&direct, false).status, Status::Warn);
    }

    #[test]
    fn agent_policy_unreadable_is_undecided() {
        let claim = Some("`directives.require_approval` is on");
        let unreadable = agent_policy_finding(
            claim,
            ProtectionRead::Unreadable("HTTP 403"),
            &referee(),
            true,
        )
        .unwrap();
        assert_eq!(unreadable.status, Status::Unknown);
        let report = super::super::Report {
            platform: "github".into(),
            forge_url: None,
            repository: None,
            branch: None,
            findings: vec![unreadable],
        };
        assert_eq!(report.exit_code(false), 2);
        // An approval count this token cannot see could be the rule that holds: a
        // `could not check` warning, as doctor reports every hidden setting, never a pass.
        let hidden = Protection {
            protected: true,
            pull_request_required: true,
            required_approvals: None,
            ..Default::default()
        };
        let f =
            agent_policy_finding(claim, ProtectionRead::Read(&hidden), &referee(), false).unwrap();
        assert_eq!(f.status, Status::Warn);
        assert!(f.summary.contains("could not check"), "{}", f.summary);
        // `--local-only` does not ask the forge: information, never a pass.
        assert_eq!(
            agent_policy_finding(claim, ProtectionRead::NotAsked, &referee(), true)
                .unwrap()
                .status,
            Status::Info
        );
    }

    #[cfg(unix)]
    #[test]
    fn hook_binary_is_reported_only_for_shipped_hooks_and_found_only_when_executable() {
        use std::os::unix::fs::PermissionsExt as _;
        let empty = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let exe = bin.path().join("discipline");
        std::fs::write(&exe, "#!/bin/sh\n").unwrap();
        let path = |dirs: &[&Path]| std::env::join_paths(dirs).unwrap();
        let shipped = [".claude/settings.json"];

        assert!(hook_binary_finding(&[], Some(&path(&[empty.path()]))).is_none());
        let status = |p: &std::ffi::OsStr| hook_binary_finding(&shipped, Some(p)).unwrap().status;
        // Not executable: the hooks' `command -v` would not find it either.
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(status(&path(&[empty.path(), bin.path()])), Status::Warn);
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(status(&path(&[empty.path(), bin.path()])), Status::Pass);
        assert_eq!(status(&path(&[empty.path()])), Status::Warn);
        assert_eq!(
            hook_binary_finding(&shipped, None).unwrap().status,
            Status::Warn
        );
    }

    #[test]
    fn agent_sandbox_warns_on_the_repository_and_informs_on_the_user() {
        let root = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let write = |base: &Path, rel: &str, text: &str| {
            let p = base.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        };
        // No settings file anywhere: nothing to say.
        assert!(agent_sandbox_findings(root.path(), Some(home.path())).is_empty());
        // Lists only (an allowed command, an MCP server): not posture.
        write(
            root.path(),
            ".claude/settings.json",
            r#"{"permissions": {"allow": ["Bash(cargo test:*)"]}, "hooks": {}}"#,
        );
        let f = agent_sandbox_findings(root.path(), Some(home.path()));
        assert_eq!(f.len(), 1);
        assert_eq!((f[0].id, f[0].status), ("agent-sandbox", Status::Pass));
        // The repository runs Qwen Code in yolo; the user runs Codex without a sandbox.
        write(
            root.path(),
            ".qwen/settings.json",
            r#"{"tools": {"approvalMode": "yolo"}}"#,
        );
        write(
            home.path(),
            ".codex/config.toml",
            "sandbox_mode = \"danger-full-access\"\n",
        );
        let f = agent_sandbox_findings(root.path(), Some(home.path()));
        let got: Vec<(Status, bool)> = f
            .iter()
            .map(|x| (x.status, x.summary.contains("tools.approvalMode")))
            .collect();
        assert_eq!(got, [(Status::Warn, true), (Status::Info, false)], "{f:?}");
        assert!(
            f[1].summary
                .starts_with("`~/.codex/config.toml` runs Codex"),
            "{f:?}"
        );
        // A user's file that does not parse is information, never exit 2.
        write(home.path(), ".claude/settings.json", "{");
        let f = agent_sandbox_findings(root.path(), Some(home.path()));
        assert!(f
            .iter()
            .any(|x| x.status == Status::Info && x.summary.contains("does not parse")));
        assert!(f.iter().all(|x| x.status != Status::Unknown));
    }

    #[test]
    fn an_agent_login_with_administrator_rights_fails() {
        let perm = |kind: ForgeKind, body: serde_json::Value| {
            let mut api = CannedApi::default();
            api.responses.insert(
                format!("{}:repos/o/r/collaborators/agent/permission", kind.label()),
                body,
            );
            agent_permission_findings(&api, &forge(kind), &["agent".into()])[0].status
        };
        use serde_json::json;
        assert_eq!(
            perm(
                ForgeKind::GitHub,
                json!({"permission": "admin", "role_name": "admin"})
            ),
            Status::Fail
        );
        assert_eq!(
            perm(
                ForgeKind::GitHub,
                json!({"permission": "write", "role_name": "maintain"})
            ),
            Status::Fail
        );
        assert_eq!(
            perm(
                ForgeKind::GitHub,
                json!({"permission": "write", "role_name": "write"})
            ),
            Status::Pass
        );
        assert_eq!(
            perm(
                ForgeKind::Gitea,
                json!({"permission": "write", "role_name": "write", "user": {"is_admin": true}})
            ),
            Status::Fail,
            "a site administrator can act as any user"
        );
        assert_eq!(
            perm(ForgeKind::Forgejo, serde_json::Value::Null),
            Status::Pass
        );
        let mut api = CannedApi::default();
        api.responses.insert(
            "github:repos/o/r/collaborators/agent/permission".into(),
            json!({"__error": "HTTP 403"}),
        );
        assert_eq!(
            agent_permission_findings(&api, &forge(ForgeKind::GitHub), &["agent".into()])[0].status,
            Status::Unknown
        );
        // GitLab: membership access level 40 is a maintainer.
        let mut api = CannedApi::default();
        api.responses.insert(
            "gitlab:users?username=agent".into(),
            json!([{"id": 9, "is_admin": false}]),
        );
        api.responses.insert(
            "gitlab:projects/o%2Fr/members/all/9".into(),
            json!({"access_level": 40}),
        );
        assert_eq!(
            agent_permission_findings(&api, &forge(ForgeKind::GitLab), &["agent".into()])[0].status,
            Status::Fail
        );
    }
}
