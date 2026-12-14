//! Shared publication plan for static site (`notist-ssg`) and single-page
//! (`notist html`) outputs.
//!
//! Tracks `output_path -> owner + source_identity`, enforces unique Web Component
//! custom-element tag ownership, percent-encodes & JS-string-encodes generated
//! module specifiers, and asserts that every static JS import resolves to an
//! emitted file in the plan.

use std::{
    collections::BTreeMap,
    fmt,
    path::{Component, Path, PathBuf},
};

/// Logical owner of a published output file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublishOwner {
    Page { source: String },
    WorkspaceAsset { source: String },
    PackageAsset { package_id: String, rel: String },
    ComponentAsset { component: String, source: String },
    Generated { kind: String },
}

impl fmt::Display for PublishOwner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Page { source } => write!(f, "page `{source}`"),
            Self::WorkspaceAsset { source } => write!(f, "workspace asset `{source}`"),
            Self::PackageAsset { package_id, rel } => {
                write!(f, "package `{package_id}` resource `{rel}`")
            }
            Self::ComponentAsset { component, source } => {
                write!(f, "component `{component}` asset `{source}`")
            }
            Self::Generated { kind } => write!(f, "generated `{kind}`"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PublishEntry {
    owner: PublishOwner,
    source_identity: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RegisteredComponent {
    module_rel: String,
    name: String,
    tag: String,
    entry_out: PathBuf,
}

/// Unified publication plan mapping output relative paths to owners and
/// validating custom-element registrations + generated JS module imports.
#[derive(Debug, Default, Clone)]
pub struct PublishPlan {
    entries: BTreeMap<PathBuf, PublishEntry>,
    component_tags: BTreeMap<String, RegisteredComponent>,
    by_component: BTreeMap<(String, String), (String, PathBuf)>,
}

impl PublishPlan {
    pub fn new() -> Self {
        Self::default()
    }

    /// Normalize and validate a publication-relative output path.
    ///
    /// Rejects empty paths, absolute paths, parent traversals (`..`), and
    /// embedded NUL characters or Windows drive prefixes.
    pub fn normalize_rel(path: &Path) -> Result<PathBuf, String> {
        let mut out = PathBuf::new();
        for comp in path.components() {
            match comp {
                Component::CurDir => {}
                Component::Normal(seg) => {
                    let s = seg.to_str().ok_or_else(|| {
                        format!(
                            "output path `{}` contains non-UTF-8 segment",
                            path.display()
                        )
                    })?;
                    if s.is_empty() || s.contains('\0') || s.contains('\\') {
                        return Err(format!("invalid output path `{}`", path.display()));
                    }
                    out.push(s);
                }
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(format!(
                        "output path `{}` must be a clean relative path",
                        path.display()
                    ));
                }
            }
        }
        if out.as_os_str().is_empty() {
            return Err("output path must not be empty".into());
        }
        Ok(out)
    }

    /// Claim an output path for `owner` and `source_identity`.
    ///
    /// - Returns `Ok(true)` if newly claimed.
    /// - Returns `Ok(false)` if already claimed with the exact same `source_identity`
    ///   (idempotent deduplication).
    /// - Returns `Err` if another distinct source already owns this output path.
    pub fn claim(
        &mut self,
        output_path: impl AsRef<Path>,
        owner: PublishOwner,
        source_identity: impl Into<String>,
    ) -> Result<bool, String> {
        let rel = Self::normalize_rel(output_path.as_ref())?;
        let source_identity = source_identity.into();
        if let Some(existing) = self.entries.get(&rel) {
            if existing.source_identity == source_identity {
                return Ok(false);
            }
            return Err(format!(
                "output path collision at `{}`: already claimed by {} ({}) vs {} ({})",
                rel.display(),
                existing.owner,
                existing.source_identity,
                owner,
                source_identity,
            ));
        }
        self.entries.insert(
            rel,
            PublishEntry {
                owner,
                source_identity,
            },
        );
        Ok(true)
    }

    /// Check whether `output_path` is currently claimed in this plan.
    pub fn contains(&self, output_path: &Path) -> bool {
        Self::normalize_rel(output_path)
            .ok()
            .is_some_and(|rel| self.entries.contains_key(&rel))
    }

    /// Return all claimed output paths in deterministic sorted order.
    pub fn claimed_paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.entries.keys()
    }

    /// Look up a previously registered component by `(module_rel, name)`.
    pub fn get_component(&self, module_rel: &str, name: &str) -> Option<(&str, &Path)> {
        self.by_component
            .get(&(module_rel.to_owned(), name.to_owned()))
            .map(|(tag, entry)| (tag.as_str(), entry.as_path()))
    }

    /// Register a Web Component custom-element tag for `(module_rel, name)`.
    ///
    /// Fails if two distinct components attempt to register the same custom
    /// element tag (e.g. `Chart` vs `chart` folding to identical kebab-case).
    pub fn register_component(
        &mut self,
        module_rel: String,
        name: String,
        tag: String,
        entry_out: impl AsRef<Path>,
    ) -> Result<(), String> {
        let entry_out = Self::normalize_rel(entry_out.as_ref())?;
        if let Some(existing) = self.component_tags.get(&tag) {
            if existing.module_rel == module_rel
                && existing.name == name
                && existing.entry_out == entry_out
            {
                return Ok(());
            }
            return Err(format!(
                "custom element tag collision `<{tag}>`: component `{module_rel}::{name}` (entry `{}`) conflicts with `{}`::`{}` (entry `{}`)",
                entry_out.display(),
                existing.module_rel,
                existing.name,
                existing.entry_out.display(),
            ));
        }
        let key = (module_rel.clone(), name.clone());
        self.by_component
            .insert(key, (tag.clone(), entry_out.clone()));
        self.component_tags.insert(
            tag.clone(),
            RegisteredComponent {
                module_rel,
                name,
                tag,
                entry_out,
            },
        );
        Ok(())
    }

    /// Return true if no custom components have been registered.
    pub fn is_components_empty(&self) -> bool {
        self.by_component.is_empty()
    }

    /// Generate the ES module script that imports and defines every registered
    /// custom element.
    ///
    /// - Verifies that EVERY component's `entry_out` is actually present in the
    ///   claimed files of this `PublishPlan`.
    /// - Percent-encodes each path segment for valid ES module specifiers.
    /// - Safely JS-string-encodes both module specifiers and custom element tags.
    pub fn generate_component_script(&self, script_out_path: &Path) -> Result<String, String> {
        let script_rel = Self::normalize_rel(script_out_path)?;
        let script_dir = script_rel.parent().unwrap_or(Path::new(""));

        let mut out = String::new();
        for (idx, ((module_rel, name), (tag, entry_out))) in self.by_component.iter().enumerate() {
            if !self.entries.contains_key(entry_out) {
                return Err(format!(
                    "component `{module_rel}::{name}` entry `{}` was not emitted into the publish plan",
                    entry_out.display()
                ));
            }
            let rel_specifier = relative_posix_specifier(script_dir, entry_out);
            let spec_lit = js_string_literal(&rel_specifier);
            let tag_lit = js_string_literal(tag);
            let _ = std::fmt::Write::write_fmt(
                &mut out,
                format_args!(
                    "import * as _c_{idx} from {spec_lit};\nif (!customElements.get({tag_lit})) {{ const C = _c_{idx}.default ?? Object.values(_c_{idx}).find(v => typeof v === 'function'); if (C) customElements.define({tag_lit}, C); }}\n"
                ),
            );
        }
        Ok(out)
    }
}

/// Compute a clean relative URL path from `from_dir` to `to_file`, percent-encoding
/// each segment and always prefixing `./` or `../` for valid ES module specifiers.
pub fn relative_posix_specifier(from_dir: &Path, to_file: &Path) -> String {
    let from_parts: Vec<&str> = from_dir
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    let to_parts: Vec<&str> = to_file
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();

    let common = from_parts
        .iter()
        .zip(to_parts.iter())
        .take_while(|(a, b)| a == b)
        .count();

    let mut segs: Vec<String> = Vec::new();
    let ups = from_parts.len() - common;
    if ups == 0 {
        segs.push(".".to_owned());
    } else {
        for _ in 0..ups {
            segs.push("..".to_owned());
        }
    }
    for seg in &to_parts[common..] {
        segs.push(percent_encode_segment(seg));
    }
    segs.join("/")
}

/// Percent-encode a relative `/`-delimited path segment-by-segment for HTML/URL usage.
pub fn encode_url_path(rel: &str) -> String {
    rel.split('/')
        .map(percent_encode_segment)
        .collect::<Vec<_>>()
        .join("/")
}

/// Percent-decode a URL path string into UTF-8.
pub fn percent_decode_path(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(format!("incomplete percent-escape in `{input}`"));
            }
            let hi = (bytes[i + 1] as char)
                .to_digit(16)
                .ok_or_else(|| format!("invalid hex escape in `{input}`"))?;
            let lo = (bytes[i + 2] as char)
                .to_digit(16)
                .ok_or_else(|| format!("invalid hex escape in `{input}`"))?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| format!("invalid UTF-8 after percent-decoding `{input}`"))
}

/// Percent-encode a single URL path segment (preserves RFC 3986 unreserved
/// characters `A-Z a-z 0-9 - . _ ~`).
pub fn percent_encode_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for byte in seg.as_bytes() {
        let safe = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
        if safe {
            out.push(*byte as char);
        } else {
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("%{:02X}", byte));
        }
    }
    out
}

/// Encode `s` as a double-quoted JavaScript/JSON string literal.
pub fn js_string_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => {
                let _ = std::fmt::Write::write_fmt(&mut out, format_args!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claim_deduplicates_same_source_and_rejects_different_owners() {
        let mut plan = PublishPlan::new();
        assert!(
            plan.claim(
                "assets/logo.png",
                PublishOwner::WorkspaceAsset {
                    source: "assets/logo.png".into()
                },
                "ws:assets/logo.png",
            )
            .unwrap()
        );
        // Same source identity -> idempotent false.
        assert!(
            !plan
                .claim(
                    "assets/logo.png",
                    PublishOwner::WorkspaceAsset {
                        source: "assets/logo.png".into()
                    },
                    "ws:assets/logo.png",
                )
                .unwrap()
        );
        // Different source identity -> collision error.
        let err = plan
            .claim(
                "assets/logo.png",
                PublishOwner::PackageAsset {
                    package_id: "pkg".into(),
                    rel: "logo.png".into(),
                },
                "pkg:pkg/logo.png",
            )
            .unwrap_err();
        assert!(err.contains("output path collision"), "got: {err}");
    }

    #[test]
    fn register_component_rejects_tag_collision() {
        let mut plan = PublishPlan::new();
        plan.register_component(
            "ui/lib.not".into(),
            "Chart".into(),
            "notist-chart".into(),
            "_notist/components/ui/Chart.js",
        )
        .unwrap();
        let err = plan
            .register_component(
                "ui/lib.not".into(),
                "chart".into(),
                "notist-chart".into(),
                "_notist/components/ui/chart.js",
            )
            .unwrap_err();
        assert!(err.contains("custom element tag collision"), "got: {err}");
    }

    #[test]
    fn generate_component_script_verifies_emitted_entries_and_encodes_paths() {
        let mut plan = PublishPlan::new();
        plan.register_component(
            "ui/lib.not".into(),
            "Chart".into(),
            "notist-chart".into(),
            "_notist/pkg/demo/.dist/my chart#1.js",
        )
        .unwrap();

        // Missing entry in plan -> error!
        let err = plan
            .generate_component_script(Path::new("_notist/components.js"))
            .unwrap_err();
        assert!(err.contains("was not emitted"), "got: {err}");

        // Once claimed, generates percent-encoded & JS-string-encoded import.
        plan.claim(
            "_notist/pkg/demo/.dist/my chart#1.js",
            PublishOwner::ComponentAsset {
                component: "Chart".into(),
                source: ".dist/my chart#1.js".into(),
            },
            "pkg:demo/.dist/my chart#1.js",
        )
        .unwrap();
        let js = plan
            .generate_component_script(Path::new("_notist/components.js"))
            .unwrap();
        assert!(
            js.contains("\"./pkg/demo/.dist/my%20chart%231.js\""),
            "expected encoded ESM specifier, got:\n{js}"
        );
    }
}
