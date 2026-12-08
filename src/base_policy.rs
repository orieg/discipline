//! The base policy (`--base-policy <file>`): a configuration shared across repositories,
//! supplied by the runner, under the repository's `discipline.toml`.
//!
//! The file has the shape of `discipline.toml`. The repository's file is read over it key
//! by key, as it is read over the built-in defaults: tables merge, any other value the
//! file sets replaces the policy's. The repository may only tighten the policy: the
//! layered configuration is compared with the policy alone the way `config-integrity`
//! compares a change's file with the base ref's ([`crate::guards::integrity::diff_configs`]),
//! and every loosening is a refusal no directive lifts
//! ([`crate::refusals::RefusalKind::BasePolicyLoosened`]).
//!
//! No network path: the file is read from disk. A file inside the repository is the
//! change's to edit, so it is accepted only with a content pin (`--base-policy-sha256`)
//! the runner supplies. A policy that cannot be read, does not load, or does not match its
//! pin stops the run (exit 2), as does a key the repository's file sets that has no
//! defined direction ([`unclassified_keys`]): a loosening that cannot be judged is not
//! taken for none.

use crate::config::DisciplineConfig;
use crate::guards::integrity::{direction_of, table_key_direction, Weakening};
use anyhow::{bail, Context, Result};
use std::path::Path;
use toml::Value;

/// The base policy as loaded: its TOML value and what names it in messages.
#[derive(Debug, Clone, PartialEq)]
pub struct BasePolicy {
    /// The file as TOML, before any layer is read over it.
    pub value: Value,
    /// Lowercase hex SHA-256 of the file's bytes.
    pub sha256: String,
}

/// Whether `pin` is a SHA-256 written as 64 hex digits.
fn is_sha256_hex(pin: &str) -> bool {
    pin.len() == 64 && pin.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Reads the base policy at `path`. `pin`, when given, must equal the SHA-256 of the
/// file's bytes. A path inside `repo_root` must be pinned: the change under review could
/// otherwise rewrite the floor it is judged against.
pub fn load(path: &Path, pin: Option<&str>, repo_root: Option<&Path>) -> Result<BasePolicy> {
    let pin = pin.map(str::trim).filter(|p| !p.is_empty());
    if let Some(p) = pin {
        if !is_sha256_hex(p) {
            bail!("--base-policy-sha256 is not a SHA-256 (64 hex digits)");
        }
    }
    let meta = std::fs::metadata(path)
        .with_context(|| format!("failed to read base policy {}", path.display()))?;
    if meta.len() > DisciplineConfig::MAX_CONFIG_BYTES as u64 {
        bail!(
            "base policy {} is {} bytes, exceeding MAX_CONFIG_BYTES ({} bytes)",
            path.display(),
            meta.len(),
            DisciplineConfig::MAX_CONFIG_BYTES
        );
    }
    let bytes = std::fs::read(path)
        .with_context(|| format!("failed to read base policy {}", path.display()))?;
    let sha256 = crate::report::gitlab::sha256_hex(&bytes);
    match pin {
        Some(p) if !p.eq_ignore_ascii_case(&sha256) => bail!(
            "base policy {} does not match its pin: --base-policy-sha256 is {}, the file hashes to {sha256}",
            path.display(),
            p.to_ascii_lowercase()
        ),
        Some(_) => {}
        None if inside(path, repo_root) => bail!(
            "base policy {} is inside the repository, where the change under review can edit it; pin it with --base-policy-sha256 (DISCIPLINE_BASE_POLICY_SHA256)",
            path.display()
        ),
        None => {}
    }
    if bytes.contains(&0) {
        bail!("base policy {} contains a NUL byte", path.display());
    }
    let text = String::from_utf8(bytes)
        .with_context(|| format!("base policy {} is not UTF-8", path.display()))?;
    let value: Value = toml::from_str(&text)
        .map_err(|e| anyhow::anyhow!("base policy {} is not valid TOML: {e}", path.display()))?;
    DisciplineConfig::from_toml_str(&text)
        .with_context(|| format!("base policy {} does not load", path.display()))?;
    Ok(BasePolicy { value, sha256 })
}

/// Whether `path` resolves inside `root`. A path that cannot be resolved is judged by its
/// spelling against the root, so a relative path counts as inside.
fn inside(path: &Path, root: Option<&Path>) -> bool {
    let Some(root) = root else {
        return path.is_relative();
    };
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let full = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    canon(&full).starts_with(canon(root))
}

/// `file` read over `policy`: tables merge key by key, any other value `file` sets
/// replaces the policy's (a list is replaced whole, as a list in `discipline.toml`
/// replaces the built-in one).
pub fn layer(policy: &Value, file: Value) -> Value {
    let mut out = policy.clone();
    layer_into(&mut out, file);
    out
}

fn layer_into(base: &mut Value, over: Value) {
    match (base, over) {
        (Value::Table(b), Value::Table(o)) => {
            for (k, v) in o {
                match b.get_mut(&k) {
                    Some(slot) => layer_into(slot, v),
                    None => {
                        b.insert(k, v);
                    }
                }
            }
        }
        (slot, v) => *slot = v,
    }
}

/// A configuration source text with the base policy under it: the policy alone when there
/// is no file, the text unchanged when there is no policy. A text that is not valid TOML is
/// returned as it is, so its reader reports its own parse error.
pub fn layer_text(policy: Option<&Value>, text: Option<String>) -> Result<Option<String>> {
    let Some(policy) = policy else {
        return Ok(text);
    };
    let layered = match text {
        None => policy.clone(),
        Some(t) => match toml::from_str::<Value>(&t) {
            Ok(v) => layer(policy, v),
            Err(_) => return Ok(Some(t)),
        },
    };
    Ok(Some(toml::to_string(&layered)?))
}

/// The keys `file` sets that have no direction to judge them by, as dotted paths. A
/// `[gates.<id>]` key is judged by [`direction_of`] (the fields of a list entry are judged
/// with their entry); a key of any other table by [`table_key_direction`].
pub fn unclassified_keys(file: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let Some(top) = file.as_table() else {
        return out;
    };
    for (name, v) in top {
        if name == "gates" {
            for (gate, table) in v.as_table().into_iter().flatten() {
                for key in table.as_table().into_iter().flat_map(|t| t.keys()) {
                    if direction_of(key).is_none() {
                        out.push(format!("gates.{gate}.{key}"));
                    }
                }
            }
        } else {
            leaves(name, v, &mut out);
        }
    }
    out
}

/// Every dotted leaf path under `prefix` with no entry in the table directions.
fn leaves(prefix: &str, v: &Value, out: &mut Vec<String>) {
    match v.as_table() {
        Some(t) if table_key_direction(prefix).is_none() => {
            for (k, child) in t {
                leaves(&format!("{prefix}.{k}"), child, out);
            }
        }
        _ => {
            if table_key_direction(prefix).is_none() {
                out.push(prefix.to_string());
            }
        }
    }
}

/// The loosenings of the configuration `file_text` against the base policy: `file_text`
/// (or no file) read over the policy, compared with the policy alone. A key with no
/// defined direction is an error, never a pass.
pub fn judge(policy: &Value, label: &str, file_text: Option<&str>) -> Result<Vec<Weakening>> {
    let file: Value = match file_text {
        Some(t) => {
            toml::from_str(t).map_err(|e| anyhow::anyhow!("{label} is not valid TOML: {e}"))?
        }
        None => Value::Table(Default::default()),
    };
    let unjudged = unclassified_keys(&file);
    if !unjudged.is_empty() {
        bail!(
            "{label} sets {} that the base policy cannot judge, having no defined direction: {}",
            if unjudged.len() == 1 { "a key" } else { "keys" },
            unjudged.join(", ")
        );
    }
    let floor = DisciplineConfig::from_toml_str(&toml::to_string(policy)?)?;
    let layered = DisciplineConfig::from_toml_str(&toml::to_string(&layer(policy, file))?)
        .with_context(|| format!("{label} read over the base policy does not load"))?;
    crate::guards::integrity::diff_configs_under(&floor, &layered, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(text: &str) -> BasePolicy {
        BasePolicy {
            value: toml::from_str(text).unwrap(),
            sha256: crate::report::gitlab::sha256_hex(text.as_bytes()),
        }
    }

    fn keys(p: &BasePolicy, file: Option<&str>) -> Vec<String> {
        judge(&p.value, "discipline.toml", file)
            .unwrap()
            .iter()
            .map(|w| format!("{}.{}", w.gate, w.key()))
            .collect()
    }

    const POLICY: &str = "[gates.pii]\nenabled = true\nexempt_paths = [\"vendor/**\"]\n\
                          [gates.test-floor]\nenabled = true\nmin_tests = 10\n\
                          [directives]\nmax_overrides = 2\n";

    #[test]
    fn a_tightening_or_restating_file_is_no_loosening() {
        let p = policy(POLICY);
        assert!(keys(&p, None).is_empty());
        assert!(keys(&p, Some("[meta]\nversion = 1\nname = \"r\"\n")).is_empty());
        // Raised floor, smaller exemption list, lower budget, one more gate on.
        let tighter = "[gates.test-floor]\nmin_tests = 20\n[gates.pii]\nexempt_paths = []\n\
                       [directives]\nmax_overrides = 1\n[gates.time-estimates]\nseverity = \"error\"\n";
        assert!(
            keys(&p, Some(tighter)).is_empty(),
            "{:?}",
            keys(&p, Some(tighter))
        );
    }

    #[test]
    fn each_loosening_of_the_policy_is_reported() {
        let p = policy(POLICY);
        assert_eq!(
            keys(&p, Some("[gates.pii]\nenabled = false\n")),
            ["pii.enabled"]
        );
        assert_eq!(
            keys(&p, Some("[gates.test-floor]\nmin_tests = 3\n")),
            ["test-floor.min_tests"]
        );
        assert_eq!(
            keys(
                &p,
                Some("[gates.pii]\nexempt_paths = [\"vendor/**\", \"src/**\"]\n")
            ),
            ["pii.exempt_paths"]
        );
        assert_eq!(
            keys(&p, Some("[directives]\nmax_overrides = 9\n")),
            ["directives.max_overrides"]
        );
        // A gate the policy leaves at its default is held to that default.
        assert_eq!(
            keys(&p, Some("[gates.time-estimates]\nenabled = false\n")),
            ["time-estimates.enabled"]
        );
        assert_eq!(
            keys(&p, Some("[meta]\nmode = \"advisory\"\n")),
            ["meta.mode"]
        );
    }

    #[test]
    fn the_file_is_read_over_the_policy_key_by_key() {
        let base: Value = toml::from_str(POLICY).unwrap();
        let over: Value = toml::from_str("[gates.pii]\nseverity = \"warning\"\n").unwrap();
        let out = layer(&base, over);
        assert_eq!(out["gates"]["pii"]["severity"].as_str(), Some("warning"));
        assert_eq!(out["gates"]["pii"]["enabled"].as_bool(), Some(true));
        assert_eq!(
            out["gates"]["test-floor"]["min_tests"].as_integer(),
            Some(10)
        );
        // A list replaces the policy's whole.
        let over: Value = toml::from_str("[gates.pii]\nexempt_paths = [\"a\"]\n").unwrap();
        assert_eq!(
            layer(&base, over)["gates"]["pii"]["exempt_paths"],
            Value::Array(vec![Value::String("a".into())])
        );
        // No policy: the text is unchanged; no file: the policy alone.
        assert_eq!(
            layer_text(None, Some("x".into())).unwrap().as_deref(),
            Some("x")
        );
        let alone = layer_text(Some(&base), None).unwrap().unwrap();
        assert_eq!(toml::from_str::<Value>(&alone).unwrap(), base);
    }

    #[test]
    fn a_key_with_no_direction_is_named_and_fails_closed() {
        let file: Value = toml::from_str(
            "[meta]\nname = \"r\"\n[gates.pii]\nenabled = true\nnot_a_key = 1\n[hooks.x]\ny = 1\n",
        )
        .unwrap();
        assert_eq!(
            unclassified_keys(&file),
            ["gates.pii.not_a_key", "hooks.x.y"]
        );
        let known: Value = toml::from_str(
            "[meta]\nname = \"r\"\n[directives]\nmax_overrides = 1\n[hooks.premature-stop]\nenabled = true\n[languages.c]\nmacros = [\"X\"]\n",
        )
        .unwrap();
        assert!(unclassified_keys(&known).is_empty());
        let p = policy(POLICY);
        let err = judge(
            &p.value,
            "discipline.toml",
            Some("[gates.pii]\nnot_a_key = 1\n"),
        )
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("gates.pii.not_a_key"),
            "{err:#}"
        );
    }

    #[test]
    fn a_policy_is_refused_when_unreadable_unpinned_in_the_repository_or_mismatched() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let outside = dir.path().join("policy.toml");
        std::fs::write(&outside, POLICY).unwrap();
        let sha = crate::report::gitlab::sha256_hex(POLICY.as_bytes());
        // Outside the repository: no pin needed; with the right pin: loads.
        assert_eq!(load(&outside, None, Some(&root)).unwrap().sha256, sha);
        assert!(load(&outside, Some(&sha.to_uppercase()), Some(&root)).is_ok());
        // A wrong pin, a malformed pin, a missing file.
        let wrong = "0".repeat(64);
        assert!(format!(
            "{:#}",
            load(&outside, Some(&wrong), Some(&root)).unwrap_err()
        )
        .contains("does not match its pin"));
        assert!(load(&outside, Some("abc"), Some(&root)).is_err());
        assert!(load(&dir.path().join("missing.toml"), None, Some(&root)).is_err());
        // Inside the repository: refused unpinned, accepted pinned.
        let vendored = root.join("policy.toml");
        std::fs::write(&vendored, POLICY).unwrap();
        assert!(
            format!("{:#}", load(&vendored, None, Some(&root)).unwrap_err())
                .contains("inside the repository")
        );
        assert!(load(&vendored, Some(&sha), Some(&root)).is_ok());
        // A file that does not load as a configuration.
        std::fs::write(&outside, "[gates.pii]\nnot_a_key = 1\n").unwrap();
        assert!(load(&outside, None, Some(&root)).is_err());
    }
}
