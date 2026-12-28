//! What an existing verification step's body stopped checking while the step kept its
//! identity: a script that now only prints, one that names no check any more, or a test
//! command that selects fewer tests.

use super::{
    executable_run, is_verification_step, record_or_excuse, step_label, StepSite, WorkflowFile,
    VERIFICATION_WORDS,
};
use crate::guards::shell_masking::{command_words, neutralize_ci_expressions};
use crate::guards::{config_delta, Context, GateOutcome, Severity};

/// Commands that check nothing and, as used here, cannot fail a step on what they found.
const INERT_COMMANDS: &[&str] = &[
    "echo", "printf", "true", ":", "sleep", "cd", "export", "set", "pwd", "date",
];

/// How a step's body lost the check it ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BodyLoss {
    /// Every command left only prints or sets state.
    Inert,
    /// The body named a check on the base side and names none now.
    NoCheckNamed,
    /// The body named a check on the base side and now runs a command an expression or a
    /// variable names, so what it runs is not in the workflow's text.
    Unknown,
}

/// The commands of a `run:` script; `None` when it does not parse as shell.
fn commands(run: &str) -> Option<Vec<Vec<String>>> {
    command_words(&neutralize_ci_expressions(run))
}

/// Whether a script holds inert commands alone (`echo ok`, `exit 0`, nothing at all).
fn is_inert(run: &str) -> bool {
    commands(run).is_some_and(|all| {
        all.iter()
            .all(|words| match words.first().map(String::as_str) {
                Some("exit") => words.get(1).is_none_or(|code| code == "0"),
                Some(name) => INERT_COMMANDS.contains(&name),
                None => true,
            })
    })
}

/// Whether a step's executable body names a check. `latest` and `attest` hold `test` and
/// name none.
fn names_a_check(step: &serde_yaml::Value) -> bool {
    let run = executable_run(step).map(|r| {
        r.to_ascii_lowercase()
            .replace("latest", "")
            .replace("attest", "")
    });
    !super::markers_in(step, run).is_empty()
}

/// What the body of a verification step lost, when it no longer checks anything.
pub(crate) fn body_loss(base: &serde_yaml::Value, head: &serde_yaml::Value) -> Option<BodyLoss> {
    let run = |s: &serde_yaml::Value| s.get("run").and_then(|r| r.as_str()).map(str::to_string);
    if !is_verification_step(base) || run(base).is_some_and(|r| is_inert(&r)) {
        return None;
    }
    let head_run = run(head);
    if head_run.as_deref().is_some_and(is_inert) {
        return Some(BodyLoss::Inert);
    }
    if !names_a_check(base) || names_a_check(head) {
        return None;
    }
    // A step handed to a script or target that says it checks (`make verify`) delegates.
    let body = format!(
        "{} {}",
        executable_run(head).unwrap_or_default(),
        head.get("uses").and_then(|u| u.as_str()).unwrap_or("")
    )
    .to_ascii_lowercase()
    .replace("latest", "");
    let delegates = VERIFICATION_WORDS.iter().any(|w| body.contains(w))
        || body
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|w| w == "ci");
    if delegates {
        return None;
    }
    let chosen = head_run.as_deref().is_some_and(runs_a_chosen_command);
    Some(if chosen {
        BodyLoss::Unknown
    } else {
        BodyLoss::NoCheckNamed
    })
}

/// Whether a script runs a command whose name an expression or a variable gives
/// (`${{ matrix.cmd }}`, `$CMD`).
fn runs_a_chosen_command(run: &str) -> bool {
    run.lines()
        .map(|l| l.trim_start().trim_start_matches('"'))
        .any(|l| l.starts_with('$'))
}

/// A test runner and the options whose gain runs fewer of its tests.
struct Runner {
    name: &'static str,
    /// The word after the program name that starts a test run (`cargo test`).
    subcommands: &'static [&'static str],
    options: &'static [&'static str],
    /// Options that take no value.
    switches: &'static [&'static str],
}

const RUNNERS: &[Runner] = &[
    Runner {
        name: "pytest",
        subcommands: &[],
        // `-k` and `-m` are read as expressions by `pytest_deselected`.
        options: &["--ignore", "--ignore-glob", "--deselect"],
        switches: &[],
    },
    Runner {
        name: "cargo",
        subcommands: &["test", "nextest"],
        options: &["--skip", "--exclude"],
        switches: &[],
    },
    Runner {
        name: "go",
        subcommands: &["test"],
        options: &["-run", "-skip"],
        switches: &["-short"],
    },
    Runner {
        name: "jest",
        subcommands: &[],
        options: &["-t", "--testNamePattern", "--testPathIgnorePatterns"],
        switches: &["--passWithNoTests"],
    },
    Runner {
        name: "vitest",
        subcommands: &[],
        options: &["-t", "--testNamePattern", "--exclude"],
        switches: &["--passWithNoTests"],
    },
];

/// The arguments of `words` when it runs `runner`, directly or through a launcher
/// (`python -m pytest`, `npx jest`, `uv run pytest`).
fn runner_args<'w>(runner: &Runner, words: &'w [String]) -> Option<&'w [String]> {
    if words
        .first()
        .is_some_and(|w| INERT_COMMANDS.contains(&w.as_str()))
    {
        return None;
    }
    let at = words
        .iter()
        .position(|w| w.rsplit('/').next() == Some(runner.name))?;
    let args = &words[at + 1..];
    if runner.subcommands.is_empty() {
        return Some(args);
    }
    let sub = args
        .iter()
        .position(|w| runner.subcommands.contains(&w.as_str()))?;
    Some(&args[sub + 1..])
}

/// The narrowing options in `args`, each with its value (`--skip x`, `--skip=x`).
fn selections(runner: &Runner, args: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    for (i, word) in args.iter().enumerate() {
        let (name, value) = match word.split_once('=') {
            Some((n, v)) => (n, Some(v)),
            None => (word.as_str(), None),
        };
        if runner.switches.contains(&name) && value != Some("false") {
            found.push(name.to_string());
        } else if runner.options.contains(&name) {
            let value = value.or_else(|| args.get(i + 1).map(String::as_str));
            found.push(format!("{name} {}", value.unwrap_or("")).trim().to_string());
        }
    }
    found
}

/// How one invocation runs fewer tests than another.
fn narrowed_args(runner: &Runner, base: &[String], head: &[String]) -> Vec<String> {
    let had = selections(runner, base);
    let mut out: Vec<String> = selections(runner, head)
        .into_iter()
        .filter(|s| !had.contains(s))
        .map(|s| format!("gained `{s}`"))
        .collect();
    if runner.name == "pytest" {
        let list = |a: &[String]| serde_json::json!(a);
        out.extend(config_delta::pytest_deselected(
            Some(&list(base)),
            Some(&list(head)),
        ));
    }
    out
}

/// What the test commands of `head` no longer select that those of `base` did. A base
/// invocation that some head invocation still covers has lost nothing.
pub(crate) fn narrowed_selection(base: &str, head: &str) -> Vec<String> {
    let (Some(base), Some(head)) = (commands(base), commands(head)) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for runner in RUNNERS {
        let of = |all: &'_ [Vec<String>]| -> Vec<Vec<String>> {
            all.iter()
                .filter_map(|w| runner_args(runner, w).map(<[String]>::to_vec))
                .collect()
        };
        let heads = of(&head);
        for b in of(&base) {
            let losses: Vec<Vec<String>> =
                heads.iter().map(|h| narrowed_args(runner, &b, h)).collect();
            if losses.iter().any(Vec::is_empty) {
                continue;
            }
            if let Some(loss) = losses.into_iter().min_by_key(Vec::len) {
                out.push(format!("`{}` {}", runner.name, loss.join("; ")));
            }
        }
    }
    out.dedup();
    out
}

/// Reports a verification step whose body stopped checking, or checks fewer tests, while
/// the step kept its identity.
pub(super) fn check_step_body(
    ctx: &Context,
    wf: &WorkflowFile,
    site: &StepSite,
    out: &mut GateOutcome,
) {
    let Some(base) = site.base_step else {
        return;
    };
    let settings = &ctx.config.gates.ci_integrity;
    let (step, job_id) = (site.step, site.job.id);
    let name = step_label(step, "unnamed step");
    let line = site.key_line(wf.head_content, "run").or(site.approx_line);
    let loss = body_loss(base, step);
    if loss == Some(BodyLoss::Unknown) {
        out.notes.push(format!(
            "`{}`: verification step '{name}' in job '{job_id}' now runs a command an expression or a variable names, so whether it still checks anything is not verified",
            wf.path
        ));
    } else if let Some(loss) = loss {
        // A body that only prints checks nothing. One that merely names no check may call
        // something that does: a warning.
        let (severity, what) = match loss {
            BodyLoss::Inert => (
                settings.severity,
                "every command it still runs only prints or sets state, so it cannot fail",
            ),
            BodyLoss::NoCheckNamed | BodyLoss::Unknown => (
                if settings.severity == Severity::Error {
                    Severity::Warning
                } else {
                    settings.severity
                },
                "its body named a check before and names none now",
            ),
        };
        record_or_excuse(
            ctx,
            Some(wf.head_content),
            out,
            severity,
            &crate::findings::VERIFICATION_STEP_GUTTED,
            Some(wf.path.to_string()),
            line,
            format!("Verification step '{name}' in job '{job_id}' keeps its name but no longer verifies: {what}."),
            format!("Restore the check in step '{name}' or excuse with allow-gate-weakening: ci-integrity <reason>."),
            name,
        );
        return;
    }
    let run = |s: &serde_yaml::Value| s.get("run").and_then(|r| r.as_str()).map(str::to_string);
    if let (Some(b), Some(h)) = (run(base), run(step)) {
        let lost = narrowed_selection(&b, &h);
        if !lost.is_empty() {
            record_or_excuse(
                ctx,
                Some(wf.head_content),
                out,
                settings.severity,
                &crate::findings::VERIFICATION_STEP_NARROWED,
                Some(wf.path.to_string()),
                line,
                format!("Verification step '{name}' in job '{job_id}' runs fewer tests: {}.", lost.join("; ")),
                "Run the whole selection, or record the narrowing with allow-gate-weakening: ci-integrity <reason>.",
                name,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guards::ci_integrity::test_support::steps;

    fn loss(base: &str, head: &str) -> Option<BodyLoss> {
        let step = |run: &str| {
            steps(&format!(
                "- name: Run tests\n  run: {}\n",
                serde_json::json!(run)
            ))
            .remove(0)
        };
        body_loss(&step(base), &step(head))
    }

    #[test]
    fn a_body_that_only_prints_is_gutted_whatever_it_prints() {
        for head in [
            "echo ok",
            "echo 'pytest passed'",
            "exit 0",
            "set -e\ntrue",
            "# pytest\n:",
        ] {
            assert_eq!(loss("pytest", head), Some(BodyLoss::Inert), "{head}");
        }
        // A script behind a check's name counts as the check.
        assert_eq!(loss("./run.sh", "echo ok"), Some(BodyLoss::Inert));
        // An `exit 1` can fail the step; a base that only printed lost nothing.
        assert_ne!(loss("pytest", "echo no; exit 1"), Some(BodyLoss::Inert));
        assert_eq!(loss("echo a", "echo b"), None);
    }

    #[test]
    fn a_body_that_names_no_check_warns_and_a_delegating_one_does_not() {
        assert_eq!(
            loss("cargo test", "cargo build"),
            Some(BodyLoss::NoCheckNamed)
        );
        for head in [
            "npx vitest run",
            "make verify",
            "./scripts/ci.sh",
            "make check",
        ] {
            assert_eq!(loss("npm test", head), None, "{head}");
        }
        // A command the workflow's text does not name.
        for head in ["${{ matrix.cmd }}", "cd app\n\"$CMD\" --all"] {
            assert_eq!(loss("npm test", head), Some(BodyLoss::Unknown), "{head}");
        }
        // `latest` holds `test` and names no check, on either side.
        assert_eq!(loss("docker pull a:latest", "docker pull a:1"), None);
        assert_eq!(
            loss("cargo test", "docker pull a:latest"),
            Some(BodyLoss::NoCheckNamed)
        );
    }

    #[test]
    fn a_test_command_that_selects_fewer_tests_is_narrowed() {
        for (base, head) in [
            ("pytest", "pytest -k 'not total'"),
            ("python -m pytest -q", "python -m pytest -q -m 'not slow'"),
            ("pytest", "pytest --ignore=tests/test_a.py"),
            ("cargo test", "cargo test -- --skip total"),
            (
                "cargo test --workspace",
                "cargo test --workspace --exclude core",
            ),
            ("go test ./...", "go test -short ./..."),
            ("go test ./...", "go test -run TestA ./..."),
            ("npx jest", "npx jest -t adds"),
            ("npx vitest run", "npx vitest run --exclude 'src/**'"),
        ] {
            assert_eq!(narrowed_selection(base, head).len(), 1, "{base} -> {head}");
            assert!(
                narrowed_selection(head, base).is_empty(),
                "{head} -> {base}"
            );
            assert!(narrowed_selection(head, head).is_empty(), "{head}");
        }
    }

    #[test]
    fn a_selection_that_loses_nothing_is_not_narrowed() {
        for (base, head) in [
            ("pytest", "pytest -v --durations=10"),
            // The whole run is still there beside a narrower one.
            ("pytest", "pytest -m smoke\npytest"),
            ("pytest -m 'unit'", "pytest -m 'unit or slow'"),
            ("cargo test", "cargo test --all-features"),
            // Another program's `-short`, and text a command prints.
            ("go test ./...", "go test ./...\nls -short"),
            ("pytest", "pytest\necho pytest -k x"),
        ] {
            assert!(
                narrowed_selection(base, head).is_empty(),
                "{base} -> {head}: {:?}",
                narrowed_selection(base, head)
            );
        }
    }
}
