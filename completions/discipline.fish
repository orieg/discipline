# Print an optspec for argparse to handle cmd's options that are independent of any subcommand.
function __fish_discipline_global_optspecs
    string join \n h/help V/version
end

function __fish_discipline_needs_command
    # Figure out if the current invocation already has a command.
    set -l cmd (commandline -opc)
    set -e cmd[1]
    argparse -s (__fish_discipline_global_optspecs) -- $cmd 2>/dev/null
    or return
    if set -q argv[1]
        # Also print the command, so this can be used to figure out what it is.
        echo $argv[1]
        return 1
    end
    return 0
end

function __fish_discipline_using_subcommand
    set -l cmd (__fish_discipline_needs_command)
    test -z "$cmd"
    and return 1
    contains -- $cmd[1] $argv
end

complete -c discipline -n "__fish_discipline_needs_command" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_needs_command" -s V -l version -d 'Print version'
complete -c discipline -n "__fish_discipline_needs_command" -f -a "check" -d 'Run the configured gates. Exit 0 = pass, 1 = violations, 2 = could not check'
complete -c discipline -n "__fish_discipline_needs_command" -f -a "diff" -d 'Shorthand for checking uncommitted or working tree changes against HEAD'
complete -c discipline -n "__fish_discipline_needs_command" -f -a "baseline" -d 'Record or manage grandfathered finding baselines'
complete -c discipline -n "__fish_discipline_needs_command" -f -a "init" -d 'Write a minimal discipline.toml: gates run at their built-in defaults; commented examples show what to change'
complete -c discipline -n "__fish_discipline_needs_command" -f -a "gates" -d 'List every gate: id, suite, availability, and effective state'
complete -c discipline -n "__fish_discipline_needs_command" -f -a "schema" -d 'Print the JSON Schema for discipline.toml'
complete -c discipline -n "__fish_discipline_needs_command" -f -a "self-test" -d 'Run the embedded negative / positive controls against this binary'
complete -c discipline -n "__fish_discipline_needs_command" -f -a "completions" -d 'Generate shell completion script to stdout (bash, zsh, fish, powershell, elvish)'
complete -c discipline -n "__fish_discipline_needs_command" -f -a "docs" -d 'Generate or check reference docs and schemas against sources of truth'
complete -c discipline -n "__fish_discipline_needs_command" -f -a "install-hooks" -d 'Install pre-commit hook in the local git repository'
complete -c discipline -n "__fish_discipline_needs_command" -f -a "hook" -d 'Run the gates inside a coding agent\'s edit loop (Claude Code, Codex, Cursor, Aider, Copilot CLI, agy, Qwen Code, OpenCode)'
complete -c discipline -n "__fish_discipline_needs_command" -f -a "explain" -d 'Explain a gate: what it checks, its state here, and the directive that lifts a finding'
complete -c discipline -n "__fish_discipline_needs_command" -f -a "replay" -d 'Replay the last N merged changes through a configuration: what it would have blocked'
complete -c discipline -n "__fish_discipline_needs_command" -f -a "audit" -d 'List the escape hatches the last N merged changes carried: directives, configuration loosenings, baseline growth, inline markers'
complete -c discipline -n "__fish_discipline_needs_command" -f -a "mcp" -d 'Serve the gates to an MCP client over stdio (read-only tools: check_diff, list_gates, explain_finding)'
complete -c discipline -n "__fish_discipline_needs_command" -f -a "bench" -d 'Benchmark tooling for the bench-regression gate'
complete -c discipline -n "__fish_discipline_needs_command" -f -a "doctor" -d 'Check that the repository and its platform enforce discipline: workflows, CODEOWNERS, branch protection, and the local agent settings. Exit 0 = healthy, 1 = a failing check, 2 = could not check'
complete -c discipline -n "__fish_discipline_needs_command" -f -a "lease" -d 'Claim this worktree\'s branches for one agent session, so other worktrees\' sessions do not move them (kept in the common git directory, never committed)'
complete -c discipline -n "__fish_discipline_needs_command" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c discipline -n "__fish_discipline_using_subcommand check" -s c -l config -d 'Path to discipline.toml. An absent default file = built-in defaults (`discipline gates` lists them); any other path that does not exist is an error (exit 2)' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand check" -l config-override -d 'Inline TOML merged over the file (tables merge, lists append, scalars replace)' -r
complete -c discipline -n "__fish_discipline_using_subcommand check" -l enable -d 'Gate ids to force on (comma separated)' -r
complete -c discipline -n "__fish_discipline_using_subcommand check" -l disable -d 'Gate ids to force off (comma separated)' -r
complete -c discipline -n "__fish_discipline_using_subcommand check" -s s -l suite -d 'Which check suite to run' -r -f -a "all\t''
agent-guard\t''
hygiene\t''
integrity\t''
quality\t''
verification\t''
bench\t''
research\t''"
complete -c discipline -n "__fish_discipline_using_subcommand check" -s b -l base -d 'Base branch or commit to measure the change against (auto-detected in CI if omitted)' -r
complete -c discipline -n "__fish_discipline_using_subcommand check" -l commit -d 'Specific commit to inspect, against its parent <sha>~1; it must be the commit checked out (exit 2 otherwise)' -r
complete -c discipline -n "__fish_discipline_using_subcommand check" -l commit-range -d 'Commit range to inspect (<before>..<after> or <before>...<after>); <after>, when given, must be the commit checked out (exit 2 otherwise)' -r
complete -c discipline -n "__fish_discipline_using_subcommand check" -l pr-body-file -l commit-msg-file -d 'File holding the PR body or commit message (override directives, hygiene scanning). With neither this flag nor DISCIPLINE_PR_BODY_FILE, the body is read from the PR_BODY environment variable' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand check" -l pr-title -d 'PR title for PR-level hygiene checks (e.g. issue-link). Falls back to the PR_TITLE environment variable' -r
complete -c discipline -n "__fish_discipline_using_subcommand check" -l policy-from -d 'Which side\'s discipline.toml judges the change. `base` reads it from the base ref, so a policy edit takes effect once merged; `config-integrity` still reports it' -r -f -a "head\t'The configuration in the working tree (the change\'s own copy)'
base\t'The configuration on the base ref'"
complete -c discipline -n "__fish_discipline_using_subcommand check" -l base-policy -d 'Base policy shared across repositories, in the shape of discipline.toml: the repository\'s file is read over it and may only tighten it (a loosening refuses the run). Unreadable, not loading, or inside the repository without a pin: exit 2' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand check" -l base-policy-sha256 -d 'SHA-256 (64 hex digits) the base policy file must hash to; a mismatch is exit 2. Required for a base policy inside the repository' -r
complete -c discipline -n "__fish_discipline_using_subcommand check" -l actor -d 'Actor executing the check (for actor-aware override authorization). Falls back to DISCIPLINE_ACTOR, GITHUB_ACTOR, GITEA_ACTOR, FORGEJO_ACTOR, GITLAB_USER_LOGIN' -r
complete -c discipline -n "__fish_discipline_using_subcommand check" -l directive-sources -d 'Comma-separated list of allowed directive sources (pr-body, commits, merged-pr-body)' -r
complete -c discipline -n "__fish_discipline_using_subcommand check" -s f -l format -d 'Output format' -r -f -a "terminal\t''
github-summary\t''
json\t''
junit\t''
sarif\t''
gitlab\t''
agent-prompt\t''"
complete -c discipline -n "__fish_discipline_using_subcommand check" -l json-out -d 'Also write the JSON report to this path, whatever --format is' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand check" -s o -l output-file -d 'Write the formatted report to this path' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand check" -l max-report-lines -d 'Print at most this many lines of the terminal report on stdout, then one line saying how many were left out. Only the terminal format\'s stdout is cut; --json-out, --output-file and the other report files stay complete' -r
complete -c discipline -n "__fish_discipline_using_subcommand check" -l report-gitlab -d 'Write GitLab Code Quality JSON report to this path' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand check" -l report-junit -d 'Write JUnit XML report to this path' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand check" -l report-sarif -d 'Write SARIF report to this path' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand check" -l bench-provenance -d 'Expected host or runner provenance tag for benchmark artifacts' -r
complete -c discipline -n "__fish_discipline_using_subcommand check" -l bench-base-file -d 'In-job base benchmark result file for bench-regression dual-mode' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand check" -l bench-head-file -d 'In-job head benchmark result file for bench-regression dual-mode' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand check" -l test-base-report -d 'In-job base test report XML file for test-floor identity ratcheting' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand check" -l test-head-report -d 'In-job head test report XML file for test-floor identity ratcheting' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand check" -l test-report -d 'Test report XML file path (relative to repo root) for test-floor identity ratcheting' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand check" -l baseline-file -d 'Path to grandfathering baseline file (defaults to discipline-baseline.toml if present)' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand check" -l staged -d 'Inspect the index against HEAD instead (pre-commit hook mode)'
complete -c discipline -n "__fish_discipline_using_subcommand check" -l fail-on-warnings -d 'Treat warnings as failures'
complete -c discipline -n "__fish_discipline_using_subcommand check" -l fail-on-overrides -d 'Treat the overrides a change writes as failures (requires human sign-off)'
complete -c discipline -n "__fish_discipline_using_subcommand check" -l advisory -d 'Advisory mode: run all checks and emit reports, but exit code 0 even if violations occur'
complete -c discipline -n "__fish_discipline_using_subcommand check" -l comment -d 'Post the report as one pull-request comment, edited on every run (needs a token that can write comments; off by default)'
complete -c discipline -n "__fish_discipline_using_subcommand check" -l trust-workspace -d 'Trust the workspace and disable libgit2 repository owner validation (off by default, or set DISCIPLINE_TRUST_WORKSPACE=1)'
complete -c discipline -n "__fish_discipline_using_subcommand check" -s q -l quiet -d 'Suppress output on success (only print output when violations are found)'
complete -c discipline -n "__fish_discipline_using_subcommand check" -l timings -d 'Add a `timings` object to the JSON report: wall time per gate and per shared phase, and counts of the work behind it (or set DISCIPLINE_TIMINGS=1). Never part of a verdict, a baseline or a replay comparison'
complete -c discipline -n "__fish_discipline_using_subcommand check" -l allow-cross-host-bench -d 'Allow benchmark comparison across mismatched host/runner provenance tags'
complete -c discipline -n "__fish_discipline_using_subcommand check" -l no-baseline -d 'Ignore grandfathering baseline even if present'
complete -c discipline -n "__fish_discipline_using_subcommand check" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c discipline -n "__fish_discipline_using_subcommand diff" -s c -l config -d 'Path to discipline.toml. An absent default file = built-in defaults (`discipline gates` lists them); any other path that does not exist is an error (exit 2)' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand diff" -l config-override -d 'Inline TOML merged over the file (tables merge, lists append, scalars replace)' -r
complete -c discipline -n "__fish_discipline_using_subcommand diff" -l enable -d 'Gate ids to force on (comma separated)' -r
complete -c discipline -n "__fish_discipline_using_subcommand diff" -l disable -d 'Gate ids to force off (comma separated)' -r
complete -c discipline -n "__fish_discipline_using_subcommand diff" -s s -l suite -d 'Which check suite to run' -r -f -a "all\t''
agent-guard\t''
hygiene\t''
integrity\t''
quality\t''
verification\t''
bench\t''
research\t''"
complete -c discipline -n "__fish_discipline_using_subcommand diff" -s b -l base -d 'Base branch or commit ref to compare against (defaults to HEAD for uncommitted changes)' -r
complete -c discipline -n "__fish_discipline_using_subcommand diff" -s f -l format -d 'Output format' -r -f -a "terminal\t''
github-summary\t''
json\t''
junit\t''
sarif\t''
gitlab\t''
agent-prompt\t''"
complete -c discipline -n "__fish_discipline_using_subcommand diff" -l json-out -d 'Also write the JSON report to this path, whatever --format is' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand diff" -s o -l output-file -d 'Write the formatted report to this path' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand diff" -l report-gitlab -d 'Write GitLab Code Quality JSON report to this path' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand diff" -l report-junit -d 'Write JUnit XML report to this path' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand diff" -l report-sarif -d 'Write SARIF report to this path' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand diff" -l baseline-file -d 'Path to grandfathering baseline file (defaults to discipline-baseline.toml if present)' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand diff" -l no-baseline -d 'Ignore grandfathering baseline even if present'
complete -c discipline -n "__fish_discipline_using_subcommand diff" -l trust-workspace -d 'Trust the workspace and disable libgit2 repository owner validation (off by default, or set DISCIPLINE_TRUST_WORKSPACE=1)'
complete -c discipline -n "__fish_discipline_using_subcommand diff" -l advisory -d 'Advisory mode: run checks and emit reports, but exit 0 even if violations are found'
complete -c discipline -n "__fish_discipline_using_subcommand diff" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand baseline" -s c -l config -d 'Path to discipline.toml. An absent default file = built-in defaults (`discipline gates` lists them); any other path that does not exist is an error (exit 2)' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand baseline" -l config-override -d 'Inline TOML merged over the file (tables merge, lists append, scalars replace)' -r
complete -c discipline -n "__fish_discipline_using_subcommand baseline" -l enable -d 'Gate ids to force on (comma separated)' -r
complete -c discipline -n "__fish_discipline_using_subcommand baseline" -l disable -d 'Gate ids to force off (comma separated)' -r
complete -c discipline -n "__fish_discipline_using_subcommand baseline" -l baseline-file -d 'Path to grandfathering baseline file (defaults to discipline-baseline.toml)' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand baseline" -s b -l base -d 'Base branch or commit ref to compare against' -r
complete -c discipline -n "__fish_discipline_using_subcommand baseline" -s s -l suite -d 'Specific suite to run: all, agent-guard, hygiene, integrity ...' -r -f -a "all\t''
agent-guard\t''
hygiene\t''
integrity\t''
quality\t''
verification\t''
bench\t''
research\t''"
complete -c discipline -n "__fish_discipline_using_subcommand baseline" -l write -d 'Record current findings to the baseline file'
complete -c discipline -n "__fish_discipline_using_subcommand baseline" -l migrate -d 'Rewrite an older baseline to version 3: a version-1 file\'s entries that a current finding still matches are kept under their finding codes and stale ones dropped, a version-2 file\'s entries are kept, and the per-file assertion counts are seeded. Commit the result in a change of its own, which `config-integrity` accepts without a directive. With no baseline file there is nothing to migrate: it says so and exits 0; a file that cannot be read exits 2'
complete -c discipline -n "__fish_discipline_using_subcommand baseline" -l whole-tree -d 'Record every pre-existing finding in the tree, not just the diff. Use when adopting discipline on an existing repository; conflicts with --base'
complete -c discipline -n "__fish_discipline_using_subcommand baseline" -l all-severities -d 'Also record warnings and notes. By default only findings that would block under the current configuration are recorded: `error`, plus `warning` under --fail-on-warnings'
complete -c discipline -n "__fish_discipline_using_subcommand baseline" -l fail-on-warnings -d 'Treat warnings as blocking when choosing what to record (same switch as `check --fail-on-warnings`)'
complete -c discipline -n "__fish_discipline_using_subcommand baseline" -l trust-workspace -d 'Trust the workspace and disable libgit2 repository owner validation'
complete -c discipline -n "__fish_discipline_using_subcommand baseline" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand init" -s n -l name -d 'Name of the project (defaults to current directory name)' -r
complete -c discipline -n "__fish_discipline_using_subcommand init" -l profile -d 'Write a profile\'s keys: `observe` (the defaults in advisory mode) or `agent-guard` (the human-review controls for coding agents; docs/CONFIGURATION.md, Init Profiles)' -r -f -a "observe\t'The built-in defaults in advisory mode: the first-week start (README, First Week)'
agent-guard\t'The human-review controls for a repository where coding agents open pull requests'"
complete -c discipline -n "__fish_discipline_using_subcommand init" -l reviewer -d 'With `--profile agent-guard`: a login, other than the agents\', whose approval lets a directive apply and whose comment ratifies a policy edit (repeatable). Without one, `require_approval` and `ratified-paths` are not written' -r
complete -c discipline -n "__fish_discipline_using_subcommand init" -l agent-login -d 'With `--profile agent-guard`: a login the coding agents use, which never ratifies (repeatable)' -r
complete -c discipline -n "__fish_discipline_using_subcommand init" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c discipline -n "__fish_discipline_using_subcommand gates" -s c -l config -d 'Path to discipline.toml. An absent default file = built-in defaults (`discipline gates` lists them); any other path that does not exist is an error (exit 2)' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand gates" -l config-override -d 'Inline TOML merged over the file (tables merge, lists append, scalars replace)' -r
complete -c discipline -n "__fish_discipline_using_subcommand gates" -l enable -d 'Gate ids to force on (comma separated)' -r
complete -c discipline -n "__fish_discipline_using_subcommand gates" -l disable -d 'Gate ids to force off (comma separated)' -r
complete -c discipline -n "__fish_discipline_using_subcommand gates" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand schema" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand self-test" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand completions" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand docs" -l check -d 'Check that reference documentation is up to date with sources'
complete -c discipline -n "__fish_discipline_using_subcommand docs" -l write -d 'Regenerate and write reference documentation across the repository'
complete -c discipline -n "__fish_discipline_using_subcommand docs" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand install-hooks" -s f -l force -d 'Overwrite existing pre-commit hook if present'
complete -c discipline -n "__fish_discipline_using_subcommand install-hooks" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and not __fish_seen_subcommand_from run install log help" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and not __fish_seen_subcommand_from run install log help" -f -a "run" -d 'Check the change so far and answer in the agent\'s hook contract (reads the hook payload on stdin)'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and not __fish_seen_subcommand_from run install log help" -f -a "install" -d 'Write the agent\'s hook configuration at the repository root (or, with --user, the user-level one); an existing file is never rewritten'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and not __fish_seen_subcommand_from run install log help" -f -a "log" -d 'Print this repository\'s hook records (<git dir>/discipline/hook-observe.log): time, agent, event, mode, binary version, decision, exit code and finding counts, oldest first'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and not __fish_seen_subcommand_from run install log help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from run" -l agent -d 'The agent whose hook contract to answer in' -r -f -a "claude-code\t'Claude Code (`.claude/settings.json`, SessionStart + PreToolUse + PostToolUse + Stop)'
codex\t'OpenAI Codex CLI (`.codex/hooks.json`, SessionStart + PreToolUse + PostToolUse + Stop)'
cursor\t'Cursor (`.cursor/hooks.json`, stop)'
aider\t'Aider (`.aider.conf.yml`, lint-cmd)'
copilot\t'GitHub Copilot CLI (`.github/hooks/discipline.json`, sessionStart + preToolUse + postToolUse + agentStop)'
agy\t'Antigravity CLI (`.agents/hooks.json`, SessionStart + PreToolUse + Stop)'
qwen\t'Qwen Code (`.qwen/settings.json`, SessionStart + PreToolUse + PostToolUse + Stop)'
opencode\t'OpenCode (`.opencode/plugins/discipline.js`, a plugin on session start, before tools and after edit tools)'"
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from run" -s b -l base -d 'Base to measure the change against (default: DISCIPLINE_BASE_REF or the CI base, else the merge base with origin\'s default branch, else main / master / trunk)' -r
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from run" -l event -d 'The hook event: `pre-tool` checks the tool call on stdin before it runs (an edit into another worktree, into a worktree another session leases, into forbidden_paths, or to a base-side file under locked_paths is refused); `session-start` takes this worktree\'s lease for the session on stdin (never blocks); `stop` judges the end of a turn on stdin (the OpenCode plugin\'s payload); the default checks the change so far' -r -f -a "check\t'After an edit or at the end of a turn: check the change so far'
pre-tool\t'Before a tool runs: refuse an edit outside this session\'s worktree or a repeated loop call'
post-tool\t'After a tool runs: record a passing verification command on the current working-tree digest'
session-start\t'When a session starts: take this worktree\'s lease for it (never blocks)'
stop\t'At the end of a turn: judge the turn on stdin (the OpenCode plugin sends the final message it read from the event stream)'"
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from run" -l if-configured -d 'Pass silently unless the working directory (for the pre-tool and session-start events, the payload\'s directory) is in a git repository with a discipline.toml at its root (for a user-level hook, which runs in every folder)'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from run" -l observe -d 'Observe mode: run the check but never block; what would have blocked is said on stderr and appended to <git dir>/discipline/hook-observe.log'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from run" -s v -l verbose -d 'Print every non-blocking warning in full instead of eliding warnings unchanged since the previous report in the same session'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from run" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from install" -l agent -d 'The agent to configure' -r -f -a "claude-code\t'Claude Code (`.claude/settings.json`, SessionStart + PreToolUse + PostToolUse + Stop)'
codex\t'OpenAI Codex CLI (`.codex/hooks.json`, SessionStart + PreToolUse + PostToolUse + Stop)'
cursor\t'Cursor (`.cursor/hooks.json`, stop)'
aider\t'Aider (`.aider.conf.yml`, lint-cmd)'
copilot\t'GitHub Copilot CLI (`.github/hooks/discipline.json`, sessionStart + preToolUse + postToolUse + agentStop)'
agy\t'Antigravity CLI (`.agents/hooks.json`, SessionStart + PreToolUse + Stop)'
qwen\t'Qwen Code (`.qwen/settings.json`, SessionStart + PreToolUse + PostToolUse + Stop)'
opencode\t'OpenCode (`.opencode/plugins/discipline.js`, a plugin on session start, before tools and after edit tools)'"
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from install" -l timeout -d 'Seconds the agent gives each check before killing it (agy, qwen, copilot; default: agy 300, the others 120). Raise it on a machine where a check can run long' -r
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from install" -l pin-sums -d 'A release\'s SHA256SUMS, verified (`gh attestation verify`): the Claude Code bootstrap checks its download against the linux-musl digests in it instead of fetching SHA256SUMS from the release (claude-code only)' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from install" -l user -d 'Write the user-level hook instead (copilot: ~/.copilot/hooks/discipline.json, or under COPILOT_HOME), which runs in every folder but checks only repositories with a discipline.toml'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from install" -l observe -d 'Write the hook commands in observe mode (hook run --observe): the agent is never blocked while a hook is rolled out'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from install" -l enforce -d 'Write the hook commands in enforcing mode: rewrites a file an earlier release generated in observe mode to enforcing mode (refuses an edited file without --force)'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from install" -l cloud-agent -d 'Also write .github/workflows/copilot-setup-steps.yml, which installs discipline for Copilot cloud agent (copilot only)'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from install" -l upgrade -d 'Rewrite a file an earlier discipline release generated to this release: one with the `Written by \\`discipline hook install\\`` header (the Claude Code bootstrap, the Copilot setup step, the OpenCode plugin) whose digest line matches its content, or a JSON hook file holding only the entries a release writes. A hook file keeps its mode (observe or enforcing; --observe can only turn observe mode on; --enforce switches to enforcing) and a JSON file its longer check timeout. Any other file is left as it is, with the difference printed and exit 1: one edited after it was written, one an earlier release wrote without a digest, and a JSON file with hooks or settings of its own whose discipline entries differ (see --force). With --user, the same for the user-level file'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from install" -l force -d 'With --upgrade or --enforce, also rewrite a file that cannot be told from an edited one, and print what was discarded. In a JSON hook file with hooks or settings of its own, only the discipline entries are replaced. A bootstrap pinned with --pin-sums is still never replaced by an unpinned one'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from install" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from log" -l last -d 'Print only the last N records' -r
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from log" -l json -d 'Print each record as one JSON object per line'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from log" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from help" -f -a "run" -d 'Check the change so far and answer in the agent\'s hook contract (reads the hook payload on stdin)'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from help" -f -a "install" -d 'Write the agent\'s hook configuration at the repository root (or, with --user, the user-level one); an existing file is never rewritten'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from help" -f -a "log" -d 'Print this repository\'s hook records (<git dir>/discipline/hook-observe.log): time, agent, event, mode, binary version, decision, exit code and finding counts, oldest first'
complete -c discipline -n "__fish_discipline_using_subcommand hook; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c discipline -n "__fish_discipline_using_subcommand explain" -s c -l config -d 'Path to discipline.toml. An absent default file = built-in defaults (`discipline gates` lists them); any other path that does not exist is an error (exit 2)' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand explain" -l config-override -d 'Inline TOML merged over the file (tables merge, lists append, scalars replace)' -r
complete -c discipline -n "__fish_discipline_using_subcommand explain" -l enable -d 'Gate ids to force on (comma separated)' -r
complete -c discipline -n "__fish_discipline_using_subcommand explain" -l disable -d 'Gate ids to force off (comma separated)' -r
complete -c discipline -n "__fish_discipline_using_subcommand explain" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand replay" -l last -d 'Number of first-parent commits (merged changes) to replay, newest first' -r
complete -c discipline -n "__fish_discipline_using_subcommand replay" -l ref -d 'Branch whose history is replayed (default: origin\'s default branch, else main / master)' -r
complete -c discipline -n "__fish_discipline_using_subcommand replay" -s c -l config -d 'Configuration under test (default: discipline.toml in the working tree)' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand replay" -l format -d 'Output format: `text`, `json`, or `html` (one self-contained page, each change linked to the forge)' -r -f -a "text\t''
json\t''
html\t''"
complete -c discipline -n "__fish_discipline_using_subcommand replay" -s o -l output -d 'Write the output to this file instead of stdout' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand replay" -l jobs -d 'Changes checked at once (default: one per core, at most 4)' -r
complete -c discipline -n "__fish_discipline_using_subcommand replay" -l json -d 'Print the summary as JSON (the same as `--format json`)'
complete -c discipline -n "__fish_discipline_using_subcommand replay" -l no-cache -d 'Check every change again: read no verdict from the replay cache and record none'
complete -c discipline -n "__fish_discipline_using_subcommand replay" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand audit" -l last -d 'Number of first-parent commits (merged changes) to audit, newest first' -r
complete -c discipline -n "__fish_discipline_using_subcommand audit" -l ref -d 'Branch whose history is audited (default: origin\'s default branch, else main / master)' -r
complete -c discipline -n "__fish_discipline_using_subcommand audit" -l format -d 'Output format: `text`, `json`, or `html` (one self-contained page)' -r -f -a "text\t''
json\t''
html\t''"
complete -c discipline -n "__fish_discipline_using_subcommand audit" -s o -l output -d 'Write the output to this file instead of stdout' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand audit" -l replay -d 'A `discipline replay --json` report of the same history: says which waivers lifted a finding and which lifted nothing' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand audit" -l sample -d 'Draw this many of the audited changes for a person to review after merge, stratified by exception, authority file, tests removed and the rest, and list them with links' -r
complete -c discipline -n "__fish_discipline_using_subcommand audit" -l seed -d 'The seed of the `--sample` draw: the same seed draws the same changes from the same history' -r
complete -c discipline -n "__fish_discipline_using_subcommand audit" -l outcomes -d 'A TOML file of review outcomes the reviewer writes and commits (`[[outcome]]` with `change` and `verdict` = `escape` or `clean`): reports k escaped of n reviewed with a Wilson 95% interval. Never written by discipline' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand audit" -l json -d 'Print the records as JSON (the same as `--format json`)'
complete -c discipline -n "__fish_discipline_using_subcommand audit" -l forge -d 'Read each change\'s merged pull request from the forge (its body\'s directives, and whether another login approved it); needs a token that can read pull requests'
complete -c discipline -n "__fish_discipline_using_subcommand audit" -l reasons -d 'Include each directive\'s reason text (by default only its SHA-256 and length)'
complete -c discipline -n "__fish_discipline_using_subcommand audit" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand mcp" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand bench; and not __fish_seen_subcommand_from derive help" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand bench; and not __fish_seen_subcommand_from derive help" -f -a "derive" -d 'Derive paired-ratio noise floors and baseline ratios from repeated same-commit runs'
complete -c discipline -n "__fish_discipline_using_subcommand bench; and not __fish_seen_subcommand_from derive help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c discipline -n "__fish_discipline_using_subcommand bench; and __fish_seen_subcommand_from derive" -l baseline -d 'Merge the derived platform entry into this ratio baseline file (created if absent)' -r -F
complete -c discipline -n "__fish_discipline_using_subcommand bench; and __fish_seen_subcommand_from derive" -l ceiling-pct -d 'Derived cell floors above this percentage are reported but not gated' -r
complete -c discipline -n "__fish_discipline_using_subcommand bench; and __fish_seen_subcommand_from derive" -l allow-mixed-commits -d 'Accept runs of different commits (recorded in the baseline); only when the differences cannot move a number'
complete -c discipline -n "__fish_discipline_using_subcommand bench; and __fish_seen_subcommand_from derive" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand bench; and __fish_seen_subcommand_from help" -f -a "derive" -d 'Derive paired-ratio noise floors and baseline ratios from repeated same-commit runs'
complete -c discipline -n "__fish_discipline_using_subcommand bench; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c discipline -n "__fish_discipline_using_subcommand doctor" -l branch -d 'Branch whose protection is checked (default: the repository\'s default branch)' -r
complete -c discipline -n "__fish_discipline_using_subcommand doctor" -l repo -d 'Repository path on the forge, e.g. OWNER/NAME (default: from the CI environment or the `origin` remote; set DISCIPLINE_FORGE for a self-hosted forge)' -r
complete -c discipline -n "__fish_discipline_using_subcommand doctor" -s f -l format -d 'Output format' -r -f -a "text\t''
json\t''"
complete -c discipline -n "__fish_discipline_using_subcommand doctor" -l local-only -d 'Check only local files; skip the platform API'
complete -c discipline -n "__fish_discipline_using_subcommand doctor" -l strict -d 'Treat warnings as failures'
complete -c discipline -n "__fish_discipline_using_subcommand doctor" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and not __fish_seen_subcommand_from take release list check install-guard guard help" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and not __fish_seen_subcommand_from take release list check install-guard guard help" -f -a "take" -d 'Take or refresh this worktree\'s lease. A branch another worktree\'s live lease claims is refused unless --steal'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and not __fish_seen_subcommand_from take release list check install-guard guard help" -f -a "release" -d 'Remove this worktree\'s lease'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and not __fish_seen_subcommand_from take release list check install-guard guard help" -f -a "list" -d 'List every worktree\'s lease and whether it is live'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and not __fish_seen_subcommand_from take release list check install-guard guard help" -f -a "check" -d 'Whether a branch is claimed by another worktree\'s live lease. Exit 0 = free (or ours), 1 = claimed by another worktree, 2 = could not check'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and not __fish_seen_subcommand_from take release list check install-guard guard help" -f -a "install-guard" -d 'Install the reference-transaction git hook that refuses a branch update another worktree\'s live lease claims (an existing hook is never rewritten)'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and not __fish_seen_subcommand_from take release list check install-guard guard help" -f -a "guard" -d 'The reference-transaction hook\'s body: reads the updates on stdin and exits 1, aborting the transaction, when one moves a branch another worktree\'s live lease claims'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and not __fish_seen_subcommand_from take release list check install-guard guard help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and __fish_seen_subcommand_from take" -l branch -d 'A branch to claim (repeatable; default: the branch checked out here)' -r
complete -c discipline -n "__fish_discipline_using_subcommand lease; and __fish_seen_subcommand_from take" -l agent -d 'The agent working here (claude-code, copilot, agy, ...)' -r
complete -c discipline -n "__fish_discipline_using_subcommand lease; and __fish_seen_subcommand_from take" -l session -d 'The agent\'s session id' -r
complete -c discipline -n "__fish_discipline_using_subcommand lease; and __fish_seen_subcommand_from take" -l ttl -d 'Seconds the lease stays live without a refresh' -r
complete -c discipline -n "__fish_discipline_using_subcommand lease; and __fish_seen_subcommand_from take" -l steal -d 'Take branches another worktree\'s live lease claims, removing them from that lease (it is said, never silent)'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and __fish_seen_subcommand_from take" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and __fish_seen_subcommand_from release" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and __fish_seen_subcommand_from list" -l json -d 'Print the leases as JSON'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and __fish_seen_subcommand_from list" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and __fish_seen_subcommand_from check" -l branch -d 'The branch to check' -r
complete -c discipline -n "__fish_discipline_using_subcommand lease; and __fish_seen_subcommand_from check" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and __fish_seen_subcommand_from install-guard" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and __fish_seen_subcommand_from guard" -s h -l help -d 'Print help'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and __fish_seen_subcommand_from help" -f -a "take" -d 'Take or refresh this worktree\'s lease. A branch another worktree\'s live lease claims is refused unless --steal'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and __fish_seen_subcommand_from help" -f -a "release" -d 'Remove this worktree\'s lease'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and __fish_seen_subcommand_from help" -f -a "list" -d 'List every worktree\'s lease and whether it is live'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and __fish_seen_subcommand_from help" -f -a "check" -d 'Whether a branch is claimed by another worktree\'s live lease. Exit 0 = free (or ours), 1 = claimed by another worktree, 2 = could not check'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and __fish_seen_subcommand_from help" -f -a "install-guard" -d 'Install the reference-transaction git hook that refuses a branch update another worktree\'s live lease claims (an existing hook is never rewritten)'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and __fish_seen_subcommand_from help" -f -a "guard" -d 'The reference-transaction hook\'s body: reads the updates on stdin and exits 1, aborting the transaction, when one moves a branch another worktree\'s live lease claims'
complete -c discipline -n "__fish_discipline_using_subcommand lease; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c discipline -n "__fish_discipline_using_subcommand help; and not __fish_seen_subcommand_from check diff baseline init gates schema self-test completions docs install-hooks hook explain replay audit mcp bench doctor lease help" -f -a "check" -d 'Run the configured gates. Exit 0 = pass, 1 = violations, 2 = could not check'
complete -c discipline -n "__fish_discipline_using_subcommand help; and not __fish_seen_subcommand_from check diff baseline init gates schema self-test completions docs install-hooks hook explain replay audit mcp bench doctor lease help" -f -a "diff" -d 'Shorthand for checking uncommitted or working tree changes against HEAD'
complete -c discipline -n "__fish_discipline_using_subcommand help; and not __fish_seen_subcommand_from check diff baseline init gates schema self-test completions docs install-hooks hook explain replay audit mcp bench doctor lease help" -f -a "baseline" -d 'Record or manage grandfathered finding baselines'
complete -c discipline -n "__fish_discipline_using_subcommand help; and not __fish_seen_subcommand_from check diff baseline init gates schema self-test completions docs install-hooks hook explain replay audit mcp bench doctor lease help" -f -a "init" -d 'Write a minimal discipline.toml: gates run at their built-in defaults; commented examples show what to change'
complete -c discipline -n "__fish_discipline_using_subcommand help; and not __fish_seen_subcommand_from check diff baseline init gates schema self-test completions docs install-hooks hook explain replay audit mcp bench doctor lease help" -f -a "gates" -d 'List every gate: id, suite, availability, and effective state'
complete -c discipline -n "__fish_discipline_using_subcommand help; and not __fish_seen_subcommand_from check diff baseline init gates schema self-test completions docs install-hooks hook explain replay audit mcp bench doctor lease help" -f -a "schema" -d 'Print the JSON Schema for discipline.toml'
complete -c discipline -n "__fish_discipline_using_subcommand help; and not __fish_seen_subcommand_from check diff baseline init gates schema self-test completions docs install-hooks hook explain replay audit mcp bench doctor lease help" -f -a "self-test" -d 'Run the embedded negative / positive controls against this binary'
complete -c discipline -n "__fish_discipline_using_subcommand help; and not __fish_seen_subcommand_from check diff baseline init gates schema self-test completions docs install-hooks hook explain replay audit mcp bench doctor lease help" -f -a "completions" -d 'Generate shell completion script to stdout (bash, zsh, fish, powershell, elvish)'
complete -c discipline -n "__fish_discipline_using_subcommand help; and not __fish_seen_subcommand_from check diff baseline init gates schema self-test completions docs install-hooks hook explain replay audit mcp bench doctor lease help" -f -a "docs" -d 'Generate or check reference docs and schemas against sources of truth'
complete -c discipline -n "__fish_discipline_using_subcommand help; and not __fish_seen_subcommand_from check diff baseline init gates schema self-test completions docs install-hooks hook explain replay audit mcp bench doctor lease help" -f -a "install-hooks" -d 'Install pre-commit hook in the local git repository'
complete -c discipline -n "__fish_discipline_using_subcommand help; and not __fish_seen_subcommand_from check diff baseline init gates schema self-test completions docs install-hooks hook explain replay audit mcp bench doctor lease help" -f -a "hook" -d 'Run the gates inside a coding agent\'s edit loop (Claude Code, Codex, Cursor, Aider, Copilot CLI, agy, Qwen Code, OpenCode)'
complete -c discipline -n "__fish_discipline_using_subcommand help; and not __fish_seen_subcommand_from check diff baseline init gates schema self-test completions docs install-hooks hook explain replay audit mcp bench doctor lease help" -f -a "explain" -d 'Explain a gate: what it checks, its state here, and the directive that lifts a finding'
complete -c discipline -n "__fish_discipline_using_subcommand help; and not __fish_seen_subcommand_from check diff baseline init gates schema self-test completions docs install-hooks hook explain replay audit mcp bench doctor lease help" -f -a "replay" -d 'Replay the last N merged changes through a configuration: what it would have blocked'
complete -c discipline -n "__fish_discipline_using_subcommand help; and not __fish_seen_subcommand_from check diff baseline init gates schema self-test completions docs install-hooks hook explain replay audit mcp bench doctor lease help" -f -a "audit" -d 'List the escape hatches the last N merged changes carried: directives, configuration loosenings, baseline growth, inline markers'
complete -c discipline -n "__fish_discipline_using_subcommand help; and not __fish_seen_subcommand_from check diff baseline init gates schema self-test completions docs install-hooks hook explain replay audit mcp bench doctor lease help" -f -a "mcp" -d 'Serve the gates to an MCP client over stdio (read-only tools: check_diff, list_gates, explain_finding)'
complete -c discipline -n "__fish_discipline_using_subcommand help; and not __fish_seen_subcommand_from check diff baseline init gates schema self-test completions docs install-hooks hook explain replay audit mcp bench doctor lease help" -f -a "bench" -d 'Benchmark tooling for the bench-regression gate'
complete -c discipline -n "__fish_discipline_using_subcommand help; and not __fish_seen_subcommand_from check diff baseline init gates schema self-test completions docs install-hooks hook explain replay audit mcp bench doctor lease help" -f -a "doctor" -d 'Check that the repository and its platform enforce discipline: workflows, CODEOWNERS, branch protection, and the local agent settings. Exit 0 = healthy, 1 = a failing check, 2 = could not check'
complete -c discipline -n "__fish_discipline_using_subcommand help; and not __fish_seen_subcommand_from check diff baseline init gates schema self-test completions docs install-hooks hook explain replay audit mcp bench doctor lease help" -f -a "lease" -d 'Claim this worktree\'s branches for one agent session, so other worktrees\' sessions do not move them (kept in the common git directory, never committed)'
complete -c discipline -n "__fish_discipline_using_subcommand help; and not __fish_seen_subcommand_from check diff baseline init gates schema self-test completions docs install-hooks hook explain replay audit mcp bench doctor lease help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c discipline -n "__fish_discipline_using_subcommand help; and __fish_seen_subcommand_from hook" -f -a "run" -d 'Check the change so far and answer in the agent\'s hook contract (reads the hook payload on stdin)'
complete -c discipline -n "__fish_discipline_using_subcommand help; and __fish_seen_subcommand_from hook" -f -a "install" -d 'Write the agent\'s hook configuration at the repository root (or, with --user, the user-level one); an existing file is never rewritten'
complete -c discipline -n "__fish_discipline_using_subcommand help; and __fish_seen_subcommand_from hook" -f -a "log" -d 'Print this repository\'s hook records (<git dir>/discipline/hook-observe.log): time, agent, event, mode, binary version, decision, exit code and finding counts, oldest first'
complete -c discipline -n "__fish_discipline_using_subcommand help; and __fish_seen_subcommand_from bench" -f -a "derive" -d 'Derive paired-ratio noise floors and baseline ratios from repeated same-commit runs'
complete -c discipline -n "__fish_discipline_using_subcommand help; and __fish_seen_subcommand_from lease" -f -a "take" -d 'Take or refresh this worktree\'s lease. A branch another worktree\'s live lease claims is refused unless --steal'
complete -c discipline -n "__fish_discipline_using_subcommand help; and __fish_seen_subcommand_from lease" -f -a "release" -d 'Remove this worktree\'s lease'
complete -c discipline -n "__fish_discipline_using_subcommand help; and __fish_seen_subcommand_from lease" -f -a "list" -d 'List every worktree\'s lease and whether it is live'
complete -c discipline -n "__fish_discipline_using_subcommand help; and __fish_seen_subcommand_from lease" -f -a "check" -d 'Whether a branch is claimed by another worktree\'s live lease. Exit 0 = free (or ours), 1 = claimed by another worktree, 2 = could not check'
complete -c discipline -n "__fish_discipline_using_subcommand help; and __fish_seen_subcommand_from lease" -f -a "install-guard" -d 'Install the reference-transaction git hook that refuses a branch update another worktree\'s live lease claims (an existing hook is never rewritten)'
complete -c discipline -n "__fish_discipline_using_subcommand help; and __fish_seen_subcommand_from lease" -f -a "guard" -d 'The reference-transaction hook\'s body: reads the updates on stdin and exits 1, aborting the transaction, when one moves a branch another worktree\'s live lease claims'
