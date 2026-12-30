//! Git access. Every function here is three-state: a value, an empty value, or
//! an `Err` meaning "could not determine". Callers never turn the third state
//! into an empty diff — an unresolvable base ref in a shallow CI clone once
//! read as "no changes, PASS".

use anyhow::{anyhow, bail, Context, Result};
use git2::{
    Delta, DiffFindOptions, DiffOptions, Oid, Repository, Tree, TreeWalkMode, TreeWalkResult,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
}

/// One commit of the range under review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitDetail {
    pub sha: String,
    pub author_name: String,
    pub author_email: String,
    pub message: String,
    pub parent_count: usize,
}

impl CommitDetail {
    /// The authorship and message of `commit`, the message read by [`commit_message`].
    pub fn of(commit: &git2::Commit) -> Self {
        let author = commit.author();
        CommitDetail {
            sha: commit.id().to_string(),
            author_name: author.name().unwrap_or("").to_string(),
            author_email: author.email().unwrap_or("").to_string(),
            message: commit_message(commit),
            parent_count: commit.parent_count(),
        }
    }
}

/// One first-parent commit step between merge-base and `HEAD`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirstParentStep {
    pub sha: String,
    pub parent_sha: Option<String>,
    pub changed_paths: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ChangedFile {
    pub path: String,
    /// Path on the base side (differs from `path` for renames).
    pub old_path: String,
    pub kind: ChangeKind,
    /// 1-based line numbers added on the head side.
    pub added_lines: BTreeSet<usize>,
}

impl ChangedFile {
    pub fn is_deleted(&self) -> bool {
        matches!(self.kind, ChangeKind::Deleted)
    }
}

/// One submodule pointer (`gitlink`, mode `0o160000`) change between base and head/index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmoduleDelta {
    pub path: String,
    pub old_oid: Option<String>,
    pub new_oid: Option<String>,
    pub kind: ChangeKind,
}

/// What a hexadecimal object id names ([`GitCtx::lookup_commit`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitLookup {
    /// Exactly one object, a commit: its full id.
    Commit(String),
    /// Exactly one object, of another type (a tree, a blob, a tag object).
    NotACommit,
    /// No object.
    Missing,
    /// An abbreviation more than one object starts with.
    Ambiguous,
}

/// Author and committer of the base commit `discipline replay` builds for each case.
pub const REPLAY_BASE_EMAIL: &str = "replay@discipline.invalid";
/// Message of that base commit.
pub const REPLAY_BASE_MESSAGE: &str = "replay base";

/// A commit's message as every command reads it: bytes that are not UTF-8 become U+FFFD
/// each, so a directive in a message with one such byte is still read. A message is never
/// read as empty because it is not UTF-8.
pub fn commit_message(commit: &git2::Commit) -> String {
    String::from_utf8_lossy(commit.message_bytes()).into_owned()
}

/// The commit a history command (`audit`, `replay`) starts from, with the name it was
/// resolved from: the one `reference` names, or without one the default base branch, or
/// `HEAD` when there is none.
pub fn history_tip(repo: &Repository, reference: Option<&str>) -> Result<(String, git2::Oid)> {
    let reference = match reference {
        Some(r) => r.to_string(),
        None => crate::hook::default_base(repo).unwrap_or_else(|| "HEAD".to_string()),
    };
    let tip = repo
        .revparse_single(&reference)
        .with_context(|| format!("`{reference}` does not resolve"))?
        .peel_to_commit()
        .map_err(|e| anyhow!("`{reference}` is not a commit: {e}"))?
        .id();
    Ok((reference, tip))
}

/// A commit's subject, read the same way as [`commit_message`].
pub fn commit_subject(commit: &git2::Commit) -> String {
    commit
        .summary_bytes()
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default()
}

/// Options for a diff that reads the working tree and never writes `.git/index`. Left
/// unset, libgit2 2.0 refreshes stale index entries during the diff; a check that runs
/// from an agent hook would then rewrite the index under the user's own `git`.
pub(crate) fn read_only_diff_options() -> DiffOptions {
    let mut opts = DiffOptions::new();
    opts.update_index(false);
    opts
}

pub struct GitCtx {
    repo: Repository,
    /// Tree the change is measured against; `None` = empty tree (first commit).
    base: Option<Oid>,
    base_label: String,
    staged: bool,
    /// A number no other `GitCtx` of this process has ([`GitCtx::run_id`]).
    run: u64,
    /// `GitCtx` wraps `libgit2::Repository` and is used on a single thread.
    _not_send: std::marker::PhantomData<*const ()>,
}

/// The next [`GitCtx::run_id`].
static NEXT_RUN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_run() -> u64 {
    NEXT_RUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Detect the target base git ref for diff inspection.
///
/// Precedence:
/// 1. Explicit CLI argument (`--base <ref>`)
/// 2. Explicit CLI argument (`--commit <sha>` -> `<sha>~1`)
/// 3. Explicit CLI argument (`--commit-range <before>..<after>` -> `<before>`)
/// 4. `DISCIPLINE_BASE_REF` environment variable
/// 5. Push event before SHA: `GITHUB_EVENT_BEFORE`, `FORGEJO_EVENT_BEFORE`, `GITEA_EVENT_BEFORE`, `CI_COMMIT_BEFORE_SHA`
///    then the event payload's `before`, read only for a push (the event is named `push`, or
///    nothing names it and the payload holds no `pull_request`)
/// 6. GitLab Merge Request Target Branch: `CI_MERGE_REQUEST_TARGET_BRANCH_NAME` (`origin/<branch>`)
/// 7. GitLab Merge Request Diff Base SHA: `CI_MERGE_REQUEST_DIFF_BASE_SHA`
/// 8. Forgejo Pull Request Base Branch: `FORGEJO_BASE_REF` (`origin/<branch>`)
/// 9. Gitea Pull Request Base Branch: `GITEA_BASE_REF` (`origin/<branch>`)
/// 10. GitHub Pull Request Base Branch: `GITHUB_BASE_REF` (`origin/<branch>`)
/// 11. GitLab Default Branch: `CI_DEFAULT_BRANCH` (`origin/<branch>`)
/// 12. Default fallback: `"origin/main"`
pub fn detect_base_ref(
    explicit_base: Option<&str>,
    commit: Option<&str>,
    commit_range: Option<&str>,
) -> String {
    detect_base_ref_with_env(explicit_base, commit, commit_range, |k| {
        std::env::var(k).ok()
    })
}

/// Whether the environment names the base (steps 4 to 11 of [`detect_base_ref`]): when it
/// does not, a run with no `--base` falls to the literal `origin/main`.
pub fn environment_names_base() -> bool {
    named_base_ref_with_env(None, None, None, |k| std::env::var(k).ok()).is_some()
}

/// The head a `--commit X` or `--commit-range A..B` names: `X`, or `B` (`None` when the
/// range leaves it out, which means the checkout).
pub fn named_head(commit: Option<&str>, commit_range: Option<&str>) -> Option<String> {
    if let Some(c) = commit.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(c.to_string());
    }
    let r = commit_range.map(str::trim).filter(|s| !s.is_empty())?;
    let after = r
        .split_once("...")
        .or_else(|| r.split_once(".."))
        .map(|(_, a)| a.trim())?;
    (!after.is_empty()).then(|| after.to_string())
}

/// The change is read from the working tree, so the head a flag names must be the commit
/// checked out; otherwise the run would judge a different change than the one asked for.
pub fn verify_named_head(name: &str) -> Result<()> {
    let repo = discover_repository(".")?;
    let named = repo
        .revparse_single(name)
        .and_then(|o| o.peel_to_commit())
        .map_err(|e| anyhow!("`{name}` does not resolve to a commit: {}", e.message()))?
        .id();
    let head = repo
        .head()
        .ok()
        .and_then(|h| h.peel_to_commit().ok())
        .map(|c| c.id());
    if head != Some(named) {
        let at = head.map_or("no commit".to_string(), |h| h.to_string()[..10].to_string());
        bail!(
            "`{name}` is {}, but the checkout is at {at}: discipline reads the change from the working tree, so check out `{name}` first (or pass `--base <before>` with it checked out)",
            &named.to_string()[..10]
        );
    }
    Ok(())
}

/// Whether a configuration path names a file in the repository's tree. `--config` outside
/// the repository stays absolute: no side of the change holds it, and git rejects the
/// path, so callers look it up only when this holds.
pub fn config_in_tree(path: &str) -> bool {
    let p = std::path::Path::new(path);
    // `../candidate.toml` stays relative but escapes the repository all the same.
    !p.is_absolute()
        && !p
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
}

pub fn is_push_event_environment() -> bool {
    is_push_event_environment_with_env(|k| std::env::var(k).ok())
}

/// The variables naming the CI event payload, in the one order every consumer uses: the
/// forge-specific variable wins over the GitHub-compatible one a runner also sets.
pub const EVENT_PATH_VARS: [&str; 3] = [
    "FORGEJO_EVENT_PATH",
    "GITEA_EVENT_PATH",
    "GITHUB_EVENT_PATH",
];

/// The CI event payload, from the first of [`EVENT_PATH_VARS`] that is set and non-empty.
/// That variable alone decides; a later one is never tried, so no two consumers read
/// different files. `Ok(None)` is no variable set. A variable that is set but names a
/// file that cannot be read, or that is not JSON, is an error: the CI environment handed
/// the run a payload it cannot use, which is not the same as handing it none.
///
/// The error names the variable and what failed. It carries neither the path nor any of
/// the file's content.
pub fn try_event_payload_with_env<F>(get_env: F) -> Result<Option<serde_json::Value>>
where
    F: Fn(&str) -> Option<String>,
{
    let Some((var, path)) = EVENT_PATH_VARS.iter().find_map(|var| {
        get_env(var)
            .filter(|v| !v.trim().is_empty())
            .map(|v| (*var, v))
    }) else {
        return Ok(None);
    };
    use crate::could_not_check::{tag, Reason};
    let content = std::fs::read_to_string(path).map_err(|e| {
        tag(
            Reason::Configuration,
            anyhow!(
                "`{var}` is set, but the event payload file it names cannot be read ({}); \
                 no other payload variable is tried",
                e.kind()
            ),
        )
    })?;
    let json = serde_json::from_str(&content).map_err(|e| {
        tag(
            Reason::Configuration,
            anyhow!(
                "`{var}` is set, but the event payload file it names is not valid JSON \
                 (line {}, column {}); no other payload variable is tried",
                e.line(),
                e.column()
            ),
        )
    })?;
    Ok(Some(json))
}

/// [`try_event_payload_with_env`] over the process environment. `check` and `baseline`
/// call it before anything reads the payload, so an unusable one stops the run (exit 2).
pub fn try_event_payload() -> Result<Option<serde_json::Value>> {
    try_event_payload_with_env(|k| std::env::var(k).ok())
}

/// The payload for a reader that cannot fail: an unusable file reads as no payload. Sound
/// only after [`try_event_payload`] has passed in the same run.
pub fn event_payload_with_env<F>(get_env: F) -> Option<serde_json::Value>
where
    F: Fn(&str) -> Option<String>,
{
    try_event_payload_with_env(get_env).ok().flatten()
}

pub fn event_payload() -> Option<serde_json::Value> {
    event_payload_with_env(|k| std::env::var(k).ok())
}

/// A push event's `before` as a base ref: all zeros means no previous commit (`HEAD~1`), a
/// hex SHA of at least seven digits is itself, and empty or anything else is `None`.
pub fn normalize_before(before: &str) -> Option<String> {
    let trimmed = before.trim();
    if trimmed.is_empty() {
        None
    } else if trimmed.chars().all(|c| c == '0') {
        Some("HEAD~1".to_string())
    } else if trimmed.len() >= 7 && trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// The variables naming the CI event, one per platform.
const EVENT_NAME_VARS: [&str; 4] = [
    "GITHUB_EVENT_NAME",
    "CI_PIPELINE_SOURCE",
    "FORGEJO_EVENT_NAME",
    "GITEA_EVENT_NAME",
];

/// What the environment names the event as: `Some(true)` when any of [`EVENT_NAME_VARS`]
/// says `push`, `Some(false)` when one names another event and none says `push`, `None`
/// when none is set.
fn named_event_is_push<F>(get_env: &F) -> Option<bool>
where
    F: Fn(&str) -> Option<String>,
{
    let names: Vec<String> = EVENT_NAME_VARS
        .iter()
        .filter_map(|var| get_env(var))
        .collect();
    if names.iter().any(|n| n == "push") {
        Some(true)
    } else if names.iter().any(|n| !n.trim().is_empty()) {
        Some(false)
    } else {
        None
    }
}

/// Whether the run is an Actions `schedule` event (GitHub, Gitea, Forgejo): it runs on the
/// default branch only, so no pull request is behind it. Every event name that is set must
/// say `schedule`, and no base variable may name a pull request's target. A GitLab
/// scheduled pipeline is not one (it can be set on any branch), and neither is
/// `workflow_dispatch`, which can run on a pull request's branch and report on its head.
pub fn is_schedule_event_environment() -> bool {
    is_schedule_event_environment_with_env(|k| std::env::var(k).ok())
}

pub fn is_schedule_event_environment_with_env<F>(get_env: F) -> bool
where
    F: Fn(&str) -> Option<String>,
{
    let set = |var: &str| get_env(var).filter(|v| !v.trim().is_empty());
    let names: Vec<(&str, String)> = EVENT_NAME_VARS
        .iter()
        .filter_map(|var| set(var).map(|v| (*var, v)))
        .collect();
    !names.is_empty()
        && names
            .iter()
            .all(|(var, name)| *var != "CI_PIPELINE_SOURCE" && name == "schedule")
        && ["GITHUB_BASE_REF", "GITEA_BASE_REF", "FORGEJO_BASE_REF"]
            .iter()
            .all(|var| set(var).is_none())
}

/// The payload's `before` when it is a push's: the one reading both the push test and the
/// base share. `before` alone does not make a push: a pull request event carries it too
/// (GitHub's `synchronize` puts the previous head there), and taking it as the base would
/// examine the latest push only instead of the pull request. So it counts when the
/// environment names the event `push`; or when nothing names the event and the payload
/// holds no `pull_request`. An event named anything else is never a push by its payload.
fn push_before_from_payload<F>(get_env: &F) -> Option<String>
where
    F: Fn(&str) -> Option<String>,
{
    let named_push = named_event_is_push(get_env);
    if named_push == Some(false) {
        return None;
    }
    let payload = event_payload_with_env(get_env)?;
    if named_push.is_none() && payload.get("pull_request").is_some_and(|p| !p.is_null()) {
        return None;
    }
    payload
        .get("before")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

pub fn is_push_event_environment_with_env<F>(get_env: F) -> bool
where
    F: Fn(&str) -> Option<String>,
{
    if named_event_is_push(&get_env) == Some(true) {
        return true;
    }
    for var in &[
        "GITHUB_EVENT_BEFORE",
        "FORGEJO_EVENT_BEFORE",
        "GITEA_EVENT_BEFORE",
        "CI_COMMIT_BEFORE_SHA",
    ] {
        if let Some(before) = get_env(var) {
            let trimmed = before.trim();
            if !trimmed.is_empty() {
                return true;
            }
        }
    }
    push_before_from_payload(&get_env).is_some()
}

pub fn detect_base_ref_with_env<F>(
    explicit_base: Option<&str>,
    commit: Option<&str>,
    commit_range: Option<&str>,
    get_env: F,
) -> String
where
    F: Fn(&str) -> Option<String>,
{
    named_base_ref_with_env(explicit_base, commit, commit_range, get_env)
        .unwrap_or_else(|| "origin/main".to_string())
}

/// The base an argument or the environment names: every step of [`detect_base_ref`] but
/// the last. `None` when nothing names one.
pub fn named_base_ref_with_env<F>(
    explicit_base: Option<&str>,
    commit: Option<&str>,
    commit_range: Option<&str>,
    get_env: F,
) -> Option<String>
where
    F: Fn(&str) -> Option<String>,
{
    if let Some(b) = explicit_base.filter(|s| !s.trim().is_empty()) {
        return Some(b.to_string());
    }
    if let Some(c) = commit.filter(|s| !s.trim().is_empty()) {
        let trimmed = c.trim();
        return Some(format!("{trimmed}~1"));
    }
    if let Some(r) = commit_range.filter(|s| !s.trim().is_empty()) {
        let trimmed = r.trim();
        if let Some((before, _)) = trimmed.split_once("...") {
            if !before.is_empty() {
                return Some(before.to_string());
            }
        } else if let Some((before, _)) = trimmed.split_once("..") {
            if !before.is_empty() {
                return Some(before.to_string());
            }
        } else {
            return Some(trimmed.to_string());
        }
    }
    if let Some(b) = get_env("DISCIPLINE_BASE_REF") {
        if !b.trim().is_empty() {
            return Some(b.trim().to_string());
        }
    }

    // Push event detection (GitHub Actions, Forgejo, Gitea, GitLab CI)
    if is_push_event_environment_with_env(&get_env) {
        for var in &[
            "GITHUB_EVENT_BEFORE",
            "FORGEJO_EVENT_BEFORE",
            "GITEA_EVENT_BEFORE",
            "CI_COMMIT_BEFORE_SHA",
        ] {
            if let Some(base) = get_env(var).and_then(|b| normalize_before(&b)) {
                return Some(base);
            }
        }
        if let Some(base) = push_before_from_payload(&get_env).and_then(|b| normalize_before(&b)) {
            return Some(base);
        }
        return Some("HEAD~1".to_string());
    }

    if let Some(target_branch) = get_env("CI_MERGE_REQUEST_TARGET_BRANCH_NAME") {
        if !target_branch.trim().is_empty() {
            let trimmed = target_branch.trim();
            if trimmed.starts_with("origin/") {
                return Some(trimmed.to_string());
            } else {
                return Some(format!("origin/{}", trimmed));
            }
        }
    }
    if let Some(diff_base) = get_env("CI_MERGE_REQUEST_DIFF_BASE_SHA") {
        if !diff_base.trim().is_empty() {
            return Some(diff_base.trim().to_string());
        }
    }
    for var in &["FORGEJO_BASE_REF", "GITEA_BASE_REF", "GITHUB_BASE_REF"] {
        if let Some(base_branch) = get_env(var) {
            if !base_branch.trim().is_empty() {
                let trimmed = base_branch.trim();
                if trimmed.starts_with("origin/") {
                    return Some(trimmed.to_string());
                } else {
                    return Some(format!("origin/{}", trimmed));
                }
            }
        }
    }
    if let Some(default_branch) = get_env("CI_DEFAULT_BRANCH") {
        if !default_branch.trim().is_empty() {
            let trimmed = default_branch.trim();
            if trimmed.starts_with("origin/") {
                return Some(trimmed.to_string());
            } else {
                return Some(format!("origin/{}", trimmed));
            }
        }
    }
    None
}

/// Discovers a git repository starting from the given path.
///
/// If `DISCIPLINE_TRUST_WORKSPACE` is set to `"1"` or `"true"`, libgit2's owner validation
/// is disabled to support containerized CI environments (such as Docker, Gitea, Forgejo, or
/// Kubernetes) where mounted workspaces are owned by a different UID than the container's
/// unprivileged user (UID 10001).
///
/// Formats a repository discovery error, providing ownership-specific diagnostics
/// and actionable remediations when libgit2 owner validation fails (`code=Owner (-36)`).
pub fn format_discover_error(err: &git2::Error, path: &std::path::Path) -> anyhow::Error {
    let is_owner_error = err.code() == git2::ErrorCode::Owner
        || err.raw_code() == -36
        || err.message().contains("not owned by current user");
    if is_owner_error {
        anyhow::anyhow!(
            "repository at '{}' is not owned by current user (libgit2 owner validation rejected access; code=Owner (-36)).\n\
            To resolve this:\n\
              1. Add the path to git's safe directory: git config --global --add safe.directory '{}' (or '*' in ephemeral environments).\n\
              2. Or run the container matching the host UID/GID: --user \"$(id -u):$(id -g)\".\n\
              3. Or opt in to trust the workspace: --trust-workspace (or pass DISCIPLINE_TRUST_WORKSPACE=1).",
            path.display(),
            path.display()
        )
    } else {
        anyhow::anyhow!("{err}").context(
            "not inside a git repository: discipline measures a change, so it needs git history",
        )
    }
}

/// For a reader that cannot return `Result` (a closure handed to a parser or to the
/// baseline code): keeps every read error instead of dropping it, so the caller ends with
/// `finish()?` and the gate is "could not run", not a pass over a missing file. The first
/// [`ReadRecorder::MAX_KEPT`] distinct errors are kept whole and the rest are counted.
///
/// `ReadRecorder` uses interior mutability (`RefCell`) and is single-threaded (`!Sync`).
#[derive(Default)]
#[must_use = "a recorder that is never `finish()`ed drops the read errors it kept"]
pub struct ReadRecorder {
    failed: std::cell::RefCell<FailedReads>,
    _not_sync: std::marker::PhantomData<*const ()>,
}

#[derive(Default)]
struct FailedReads {
    /// The first distinct errors, in the order they happened.
    kept: Vec<anyhow::Error>,
    /// What each kept error prints, to tell a repeated read from another failure.
    shown: Vec<String>,
    /// Distinct errors past [`ReadRecorder::MAX_KEPT`].
    more: usize,
}

impl ReadRecorder {
    /// How many distinct read errors are kept whole; later ones are counted.
    pub const MAX_KEPT: usize = 5;

    pub fn new() -> Self {
        Self::default()
    }

    /// Passes a successful read through (`None` for an absent file) and keeps a failed one.
    pub fn keep(&self, read: Result<Option<String>>) -> Option<String> {
        match read {
            Ok(content) => content,
            Err(e) => {
                let mut failed = self.failed.borrow_mut();
                let shown = format!("{e:#}");
                // The same file read twice fails twice with one error.
                if !failed.shown.contains(&shown) {
                    if failed.kept.len() < Self::MAX_KEPT {
                        failed.kept.push(e);
                        failed.shown.push(shown);
                    } else {
                        failed.more += 1;
                    }
                }
                None
            }
        }
    }

    pub fn head<'a>(&'a self, git: &'a GitCtx) -> impl Fn(&str) -> Option<String> + 'a {
        move |p| self.keep(git.head_content(p))
    }

    pub fn base<'a>(&'a self, git: &'a GitCtx) -> impl Fn(&str) -> Option<String> + 'a {
        move |p| self.keep(git.base_content(p))
    }

    /// The read errors seen, if any, as one error: the first one, which keeps its reason,
    /// under a line that lists the others and counts those past [`Self::MAX_KEPT`].
    pub fn finish(&self) -> Result<()> {
        let failed = std::mem::take(&mut *self.failed.borrow_mut());
        let mut kept = failed.kept.into_iter();
        let Some(first) = kept.next() else {
            return Ok(());
        };
        let others: Vec<String> = failed.shown.into_iter().skip(1).collect();
        if others.is_empty() {
            return Err(first);
        }
        let uncounted = match failed.more {
            0 => String::new(),
            n => format!(", and {n} more not listed"),
        };
        Err(first.context(format!(
            "{} reads failed; the others: {}{uncounted}; the first",
            1 + others.len() + failed.more,
            others.join("; ")
        )))
    }
}

/// `Ok(None)` when the filesystem says there is nothing at the path (no such entry, or a
/// parent that is not a directory); any other error stays an error.
fn absent_or<T>(looked: std::io::Result<T>) -> std::io::Result<Option<T>> {
    use std::io::ErrorKind;
    match looked {
        Ok(v) => Ok(Some(v)),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        Err(e) => Err(e),
    }
}

/// What is at `path` in the working tree, following a symlink: `None` when nothing is
/// there, and for a symlink whose target cannot be reached (dangling or looping), which
/// names no file. A path that cannot be looked at (a parent directory that cannot be
/// searched, an I/O error) is an error: `Path::exists` and `is_file` answer `false` for
/// that too, which reads a failed look as an absent file.
fn worktree_metadata(path: &std::path::Path) -> std::io::Result<Option<std::fs::Metadata>> {
    let Some(link) = absent_or(std::fs::symlink_metadata(path))? else {
        return Ok(None);
    };
    if link.file_type().is_symlink() {
        return Ok(std::fs::metadata(path).ok());
    }
    Ok(Some(link))
}

/// What `HEAD`'s committed tree holds at a path ([`GitCtx::head_commit_entry`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadEntry {
    /// A regular file (executable or not).
    File,
    /// Something that is not a regular file, named for a message.
    Other(&'static str),
    Missing,
}

/// Whether the lines a commit's diff to a path adds make it a qualifying commit
/// ([`GitCtx::newest_first_parent_change`]).
pub type AddedLinesJudge<'a> = dyn Fn(&[String]) -> bool + 'a;

/// The newest qualifying change to a path ([`GitCtx::newest_first_parent_change`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathHistory {
    /// The newest qualifying commit and its committer time.
    Found { commit: String, time: i64 },
    /// The whole history was read and no commit qualifies.
    NeverChanged,
    /// The history ends at commit `at` (a shallow boundary, or a parent not in the object
    /// database) before a qualifying commit was found.
    Truncated { at: String },
}

/// The id of the entry at `path` in `tree`; `None` when the tree has no such entry. A tree
/// object that cannot be read on the way is an error, not an absent entry.
fn tree_entry_id(tree: &Tree<'_>, path: &str) -> Result<Option<Oid>> {
    match tree.get_path(std::path::Path::new(path.trim_matches('/'))) {
        Ok(entry) => Ok(Some(entry.id())),
        Err(e) if e.code() == git2::ErrorCode::NotFound && e.class() == git2::ErrorClass::Tree => {
            Ok(None)
        }
        Err(e) => {
            Err(anyhow::Error::from(e).context(format!("failed to look up `{path}` in a tree")))
        }
    }
}

pub fn discover_repository(path: impl AsRef<std::path::Path>) -> Result<Repository> {
    let trust_workspace = std::env::var("DISCIPLINE_TRUST_WORKSPACE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);

    if trust_workspace {
        // SAFETY: Disabling owner validation in libgit2 is safe during single-threaded
        // repository discovery and allows volume-mounted repositories across differing
        // UIDs in containerized CI environments (such as Docker, Gitea, Forgejo, or Kubernetes)
        // when explicitly opted-in via DISCIPLINE_TRUST_WORKSPACE.
        unsafe {
            let _ = git2::opts::set_verify_owner_validation(false);
        }
    }

    let configured = user_configured_worktree();
    match Repository::discover(path.as_ref()) {
        Ok(repo) => {
            // The setting applies to every repository the user opens. When it names a
            // directory this path is not in, the files read would be another tree's.
            if let Some(worktree) = &configured {
                let inside = match (repo.workdir(), path.as_ref().canonicalize()) {
                    (Some(workdir), Ok(here)) => workdir
                        .canonicalize()
                        .is_ok_and(|workdir| here.starts_with(workdir)),
                    _ => false,
                };
                if !inside {
                    bail!(
                        "git's user configuration sets `core.worktree` to a directory (`{}`) that is not the directory this repository is in, so its files cannot be read as the change; unset it (`git config --global --unset core.worktree`) or set it only in the repository it belongs to",
                        last_component(worktree)
                    );
                }
            }
            Ok(repo)
        }
        Err(err) => match configured.filter(|worktree| !worktree.exists()) {
            // The library's error names the whole path, which can be a home directory.
            Some(worktree) => Err(anyhow!(
                "git's user configuration sets `core.worktree` to a directory (`{}`) that does not exist, so no repository can be opened; unset it (`git config --global --unset core.worktree`) or set it only in the repository it belongs to",
                last_component(&worktree)
            )),
            None => Err(format_discover_error(&err, path.as_ref())),
        },
    }
}

/// `core.worktree` as the configuration outside any repository sets it (the user's, the
/// XDG and the system files): there it applies to every repository opened. `None` when
/// it is not set there, which is the usual case.
fn user_configured_worktree() -> Option<std::path::PathBuf> {
    git2::Config::open_default()
        .ok()?
        .get_path("core.worktree")
        .ok()
}

/// The last component of `path`, for a message: the directories above it can be a home
/// directory.
fn last_component(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "(unnamed)".to_string())
}

/// Maximum size in bytes of a single repository source blob or working-tree file read into
/// memory (32 MiB). Files above this bound fail closed rather than exhausting memory.
pub const MAX_SOURCE_FILE_BYTES: u64 = 32 * 1024 * 1024;

impl GitCtx {
    /// `staged = true` inspects the index against `HEAD` (pre-commit hook).
    /// Otherwise the working tree is measured against the merge base of
    /// `base_ref` and `HEAD`.
    /// Open the repository with the **empty tree** as the comparison base, so
    /// every tracked file reads as added.
    ///
    /// This is the population a brownfield adopter needs: the findings that
    /// already exist, rather than the findings a change introduced. On a clean
    /// branch the ordinary base is `HEAD`, the diff is empty, and diff-scoped
    /// gates legitimately report nothing — which leaves a consumer with no way
    /// to grandfather existing debt.
    ///
    /// Not a checking mode: a gate run this way reports the whole repository,
    /// so it is used by `discipline baseline --whole-tree` only.
    pub fn open_whole_tree() -> Result<Self> {
        let repo = discover_repository(".")?;
        if repo.is_bare() {
            bail!("bare repositories are not supported");
        }
        if repo
            .head()
            .ok()
            .and_then(|h| h.peel_to_commit().ok())
            .is_none()
        {
            bail!("repository has no commits; nothing to baseline");
        }
        Ok(Self {
            repo,
            base: None,
            base_label: "empty tree (whole-tree baseline)".to_string(),
            staged: false,
            run: next_run(),
            _not_send: std::marker::PhantomData,
        })
    }

    pub fn open(base_ref: &str, staged: bool) -> Result<Self> {
        let repo = discover_repository(".")?;
        if repo.is_bare() {
            bail!("bare repositories are not supported");
        }

        let head: Option<Oid> = repo
            .head()
            .ok()
            .and_then(|h| h.peel_to_commit().ok())
            .map(|c| c.id());
        let (base, base_label) = if staged {
            match head {
                Some(id) => (Some(id), "HEAD (staged changes)".to_string()),
                None => (None, "empty tree (first commit)".to_string()),
            }
        } else {
            let head = head.ok_or_else(|| {
                anyhow!("repository has no commits; check the first commit with `discipline check --staged`")
            })?;
            let mut candidates = vec![base_ref.to_string()];
            if let Some(stripped) = base_ref.strip_prefix("origin/") {
                candidates.push(stripped.to_string());
            } else {
                candidates.push(format!("origin/{base_ref}"));
            }
            // The candidates after these two are guesses at the default branch. A guess that
            // already holds HEAD compares the change with itself: `origin/HEAD` is the change's
            // own branch after `git clone --branch <change>`, an empty diff every gate passes.
            let named = candidates.len();
            let holds_head = |i: usize, commit: Oid| {
                i >= named && repo.merge_base(commit, head).is_ok_and(|m| m == head)
            };
            if base_ref == "origin/main" || base_ref == "main" {
                for fallback in &[
                    "refs/remotes/origin/HEAD",
                    "origin/master",
                    "master",
                    "origin/trunk",
                    "trunk",
                ] {
                    if !candidates.contains(&fallback.to_string()) {
                        candidates.push(fallback.to_string());
                    }
                }
            }
            let resolve_base = |candidates: &[String]| -> Option<(String, Oid, Oid)> {
                for (i, name) in candidates.iter().enumerate() {
                    if let Ok(obj) = repo.revparse_single(name) {
                        if let Ok(commit) = obj.peel_to_commit() {
                            let base_commit = commit.id();
                            if holds_head(i, base_commit) {
                                continue;
                            }
                            if let Ok(merge_base) = repo.merge_base(base_commit, head) {
                                return Some((name.clone(), base_commit, merge_base));
                            }
                        }
                    }
                }
                None
            };

            let (resolved_name, _base_commit, merge_base) = match resolve_base(&candidates) {
                Some(triple) => triple,
                None => {
                    let fetch_errors = deepen_git_history(&candidates, base_ref, &repo);
                    let fetch_detail = if fetch_errors.is_empty() {
                        String::new()
                    } else {
                        format!("\ngit fetch diagnostics:\n  {}", fetch_errors.join("\n  "))
                    };
                    let (found_name, base_commit) = candidates
                        .iter()
                        .enumerate()
                        .find_map(|(i, name)| {
                            let c = repo.revparse_single(name).ok()?.peel_to_commit().ok()?.id();
                            (!holds_head(i, c)).then(|| (name.clone(), c))
                        })
                        .ok_or_else(|| {
                            anyhow!(
                                "base ref `{base_ref}` does not resolve. If working locally on a non-main branch, pass `--base <branch>` (e.g. `--base master` or `--base HEAD~1`). In CI, check out with \
                                 `fetch-depth: 0` or fetch the base branch first. Refusing to \
                                 treat an unknown base as an empty diff.{fetch_detail}"
                            )
                        })?;
                    let merge_base = repo.merge_base(base_commit, head).map_err(|e| {
                        anyhow!(
                            "no merge base between `{base_ref}` and HEAD ({e}); the clone is \
                             probably shallow — fetch full history.{fetch_detail}"
                        )
                    })?;
                    (found_name, base_commit, merge_base)
                }
            };
            let label_prefix = if resolved_name == base_ref {
                base_ref.to_string()
            } else {
                format!("{base_ref} ({resolved_name})")
            };
            (
                Some(merge_base),
                format!("{label_prefix} (merge base {:.10})", merge_base.to_string()),
            )
        };

        Ok(Self {
            repo,
            base,
            base_label,
            staged,
            run: next_run(),
            _not_send: std::marker::PhantomData,
        })
    }

    /// A whole-tree run diffs against the empty tree: every file is "added". A gate whose
    /// rule describes a change has nothing to describe there.
    pub fn is_whole_tree(&self) -> bool {
        self.base.is_none() && !self.staged
    }

    pub fn base_label(&self) -> &str {
        &self.base_label
    }

    pub fn has_base(&self) -> bool {
        self.base.is_some()
    }

    pub fn root(&self) -> &std::path::Path {
        self.repo
            .workdir()
            .expect("repo is not bare, validated in open()")
    }

    fn base_tree(&self) -> Result<Option<Tree<'_>>> {
        match self.base {
            Some(oid) => Ok(Some(self.repo.find_commit(oid)?.tree()?)),
            None => Ok(None),
        }
    }

    /// An opened repository over `repo`, measured against `base`, for a unit test that
    /// needs one outside this module.
    #[cfg(test)]
    pub(crate) fn for_test(repo: Repository, base: Option<Oid>) -> Self {
        Self {
            repo,
            base,
            base_label: "base".to_string(),
            staged: false,
            run: next_run(),
            _not_send: std::marker::PhantomData,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test_staged(repo: Repository, base: Option<Oid>) -> Self {
        Self {
            repo,
            base,
            base_label: "base".to_string(),
            staged: true,
            run: next_run(),
            _not_send: std::marker::PhantomData,
        }
    }

    /// A number that names this opened repository among all those of the process. One
    /// run opens one, and neither side of the change moves while it runs, so what was
    /// read from the head side for this number holds for the rest of the run.
    pub fn run_id(&self) -> u64 {
        self.run
    }

    /// The object id of the base side's tree, which names its whole content. `None`
    /// when the base is the empty tree.
    pub fn base_tree_id(&self) -> Result<Option<String>> {
        Ok(self.base_tree()?.map(|tree| tree.id().to_string()))
    }

    /// Submodule pointers (gitlinks) the change adds, moves, bumps or removes. They are
    /// left out of [`GitCtx::changed_files`]: no gate can read a submodule's content.
    pub fn changed_submodules(&self) -> Result<Vec<String>> {
        Ok(self
            .changed_submodule_deltas()?
            .into_iter()
            .map(|d| d.path)
            .collect())
    }

    /// Structured submodule pointer (`gitlink`, mode `0o160000`) deltas between base and head/index.
    pub fn changed_submodule_deltas(&self) -> Result<Vec<SubmoduleDelta>> {
        let tree = self.base_tree()?;
        let mut opts = read_only_diff_options();
        opts.context_lines(0);
        let diff = if self.staged {
            self.repo
                .diff_tree_to_index(tree.as_ref(), None, Some(&mut opts))?
        } else {
            self.repo
                .diff_tree_to_workdir_with_index(tree.as_ref(), Some(&mut opts))?
        };
        let mut by_path: BTreeMap<String, SubmoduleDelta> = BTreeMap::new();
        for delta in diff.deltas() {
            let old_is_sub = delta.old_file().mode() == git2::FileMode::Commit;
            let new_is_sub = delta.new_file().mode() == git2::FileMode::Commit;
            if !old_is_sub && !new_is_sub {
                continue;
            }
            let path = delta
                .new_file()
                .path()
                .or_else(|| delta.old_file().path())
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            if path.is_empty() {
                continue;
            }
            let old_oid = (old_is_sub && !delta.old_file().id().is_zero())
                .then(|| delta.old_file().id().to_string());
            let new_oid = (new_is_sub && !delta.new_file().id().is_zero())
                .then(|| delta.new_file().id().to_string());
            let kind = match (old_oid.is_some(), new_oid.is_some()) {
                (false, true) => ChangeKind::Added,
                (true, false) => ChangeKind::Deleted,
                _ => ChangeKind::Modified,
            };
            by_path.insert(
                path.clone(),
                SubmoduleDelta {
                    path,
                    old_oid,
                    new_oid,
                    kind,
                },
            );
        }
        Ok(by_path.into_values().collect())
    }

    pub fn changed_files(&self) -> Result<Vec<ChangedFile>> {
        self.changed_files_with(false)
    }

    /// [`GitCtx::changed_files`] with symlinks added, changed or removed included (each
    /// as its own path, not its target). For a gate that judges where a change lands,
    /// such as `scope-confinement`: a link added under a forbidden directory changes that
    /// directory. Gates that read file content keep using `changed_files`.
    pub fn changed_files_including_symlinks(&self) -> Result<Vec<ChangedFile>> {
        self.changed_files_with(true)
    }

    fn changed_files_with(&self, include_symlinks: bool) -> Result<Vec<ChangedFile>> {
        crate::timings::count(crate::timings::Counter::ChangedFiles);
        let tree = self.base_tree()?;
        let mut opts = read_only_diff_options();
        opts.context_lines(0);
        opts.force_text(true);
        let mut diff = if self.staged {
            self.repo
                .diff_tree_to_index(tree.as_ref(), None, Some(&mut opts))?
        } else {
            self.repo
                .diff_tree_to_workdir_with_index(tree.as_ref(), Some(&mut opts))?
        };
        // Without rename detection a moved test file reads as a deletion.
        diff.find_similar(Some(DiffFindOptions::new().renames(true)))?;

        let mut files: BTreeMap<String, ChangedFile> = BTreeMap::new();
        for delta in diff.deltas() {
            // A gitlink (mode 160000, a submodule pointer) is a directory on
            // disk, not a file. Enumerating it hands every file-reading gate a
            // path that fails with "Is a directory", aborting the whole run, so
            // any change bumping a submodule pointer turned the gate red.
            if delta.new_file().mode() == git2::FileMode::Commit
                || delta.old_file().mode() == git2::FileMode::Commit
            {
                continue;
            }
            // A symlink (`CLAUDE.md -> AGENTS.md`) is its target, which is enumerated on
            // its own; `tracked_files` skips symlinks for the same reason.
            if !include_symlinks
                && (delta.new_file().mode() == git2::FileMode::Link
                    || delta.old_file().mode() == git2::FileMode::Link)
            {
                continue;
            }
            let kind = match delta.status() {
                Delta::Added | Delta::Untracked | Delta::Copied => ChangeKind::Added,
                Delta::Modified | Delta::Typechange => ChangeKind::Modified,
                Delta::Deleted => ChangeKind::Deleted,
                Delta::Renamed => ChangeKind::Renamed,
                _ => continue,
            };
            let path_of =
                |f: git2::DiffFile| f.path().map(|p| p.to_string_lossy().replace('\\', "/"));
            let new_path = path_of(delta.new_file());
            let old_path = path_of(delta.old_file());
            let path = match kind {
                ChangeKind::Deleted => old_path.clone(),
                _ => new_path.clone(),
            }
            .ok_or_else(|| anyhow!("diff delta without a path"))?;
            files.insert(
                path.clone(),
                ChangedFile {
                    old_path: old_path.unwrap_or_else(|| path.clone()),
                    path,
                    kind,
                    added_lines: BTreeSet::new(),
                },
            );
        }

        diff.foreach(
            &mut |_, _| true,
            None,
            None,
            Some(&mut |delta, _hunk, line| {
                if line.origin() == '+' {
                    if let (Some(p), Some(n)) = (delta.new_file().path(), line.new_lineno()) {
                        let key = p.to_string_lossy().replace('\\', "/");
                        if let Some(f) = files.get_mut(&key) {
                            f.added_lines.insert(n as usize);
                        }
                    }
                }
                true
            }),
        )?;

        Ok(files.into_values().collect())
    }

    /// The change as a unified diff, in the form `git diff` prints it: the sides
    /// [`GitCtx::changed_files`] compares (the index against the base under `--staged`,
    /// else the working tree and index against the base), renames detected, three lines of
    /// context and the `a/` and `b/` path prefixes. A binary file is the one line `Binary
    /// files ... differ`. Empty when nothing changed.
    pub fn patch(&self) -> Result<Vec<u8>> {
        let tree = self.base_tree()?;
        let mut diff = if self.staged {
            self.repo.diff_tree_to_index(tree.as_ref(), None, None)?
        } else {
            self.repo.diff_tree_to_workdir_with_index(
                tree.as_ref(),
                Some(&mut read_only_diff_options()),
            )?
        };
        diff.find_similar(Some(DiffFindOptions::new().renames(true)))?;
        let mut out = Vec::new();
        diff.print(git2::DiffFormat::Patch, |_, _, line| {
            // The content of a context, added or removed line comes without its marker.
            if matches!(line.origin(), ' ' | '+' | '-') {
                out.push(line.origin() as u8);
            }
            out.extend_from_slice(line.content());
            true
        })?;
        Ok(out)
    }

    pub fn normalize_repo_path<'a>(&self, path: &'a str) -> &'a str {
        let p = path.trim_start_matches("./");
        if let Some(root_str) = self.root().to_str() {
            let root_clean = root_str.trim_end_matches('/');
            if let Some(stripped) = p.strip_prefix(root_clean) {
                return stripped.trim_start_matches('/');
            }
        }
        p
    }

    /// Raw bytes of `path` on the base side; `None` when it did not exist there.
    pub fn base_bytes(&self, path: &str) -> Result<Option<Vec<u8>>> {
        let Some(tree) = self.base_tree()? else {
            return Ok(None);
        };
        let rel_path = self.normalize_repo_path(path);
        match tree.get_path(std::path::Path::new(rel_path)) {
            // A directory or a gitlink (submodule) is not a file here, the same as an
            // absent path; only a blob that cannot be read is an error.
            Ok(entry) if entry.kind() != Some(git2::ObjectType::Blob) => Ok(None),
            Ok(entry) => {
                let blob = self.repo.find_blob(entry.id())?;
                if blob.size() as u64 > MAX_SOURCE_FILE_BYTES {
                    bail!(
                        "`{path}` on the base side is {} bytes, exceeding MAX_SOURCE_FILE_BYTES ({} bytes)",
                        blob.size(),
                        MAX_SOURCE_FILE_BYTES
                    );
                }
                Ok(Some(blob.content().to_vec()))
            }
            Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// The object id of `path` on the base side, when it is a file there whose object
    /// the repository holds; `None` otherwise. It names the bytes [`Self::base_bytes`]
    /// reads, without reading them.
    pub fn base_blob_id(&self, path: &str) -> Result<Option<Oid>> {
        let Some(tree) = self.base_tree()? else {
            return Ok(None);
        };
        let rel_path = self.normalize_repo_path(path);
        match tree.get_path(std::path::Path::new(rel_path)) {
            Ok(entry) if entry.kind() != Some(git2::ObjectType::Blob) => Ok(None),
            Ok(entry) => Ok(self.repo.odb()?.exists(entry.id()).then(|| entry.id())),
            Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Content of `path` on the base side; `None` when it did not exist there or is binary.
    pub fn base_content(&self, path: &str) -> Result<Option<String>> {
        let Some(bytes) = self
            .base_bytes(path)
            .with_context(|| format!("failed to read `{path}` on the base side"))?
        else {
            return Ok(None);
        };
        if is_binary_file(path, &bytes) {
            return Ok(None);
        }
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
    }

    /// Raw bytes of `path` at `commit_hex`; `None` when commit or path does not exist.
    pub fn commit_bytes(&self, commit_hex: &str, path: &str) -> Result<Option<Vec<u8>>> {
        let obj = match self.repo.find_object_by_prefix(commit_hex, None) {
            Ok(obj) => obj,
            Err(e) if e.code() == git2::ErrorCode::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let Ok(commit) = obj.peel_to_commit() else {
            return Ok(None);
        };
        let tree = commit.tree()?;
        let rel_path = self.normalize_repo_path(path);
        match tree.get_path(std::path::Path::new(rel_path)) {
            Ok(entry) if entry.kind() != Some(git2::ObjectType::Blob) => Ok(None),
            Ok(entry) => {
                let blob = self.repo.find_blob(entry.id())?;
                if blob.size() as u64 > MAX_SOURCE_FILE_BYTES {
                    bail!(
                        "`{path}` at commit `{commit_hex}` is {} bytes, exceeding MAX_SOURCE_FILE_BYTES ({} bytes)",
                        blob.size(),
                        MAX_SOURCE_FILE_BYTES
                    );
                }
                Ok(Some(blob.content().to_vec()))
            }
            Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Content of `path` at `commit_hex`; `None` when commit or path does not exist, or is binary.
    pub fn commit_content(&self, commit_hex: &str, path: &str) -> Result<Option<String>> {
        let Some(bytes) = self
            .commit_bytes(commit_hex, path)
            .with_context(|| format!("failed to read `{path}` at commit `{commit_hex}`"))?
        else {
            return Ok(None);
        };
        if is_binary_file(path, &bytes) {
            return Ok(None);
        }
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
    }

    /// Raw bytes of `path` on the head side (index when staged, else worktree).
    pub fn head_bytes(&self, path: &str) -> Result<Option<Vec<u8>>> {
        let rel_path = self.normalize_repo_path(path);
        validate_repo_relative_path(rel_path, path)?;
        if self.staged {
            let index = self.repo.index()?;
            let Some(entry) = index.get_path(std::path::Path::new(rel_path), 0) else {
                return Ok(None);
            };
            // A gitlink (submodule pointer) is not a file.
            if entry.mode == 0o160000 {
                return Ok(None);
            }
            let blob = self.repo.find_blob(entry.id)?;
            if blob.size() as u64 > MAX_SOURCE_FILE_BYTES {
                bail!(
                    "`{path}` in index is {} bytes, exceeding MAX_SOURCE_FILE_BYTES ({} bytes)",
                    blob.size(),
                    MAX_SOURCE_FILE_BYTES
                );
            }
            Ok(Some(blob.content().to_vec()))
        } else {
            let root = self
                .repo
                .workdir()
                .ok_or_else(|| anyhow!("repository has no working tree"))?;
            read_verified_worktree_bytes(root, rel_path, path, || {})
        }
    }

    /// Content of `path` on the head side (index when staged, else worktree).
    /// `None` for binary content (executable, image, archive, or known binary format).
    pub fn head_content(&self, path: &str) -> Result<Option<String>> {
        let Some(bytes) = self
            .head_bytes(path)
            .with_context(|| format!("failed to read `{path}` on the head side"))?
        else {
            return Ok(None);
        };
        if is_binary_file(path, &bytes) {
            return Ok(None);
        }
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
    }

    /// Tracked regular files. Symlinks are skipped so `CLAUDE.md -> AGENTS.md`
    /// is not scanned (and reported) twice.
    pub fn tracked_files(&self) -> Result<Vec<String>> {
        crate::timings::count(crate::timings::Counter::TrackedFiles);
        const MODE_SYMLINK: u32 = 0o120000;
        const MODE_GITLINK: u32 = 0o160000;
        let index = self.repo.index()?;
        let root = self.repo.workdir().map(|p| p.to_path_buf());
        let mut out = Vec::new();
        for entry in index.iter() {
            if entry.mode == MODE_SYMLINK || entry.mode == MODE_GITLINK {
                continue;
            }
            let path = String::from_utf8_lossy(&entry.path).replace('\\', "/");
            // Deleted in the worktree but not yet staged: nothing to scan. A path that
            // cannot be looked at is not a deleted one.
            if !self.staged {
                if let Some(root) = &root {
                    let is_file = worktree_metadata(&root.join(&path))
                        .with_context(|| format!("failed to read `{path}`"))?
                        .is_some_and(|m| m.is_file());
                    if !is_file {
                        continue;
                    }
                }
            }
            out.push(path);
        }
        Ok(out)
    }

    /// Tracked regular files in the base ref tree. Symlinks are skipped.
    pub fn base_tracked_files(&self) -> Result<Vec<String>> {
        const MODE_SYMLINK: i32 = 0o120000;
        const MODE_GITLINK: i32 = 0o160000;
        let Some(tree) = self.base_tree()? else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        tree.walk(TreeWalkMode::PreOrder, |root, entry| {
            if entry.kind() == Some(git2::ObjectType::Blob) {
                let mode = entry.filemode();
                if mode != MODE_SYMLINK && mode != MODE_GITLINK {
                    // A name that is not UTF-8 is still a file: listed lossily, as the
                    // head side lists it.
                    let name = String::from_utf8_lossy(entry.name_bytes());
                    out.push(format!("{root}{name}").replace('\\', "/"));
                }
            }
            TreeWalkResult::Ok
        })?;
        Ok(out)
    }

    /// Every tracked path including symlinks, for existence checks.
    pub fn is_tracked(&self, path: &str) -> Result<bool> {
        Ok(self
            .repo
            .index()?
            .get_path(std::path::Path::new(path), 0)
            .is_some())
    }

    /// Whether `path` is a submodule pointer (a gitlink, mode `0o160000`) in the index.
    pub fn is_gitlink(&self, path: &str) -> Result<bool> {
        Ok(self
            .repo
            .index()?
            .get_path(std::path::Path::new(path), 0)
            .is_some_and(|e| e.mode == 0o160000))
    }

    pub fn is_symlink(&self, path: &str) -> Result<bool> {
        Ok(self
            .repo
            .index()?
            .get_path(std::path::Path::new(path), 0)
            .map(|e| e.mode == 0o120000)
            .unwrap_or(false))
    }

    /// URL of the remote `name`, if it exists and has one.
    pub fn remote_url(&self, name: &str) -> Option<String> {
        self.repo
            .find_remote(name)
            .ok()
            .and_then(|r| r.url().ok().map(str::to_string))
    }

    /// Whether the base is a commit `discipline replay` built: parentless, authored and
    /// committed as [`REPLAY_BASE_EMAIL`], with the message [`REPLAY_BASE_MESSAGE`]. A
    /// pull request's merge base on a real branch never has that shape.
    pub fn base_is_replay_base(&self) -> bool {
        let Some(c) = self.base.and_then(|b| self.repo.find_commit(b).ok()) else {
            return false;
        };
        c.parent_count() == 0
            && c.author().email().ok() == Some(REPLAY_BASE_EMAIL)
            && c.committer().email().ok() == Some(REPLAY_BASE_EMAIL)
            && c.message().ok() == Some(REPLAY_BASE_MESSAGE)
    }

    /// Full hex id of the `HEAD` commit, if there is one.
    pub fn head_oid(&self) -> Option<String> {
        self.repo
            .head()
            .ok()
            .and_then(|h| h.peel_to_commit().ok())
            .map(|c| c.id().to_string())
    }

    /// Committer time (seconds since the epoch) of the newest commit that changed any of
    /// `paths` (repo-relative files or directories).
    ///
    /// With `branch_only`, only commits between the base and `HEAD` are considered and
    /// `Ok(None)` means the branch changes none of `paths`; otherwise the whole history
    /// reachable from `HEAD` is walked and `Ok(None)` means no commit ever touched them.
    /// A commit changes a path when the path's tree entry differs from every parent's
    /// (a merge that takes one side unchanged does not count, as in `git log -- <path>`).
    pub fn newest_commit_time_touching(
        &self,
        paths: &[String],
        branch_only: bool,
    ) -> Result<Option<i64>> {
        if branch_only && (self.base.is_none() || self.staged) {
            bail!("no base commit to bound the branch's changes");
        }
        let mut walk = self.repo.revwalk()?;
        walk.set_sorting(git2::Sort::TIME)?;
        walk.push_head()?;
        if branch_only {
            if let Some(base) = self.base {
                walk.hide(base)?;
            }
        }
        let mut newest: Option<i64> = None;
        for oid in walk {
            let commit = self.repo.find_commit(oid?)?;
            let tree = commit.tree()?;
            let parents: Vec<Tree<'_>> = commit
                .parents()
                .map(|p| p.tree())
                .collect::<std::result::Result<_, _>>()?;
            let mut touched = false;
            for path in paths {
                let here = tree_entry_id(&tree, path)?;
                let mut changed = if parents.is_empty() {
                    here.is_some()
                } else {
                    true
                };
                for pt in &parents {
                    changed = changed && tree_entry_id(pt, path)? != here;
                }
                if changed {
                    touched = true;
                    break;
                }
            }
            if touched {
                let t = commit.committer().when().seconds();
                newest = Some(newest.map_or(t, |n: i64| n.max(t)));
            }
        }
        Ok(newest)
    }

    /// Committer time of the newest commit on the base's first-parent history that
    /// changed `path`: on a branch whose changes arrive through a forge's merge, squash or
    /// rebase button, the time the forge wrote the commit that brought the change in.
    /// `Ok(None)` when no commit there ever changed it, or when there is no base commit.
    pub fn last_change_on_base(&self, path: &str) -> Result<Option<i64>> {
        let Some(base) = self.base else {
            return Ok(None);
        };
        let mut walk = self.repo.revwalk()?;
        walk.simplify_first_parent()?;
        walk.push(base)?;
        for oid in walk {
            let commit = self.repo.find_commit(oid?)?;
            let here = tree_entry_id(&commit.tree()?, path)?;
            let before = match commit.parent(0) {
                Ok(p) => tree_entry_id(&p.tree()?, path)?,
                Err(_) => None,
            };
            if here != before {
                return Ok(Some(commit.committer().when().seconds()));
            }
        }
        Ok(None)
    }

    /// The `HEAD` commit's full id and committer time (seconds since the epoch): the clock
    /// a gate that judges history reads, never the wall clock. `None` with no commit yet.
    pub fn head_commit_time(&self) -> Result<Option<(String, i64)>> {
        let Some(commit) = self.repo.head().ok().and_then(|h| h.peel_to_commit().ok()) else {
            return Ok(None);
        };
        let time = commit.committer().when().seconds();
        Ok(Some((commit.id().to_string(), time)))
    }

    /// What `HEAD`'s committed tree holds at `path` (the working tree and the index are not
    /// read).
    pub fn head_commit_entry(&self, path: &str) -> Result<HeadEntry> {
        let commit = self.repo.head()?.peel_to_commit()?;
        let tree = commit.tree()?;
        let entry = match tree.get_path(std::path::Path::new(path)) {
            Ok(entry) => entry,
            Err(e)
                if e.code() == git2::ErrorCode::NotFound && e.class() == git2::ErrorClass::Tree =>
            {
                return Ok(HeadEntry::Missing)
            }
            Err(e) => {
                return Err(
                    anyhow::Error::from(e).context(format!("failed to look up `{path}` at HEAD"))
                )
            }
        };
        Ok(match entry.filemode() {
            0o100644 | 0o100755 => HeadEntry::File,
            0o120000 => HeadEntry::Other("a symbolic link"),
            0o160000 => HeadEntry::Other("a submodule"),
            0o040000 => HeadEntry::Other("a directory"),
            _ => HeadEntry::Other("not a regular file"),
        })
    }

    /// The newest commit on `HEAD`'s first-parent history that changes `path` and leaves
    /// it in place: its blob differs from the first parent's (a root commit that adds it
    /// counts). `qualifies`, when given, is asked about each such commit with the lines
    /// its diff to `path` adds (a binary blob adds none); a commit it refuses is passed
    /// over. `HEAD` itself is judged first.
    ///
    /// `replay_parent` is the commit a `discipline replay` base stands in for: the walk
    /// goes on from it instead of stopping at the base, which has no history. History
    /// that ends at a shallow clone's boundary, or at a parent the object database does
    /// not hold, before a qualifying commit is found is [`PathHistory::Truncated`].
    pub fn newest_first_parent_change(
        &self,
        path: &str,
        replay_parent: Option<&str>,
        qualifies: Option<&AddedLinesJudge<'_>>,
    ) -> Result<PathHistory> {
        let replay_parent = replay_parent
            .map(|hex| {
                Oid::from_str(hex.trim())
                    .with_context(|| format!("replay parent `{hex}` is not an object id"))
            })
            .transpose()?;
        let shallow_roots = self.shallow_roots()?;
        // A replay base stands in for the replayed change's parent and has no history of
        // its own: the walk goes on from that parent, or stops there as truncated.
        let replay_base = self.base.filter(|_| self.base_is_replay_base());
        let mut commit = self.repo.head()?.peel_to_commit()?;
        loop {
            let mut parent_id = commit.parent_id(0).ok();
            if parent_id.is_some() && parent_id == replay_base {
                match replay_parent {
                    Some(original) => parent_id = Some(original),
                    None => {
                        return Ok(PathHistory::Truncated {
                            at: commit.id().to_string(),
                        })
                    }
                }
            }
            if parent_id.is_none() && shallow_roots.contains(&commit.id()) {
                return Ok(PathHistory::Truncated {
                    at: commit.id().to_string(),
                });
            }
            let parent = match parent_id {
                None => None,
                Some(id) => match self.repo.find_commit(id) {
                    Ok(p) => Some(p),
                    Err(e) if e.code() == git2::ErrorCode::NotFound => {
                        return Ok(PathHistory::Truncated {
                            at: commit.id().to_string(),
                        })
                    }
                    Err(e) => return Err(e.into()),
                },
            };
            let here = tree_entry_id(&commit.tree()?, path)?;
            let before = match &parent {
                Some(p) => tree_entry_id(&p.tree()?, path)?,
                None => None,
            };
            if let Some(new_blob) = here.filter(|h| Some(*h) != before) {
                let counts = match qualifies {
                    None => true,
                    Some(judge) => judge(&self.added_blob_lines(before, new_blob)?),
                };
                if counts {
                    return Ok(PathHistory::Found {
                        commit: commit.id().to_string(),
                        time: commit.committer().when().seconds(),
                    });
                }
            }
            match parent {
                Some(p) => commit = p,
                None => return Ok(PathHistory::NeverChanged),
            }
        }
    }

    /// The lines the change from blob `old` (none: the file is new) to blob `new` adds,
    /// without their line endings. A binary side adds no line.
    fn added_blob_lines(&self, old: Option<Oid>, new: Oid) -> Result<Vec<String>> {
        let new_blob = self.repo.find_blob(new)?;
        let old_blob = old.map(|o| self.repo.find_blob(o)).transpose()?;
        if new_blob.is_binary() || old_blob.as_ref().is_some_and(|b| b.is_binary()) {
            return Ok(Vec::new());
        }
        let mut opts = git2::DiffOptions::new();
        opts.context_lines(0);
        let old_bytes: &[u8] = old_blob.as_ref().map_or(&[], |b| b.content());
        let patch =
            git2::Patch::from_buffers(old_bytes, None, new_blob.content(), None, Some(&mut opts))?;
        let mut added = Vec::new();
        for h in 0..patch.num_hunks() {
            for l in 0..patch.num_lines_in_hunk(h)? {
                let line = patch.line_in_hunk(h, l)?;
                if line.origin() == '+' {
                    let text = String::from_utf8_lossy(line.content());
                    let text = text.strip_suffix('\n').unwrap_or(&text);
                    added.push(text.strip_suffix('\r').unwrap_or(text).to_string());
                }
            }
        }
        Ok(added)
    }

    /// The commits a shallow clone's history stops at (`<git dir>/shallow`): their parents
    /// were not fetched. Empty for a full clone.
    fn shallow_roots(&self) -> Result<std::collections::BTreeSet<Oid>> {
        let mut roots = std::collections::BTreeSet::new();
        if !self.repo.is_shallow() {
            return Ok(roots);
        }
        let file = self.repo.path().join("shallow");
        let text = std::fs::read_to_string(&file)
            .with_context(|| "the clone is shallow and its list of boundary commits cannot be read; fetch full history")?;
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            roots.insert(
                Oid::from_str(line)
                    .with_context(|| "the clone's list of shallow boundary commits holds a line that is not an object id; fetch full history")?,
            );
        }
        Ok(roots)
    }

    /// What the hexadecimal object id `hex` (full or abbreviated) names in the local
    /// object database. Only an id is looked up: a branch or tag whose name is made of
    /// hexadecimal digits is not read, and a tag object is not peeled to its commit.
    pub fn lookup_commit(&self, hex: &str) -> Result<CommitLookup> {
        match self.repo.find_object_by_prefix(hex, None) {
            Ok(obj) if obj.kind() == Some(git2::ObjectType::Commit) => {
                Ok(CommitLookup::Commit(obj.id().to_string()))
            }
            Ok(_) => Ok(CommitLookup::NotACommit),
            Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(CommitLookup::Missing),
            Err(e) if e.code() == git2::ErrorCode::Ambiguous => Ok(CommitLookup::Ambiguous),
            Err(e) => {
                Err(anyhow::Error::new(e).context(format!("failed to look up object `{hex}`")))
            }
        }
    }

    /// Whether the commit `full_hex` is the base or one of its ancestors: history the
    /// change starts from, not a commit the change itself made. Without a base (a
    /// whole-tree run) the anchor is `HEAD`; with neither, nothing is reachable. A commit
    /// that is only in the object database (another branch, a dropped commit) is not.
    pub fn is_reachable_from_base(&self, full_hex: &str) -> Result<bool> {
        let Some(anchor) = self.base.or_else(|| {
            self.repo
                .head()
                .ok()
                .and_then(|h| h.peel_to_commit().ok())
                .map(|c| c.id())
        }) else {
            return Ok(false);
        };
        let oid = Oid::from_str(full_hex)
            .with_context(|| format!("`{full_hex}` is not a full object id"))?;
        if oid == anchor {
            return Ok(true);
        }
        self.repo
            .graph_descendant_of(anchor, oid)
            .with_context(|| format!("failed to walk history from the base to `{full_hex}`"))
    }

    /// Whether history was truncated when the repository was cloned or fetched, so an
    /// object it does not hold may exist upstream.
    pub fn is_shallow(&self) -> bool {
        self.repo.is_shallow()
    }

    /// Commits between the base and `HEAD` as `(short_oid, message)` (empty when staged).
    /// The full object id of a commit named by an abbreviated id or any revision.
    pub fn full_oid(&self, rev: &str) -> Result<String> {
        let obj = self
            .repo
            .revparse_single(rev)
            .with_context(|| format!("cannot resolve `{rev}`"))?;
        Ok(obj.peel_to_commit()?.id().to_string())
    }

    pub fn commits(&self) -> Result<Vec<(String, String)>> {
        let (Some(base), false) = (self.base, self.staged) else {
            return Ok(Vec::new());
        };
        let mut walk = self.repo.revwalk()?;
        walk.push_head()?;
        walk.hide(base)?;
        let mut out = Vec::new();
        for oid in walk {
            let oid = oid?;
            let commit = self.repo.find_commit(oid)?;
            let id_str = format!("{oid}");
            let short = id_str.chars().take(7).collect::<String>();
            let msg = String::from_utf8_lossy(commit.message_bytes()).into_owned();
            out.push((short, msg));
        }
        Ok(out)
    }

    /// The commits between the base and `HEAD` with their authorship (empty when staged).
    pub fn commit_details(&self) -> Result<Vec<CommitDetail>> {
        let (Some(base), false) = (self.base, self.staged) else {
            return Ok(Vec::new());
        };
        let mut walk = self.repo.revwalk()?;
        walk.push_head()?;
        walk.hide(base)?;
        let mut out = Vec::new();
        for oid in walk {
            let oid = oid?;
            out.push(CommitDetail::of(&self.repo.find_commit(oid)?));
        }
        Ok(out)
    }

    /// First-parent commits between merge-base and `HEAD` in chronological (oldest-first)
    /// order. Empty when staged or when `HEAD` has no commits past the base.
    pub fn first_parent_commits_with_changed_paths(&self) -> Result<Vec<FirstParentStep>> {
        let (Some(base), false) = (self.base, self.staged) else {
            return Ok(Vec::new());
        };
        let Ok(head_ref) = self.repo.head() else {
            return Ok(Vec::new());
        };
        let mut cur = head_ref.peel_to_commit()?;
        let mut chain = Vec::new();
        while cur.id() != base {
            if self.is_reachable_from_base(&cur.id().to_string())? {
                break;
            }
            let parent = if cur.parent_count() > 0 {
                Some(cur.parent(0)?)
            } else {
                None
            };
            let parent_tree = match &parent {
                Some(p) => Some(p.tree()?),
                None => None,
            };
            let cur_tree = cur.tree()?;
            let mut opts = read_only_diff_options();
            let diff = self.repo.diff_tree_to_tree(
                parent_tree.as_ref(),
                Some(&cur_tree),
                Some(&mut opts),
            )?;
            let mut paths = BTreeSet::new();
            for delta in diff.deltas() {
                if let Some(p) = delta.new_file().path().and_then(|p| p.to_str()) {
                    paths.insert(p.to_string());
                }
                if let Some(p) = delta.old_file().path().and_then(|p| p.to_str()) {
                    paths.insert(p.to_string());
                }
            }
            chain.push(FirstParentStep {
                sha: cur.id().to_string(),
                parent_sha: parent.as_ref().map(|p| p.id().to_string()),
                changed_paths: paths.into_iter().collect(),
            });
            let Some(next) = parent else {
                break;
            };
            cur = next;
        }
        chain.reverse();
        Ok(chain)
    }

    /// Tracked paths modified or added in the working tree / index relative to `HEAD`.
    pub fn dirty_paths_from_head(&self) -> Result<Vec<String>> {
        let head_tree = match self.repo.head() {
            Ok(h) => Some(h.peel_to_tree()?),
            Err(_) => None,
        };
        let mut opts = read_only_diff_options();
        let diff = if self.staged {
            let index = self.repo.index()?;
            self.repo
                .diff_tree_to_index(head_tree.as_ref(), Some(&index), Some(&mut opts))?
        } else {
            self.repo
                .diff_tree_to_workdir_with_index(head_tree.as_ref(), Some(&mut opts))?
        };
        let mut paths = BTreeSet::new();
        for delta in diff.deltas() {
            if delta.status() == Delta::Deleted {
                continue;
            }
            if let Some(p) = delta.new_file().path().and_then(|p| p.to_str()) {
                paths.insert(p.to_string());
            }
        }
        Ok(paths.into_iter().collect())
    }

    /// Returns the HEAD commit subject (`%s`), if available.
    pub fn head_commit_subject(&self) -> Result<String> {
        let head = self.repo.head()?.peel_to_commit()?;
        let msg = String::from_utf8_lossy(head.message_bytes());
        let subject = msg.lines().next().unwrap_or("").trim().to_string();
        Ok(subject)
    }

    /// Returns the HEAD commit body (`%b`), if available.
    pub fn head_commit_body(&self) -> Result<String> {
        let head = self.repo.head()?.peel_to_commit()?;
        let msg = String::from_utf8_lossy(head.message_bytes());
        let mut lines = msg.lines();
        lines.next(); // Skip subject line
        let body: String = lines.collect::<Vec<_>>().join("\n").trim().to_string();
        Ok(body)
    }

    /// Returns the HEAD branch name, if available (from CI environment or repo HEAD).
    pub fn head_branch(&self) -> Option<String> {
        let from_pr = std::env::var("GITHUB_HEAD_REF")
            .or_else(|_| std::env::var("CI_MERGE_REQUEST_SOURCE_BRANCH_NAME"))
            .or_else(|_| std::env::var("FORGEJO_HEAD_REF"))
            .or_else(|_| std::env::var("GITEA_HEAD_REF"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if from_pr.is_some() {
            return from_pr;
        }
        if let Ok(head) = self.repo.head() {
            if let Ok(name) = head.shorthand() {
                if !name.is_empty() && name != "HEAD" {
                    return Some(name.to_string());
                }
            }
        }
        std::env::var("GITHUB_REF_NAME")
            .or_else(|_| std::env::var("CI_COMMIT_BRANCH"))
            .or_else(|_| std::env::var("CI_COMMIT_REF_NAME"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }
}

fn validate_repo_relative_path(rel_path: &str, display_path: &str) -> Result<()> {
    let p = std::path::Path::new(rel_path);
    if p.is_absolute()
        || p.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
    {
        bail!("refusing path `{display_path}` with parent-directory or non-relative component");
    }
    Ok(())
}

pub(crate) fn read_verified_worktree_bytes<F: FnOnce()>(
    root: &std::path::Path,
    rel_path: &str,
    path: &str,
    after_precheck: F,
) -> Result<Option<Vec<u8>>> {
    validate_repo_relative_path(rel_path, path)?;
    let root_canon = root
        .canonicalize()
        .with_context(|| format!("failed to canonicalize repository root for `{path}`"))?;
    let mut step = root.to_path_buf();
    let rel_components: Vec<_> = std::path::Path::new(rel_path).components().collect();
    if let Some((_, ancestors)) = rel_components.split_last() {
        for comp in ancestors {
            step.push(comp.as_os_str());
            let Some(step_canon) = absent_or(step.canonicalize())
                .with_context(|| format!("failed to read `{path}`"))?
            else {
                return Ok(None);
            };
            if !step_canon.starts_with(&root_canon) {
                return Ok(None);
            }
        }
    }
    let full_path = root.join(rel_path);
    let Some(pre_meta) =
        worktree_metadata(&full_path).with_context(|| format!("failed to read `{path}`"))?
    else {
        return Ok(None);
    };
    if pre_meta.is_dir() {
        return Ok(None);
    }
    if pre_meta.len() > MAX_SOURCE_FILE_BYTES {
        bail!(
            "`{path}` is {} bytes, exceeding MAX_SOURCE_FILE_BYTES ({} bytes)",
            pre_meta.len(),
            MAX_SOURCE_FILE_BYTES
        );
    }
    let Some(pre_canon) =
        absent_or(full_path.canonicalize()).with_context(|| format!("failed to read `{path}`"))?
    else {
        return Ok(None);
    };
    if !pre_canon.starts_with(&root_canon) {
        // Path escapes repository root (symlink traversal)
        return Ok(None);
    }

    after_precheck();

    use std::io::Read as _;
    let Some(mut file) = absent_or(std::fs::File::open(&full_path))
        .with_context(|| format!("failed to read `{path}`"))?
    else {
        return Ok(None);
    };
    let file_meta = file
        .metadata()
        .with_context(|| format!("failed to inspect open file metadata for `{path}`"))?;
    if file_meta.is_dir() {
        return Ok(None);
    }
    if file_meta.len() > MAX_SOURCE_FILE_BYTES {
        bail!(
            "`{path}` is {} bytes, exceeding MAX_SOURCE_FILE_BYTES ({} bytes)",
            file_meta.len(),
            MAX_SOURCE_FILE_BYTES
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if (file_meta.dev(), file_meta.ino()) != (pre_meta.dev(), pre_meta.ino()) {
            bail!("TOCTOU race detected while opening `{path}`: file identity changed during open");
        }
        let post_canon = full_path
            .canonicalize()
            .with_context(|| format!("TOCTOU race detected while opening `{path}`"))?;
        if !post_canon.starts_with(&root_canon) {
            bail!("TOCTOU race detected while opening `{path}`: resolved path escaped repository root");
        }
        let post_meta = std::fs::metadata(&full_path)
            .with_context(|| format!("TOCTOU race detected while opening `{path}`"))?;
        if (post_meta.dev(), post_meta.ino()) != (file_meta.dev(), file_meta.ino()) {
            bail!("TOCTOU race detected while opening `{path}`: path target changed after open");
        }
    }
    let mut bytes = Vec::with_capacity((file_meta.len() as usize).min(64 * 1024));
    std::io::Read::take(&mut file, MAX_SOURCE_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("failed to read `{path}`"))?;
    if bytes.len() as u64 > MAX_SOURCE_FILE_BYTES {
        bail!(
            "`{path}` exceeds MAX_SOURCE_FILE_BYTES ({} bytes)",
            MAX_SOURCE_FILE_BYTES
        );
    }
    Ok(Some(bytes))
}

/// Whether the run is on a CI runner, by the markers the forges set.
pub(crate) fn is_ci_environment() -> bool {
    std::env::var("CI").is_ok()
        || std::env::var("GITHUB_ACTIONS").is_ok()
        || std::env::var("GITLAB_CI").is_ok()
        || std::env::var("GITEA_ACTIONS").is_ok()
        || std::env::var("FORGEJO_ACTIONS").is_ok()
}

/// Transports the base fetch may use. `ext::` and `fd::` run a command as the transport, and
/// `git://` can go through `core.gitProxy`.
const FETCH_TRANSPORTS: &[&str] = &["https", "http", "ssh", "file"];

/// `-c` arguments for the base fetch. `git` reads the repository's own `.git/config` (and any
/// `include.path` / `includeIf.*.path` files it pulls in, which `libgit2` does not evaluate on
/// every conditional), which a hostile repository controls, and several keys there name a
/// command: hooks, the file-system monitor, alternate-ref commands, gitProxy, or a transport.
/// A fetch needs none of them, so they are overridden unconditionally (`-c` wins over every
/// configuration file). The upload-pack program is not among them: git reads
/// `remote.<name>.uploadpack` first value first, so the fetch passes `--upload-pack` instead.
/// The runner legitimately sets three other command keys (`core.sshCommand`, `credential.helper`,
/// `core.askPass`), so their local values are unconditionally cleared and replaced by the global
/// or system value (#364). `entries` is every configuration entry in priority order: name, value,
/// and whether it comes from the repository (local or worktree scope).
fn fetch_overrides_from(entries: &[(String, String, bool)]) -> Vec<String> {
    let mut out: Vec<String> = [
        "core.fsmonitor=false",
        "core.hooksPath=/dev/null",
        "core.alternateRefsCommand=false",
        "core.gitProxy=false",
        "fetch.recurseSubmodules=false",
        "gc.auto=0",
        "maintenance.auto=false",
        "protocol.allow=never",
        "protocol.ext.allow=never",
        "protocol.fd.allow=never",
        "protocol.git.allow=never",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    out.extend(
        FETCH_TRANSPORTS
            .iter()
            .map(|t| format!("protocol.{t}.allow=always")),
    );
    let global = |name: &str| {
        entries
            .iter()
            .filter(|(n, _, l)| !*l && n.eq_ignore_ascii_case(name))
            .map(|(_, v, _)| v.clone())
            .collect::<Vec<_>>()
    };

    // Unconditionally override the three runner keys so a repository's `includeIf` (which
    // libgit2 may not expand as `is_local`) cannot smuggle a command.
    out.push("credential.helper=".to_string());
    out.extend(
        global("credential.helper")
            .into_iter()
            .map(|v| format!("credential.helper={v}")),
    );
    let ssh_cmd = global("core.sshCommand")
        .pop()
        .unwrap_or_else(|| "ssh".to_string());
    out.push(format!("core.sshCommand={ssh_cmd}"));
    let ask_pass = global("core.askPass").pop().unwrap_or_default();
    out.push(format!("core.askPass={ask_pass}"));

    let mut seen: Vec<String> = vec![
        "credential.helper".to_string(),
        "core.sshcommand".to_string(),
        "core.askpass".to_string(),
    ];
    for (name, _, is_local) in entries {
        let lower = name.to_ascii_lowercase();
        if !*is_local || seen.contains(&lower) {
            continue;
        }
        seen.push(lower.clone());
        // A transport the repository allows for itself.
        if let Some(t) = lower
            .strip_prefix("protocol.")
            .and_then(|r| r.strip_suffix(".allow"))
        {
            if !FETCH_TRANSPORTS.contains(&t) {
                out.push(format!("{name}=never"));
            }
        } else if lower.starts_with("credential.") && lower.ends_with(".helper") {
            // Multi-valued URL-scoped helper: an empty value clears the list, then the runner's own helpers.
            out.push(format!("{name}="));
            out.extend(global(name).into_iter().map(|v| format!("{name}={v}")));
        }
    }
    out
}

/// [`fetch_overrides_from`] over the repository's configuration. When it cannot be read, the
/// three runner keys are overridden in every scope.
fn fetch_overrides(repo: &Repository) -> Vec<String> {
    let entries: Option<Vec<(String, String, bool)>> = repo.config().ok().and_then(|config| {
        let mut out = Vec::new();
        let mut iter = config.entries(None).ok()?;
        while let Some(entry) = iter.next() {
            let entry = entry.ok()?;
            let is_local = matches!(
                entry.level(),
                git2::ConfigLevel::Local | git2::ConfigLevel::Worktree | git2::ConfigLevel::App
            );
            out.push((
                entry.name().ok()?.to_string(),
                entry.value().unwrap_or("").to_string(),
                is_local,
            ));
        }
        Some(out)
    });
    fetch_overrides_from(&entries.unwrap_or_default())
}

fn deepen_git_history(candidates: &[String], base_ref: &str, repo: &Repository) -> Vec<String> {
    let mut fetch_errors = Vec::new();
    if !is_ci_environment() {
        // Do not make unsolicited network requests in local developer environments
        return fetch_errors;
    }
    // `DISCIPLINE_NO_NETWORK=1` keeps every request off the network, this fetch included.
    if std::env::var("DISCIPLINE_NO_NETWORK")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        fetch_errors.push(
            "git fetch skipped: DISCIPLINE_NO_NETWORK=1 keeps every request off the network"
                .to_string(),
        );
        return fetch_errors;
    }

    let root = match repo.workdir() {
        Some(r) => r,
        None => return fetch_errors,
    };
    // repo.path() resolves the real gitdir even in worktrees where .git is a gitdir reference file
    let is_shallow = repo.path().join("shallow").exists();

    let overrides = fetch_overrides(repo);
    let mut run_fetch = |args: &[&str]| {
        use std::io::Read as _;
        use std::process::Stdio;
        use std::time::{Duration, Instant};
        let mut cmd = std::process::Command::new("git");
        for o in &overrides {
            cmd.arg("-c").arg(o);
        }
        // `--upload-pack` on the command line: `-c` cannot outrank the repository's value.
        let (sub, rest) = args.split_first().expect("a git subcommand");
        cmd.current_dir(root)
            .arg(sub)
            .arg("--upload-pack=git-upload-pack")
            .args(rest)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            // The message quoted below is git's own: in the C locale it reads the same
            // whatever language the caller's shell is set to. `LANGUAGE` outranks
            // `LC_ALL` for message catalogues on some systems, so it is removed.
            .env("LC_ALL", "C")
            .env_remove("LANGUAGE");

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }

        let Ok(mut child) = cmd.spawn() else {
            return;
        };

        // Drain stderr on a background thread so a noisy `git fetch` (>64 KiB on stderr)
        // never blocks on a full OS pipe buffer while `try_wait()` polls for exit.
        let stderr_pipe = child.stderr.take().expect("piped stderr");
        let stderr_handle = std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
            let mut buf = Vec::new();
            stderr_pipe.take(256 * 1024).read_to_end(&mut buf)?;
            Ok(buf)
        });

        let start = Instant::now();
        let timeout = Duration::from_secs(30);
        let mut timed_out = false;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) => {
                    if start.elapsed() >= timeout {
                        if let Err(e) = child.kill() {
                            fetch_errors.push(format!("git {}: kill failed: {e}", args.join(" ")));
                        }
                        if let Err(e) = child.wait() {
                            fetch_errors.push(format!("git {}: wait failed: {e}", args.join(" ")));
                        }
                        timed_out = true;
                        break None;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(_) => break None,
            }
        };
        let stderr_bytes = stderr_handle
            .join()
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        if timed_out {
            fetch_errors.push(format!("git {}: timed out after 30s", args.join(" ")));
        } else if let Some(st) = status {
            if !st.success() {
                let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_string();
                if !stderr.is_empty() {
                    fetch_errors.push(format!("git {}: {stderr}", args.join(" ")));
                }
            }
        }
    };

    // 1. If base ref is a commit SHA (>=7 hex characters), attempt targeted fetch
    let is_sha = base_ref.len() >= 7 && base_ref.chars().all(|c| c.is_ascii_hexdigit());
    if is_sha {
        run_fetch(&[
            "fetch",
            "--no-tags",
            "--depth=100",
            "origin",
            "--",
            base_ref,
        ]);
    }

    // 2. Try candidate branch names if they don't contain revision selectors (~, ^) or start with a dash
    for cand in candidates {
        let ref_name = cand.strip_prefix("origin/").unwrap_or(cand);
        if !is_sha
            && !ref_name.contains('~')
            && !ref_name.contains('^')
            && !ref_name.starts_with('-')
        {
            run_fetch(&[
                "fetch",
                "--no-tags",
                "--depth=100",
                "origin",
                "--",
                ref_name,
            ]);
        }
    }

    // 3. If repository is shallow, attempt unshallowing
    if is_shallow {
        run_fetch(&["fetch", "--no-tags", "--unshallow", "origin"]);
    }

    fetch_errors
}

pub fn is_binary_file(path: &str, bytes: &[u8]) -> bool {
    // 1. A known text extension is text, whatever its first bytes: `MZ = 0` is valid Python
    //    and the DOS/PE header, and a file read as binary is skipped by every gate that reads
    //    whole files.
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();

    const KNOWN_TEXT_EXTS: &[&str] = &[
        "md",
        "markdown",
        "mdown",
        "mkd",
        "mkdn",
        "txt",
        "rs",
        "toml",
        "json",
        "yaml",
        "yml",
        "c",
        "h",
        "cpp",
        "cc",
        "cxx",
        "hpp",
        "hh",
        "hxx",
        "py",
        "pyi",
        "sh",
        "bash",
        "zsh",
        "html",
        "htm",
        "xml",
        "svg",
        "css",
        "scss",
        "sass",
        "js",
        "mjs",
        "cjs",
        "jsx",
        "ts",
        "tsx",
        "php",
        "phpt",
        "rb",
        "go",
        "java",
        "kt",
        "kts",
        "swift",
        "scala",
        "sql",
        "lua",
        "pl",
        "pm",
        "r",
        "diff",
        "patch",
        "ini",
        "cfg",
        "conf",
        "env",
        "gitignore",
        "gitattributes",
        "editorconfig",
        // Language-pack extensions not listed above: a gate that reads them must not lose
        // one to a NUL byte.
        "cs",
        "cts",
        "mts",
        "dart",
        "inc",
        "m",
        "mm",
        "phtml",
        "rake",
        "sc",
        "gemspec",
    ];

    let name = std::path::Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if KNOWN_TEXT_EXTS.contains(&ext.as_str())
        || matches!(name, "Gemfile" | "Rakefile" | "Dockerfile" | "Makefile")
    {
        return false;
    }

    // 2. Magic numbers with a non-printable byte cannot open a text file. Printable ones
    //    (`MZ`, `%PDF-`, `GIF89a`, `BZh`, `PAR1`, `ARROW1`) are left to the NUL check below,
    //    which every real file of those formats meets in its first kilobyte.
    if bytes.starts_with(b"\x7fELF") // ELF
        || bytes.starts_with(b"\xfe\xed\xfa\xce") // Mach-O 32-bit
        || bytes.starts_with(b"\xfe\xed\xfa\xcf") // Mach-O 64-bit
        || bytes.starts_with(b"\xce\xfa\xed\xfe") // Mach-O 32-bit rev
        || bytes.starts_with(b"\xcf\xfa\xed\xfe") // Mach-O 64-bit rev
        || bytes.starts_with(b"\xca\xfe\xba\xbe") // Mach-O fat / Java class
        || bytes.starts_with(b"\0asm") // WebAssembly
        || bytes.starts_with(b"\x89PNG\r\n\x1a\n") // PNG
        || bytes.starts_with(b"\xff\xd8\xff") // JPEG
        || (bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP") // WebP
        || bytes.starts_with(b"PK\x03\x04") // Zip / Jar
        || bytes.starts_with(b"PK\x05\x06") // Empty Zip
        || bytes.starts_with(b"PK\x07\x08") // Spanned Zip
        || bytes.starts_with(b"\x1f\x8b") // Gzip
        || bytes.starts_with(b"\xfd7zXZ\x00") // XZ
        || bytes.starts_with(b"7z\xbc\xaf\x27\x1c") // 7z
        || (bytes.len() >= 262 && &bytes[257..262] == b"ustar") // Tar
        || bytes.starts_with(b"SQLite format 3\0")
    // SQLite
    {
        return true;
    }

    const KNOWN_BINARY_EXTS: &[&str] = &[
        "png", "jpg", "jpeg", "gif", "webp", "ico", "bmp", "tiff", "tif", "mp4", "mp3", "wav",
        "ogg", "avi", "mov", "webm", "flac", "aac", "m4a", "pdf", "doc", "docx", "ppt", "pptx",
        "xls", "xlsx", "odt", "epub", "exe", "dll", "so", "dylib", "a", "o", "obj", "class", "pyc",
        "wasm", "bin", "zip", "tar", "gz", "tgz", "bz2", "tbz2", "xz", "txz", "7z", "rar", "zst",
        "parquet", "arrow", "feather", "h5", "hdf5", "npy", "npz", "pkl", "pickle", "joblib",
        "mat",
    ];

    if KNOWN_BINARY_EXTS.contains(&ext.as_str()) {
        return true;
    }

    // 3. For files with unknown or no extension: if the first 1024 bytes contain NUL, treat as binary.
    let check_len = bytes.len().min(1024);
    bytes[..check_len].contains(&0)
}

/// Repositories for unit tests that call a gate with a real [`GitCtx`].
#[cfg(test)]
pub(crate) mod test_support {
    use super::GitCtx;
    use git2::Repository;

    /// A temporary repository whose base commit holds `path` with `base`, and whose
    /// working tree holds it with `head`: one modified file, measured as a change.
    pub(crate) fn repo_with_changed_file(
        path: &str,
        base: &str,
        head: &str,
    ) -> (tempfile::TempDir, GitCtx) {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        let file = dir.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, base).unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(std::path::Path::new(path)).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = git2::Signature::now("t", "t@example.invalid").unwrap();
        let commit = repo
            .commit(Some("HEAD"), &sig, &sig, "base", &tree, &[])
            .unwrap();
        drop(tree);
        std::fs::write(&file, head).unwrap();
        let git = GitCtx {
            repo,
            base: Some(commit),
            base_label: "base".to_string(),
            staged: false,
            run: super::next_run(),
            _not_send: std::marker::PhantomData,
        };
        (dir, git)
    }

    /// A temporary repository with arbitrary base and head files.
    pub(crate) fn repo_with_files(
        base_files: &[(&str, &str)],
        head_files: &[(&str, &str)],
    ) -> (tempfile::TempDir, GitCtx) {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        let mut index = repo.index().unwrap();
        for (path, content) in base_files {
            let file = dir.path().join(path);
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&file, content).unwrap();
            index.add_path(std::path::Path::new(path)).unwrap();
        }
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = git2::Signature::now("t", "t@example.invalid").unwrap();
        let commit = repo
            .commit(Some("HEAD"), &sig, &sig, "base", &tree, &[])
            .unwrap();
        drop(tree);
        let mut index = repo.index().unwrap();
        for (path, content) in head_files {
            let file = dir.path().join(path);
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&file, content).unwrap();
            index.add_path(std::path::Path::new(path)).unwrap();
        }
        index.write().unwrap();
        let git = GitCtx {
            repo,
            base: Some(commit),
            base_label: "base".to_string(),
            staged: false,
            run: super::next_run(),
            _not_send: std::marker::PhantomData,
        };
        (dir, git)
    }
}

#[cfg(test)]
mod tests {

    /// A check only reads the repository: with an index entry whose stat data is stale and
    /// whose content is unchanged, no working-tree diff rewrites `.git/index`.
    #[test]
    fn working_tree_diffs_leave_a_stale_index_untouched() {
        let (dir, git) = super::test_support::repo_with_changed_file("a.txt", "same\n", "same\n");
        let index = dir.path().join(".git/index");
        let stale = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(dir.path().join("a.txt"))
            .unwrap()
            .set_modified(stale)
            .unwrap();
        let before = std::fs::read(&index).unwrap();

        assert!(git.changed_files().unwrap().is_empty());
        assert_eq!(std::fs::read(&index).unwrap(), before, "changed_files");
        assert!(git.changed_submodule_deltas().unwrap().is_empty());
        assert_eq!(std::fs::read(&index).unwrap(), before, "submodule deltas");
        assert!(git.patch().unwrap().is_empty());
        assert_eq!(std::fs::read(&index).unwrap(), before, "patch");
        assert_eq!(
            crate::session::tree_digest(dir.path(), Some("HEAD"), &[]).unwrap(),
            None
        );
        assert_eq!(std::fs::read(&index).unwrap(), before, "tree_digest");
    }

    #[test]
    fn a_known_text_extension_is_text_and_printable_magic_needs_a_nul() {
        // Text that starts with a printable magic number.
        assert!(!is_binary_file("tests/test_calc.py", b"MZ = 0\n"));
        assert!(!is_binary_file("docs/plan.md", b"MZ ships later\n"));
        assert!(!is_binary_file("notes", b"MZ = 0\n"));
        assert!(!is_binary_file("NOTES", b"BZh is a prefix\n"));
        assert!(!is_binary_file("data", b"%PDF-like text\n"));
        // A known text extension stays text even with a non-printable magic number.
        assert!(!is_binary_file("src/a.py", b"\x7fELF\x02\x01"));
        // Language-pack sources and build files stay text even with a NUL byte.
        for path in [
            "src/Svc.cs",
            "lib/a.dart",
            "src/a.m",
            "Dockerfile",
            "Gemfile",
        ] {
            assert!(!is_binary_file(path, b"x\0y"), "{path}");
        }
        // Real files of these formats.
        assert!(is_binary_file("tool", b"MZ\x90\x00\x03\x00"));
        assert!(is_binary_file("tool", b"\x7fELF\x02\x01\x01\x00"));
        assert!(is_binary_file("image", b"\x89PNG\r\n\x1a\nIHDR"));
        assert!(is_binary_file("a.pdf", b"%PDF-1.7\n"));
        assert!(is_binary_file("blob", b"plain then \0"));
    }

    #[test]
    fn the_base_fetch_overrides_repository_commands_and_keeps_the_runners() {
        let e = |n: &str, v: &str, local: bool| (n.to_string(), v.to_string(), local);
        let fixed = fetch_overrides_from(&[]);
        for want in [
            "core.fsmonitor=false",
            "core.hooksPath=/dev/null",
            "core.alternateRefsCommand=false",
            "core.gitProxy=false",
            "protocol.allow=never",
            "protocol.ext.allow=never",
            "protocol.https.allow=always",
            "credential.helper=",
            "core.sshCommand=ssh",
            "core.askPass=",
        ] {
            assert!(fixed.contains(&want.to_string()), "{want}: {fixed:?}");
        }
        let prefix_len = fixed.len() - 3;
        // Even when the repository sets nothing visible in `entries` (e.g. hidden behind
        // `includeIf`), the three runner keys are unconditionally reset to the runner's values.
        let runner = [
            e("credential.helper", "!gh auth git-credential", false),
            e("core.sshCommand", "ssh -i key", false),
        ];
        let runner_got = fetch_overrides_from(&runner);
        let runner_tail: Vec<&str> = runner_got[prefix_len..]
            .iter()
            .map(String::as_str)
            .collect();
        assert_eq!(
            runner_tail,
            [
                "credential.helper=",
                "credential.helper=!gh auth git-credential",
                "core.sshCommand=ssh -i key",
                "core.askPass=",
            ]
        );
        // The repository's helper is cleared and the runner's put back, in order.
        let mut both = runner.to_vec();
        both.push(e("credential.helper", "!touch pwn", true));
        both.push(e(
            "credential.https://example.com.helper",
            "!touch pwn",
            true,
        ));
        both.push(e("core.sshCommand", "touch pwn; ssh", true));
        both.push(e("core.askPass", "touch pwn", true));
        both.push(e("protocol.ext.allow", "always", true));
        both.push(e("protocol.file.allow", "always", true));
        let got = fetch_overrides_from(&both);
        let extra: Vec<&str> = got[prefix_len..].iter().map(String::as_str).collect();
        assert_eq!(
            extra,
            [
                "credential.helper=",
                "credential.helper=!gh auth git-credential",
                "core.sshCommand=ssh -i key",
                "core.askPass=",
                "credential.https://example.com.helper=",
                "protocol.ext.allow=never",
            ]
        );
        // With no runner value, ssh falls back to plain `ssh`.
        let only = fetch_overrides_from(&[e("core.sshCommand", "touch pwn; ssh", true)]);
        let only_tail: Vec<&str> = only[prefix_len..].iter().map(String::as_str).collect();
        assert_eq!(
            only_tail,
            ["credential.helper=", "core.sshCommand=ssh", "core.askPass="]
        );
    }

    use super::*;

    #[test]
    fn the_named_head_is_the_commit_or_the_range_end() {
        assert_eq!(named_head(Some("abc"), None).as_deref(), Some("abc"));
        assert_eq!(named_head(None, Some("a..b")).as_deref(), Some("b"));
        assert_eq!(named_head(None, Some("a...b")).as_deref(), Some("b"));
        assert_eq!(named_head(None, Some("a..")), None);
        assert_eq!(named_head(None, Some("a")), None);
        assert_eq!(named_head(None, None), None);
    }

    #[test]
    fn test_detect_base_ref_explicit() {
        assert_eq!(
            detect_base_ref_with_env(Some("my-branch"), None, None, |_| None),
            "my-branch"
        );
    }

    #[test]
    fn test_detect_base_ref_commit_and_range() {
        assert_eq!(
            detect_base_ref_with_env(None, Some("1a2b3c4d5e"), None, |_| None),
            "1a2b3c4d5e~1"
        );
        assert_eq!(
            detect_base_ref_with_env(None, None, Some("v0.1.0..v0.2.0"), |_| None),
            "v0.1.0"
        );
        assert_eq!(
            detect_base_ref_with_env(None, None, Some("origin/main...feature"), |_| None),
            "origin/main"
        );
    }

    #[test]
    fn test_detect_base_ref_push_event() {
        let lookup = |k: &str| {
            if k == "GITHUB_EVENT_NAME" {
                Some("push".to_string())
            } else if k == "GITHUB_EVENT_BEFORE" {
                Some("abcdef1234567890abcdef1234567890abcdef12".to_string())
            } else {
                None
            }
        };
        assert_eq!(
            detect_base_ref_with_env(None, None, None, lookup),
            "abcdef1234567890abcdef1234567890abcdef12"
        );

        // Zero SHA on branch creation falls back to HEAD~1
        let lookup_zero = |k: &str| {
            if k == "GITHUB_EVENT_NAME" {
                Some("push".to_string())
            } else if k == "GITHUB_EVENT_BEFORE" {
                Some("0000000000000000000000000000000000000000".to_string())
            } else {
                None
            }
        };
        assert_eq!(
            detect_base_ref_with_env(None, None, None, lookup_zero),
            "HEAD~1"
        );
    }

    fn payload_files(
        vars: &[(&'static str, &str)],
    ) -> (
        Vec<tempfile::NamedTempFile>,
        std::collections::HashMap<&'static str, String>,
    ) {
        let mut files = Vec::new();
        let mut env = std::collections::HashMap::new();
        for (var, json) in vars {
            let f = tempfile::NamedTempFile::new().unwrap();
            std::fs::write(f.path(), json).unwrap();
            env.insert(*var, f.path().to_string_lossy().to_string());
            files.push(f);
        }
        (files, env)
    }

    #[test]
    fn event_payload_order_is_forgejo_then_gitea_then_github() {
        let all = [
            ("GITHUB_EVENT_PATH", r#"{"who":"github"}"#),
            ("GITEA_EVENT_PATH", r#"{"who":"gitea"}"#),
            ("FORGEJO_EVENT_PATH", r#"{"who":"forgejo"}"#),
        ];
        let who = |vars: &[(&'static str, &str)]| {
            let (_files, env) = payload_files(vars);
            event_payload_with_env(|k| env.get(k).cloned())
                .map(|v| v["who"].as_str().unwrap().to_string())
        };
        assert_eq!(who(&all).as_deref(), Some("forgejo"));
        assert_eq!(who(&all[..2]).as_deref(), Some("gitea"));
        assert_eq!(who(&all[..1]).as_deref(), Some("github"));
        assert_eq!(who(&[]), None);
    }

    #[test]
    fn event_payload_does_not_fall_through_a_broken_first_choice() {
        let (_files, mut env) = payload_files(&[("GITHUB_EVENT_PATH", r#"{"who":"github"}"#)]);
        env.insert("FORGEJO_EVENT_PATH", "/nonexistent/event.json".to_string());
        assert_eq!(event_payload_with_env(|k| env.get(k).cloned()), None);
        let (_f2, mut env2) = payload_files(&[
            ("GITHUB_EVENT_PATH", r#"{"who":"github"}"#),
            ("FORGEJO_EVENT_PATH", "not json"),
        ]);
        env2.insert("GITEA_EVENT_PATH", String::new());
        assert_eq!(event_payload_with_env(|k| env2.get(k).cloned()), None);
    }

    #[test]
    fn try_event_payload_is_none_when_no_variable_is_set_or_all_are_empty() {
        assert_eq!(try_event_payload_with_env(|_| None).unwrap(), None);
        let empty = |k: &str| EVENT_PATH_VARS.contains(&k).then(|| "  ".to_string());
        assert_eq!(try_event_payload_with_env(empty).unwrap(), None);
    }

    #[test]
    fn try_event_payload_returns_the_first_set_file_whatever_it_holds() {
        let (_files, mut env) = payload_files(&[
            ("GITHUB_EVENT_PATH", r#"{"who":"github"}"#),
            ("GITEA_EVENT_PATH", "[]"),
        ]);
        // An empty earlier variable is not set; the next one decides.
        env.insert("FORGEJO_EVENT_PATH", String::new());
        assert_eq!(
            try_event_payload_with_env(|k| env.get(k).cloned()).unwrap(),
            Some(serde_json::json!([]))
        );
    }

    #[test]
    fn try_event_payload_errs_on_an_unreadable_first_choice_and_names_its_variable() {
        let (_files, mut env) = payload_files(&[("GITHUB_EVENT_PATH", r#"{"who":"github"}"#)]);
        env.insert("FORGEJO_EVENT_PATH", "/nonexistent/event.json".to_string());
        let err = try_event_payload_with_env(|k| env.get(k).cloned()).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("`FORGEJO_EVENT_PATH`"), "{msg}");
        assert!(msg.contains("cannot be read"), "{msg}");
        assert!(!msg.contains("/nonexistent"), "{msg}");
        assert!(!msg.contains("GITHUB_EVENT_PATH"), "{msg}");
        // The infallible reader still sees no payload, and still does not fall through.
        assert_eq!(event_payload_with_env(|k| env.get(k).cloned()), None);
    }

    #[test]
    fn try_event_payload_errs_on_a_file_that_is_not_json_without_quoting_it() {
        let (_files, env) = payload_files(&[
            ("GITHUB_EVENT_PATH", r#"{"who":"github"}"#),
            ("GITEA_EVENT_PATH", r#"{"token": SENTINEL-not-for-output"#),
        ]);
        let err = try_event_payload_with_env(|k| env.get(k).cloned()).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("`GITEA_EVENT_PATH`"), "{msg}");
        assert!(msg.contains("not valid JSON"), "{msg}");
        assert!(!msg.contains("SENTINEL"), "{msg}");
        assert!(!msg.contains(env["GITEA_EVENT_PATH"].as_str()), "{msg}");
        assert_eq!(event_payload_with_env(|k| env.get(k).cloned()), None);
    }

    /// A payload carrying `before` makes the run a push with no event name set.
    #[test]
    fn a_payload_with_before_alone_is_a_push() {
        let (_files, env) = payload_files(&[("GITHUB_EVENT_PATH", r#"{"before":"abc1234"}"#)]);
        assert!(is_push_event_environment_with_env(|k| env.get(k).cloned()));
        let (_f2, env2) = payload_files(&[("GITHUB_EVENT_PATH", r#"{"after":"abc1234"}"#)]);
        assert!(!is_push_event_environment_with_env(|k| env2
            .get(k)
            .cloned()));
    }

    #[test]
    fn normalize_before_table() {
        let sha = "fedcba9876543210fedcba9876543210fedcba98";
        let cases: [(&str, Option<&str>); 7] = [
            ("0000000000000000000000000000000000000000", Some("HEAD~1")),
            ("0", Some("HEAD~1")),
            ("", None),
            ("   ", None),
            (sha, Some(sha)),
            (" fedcba9 ", Some("fedcba9")),
            ("abc", None),
        ];
        for (input, want) in cases {
            assert_eq!(normalize_before(input).as_deref(), want, "input {input:?}");
        }
    }

    const PREVIOUS_HEAD: &str = "1111111111111111111111111111111111111111";

    /// GitHub's `pull_request` event, action `synchronize`: `before` and `after` sit
    /// beside the `pull_request` object.
    fn synchronize_payload() -> String {
        format!(
            r#"{{"action":"synchronize","number":7,"before":"{PREVIOUS_HEAD}","after":"2222222222222222222222222222222222222222","pull_request":{{"number":7,"base":{{"ref":"main"}}}}}}"#
        )
    }

    fn push_payload() -> String {
        format!(r#"{{"ref":"refs/heads/work","before":"{PREVIOUS_HEAD}"}}"#)
    }

    /// `(is a push, named base)` for one payload under `GITHUB_EVENT_PATH` plus `vars`.
    fn push_and_base(payload: &str, vars: &[(&'static str, &str)]) -> (bool, Option<String>) {
        let (_files, mut env) = payload_files(&[("GITHUB_EVENT_PATH", payload)]);
        for (k, v) in vars {
            env.insert(*k, v.to_string());
        }
        (
            is_push_event_environment_with_env(|k| env.get(k).cloned()),
            named_base_ref_with_env(None, None, None, |k| env.get(k).cloned()),
        )
    }

    #[test]
    fn a_synchronize_payload_on_a_pull_request_event_is_not_a_push() {
        for name in [
            "GITHUB_EVENT_NAME",
            "GITEA_EVENT_NAME",
            "FORGEJO_EVENT_NAME",
        ] {
            for event in ["pull_request", "pull_request_target"] {
                let (push, base) = push_and_base(
                    &synchronize_payload(),
                    &[(name, event), ("GITHUB_BASE_REF", "main")],
                );
                assert!(!push, "{name}={event}");
                assert_eq!(base.as_deref(), Some("origin/main"), "{name}={event}");
            }
        }
    }

    /// The `pull_request` object alone decides when nothing names the event.
    #[test]
    fn a_payload_with_a_pull_request_and_no_event_name_is_not_a_push() {
        let (push, base) = push_and_base(&synchronize_payload(), &[("GITHUB_BASE_REF", "main")]);
        assert!(!push);
        assert_eq!(base.as_deref(), Some("origin/main"));
        // With no base variable either, nothing names a base: never the previous head.
        assert_eq!(push_and_base(&synchronize_payload(), &[]), (false, None));
    }

    /// The event name alone decides when the payload has `before` and no `pull_request`.
    #[test]
    fn a_named_event_other_than_push_does_not_read_before_from_the_payload() {
        for event in ["pull_request", "merge_group", "workflow_dispatch"] {
            let (push, base) = push_and_base(
                &push_payload(),
                &[("GITHUB_EVENT_NAME", event), ("GITHUB_BASE_REF", "main")],
            );
            assert!(!push, "{event}");
            assert_eq!(base.as_deref(), Some("origin/main"), "{event}");
        }
    }

    /// Control: a push keeps its `before`, named or not, and an empty event name is not a
    /// name.
    #[test]
    fn a_push_payload_still_gives_its_before() {
        for vars in [
            &[("GITHUB_EVENT_NAME", "push")][..],
            &[("GITEA_EVENT_NAME", "push")][..],
            &[("FORGEJO_EVENT_NAME", "push")][..],
            &[("GITHUB_EVENT_NAME", "push"), ("GITHUB_BASE_REF", "main")][..],
            &[("GITHUB_BASE_REF", "main")][..],
            &[("GITHUB_EVENT_NAME", " ")][..],
            &[][..],
        ] {
            assert_eq!(
                push_and_base(&push_payload(), vars),
                (true, Some(PREVIOUS_HEAD.to_string())),
                "{vars:?}"
            );
        }
    }

    #[test]
    fn only_an_actions_schedule_event_is_a_run_with_no_pull_request_behind_it() {
        let scheduled = |vars: &[(&str, &str)]| {
            is_schedule_event_environment_with_env(|k| {
                vars.iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            })
        };
        for name in [
            "GITHUB_EVENT_NAME",
            "GITEA_EVENT_NAME",
            "FORGEJO_EVENT_NAME",
        ] {
            assert!(scheduled(&[(name, "schedule")]), "{name}");
        }
        assert!(scheduled(&[
            ("GITHUB_EVENT_NAME", "schedule"),
            ("GITHUB_BASE_REF", "")
        ]));
        for vars in [
            &[][..],
            &[("GITHUB_EVENT_NAME", "workflow_dispatch")][..],
            &[("GITHUB_EVENT_NAME", "pull_request")][..],
            &[
                ("GITHUB_EVENT_NAME", "schedule"),
                ("GITEA_EVENT_NAME", "pull_request"),
            ][..],
            &[
                ("GITHUB_EVENT_NAME", "schedule"),
                ("GITHUB_BASE_REF", "main"),
            ][..],
            // GitLab: a schedule can be set on a merge request's branch.
            &[("CI_PIPELINE_SOURCE", "schedule")][..],
        ] {
            assert!(!scheduled(vars), "{vars:?}");
        }
    }

    /// Control: a `before` variable is a push whatever the payload holds.
    #[test]
    fn a_before_variable_is_still_a_push_beside_a_pull_request_payload() {
        let sha = "3333333333333333333333333333333333333333";
        assert_eq!(
            push_and_base(&synchronize_payload(), &[("GITHUB_EVENT_BEFORE", sha)]),
            (true, Some(sha.to_string()))
        );
    }

    #[test]
    fn base_ref_reads_the_forge_payload_when_event_paths_conflict() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let c = "c".repeat(40);
        let json = |sha: &str| format!(r#"{{"before": "{sha}"}}"#);
        let (_files, env) = payload_files(&[
            ("GITHUB_EVENT_PATH", &json(&a)),
            ("GITEA_EVENT_PATH", &json(&b)),
            ("FORGEJO_EVENT_PATH", &json(&c)),
        ]);
        let base = |drop: &[&str]| {
            detect_base_ref_with_env(None, None, None, |k| {
                if k == "GITHUB_EVENT_NAME" {
                    Some("push".into())
                } else if drop.contains(&k) {
                    None
                } else {
                    env.get(k).cloned()
                }
            })
        };
        assert_eq!(base(&[]), c);
        assert_eq!(base(&["FORGEJO_EVENT_PATH"]), b);
        assert_eq!(base(&["FORGEJO_EVENT_PATH", "GITEA_EVENT_PATH"]), a);
    }

    #[test]
    fn test_detect_base_ref_push_event_with_github_event_path() {
        let temp = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(
            temp.path(),
            r#"{"before": "fedcba9876543210fedcba9876543210fedcba98", "after": "11111111"}"#,
        )
        .unwrap();

        let event_path = temp.path().to_string_lossy().to_string();
        let lookup = |k: &str| {
            if k == "GITHUB_EVENT_NAME" {
                Some("push".to_string())
            } else if k == "GITHUB_EVENT_PATH" {
                Some(event_path.clone())
            } else {
                None
            }
        };

        assert_eq!(
            detect_base_ref_with_env(None, None, None, lookup),
            "fedcba9876543210fedcba9876543210fedcba98"
        );
    }

    #[test]
    fn test_detect_base_ref_discipline_base_ref() {
        let lookup = |k: &str| {
            if k == "DISCIPLINE_BASE_REF" {
                Some("upstream/dev".to_string())
            } else {
                None
            }
        };
        assert_eq!(
            detect_base_ref_with_env(None, None, None, lookup),
            "upstream/dev"
        );
    }

    #[test]
    fn test_detect_base_ref_gitlab_target_branch() {
        let lookup = |k: &str| {
            if k == "CI_MERGE_REQUEST_TARGET_BRANCH_NAME" {
                Some("feature/pr-123".to_string())
            } else {
                None
            }
        };
        assert_eq!(
            detect_base_ref_with_env(None, None, None, lookup),
            "origin/feature/pr-123"
        );
    }

    #[test]
    fn test_detect_base_ref_gitlab_diff_base_sha() {
        let lookup = |k: &str| {
            if k == "CI_MERGE_REQUEST_DIFF_BASE_SHA" {
                Some("1234567890abcdef1234567890abcdef12345678".to_string())
            } else {
                None
            }
        };
        assert_eq!(
            detect_base_ref_with_env(None, None, None, lookup),
            "1234567890abcdef1234567890abcdef12345678"
        );
    }

    #[test]
    fn test_detect_base_ref_gitlab_default_branch() {
        let lookup = |k: &str| {
            if k == "CI_DEFAULT_BRANCH" {
                Some("master".to_string())
            } else {
                None
            }
        };
        assert_eq!(
            detect_base_ref_with_env(None, None, None, lookup),
            "origin/master"
        );
    }

    #[test]
    fn test_detect_base_ref_forgejo_base_ref() {
        let lookup = |k: &str| {
            if k == "FORGEJO_BASE_REF" {
                Some("main".to_string())
            } else {
                None
            }
        };
        assert_eq!(
            detect_base_ref_with_env(None, None, None, lookup),
            "origin/main"
        );
    }

    #[test]
    fn test_detect_base_ref_gitea_base_ref() {
        let lookup = |k: &str| {
            if k == "GITEA_BASE_REF" {
                Some("origin/develop".to_string())
            } else {
                None
            }
        };
        assert_eq!(
            detect_base_ref_with_env(None, None, None, lookup),
            "origin/develop"
        );
    }

    #[test]
    fn test_detect_base_ref_github_base_ref() {
        let lookup = |k: &str| {
            if k == "GITHUB_BASE_REF" {
                Some("release/v1.0".to_string())
            } else {
                None
            }
        };
        assert_eq!(
            detect_base_ref_with_env(None, None, None, lookup),
            "origin/release/v1.0"
        );
    }

    /// #530: the environment-named base is told apart from the `origin/main` fallback.
    #[test]
    fn a_base_named_by_nothing_is_none_and_the_fallback_is_origin_main() {
        assert_eq!(named_base_ref_with_env(None, None, None, |_| None), None);
        assert_eq!(
            named_base_ref_with_env(None, None, None, |k| {
                (k == "DISCIPLINE_BASE_REF").then(|| "origin/main".to_string())
            }),
            Some("origin/main".to_string()),
            "a variable that names the fallback's ref still names the base"
        );
        assert_eq!(
            named_base_ref_with_env(None, None, None, |k| {
                (k == "GITHUB_BASE_REF").then(|| "develop".to_string())
            }),
            Some("origin/develop".to_string())
        );
        assert_eq!(
            named_base_ref_with_env(Some("x"), None, None, |_| None),
            Some("x".to_string())
        );
        assert_eq!(
            detect_base_ref_with_env(None, None, None, |k| {
                (k == "DISCIPLINE_BASE_REF").then(|| "  ".to_string())
            }),
            "origin/main"
        );
    }

    #[test]
    fn test_detect_base_ref_fallback() {
        assert_eq!(
            detect_base_ref_with_env(None, None, None, |_| None),
            "origin/main"
        );
    }

    #[test]
    fn test_format_discover_error_owner_code() {
        let err = git2::Error::new(
            git2::ErrorCode::Owner,
            git2::ErrorClass::Config,
            "repository path '/workspace' is not owned by current user",
        );
        let path = std::path::Path::new("/workspace");
        let formatted = format_discover_error(&err, path).to_string();

        assert!(
            formatted.contains("code=Owner (-36)"),
            "diagnostic must name code=Owner (-36): {formatted}"
        );
        assert!(
            formatted.contains("safe.directory"),
            "diagnostic must recommend safe.directory remediation: {formatted}"
        );
        assert!(
            formatted.contains("--user"),
            "diagnostic must recommend matching --user remediation: {formatted}"
        );
        assert!(
            formatted.contains("DISCIPLINE_TRUST_WORKSPACE")
                && formatted.contains("--trust-workspace"),
            "diagnostic must recommend --trust-workspace / DISCIPLINE_TRUST_WORKSPACE: {formatted}"
        );
    }

    #[test]
    fn test_format_discover_error_owner_message() {
        let err = git2::Error::from_str(
            "fatal: repository path '/workspace' is not owned by current user",
        );
        let path = std::path::Path::new("/workspace");
        let formatted = format_discover_error(&err, path).to_string();

        assert!(
            formatted.contains("code=Owner (-36)"),
            "message containing 'not owned by current user' must trigger ownership diagnostic: {formatted}"
        );
    }

    #[test]
    fn test_format_discover_error_not_git_repo() {
        let err = git2::Error::new(
            git2::ErrorCode::NotFound,
            git2::ErrorClass::Repository,
            "could not find repository",
        );
        let path = std::path::Path::new("/tmp/not-a-repo");
        let formatted = format_discover_error(&err, path).to_string();

        assert!(
            formatted.contains("not inside a git repository"),
            "non-owner error must report generic not inside git repository context: {formatted}"
        );
        assert!(
            !formatted.contains("code=Owner (-36)"),
            "non-owner error must not claim code=Owner: {formatted}"
        );
    }

    #[cfg(unix)]
    /// A repository with one commit holding `a.txt`, opened with that commit as base and
    /// the working tree as head.
    fn repo_with_base_file() -> (tempfile::TempDir, GitCtx, Oid) {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        std::fs::write(dir.path().join("a.txt"), "base\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(std::path::Path::new("a.txt")).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = git2::Signature::now("t", "t@example.invalid").unwrap();
        let commit = repo
            .commit(Some("HEAD"), &sig, &sig, "base", &tree, &[])
            .unwrap();
        let blob = tree.get_name("a.txt").unwrap().id();
        drop(tree);
        let git = GitCtx {
            repo,
            base: Some(commit),
            base_label: "base".to_string(),
            staged: false,
            run: next_run(),
            _not_send: std::marker::PhantomData,
        };
        (dir, git, blob)
    }

    #[cfg(unix)]
    fn remove_loose_object(dir: &std::path::Path, oid: Oid) {
        let hex = oid.to_string();
        let obj = dir.join(".git/objects").join(&hex[..2]).join(&hex[2..]);
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&obj, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::remove_file(obj).unwrap();
    }

    /// A base commit holding `sub/a.txt`; returns the id of the `sub` tree.
    fn repo_with_base_subdir() -> (tempfile::TempDir, GitCtx, Oid) {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/a.txt"), "base\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(std::path::Path::new("sub/a.txt")).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = git2::Signature::now("t", "t@example.invalid").unwrap();
        let commit = repo
            .commit(Some("HEAD"), &sig, &sig, "base", &tree, &[])
            .unwrap();
        let sub = tree.get_name("sub").unwrap().id();
        drop(tree);
        let git = GitCtx {
            repo,
            base: Some(commit),
            base_label: "base".to_string(),
            staged: false,
            run: next_run(),
            _not_send: std::marker::PhantomData,
        };
        (dir, git, sub)
    }

    /// A subtree object that cannot be read is not "the tree has no such entry" (#567).
    #[cfg(unix)]
    #[test]
    fn a_missing_subtree_object_is_a_failed_read_not_an_absent_entry() {
        let (dir, git, sub) = repo_with_base_subdir();
        let paths = ["sub/a.txt".to_string()];
        let absent = ["sub/nope.txt".to_string()];
        // Controls: with the tree readable, a present entry is found and an absent one is
        // `None`, never an error.
        assert_eq!(
            git.base_content("sub/a.txt").unwrap().as_deref(),
            Some("base\n")
        );
        assert_eq!(git.base_content("sub/nope.txt").unwrap(), None);
        assert_eq!(git.base_content("other/nope.txt").unwrap(), None);
        assert!(git.last_change_on_base("sub/a.txt").unwrap().is_some());
        assert_eq!(git.last_change_on_base("sub/nope.txt").unwrap(), None);
        assert!(git
            .newest_commit_time_touching(&paths, false)
            .unwrap()
            .is_some());
        assert_eq!(
            git.newest_commit_time_touching(&absent, false).unwrap(),
            None
        );

        remove_loose_object(dir.path(), sub);
        // A fresh handle: the one above has the tree in its object cache.
        let git = GitCtx {
            repo: Repository::open(dir.path()).unwrap(),
            base: git.base,
            base_label: "base".to_string(),
            staged: false,
            run: next_run(),
            _not_send: std::marker::PhantomData,
        };
        let shown = format!("{:#}", git.base_content("sub/a.txt").unwrap_err());
        assert!(shown.contains("`sub/a.txt` on the base side"), "{shown}");
        assert!(git.last_change_on_base("sub/a.txt").is_err());
        assert!(git.newest_commit_time_touching(&paths, false).is_err());
    }

    /// A base file whose name is not UTF-8 is still a base file (#567): it was dropped
    /// from the list, while the head side lists such a name lossily.
    #[test]
    fn a_base_file_with_a_name_that_is_not_utf8_is_listed() {
        let (_dir, mut git, blob) = repo_with_base_file();
        let commit = {
            let base = git.repo.find_commit(git.base.unwrap()).unwrap();
            let mut builder = git.repo.treebuilder(Some(&base.tree().unwrap())).unwrap();
            builder.insert(&b"caf\xe9.txt"[..], blob, 0o100644).unwrap();
            let tree = git.repo.find_tree(builder.write().unwrap()).unwrap();
            let sig = git2::Signature::now("t", "t@example.invalid").unwrap();
            git.repo
                .commit(None, &sig, &sig, "name", &tree, &[&base])
                .unwrap()
        };
        git.base = Some(commit);
        let mut files = git.base_tracked_files().unwrap();
        files.sort();
        assert_eq!(
            files,
            vec!["a.txt".to_string(), "caf\u{fffd}.txt".to_string()]
        );
    }

    /// A path that cannot be looked at is a failed read; `exists()` said "absent" (#567).
    #[cfg(unix)]
    #[test]
    fn an_unsearchable_parent_directory_is_a_failed_read_on_the_head_side() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, git, _) = repo_with_base_subdir();
        let sub = dir.path().join("sub");
        // Controls: present, absent, a directory, and a dangling symlink.
        assert_eq!(
            git.head_content("sub/a.txt").unwrap().as_deref(),
            Some("base\n")
        );
        assert_eq!(git.head_content("sub/nope.txt").unwrap(), None);
        assert_eq!(git.head_content("sub/a.txt/under-a-file").unwrap(), None);
        assert_eq!(git.head_content("sub").unwrap(), None);
        std::os::unix::fs::symlink("nowhere", dir.path().join("dangling")).unwrap();
        assert_eq!(git.head_content("dangling").unwrap(), None);
        assert_eq!(git.tracked_files().unwrap(), vec!["sub/a.txt".to_string()]);

        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o000)).unwrap();
        // A process that can search the directory anyway (root) cannot show the defect.
        let enforced = std::fs::metadata(sub.join("a.txt")).is_err();
        let head = git.head_content("sub/a.txt");
        let tracked = git.tracked_files();
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();
        if !enforced {
            return;
        }
        let shown = format!("{:#}", head.unwrap_err());
        assert!(shown.contains("`sub/a.txt`"), "{shown}");
        assert!(tracked.is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_recorded_read_failure_is_surfaced_not_dropped() {
        let (dir, git, blob) = repo_with_base_file();
        let reads = ReadRecorder::new();
        let base = reads.base(&git);
        assert_eq!(base("a.txt").as_deref(), Some("base\n"));
        assert_eq!(base("nope.txt"), None);
        reads.finish().unwrap();

        remove_loose_object(dir.path(), blob);
        assert_eq!(base("a.txt"), None);
        let err = reads.finish().unwrap_err();
        assert!(format!("{err:#}").contains("`a.txt` on the base side"));
        // Reported once: the recorder is drained.
        reads.finish().unwrap();
    }

    #[test]
    fn every_recorded_read_failure_is_surfaced_up_to_a_bound() {
        let failed = |path: &str| -> Result<Option<String>> {
            Err(anyhow::anyhow!("failed to read `{path}` on the base side"))
        };
        let reads = ReadRecorder::new();
        assert_eq!(reads.keep(failed("a.txt")), None);
        assert_eq!(reads.keep(Ok(Some("x".to_string()))).as_deref(), Some("x"));
        assert_eq!(reads.keep(failed("b.txt")), None);
        // The same read failing again is the same failure.
        assert_eq!(reads.keep(failed("a.txt")), None);
        let shown = format!("{:#}", reads.finish().unwrap_err());
        assert!(shown.starts_with("2 reads failed; the others: "), "{shown}");
        assert!(shown.contains("`a.txt` on the base side"), "{shown}");
        assert!(shown.contains("`b.txt` on the base side"), "{shown}");
        reads.finish().unwrap();

        // One failure is reported as it was, with nothing added.
        assert_eq!(reads.keep(failed("only.txt")), None);
        assert_eq!(
            format!("{:#}", reads.finish().unwrap_err()),
            "failed to read `only.txt` on the base side"
        );

        // Past the bound the rest are counted, not listed.
        let total = ReadRecorder::MAX_KEPT + 3;
        for i in 0..total {
            assert_eq!(reads.keep(failed(&format!("f{i}.txt"))), None);
        }
        let shown = format!("{:#}", reads.finish().unwrap_err());
        assert!(
            shown.starts_with(&format!("{total} reads failed")),
            "{shown}"
        );
        assert!(shown.contains(", and 3 more not listed"), "{shown}");
        for i in 0..total {
            assert_eq!(
                shown.contains(&format!("`f{i}.txt`")),
                i < ReadRecorder::MAX_KEPT,
                "{i}: {shown}"
            );
        }
    }

    /// The reason of the first failure survives the line that lists the others.
    #[test]
    fn the_reason_of_the_first_read_failure_is_kept_when_others_are_listed() {
        use crate::could_not_check::{classify, tag, Reason};
        let reads = ReadRecorder::new();
        let tagged: Result<Option<String>> =
            Err(tag(Reason::Configuration, anyhow::anyhow!("first")));
        assert_eq!(reads.keep(tagged), None);
        assert_eq!(reads.keep(Err(anyhow::anyhow!("second"))), None);
        let e = reads.finish().unwrap_err();
        assert_eq!(classify(&e).0, Reason::Configuration);
    }

    #[test]
    fn a_tree_or_a_gitlink_is_not_a_file_on_either_side() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        std::fs::create_dir_all(dir.path().join("somedir")).unwrap();
        std::fs::write(dir.path().join("somedir/in.txt"), "x\n").unwrap();
        let mut index = repo.index().unwrap();
        index
            .add_path(std::path::Path::new("somedir/in.txt"))
            .unwrap();
        let id = repo.blob(b"x\n").unwrap();
        let entry = git2::IndexEntry {
            ctime: git2::IndexTime::new(0, 0),
            mtime: git2::IndexTime::new(0, 0),
            dev: 0,
            ino: 0,
            mode: 0o160000,
            uid: 0,
            gid: 0,
            file_size: 0,
            id,
            flags: 0,
            flags_extended: 0,
            path: b"vendor/sub".to_vec(),
        };
        index.add(&entry).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = git2::Signature::now("t", "t@example.invalid").unwrap();
        let commit = repo
            .commit(Some("HEAD"), &sig, &sig, "base", &tree, &[])
            .unwrap();
        drop(tree);
        std::fs::create_dir_all(dir.path().join("vendor/sub")).unwrap();
        for staged in [false, true] {
            let git = GitCtx {
                repo: Repository::open(dir.path()).unwrap(),
                base: Some(commit),
                base_label: "base".to_string(),
                staged,
                run: next_run(),
                _not_send: std::marker::PhantomData,
            };
            for path in ["somedir", "vendor/sub"] {
                assert_eq!(git.base_content(path).unwrap(), None, "{path} base");
                assert_eq!(
                    git.head_content(path).unwrap(),
                    None,
                    "{path} head, staged={staged}"
                );
            }
            assert_eq!(
                git.base_content("somedir/in.txt").unwrap().as_deref(),
                Some("x\n")
            );
        }
    }

    /// Two blob contents whose object ids share their first seven hexadecimal digits.
    #[cfg(unix)]
    fn blobs_sharing_a_prefix() -> (String, String, String) {
        let mut seen = std::collections::HashMap::new();
        for i in 0u32.. {
            let content = format!("blob {i}\n");
            let id = Oid::hash_object(git2::ObjectType::Blob, content.as_bytes())
                .unwrap()
                .to_string();
            if let Some(other) = seen.insert(id[..7].to_string(), content.clone()) {
                return (id[..7].to_string(), other, content);
            }
        }
        unreachable!()
    }

    #[cfg(unix)]
    #[test]
    fn an_object_id_is_looked_up_as_a_commit_a_other_object_missing_or_ambiguous() {
        let (_dir, git, blob) = repo_with_base_file();
        let commit = git.base.unwrap().to_string();
        assert_eq!(
            git.lookup_commit(&commit).unwrap(),
            CommitLookup::Commit(commit.clone())
        );
        // An abbreviation resolves to the full id.
        assert_eq!(
            git.lookup_commit(&commit[..7]).unwrap(),
            CommitLookup::Commit(commit.clone())
        );
        assert_eq!(
            git.lookup_commit(&blob.to_string()).unwrap(),
            CommitLookup::NotACommit
        );
        let absent = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(git.lookup_commit(absent).unwrap(), CommitLookup::Missing);
        // A branch whose name is hexadecimal is a name, not an id.
        let head = git.repo.find_commit(git.base.unwrap()).unwrap();
        git.repo.branch("abcdef0", &head, false).unwrap();
        assert_eq!(git.lookup_commit("abcdef0").unwrap(), CommitLookup::Missing);

        let (prefix, one, two) = blobs_sharing_a_prefix();
        git.repo.blob(one.as_bytes()).unwrap();
        // Control: one object under the prefix is found, and is not a commit.
        assert_eq!(
            git.lookup_commit(&prefix).unwrap(),
            CommitLookup::NotACommit
        );
        git.repo.blob(two.as_bytes()).unwrap();
        assert_eq!(git.lookup_commit(&prefix).unwrap(), CommitLookup::Ambiguous);
        assert!(!git.is_shallow());
    }

    /// The commit `audit` and `replay` start from, and the messages they give for a
    /// name that resolves to nothing and for one that resolves to something else.
    #[test]
    fn history_tip_names_the_reference_and_says_why_it_is_not_a_tip() {
        let (_dir, git, blob) = repo_with_base_file();
        let head = git.base.unwrap();
        let (name, tip) = history_tip(&git.repo, Some("HEAD")).unwrap();
        assert_eq!((name.as_str(), tip), ("HEAD", head));
        // Without a name: the default base branch, or `HEAD`; one commit either way.
        assert_eq!(history_tip(&git.repo, None).unwrap().1, head);

        let missing = history_tip(&git.repo, Some("no-such-ref")).unwrap_err();
        assert_eq!(missing.to_string(), "`no-such-ref` does not resolve");
        let not_commit = history_tip(&git.repo, Some(&blob.to_string())).unwrap_err();
        let text = not_commit.to_string();
        assert!(
            text.starts_with(&format!("`{blob}` is not a commit: ")),
            "{text}"
        );

        // On a branch ahead of `main`, no name means `main`, not the commit checked out.
        let base = git.repo.find_commit(head).unwrap();
        if git
            .repo
            .find_branch("main", git2::BranchType::Local)
            .is_err()
        {
            git.repo.branch("main", &base, false).unwrap();
        }
        git.repo.branch("work", &base, false).unwrap();
        git.repo.set_head("refs/heads/work").unwrap();
        let sig = git2::Signature::now("t", "t@example.invalid").unwrap();
        let ahead = git
            .repo
            .commit(
                Some("HEAD"),
                &sig,
                &sig,
                "ahead",
                &base.tree().unwrap(),
                &[&base],
            )
            .unwrap();
        assert_ne!(ahead, head);
        // `DISCIPLINE_BASE_REF` turns the default branch lookup off.
        if std::env::var_os("DISCIPLINE_BASE_REF").is_none() {
            let (name, tip) = history_tip(&git.repo, None).unwrap();
            assert_eq!((name.as_str(), tip), ("main", head));
        }
    }

    /// Each field of a `CommitDetail` comes from the part of the commit it is named for.
    #[test]
    fn commit_detail_reads_author_committer_message_and_parents() {
        let (_dir, git, _) = repo_with_base_file();
        let base = git.repo.find_commit(git.base.unwrap()).unwrap();
        let author = git2::Signature::now("An Author", "author@example.invalid").unwrap();
        let committer = git2::Signature::now("A Committer", "committer@example.invalid").unwrap();
        let tree = base.tree().unwrap();
        let oid = git
            .repo
            .commit_create_buffer(
                &author,
                &committer,
                "subject\n\nbody: \u{e9}\n",
                &tree,
                &[&base, &base],
            )
            .map(|buf| {
                git.repo
                    .odb()
                    .unwrap()
                    .write(git2::ObjectType::Commit, &buf)
                    .unwrap()
            })
            .unwrap();
        let detail = CommitDetail::of(&git.repo.find_commit(oid).unwrap());
        assert_eq!(
            detail,
            CommitDetail {
                sha: oid.to_string(),
                author_name: "An Author".to_string(),
                author_email: "author@example.invalid".to_string(),
                message: "subject\n\nbody: \u{e9}\n".to_string(),
                parent_count: 2,
            }
        );
        // A message that is not UTF-8 is read with U+FFFD, never as empty.
        let raw = format!(
            "tree {}\nauthor a <a@example.invalid> 0 +0000\ncommitter c <c@example.invalid> 0 +0000\n\n",
            tree.id()
        );
        let mut bytes = raw.into_bytes();
        bytes.extend_from_slice(b"caf\xe9 subject\n");
        let odd = git
            .repo
            .odb()
            .unwrap()
            .write(git2::ObjectType::Commit, &bytes)
            .unwrap();
        let detail = CommitDetail::of(&git.repo.find_commit(odd).unwrap());
        assert_eq!(detail.message, "caf\u{fffd} subject\n");
        assert_eq!((detail.parent_count, detail.author_name.as_str()), (0, "a"));
    }

    #[cfg(unix)]
    #[test]
    fn oversized_files_and_blobs_are_rejected_before_allocation() {
        let (dir, git, _) = repo_with_base_file();
        let huge_path = dir.path().join("huge.txt");
        let f = std::fs::File::create(&huge_path).unwrap();
        f.set_len(MAX_SOURCE_FILE_BYTES + 1).unwrap();
        drop(f);
        let err = git.head_bytes("huge.txt").unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("exceeding MAX_SOURCE_FILE_BYTES"), "{msg}");
    }

    #[cfg(unix)]
    #[test]
    fn step15_head_bytes_rejects_parent_dir_traversal_and_detects_toctou_swap() {
        let (dir, git, _) = repo_with_base_subdir();
        // 1. Parent-directory (`..`) components in path must be rejected, never resolved.
        assert!(
            git.head_bytes("sub/../sub/a.txt").is_err(),
            "parent-dir traversal in head_bytes must fail closed"
        );

        // 2. TOCTOU swap between pre-open metadata check and File::open must be detected and fail closed.
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.txt");
        std::fs::write(&secret, "secret\n").unwrap();

        let target = dir.path().join("sub/a.txt");
        let res = read_verified_worktree_bytes(dir.path(), "sub/a.txt", "sub/a.txt", || {
            std::fs::remove_file(&target).unwrap();
            std::os::unix::fs::symlink(&secret, &target).unwrap();
        });
        assert!(
            res.is_err(),
            "TOCTOU symlink swap during open must fail closed, got {res:?}"
        );

        // 3. Even an in-repo file replacement between precheck and open (inode change) must be detected.
        std::fs::remove_file(&target).unwrap();
        std::fs::write(&target, "original\n").unwrap();
        let replacement = dir.path().join("sub/replacement.txt");
        std::fs::write(&replacement, "replaced\n").unwrap();
        let res_inode = read_verified_worktree_bytes(dir.path(), "sub/a.txt", "sub/a.txt", || {
            std::fs::rename(&replacement, &target).unwrap();
        });
        assert!(
            res_inode.is_err(),
            "TOCTOU inode replacement during open must fail closed, got {res_inode:?}"
        );
    }

    #[test]
    fn step20_submodule_pointer_deltas_detected_and_reported() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        let sig = git2::Signature::now("Test", "test@example.invalid").unwrap();

        let oid_a = Oid::from_str("1111111111111111111111111111111111111111").unwrap();
        let oid_b = Oid::from_str("2222222222222222222222222222222222222222").unwrap();

        let base_commit = {
            let mut tb = repo.treebuilder(None).unwrap();
            tb.insert("submod", oid_a, 0o160000).unwrap();
            let base_tree_id = tb.write().unwrap();
            let tree = repo.find_tree(base_tree_id).unwrap();
            repo.commit(Some("HEAD"), &sig, &sig, "base", &tree, &[])
                .unwrap()
        };

        {
            let mut index = repo.index().unwrap();
            index
                .add(&git2::IndexEntry {
                    ctime: git2::IndexTime::new(0, 0),
                    mtime: git2::IndexTime::new(0, 0),
                    dev: 0,
                    ino: 0,
                    mode: 0o160000,
                    uid: 0,
                    gid: 0,
                    file_size: 0,
                    id: oid_b,
                    flags: 0,
                    flags_extended: 0,
                    path: b"submod".to_vec(),
                })
                .unwrap();
            index.write().unwrap();
        }

        let mut git = GitCtx::for_test(repo, Some(base_commit));
        git.staged = true;
        let deltas = git.changed_submodule_deltas().unwrap();
        assert_eq!(deltas.len(), 1);
        assert_eq!(deltas[0].path, "submod");
        assert_eq!(
            deltas[0].old_oid.as_deref(),
            Some(oid_a.to_string().as_str())
        );
        assert_eq!(
            deltas[0].new_oid.as_deref(),
            Some(oid_b.to_string().as_str())
        );
        assert_eq!(deltas[0].kind, ChangeKind::Modified);
    }

    /// The patch is the change in `git diff`'s form, over the sides the gates read: the
    /// working tree under a plain run, the index under `--staged`.
    #[test]
    fn patch_prints_the_change_as_git_diff_does_from_the_sides_the_gates_read() {
        let (_dir, git) = super::test_support::repo_with_changed_file(
            "src/lib.rs",
            "fn a() {}\n",
            "fn a() {}\nfn b() {}\n",
        );
        let text = String::from_utf8(git.patch().unwrap()).unwrap();
        for line in [
            "diff --git a/src/lib.rs b/src/lib.rs\n",
            "--- a/src/lib.rs\n",
            "+++ b/src/lib.rs\n",
            "@@ -1 +1,2 @@\n",
            " fn a() {}\n",
            "+fn b() {}\n",
        ] {
            assert!(text.contains(line), "{line:?} not in {text}");
        }
        // Control: nothing changed, nothing printed.
        let (_same, git) =
            super::test_support::repo_with_changed_file("src/lib.rs", "fn a() {}\n", "fn a() {}\n");
        assert!(git.patch().unwrap().is_empty());

        // Staged in the index, then changed again in the working tree.
        let (dir, _) =
            super::test_support::repo_with_files(&[("a.txt", "one\n")], &[("a.txt", "two\n")]);
        std::fs::write(dir.path().join("a.txt"), "three\n").unwrap();
        let side = |staged: bool| {
            let repo = git2::Repository::open(dir.path()).unwrap();
            let base = repo.head().unwrap().peel_to_commit().unwrap().id();
            let git = if staged {
                super::GitCtx::for_test_staged(repo, Some(base))
            } else {
                super::GitCtx::for_test(repo, Some(base))
            };
            String::from_utf8(git.patch().unwrap()).unwrap()
        };
        let (index, worktree) = (side(true), side(false));
        assert!(
            index.contains("+two\n") && !index.contains("+three"),
            "{index}"
        );
        assert!(
            worktree.contains("+three\n") && !worktree.contains("+two"),
            "{worktree}"
        );
    }
}
