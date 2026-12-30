use crate::config::{
    split_list, split_phrase_list, DisciplineConfig, Overrides, HOSTNAME_DENYLIST_ENV,
    TERM_DENYLIST_ENV,
};
use crate::style;
use anyhow::{bail, Context as _, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::{Path, PathBuf};

#[derive(Parser, Debug)]
#[command(name = "discipline")]
#[command(version, about = "Universal CI/CD gatekeeper and AI coding agent diff sentinel", long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand, Debug)]
#[allow(clippy::large_enum_variant)]
pub enum Commands {
    /// Run the configured gates. Exit 0 = pass, 1 = violations, 2 = could not check
    Check(CheckArgs),
    /// Shorthand for checking uncommitted or working tree changes against HEAD
    Diff(DiffArgs),
    /// Record or manage grandfathered finding baselines
    Baseline(BaselineArgs),
    /// Write a minimal discipline.toml: gates run at their built-in defaults; commented examples show what to change
    Init(InitArgs),
    /// List every gate: id, suite, availability, and effective state
    Gates(GatesArgs),
    /// Print the JSON Schema for discipline.toml
    Schema,
    /// Run the embedded negative / positive controls against this binary
    SelfTest,
    /// Generate shell completion script to stdout (bash, zsh, fish, powershell, elvish)
    Completions(CompletionsArgs),
    /// Generate or check reference docs and schemas against sources of truth
    #[command(hide = true)]
    Docs(DocsArgs),
    /// Install pre-commit hook in the local git repository
    InstallHooks(InstallHooksArgs),
    /// Run the gates inside a coding agent's edit loop (Claude Code, Codex, Cursor, Aider, Copilot CLI, agy, Qwen Code, OpenCode)
    Hook(HookArgs),
    /// Explain a gate: what it checks, its state here, and the directive that lifts a finding
    Explain(ExplainArgs),
    /// Replay the last N merged changes through a configuration: what it would have blocked
    Replay(ReplayArgs),
    /// List the escape hatches the last N merged changes carried: directives, configuration loosenings, baseline growth, inline markers
    Audit(AuditArgs),
    /// Serve the gates to an MCP client over stdio (read-only tools: check_diff, list_gates, explain_finding)
    Mcp,
    /// Benchmark tooling for the bench-regression gate
    Bench(BenchArgs),
    /// Check that the repository and its platform enforce discipline: workflows, CODEOWNERS, branch protection, and the local agent settings. Exit 0 = healthy, 1 = a failing check, 2 = could not check
    Doctor(DoctorArgs),
    /// Claim this worktree's branches for one agent session, so other worktrees' sessions do not move them (kept in the common git directory, never committed)
    Lease(LeaseArgs),
}

#[derive(Args, Debug)]
pub struct BenchArgs {
    #[command(subcommand)]
    pub command: BenchCommand,
}

#[derive(Subcommand, Debug)]
pub enum BenchCommand {
    /// Derive paired-ratio noise floors and baseline ratios from repeated same-commit runs
    Derive(BenchDeriveArgs),
}

#[derive(Args, Debug)]
pub struct BenchDeriveArgs {
    /// `discipline-bench-ratio/v1` run files of the same code (at least two)
    #[arg(required = true, num_args = 2..)]
    pub runs: Vec<PathBuf>,

    /// Merge the derived platform entry into this ratio baseline file (created if absent)
    #[arg(long)]
    pub baseline: Option<PathBuf>,

    /// Accept runs of different commits (recorded in the baseline); only when the differences cannot move a number
    #[arg(long)]
    pub allow_mixed_commits: bool,

    /// Derived cell floors above this percentage are reported but not gated
    #[arg(long, default_value_t = crate::guards::perf::paired_ratio::DEFAULT_CEILING_PCT)]
    pub ceiling_pct: f64,
}

impl Commands {
    pub fn name(&self) -> &'static str {
        match self {
            Commands::Check(_) => "check",
            Commands::Diff(_) => "diff",
            Commands::Baseline(_) => "baseline",
            Commands::Init(_) => "init",
            Commands::Gates(_) => "gates",
            Commands::Schema => "schema",
            Commands::SelfTest => "self-test",
            Commands::Completions(_) => "completions",
            Commands::Docs(_) => "docs",
            Commands::InstallHooks(_) => "install-hooks",
            Commands::Hook(_) => "hook",
            Commands::Mcp => "mcp",
            Commands::Replay(_) => "replay",
            Commands::Audit(_) => "audit",
            Commands::Explain(_) => "explain",
            Commands::Bench(_) => "bench",
            Commands::Doctor(_) => "doctor",
            Commands::Lease(_) => "lease",
        }
    }
}

#[derive(Args, Debug, Clone)]
pub struct CompletionsArgs {
    /// Target shell for completion script
    #[arg(value_enum)]
    pub shell: clap_complete::Shell,
}

#[derive(Args, Debug, Clone)]
pub struct InstallHooksArgs {
    /// Overwrite existing pre-commit hook if present
    #[arg(short, long)]
    pub force: bool,
}

#[derive(Args, Debug)]
pub struct ReplayArgs {
    /// Number of first-parent commits (merged changes) to replay, newest first
    #[arg(long)]
    pub last: usize,

    /// Branch whose history is replayed (default: origin's default branch, else main / master)
    #[arg(long = "ref")]
    pub reference: Option<String>,

    /// Configuration under test (default: discipline.toml in the working tree)
    #[arg(short, long)]
    pub config: Option<PathBuf>,

    /// Print the summary as JSON (the same as `--format json`)
    #[arg(long)]
    pub json: bool,

    /// Output format: `text`, `json`, or `html` (one self-contained page, each change linked to the forge)
    #[arg(long, value_enum, default_value_t = AuditFormat::Text)]
    pub format: AuditFormat,

    /// Write the output to this file instead of stdout
    #[arg(short, long)]
    pub output: Option<PathBuf>,

    /// Check every change again: read no verdict from the replay cache and record none
    #[arg(long)]
    pub no_cache: bool,

    /// Changes checked at once (default: one per core, at most 4)
    #[arg(long, value_name = "N")]
    pub jobs: Option<usize>,
}

/// The output format of `audit` and `replay`.
#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditFormat {
    Text,
    Json,
    Html,
}

#[derive(Args, Debug)]
pub struct AuditArgs {
    /// Number of first-parent commits (merged changes) to audit, newest first
    #[arg(long)]
    pub last: usize,

    /// Branch whose history is audited (default: origin's default branch, else main / master)
    #[arg(long = "ref")]
    pub reference: Option<String>,

    /// Print the records as JSON (the same as `--format json`)
    #[arg(long)]
    pub json: bool,

    /// Output format: `text`, `json`, or `html` (one self-contained page)
    #[arg(long, value_enum, default_value_t = AuditFormat::Text)]
    pub format: AuditFormat,

    /// Write the output to this file instead of stdout
    #[arg(short, long)]
    pub output: Option<PathBuf>,

    /// Read each change's merged pull request from the forge (its body's directives, and
    /// whether another login approved it); needs a token that can read pull requests
    #[arg(long)]
    pub forge: bool,

    /// Include each directive's reason text (by default only its SHA-256 and length)
    #[arg(long)]
    pub reasons: bool,

    /// A `discipline replay --json` report of the same history: says which waivers lifted a
    /// finding and which lifted nothing
    #[arg(long, value_name = "FILE")]
    pub replay: Option<PathBuf>,

    /// Draw this many of the audited changes for a person to review after merge,
    /// stratified by exception, authority file, tests removed and the rest, and list them
    /// with links
    #[arg(long, value_name = "N")]
    pub sample: Option<usize>,

    /// The seed of the `--sample` draw: the same seed draws the same changes from the same
    /// history
    #[arg(long, value_name = "S", default_value_t = 0, requires = "sample")]
    pub seed: u64,

    /// A TOML file of review outcomes the reviewer writes and commits (`[[outcome]]` with
    /// `change` and `verdict` = `escape` or `clean`): reports k escaped of n reviewed with
    /// a Wilson 95% interval. Never written by discipline
    #[arg(long, value_name = "FILE", requires = "sample")]
    pub outcomes: Option<PathBuf>,
}

#[derive(Args, Debug)]
pub struct ExplainArgs {
    /// A gate id (`assertion-reduction`) or a finding line naming `[gate-id]`
    pub query: String,

    #[command(flatten)]
    pub config: ConfigArgs,
}

#[derive(Args, Debug)]
pub struct HookArgs {
    #[command(subcommand)]
    pub command: HookCommand,
}

#[derive(Args, Debug)]
pub struct LeaseArgs {
    #[command(subcommand)]
    pub command: LeaseCommand,
}

#[derive(Subcommand, Debug)]
pub enum LeaseCommand {
    /// Take or refresh this worktree's lease. A branch another worktree's live lease claims is refused unless --steal
    Take(LeaseTakeArgs),
    /// Remove this worktree's lease
    Release,
    /// List every worktree's lease and whether it is live
    List(LeaseListArgs),
    /// Whether a branch is claimed by another worktree's live lease. Exit 0 = free (or ours), 1 = claimed by another worktree, 2 = could not check
    Check(LeaseCheckArgs),
    /// Install the reference-transaction git hook that refuses a branch update another worktree's live lease claims (an existing hook is never rewritten)
    InstallGuard,
    /// The reference-transaction hook's body: reads the updates on stdin and exits 1, aborting the transaction, when one moves a branch another worktree's live lease claims
    #[command(hide = true)]
    Guard(LeaseGuardArgs),
}

#[derive(Args, Debug)]
pub struct LeaseGuardArgs {
    /// The transaction state git passes (prepared, committed, aborted); only `prepared` is checked
    pub state: String,
}

#[derive(Args, Debug)]
pub struct LeaseTakeArgs {
    /// A branch to claim (repeatable; default: the branch checked out here)
    #[arg(long = "branch")]
    pub branches: Vec<String>,
    /// The agent working here (claude-code, copilot, agy, ...)
    #[arg(long, default_value = "unknown")]
    pub agent: String,
    /// The agent's session id
    #[arg(long, default_value = "")]
    pub session: String,
    /// Seconds the lease stays live without a refresh
    #[arg(long, default_value_t = crate::lease::DEFAULT_TTL_SECS)]
    pub ttl: u64,
    /// Take branches another worktree's live lease claims, removing them from that lease (it is said, never silent)
    #[arg(long)]
    pub steal: bool,
}

#[derive(Args, Debug)]
pub struct LeaseListArgs {
    /// Print the leases as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct LeaseCheckArgs {
    /// The branch to check
    #[arg(long)]
    pub branch: String,
}

#[derive(Subcommand, Debug)]
pub enum HookCommand {
    /// Check the change so far and answer in the agent's hook contract (reads the hook payload on stdin)
    Run(HookRunArgs),
    /// Write the agent's hook configuration at the repository root (or, with --user, the user-level one); an existing file is never rewritten
    Install(HookInstallArgs),
    /// Print this repository's hook records (<git dir>/discipline/hook-observe.log): time, agent, event, mode, binary version, decision, exit code and finding counts, oldest first
    Log(HookLogArgs),
}

#[derive(Args, Debug)]
pub struct HookLogArgs {
    /// Print each record as one JSON object per line
    #[arg(long)]
    pub json: bool,

    /// Print only the last N records
    #[arg(long, value_name = "N")]
    pub last: Option<usize>,
}

#[derive(Args, Debug)]
pub struct HookRunArgs {
    /// The agent whose hook contract to answer in
    #[arg(long, value_enum)]
    pub agent: crate::hook::Agent,

    /// Base to measure the change against (default: DISCIPLINE_BASE_REF or the CI base, else the merge base with origin's default branch, else main / master / trunk)
    #[arg(short, long)]
    pub base: Option<String>,

    /// Pass silently unless the working directory (for the pre-tool and session-start events, the payload's directory) is in a git repository with a discipline.toml at its root (for a user-level hook, which runs in every folder)
    #[arg(long)]
    pub if_configured: bool,

    /// Observe mode: run the check but never block; what would have blocked is said on stderr and appended to <git dir>/discipline/hook-observe.log
    #[arg(long)]
    pub observe: bool,

    /// Print every non-blocking warning in full instead of eliding warnings unchanged since the previous report in the same session
    #[arg(short, long)]
    pub verbose: bool,

    /// The hook event: `pre-tool` checks the tool call on stdin before it runs (an edit into another worktree, into a worktree another session leases, into forbidden_paths, or to a base-side file under locked_paths is refused); `session-start` takes this worktree's lease for the session on stdin (never blocks); `stop` judges the end of a turn on stdin (the OpenCode plugin's payload); the default checks the change so far
    #[arg(long, value_enum, default_value_t = HookEvent::Check)]
    pub event: HookEvent,

    /// Files an agent appends to the command (Aider's lint-cmd); ignored, the whole change is checked
    #[arg(hide = true, trailing_var_arg = true)]
    pub files: Vec<String>,
}

/// Which hook event `hook run` answers.
#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookEvent {
    /// After an edit or at the end of a turn: check the change so far
    Check,
    /// Before a tool runs: refuse an edit outside this session's worktree or a repeated loop call
    PreTool,
    /// After a tool runs: record a passing verification command on the current working-tree digest
    PostTool,
    /// When a session starts: take this worktree's lease for it (never blocks)
    SessionStart,
    /// At the end of a turn: judge the turn on stdin (the OpenCode plugin sends the final message it read from the event stream)
    Stop,
}

#[derive(Args, Debug)]
#[command(group(clap::ArgGroup::new("force_prereq").args(["upgrade", "enforce"])))]
pub struct HookInstallArgs {
    /// The agent to configure
    #[arg(long, value_enum)]
    pub agent: crate::hook::Agent,

    /// Write the user-level hook instead (copilot: ~/.copilot/hooks/discipline.json, or under COPILOT_HOME), which runs in every folder but checks only repositories with a discipline.toml
    #[arg(long)]
    pub user: bool,

    /// Write the hook commands in observe mode (hook run --observe): the agent is never blocked while a hook is rolled out
    #[arg(long, conflicts_with = "enforce")]
    pub observe: bool,

    /// Write the hook commands in enforcing mode: rewrites a file an earlier release generated in observe mode to enforcing mode (refuses an edited file without --force)
    #[arg(long, conflicts_with = "observe")]
    pub enforce: bool,

    /// Also write .github/workflows/copilot-setup-steps.yml, which installs discipline for Copilot cloud agent (copilot only)
    #[arg(long, conflicts_with = "user")]
    pub cloud_agent: bool,
    /// Rewrite a file an earlier discipline release generated to this release: one with the
    /// `Written by \`discipline hook install\`` header (the Claude Code bootstrap, the Copilot
    /// setup step, the OpenCode plugin) whose digest line matches its content, or a JSON hook
    /// file holding only the entries a release writes. A hook file keeps its mode (observe or
    /// enforcing; --observe can only turn observe mode on; --enforce switches to enforcing) and a JSON file its longer check
    /// timeout. Any other file is left as it is, with the difference printed and exit 1: one
    /// edited after it was written, one an earlier release wrote without a digest, and a JSON
    /// file with hooks or settings of its own whose discipline entries differ (see --force).
    /// With --user, the same for the user-level file
    #[arg(long)]
    pub upgrade: bool,

    /// With --upgrade or --enforce, also rewrite a file that cannot be told from an edited one, and print
    /// what was discarded. In a JSON hook file with hooks or settings of its own, only the
    /// discipline entries are replaced. A bootstrap pinned with --pin-sums is still never
    /// replaced by an unpinned one
    #[arg(long, requires = "force_prereq")]
    pub force: bool,

    /// Seconds the agent gives each check before killing it (agy, qwen, copilot; default: agy 300, the others 120). Raise it on a machine where a check can run long
    #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u32).range(1..=86400))]
    pub timeout: Option<u32>,

    /// A release's SHA256SUMS, verified (`gh attestation verify`): the Claude Code bootstrap checks its download against the linux-musl digests in it instead of fetching SHA256SUMS from the release (claude-code only)
    #[arg(long, value_name = "FILE", conflicts_with = "user")]
    pub pin_sums: Option<std::path::PathBuf>,
}

#[derive(Args, Debug, Clone)]
pub struct DocsArgs {
    /// Check that reference documentation is up to date with sources
    #[arg(long, conflicts_with = "write")]
    pub check: bool,

    /// Regenerate and write reference documentation across the repository
    #[arg(long, conflicts_with = "check")]
    pub write: bool,
}

#[derive(Args, Debug, Clone)]
pub struct ConfigArgs {
    /// Path to discipline.toml. An absent default file = built-in defaults (`discipline gates`
    /// lists them); any other path that does not exist is an error (exit 2)
    #[arg(
        short,
        long,
        default_value = "discipline.toml",
        env = "DISCIPLINE_CONFIG"
    )]
    pub config: PathBuf,

    /// Inline TOML merged over the file (tables merge, lists append, scalars replace)
    #[arg(long, env = "DISCIPLINE_CONFIG_OVERRIDE", hide_env_values = true)]
    pub config_override: Option<String>,

    /// Gate ids to force on (comma separated)
    #[arg(long, value_delimiter = ',', env = "DISCIPLINE_ENABLE")]
    pub enable: Vec<String>,

    /// Gate ids to force off (comma separated)
    #[arg(long, value_delimiter = ',', env = "DISCIPLINE_DISABLE")]
    pub disable: Vec<String>,
}

#[derive(Args, Debug)]
pub struct CheckArgs {
    #[command(flatten)]
    pub config: ConfigArgs,

    /// Which check suite to run
    #[arg(short, long, value_enum, default_value_t = SuiteChoice::All)]
    pub suite: SuiteChoice,

    /// Base branch or commit to measure the change against (auto-detected in CI if omitted)
    #[arg(short, long, env = "DISCIPLINE_BASE_REF")]
    pub base: Option<String>,

    /// Specific commit to inspect, against its parent <sha>~1; it must be the commit checked out (exit 2 otherwise)
    #[arg(long, conflicts_with = "commit_range", conflicts_with = "staged")]
    pub commit: Option<String>,

    /// Commit range to inspect (<before>..<after> or <before>...<after>); <after>, when given, must be the commit checked out (exit 2 otherwise)
    #[arg(long, conflicts_with = "commit", conflicts_with = "staged")]
    pub commit_range: Option<String>,

    /// Inspect the index against HEAD instead (pre-commit hook mode)
    #[arg(long, conflicts_with = "commit", conflicts_with = "commit_range")]
    pub staged: bool,

    /// File holding the PR body or commit message (override directives, hygiene scanning).
    /// With neither this flag nor DISCIPLINE_PR_BODY_FILE, the body is read from the PR_BODY
    /// environment variable
    #[arg(
        long,
        visible_alias = "commit-msg-file",
        env = "DISCIPLINE_PR_BODY_FILE"
    )]
    pub pr_body_file: Option<PathBuf>,

    /// PR title for PR-level hygiene checks (e.g. issue-link).
    /// Falls back to the PR_TITLE environment variable
    #[arg(long, env = "PR_TITLE")]
    pub pr_title: Option<String>,

    /// Treat warnings as failures
    #[arg(long, env = "DISCIPLINE_FAIL_ON_WARNINGS")]
    pub fail_on_warnings: bool,

    /// Treat the overrides a change writes as failures (requires human sign-off)
    #[arg(long, env = "DISCIPLINE_FAIL_ON_OVERRIDES")]
    pub fail_on_overrides: bool,

    /// Advisory mode: run all checks and emit reports, but exit code 0 even if violations occur
    #[arg(long, env = "DISCIPLINE_ADVISORY")]
    pub advisory: bool,

    /// Post the report as one pull-request comment, edited on every run (needs a token that can write comments; off by default)
    #[arg(long, env = "DISCIPLINE_COMMENT")]
    pub comment: bool,

    /// Which side's discipline.toml judges the change. `base` reads it from the base ref,
    /// so a policy edit takes effect once merged; `config-integrity` still reports it
    #[arg(
        long,
        value_enum,
        default_value = "head",
        env = "DISCIPLINE_POLICY_FROM"
    )]
    pub policy_from: PolicyFrom,

    /// Base policy shared across repositories, in the shape of discipline.toml: the
    /// repository's file is read over it and may only tighten it (a loosening refuses the
    /// run). Unreadable, not loading, or inside the repository without a pin: exit 2
    #[arg(
        long,
        value_name = "FILE",
        env = "DISCIPLINE_BASE_POLICY",
        value_parser = parse_path
    )]
    pub base_policy: Option<PathBuf>,

    /// SHA-256 (64 hex digits) the base policy file must hash to; a mismatch is exit 2.
    /// Required for a base policy inside the repository
    #[arg(long, value_name = "HEX", env = "DISCIPLINE_BASE_POLICY_SHA256")]
    pub base_policy_sha256: Option<String>,

    /// Actor executing the check (for actor-aware override authorization).
    /// Falls back to DISCIPLINE_ACTOR, GITHUB_ACTOR, GITEA_ACTOR, FORGEJO_ACTOR, GITLAB_USER_LOGIN
    #[arg(long, env = "DISCIPLINE_ACTOR")]
    pub actor: Option<String>,

    /// Comma-separated list of allowed directive sources (pr-body, commits, merged-pr-body)
    #[arg(long, env = "DISCIPLINE_DIRECTIVE_SOURCES", value_delimiter = ',')]
    pub directive_sources: Vec<String>,

    /// Trust the workspace and disable libgit2 repository owner validation (off by default, or set DISCIPLINE_TRUST_WORKSPACE=1)
    #[arg(long)]
    pub trust_workspace: bool,

    /// Suppress output on success (only print output when violations are found)
    #[arg(short, long)]
    pub quiet: bool,

    /// Output format
    #[arg(short, long, value_enum, default_value_t = OutputFormat::Terminal)]
    pub format: OutputFormat,

    /// Also write the JSON report to this path, whatever --format is
    #[arg(long)]
    pub json_out: Option<PathBuf>,

    /// Add a `timings` object to the JSON report: wall time per gate and per shared phase,
    /// and counts of the work behind it (or set DISCIPLINE_TIMINGS=1). Never part of a
    /// verdict, a baseline or a replay comparison
    #[arg(long)]
    pub timings: bool,

    /// Write the formatted report to this path
    #[arg(short = 'o', long = "output-file")]
    pub output_file: Option<PathBuf>,

    /// Print at most this many lines of the terminal report on stdout, then one line saying
    /// how many were left out. Only the terminal format's stdout is cut; --json-out,
    /// --output-file and the other report files stay complete
    #[arg(long, env = "DISCIPLINE_MAX_REPORT_LINES")]
    pub max_report_lines: Option<usize>,

    /// Write GitLab Code Quality JSON report to this path
    #[arg(long, env = "DISCIPLINE_REPORT_GITLAB")]
    pub report_gitlab: Option<PathBuf>,

    /// Write JUnit XML report to this path
    #[arg(long, env = "DISCIPLINE_REPORT_JUNIT")]
    pub report_junit: Option<PathBuf>,

    /// Write SARIF report to this path
    #[arg(long, env = "DISCIPLINE_REPORT_SARIF")]
    pub report_sarif: Option<PathBuf>,

    /// Expected host or runner provenance tag for benchmark artifacts
    #[arg(long = "bench-provenance", env = "DISCIPLINE_BENCH_PROVENANCE")]
    pub bench_provenance: Option<String>,

    /// Allow benchmark comparison across mismatched host/runner provenance tags
    #[arg(
        long = "allow-cross-host-bench",
        env = "DISCIPLINE_ALLOW_CROSS_HOST_BENCH"
    )]
    pub allow_cross_host_bench: bool,

    /// In-job base benchmark result file for bench-regression dual-mode
    #[arg(long = "bench-base-file", env = "DISCIPLINE_BENCH_BASE_FILE")]
    pub bench_base_file: Option<PathBuf>,

    /// In-job head benchmark result file for bench-regression dual-mode
    #[arg(long = "bench-head-file", env = "DISCIPLINE_BENCH_HEAD_FILE")]
    pub bench_head_file: Option<PathBuf>,

    /// In-job base test report XML file for test-floor identity ratcheting
    #[arg(long = "test-base-report", env = "DISCIPLINE_TEST_BASE_REPORT", value_parser = parse_path)]
    pub test_base_report: Option<PathBuf>,

    /// In-job head test report XML file for test-floor identity ratcheting
    #[arg(long = "test-head-report", env = "DISCIPLINE_TEST_HEAD_REPORT", value_parser = parse_path)]
    pub test_head_report: Option<PathBuf>,

    /// Test report XML file path (relative to repo root) for test-floor identity ratcheting
    #[arg(long = "test-report", env = "DISCIPLINE_TEST_REPORT", value_parser = parse_path)]
    pub test_report: Option<PathBuf>,

    /// Path to grandfathering baseline file (defaults to discipline-baseline.toml if present)
    #[arg(long)]
    pub baseline_file: Option<PathBuf>,

    /// Ignore grandfathering baseline even if present
    #[arg(long)]
    pub no_baseline: bool,
}

#[derive(Args, Debug)]
pub struct DiffArgs {
    #[command(flatten)]
    pub config: ConfigArgs,

    /// Which check suite to run
    #[arg(short, long, value_enum, default_value_t = SuiteChoice::All)]
    pub suite: SuiteChoice,

    /// Base branch or commit ref to compare against (defaults to HEAD for uncommitted changes)
    #[arg(short, long)]
    pub base: Option<String>,

    /// Output format
    #[arg(short, long, value_enum, default_value_t = OutputFormat::Terminal)]
    pub format: OutputFormat,

    /// Also write the JSON report to this path, whatever --format is
    #[arg(long)]
    pub json_out: Option<PathBuf>,

    /// Write the formatted report to this path
    #[arg(short = 'o', long = "output-file")]
    pub output_file: Option<PathBuf>,

    /// Write GitLab Code Quality JSON report to this path
    #[arg(long, env = "DISCIPLINE_REPORT_GITLAB")]
    pub report_gitlab: Option<PathBuf>,

    /// Write JUnit XML report to this path
    #[arg(long, env = "DISCIPLINE_REPORT_JUNIT")]
    pub report_junit: Option<PathBuf>,

    /// Write SARIF report to this path
    #[arg(long, env = "DISCIPLINE_REPORT_SARIF")]
    pub report_sarif: Option<PathBuf>,

    /// Path to grandfathering baseline file (defaults to discipline-baseline.toml if present)
    #[arg(long)]
    pub baseline_file: Option<PathBuf>,

    /// Ignore grandfathering baseline even if present
    #[arg(long)]
    pub no_baseline: bool,

    /// Trust the workspace and disable libgit2 repository owner validation (off by default, or set DISCIPLINE_TRUST_WORKSPACE=1)
    #[arg(long)]
    pub trust_workspace: bool,

    /// Advisory mode: run checks and emit reports, but exit 0 even if violations are found
    #[arg(long, env = "DISCIPLINE_ADVISORY")]
    pub advisory: bool,
}

#[derive(Args, Debug, Clone)]
pub struct BaselineArgs {
    #[command(flatten)]
    pub config: ConfigArgs,

    /// Record current findings to the baseline file
    #[arg(long)]
    pub write: bool,

    /// Rewrite an older baseline to version 3: a version-1 file's entries that a current
    /// finding still matches are kept under their finding codes and stale ones dropped, a
    /// version-2 file's entries are kept, and the per-file assertion counts are seeded.
    /// Commit the result in a change of its own, which `config-integrity` accepts
    /// without a directive. With no baseline file there is nothing to migrate:
    /// it says so and exits 0; a file that cannot be read exits 2.
    #[arg(long, conflicts_with_all = ["write", "base", "whole_tree"])]
    pub migrate: bool,

    /// Path to grandfathering baseline file (defaults to discipline-baseline.toml)
    #[arg(long, default_value = "discipline-baseline.toml")]
    pub baseline_file: PathBuf,

    /// Base branch or commit ref to compare against
    #[arg(short, long, env = "DISCIPLINE_BASE_REF")]
    pub base: Option<String>,

    /// Specific suite to run: all, agent-guard, hygiene, integrity ...
    #[arg(short, long, value_enum, default_value_t = SuiteChoice::All)]
    pub suite: SuiteChoice,

    /// Record every pre-existing finding in the tree, not just the diff.
    /// Use when adopting discipline on an existing repository; conflicts with --base
    #[arg(long, conflicts_with = "base")]
    pub whole_tree: bool,

    /// Also record warnings and notes. By default only findings that would
    /// block under the current configuration are recorded: `error`, plus
    /// `warning` under --fail-on-warnings
    #[arg(long)]
    pub all_severities: bool,

    /// Treat warnings as blocking when choosing what to record (same switch
    /// as `check --fail-on-warnings`)
    #[arg(long, env = "DISCIPLINE_FAIL_ON_WARNINGS")]
    pub fail_on_warnings: bool,

    /// Trust the workspace and disable libgit2 repository owner validation
    #[arg(long)]
    pub trust_workspace: bool,
}

#[derive(Args, Debug)]
pub struct InitArgs {
    /// Name of the project (defaults to current directory name)
    #[arg(short, long)]
    pub name: Option<String>,
    /// Write a profile's keys: `observe` (the defaults in advisory mode) or `agent-guard` (the human-review controls for coding agents; docs/CONFIGURATION.md, Init Profiles)
    #[arg(long, value_enum)]
    pub profile: Option<crate::init::Profile>,
    /// With `--profile agent-guard`: a login, other than the agents', whose approval lets a directive apply and whose comment ratifies a policy edit (repeatable). Without one, `require_approval` and `ratified-paths` are not written
    #[arg(long = "reviewer", value_name = "LOGIN")]
    pub reviewers: Vec<String>,
    /// With `--profile agent-guard`: a login the coding agents use, which never ratifies (repeatable)
    #[arg(long = "agent-login", value_name = "LOGIN")]
    pub agent_logins: Vec<String>,
}

#[derive(Args, Debug)]
pub struct DoctorArgs {
    /// Branch whose protection is checked (default: the repository's default branch)
    #[arg(long)]
    pub branch: Option<String>,
    /// Repository path on the forge, e.g. OWNER/NAME (default: from the CI environment or the `origin` remote; set DISCIPLINE_FORGE for a self-hosted forge)
    #[arg(long)]
    pub repo: Option<String>,
    /// Check only local files; skip the platform API
    #[arg(long)]
    pub local_only: bool,
    /// Treat warnings as failures
    #[arg(long)]
    pub strict: bool,
    /// Output format
    #[arg(short, long, value_enum, default_value = "text")]
    pub format: DoctorFormat,
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoctorFormat {
    Text,
    Json,
}

#[derive(Args, Debug)]
pub struct GatesArgs {
    #[command(flatten)]
    pub config: ConfigArgs,
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuiteChoice {
    All,
    AgentGuard,
    Hygiene,
    Integrity,
    Quality,
    Verification,
    Bench,
    Research,
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputFormat {
    Terminal,
    GithubSummary,
    Json,
    Junit,
    Sarif,
    Gitlab,
    AgentPrompt,
}

/// Which side's configuration judges a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum PolicyFrom {
    /// The configuration in the working tree (the change's own copy).
    Head,
    /// The configuration on the base ref.
    Base,
}

fn parse_path(s: &str) -> Result<PathBuf, std::convert::Infallible> {
    Ok(PathBuf::from(s))
}

pub fn build_overrides(
    args: &ConfigArgs,
    extra_fail_on_overrides: Option<bool>,
    extra_directive_sources: Option<Vec<String>>,
) -> Overrides {
    Overrides {
        config_override: args
            .config_override
            .clone()
            .filter(|s| !s.trim().is_empty()),
        enable: args.enable.iter().flat_map(|s| split_list(s)).collect(),
        disable: args.disable.iter().flat_map(|s| split_list(s)).collect(),
        hostname_denylist: std::env::var(HOSTNAME_DENYLIST_ENV)
            .or_else(|_| std::env::var("DOCS_HOSTNAME_DENYLIST"))
            .map(|v| split_list(&v))
            .unwrap_or_default(),
        term_denylist: std::env::var(TERM_DENYLIST_ENV)
            .map(|v| split_phrase_list(&v))
            .unwrap_or_default(),
        directive_sources: extra_directive_sources,
        fail_on_overrides: extra_fail_on_overrides,
        base_policy: None,
    }
}

/// A base policy file (`check --base-policy`) and its content pin.
#[derive(Debug, Clone, Copy)]
pub struct BasePolicyArg<'a> {
    pub path: &'a Path,
    pub sha256: Option<&'a str>,
}

pub fn load_config(
    args: &ConfigArgs,
    repo_root: Option<&Path>,
    extra_fail_on_overrides: Option<bool>,
    extra_directive_sources: Option<Vec<String>>,
) -> Result<(DisciplineConfig, String)> {
    load_config_over(
        args,
        repo_root,
        extra_fail_on_overrides,
        extra_directive_sources,
        None,
    )
}

/// [`load_config`] with a base policy under the file.
pub fn load_config_over(
    args: &ConfigArgs,
    repo_root: Option<&Path>,
    extra_fail_on_overrides: Option<bool>,
    extra_directive_sources: Option<Vec<String>>,
    base_policy: Option<BasePolicyArg<'_>>,
) -> Result<(DisciplineConfig, String)> {
    let mut overrides = build_overrides(args, extra_fail_on_overrides, extra_directive_sources);
    // An empty value is no policy: the action passes an unset input as "". A pin with no
    // policy beside it pins nothing, and is refused rather than ignored.
    if let Some(arg) = base_policy.filter(|a| a.path.as_os_str().is_empty()) {
        if arg.sha256.is_some_and(|p| !p.trim().is_empty()) {
            bail!("--base-policy-sha256 is set but --base-policy names no file");
        }
    }
    if let Some(arg) = base_policy.filter(|a| !a.path.as_os_str().is_empty()) {
        let path = arg.path;
        // A relative path is the runner's, read from where the run was started.
        let resolved = if path.is_relative() {
            std::env::current_dir()
                .context("failed to read the working directory")?
                .join(path)
        } else {
            path.to_path_buf()
        };
        let policy = crate::base_policy::load(&resolved, arg.sha256, repo_root)?;
        overrides.base_policy = Some(policy.value);
    }
    let explicit = args.config != Path::new("discipline.toml");
    let resolved_path = match repo_root {
        Some(root) if !args.config.is_absolute() => root.join(&args.config),
        _ => args.config.clone(),
    };

    let config_path_for_ctx = if let Some(root) = repo_root {
        let root_canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let res_canon = resolved_path
            .canonicalize()
            .unwrap_or_else(|_| resolved_path.clone());
        if let Ok(rel) = res_canon.strip_prefix(&root_canon) {
            rel.to_string_lossy().replace('\\', "/")
        } else if let Ok(rel) = resolved_path.strip_prefix(root) {
            rel.to_string_lossy().replace('\\', "/")
        } else {
            args.config.to_string_lossy().replace('\\', "/")
        }
    } else {
        args.config.to_string_lossy().replace('\\', "/")
    };
    let config_path_for_ctx = config_path_for_ctx.trim_start_matches("./").to_string();

    if resolved_path.exists() {
        let bytes = std::fs::read(&resolved_path).with_context(|| {
            format!(
                "failed to read configuration file {}",
                resolved_path.display()
            )
        })?;
        if bytes.contains(&0) {
            bail!(
                "configuration file {} contains a NUL byte",
                resolved_path.display()
            );
        }
        let config = DisciplineConfig::resolve(Some(&resolved_path), &overrides)?;
        Ok((config, config_path_for_ctx))
    } else if explicit {
        bail!(
            "configuration file {} does not exist",
            args.config.display()
        );
    } else {
        eprintln!(
            "{} no discipline.toml; using built-in defaults (`discipline gates` shows which gates are on).",
            style::yellow("note:")
        );
        let config = DisciplineConfig::resolve(None, &overrides)?;
        Ok((config, config_path_for_ctx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn bench_derive_ceiling_default_matches_the_paired_ratio_constant() {
        // Drift guard, not a bug test: the clap default must stay equal to
        // `DEFAULT_CEILING_PCT` in `guards::perf::paired_ratio`.
        let cli = Cli::try_parse_from(["discipline", "bench", "derive", "a.json", "b.json"])
            .expect("bench derive parses");
        let Commands::Bench(args) = cli.command else {
            panic!("expected bench command");
        };
        let BenchCommand::Derive(derive) = args.command;
        assert_eq!(
            derive.ceiling_pct,
            crate::guards::perf::paired_ratio::DEFAULT_CEILING_PCT
        );
    }
}
