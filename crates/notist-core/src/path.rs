//! First-class logical resource path (`ResourcePath`) anchored at its lexical
//! definition site — either the consumer workspace logical root (`Workspace`)
//! or a defining package's own logical root (`Package(PackageId)`).
//!
//! `ResourcePath` represents a lexically normalized, POSIX-separated path
//! anchored to a logical root (never an OS filesystem root).
//! Creating or joining a `ResourcePath` performs zero filesystem IO, never
//! follows symlinks, and never interprets `?`, `#`, or `%` as URL syntax.

use crate::package::{PackageId, PackageImportContext};
use std::fmt;
use std::sync::Arc;

/// Validation or resolution failure for a `Path` literal or `Path.join` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathError {
    Empty,
    Backslash,
    ControlChar,
    WindowsDrive,
    UrlScheme,
    AbsoluteJoin,
    EscapesRoot,
    NonCanonical,
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("path cannot be empty"),
            Self::Backslash => f.write_str("path cannot contain backslashes `\\`"),
            Self::ControlChar => f.write_str("path cannot contain control characters"),
            Self::WindowsDrive => f.write_str("path cannot contain a Windows drive prefix"),
            Self::UrlScheme => f.write_str("path cannot contain a URL scheme"),
            Self::AbsoluteJoin => {
                f.write_str("`Path.join` requires a relative path and cannot start with `/`")
            }
            Self::EscapesRoot => f.write_str("path escapes its logical root"),
            Self::NonCanonical => f.write_str("path is not in canonical relative form"),
        }
    }
}

impl std::error::Error for PathError {}

/// Validate raw text for a `p"..."` path literal (prior to lexical resolution).
pub fn validate_path_literal(raw: &str) -> Result<(), PathError> {
    if raw.is_empty() {
        return Err(PathError::Empty);
    }
    if raw.contains('\\') {
        return Err(PathError::Backslash);
    }
    if raw.chars().any(char::is_control) {
        return Err(PathError::ControlChar);
    }
    if has_windows_drive(raw) {
        return Err(PathError::WindowsDrive);
    }
    if has_url_scheme(raw) {
        return Err(PathError::UrlScheme);
    }
    Ok(())
}

fn has_windows_drive(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn has_url_scheme(s: &str) -> bool {
    let first_seg = s.split('/').next().unwrap_or("");
    let Some((scheme, _)) = first_seg.split_once(':') else {
        return false;
    };
    let bytes = scheme.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_alphabetic() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

/// Validate that `path` is already in canonical relative POSIX form:
/// no leading/trailing `/`, no backslashes, no control characters, no Windows
/// drive prefix, no URL scheme in the first segment, and no empty/`.`/`..` segments.
/// The empty string `""` is permitted to represent the logical root directory itself.
pub fn validate_canonical_rel(path: &str) -> Result<(), PathError> {
    if path.is_empty() {
        return Ok(());
    }
    if path.starts_with('/') || path.ends_with('/') {
        return Err(PathError::NonCanonical);
    }
    if path.contains('\\') {
        return Err(PathError::Backslash);
    }
    if path.chars().any(char::is_control) {
        return Err(PathError::ControlChar);
    }
    if has_windows_drive(path) {
        return Err(PathError::WindowsDrive);
    }
    if has_url_scheme(path) {
        return Err(PathError::UrlScheme);
    }
    for seg in path.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(PathError::NonCanonical);
        }
    }
    Ok(())
}

/// Lexically normalize a non-empty relative POSIX path (collapsing `.` and `..`,
/// rejecting leading `/`, backslashes, control characters, escapes above root,
/// and re-validating the final normalized first segment against URL schemes and
/// Windows drive prefixes).
pub fn normalize_relative_path(raw: &str) -> Result<String, PathError> {
    if raw.starts_with('/') {
        return Err(PathError::AbsoluteJoin);
    }
    validate_path_literal(raw)?;
    let mut segments: Vec<&str> = Vec::new();
    apply_segments(&mut segments, raw)?;
    let joined = segments.join("/");
    if joined.is_empty() {
        return Err(PathError::Empty);
    }
    validate_canonical_rel(&joined)?;
    Ok(joined)
}

/// Logical root anchoring a [`ResourcePath`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ResourceRoot {
    /// Anchored to the consumer workspace logical root.
    Workspace,
    /// Anchored to a defining package's own logical root (`PackageId`).
    Package(PackageId),
}

/// Canonical, immutable, definition-site-anchored logical resource identity.
///
/// - `root` distinguishes consumer workspace paths ([`ResourceRoot::Workspace`])
///   from self-contained package paths ([`ResourceRoot::Package`]).
/// - `rel` uses `/` separators with no leading `/`, no `.` or `..` segments, and
///   no duplicate slashes.
/// - `rel == ""` represents the logical root directory itself (e.g. `p"."` at
///   root or `p"/"`).
/// - `?`, `#`, and `%` are preserved verbatim as ordinary filename characters.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourcePath {
    root: ResourceRoot,
    rel: Arc<str>,
}

impl ResourcePath {
    /// Construct a workspace-anchored `ResourcePath` from an already-canonical
    /// workspace-relative path string, verifying all canonical invariants.
    pub fn from_canonical(path: &str) -> Result<Self, PathError> {
        validate_canonical_rel(path)?;
        Ok(Self {
            root: ResourceRoot::Workspace,
            rel: Arc::from(path),
        })
    }

    /// Construct a package-anchored `ResourcePath` from a canonical [`PackageId`]
    /// and an already-canonical package-relative path string.
    pub fn from_package_canonical(package: PackageId, rel: &str) -> Result<Self, PathError> {
        if package.as_str().is_empty() {
            return Err(PathError::NonCanonical);
        }
        validate_canonical_rel(rel)?;
        Ok(Self {
            root: ResourceRoot::Package(package),
            rel: Arc::from(rel),
        })
    }

    /// Resolve a path literal written inside a workspace file `from_source`
    /// (e.g. `"docs/page.md"` or `"components/lib.not"`), anchored to the
    /// consumer workspace logical root.
    pub fn resolve_in_workspace(from_source: &str, raw: &str) -> Result<Self, PathError> {
        let rel = resolve_relative_to_root(from_source, raw)?;
        Ok(Self {
            root: ResourceRoot::Workspace,
            rel,
        })
    }

    /// Resolve a path literal written inside module `from_rel` (relative to
    /// `package`'s own logical root), anchored to `package`.
    ///
    /// Both relative paths (`p"./icon.png"`, `p"../shared.json"`) and leading-`/`
    /// paths (`p"/assets/logo.png"`) anchor inside `package`'s own logical root.
    pub fn resolve_in_package(
        package: PackageId,
        from_rel: &str,
        raw: &str,
    ) -> Result<Self, PathError> {
        if package.as_str().is_empty() {
            return Err(PathError::NonCanonical);
        }
        let rel = resolve_relative_to_root(from_rel, raw)?;
        Ok(Self {
            root: ResourceRoot::Package(package),
            rel,
        })
    }

    /// Resolve a validated or raw path literal written inside `from_source`.
    ///
    /// - When `from_source` is a workspace file (e.g. `"docs/page.md"`):
    ///   - Relative paths anchor to `from_source`'s parent directory in the workspace.
    ///   - Leading `/` anchors to the workspace logical root.
    /// - When `from_source` is a canonical package module (`git+...`, `path+...`,
    ///   `notist/.../*.not`):
    ///   - Relative paths anchor to the module's parent directory inside that package.
    ///   - Leading `/` anchors to that package's own logical root.
    /// - Lexically normalizes `.`, `..`, and repeated `/`; rejects escaping the
    ///   relevant logical root with [`PathError::EscapesRoot`].
    pub fn resolve(from_source: &str, raw: &str) -> Result<Self, PathError> {
        let trimmed_source = from_source.trim_start_matches('/');
        if let Some((pkg_id, pkg_rel)) = parse_package_module_source(trimmed_source) {
            Self::resolve_in_package(pkg_id, pkg_rel, raw)
        } else {
            Self::resolve_in_workspace(trimmed_source, raw)
        }
    }

    /// Resolve a path literal written inside `from_source` using exact package
    /// ownership and origin metadata from [`PackageImportContext`].
    ///
    /// When `from_source` is not explicitly registered as a package or builtin
    /// module in `context`, workspace files (including files under a user-owned
    /// `notist/` directory) stay anchored to `Workspace` and are never guessed
    /// as builtin `"notist"` modules.
    pub fn resolve_with_context(
        from_source: &str,
        raw: &str,
        context: &PackageImportContext,
    ) -> Result<Self, PathError> {
        if let Some((pkg_id, pkg_rel)) = context.package_source_location(from_source) {
            return Self::resolve_in_package(pkg_id.clone(), pkg_rel, raw);
        }
        if context.is_root_module(from_source) {
            return Self::resolve_in_workspace(from_source, raw);
        }
        let trimmed = from_source.trim_start_matches('/');
        if (trimmed.starts_with("git+") || trimmed.starts_with("path+"))
            && let Some((pkg_id, pkg_rel)) = parse_package_module_source(trimmed)
        {
            return Self::resolve_in_package(pkg_id, pkg_rel, raw);
        }
        Self::resolve_in_workspace(trimmed, raw)
    }

    /// Treat `self` as a logical directory and append a non-empty relative path,
    /// lexically normalizing the result while preserving `self`'s logical root
    /// ([`ResourceRoot::Workspace`] or [`ResourceRoot::Package`]).
    pub fn join(&self, relative: &str) -> Result<Self, PathError> {
        if relative.starts_with('/') {
            return Err(PathError::AbsoluteJoin);
        }
        validate_path_literal(relative)?;
        let mut segments: Vec<&str> = if self.rel.is_empty() {
            Vec::new()
        } else {
            self.rel.split('/').collect()
        };
        apply_segments(&mut segments, relative)?;
        let joined = segments.join("/");
        validate_canonical_rel(&joined)?;
        Ok(Self {
            root: self.root.clone(),
            rel: Arc::from(joined),
        })
    }

    /// Logical root (`Workspace` or `Package(PackageId)`) anchoring this path.
    pub fn root(&self) -> &ResourceRoot {
        &self.root
    }

    /// Owning [`PackageId`] if this path is package-anchored, or `None` for workspace paths.
    pub fn package(&self) -> Option<&PackageId> {
        match &self.root {
            ResourceRoot::Workspace => None,
            ResourceRoot::Package(pkg) => Some(pkg),
        }
    }

    /// Returns `true` when this path is anchored to the consumer workspace root.
    pub fn is_workspace(&self) -> bool {
        matches!(self.root, ResourceRoot::Workspace)
    }

    /// Returns `true` when this path is anchored to a package root.
    pub fn is_package(&self) -> bool {
        matches!(self.root, ResourceRoot::Package(_))
    }

    /// Canonical relative path string within its logical root (`""` for the root itself).
    pub fn rel(&self) -> &str {
        &self.rel
    }

    /// Canonical workspace-relative path string if workspace-anchored, or `None` if package-anchored.
    pub fn workspace_path(&self) -> Option<&str> {
        match &self.root {
            ResourceRoot::Workspace => Some(&self.rel),
            ResourceRoot::Package(_) => None,
        }
    }

    /// Canonical path string relative to its logical root (`""` for the root itself).
    ///
    /// Prefer [`Self::rel`] or matching on [`Self::root`] when handling both
    /// workspace-anchored and package-anchored paths.
    pub fn as_str(&self) -> &str {
        &self.rel
    }

    /// Returns `true` when this path represents its logical root directory (`rel == ""`).
    pub fn is_root(&self) -> bool {
        self.rel.is_empty()
    }
}

fn resolve_relative_to_root(from_rel: &str, raw: &str) -> Result<Arc<str>, PathError> {
    validate_path_literal(raw)?;
    let mut segments: Vec<&str> = Vec::new();
    if !raw.starts_with('/') {
        let trimmed = from_rel.trim_start_matches('/');
        if let Some((parent, _)) = trimmed.rsplit_once('/') {
            for seg in parent.split('/') {
                match seg {
                    "" | "." => {}
                    ".." => {
                        segments.pop();
                    }
                    other => segments.push(other),
                }
            }
        }
    }
    apply_segments(&mut segments, raw)?;
    let joined = segments.join("/");
    validate_canonical_rel(&joined)?;
    Ok(Arc::from(joined))
}

/// Best-effort split of a canonical package module key without a `PackageImportContext`.
fn parse_package_module_source(source: &str) -> Option<(PackageId, &str)> {
    if source.starts_with("notist/") && source.ends_with(".not") {
        let rel = source.strip_prefix("notist/")?;
        return Some((PackageId::notist(), rel));
    }
    if source.starts_with("git+") {
        let hash_pos = source.find('#')?;
        let after_hash = &source[hash_pos + 1..];
        let slash_rel = after_hash.find('/')?;
        let split_at = hash_pos + 1 + slash_rel;
        let pkg = &source[..split_at];
        let rel = &source[split_at + 1..];
        if !rel.is_empty() {
            return Some((PackageId::new(pkg), rel));
        }
    }
    if source.starts_with("path+") {
        if let Some((pkg, rel)) = source.split_once('#')
            && pkg.len() > "path+".len()
            && !rel.is_empty()
        {
            return Some((PackageId::new(pkg), rel));
        }
        let (pkg, rel) = source.rsplit_once('/')?;
        if pkg.len() > "path+".len() && !rel.is_empty() {
            return Some((PackageId::new(pkg), rel));
        }
    }
    None
}

fn apply_segments<'a>(segments: &mut Vec<&'a str>, raw: &'a str) -> Result<(), PathError> {
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if segments.pop().is_none() {
                    return Err(PathError::EscapesRoot);
                }
            }
            other => segments.push(other),
        }
    }
    Ok(())
}

impl fmt::Display for ResourcePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.root {
            ResourceRoot::Workspace => {
                if self.rel.is_empty() {
                    f.write_str(".")
                } else {
                    f.write_str(&self.rel)
                }
            }
            ResourceRoot::Package(pkg) => {
                if self.rel.is_empty() {
                    write!(f, "{pkg}/.")
                } else {
                    write!(f, "{pkg}/{}", self.rel)
                }
            }
        }
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for ResourcePath {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        match &self.root {
            ResourceRoot::Workspace => serializer.serialize_str(&self.rel),
            ResourceRoot::Package(pkg) => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("package", pkg.as_str())?;
                map.serialize_entry("path", self.rel.as_ref())?;
                map.end()
            }
        }
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for ResourcePath {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::{self, MapAccess, Visitor};

        struct ResourcePathVisitor;

        impl<'de> Visitor<'de> for ResourcePathVisitor {
            type Value = ResourcePath;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(
                    "a canonical workspace path string or a package path object {\"package\": ..., \"path\": ...}",
                )
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<ResourcePath, E> {
                ResourcePath::from_canonical(v).map_err(E::custom)
            }

            fn visit_string<E: de::Error>(self, v: String) -> Result<ResourcePath, E> {
                ResourcePath::from_canonical(&v).map_err(E::custom)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<ResourcePath, A::Error> {
                let mut package: Option<String> = None;
                let mut path: Option<String> = None;
                while let Some((k, v)) = map.next_entry::<String, String>()? {
                    match k.as_str() {
                        "package" => {
                            if package.replace(v).is_some() {
                                return Err(de::Error::duplicate_field("package"));
                            }
                        }
                        "path" => {
                            if path.replace(v).is_some() {
                                return Err(de::Error::duplicate_field("path"));
                            }
                        }
                        other => {
                            return Err(de::Error::unknown_field(other, &["package", "path"]));
                        }
                    }
                }
                let package = package.ok_or_else(|| de::Error::missing_field("package"))?;
                let path = path.ok_or_else(|| de::Error::missing_field("path"))?;
                ResourcePath::from_package_canonical(PackageId::new(package), &path)
                    .map_err(de::Error::custom)
            }
        }

        deserializer.deserialize_any(ResourcePathVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_relative_and_root_relative_paths() {
        assert_eq!(
            ResourcePath::resolve("docs/page.md", "./a.json").unwrap(),
            ResourcePath::from_canonical("docs/a.json").unwrap()
        );
        assert_eq!(
            ResourcePath::resolve("docs/page.md", "a.json").unwrap().as_str(),
            "docs/a.json"
        );
        assert_eq!(
            ResourcePath::resolve("docs/page.md", "../shared/a.json")
                .unwrap()
                .as_str(),
            "shared/a.json"
        );
        assert_eq!(
            ResourcePath::resolve("docs/page.md", "/assets//logo.png")
                .unwrap()
                .as_str(),
            "assets/logo.png"
        );
        assert_eq!(
            ResourcePath::resolve("docs/page.md", ".").unwrap().as_str(),
            "docs"
        );
        assert_eq!(
            ResourcePath::resolve("docs/page.md", "..").unwrap().as_str(),
            ""
        );
        assert_eq!(
            ResourcePath::resolve("index.md", ".").unwrap().as_str(),
            ""
        );
        assert_eq!(
            ResourcePath::resolve("docs/page.md", "./file?q=1#frag%20.json")
                .unwrap()
                .as_str(),
            "docs/file?q=1#frag%20.json"
        );
        assert_eq!(
            ResourcePath::resolve("docs/page.md", "./foo:bar.md")
                .unwrap()
                .as_str(),
            "docs/foo:bar.md"
        );
    }

    #[test]
    fn rejects_invalid_and_escaping_paths() {
        assert_eq!(ResourcePath::resolve("docs/page.md", ""), Err(PathError::Empty));
        assert_eq!(
            ResourcePath::resolve("docs/page.md", "a\\b.json"),
            Err(PathError::Backslash)
        );
        assert_eq!(
            ResourcePath::resolve("docs/page.md", "a\nb.json"),
            Err(PathError::ControlChar)
        );
        assert_eq!(
            ResourcePath::resolve("docs/page.md", "a\x7fb.json"),
            Err(PathError::ControlChar)
        );
        assert_eq!(
            ResourcePath::resolve("docs/page.md", "https://example.com/a.json"),
            Err(PathError::UrlScheme)
        );
        assert_eq!(
            ResourcePath::resolve("docs/page.md", "mailto:user@example.com"),
            Err(PathError::UrlScheme)
        );
        assert_eq!(
            ResourcePath::resolve("docs/page.md", "C:/Users/test.json"),
            Err(PathError::WindowsDrive)
        );
        assert_eq!(
            ResourcePath::resolve("docs/page.md", "../../escape.json"),
            Err(PathError::EscapesRoot)
        );
        assert_eq!(
            ResourcePath::resolve("docs/page.md", "/../escape.json"),
            Err(PathError::EscapesRoot)
        );
        assert_eq!(
            ResourcePath::resolve("index.md", ".."),
            Err(PathError::EscapesRoot)
        );
    }

    #[test]
    fn join_normalizes_preserves_root_and_rejects_invalid_segments() {
        let dir = ResourcePath::resolve("docs/page.md", ".").unwrap();
        assert_eq!(dir.join("item.json").unwrap().as_str(), "docs/item.json");
        assert!(dir.join("item.json").unwrap().is_workspace());
        assert_eq!(
            dir.join("../shared/x.json").unwrap().as_str(),
            "shared/x.json"
        );
        assert_eq!(dir.join("/abs.json"), Err(PathError::AbsoluteJoin));
        assert_eq!(dir.join(""), Err(PathError::Empty));
        assert_eq!(dir.join("a\\b"), Err(PathError::Backslash));
        assert_eq!(dir.join("https://a.test/x"), Err(PathError::UrlScheme));
        assert_eq!(dir.join("C:/a"), Err(PathError::WindowsDrive));
        assert_eq!(dir.join("../../escape"), Err(PathError::EscapesRoot));

        let root = ResourcePath::resolve("index.md", ".").unwrap();
        assert!(root.is_root());
        assert_eq!(root.join("a.json").unwrap().as_str(), "a.json");

        // Package-anchored join preserves its PackageId root and enforces package root boundary.
        let pkg_id = PackageId::git("https://github.com/org/foo", "foo");
        let pkg_dir = ResourcePath::resolve("git+https://github.com/org/foo#foo/sub/mod.not", ".")
            .unwrap();
        assert_eq!(pkg_dir.package(), Some(&pkg_id));
        assert_eq!(pkg_dir.rel(), "sub");
        let joined = pkg_dir.join("icon.png").unwrap();
        assert_eq!(
            joined,
            ResourcePath::from_package_canonical(pkg_id.clone(), "sub/icon.png").unwrap()
        );
        assert_eq!(
            pkg_dir.join("../logo.png").unwrap(),
            ResourcePath::from_package_canonical(pkg_id.clone(), "logo.png").unwrap()
        );
        assert_eq!(pkg_dir.join("/abs.png"), Err(PathError::AbsoluteJoin));
        assert_eq!(pkg_dir.join("../../outside.png"), Err(PathError::EscapesRoot));
    }

    #[test]
    fn canonical_package_modules_anchor_to_package_root_for_both_relative_and_leading_slash() {
        let git_id = PackageId::git("https://github.com/org/pele", "pele");
        assert_eq!(
            ResourcePath::resolve("git+https://github.com/org/pele#pele/sub/mod.not", "./icon.png")
                .unwrap(),
            ResourcePath::from_package_canonical(git_id.clone(), "sub/icon.png").unwrap()
        );
        assert_eq!(
            ResourcePath::resolve(
                "git+https://github.com/org/pele#pele/sub/mod.not",
                "/assets//logo.png"
            )
            .unwrap(),
            ResourcePath::from_package_canonical(git_id.clone(), "assets/logo.png").unwrap()
        );
        assert_eq!(
            ResourcePath::resolve(
                "git+https://github.com/org/pele#pele/sub/mod.not",
                "../../outside.png"
            ),
            Err(PathError::EscapesRoot)
        );
        assert_eq!(
            ResourcePath::resolve("git+https://github.com/org/pele#pele/lib.not", "../outside.png"),
            Err(PathError::EscapesRoot)
        );
        assert!(
            ResourcePath::resolve("git+https://github.com/org/pele#pele/lib.not", "/")
                .unwrap()
                .is_root()
        );

        let path_id = PackageId::path("vendor/cards");
        assert_eq!(
            ResourcePath::resolve("path+vendor/cards/lib.not", "./icon.png").unwrap(),
            ResourcePath::from_package_canonical(path_id.clone(), "icon.png").unwrap()
        );
        assert_eq!(
            ResourcePath::resolve("path+vendor/cards/lib.not", "/assets/logo.png").unwrap(),
            ResourcePath::from_package_canonical(path_id.clone(), "assets/logo.png").unwrap()
        );
        assert_eq!(
            ResourcePath::resolve("path+vendor/cards/lib.not", "../escape.png"),
            Err(PathError::EscapesRoot)
        );

        let nix_id = PackageId::path("/nix/store/abc123-cards");
        assert_eq!(
            ResourcePath::resolve("path+/nix/store/abc123-cards/lib.not", "./icon.png").unwrap(),
            ResourcePath::from_package_canonical(nix_id, "icon.png").unwrap()
        );

        let notist_id = PackageId::notist();
        assert_eq!(
            ResourcePath::resolve("notist/ssg/lib.not", "./schema.json").unwrap(),
            ResourcePath::from_package_canonical(notist_id.clone(), "ssg/schema.json").unwrap()
        );
        assert_eq!(
            ResourcePath::resolve("notist/ssg/lib.not", "/assets/logo.png").unwrap(),
            ResourcePath::from_package_canonical(notist_id.clone(), "assets/logo.png").unwrap()
        );
        assert_eq!(
            ResourcePath::resolve("notist/ssg/lib.not", "../../escape.json"),
            Err(PathError::EscapesRoot)
        );

        // Context-aware resolution handles nested submodules inside multi-segment path+ and git#sub/dir packages.
        let mut ctx = PackageImportContext::default();
        ctx.package_prefixes
            .insert(path_id.clone(), Some(path_id.as_str().to_owned()));
        ctx.module_packages
            .insert("path+vendor/cards/sub/mod.not".to_owned(), path_id.clone());
        let badge_id = PackageId::git("https://example.com/repo", "plugins/badge");
        ctx.package_prefixes
            .insert(badge_id.clone(), Some(badge_id.as_str().to_owned()));
        ctx.module_packages.insert(
            "git+https://example.com/repo#plugins/badge/sub/mod.not".to_owned(),
            badge_id.clone(),
        );

        assert_eq!(
            ResourcePath::resolve_with_context("path+vendor/cards/sub/mod.not", "./icon.png", &ctx)
                .unwrap(),
            ResourcePath::from_package_canonical(path_id.clone(), "sub/icon.png").unwrap()
        );
        assert_eq!(
            ResourcePath::resolve_with_context(
                "path+vendor/cards/sub/mod.not",
                "../top.png",
                &ctx
            )
            .unwrap(),
            ResourcePath::from_package_canonical(path_id.clone(), "top.png").unwrap()
        );
        assert_eq!(
            ResourcePath::resolve_with_context(
                "path+vendor/cards/sub/mod.not",
                "../../outside.png",
                &ctx
            ),
            Err(PathError::EscapesRoot)
        );
        assert_eq!(
            ResourcePath::resolve_with_context(
                "git+https://example.com/repo#plugins/badge/sub/mod.not",
                "./pill.svg",
                &ctx
            )
            .unwrap(),
            ResourcePath::from_package_canonical(badge_id, "sub/pill.svg").unwrap()
        );

        // Workspace vs Package equality: same rel string under different roots are NOT equal!
        let ws_logo = ResourcePath::from_canonical("logo.png").unwrap();
        let pkg_logo = ResourcePath::from_package_canonical(git_id, "logo.png").unwrap();
        let pkg2_logo = ResourcePath::from_package_canonical(path_id, "logo.png").unwrap();
        assert_ne!(ws_logo, pkg_logo);
        assert_ne!(pkg_logo, pkg2_logo);
        assert_eq!(ws_logo.to_string(), "logo.png");
        assert_eq!(
            pkg_logo.to_string(),
            "git+https://github.com/org/pele#pele/logo.png"
        );

        // A regular workspace markdown file inside a user `notist/` directory is NOT a builtin `.not` module.
        let ws_in_notist_dir = ResourcePath::resolve("notist/guide.md", "./img.png").unwrap();
        assert!(ws_in_notist_dir.is_workspace());
        assert_eq!(ws_in_notist_dir.rel(), "notist/img.png");
    }
}
