//! Pull-request policy checks that read the forge: `issue-link` with `verify_references`,
//! driven through the real binary against a loopback Gitea.

mod common;

use common::{FakeForge, Repo};

const ISSUE_LINK: &str = "[gates.issue-link]\nenabled = true\nverify_references = true\n";

/// A repository whose base carries `config`, and whose change adds a note.
fn pr(config: &str) -> Repo {
    let repo = Repo::new();
    repo.commit_base("discipline.toml", config, "chore: config");
    repo.write("docs/notes.md", "# Notes\n\nA change.\n");
    repo.commit("docs: notes");
    repo
}

fn check(repo: &Repo, api: &FakeForge, body: &str) -> common::Run {
    let url = api.url();
    repo.run(
        &["check", "--base", "main", "--format", "json"],
        &[
            ("GITEA_ACTIONS", "true"),
            ("GITHUB_SERVER_URL", "https://git.example.com"),
            ("GITHUB_REPOSITORY", "o/r"),
            ("DISCIPLINE_FORGE_API_URL", url.as_str()),
            ("GITEA_TOKEN", "t"),
            ("PR_BODY", body),
            ("PR_TITLE", "docs: notes"),
        ],
    )
}

fn gitea() -> FakeForge {
    let api = FakeForge::start();
    api.serve("repos/o/r", serde_json::json!({"full_name": "o/r"}));
    api
}

fn notes(run: &common::Run, gate: &str) -> String {
    run.outcome(gate)["notes"].to_string()
}

/// The motivating defect: a body mentioning an upstream bug by bare number ("which fixes
/// #1162") on a Gitea that answers 500 for the comments of a missing issue. The number is
/// resolved through `issues/{n}` (404), so it is a named verdict, and the real reference
/// decides.
#[test]
fn a_bare_number_that_does_not_exist_is_a_verdict_not_a_crash() {
    let repo = pr(ISSUE_LINK);
    let api = gitea();
    api.serve_raw(
        "repos/o/r/issues/1162",
        404,
        &[],
        r#"{"message":"issue does not exist"}"#,
    );
    api.serve_raw(
        "repos/o/r/issues/1162/comments",
        500,
        &[],
        r#"{"message":"issue does not exist [id: 0, repo_id: 1, index: 1162]"}"#,
    );
    api.serve(
        "repos/o/r/issues/12",
        serde_json::json!({"number": 12, "state": "open"}),
    );

    let ok = check(
        &repo,
        &api,
        "Closes #12\n\nThis is the change which fixes #1162 upstream.",
    );
    assert_eq!(ok.code, 0, "{}{}", ok.stdout, ok.stderr);
    let n = notes(&ok, "issue-link");
    assert!(n.contains("#12 → ref-issue"), "{n}");
    assert!(n.contains("#1162 → ref-not-found"), "{n}");
    assert!(
        !api.requests().iter().any(|(p, _)| p.contains("/comments")),
        "comments are never read for issue-link"
    );

    // The same missing number as the only reference: a finding (exit 1), not exit 2.
    let missing = check(
        &repo,
        &api,
        "This is the change which fixes #1162 upstream.",
    );
    assert_eq!(missing.code, 1, "{}{}", missing.stdout, missing.stderr);
    let v = missing.violations("issue-link");
    assert_eq!(
        v[0]["code"], "issue-link/issue-reference-not-found",
        "{v:?}"
    );
}

/// A squash-style title carries the pull request's own number: it resolves to a pull
/// request, which does not track the change.
#[test]
fn the_pull_requests_own_number_in_the_title_is_not_an_issue() {
    let repo = pr(ISSUE_LINK);
    let api = gitea();
    api.serve(
        "repos/o/r/issues/101",
        serde_json::json!({"number": 101, "state": "open", "pull_request": {"merged": false}}),
    );
    let url = api.url();
    let run = repo.run(
        &["check", "--base", "main", "--format", "json"],
        &[
            ("GITEA_ACTIONS", "true"),
            ("GITHUB_SERVER_URL", "https://git.example.com"),
            ("GITHUB_REPOSITORY", "o/r"),
            ("DISCIPLINE_FORGE_API_URL", url.as_str()),
            ("PR_BODY", "A change."),
            ("PR_TITLE", "docs: notes (#101)"),
        ],
    );
    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    assert!(notes(&run, "issue-link").contains("#101 → ref-is-pull"));
}

#[test]
fn a_closed_issue_does_not_track_a_change_unless_configured() {
    let api = gitea();
    api.serve(
        "repos/o/r/issues/8",
        serde_json::json!({"number": 8, "state": "closed"}),
    );
    let repo = pr(ISSUE_LINK);
    let closed = check(&repo, &api, "Refs #8");
    assert_eq!(closed.code, 1, "{}{}", closed.stdout, closed.stderr);
    assert_eq!(
        closed.violations("issue-link")[0]["code"],
        "issue-link/issue-reference-closed"
    );

    let repo = pr(&format!("{ISSUE_LINK}require_open_issue = false\n"));
    let ok = check(&repo, &api, "Refs #8");
    assert_eq!(ok.code, 0, "{}{}", ok.stdout, ok.stderr);
}

#[test]
fn a_forge_outage_is_retried_then_a_labelled_failure_never_a_pass() {
    let repo = pr(ISSUE_LINK);
    let api = gitea();
    api.serve_raw(
        "repos/o/r/issues/12",
        502,
        &[],
        r#"{"message":"bad gateway"}"#,
    );
    let down = check(&repo, &api, "Closes #12");
    assert_eq!(down.code, 2, "{}{}", down.stdout, down.stderr);
    let (reason, _) = down.could_not_check();
    assert_eq!(reason, "forge");
    let detail = down.json()["could_not_check"]["detail"].to_string();
    assert!(
        detail.contains("forge-unavailable") && detail.contains("after 3 attempts"),
        "{detail}"
    );
    let tries = api
        .requests()
        .iter()
        .filter(|(p, _)| p == "repos/o/r/issues/12")
        .count();
    assert_eq!(tries, 3);

    // A transient failure that recovers within the retries gives the normal verdict.
    let api = gitea();
    api.queue("repos/o/r/issues/12", 503, &[], "{}");
    api.serve(
        "repos/o/r/issues/12",
        serde_json::json!({"number": 12, "state": "open"}),
    );
    let ok = check(&repo, &api, "Closes #12");
    assert_eq!(ok.code, 0, "{}{}", ok.stdout, ok.stderr);
}

#[test]
fn a_repository_the_token_cannot_see_is_denied_not_a_run_of_missing_issues() {
    let repo = pr(ISSUE_LINK);
    let api = FakeForge::start();
    api.serve_raw("repos/o/r", 404, &[], r#"{"message":"Not Found"}"#);
    let run = check(&repo, &api, "Closes #12");
    assert_eq!(run.code, 2, "{}{}", run.stdout, run.stderr);
    let detail = run.json()["could_not_check"]["detail"].to_string();
    assert!(detail.contains("forge-denied"), "{detail}");
}

#[test]
fn cross_repository_references_are_not_looked_up_and_do_not_track_the_change() {
    let repo = pr(ISSUE_LINK);
    let api = gitea();
    let run = check(&repo, &api, "Fixes upstream/project#1162");
    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    assert!(notes(&run, "issue-link").contains("ref-cross-repo"));
    assert!(!api.requests().iter().any(|(p, _)| p.contains("upstream")));

    // A listed repository is looked up.
    let repo = pr(&format!(
        "{ISSUE_LINK}reference_repos = [\"upstream/project\"]\n"
    ));
    api.serve(
        "repos/upstream/project/issues/1162",
        serde_json::json!({"number": 1162, "state": "open"}),
    );
    let ok = check(&repo, &api, "Fixes upstream/project#1162");
    assert_eq!(ok.code, 0, "{}{}", ok.stdout, ok.stderr);
}

#[test]
fn the_waiver_can_be_switched_off() {
    let api = gitea();
    let body = "no-issue: typo in a comment";
    let repo = pr(ISSUE_LINK);
    let waived = check(&repo, &api, body);
    assert_eq!(waived.code, 0, "{}{}", waived.stdout, waived.stderr);

    let repo = pr(&format!("{ISSUE_LINK}waiver = \"none\"\n"));
    let refused = check(&repo, &api, body);
    assert_eq!(refused.code, 1, "{}{}", refused.stdout, refused.stderr);
}

#[test]
fn verify_references_with_a_custom_pattern_is_a_configuration_error() {
    let repo = pr(&format!("{ISSUE_LINK}pattern = \"JIRA-[0-9]+\"\n"));
    let api = gitea();
    let run = check(&repo, &api, "JIRA-12");
    assert_eq!(run.code, 2, "{}{}", run.stdout, run.stderr);
    assert_eq!(run.could_not_check().0, "configuration");
}

// ---- ratified-paths ----------------------------------------------------------------

const RATIFY: &str = "[gates.ratified-paths]\nenabled = true\nprotected_paths = [\"scripts/check_*.py\", \"discipline.toml\"]\nratifiers = [\"owner\"]\nagent_logins = [\"agent\"]\n";

/// A comment newer than any commit the test makes.
const LATER: &str = "2099-01-01T00:00:00Z";

/// A repository whose base carries the policy and a protected script, and whose change
/// edits the files in `edits`.
fn protected_change(policy: &str, edits: &[(&str, &str)]) -> (Repo, std::path::PathBuf) {
    let repo = Repo::new();
    repo.commit_base_files(
        &[
            ("discipline.toml", policy),
            ("scripts/check_x.py", "print('check')\n"),
        ],
        "chore: policy",
    );
    for (path, content) in edits {
        repo.write(path, content);
    }
    repo.commit("chore: edit");
    let event = repo.path().join("..").join(format!(
        "event-{}.json",
        repo.path().file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(
        &event,
        r#"{"pull_request":{"number":7,"user":{"login":"agent"},"head":{"sha":"abc"}}}"#,
    )
    .unwrap();
    (repo, event)
}

fn ratify_check(
    repo: &Repo,
    event: &std::path::Path,
    api: &FakeForge,
    body: &str,
    policy_from: &str,
) -> common::Run {
    let url = api.url();
    repo.run(
        &[
            "check",
            "--base",
            "main",
            "--format",
            "json",
            "--policy-from",
            policy_from,
        ],
        &[
            ("GITEA_ACTIONS", "true"),
            ("GITHUB_SERVER_URL", "https://git.example.com"),
            ("GITHUB_REPOSITORY", "o/r"),
            ("GITHUB_EVENT_PATH", event.to_str().unwrap()),
            ("DISCIPLINE_FORGE_API_URL", url.as_str()),
            ("GITEA_TOKEN", "t"),
            ("PR_BODY", body),
            ("PR_TITLE", "chore: edit"),
        ],
    )
}

/// A loopback Gitea: issue 12 open with `comments`; issue 1162 missing, and its comments
/// answer 500 as Gitea 1.24 does.
fn gitea_with(comments: serde_json::Value) -> FakeForge {
    let api = gitea();
    api.serve_raw(
        "repos/o/r/issues/1162",
        404,
        &[],
        r#"{"message":"issue does not exist"}"#,
    );
    api.serve_raw(
        "repos/o/r/issues/1162/comments?limit=50&page=1",
        500,
        &[],
        r#"{"message":"issue does not exist [id: 0, repo_id: 1, index: 1162]"}"#,
    );
    api.serve(
        "repos/o/r/issues/12",
        serde_json::json!({"number": 12, "state": "open"}),
    );
    let n = comments
        .as_array()
        .map(|a| a.len())
        .unwrap_or(0)
        .to_string();
    api.serve_raw(
        "repos/o/r/issues/12/comments?limit=50&page=1",
        200,
        &[("X-Total-Count", n.as_str())],
        &comments.to_string(),
    );
    api
}

fn comment(login: &str, body: &str, created: &str, updated: &str) -> serde_json::Value {
    serde_json::json!({"id": 5, "user": {"login": login}, "body": body,
        "created_at": created, "updated_at": updated, "original_author": ""})
}

const BLOCK: &str = "Owner-ratified-paths:\n- scripts/check_x.py\n";

fn codes(run: &common::Run, gate: &str) -> Vec<String> {
    run.violations(gate)
        .iter()
        .map(|v| v["code"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_protected_edit_without_a_ratification_fails() {
    let (repo, event) = protected_change(RATIFY, &[("scripts/check_x.py", "print('weaker')\n")]);
    let api = gitea_with(serde_json::json!([comment("owner", "LGTM", LATER, LATER)]));
    let run = ratify_check(&repo, &event, &api, "Closes #12", "base");
    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(
        codes(&run, "ratified-paths"),
        vec!["ratified-paths/protected-path-unratified"]
    );
}

/// The motivating defect, through the binary: the prose number resolves to nothing and is
/// never asked for its comments (which would answer 500); the real closing issue ratifies.
#[test]
fn a_missing_issue_in_the_body_does_not_crash_the_ratification() {
    let (repo, event) = protected_change(RATIFY, &[("scripts/check_x.py", "print('new')\n")]);
    let api = gitea_with(serde_json::json!([comment("owner", BLOCK, LATER, LATER)]));
    let run = ratify_check(
        &repo,
        &event,
        &api,
        "Closes #12\n\nThis is the change which fixes #1162 upstream.",
        "base",
    );
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    let notes = notes(&run, "ratified-paths");
    assert!(notes.contains("#1162 → ref-not-found"), "{notes}");
    assert!(notes.contains("ratified in"), "{notes}");
    assert!(!api
        .requests()
        .iter()
        .any(|(p, _)| p.contains("1162/comments")));
}

#[test]
fn a_ratification_by_an_agent_login_does_not_count() {
    let (repo, event) = protected_change(RATIFY, &[("scripts/check_x.py", "print('new')\n")]);
    let api = gitea_with(serde_json::json!([comment("agent", BLOCK, LATER, LATER)]));
    let run = ratify_check(&repo, &event, &api, "Closes #12", "base");
    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    let c = codes(&run, "ratified-paths");
    assert!(
        c.contains(&"ratified-paths/protected-path-unratified".to_string())
            && c.contains(&"ratified-paths/ratification-author-not-accepted".to_string()),
        "{c:?}"
    );
}

/// Phase 15 Step 8: with `refuse_author_ratification`, the pull request's own author
/// cannot ratify it; a ratifier who did not open it still can.
#[test]
fn refuse_author_ratification_needs_a_login_other_than_the_pull_requests() {
    let policy = format!("{RATIFY}refuse_author_ratification = true\n");
    let (repo, event) = protected_change(&policy, &[("scripts/check_x.py", "print('new')\n")]);
    let api = gitea_with(serde_json::json!([comment("owner", BLOCK, LATER, LATER)]));
    // Opened by `agent`, ratified by `owner`: it stands.
    let run = ratify_check(&repo, &event, &api, "Closes #12", "base");
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    // Opened by `owner` (whatever the case), ratified by `owner`: refused.
    std::fs::write(
        &event,
        r#"{"pull_request":{"number":7,"user":{"login":"Owner"},"head":{"sha":"abc"}}}"#,
    )
    .unwrap();
    let run = ratify_check(&repo, &event, &api, "Closes #12", "base");
    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    let c = codes(&run, "ratified-paths");
    assert!(
        c.contains(&"ratified-paths/protected-path-unratified".to_string())
            && c.contains(&"ratified-paths/ratification-by-pull-author".to_string()),
        "{c:?}"
    );
    // Without the option, the same run passes: today's behaviour is unchanged.
    let (repo, event) = protected_change(RATIFY, &[("scripts/check_x.py", "print('new')\n")]);
    std::fs::write(
        &event,
        r#"{"pull_request":{"number":7,"user":{"login":"owner"},"head":{"sha":"abc"}}}"#,
    )
    .unwrap();
    let run = ratify_check(&repo, &event, &api, "Closes #12", "base");
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
}

/// A loopback GitLab: merge request !7 opened by `mr_author` (`None`: the merge request
/// answers 404) closes issue 12, whose one note is `owner`'s ratification block.
fn gitlab_ratified_by_owner(mr_author: Option<&str>) -> FakeForge {
    let api = FakeForge::start();
    match mr_author {
        Some(a) => api.serve(
            "projects/o%2Fr/merge_requests/7",
            serde_json::json!({"iid": 7, "sha": "abc", "author": {"username": a}}),
        ),
        None => api.serve_raw(
            "projects/o%2Fr/merge_requests/7",
            404,
            &[],
            r#"{"message":"404 Not found"}"#,
        ),
    }
    api.serve(
        "projects/o%2Fr/merge_requests/7/closes_issues?per_page=100&page=1",
        serde_json::json!([{"iid": 12, "web_url": "https://gitlab.example/o/r/-/issues/12"}]),
    );
    api.serve("projects/o%2Fr", serde_json::json!({"id": 1}));
    api.serve(
        "projects/o%2Fr/issues/12",
        serde_json::json!({"iid": 12, "state": "opened"}),
    );
    api.serve(
        "projects/o%2Fr/issues/12/notes?per_page=100&page=1",
        serde_json::json!([{"id": 5, "author": {"username": "owner"}, "system": false,
            "body": BLOCK, "created_at": LATER, "updated_at": LATER}]),
    );
    api
}

/// A GitLab merge-request pipeline, started by `starter` (`GITLAB_USER_LOGIN`).
fn gitlab_ratify_check(repo: &Repo, api: &FakeForge, starter: &str) -> common::Run {
    let url = api.url();
    repo.run(
        &[
            "check",
            "--base",
            "main",
            "--format",
            "json",
            "--policy-from",
            "base",
        ],
        &[
            ("GITLAB_CI", "true"),
            ("CI_SERVER_URL", "https://gitlab.example"),
            ("CI_PROJECT_PATH", "o/r"),
            ("CI_MERGE_REQUEST_IID", "7"),
            ("CI_MERGE_REQUEST_SOURCE_BRANCH_SHA", "abc"),
            ("GITLAB_USER_LOGIN", starter),
            ("DISCIPLINE_FORGE_API_URL", url.as_str()),
            ("GITLAB_TOKEN", "t"),
            ("PR_BODY", "Closes #12"),
            ("PR_TITLE", "chore: edit"),
        ],
    )
}

/// GitLab names no merge-request author in a pipeline: `GITLAB_USER_LOGIN` is whoever
/// started it. `refuse_author_ratification` reads the author from the merge request, so
/// the owner's ratification of their own merge request is refused when an agent's push
/// started the pipeline, and stands when the owner re-ran the agent's merge request.
#[test]
fn refuse_author_ratification_reads_the_gitlab_author_from_the_merge_request() {
    let policy = format!("{RATIFY}refuse_author_ratification = true\n");
    let (repo, _) = protected_change(&policy, &[("scripts/check_x.py", "print('new')\n")]);

    // Opened by `owner`, pipeline started by `agent`: the owner's own ratification.
    let api = gitlab_ratified_by_owner(Some("owner"));
    let run = gitlab_ratify_check(&repo, &api, "agent");
    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    let c = codes(&run, "ratified-paths");
    assert!(
        c.contains(&"ratified-paths/protected-path-unratified".to_string())
            && c.contains(&"ratified-paths/ratification-by-pull-author".to_string()),
        "{c:?}"
    );

    // Opened by `agent`, pipeline re-run by `owner`: a second party ratified.
    let api = gitlab_ratified_by_owner(Some("agent"));
    let run = gitlab_ratify_check(&repo, &api, "owner");
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(asked_for_the_merge_request(&api));

    // The merge request cannot be read: exit 2, never the pipeline starter instead.
    let api = gitlab_ratified_by_owner(None);
    let run = gitlab_ratify_check(&repo, &api, "agent");
    assert_eq!(run.code, 2, "{}{}", run.stdout, run.stderr);
    assert_eq!(run.could_not_check().0, "forge");
    let detail = run.json()["could_not_check"]["detail"].to_string();
    assert!(detail.contains("author of merge request !7"), "{detail}");

    // Without the option the author is not needed, and not asked for.
    let (repo, _) = protected_change(RATIFY, &[("scripts/check_x.py", "print('new')\n")]);
    let api = gitlab_ratified_by_owner(None);
    let run = gitlab_ratify_check(&repo, &api, "agent");
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(!asked_for_the_merge_request(&api));
}

fn asked_for_the_merge_request(api: &FakeForge) -> bool {
    api.requests()
        .iter()
        .any(|(p, _)| p.trim_start_matches('/') == "projects/o%2Fr/merge_requests/7")
}

#[test]
fn a_glob_in_owner_ratified_paths_is_refused() {
    let (repo, event) = protected_change(RATIFY, &[("scripts/check_x.py", "print('new')\n")]);
    let body = "Owner-ratified-paths:\n- scripts/*.py\n- scripts/check_x.py\n";
    let api = gitea_with(serde_json::json!([comment("owner", body, LATER, LATER)]));
    let run = ratify_check(&repo, &event, &api, "Closes #12", "base");
    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    let c = codes(&run, "ratified-paths");
    assert!(
        c.contains(&"ratified-paths/ratification-entry-malformed".to_string())
            && c.contains(&"ratified-paths/protected-path-unratified".to_string()),
        "the glob voids the whole block: {c:?}"
    );
}

#[test]
fn an_edited_owner_comment_does_not_ratify() {
    let (repo, event) = protected_change(RATIFY, &[("scripts/check_x.py", "print('new')\n")]);
    let api = gitea_with(serde_json::json!([comment(
        "owner",
        BLOCK,
        LATER,
        "2099-01-01T00:05:00Z"
    )]));
    let run = ratify_check(&repo, &event, &api, "Closes #12", "base");
    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    assert!(codes(&run, "ratified-paths")
        .contains(&"ratified-paths/ratification-comment-edited".to_string()));
}

#[test]
fn a_ratification_older_than_the_paths_last_change_lapses() {
    let (repo, event) = protected_change(RATIFY, &[("scripts/check_x.py", "print('new')\n")]);
    let old = "2000-01-01T00:00:00Z";
    let api = gitea_with(serde_json::json!([comment("owner", BLOCK, old, old)]));
    let run = ratify_check(&repo, &event, &api, "Closes #12", "base");
    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    assert!(codes(&run, "ratified-paths")
        .contains(&"ratified-paths/ratification-outside-window".to_string()));
}

#[test]
fn a_workflow_edit_fails_even_when_ratified() {
    let (repo, event) = protected_change(
        RATIFY,
        &[(".gitea/workflows/ci.yml", "on: push\njobs: {}\n")],
    );
    let body = "Owner-ratified-paths:\n- .gitea/workflows/ci.yml\n";
    let api = gitea_with(serde_json::json!([comment("owner", body, LATER, LATER)]));
    let run = ratify_check(&repo, &event, &api, "Closes #12", "base");
    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    assert!(codes(&run, "ratified-paths")
        .contains(&"ratified-paths/never-ratifiable-path-changed".to_string()));
}

#[test]
fn the_policy_must_come_from_the_base() {
    let (repo, event) = protected_change(RATIFY, &[("scripts/check_x.py", "print('new')\n")]);
    let api = gitea_with(serde_json::json!([comment("owner", BLOCK, LATER, LATER)]));
    let run = ratify_check(&repo, &event, &api, "Closes #12", "head");
    assert_eq!(run.code, 2, "{}{}", run.stdout, run.stderr);
    assert_eq!(run.could_not_check().0, "configuration");
}

#[test]
fn an_unreachable_forge_is_a_labelled_failure_never_a_pass() {
    let (repo, event) = protected_change(RATIFY, &[("scripts/check_x.py", "print('new')\n")]);
    let api = gitea();
    api.serve(
        "repos/o/r/issues/12",
        serde_json::json!({"number": 12, "state": "open"}),
    );
    api.serve_raw(
        "repos/o/r/issues/12/comments?limit=50&page=1",
        502,
        &[],
        "{}",
    );
    let run = ratify_check(&repo, &event, &api, "Closes #12", "base");
    assert_eq!(run.code, 2, "{}{}", run.stdout, run.stderr);
    assert_eq!(run.could_not_check().0, "forge");
    let detail = run.json()["could_not_check"]["detail"].to_string();
    assert!(detail.contains("forge-unavailable"), "{detail}");
}

#[test]
fn an_unprotected_change_asks_the_forge_nothing() {
    let (repo, event) = protected_change(RATIFY, &[("docs/notes.md", "# Notes\n")]);
    let api = FakeForge::start();
    // The body closes an issue: a gate that looked anything up would ask for it.
    let run = ratify_check(&repo, &event, &api, "Closes #12", "base");
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(api.requests().is_empty(), "{:?}", api.requests());
}

/// The gate refuses a policy that protects nothing: enabled with an empty
/// `protected_paths`, it would report "nothing needs a ratification" for every change.
/// Killed mutant: the `protected_paths.is_empty()` guard in `evaluate_ratified_paths`
/// removed (the run then passes with exit 0).
#[test]
fn ratified_paths_enabled_with_no_protected_paths_is_a_configuration_error() {
    let policy = RATIFY.replace(
        "protected_paths = [\"scripts/check_*.py\", \"discipline.toml\"]",
        "protected_paths = []",
    );
    assert_ne!(policy, RATIFY);
    let (repo, event) = protected_change(&policy, &[("docs/notes.md", "# Notes\n")]);
    let api = FakeForge::start();
    let run = ratify_check(&repo, &event, &api, "Closes #12", "base");
    assert_eq!(run.code, 2, "{}{}", run.stdout, run.stderr);
    assert_eq!(
        run.could_not_check(),
        (
            "configuration".to_string(),
            Some("ratified-paths".to_string())
        )
    );
    let detail = run.json()["could_not_check"]["detail"].to_string();
    assert!(
        detail.contains("`protected_paths` is empty"),
        "{detail}\n{}",
        run.stderr
    );

    // Control: the same change under a policy that protects something passes.
    let (repo, event) = protected_change(RATIFY, &[("docs/notes.md", "# Notes\n")]);
    let run = ratify_check(&repo, &event, &api, "Closes #12", "base");
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
}

/// A login that is both a ratifier and an agent could ratify its own change, so the
/// gate refuses the policy; logins compare without regard to case.
/// Killed mutant: the overlap guard in `evaluate_ratified_paths` removed (exit 0).
#[test]
fn a_login_in_both_ratifiers_and_agent_logins_is_a_configuration_error() {
    let policy = RATIFY.replace(
        "ratifiers = [\"owner\"]",
        "ratifiers = [\"owner\", \"Agent\"]",
    );
    assert_ne!(policy, RATIFY);
    let (repo, event) = protected_change(&policy, &[("docs/notes.md", "# Notes\n")]);
    let api = FakeForge::start();
    let run = ratify_check(&repo, &event, &api, "Closes #12", "base");
    assert_eq!(run.code, 2, "{}{}", run.stdout, run.stderr);
    assert_eq!(
        run.could_not_check(),
        (
            "configuration".to_string(),
            Some("ratified-paths".to_string())
        )
    );
    let detail = run.json()["could_not_check"]["detail"].to_string();
    assert!(
        detail.contains("`Agent` is in both `ratifiers` and `agent_logins`"),
        "{detail}\n{}",
        run.stderr
    );

    // Control: a second ratifier that is not an agent login is accepted.
    let disjoint = RATIFY.replace(
        "ratifiers = [\"owner\"]",
        "ratifiers = [\"owner\", \"second\"]",
    );
    let (repo, event) = protected_change(&disjoint, &[("docs/notes.md", "# Notes\n")]);
    let run = ratify_check(&repo, &event, &api, "Closes #12", "base");
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
}

// ---- review-threads ----------------------------------------------------------------

/// A loopback Gitea answering reviews the way Gitea 1.24.7 did (RUN): thread A on line 1
/// has a reply in a second review, and only its first comment carries `resolver`.
fn gitea_threads(a_resolved: bool, b_resolved: bool) -> FakeForge {
    let api = gitea();
    api.serve_raw(
        "repos/o/r/pulls/7/reviews?limit=50&page=1",
        200,
        &[("X-Total-Count", "2")],
        r#"[{"id":1,"state":"COMMENT"},{"id":2,"state":"COMMENT"}]"#,
    );
    let resolver = |r: bool| if r { r#"{"login":"owner"}"# } else { "null" };
    api.serve_raw(
        "repos/o/r/pulls/7/reviews/1/comments",
        200,
        &[],
        &format!(
            r#"[{{"id":58,"path":"scripts/check_x.py","position":1,"original_position":0,"resolver":{}}},{{"id":59,"path":"scripts/check_x.py","position":3,"original_position":0,"resolver":{}}}]"#,
            resolver(a_resolved),
            resolver(b_resolved)
        ),
    );
    api.serve_raw(
        "repos/o/r/pulls/7/reviews/2/comments",
        200,
        &[],
        r#"[{"id":61,"path":"scripts/check_x.py","position":1,"original_position":0,"resolver":null}]"#,
    );
    api
}

const THREADS: &str = "[gates.review-threads]\nenabled = true\n";

#[test]
fn an_unresolved_review_thread_fails_and_a_resolved_one_with_replies_passes() {
    let (repo, event) = protected_change(THREADS, &[("docs/notes.md", "# Notes\n")]);
    let api = gitea_threads(true, false);
    let run = ratify_check(&repo, &event, &api, "", "base");
    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    let v = run.violations("review-threads");
    assert_eq!(
        v.len(),
        1,
        "thread A is resolved despite its unresolved reply: {v:?}"
    );
    assert_eq!(v[0]["code"], "review-threads/unresolved-review-thread");
    assert!(v[0]["message"].as_str().unwrap().contains("line 3"));

    let ok = ratify_check(&repo, &event, &gitea_threads(true, true), "", "base");
    assert_eq!(ok.code, 0, "{}{}", ok.stdout, ok.stderr);
}

/// `exempt_paths` of `gates.review-threads` leaves a thread on a matching file out of
/// the verdict and out of the examined count; a thread on any other file still counts.
/// Killed mutant: the `exempt.matches(&t.path)` skip in `evaluate_review_threads` removed.
#[test]
fn a_review_thread_on_an_exempt_path_is_not_counted() {
    let exempting = |glob: &str| format!("{THREADS}exempt_paths = [\"{glob}\"]\n");
    // Thread B (line 3 of scripts/check_x.py) is unresolved; its file is exempt.
    let (repo, event) =
        protected_change(&exempting("scripts/**"), &[("docs/notes.md", "# Notes\n")]);
    let run = ratify_check(&repo, &event, &gitea_threads(true, false), "", "base");
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(run.violations("review-threads").is_empty());
    let n = notes(&run, "review-threads");
    assert!(n.contains("0 review thread(s) on pull request #7"), "{n}");

    // Control: a glob that matches another file exempts nothing here.
    let (repo, event) = protected_change(&exempting("docs/**"), &[("docs/notes.md", "# Notes\n")]);
    let run = ratify_check(&repo, &event, &gitea_threads(true, false), "", "base");
    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(
        codes(&run, "review-threads"),
        vec!["review-threads/unresolved-review-thread"]
    );
    let n = notes(&run, "review-threads");
    assert!(
        n.contains("2 review thread(s) on pull request #7, 1 unresolved"),
        "{n}"
    );
}

#[test]
fn review_threads_that_cannot_be_read_are_a_labelled_failure() {
    let (repo, event) = protected_change(THREADS, &[("docs/notes.md", "# Notes\n")]);
    let api = gitea_threads(true, true);
    api.serve_raw("repos/o/r/pulls/7/reviews/2/comments", 503, &[], "{}");
    let run = ratify_check(&repo, &event, &api, "", "base");
    assert_eq!(run.code, 2, "{}{}", run.stdout, run.stderr);
    assert_eq!(run.could_not_check().0, "forge");
}

/// A scheduled Actions run is on the default branch and has no pull request to read: it
/// examines nothing and says so, as a push does. `workflow_dispatch` can run on a pull
/// request's branch, so a missing pull request there is still "could not check".
#[test]
fn review_threads_has_no_pull_request_to_read_on_a_schedule() {
    let repo = pr(THREADS);
    let run = |event: &str| {
        repo.run(
            &["check", "--base", "main", "--format", "json"],
            &[
                ("CI", "true"),
                ("GITHUB_ACTIONS", "true"),
                ("GITHUB_EVENT_NAME", event),
            ],
        )
    };
    let scheduled = run("schedule");
    assert_eq!(
        scheduled.code, 0,
        "{}{}",
        scheduled.stdout, scheduled.stderr
    );
    assert!(
        notes(&scheduled, "review-threads").contains("this run has none; not checked"),
        "{}",
        notes(&scheduled, "review-threads")
    );
    let dispatched = run("workflow_dispatch");
    assert_eq!(dispatched.code, 2, "{}", dispatched.stdout);
    assert!(
        dispatched
            .stderr
            .contains("needs the pull request being checked"),
        "{}",
        dispatched.stderr
    );
}
