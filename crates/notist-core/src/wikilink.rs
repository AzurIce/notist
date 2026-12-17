//! Frontend-agnostic extensionless shortest-unique-suffix WikiLink resolution
//! and anchor matching shared across IDE/LSP diagnostics, goto-definition,
//! backlinks, completions, HTML preview, and SSG builds.

use std::collections::{BTreeMap, BTreeSet};

use crate::ast::Span;
use crate::module::{normalize_path, resolve_import_path};
use crate::text::heading_slug;

/// File extensions (without leading dot) handled by registered built-in Notist
/// document frontends.
///
/// WikiLinks omit these extensions by default; non-document files (`.png`,
/// `.pdf`, `.not`, etc.) always require their explicit extension. Adding a new
/// document frontend extension here automatically enables extensionless
/// WikiLink resolution, disambiguation, and completions everywhere.
pub const DOCUMENT_FRONTEND_EXTENSIONS: &[&str] = &["md", "markdown", "nmd", "notmd"];

/// Return `true` if `ext` (without leading dot, case-insensitive) belongs to
/// `doc_extensions`.
pub fn is_document_extension_in(ext: &str, doc_extensions: &[&str]) -> bool {
    doc_extensions.iter().any(|e| e.eq_ignore_ascii_case(ext))
}

/// Return `true` if `ext` (without leading dot, case-insensitive) is a
/// registered built-in Notist document frontend extension.
pub fn is_document_extension(ext: &str) -> bool {
    is_document_extension_in(ext, DOCUMENT_FRONTEND_EXTENSIONS)
}

/// If `path` ends with `.ext` where `ext` is in `doc_extensions` and the file
/// stem before that dot is non-empty, return `Some(path_without_ext)`.
pub fn strip_document_extension_with<'a>(
    path: &'a str,
    doc_extensions: &[&str],
) -> Option<&'a str> {
    let (prefix, ext) = path.rsplit_once('.')?;
    if ext.contains('/') {
        return None;
    }
    let file_stem = prefix.rsplit_once('/').map_or(prefix, |(_, s)| s);
    if file_stem.is_empty() {
        return None;
    }
    if is_document_extension_in(ext, doc_extensions) {
        Some(prefix)
    } else {
        None
    }
}

/// Strip a registered built-in document frontend extension from `path`, if present.
pub fn strip_document_extension(path: &str) -> Option<&str> {
    strip_document_extension_with(path, DOCUMENT_FRONTEND_EXTENSIONS)
}

/// Return `true` if `path` has an extension in `doc_extensions`.
pub fn has_document_extension_in(path: &str, doc_extensions: &[&str]) -> bool {
    strip_document_extension_with(path, doc_extensions).is_some()
}

/// Return `true` if `path` has a registered built-in document frontend extension.
pub fn has_document_extension(path: &str) -> bool {
    has_document_extension_in(path, DOCUMENT_FRONTEND_EXTENSIONS)
}

/// Split a raw WikiLink payload (with optional `|label` display suffix and
/// optional `#anchor`) into `(raw_path, optional_anchor)`.
pub fn split_wikilink_raw(raw: &str) -> (&str, Option<&str>) {
    let without_label = raw.split_once('|').map_or(raw, |(t, _)| t).trim();
    match without_label.split_once('#') {
        Some((path, anchor)) => {
            let path = path.trim();
            let anchor = anchor.trim();
            (path, (!anchor.is_empty()).then_some(anchor))
        }
        None => (without_label, None),
    }
}

/// Return `true` iff `suffix` matches `full_path` at a complete path-segment
/// boundary (`full_path == suffix` or `full_path` ends with `/{suffix}`).
pub fn matches_segment_suffix(full_path: &str, suffix: &str) -> bool {
    if full_path == suffix {
        return true;
    }
    full_path
        .strip_suffix(suffix)
        .is_some_and(|prefix| prefix.ends_with('/'))
}

/// Look up `anchor` in a document's `anchors` map, matching either the exact
/// key or `heading_slug(anchor)` so raw Chinese/spaced heading text resolves
/// to its canonical heading anchor.
pub fn resolve_document_anchor<'a>(
    anchors: &'a BTreeMap<String, Span>,
    anchor: &str,
) -> Option<(&'a str, Span)> {
    if let Some((k, &span)) = anchors.get_key_value(anchor) {
        return Some((k.as_str(), span));
    }
    let slug = heading_slug(anchor);
    if let Some((k, &span)) = anchors.get_key_value(&slug) {
        return Some((k.as_str(), span));
    }
    None
}

/// Result of resolving a `[[...]]` WikiLink target against a workspace file set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WikiLinkResolution {
    /// Uniquely resolved to a workspace-relative POSIX path and optional anchor.
    Resolved {
        target: String,
        anchor: Option<String>,
    },
    /// Multiple workspace files match the WikiLink target.
    Ambiguous {
        /// Sorted conflicting normalized workspace paths.
        candidates: Vec<String>,
        anchor: Option<String>,
        /// `true` when all candidates share the exact same stem path and differ
        /// only by document frontend extension (so the user should specify the extension).
        extension_collision: bool,
    },
    /// No workspace file matches the WikiLink target.
    NotFound { anchor: Option<String> },
    /// Syntactically invalid target or path escaping the workspace root.
    Invalid(String),
}

/// Resolve a WikiLink target against `workspace_files` using the built-in
/// [`DOCUMENT_FRONTEND_EXTENSIONS`].
///
/// `workspace_files` should contain normalized workspace-relative POSIX paths
/// excluding canonical external/builtin package module keys.
pub fn resolve_wikilink_target(
    from_path: &str,
    raw_target: &str,
    workspace_files: &[String],
) -> WikiLinkResolution {
    resolve_wikilink_target_with_extensions(
        from_path,
        raw_target,
        workspace_files,
        DOCUMENT_FRONTEND_EXTENSIONS,
    )
}

/// Parameterized version of [`resolve_wikilink_target`] accepting an explicit
/// list of registered document frontend extensions (without leading dots).
pub fn resolve_wikilink_target_with_extensions(
    from_path: &str,
    raw_target: &str,
    workspace_files: &[String],
    doc_extensions: &[&str],
) -> WikiLinkResolution {
    let (raw_path, raw_anchor) = split_wikilink_raw(raw_target);
    if raw_path.contains(['\\', '\0']) {
        return WikiLinkResolution::Invalid("invalid local wikilink path".into());
    }
    let anchor = match raw_anchor {
        Some(a) => match percent_decode_utf8(a) {
            Ok(decoded) => Some(decoded),
            Err(()) => return WikiLinkResolution::Invalid("invalid UTF-8 in anchor".into()),
        },
        None => None,
    };

    if raw_path.is_empty() {
        return if anchor.is_some() {
            let current = normalize_path(from_path).unwrap_or_else(|| from_path.to_owned());
            WikiLinkResolution::Resolved {
                target: current,
                anchor,
            }
        } else {
            WikiLinkResolution::Invalid("empty wikilink target".into())
        };
    }

    if raw_path.ends_with('/') {
        return WikiLinkResolution::NotFound { anchor };
    }

    // Explicit relative (`./`, `../`) or workspace-root (`/`) path.
    if raw_path.starts_with("./") || raw_path.starts_with("../") || raw_path.starts_with('/') {
        let resolved = if let Some(stripped) = raw_path.strip_prefix('/') {
            if stripped.is_empty() {
                return WikiLinkResolution::Invalid("empty wikilink target".into());
            }
            match normalize_path(stripped) {
                Some(p) => p,
                None => {
                    return WikiLinkResolution::Invalid(format!(
                        "wikilink `{raw_target}` escapes the workspace root"
                    ));
                }
            }
        } else {
            match resolve_import_path(from_path, raw_path) {
                Ok(p) => p,
                Err(_) => {
                    return WikiLinkResolution::Invalid(format!(
                        "wikilink `{raw_target}` escapes the workspace root"
                    ));
                }
            }
        };

        // 1. Exact file match always wins.
        if workspace_files.iter().any(|f| f == &resolved) {
            return WikiLinkResolution::Resolved {
                target: resolved,
                anchor,
            };
        }

        // 2. If the explicit path does not already end with a document frontend
        //    extension, check all registered document frontend extensions.
        if !has_document_extension_in(&resolved, doc_extensions) {
            let mut matches: BTreeSet<String> = BTreeSet::new();
            for file in workspace_files {
                if strip_document_extension_with(file, doc_extensions) == Some(resolved.as_str()) {
                    matches.insert(file.clone());
                }
            }
            let candidates: Vec<String> = matches.into_iter().collect();
            return match candidates.len() {
                0 => WikiLinkResolution::NotFound { anchor },
                1 => WikiLinkResolution::Resolved {
                    target: candidates.into_iter().next().unwrap(),
                    anchor,
                },
                _ => WikiLinkResolution::Ambiguous {
                    candidates,
                    anchor,
                    extension_collision: true,
                },
            };
        }

        return WikiLinkResolution::NotFound { anchor };
    }

    // Default WikiLink shorthand: complete path-segment suffix matching across
    // workspace files.
    let Some(needle) = normalize_path(raw_path) else {
        return WikiLinkResolution::Invalid(format!(
            "wikilink `{raw_target}` escapes the workspace root"
        ));
    };
    if needle.is_empty() {
        return WikiLinkResolution::NotFound { anchor };
    }

    let mut matches: BTreeSet<String> = BTreeSet::new();
    for file in workspace_files {
        if file_matches_wikilink_shorthand(file, &needle, doc_extensions) {
            matches.insert(file.clone());
        }
    }
    let candidates: Vec<String> = matches.into_iter().collect();
    match candidates.len() {
        0 => WikiLinkResolution::NotFound { anchor },
        1 => WikiLinkResolution::Resolved {
            target: candidates.into_iter().next().unwrap(),
            anchor,
        },
        _ => {
            let first_stem = strip_document_extension_with(&candidates[0], doc_extensions);
            let extension_collision = first_stem.is_some()
                && candidates
                    .iter()
                    .all(|c| strip_document_extension_with(c, doc_extensions) == first_stem);
            WikiLinkResolution::Ambiguous {
                candidates,
                anchor,
                extension_collision,
            }
        }
    }
}

/// Compute the shortest unique WikiLink form for `target` within
/// `workspace_files`, using the built-in [`DOCUMENT_FRONTEND_EXTENSIONS`].
///
/// Strips registered document frontend extensions whenever unique; preserves
/// the extension when another document frontend shares the same stem or for
/// non-document assets. Falls back to workspace-root `/...` when a root-level
/// file collides with a nested file of the same name.
pub fn shortest_unique_wikilink(target: &str, workspace_files: &[String]) -> String {
    shortest_unique_wikilink_with_extensions(target, workspace_files, DOCUMENT_FRONTEND_EXTENSIONS)
}

/// Parameterized version of [`shortest_unique_wikilink`] accepting an explicit
/// list of registered document frontend extensions.
pub fn shortest_unique_wikilink_with_extensions(
    target: &str,
    workspace_files: &[String],
    doc_extensions: &[&str],
) -> String {
    let target = normalize_path(target).unwrap_or_else(|| target.to_owned());
    let in_workspace = workspace_files.iter().any(|f| f == &target);

    if let Some(stem) = strip_document_extension_with(&target, doc_extensions) {
        let stem_segments: Vec<&str> = stem.split('/').collect();
        if !in_workspace {
            return (*stem_segments.last().unwrap_or(&stem)).to_owned();
        }
        // 1. Prefer the shortest extensionless path-segment suffix that is unique.
        for k in 1..=stem_segments.len() {
            let cand = stem_segments[stem_segments.len() - k..].join("/");
            if shorthand_matches_uniquely(&cand, &target, workspace_files, doc_extensions) {
                return cand;
            }
        }
        // 2. If another document frontend shares the same stem (e.g. `foo.md` vs
        //    `foo.notmd`), try the shortest explicit-extension suffix.
        let full_segments: Vec<&str> = target.split('/').collect();
        for k in 1..=full_segments.len() {
            let cand = full_segments[full_segments.len() - k..].join("/");
            if shorthand_matches_uniquely(&cand, &target, workspace_files, doc_extensions) {
                return cand;
            }
        }
        // 3. Root-level file shadowed by a nested file (e.g. `foo.md` vs `sub/foo.md`):
        //    anchor at workspace root with leading `/`.
        if root_stem_matches_uniquely(stem, &target, workspace_files, doc_extensions) {
            return format!("/{stem}");
        }
        format!("/{target}")
    } else {
        let full_segments: Vec<&str> = target.split('/').collect();
        if !in_workspace {
            return (*full_segments.last().unwrap_or(&target.as_str())).to_owned();
        }
        for k in 1..=full_segments.len() {
            let cand = full_segments[full_segments.len() - k..].join("/");
            if shorthand_matches_uniquely(&cand, &target, workspace_files, doc_extensions) {
                return cand;
            }
        }
        format!("/{target}")
    }
}

/// Format a human-readable diagnostic message for an ambiguous WikiLink.
pub fn format_wikilink_ambiguity_message(
    raw_target: &str,
    candidates: &[String],
    extension_collision: bool,
) -> String {
    let listed = candidates.join(", ");
    if extension_collision {
        format!(
            "ambiguous wikilink `{raw_target}`: multiple document formats match ({listed}); specify the file extension"
        )
    } else {
        format!(
            "ambiguous wikilink `{raw_target}`: matches multiple files ({listed}); specify a longer path"
        )
    }
}

fn file_matches_wikilink_shorthand(file: &str, needle: &str, doc_extensions: &[&str]) -> bool {
    if matches_segment_suffix(file, needle) {
        return true;
    }
    strip_document_extension_with(file, doc_extensions)
        .is_some_and(|stem| matches_segment_suffix(stem, needle))
}

fn shorthand_matches_uniquely(
    needle: &str,
    expected_target: &str,
    workspace_files: &[String],
    doc_extensions: &[&str],
) -> bool {
    let mut matched_expected = false;
    for file in workspace_files {
        if file_matches_wikilink_shorthand(file, needle, doc_extensions) {
            if file == expected_target {
                matched_expected = true;
            } else {
                return false;
            }
        }
    }
    matched_expected
}

fn root_stem_matches_uniquely(
    stem: &str,
    expected_target: &str,
    workspace_files: &[String],
    doc_extensions: &[&str],
) -> bool {
    let mut matched_expected = false;
    for file in workspace_files {
        let matches =
            file == stem || strip_document_extension_with(file, doc_extensions) == Some(stem);
        if matches {
            if file == expected_target {
                matched_expected = true;
            } else {
                return false;
            }
        }
    }
    matched_expected
}

pub(crate) fn percent_decode_utf8(input: &str) -> Result<String, ()> {
    if !input.contains('%') {
        return Ok(input.to_owned());
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).map_err(|_| ())
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn resolves_nested_extensionless_chinese_wikilink_and_rejects_partial_segment() {
        let files = ws(&[
            "notes/index.md",
            "scopes/学校/研究生毕设/history/2026-06 开题/Rua/毕设Draft.md",
        ]);

        assert_eq!(
            resolve_wikilink_target("notes/index.md", "毕设Draft#三个关键问题", &files),
            WikiLinkResolution::Resolved {
                target: "scopes/学校/研究生毕设/history/2026-06 开题/Rua/毕设Draft.md".into(),
                anchor: Some("三个关键问题".into()),
            }
        );
        assert_eq!(
            resolve_wikilink_target("notes/index.md", "Rua/毕设Draft|显示名称", &files),
            WikiLinkResolution::Resolved {
                target: "scopes/学校/研究生毕设/history/2026-06 开题/Rua/毕设Draft.md".into(),
                anchor: None,
            }
        );
        // Partial filename segment `Draft` MUST NOT match `毕设Draft.md`.
        assert_eq!(
            resolve_wikilink_target("notes/index.md", "Draft", &files),
            WikiLinkResolution::NotFound { anchor: None }
        );
        assert_eq!(
            shortest_unique_wikilink(
                "scopes/学校/研究生毕设/history/2026-06 开题/Rua/毕设Draft.md",
                &files
            ),
            "毕设Draft"
        );
    }

    #[test]
    fn resolves_multi_folder_collision_and_shortest_unique_disambiguation() {
        let files = ws(&["index.md", "a/README.md", "b/README.md"]);
        assert_eq!(
            resolve_wikilink_target("index.md", "README", &files),
            WikiLinkResolution::Ambiguous {
                candidates: ws(&["a/README.md", "b/README.md"]),
                anchor: None,
                extension_collision: false,
            }
        );
        assert_eq!(
            resolve_wikilink_target("index.md", "a/README", &files),
            WikiLinkResolution::Resolved {
                target: "a/README.md".into(),
                anchor: None,
            }
        );
        assert_eq!(shortest_unique_wikilink("a/README.md", &files), "a/README");
        assert_eq!(shortest_unique_wikilink("b/README.md", &files), "b/README");
    }

    #[test]
    fn notist_markdown_extensions_roundtrip_and_disambiguate() {
        let files = ws(&[
            "index.md",
            "a/note.nmd",
            "b/guide.notmd",
            "same.nmd",
            "same.notmd",
        ]);
        for (name, path) in [("note", "a/note.nmd"), ("guide", "b/guide.notmd")] {
            assert_eq!(shortest_unique_wikilink(path, &files), name);
            assert_eq!(
                resolve_wikilink_target("index.md", name, &files),
                WikiLinkResolution::Resolved {
                    target: path.into(),
                    anchor: None
                }
            );
        }
        assert_eq!(
            resolve_wikilink_target("index.md", "same", &files),
            WikiLinkResolution::Ambiguous {
                candidates: ws(&["same.nmd", "same.notmd"]),
                anchor: None,
                extension_collision: true,
            }
        );
        for path in ["same.nmd", "same.notmd"] {
            assert_eq!(shortest_unique_wikilink(path, &files), path);
        }
    }

    #[test]
    fn resolves_multi_frontend_extension_collision_requiring_explicit_extension() {
        let files = ws(&["index.md", "foo.md", "foo.notmd"]);
        let exts = &["md", "notmd"];

        assert_eq!(
            resolve_wikilink_target_with_extensions("index.md", "foo", &files, exts),
            WikiLinkResolution::Ambiguous {
                candidates: ws(&["foo.md", "foo.notmd"]),
                anchor: None,
                extension_collision: true,
            }
        );
        assert_eq!(
            resolve_wikilink_target_with_extensions("index.md", "./foo", &files, exts),
            WikiLinkResolution::Ambiguous {
                candidates: ws(&["foo.md", "foo.notmd"]),
                anchor: None,
                extension_collision: true,
            }
        );
        assert_eq!(
            resolve_wikilink_target_with_extensions("index.md", "foo.md", &files, exts),
            WikiLinkResolution::Resolved {
                target: "foo.md".into(),
                anchor: None,
            }
        );
        assert_eq!(
            resolve_wikilink_target_with_extensions("index.md", "foo.notmd", &files, exts),
            WikiLinkResolution::Resolved {
                target: "foo.notmd".into(),
                anchor: None,
            }
        );
        assert_eq!(
            shortest_unique_wikilink_with_extensions("foo.md", &files, exts),
            "foo.md"
        );
        assert_eq!(
            shortest_unique_wikilink_with_extensions("foo.notmd", &files, exts),
            "foo.notmd"
        );
    }

    #[test]
    fn non_document_assets_require_explicit_extension() {
        let files = ws(&["index.md", "assets/arch.png", "lib/utils.not"]);
        assert_eq!(
            resolve_wikilink_target("index.md", "arch", &files),
            WikiLinkResolution::NotFound { anchor: None }
        );
        assert_eq!(
            resolve_wikilink_target("index.md", "utils", &files),
            WikiLinkResolution::NotFound { anchor: None }
        );
        assert_eq!(
            resolve_wikilink_target("index.md", "arch.png", &files),
            WikiLinkResolution::Resolved {
                target: "assets/arch.png".into(),
                anchor: None,
            }
        );
        assert_eq!(
            shortest_unique_wikilink("assets/arch.png", &files),
            "arch.png"
        );
    }

    #[test]
    fn shortest_unique_wikilink_roundtrips_for_all_collision_shapes() {
        let files = ws(&[
            "foo.md",
            "sub/foo.md",
            "dir/bar.md",
            "dir/bar.notmd",
            "other/bar.md",
            "assets/logo.png",
            "docs/logo.png",
            "unique/note.md",
        ]);
        let exts = &["md", "notmd"];
        for target in &files {
            let short = shortest_unique_wikilink_with_extensions(target, &files, exts);
            assert_eq!(
                resolve_wikilink_target_with_extensions("unique/note.md", &short, &files, exts),
                WikiLinkResolution::Resolved {
                    target: target.clone(),
                    anchor: None,
                },
                "failed roundtrip for {target} -> {short}"
            );
        }
        assert_eq!(
            shortest_unique_wikilink_with_extensions("foo.md", &files, exts),
            "/foo"
        );
        assert_eq!(
            shortest_unique_wikilink_with_extensions("sub/foo.md", &files, exts),
            "sub/foo"
        );
        assert_eq!(
            shortest_unique_wikilink_with_extensions("dir/bar.md", &files, exts),
            "dir/bar.md"
        );
        assert_eq!(
            shortest_unique_wikilink_with_extensions("dir/bar.notmd", &files, exts),
            "bar.notmd"
        );
        assert_eq!(
            shortest_unique_wikilink_with_extensions("other/bar.md", &files, exts),
            "other/bar"
        );
    }

    #[test]
    fn self_anchor_and_slug_matching_work() {
        let files = ws(&["notes/doc.md"]);
        assert_eq!(
            resolve_wikilink_target("notes/doc.md", "#三个关键问题", &files),
            WikiLinkResolution::Resolved {
                target: "notes/doc.md".into(),
                anchor: Some("三个关键问题".into()),
            }
        );
        let mut anchors = BTreeMap::new();
        anchors.insert("my-heading".into(), Span::new(10, 22));
        anchors.insert("三个关键问题".into(), Span::new(30, 50));
        assert_eq!(
            resolve_document_anchor(&anchors, "My Heading"),
            Some(("my-heading", Span::new(10, 22)))
        );
        assert_eq!(
            resolve_document_anchor(&anchors, "三个关键问题"),
            Some(("三个关键问题", Span::new(30, 50)))
        );
    }
}
