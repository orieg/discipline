//! `.github/workflows/release.yml` publishes the crate through crates.io trusted
//! publishing. Cargo does not exchange a job's OIDC token for a registry token, and
//! the crate accepts no API token, so a `cargo publish` step can only authenticate
//! with the token an earlier `rust-lang/crates-io-auth-action` step of its job returned.

mod common;

use serde_yaml::Value;

const EXCHANGE_ACTION: &str = "rust-lang/crates-io-auth-action@";

fn release_workflow() -> Value {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/workflows/release.yml");
    let text = std::fs::read_to_string(&path).unwrap();
    serde_yaml::from_str(&text).unwrap_or_else(|e| panic!("release.yml is not YAML: {e}"))
}

/// The step id in `${{ steps.<id>.outputs.token }}`, if `expr` is exactly that.
fn token_output_step(expr: &str) -> Option<&str> {
    expr.trim()
        .strip_prefix("${{")?
        .strip_suffix("}}")?
        .trim()
        .strip_prefix("steps.")?
        .strip_suffix(".outputs.token")
}

/// What is wrong with each `cargo publish` step of `workflow`, and how many there are.
fn publish_step_defects(workflow: &Value) -> (usize, Vec<String>) {
    let mut publishes = 0;
    let mut defects = Vec::new();
    let jobs = workflow["jobs"].as_mapping().expect("release.yml has jobs");
    for (job_name, job) in jobs {
        let job_name = job_name.as_str().unwrap();
        let steps = job["steps"].as_sequence().expect("a job has steps");
        for (index, step) in steps.iter().enumerate() {
            if !step["run"]
                .as_str()
                .is_some_and(|run| run.contains("cargo publish"))
            {
                continue;
            }
            publishes += 1;
            let at = format!("{job_name} step {index}");
            if job["permissions"]["id-token"].as_str() != Some("write") {
                defects.push(format!("{at}: the job lacks `id-token: write`"));
            }
            if job["environment"].as_str() != Some("release") {
                defects.push(format!("{at}: the job lacks `environment: release`"));
            }
            let Some(token) = step["env"]["CARGO_REGISTRY_TOKEN"].as_str() else {
                defects.push(format!("{at}: no CARGO_REGISTRY_TOKEN in the step's env"));
                continue;
            };
            let Some(id) = token_output_step(token) else {
                defects.push(format!(
                    "{at}: CARGO_REGISTRY_TOKEN is `{token}`, not a step's token output"
                ));
                continue;
            };
            let Some(exchange) = steps[..index].iter().find(|s| s["id"].as_str() == Some(id))
            else {
                defects.push(format!("{at}: no earlier step has id `{id}`"));
                continue;
            };
            let uses = exchange["uses"].as_str().unwrap_or_default();
            match uses.strip_prefix(EXCHANGE_ACTION) {
                None => defects.push(format!(
                    "{at}: step `{id}` runs `{uses}`, not the exchange action"
                )),
                Some(pin) if pin.len() != 40 || !pin.bytes().all(|b| b.is_ascii_hexdigit()) => {
                    defects.push(format!(
                        "{at}: the exchange action is pinned to `{pin}`, not a commit"
                    ))
                }
                Some(_) => {}
            }
        }
    }
    (publishes, defects)
}

#[test]
fn every_cargo_publish_step_authenticates_with_an_exchanged_token() {
    let (publishes, defects) = publish_step_defects(&release_workflow());
    assert_ne!(
        publishes, 0,
        "release.yml has no `cargo publish` step for this test to check"
    );
    assert!(defects.is_empty(), "{}", defects.join("\n"));
}

/// The form v0.17.0 shipped, and each way of supplying a token that the crate refuses
/// or that names no exchange, is reported; the exchanged form is not.
#[test]
fn a_publish_step_without_an_exchanged_token_is_reported() {
    let job = |steps: &str| -> Value {
        serde_yaml::from_str(&format!(
            "jobs:\n  promote:\n    environment: release\n    permissions:\n      id-token: write\n    steps:\n{steps}"
        ))
        .unwrap()
    };
    let pin = "c6f97d42243bad5fab37ca0427f495c86d5b1a18";
    let cases = [
        ("      - run: cargo publish --locked\n".to_string(), "no CARGO_REGISTRY_TOKEN"),
        (
            "      - run: cargo publish --locked\n        env:\n          CARGO_REGISTRY_TOKEN: ${{ secrets.CARGO_REGISTRY_TOKEN }}\n".to_string(),
            "not a step's token output",
        ),
        (
            "      - run: cargo publish --locked\n        env:\n          CARGO_REGISTRY_TOKEN: ${{ steps.auth.outputs.token }}\n".to_string(),
            "no earlier step has id `auth`",
        ),
        (
            format!("      - run: cargo publish --locked\n        env:\n          CARGO_REGISTRY_TOKEN: ${{{{ steps.auth.outputs.token }}}}\n      - id: auth\n        uses: {EXCHANGE_ACTION}{pin}\n"),
            "no earlier step has id `auth`",
        ),
        (
            format!("      - id: auth\n        uses: {EXCHANGE_ACTION}v1\n      - run: cargo publish --locked\n        env:\n          CARGO_REGISTRY_TOKEN: ${{{{ steps.auth.outputs.token }}}}\n"),
            "not a commit",
        ),
        (
            "      - id: auth\n        uses: actions/checkout@v7\n      - run: cargo publish --locked\n        env:\n          CARGO_REGISTRY_TOKEN: ${{ steps.auth.outputs.token }}\n".to_string(),
            "not the exchange action",
        ),
    ];
    for (steps, want) in &cases {
        let (publishes, defects) = publish_step_defects(&job(steps));
        assert_eq!(publishes, 1, "{steps}");
        assert!(
            defects.len() == 1 && defects[0].contains(want),
            "expected one defect holding `{want}`, got {defects:?} for\n{steps}"
        );
    }

    let good = format!("      - id: auth\n        uses: {EXCHANGE_ACTION}{pin}\n      - run: cargo publish --locked\n        env:\n          CARGO_REGISTRY_TOKEN: ${{{{ steps.auth.outputs.token }}}}\n");
    assert_eq!(publish_step_defects(&job(&good)), (1, Vec::new()));

    let no_permission: Value = serde_yaml::from_str(&format!(
        "jobs:\n  promote:\n    environment: release\n    steps:\n{good}"
    ))
    .unwrap();
    let (_, defects) = publish_step_defects(&no_permission);
    assert!(
        defects.len() == 1 && defects[0].contains("lacks `id-token: write`"),
        "{defects:?}"
    );

    let no_env: Value = serde_yaml::from_str(&format!(
        "jobs:\n  promote:\n    permissions:\n      id-token: write\n    steps:\n{good}"
    ))
    .unwrap();
    let (_, defects) = publish_step_defects(&no_env);
    assert!(
        defects.len() == 1 && defects[0].contains("lacks `environment: release`"),
        "{defects:?}"
    );
}

#[test]
fn cargo_publish_precedes_latest_mark_and_tag_movement_in_promote() {
    let workflow = release_workflow();
    let jobs = workflow["jobs"].as_mapping().expect("release.yml has jobs");
    let promote = &jobs[&Value::String("promote".to_string())];
    let steps = promote["steps"].as_sequence().expect("promote has steps");

    let publish_idx = steps
        .iter()
        .position(|s| {
            s["run"]
                .as_str()
                .is_some_and(|r| r.contains("cargo publish"))
        })
        .expect("promote must have a cargo publish step");

    let latest_idx = steps
        .iter()
        .position(|s| {
            s["name"]
                .as_str()
                .is_some_and(|n| n.contains("Mark the release latest"))
        })
        .expect("promote must have Mark the release latest step");

    let tags_idx = steps
        .iter()
        .position(|s| {
            s["name"]
                .as_str()
                .is_some_and(|n| n.contains("Move the floating container tags"))
        })
        .expect("promote must have Move the floating container tags step");

    assert!(
        publish_idx < latest_idx,
        "cargo publish (step {publish_idx}) must precede Mark the release latest (step {latest_idx})"
    );
    assert!(
        publish_idx < tags_idx,
        "cargo publish (step {publish_idx}) must precede Move the floating container tags (step {tags_idx})"
    );
}

/// The release tarball records no runner's build user and the same modes on every
/// runner: owner and group 0 with no names for GNU tar (Linux runners) and bsdtar
/// (macOS runners), the binary 0755 and every other entry normalised before archiving.
#[test]
fn the_release_tarball_normalises_owner_and_mode() {
    let workflow = release_workflow();
    let steps = workflow["jobs"]["build"]["steps"]
        .as_sequence()
        .expect("build has steps");
    let package = steps
        .iter()
        .find(|s| s["name"].as_str() == Some("Package"))
        .and_then(|s| s["run"].as_str())
        .expect("build has a Package step");
    for needle in [
        "chmod 0755 \"${stage}/discipline\"",
        "find \"${stage}\" -type f -exec chmod 0644 {} +",
        "find \"${stage}\" -type d -exec chmod 0755 {} +",
        "if tar --version 2>/dev/null | grep -q 'GNU tar'; then",
        "owner=(--owner=0 --group=0 --numeric-owner)",
        "owner=(--uid 0 --gid 0 --uname '' --gname '')",
        "tar \"${owner[@]}\" --no-recursion --format=ustar",
    ] {
        assert!(package.contains(needle), "Package step lacks `{needle}`");
    }
    // The modes are set after the last file is copied in and before the archive is made.
    let at = |s: &str| package.find(s).unwrap();
    assert!(at("cp -r completions") < at("chmod 0755 \"${stage}/discipline\""));
    assert!(at("chmod 0755 \"${stage}/discipline\"") < at("tar \"${owner[@]}\""));
    assert!(
        at("-type f -exec chmod 0644") < at("chmod 0755 \"${stage}/discipline\""),
        "the binary's mode is set after every file's"
    );
}

/// The hosts Docker Hub serves image blobs from. A registry pull answers with a
/// redirect to one of them, and which one varies between requests: v0.33.0's
/// `promote` was sent to the S3 host and timed out under `egress-policy: block`
/// while `publish`, in the same run, pulled through CloudFront (#1153).
const DOCKER_HUB_BLOB_HOSTS: [&str; 3] = [
    "production.cloudflare.docker.com:443",
    "production.cloudfront.docker.com:443",
    "docker-images-prod.s3.dualstack.us-east-1.amazonaws.com:443",
];

/// For each job whose harden-runner allows Docker Hub's registry, the blob hosts it
/// does not allow.
fn missing_docker_hub_blob_hosts(workflow: &Value) -> Vec<String> {
    let mut missing = Vec::new();
    let jobs = workflow["jobs"].as_mapping().expect("release.yml has jobs");
    for (job_name, job) in jobs {
        let job_name = job_name.as_str().unwrap();
        let Some(steps) = job["steps"].as_sequence() else {
            continue;
        };
        for step in steps {
            let Some(allowed) = step["with"]["allowed-endpoints"].as_str() else {
                continue;
            };
            let allowed: Vec<&str> = allowed.split_whitespace().collect();
            if !allowed.contains(&"registry-1.docker.io:443") {
                continue;
            }
            for host in DOCKER_HUB_BLOB_HOSTS {
                if !allowed.contains(&host) {
                    missing.push(format!("{job_name}: {host}"));
                }
            }
        }
    }
    missing
}

#[test]
fn every_job_that_pulls_from_docker_hub_allows_each_of_its_blob_hosts() {
    let workflow = release_workflow();
    let missing = missing_docker_hub_blob_hosts(&workflow);
    assert!(missing.is_empty(), "not allowed:\n{}", missing.join("\n"));
    // `publish` and `promote` both pull buildkit, so the check is not vacuous.
    for job in ["publish", "promote"] {
        let endpoints = workflow["jobs"][job]["steps"][0]["with"]["allowed-endpoints"]
            .as_str()
            .unwrap_or_default();
        assert!(
            endpoints.contains("registry-1.docker.io:443"),
            "{job} no longer allows Docker Hub; update this test"
        );
    }
}

#[test]
fn a_docker_hub_job_without_a_blob_host_is_reported() {
    let job = |hosts: &str| -> Value {
        serde_yaml::from_str(&format!(
            "jobs:\n  promote:\n    steps:\n      - uses: step-security/harden-runner@x\n        with:\n          allowed-endpoints: >\n            registry-1.docker.io:443\n{hosts}"
        ))
        .unwrap()
    };
    let line = |h: &str| format!("            {h}\n");
    let all: String = DOCKER_HUB_BLOB_HOSTS.iter().map(|h| line(h)).collect();
    assert!(missing_docker_hub_blob_hosts(&job(&all)).is_empty());
    // The v0.33.0 list: Cloudflare and CloudFront only.
    let without_s3 = line(DOCKER_HUB_BLOB_HOSTS[0]) + &line(DOCKER_HUB_BLOB_HOSTS[1]);
    assert_eq!(
        missing_docker_hub_blob_hosts(&job(&without_s3)),
        vec![format!("promote: {}", DOCKER_HUB_BLOB_HOSTS[2])]
    );
}

/// Runs promote's `Publish to crates.io` script with `curl` and `cargo` replaced by
/// stubs. The `curl` stub stands in for crates.io: it answers 403 to a request with
/// no `-A` or with curl's own User-Agent, as crates.io does, and `answer` otherwise.
/// Returns the script's exit status and whether it ran `cargo publish`.
fn run_crates_io_step(script: &str, answer: &str) -> (bool, bool) {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let published = dir.path().join("published");
    let write_exe = |name: &str, body: &str| {
        let path = bin.join(name);
        std::fs::write(&path, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    };
    write_exe(
        "curl",
        &format!(
            "#!/usr/bin/env bash\nua=''\nwrite=0\nfail=0\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in\n    -A) ua=\"$2\"; shift ;;\n    -w) write=1; shift ;;\n    -*f*) fail=1 ;;\n  esac\n  shift\ndone\ncase \"$ua\" in ''|curl/*) code=403 ;; *) code={answer} ;; esac\nif [ $fail = 1 ] && [ \"$code\" -ge 400 ]; then exit 22; fi\nif [ $write = 1 ]; then printf '%s' \"$code\"; fi\n"
        ),
    );
    write_exe(
        "cargo",
        &format!("#!/bin/sh\ntouch '{}'\n", published.display()),
    );
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let status = common::script_command("bash")
        .arg("-c")
        .arg(script)
        .env("PATH", path)
        .env("VERSION", "0.33.0")
        .env("GITHUB_REPOSITORY", "orieg/discipline")
        .status()
        .unwrap();
    (status.success(), published.exists())
}

fn crates_io_step(workflow: &Value) -> String {
    workflow["jobs"]["promote"]["steps"]
        .as_sequence()
        .expect("promote has steps")
        .iter()
        .find(|s| s["name"].as_str() == Some("Publish to crates.io"))
        .and_then(|s| s["run"].as_str())
        .expect("promote has a Publish to crates.io step")
        .to_string()
}

/// A re-run of `promote` after the crate was published must get past this step
/// (#1154): only a 404 publishes, and any answer other than 200 or 404 fails the
/// step rather than publishing again.
#[cfg(unix)]
#[test]
fn the_crates_io_check_publishes_only_a_version_crates_io_does_not_have() {
    let script = crates_io_step(&release_workflow());
    assert_eq!(
        run_crates_io_step(&script, "200"),
        (true, false),
        "published version"
    );
    assert_eq!(
        run_crates_io_step(&script, "404"),
        (true, true),
        "new version"
    );
    assert_eq!(
        run_crates_io_step(&script, "500"),
        (false, false),
        "server error"
    );
}

/// The step v0.33.0 shipped sent curl's own User-Agent, was refused, and published
/// a version crates.io already had.
#[cfg(unix)]
#[test]
fn the_v0_33_0_crates_io_check_publishes_again() {
    let old = "set -euo pipefail\nif curl -fsSL \"https://crates.io/api/v1/crates/discipline/${VERSION}\" >/dev/null 2>&1; then\n  echo skip\nelse\n  cargo publish --locked\nfi\n";
    assert_eq!(run_crates_io_step(old, "200"), (true, true));
}

/// The first harden-runner release whose agent undoes the hosted-runner DNS resolver
/// that bypasses it (step-security/harden-runner#708). An older agent drops hosts its
/// allow-list names on some runners, and the job hangs until its limit (#1160).
const HARDEN_RUNNER_FLOOR: (u64, u64, u64) = (2, 22, 3);

/// The harden-runner steps of a workflow's text: how many there are, and each one that
/// is not a commit pin whose `# vX.Y.Z` comment is at or above the floor.
fn harden_runner_pin_defects(text: &str) -> (usize, Vec<String>) {
    let mut defects = Vec::new();
    let mut examined = 0;
    for line in text.lines() {
        let step = line.trim().trim_start_matches("- ");
        let Some(pin) = step.strip_prefix("uses: step-security/harden-runner@") else {
            continue;
        };
        examined += 1;
        let version = pin.split_once(" # v").and_then(|(sha, version)| {
            let is_commit = sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit());
            let parts: Vec<u64> = version
                .split('.')
                .map(str::parse)
                .collect::<Result<_, _>>()
                .ok()?;
            match parts[..] {
                [major, minor, patch] if is_commit => Some((major, minor, patch)),
                _ => None,
            }
        });
        if version.is_none_or(|v| v < HARDEN_RUNNER_FLOOR) {
            defects.push(pin.to_string());
        }
    }
    (examined, defects)
}

#[test]
fn every_harden_runner_pin_is_past_the_dns_bypass_fix() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/workflows");
    let mut pins = std::collections::BTreeSet::new();
    for (name, jobs) in [("pages.yml", 3), ("release.yml", 3)] {
        let text = std::fs::read_to_string(dir.join(name)).unwrap();
        let (examined, defects) = harden_runner_pin_defects(&text);
        assert_eq!(examined, jobs, "{name}: harden-runner steps found");
        assert!(defects.is_empty(), "{name}: {defects:?}");
        pins.extend(
            text.lines()
                .filter_map(|l| l.split_once("step-security/harden-runner@"))
                .map(|(_, pin)| pin.trim().to_string()),
        );
    }
    assert_eq!(pins.len(), 1, "one harden-runner version: {pins:?}");
}

#[test]
fn a_harden_runner_pin_before_the_dns_bypass_fix_is_reported() {
    let sha = "1d88384fd173af6ecb012dfd0264a306b711241a";
    let defects = |pin: &str| {
        let text = format!("      - uses: step-security/harden-runner@{pin}\n");
        harden_runner_pin_defects(&text)
    };
    for ok in ["# v2.22.3", "# v2.22.4", "# v2.23.0", "# v3.0.0"] {
        assert_eq!(defects(&format!("{sha} {ok}")), (1, vec![]), "{ok}");
    }
    // v2.21.1 is the version that failed the v0.33.1 Pages deploy. A pin with no
    // readable version, or a tag in place of a commit, cannot be vouched for.
    for bad in [
        format!("{sha} # v2.21.1"),
        format!("{sha} # v2.22.2"),
        format!("{sha} # v2"),
        sha.to_string(),
        "v2 # v2.22.4".to_string(),
    ] {
        assert_eq!(defects(&bad), (1, vec![bad.clone()]), "{bad}");
    }
}
