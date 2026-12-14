//! First-class logical workspace-relative resource path (`ResourcePath`).
//!
//! `ResourcePath` represents a lexically normalized, POSIX-separated path
//! anchored to the workspace logical root (never an OS filesystem root).
//! Creating or joining a `ResourcePath` performs zero filesystem IO, never
//! follows symlinks, and never interprets `?`, `#`, or `%` as URL syntax.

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
    RelativeInPackage,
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
            Self::EscapesRoot => f.write_str("path escapes the workspace logical root"),
            Self::NonCanonical => f.write_str("path is not in canonical workspace-relative form"),
            Self::RelativeInPackage => f.write_str(
                "relative path literals are not allowed inside external or builtin package modules; use a workspace-root path starting with `/` or accept a `Path` parameter",
            ),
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

/// Canonical, immutable, workspace-relative logical resource identity.
///
/// - Uses `/` separators with no leading `/`, no `.` or `..` segments, and no
///   duplicate slashes.
/// - The empty string `""` represents the workspace logical root directory
///   (e.g. `p"."` written in a file at workspace root, or `p"/"`).
/// - `?`, `#`, and `%` are preserved verbatim as ordinary filename characters.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourcePath(Arc<str>);

impl ResourcePath {
    /// Construct a `ResourcePath` from an already-canonical workspace-relative
    /// path string, verifying all canonical invariants.
    pub fn from_canonical(path: &str) -> Result<Self, PathError> {
        if path.is_empty() {
            return Ok(Self(Arc::from("")));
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
        Ok(Self(Arc::from(path)))
    }

    /// Resolve a validated or raw path literal written inside `from_source`
    /// (a workspace-relative source file path such as `"docs/page.md"` or
    /// `"components/lib.not"`).
    ///
    /// - Leading `/` anchors to the workspace logical root (allowed in both
    ///   workspace files and external/builtin package modules).
    /// - Relative paths anchor to the parent directory of `from_source`, and are
    ///   rejected inside canonical package modules (`git+...`, `path+...`,
    ///   `notist/.../*.not`) with [`PathError::RelativeInPackage`].
    /// - Lexically normalizes `.`, `..`, and repeated `/`; rejects escaping the
    ///   workspace logical root.
    pub fn resolve(from_source: &str, raw: &str) -> Result<Self, PathError> {
        validate_path_literal(raw)?;
        let mut segments: Vec<&str> = Vec::new();
        if !raw.starts_with('/') {
            let trimmed_source = from_source.trim_start_matches('/');
            if is_package_module_source(trimmed_source) {
                return Err(PathError::RelativeInPackage);
            }
            if let Some((parent, _)) = trimmed_source.rsplit_once('/') {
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
        Ok(Self(Arc::from(segments.join("/"))))
    }

    /// Treat `self` as a logical directory and append a non-empty relative path,
    /// lexically normalizing the result within the same workspace logical root.
    pub fn join(&self, relative: &str) -> Result<Self, PathError> {
        if relative.starts_with('/') {
            return Err(PathError::AbsoluteJoin);
        }
        validate_path_literal(relative)?;
        let mut segments: Vec<&str> = if self.0.is_empty() {
            Vec::new()
        } else {
            self.0.split('/').collect()
        };
        apply_segments(&mut segments, relative)?;
        Ok(Self(Arc::from(segments.join("/"))))
    }

    /// Canonical workspace-relative path string (`""` for the workspace root).
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns `true` when this path represents the workspace logical root.
    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }
}

fn is_package_module_source(source: &str) -> bool {
    source.starts_with("git+")
        || source.starts_with("path+")
        || (source.starts_with("notist/") && source.ends_with(".not"))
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
        if self.0.is_empty() {
            f.write_str(".")
        } else {
            f.write_str(&self.0)
        }
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for ResourcePath {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for ResourcePath {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::from_canonical(&s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_relative_and_root_relative_paths() {
        assert_eq!(
            ResourcePath::resolve("docs/page.md", "./a.json").unwrap().as_str(),
            "docs/a.json"
        );
        assert_eq!(
            ResourcePath::resolve("docs/page.md", "a.json").unwrap().as_str(),
            "docs/a.json"
        );
        assert_eq!(
            ResourcePath::resolve("docs/page.md", "../shared/a.json").unwrap().as_str(),
            "shared/a.json"
        );
        assert_eq!(
            ResourcePath::resolve("docs/page.md", "/assets//logo.png").unwrap().as_str(),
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
            ResourcePath::resolve("docs/page.md", "./foo:bar.md").unwrap().as_str(),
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
    fn join_normalizes_and_rejects_invalid_segments() {
        let dir = ResourcePath::resolve("docs/page.md", ".").unwrap();
        assert_eq!(dir.join("item.json").unwrap().as_str(), "docs/item.json");
        assert_eq!(dir.join("../shared/x.json").unwrap().as_str(), "shared/x.json");
        assert_eq!(dir.join("/abs.json"), Err(PathError::AbsoluteJoin));
        assert_eq!(dir.join(""), Err(PathError::Empty));
        assert_eq!(dir.join("a\\b"), Err(PathError::Backslash));
        assert_eq!(dir.join("https://a.test/x"), Err(PathError::UrlScheme));
        assert_eq!(dir.join("C:/a"), Err(PathError::WindowsDrive));
        assert_eq!(dir.join("../../escape"), Err(PathError::EscapesRoot));

        let root = ResourcePath::resolve("index.md", ".").unwrap();
        assert!(root.is_root());
        assert_eq!(root.join("a.json").unwrap().as_str(), "a.json");
    }

    #[test]
    fn canonical_package_modules_reject_relative_paths_and_allow_workspace_root_paths() {
        for pkg_mod in [
            "git+https://github.com/org/pele#pele/lib.not",
            "git+https://github.com/org/pele#pele/sub/mod.not",
            "path+vendor/cards/lib.not",
            "path+/nix/store/abc123-cards/lib.not",
            "notist/ssg/lib.not",
            "notist/ssg/book.not",
        ] {
            for rel in ["./data.json", "data.json", "../escape.json", "."] {
                assert_eq!(
                    ResourcePath::resolve(pkg_mod, rel),
                    Err(PathError::RelativeInPackage),
                    "expected RelativeInPackage for ({pkg_mod}, {rel})"
                );
            }
            assert_eq!(
                ResourcePath::resolve(pkg_mod, "/assets//logo.png")
                    .unwrap()
                    .as_str(),
                "assets/logo.png"
            );
            assert!(ResourcePath::resolve(pkg_mod, "/").unwrap().is_root());
            assert_eq!(
                ResourcePath::resolve(pkg_mod, "/../escape.json"),
                Err(PathError::EscapesRoot)
            );
        }

        // A regular workspace markdown file inside a user `notist/` directory is NOT a builtin `.not` module.
        assert_eq!(
            ResourcePath::resolve("notist/guide.md", "./img.png")
                .unwrap()
                .as_str(),
            "notist/img.png"
        );
    }
}
