//! Hidden capability & orphan feature sentinel (`hidden-capability-orphan`).
//!
//! Catches prototype burial and unfollowed feature deletions when research or performance
//! work hits an obstacle:
//! 1. **`hidden-capability-orphan/hidden-public-item-untracked`:**
//!    A Rust `pub` item (`fn`, inherent `pub fn` method, `struct`, `enum`, `union`, `type`,
//!    `trait`, `const`, `static`, `mod`, or `#[macro_export] macro_rules!`) newly added with
//!    `#[doc(hidden)]` or newly demoted from visible `pub` to `#[doc(hidden)]` outside test
//!    scope, without an open non-closing tracking issue reference (`Refs #N`) or a scoped
//!    `allow-hidden-api:` directive.
//! 2. **`hidden-capability-orphan/cargo-feature-removed-untracked`:**
//!    A `[features]` entry removed from a modified `Cargo.toml` manifest without an open
//!    non-closing tracking issue reference or a scoped `allow-hidden-api:` directive.

use crate::ast::public_names::NameKind;
use crate::ast::LanguagePack;
use crate::could_not_check::{tag, Reason};
use crate::findings::FindingKind;
use crate::forge::ForgeKind;
use crate::gitctx::ChangeKind;
use crate::guards::{exempt_filter, unread_note, Context, GateOutcome, PathFilter};
use crate::references::{self, Reference, Verdict};
use crate::tokens;
use anyhow::{anyhow, bail, Context as _, Result};
use std::collections::{BTreeMap, BTreeSet};
use tree_sitter::Node;

pub const GATE: &str = "hidden-capability-orphan";

/// A `pub` Rust declaration carrying `#[doc(hidden)]` (or inside a `#![doc(hidden)]` scope).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiddenPubItem {
    pub name: String,
    pub kind: NameKind,
    pub line: usize,
}

fn node_text<'a>(node: Node, src: &'a str) -> &'a str {
    node.utf8_text(src.as_bytes()).unwrap_or("")
}

fn name_of(node: Node, src: &str, field: &str) -> Option<String> {
    node.child_by_field_name(field)
        .map(|n| node_text(n, src).to_string())
        .filter(|s| !s.is_empty())
}

fn named_children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

fn rust_is_pub(node: Node, src: &str) -> bool {
    named_children(node)
        .into_iter()
        .any(|c| c.kind() == "visibility_modifier" && node_text(c, src).trim() == "pub")
}

/// Checks whether a `tree-sitter-rust` `attribute_item` or `inner_attribute_item` AST node
/// carries `doc(..., hidden, ...)` (including `#[cfg_attr(..., doc(hidden))]`), without
/// matching comments or string literals.
fn attr_node_has_doc_hidden(attr_node: Node, src: &str) -> bool {
    // Collect identifier and punctuation tokens from the attribute AST, skipping comments
    // and string literals so `#[doc = "not #[doc(hidden)]"]` never false-positives.
    fn collect_tokens(n: Node, src: &str, out: &mut Vec<String>) {
        if matches!(
            n.kind(),
            "line_comment" | "block_comment" | "string_literal" | "raw_string_literal"
        ) {
            return;
        }
        if n.child_count() == 0 {
            let t = node_text(n, src).trim();
            if !t.is_empty() {
                out.push(t.to_string());
            }
            return;
        }
        let mut cursor = n.walk();
        for child in n.children(&mut cursor) {
            collect_tokens(child, src, out);
        }
    }

    let mut toks = Vec::new();
    collect_tokens(attr_node, src, &mut toks);

    // Look for `doc` followed by `(` ... `hidden` (not followed by `=`) ... `)` at depth 1.
    for i in 0..toks.len() {
        if toks[i] == "doc" && toks.get(i + 1).map(String::as_str) == Some("(") {
            let mut depth = 0usize;
            for j in (i + 1)..toks.len() {
                match toks[j].as_str() {
                    "(" => depth += 1,
                    ")" => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            break;
                        }
                    }
                    "hidden" if depth == 1 => {
                        let prev_ok = j > 0 && matches!(toks[j - 1].as_str(), "(" | ",");
                        let next_ok = toks
                            .get(j + 1)
                            .is_some_and(|n| matches!(n.as_str(), ")" | ","));
                        if prev_ok && next_ok {
                            return true;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    false
}

fn attr_node_has_macro_export(attr_node: Node, src: &str) -> bool {
    let folded: String = node_text(attr_node, src).split_whitespace().collect();
    folded.contains("#[macro_export]") || folded.contains("macro_export)")
}

fn preceding_outer_attrs<'t>(siblings: &[Node<'t>], index: usize) -> Vec<Node<'t>> {
    siblings[..index]
        .iter()
        .rev()
        .take_while(|n| {
            matches!(
                n.kind(),
                "attribute_item" | "line_comment" | "block_comment"
            )
        })
        .copied()
        .filter(|n| n.kind() == "attribute_item")
        .collect()
}

fn scope_has_inner_doc_hidden(scope_node: Node, src: &str) -> bool {
    named_children(scope_node)
        .into_iter()
        .any(|c| c.kind() == "inner_attribute_item" && attr_node_has_doc_hidden(c, src))
}

fn qualify(prefix: &[String], name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{}::{name}", prefix.join("::"))
    }
}

fn is_macro_internal_name(qualified_name: &str) -> bool {
    qualified_name.split("::").any(|seg| seg.starts_with("__"))
}

fn walk_rust_hidden_pub_items(
    scope_node: Node,
    src: &str,
    prefix: &mut Vec<String>,
    inherited_hidden: bool,
    skip_macro_internals: bool,
    out: &mut Vec<HiddenPubItem>,
) {
    let scope_hidden = inherited_hidden || scope_has_inner_doc_hidden(scope_node, src);
    let children = named_children(scope_node);

    for (i, item) in children.iter().copied().enumerate() {
        let attrs = preceding_outer_attrs(&children, i);
        let own_hidden = attrs.iter().any(|a| attr_node_has_doc_hidden(*a, src));
        let effective_hidden = scope_hidden || own_hidden;

        let kind = match item.kind() {
            "function_item" => Some(NameKind::Function),
            "struct_item" | "enum_item" | "union_item" | "type_item" | "trait_item" => {
                Some(NameKind::Type)
            }
            "const_item" | "static_item" => Some(NameKind::Const),
            "mod_item" => Some(NameKind::Module),
            _ => None,
        };

        if let Some(kind) = kind {
            if !rust_is_pub(item, src) {
                continue;
            }
            let Some(name) = name_of(item, src, "name") else {
                continue;
            };
            let qualified = qualify(prefix, &name);
            if effective_hidden && !(skip_macro_internals && is_macro_internal_name(&qualified)) {
                out.push(HiddenPubItem {
                    name: qualified,
                    kind,
                    line: item.start_position().row + 1,
                });
            }
            if item.kind() == "mod_item" {
                if let Some(body) = item.child_by_field_name("body") {
                    prefix.push(name);
                    walk_rust_hidden_pub_items(
                        body,
                        src,
                        prefix,
                        effective_hidden,
                        skip_macro_internals,
                        out,
                    );
                    prefix.pop();
                }
            }
            continue;
        }

        match item.kind() {
            "impl_item" if item.child_by_field_name("trait").is_none() => {
                let Some(ty_node) = item.child_by_field_name("type") else {
                    continue;
                };
                let raw_ty = node_text(ty_node, src);
                let ty = raw_ty
                    .split('<')
                    .next()
                    .unwrap_or(raw_ty)
                    .trim()
                    .to_string();
                let Some(body) = item.child_by_field_name("body") else {
                    continue;
                };
                let impl_hidden = effective_hidden || scope_has_inner_doc_hidden(body, src);
                let members = named_children(body);
                for (m_idx, member) in members.iter().copied().enumerate() {
                    if member.kind() != "function_item" || !rust_is_pub(member, src) {
                        continue;
                    }
                    let member_attrs = preceding_outer_attrs(&members, m_idx);
                    let member_hidden = impl_hidden
                        || member_attrs
                            .iter()
                            .any(|a| attr_node_has_doc_hidden(*a, src));
                    if !member_hidden {
                        continue;
                    }
                    if let Some(m_name) = name_of(member, src, "name") {
                        let qualified = qualify(prefix, &format!("{ty}::{m_name}"));
                        if !(skip_macro_internals && is_macro_internal_name(&qualified)) {
                            out.push(HiddenPubItem {
                                name: qualified,
                                kind: NameKind::Method,
                                line: member.start_position().row + 1,
                            });
                        }
                    }
                }
            }
            "macro_definition" => {
                let exported = attrs.iter().any(|a| attr_node_has_macro_export(*a, src));
                if exported && effective_hidden {
                    if let Some(name) = name_of(item, src, "name") {
                        if !(skip_macro_internals && is_macro_internal_name(&name)) {
                            out.push(HiddenPubItem {
                                name,
                                kind: NameKind::Macro,
                                line: item.start_position().row + 1,
                            });
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Extracts all `#[doc(hidden)] pub` declarations from Rust source `src`.
/// Fails closed when the source contains syntax errors.
pub fn extract_rust_doc_hidden_pub_items(
    path: &str,
    src: &str,
    skip_macro_internals: bool,
) -> Result<Vec<HiddenPubItem>> {
    let tree = crate::ast::source_text::parse_file_as(
        &tree_sitter_rust::LANGUAGE.into(),
        "the Rust",
        path,
        src,
    )?;
    let root = tree.root_node();
    if root.has_error() {
        bail!("could not parse `{path}`: syntax error in Rust source");
    }
    let mut out = Vec::new();
    walk_rust_hidden_pub_items(
        root,
        src,
        &mut Vec::new(),
        false,
        skip_macro_internals,
        &mut out,
    );
    Ok(out)
}

/// Computes `#[doc(hidden)] pub` items present on `head_src` that were not already
/// `#[doc(hidden)] pub` on `base_src` (by `(name, kind)`).
/// Returns `(new_items, base_unparsed_note)`.
pub fn diff_doc_hidden_pub_items(
    path: &str,
    base_src: Option<&str>,
    head_src: &str,
    skip_macro_internals: bool,
) -> Result<(Vec<HiddenPubItem>, Option<String>)> {
    let head_items = extract_rust_doc_hidden_pub_items(path, head_src, skip_macro_internals)?;
    let mut note = None;
    let base_keys: BTreeSet<(String, NameKind)> = match base_src {
        Some(b) => match extract_rust_doc_hidden_pub_items(path, b, skip_macro_internals) {
            Ok(items) => items.into_iter().map(|i| (i.name, i.kind)).collect(),
            Err(_) => {
                note = Some(format!(
                    "base side of `{path}` had syntax errors; every head `#[doc(hidden)] pub` item was judged as newly hidden"
                ));
                BTreeSet::new()
            }
        },
        None => BTreeSet::new(),
    };

    let added = head_items
        .into_iter()
        .filter(|i| !base_keys.contains(&(i.name.clone(), i.kind)))
        .collect();
    Ok((added, note))
}

/// Extracts `[features]` keys present in `base_toml` that are absent in `head_toml`.
/// Fails closed if `head_toml` is not valid TOML; if `base_toml` does not parse, returns
/// an empty list with a note.
pub fn diff_removed_cargo_features(
    path: &str,
    base_toml: &str,
    head_toml: &str,
) -> Result<(Vec<String>, Option<String>)> {
    let head_val: toml::Value = toml::from_str(head_toml)
        .with_context(|| format!("could not parse `{path}` at head as valid TOML"))?;
    let base_val: toml::Value = match toml::from_str(base_toml) {
        Ok(v) => v,
        Err(_) => {
            return Ok((
                Vec::new(),
                Some(format!(
                    "base side of `{path}` was not valid TOML; feature diff skipped"
                )),
            ));
        }
    };

    let base_features: BTreeSet<&str> = base_val
        .get("features")
        .and_then(toml::Value::as_table)
        .map(|t| t.keys().map(String::as_str).collect())
        .unwrap_or_default();
    let head_features: BTreeSet<&str> = head_val
        .get("features")
        .and_then(toml::Value::as_table)
        .map(|t| t.keys().map(String::as_str).collect())
        .unwrap_or_default();

    let removed = base_features
        .difference(&head_features)
        .map(|s| (*s).to_string())
        .collect();
    Ok((removed, None))
}

/// Collects all non-closing, non-pull follow-up issue references from the PR body and
/// branch commit bodies (excluding one-line PR titles and commit subjects, where squash-merge
/// `(#PR)` suffixes sit), and excluding any issue number that the change marks as closing
/// (`Closes #N`) anywhere in its title, body, or commits, as well as the pull request's own number.
pub fn non_closing_issue_references(ctx: &Context, kind: ForgeKind) -> Result<Vec<Reference>> {
    let mut closing_chunks = Vec::new();
    let mut body_chunks = Vec::new();
    if let Some(ref title) = ctx.pr_title {
        closing_chunks.push(title.clone());
    }
    if let Some(ref body) = ctx.pr_body {
        closing_chunks.push(body.clone());
        body_chunks.push(body.clone());
    }
    if ctx.config.directives.sources.iter().any(|s| s == "commits") || ctx.pr_body.is_none() {
        for (_, msg) in ctx.git.commits()? {
            closing_chunks.push(msg.clone());
            if let Some((_, commit_body)) = msg.split_once('\n') {
                let trimmed = commit_body.trim();
                if !trimmed.is_empty() {
                    body_chunks.push(trimmed.to_string());
                }
            }
        }
    }
    let all_for_closing = references::parse(&closing_chunks.join("\n"), kind, &[]);
    let mut excluded: BTreeSet<(Option<String>, u64)> = all_for_closing
        .iter()
        .filter(|r| r.closing && !r.pull)
        .map(|r| (r.repo.as_ref().map(|s| s.to_ascii_lowercase()), r.number))
        .collect();
    if let Some(pr_num) = ctx
        .forge
        .as_ref()
        .and_then(|f| f.pull.as_ref())
        .map(|p| p.number)
    {
        excluded.insert((None, pr_num));
    }

    let body_refs = references::parse(&body_chunks.join("\n"), kind, &[]);
    Ok(filter_non_closing_with_excluded(&body_refs, &excluded))
}

pub fn filter_non_closing_issue_references(all: &[Reference]) -> Vec<Reference> {
    let closing_numbers: BTreeSet<(Option<String>, u64)> = all
        .iter()
        .filter(|r| r.closing && !r.pull)
        .map(|r| (r.repo.as_ref().map(|s| s.to_ascii_lowercase()), r.number))
        .collect();
    filter_non_closing_with_excluded(all, &closing_numbers)
}

fn filter_non_closing_with_excluded(
    candidates: &[Reference],
    excluded: &BTreeSet<(Option<String>, u64)>,
) -> Vec<Reference> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for r in candidates {
        if r.closing || r.pull {
            continue;
        }
        let key = (r.repo.as_ref().map(|s| s.to_ascii_lowercase()), r.number);
        if excluded.contains(&key) || (key.0.is_some() && excluded.contains(&(None, r.number))) {
            continue;
        }
        if seen.insert(key) {
            out.push(r.clone());
        }
    }
    out
}

enum TrackingCheck {
    Satisfied,
    Missing,
    NoneOpen(String),
}

fn check_open_tracking_issue(ctx: &Context) -> Result<(TrackingCheck, Vec<String>)> {
    let settings = &ctx.config.gates.hidden_capability_orphan;
    let mut notes = Vec::new();

    if settings.verify_references {
        let access = ctx.forge.as_ref().ok_or_else(|| {
            tag(
                Reason::Forge,
                anyhow!(
                    "`gates.{GATE}.verify_references` needs the forge, and this run has no forge access"
                ),
            )
        })?;
        let forge = (access.identify)().map_err(|e| {
            tag(
                Reason::Forge,
                anyhow!("{GATE} cannot identify the forge: {e}"),
            )
        })?;
        let candidates = non_closing_issue_references(ctx, forge.kind)?;
        if candidates.is_empty() {
            return Ok((TrackingCheck::Missing, notes));
        }
        let resolved =
            references::resolve_all(access.api, &forge, &candidates, &settings.reference_repos)
                .map_err(|e| {
                    tag(
                        Reason::Forge,
                        anyhow!("{GATE} could not verify tracking issue references: {e}"),
                    )
                })?;
        notes.push(format!(
            "tracking references: {}",
            resolved
                .iter()
                .map(|r| r.describe())
                .collect::<Vec<_>>()
                .join("; ")
        ));
        if resolved.iter().any(|r| r.verdict == Verdict::Issue) {
            return Ok((TrackingCheck::Satisfied, notes));
        }
        let detail = resolved
            .iter()
            .map(|r| r.describe())
            .collect::<Vec<_>>()
            .join(", ");
        return Ok((TrackingCheck::NoneOpen(detail), notes));
    }

    let candidates = non_closing_issue_references(ctx, ForgeKind::GitHub)?;
    if candidates.is_empty() {
        Ok((TrackingCheck::Missing, notes))
    } else {
        notes.push(format!(
            "tracking issue reference(s) {} accepted syntactically (`verify_references = false`; open state not checked against forge)",
            candidates
                .iter()
                .map(|r| r.text.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
        Ok((TrackingCheck::Satisfied, notes))
    }
}

fn find_item_override(
    ctx: &Context,
    kind: &'static FindingKind,
    subjects: &[String],
    path: &str,
    line: Option<usize>,
) -> Option<crate::tokens::OverrideRecord> {
    for subj in subjects {
        if let Some(ov) = ctx.find_override(GATE, kind, tokens::ALLOW_HIDDEN_API, subj) {
            return Some(ov);
        }
    }
    if let Some(line) = line {
        let exact = format!("{path}:{line}");
        if let Some(ov) = ctx.find_override(GATE, kind, tokens::ALLOW_HIDDEN_API, &exact) {
            return Some(ov);
        }
    }
    let basename = path.rsplit('/').next().unwrap_or(path);
    ctx.find_whole_file_override(GATE, kind, tokens::ALLOW_HIDDEN_API, path)
        .or_else(|| {
            (basename != path)
                .then(|| {
                    ctx.find_whole_file_override(GATE, kind, tokens::ALLOW_HIDDEN_API, basename)
                })
                .flatten()
        })
}

pub fn evaluate_hidden_capability_orphan(ctx: &Context) -> Result<GateOutcome> {
    let settings = &ctx.config.gates.hidden_capability_orphan;
    let exempt = exempt_filter(settings)?;
    let manifest_filter = PathFilter::new(&settings.manifests)?;
    let mut out = GateOutcome::new(GATE);
    let severity = ctx.overridable(settings.severity);

    let changed = ctx.git.changed_files()?;
    let rust_pack = crate::ast::rust::RustPack;
    let declared_test_paths = &ctx.config.tests.paths;

    let mut pending_hidden: Vec<(String, HiddenPubItem)> = Vec::new();
    let mut pending_removed_features: Vec<(String, String)> = Vec::new();

    for file in &changed {
        if file.kind == ChangeKind::Deleted || exempt.matches(&file.path) {
            continue;
        }

        if rust_pack.matches(&file.path) {
            let is_test = rust_pack.is_test_path(&file.path)
                || crate::ast::functions::declared_test_path(&file.path, declared_test_paths);
            if is_test {
                continue;
            }
            let Some(head_src) = ctx.git.head_content(&file.path)? else {
                out.notes.push(unread_note(&file.path));
                continue;
            };
            let base_src = if file.kind == ChangeKind::Added {
                None
            } else {
                ctx.git.base_content(&file.old_path)?
            };
            out.examined += 1;
            let (added_hidden, note) = diff_doc_hidden_pub_items(
                &file.path,
                base_src.as_deref(),
                &head_src,
                settings.skip_macro_internals,
            )?;
            if let Some(n) = note {
                out.notes.push(n);
            }
            for item in added_hidden {
                pending_hidden.push((file.path.clone(), item));
            }
            continue;
        }

        if settings.check_removed_features
            && file.kind != ChangeKind::Added
            && manifest_filter.matches(&file.path)
        {
            let Some(head_toml) = ctx.git.head_content(&file.path)? else {
                out.notes.push(unread_note(&file.path));
                continue;
            };
            let Some(base_toml) = ctx.git.base_content(&file.old_path)? else {
                continue;
            };
            out.examined += 1;
            let (removed, note) = diff_removed_cargo_features(&file.path, &base_toml, &head_toml)?;
            if let Some(n) = note {
                out.notes.push(n);
            }
            for feat in removed {
                pending_removed_features.push((file.path.clone(), feat));
            }
        }
    }

    if pending_hidden.is_empty() && pending_removed_features.is_empty() {
        return Ok(out);
    }

    // Partition items already covered by a scoped `allow-hidden-api:` directive before
    // requiring a forge lookup, so a fully waived change does not fail offline when no
    // tracking issue exists.
    let mut unwaived_hidden = Vec::new();
    for (path, item) in pending_hidden {
        let leaf = item
            .name
            .rsplit("::")
            .next()
            .unwrap_or(&item.name)
            .to_string();
        let mut subjects = vec![item.name.clone()];
        if leaf != item.name {
            subjects.push(leaf);
        }
        if let Some(ov) = find_item_override(
            ctx,
            &crate::findings::HIDDEN_PUBLIC_ITEM_UNTRACKED,
            &subjects,
            &path,
            Some(item.line),
        ) {
            out.overrides.push(ov);
        } else {
            unwaived_hidden.push((path, item));
        }
    }

    let mut unwaived_features = Vec::new();
    for (path, feat) in pending_removed_features {
        let subjects = vec![feat.clone(), format!("feature:{feat}")];
        if let Some(ov) = find_item_override(
            ctx,
            &crate::findings::CARGO_FEATURE_REMOVED_UNTRACKED,
            &subjects,
            &path,
            None,
        ) {
            out.overrides.push(ov);
        } else {
            unwaived_features.push((path, feat));
        }
    }

    if unwaived_hidden.is_empty() && unwaived_features.is_empty() {
        return Ok(out);
    }

    let (tracking, notes) = check_open_tracking_issue(ctx)?;
    out.notes.extend(notes);

    let missing_reason = match tracking {
        TrackingCheck::Satisfied => return Ok(out),
        TrackingCheck::Missing => {
            "change carries no non-closing tracking issue reference (`Refs #N`)".to_string()
        }
        TrackingCheck::NoneOpen(detail) => {
            format!("no non-closing tracking reference resolves to an open issue ({detail})")
        }
    };

    // Group unwaived removed features by path so anchors remain distinct per `(path, feat)`.
    let mut by_manifest: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (path, feat) in unwaived_features {
        by_manifest.entry(path).or_default().push(feat);
    }

    for (path, item) in unwaived_hidden {
        out.push(
            severity,
            &crate::findings::HIDDEN_PUBLIC_ITEM_UNTRACKED,
            Some(&path),
            Some(item.line),
            format!(
                "`#[doc(hidden)] pub` {} `{}` added in `{}` without an open follow-up tracking issue: {}",
                item.kind.as_str(),
                item.name,
                path,
                missing_reason
            ),
            &format!(
                "link an open non-closing tracking issue (`Refs #123`) in the PR description, expose `{}` publicly, or add `allow-hidden-api: {} <rationale>`",
                item.name, item.name
            ),
        );
    }

    for (path, feats) in by_manifest {
        for feat in feats {
            out.push(
                severity,
                &crate::findings::CARGO_FEATURE_REMOVED_UNTRACKED,
                Some(&path),
                None,
                format!(
                    "Cargo feature `{feat}` removed from `{path}` without an open follow-up tracking issue: {missing_reason}"
                ),
                &format!(
                    "link an open non-closing tracking issue (`Refs #123`) in the PR description, keep `{feat}`, or add `allow-hidden-api: {feat} <rationale>`"
                ),
            );
            out.anchor_last(format!("feature:{feat}"));
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ast_detects_new_and_newly_demoted_doc_hidden_pub_items_and_ignores_comments() {
        let base = "\
pub fn public_entry(keys: &[u64]) -> usize { keys.len() }
#[doc(hidden)]
pub fn existing_hidden() {}
";
        let head = "\
/// Comment mentioning #[doc(hidden)] on a normal public fn does NOT count.
#[doc = \"still visible, mentions #[doc(hidden)] in doc literal\"]
pub fn public_entry(keys: &[u64]) -> usize { keys.len() }

#[doc(hidden)]
pub fn existing_hidden() {}

#[doc(hidden)]
pub fn get_batch_lockstep(keys: &[u64]) -> usize { keys.len() }

#[doc(hidden)]
pub fn __macro_helper() {}

pub struct Engine;
impl Engine {
    #[cfg_attr(not(test), doc(hidden))]
    pub fn prefetch_batch(&self) {}
    fn private_helper(&self) {}
}
";
        let (added, note) =
            diff_doc_hidden_pub_items("src/lib.rs", Some(base), head, true).unwrap();
        assert!(note.is_none());
        let names: Vec<(&str, NameKind)> =
            added.iter().map(|i| (i.name.as_str(), i.kind)).collect();
        assert_eq!(
            names,
            vec![
                ("get_batch_lockstep", NameKind::Function),
                ("Engine::prefetch_batch", NameKind::Method),
            ]
        );

        // With skip_macro_internals = false, `__macro_helper` is included too.
        let (with_internal, _) =
            diff_doc_hidden_pub_items("src/lib.rs", Some(base), head, false).unwrap();
        assert_eq!(with_internal.len(), 3);
    }

    #[test]
    fn detects_existing_pub_fn_demoted_to_doc_hidden() {
        let base = "pub fn batch_lookup() -> u64 { 1 }\n";
        let head = "#[doc(hidden)]\npub fn batch_lookup() -> u64 { 1 }\n";
        let (added, _) = diff_doc_hidden_pub_items("src/lib.rs", Some(base), head, true).unwrap();
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].name, "batch_lookup");
    }

    #[test]
    fn cargo_feature_diff_catches_removed_features_and_ignores_added_ones() {
        let base = "\
[package]
name = \"demo\"
version = \"0.1.0\"

[features]
default = [\"std\"]
std = []
small-array-fast-path = []
";
        let head = "\
[package]
name = \"demo\"
version = \"0.1.0\"

[features]
default = [\"std\"]
std = []
ablation-unstriped = []
";
        let (removed, note) = diff_removed_cargo_features("Cargo.toml", base, head).unwrap();
        assert!(note.is_none());
        assert_eq!(removed, vec!["small-array-fast-path".to_string()]);
    }

    #[test]
    fn closing_issue_does_not_count_as_non_closing_followup() {
        let refs = references::parse("Closes #100\nRefs #100\nRefs #205", ForgeKind::GitHub, &[]);
        let filtered = filter_non_closing_issue_references(&refs);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].number, 205);
    }
}
