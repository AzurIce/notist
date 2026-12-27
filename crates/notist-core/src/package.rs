//! Pure in-memory package identity, virtual file trees, resolver trait, and
//! injectable virtual module mounting on the single built-in `"notist"` package.
//!
//! `notist-core` performs zero filesystem IO, zero network calls, and contains
//! zero hardcoded downstream protocol definitions (such as SSG or book schemas).
//! Hosts mount virtual `.not` modules onto `"notist"` and inject resolved
//! third-party packages via [`Package`] / [`PackageResolver`] / [`PackageImportContext`].

use crate::ast::Decl;
use crate::check::TypeError;
use crate::module::{normalize_path, resolve_import_path};
use crate::parser::parse_file;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::sync::Arc;

/// Canonical global identity of a Notist package, decoupled from any local
/// alias in `[dependencies]`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PackageId(Arc<str>);

impl PackageId {
    pub fn new(raw: impl Into<Arc<str>>) -> Self {
        Self(raw.into())
    }

    /// Canonical identity of the single unified built-in `"notist"` package.
    pub fn notist() -> Self {
        Self(Arc::from("notist"))
    }

    pub fn git(normalized_url: &str, selector: &str) -> Self {
        Self(Arc::from(format!("git+{normalized_url}#{selector}")))
    }

    pub fn path(canonical_local_id: &str) -> Self {
        Self(Arc::from(format!("path+{canonical_local_id}")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns `true` if this is the canonical built-in `"notist"` package.
    pub fn is_builtin(&self) -> bool {
        self.0.as_ref() == "notist"
    }

    /// Returns `true` if this ID is `"notist"` or claims the reserved `"notist/*"` prefix.
    pub fn is_reserved_builtin(&self) -> bool {
        self.0.as_ref() == "notist" || self.0.starts_with("notist/")
    }

    /// Canonical module path for `rel_path` inside this package
    /// (e.g. `notist/ssg/lib.not`, `notist/ssg/book.not`, `git+https://...#pele/lib.not`,
    /// `path+vendor/cards#lib.not`).
    ///
    /// For `path+` packages, `#` separates the package identity from the
    /// package-relative module path so nested path packages (`path+pkg` with
    /// `nested/lib.not` vs `path+pkg/nested` with `lib.not`) never collide on
    /// the same module key.
    pub fn module_path(&self, rel_path: &str) -> String {
        let norm = normalize_path(rel_path).unwrap_or_else(|| rel_path.to_owned());
        if self.0.starts_with("path+") {
            format!("{}#{norm}", self.0)
        } else {
            format!("{}/{norm}", self.0)
        }
    }
}

/// Structured origin of a module key in a [`PackageImportContext`].
///
/// Explicitly distinguishes consumer workspace files (including files under a
/// user-created `notist/` directory), external package modules, and virtual
/// modules mounted on the built-in `"notist"` package — eliminating fragile
/// string-prefix guessing.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ModuleOrigin {
    Workspace {
        rel_path: String,
    },
    Package {
        package_id: PackageId,
        rel_path: String,
    },
    Builtin {
        package_id: PackageId,
        rel_path: String,
    },
}

impl Default for PackageId {
    fn default() -> Self {
        Self::path(".")
    }
}

impl fmt::Display for PackageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Read-only virtual file tree backing a [`Package`].
pub trait FileTree: fmt::Debug + Send + Sync {
    fn read(&self, rel_path: &str) -> Result<Arc<[u8]>, ResolveError>;

    fn read_str(&self, rel_path: &str) -> Result<Arc<str>, ResolveError> {
        let bytes = self.read(rel_path)?;
        let text = std::str::from_utf8(&bytes).map_err(|err| ResolveError::InvalidPath {
            path: rel_path.to_owned(),
            reason: format!("invalid UTF-8: {err}"),
        })?;
        Ok(Arc::from(text))
    }

    fn exists(&self, rel_path: &str) -> bool;

    /// Fast check whether `rel_dir` is an existing directory inside this tree,
    /// avoiding a full `list_files()` scan when supported by the backing store.
    fn dir_exists(&self, rel_dir: &str) -> bool {
        let prefix = format!("{rel_dir}/");
        self.list_files().iter().any(|k| k.starts_with(&prefix))
    }

    /// Structural identity fingerprint for this tree so two handles pointing to
    /// the same immutable root or identical in-memory contents compare equal
    /// without relying on `Arc::ptr_eq`.
    fn tree_identity(&self) -> Option<String> {
        None
    }

    /// List all normalized relative POSIX file paths in this tree, sorted.
    fn list_files(&self) -> Vec<String>;
}

/// Pure in-memory [`FileTree`] backed by a sorted `BTreeMap`.
#[derive(Debug, Clone, Default)]
pub struct MemoryFileTree {
    files: BTreeMap<String, Arc<[u8]>>,
}

impl MemoryFileTree {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, rel_path: &str, content: impl AsRef<[u8]>) {
        if let Some(norm) = normalize_path(rel_path) {
            self.files.insert(norm, Arc::from(content.as_ref()));
        }
    }
}

impl FileTree for MemoryFileTree {
    fn read(&self, rel_path: &str) -> Result<Arc<[u8]>, ResolveError> {
        let norm = normalize_path(rel_path).ok_or_else(|| ResolveError::InvalidPath {
            path: rel_path.to_owned(),
            reason: "invalid relative path".to_owned(),
        })?;
        self.files
            .get(&norm)
            .cloned()
            .ok_or_else(|| ResolveError::Io(format!("file `{norm}` not found in package")))
    }

    fn exists(&self, rel_path: &str) -> bool {
        normalize_path(rel_path).is_some_and(|norm| self.files.contains_key(&norm))
    }

    fn dir_exists(&self, rel_dir: &str) -> bool {
        let Some(norm) = normalize_path(rel_dir) else {
            return false;
        };
        let prefix = format!("{norm}/");
        self.files
            .range(prefix.clone()..)
            .next()
            .is_some_and(|(k, _)| k.starts_with(&prefix))
    }

    fn tree_identity(&self) -> Option<String> {
        let mut hash: u64 = 0xcbf29ce484222325;
        let feed = |h: &mut u64, bytes: &[u8]| {
            for &b in bytes {
                *h ^= u64::from(b);
                *h = h.wrapping_mul(0x100000001b3);
            }
        };
        for (k, v) in &self.files {
            feed(&mut hash, k.as_bytes());
            feed(&mut hash, &[0]);
            feed(&mut hash, v.as_ref());
            feed(&mut hash, &[0xff]);
        }
        Some(format!("mem:{}:{hash:016x}", self.files.len()))
    }

    fn list_files(&self) -> Vec<String> {
        self.files.keys().cloned().collect()
    }
}

/// Minimal explicit `[[component]]` override in `Notist.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentOverride {
    pub name: String,
    pub path: String,
}

/// Pure in-memory representation of a package's `Notist.toml` metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageManifest {
    pub name: String,
    pub version: Option<String>,
    pub entry: String,
    pub dependencies: BTreeMap<String, PackageId>,
    pub components: Vec<ComponentOverride>,
}

impl Default for PackageManifest {
    fn default() -> Self {
        Self {
            name: String::new(),
            version: None,
            entry: "lib.not".to_owned(),
            dependencies: BTreeMap::new(),
            components: Vec::new(),
        }
    }
}

/// Unified package abstraction consumed by `notist-core` and asset mounters.
#[derive(Clone)]
pub struct Package {
    pub id: PackageId,
    pub manifest: PackageManifest,
    pub files: Arc<dyn FileTree>,
}

impl Package {
    /// Resolve a bare package import (`None` for the package entry, or `Some(subpath)`
    /// for a submodule) against this package's [`FileTree`] using the unified
    /// `.not` / `/lib.not` resolution rule.
    pub fn resolve_subpath(
        &self,
        specifier: &str,
        sub_rel: Option<&str>,
    ) -> Result<String, ResolveError> {
        match sub_rel {
            None => {
                let norm = normalize_path(&self.manifest.entry).ok_or_else(|| {
                    ResolveError::InvalidPath {
                        path: specifier.to_owned(),
                        reason: "invalid package entry path".to_owned(),
                    }
                })?;
                if self.files.exists(&norm) {
                    Ok(norm)
                } else {
                    Err(ResolveError::MissingEntry {
                        package: self.id.clone(),
                        path: norm,
                    })
                }
            }
            Some(sub) => resolve_package_subpath(&self.id, specifier, sub, |p| self.files.exists(p)),
        }
    }
}

impl fmt::Debug for Package {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Package")
            .field("id", &self.id)
            .field("manifest", &self.manifest)
            .finish()
    }
}

/// Relative path of `notist/exp/agents` inside the built-in `"notist"` package.
pub const EXP_AGENTS_REL_PATH: &str = "exp/agents.not";

/// Embedded `.not` source for `notist/exp/agents` (`notist/exp/agents.not`).
pub const EXP_AGENTS_SOURCE: &str = include_str!("../builtins/exp/agents.not");

/// Relative path of `notist/view` inside the built-in `"notist"` package.
pub const VIEW_LIB_REL_PATH: &str = "view/lib.not";

/// Embedded `.not` source for `notist/view` (`notist/view/lib.not`).
pub const VIEW_LIB_SOURCE: &str = include_str!("../builtins/view/lib.not");

/// Core built-in virtual `.not` modules mounted by default under `"notist"`.
pub fn core_notist_modules() -> [(&'static str, &'static str); 2] {
    [
        (EXP_AGENTS_REL_PATH, EXP_AGENTS_SOURCE),
        (VIEW_LIB_REL_PATH, VIEW_LIB_SOURCE),
    ]
}

/// Canonical `TypeId` for `notist/view`'s `View` struct (`notist/view/lib.not::View`).
pub fn view_type_id() -> crate::TypeId {
    crate::TypeId::new("notist/view/lib.not", "View")
}

/// Canonical `TypeId` for `notist/exp/agents`'s `Human` struct (`notist/exp/agents.not::Human`).
pub fn exp_agents_human_type_id() -> crate::TypeId {
    crate::TypeId::new("notist/exp/agents.not", "Human")
}

/// Canonical `TypeId` for `notist/exp/agents`'s `Readonly` struct (`notist/exp/agents.not::Readonly`).
pub fn exp_agents_readonly_type_id() -> crate::TypeId {
    crate::TypeId::new("notist/exp/agents.not", "Readonly")
}

/// Canonical `TypeId` for `notist/exp/agents`'s `Note` struct (`notist/exp/agents.not::Note`).
pub fn exp_agents_note_type_id() -> crate::TypeId {
    crate::TypeId::new("notist/exp/agents.not", "Note")
}

/// Build a virtual [`Package`] representing the built-in `"notist"` package
/// populated with core built-in modules plus caller-supplied `(rel_path, source)`
/// virtual `.not` files.
pub fn notist_virtual_package<P, S>(modules: impl IntoIterator<Item = (P, S)>) -> Package
where
    P: AsRef<str>,
    S: AsRef<str>,
{
    let mut files = MemoryFileTree::new();
    for (rel_path, source) in core_notist_modules() {
        files.insert(rel_path, source.as_bytes());
    }
    for (rel_path, source) in modules {
        files.insert(rel_path.as_ref(), source.as_ref().as_bytes());
    }
    Package {
        id: PackageId::notist(),
        manifest: PackageManifest {
            name: "notist".to_owned(),
            version: None,
            entry: "lib.not".to_owned(),
            dependencies: BTreeMap::new(),
            components: Vec::new(),
        },
        files: Arc::new(files),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedImport {
    pub package: PackageId,
    pub rel_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    UnknownPackage {
        from: PackageId,
        alias: String,
    },
    MissingEntry {
        package: PackageId,
        path: String,
    },
    AmbiguousSubmodule {
        package: PackageId,
        specifier: String,
        candidates: [String; 2],
    },
    InvalidPath {
        path: String,
        reason: String,
    },
    NotCached {
        package: String,
        message: String,
    },
    DependencyCycle {
        cycle: Vec<String>,
    },
    Io(String),
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownPackage { from, alias } => {
                write!(f, "package `{from}` has no dependency named `{alias}`")
            }
            Self::MissingEntry { package, path } => {
                write!(f, "missing module `{path}` in package `{package}`")
            }
            Self::AmbiguousSubmodule {
                package,
                specifier,
                candidates,
            } => write!(
                f,
                "ambiguous submodule import `{specifier}` in package `{package}`: both `{}` and `{}` exist",
                candidates[0], candidates[1]
            ),
            Self::InvalidPath { path, reason } => {
                write!(f, "invalid package path `{path}`: {reason}")
            }
            Self::NotCached { message, .. } => f.write_str(message),
            Self::DependencyCycle { cycle } => {
                write!(f, "cyclic package dependency: {}", cycle.join(" -> "))
            }
            Self::Io(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for ResolveError {}

/// Abstract package resolver implemented by native hosts (or in-memory test harnesses).
pub trait PackageResolver: Send + Sync {
    /// Resolve an import `specifier` from `from` package to a target `(PackageId, rel_path)`.
    fn resolve(&self, from: &PackageId, specifier: &str) -> Result<ResolvedImport, ResolveError>;

    /// Load the read-only [`Package`] view for a canonical [`PackageId`].
    fn load_package(&self, id: &PackageId) -> Result<Arc<Package>, ResolveError>;
}

/// Resolve a submodule path `subpath` inside `package` using `exists(rel_path)`.
///
/// Unified resolution rule for ALL packages (builtin `"notist"` and external alike):
/// - If `subpath` ends with `.not`: look up exact `<subpath>`.
/// - Otherwise (extensionless, e.g. `"ssg"`, `"ssg/book"`, `"card"`, `"layout/grid"`):
///   check BOTH `<subpath>.not` AND `<subpath>/lib.not`:
///   - Exactly one exists -> `Ok(resolved)`
///   - Both exist -> `Err(ResolveError::AmbiguousSubmodule { .. })`
///   - Neither exists -> `Err(ResolveError::MissingEntry { .. })`
pub fn resolve_package_subpath(
    package: &PackageId,
    specifier: &str,
    subpath: &str,
    exists: impl Fn(&str) -> bool,
) -> Result<String, ResolveError> {
    let norm = normalize_path(subpath).ok_or_else(|| ResolveError::InvalidPath {
        path: specifier.to_owned(),
        reason: "invalid submodule path".to_owned(),
    })?;
    if norm.ends_with(".not") {
        if exists(&norm) {
            return Ok(norm);
        }
        return Err(ResolveError::MissingEntry {
            package: package.clone(),
            path: norm,
        });
    }
    let file_candidate = format!("{norm}.not");
    let dir_candidate = format!("{norm}/lib.not");
    match (exists(&file_candidate), exists(&dir_candidate)) {
        (true, false) => Ok(file_candidate),
        (false, true) => Ok(dir_candidate),
        (true, true) => Err(ResolveError::AmbiguousSubmodule {
            package: package.clone(),
            specifier: specifier.to_owned(),
            candidates: [file_candidate, dir_candidate],
        }),
        (false, false) => Err(ResolveError::MissingEntry {
            package: package.clone(),
            path: norm,
        }),
    }
}

/// Normalize a Git repository URL so equivalent URLs (`.git` suffix, trailing `/`,
/// uppercase scheme/host) yield the same canonical string and `PackageId`.
///
/// Strips any embedded userinfo credentials from `http://` and `https://` URLs
/// (and passwords from `ssh://` URLs) so credentials never leak into `PackageId`,
/// `TypeId`, `Notist.lock`, or diagnostics.
pub fn normalize_git_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    let stripped = trimmed
        .strip_suffix(".git")
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    if let Some(scheme_end) = stripped.find("://") {
        let scheme = stripped[..scheme_end].to_ascii_lowercase();
        let rest = &stripped[scheme_end + 3..];
        if scheme == "file" {
            return format!("{scheme}://{rest}");
        }
        let (authority, path) = match rest.find('/') {
            Some(pos) => (&rest[..pos], &rest[pos..]),
            None => (rest, ""),
        };
        let norm_auth = if let Some((user_info, host)) = authority.rsplit_once('@') {
            let host_lower = host.to_ascii_lowercase();
            if scheme == "http" || scheme == "https" {
                host_lower
            } else {
                // For ssh:// keep only username (strip any `:password`).
                let user = user_info.split(':').next().unwrap_or("");
                if user.is_empty() {
                    host_lower
                } else {
                    format!("{user}@{host_lower}")
                }
            }
        } else {
            authority.to_ascii_lowercase()
        };
        format!("{scheme}://{norm_auth}{path}")
    } else if let Some((left, path)) = stripped.split_once(':') {
        if !left.contains('/') {
            let norm_left = if let Some((user_info, host)) = left.rsplit_once('@') {
                let user = user_info.split(':').next().unwrap_or("");
                let host_lower = host.to_ascii_lowercase();
                if user.is_empty() {
                    host_lower
                } else {
                    format!("{user}@{host_lower}")
                }
            } else {
                left.to_ascii_lowercase()
            };
            return format!("{norm_left}:{path}");
        }
        stripped.to_owned()
    } else {
        stripped.to_owned()
    }
}

/// Validate a Git repository URL from a manifest or lockfile before passing it
/// to `git` or recording it in `PackageId` / `Notist.lock`.
///
/// Rejects option-like (`-...`) arguments, control characters/whitespace,
/// embedded credentials (`user:pass@` or any userinfo on `http`/`https`),
/// disallowed schemes (such as `ext::`), and ambiguous relative paths.
pub fn validate_git_url(raw: &str) -> Result<String, ResolveError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ResolveError::InvalidPath {
            path: raw.to_owned(),
            reason: "git URL cannot be empty".to_owned(),
        });
    }
    if trimmed.starts_with('-') {
        return Err(ResolveError::InvalidPath {
            path: raw.to_owned(),
            reason: "git URL cannot start with `-`".to_owned(),
        });
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(ResolveError::InvalidPath {
            path: raw.to_owned(),
            reason: "git URL cannot contain whitespace or control characters".to_owned(),
        });
    }
    if let Some(scheme_end) = trimmed.find("://") {
        let scheme = trimmed[..scheme_end].to_ascii_lowercase();
        if !matches!(scheme.as_str(), "https" | "http" | "ssh" | "file") {
            return Err(ResolveError::InvalidPath {
                path: normalize_git_url(trimmed),
                reason: format!(
                    "unsupported git URL scheme `{scheme}` (allowed: https, http, ssh, file)"
                ),
            });
        }
        let rest = &trimmed[scheme_end + 3..];
        if scheme == "file" {
            if rest.is_empty() || !rest.starts_with('/') {
                return Err(ResolveError::InvalidPath {
                    path: normalize_git_url(trimmed),
                    reason: "file:// git URL must specify an absolute path".to_owned(),
                });
            }
            return Ok(normalize_git_url(trimmed));
        }
        let (authority, _path) = match rest.find('/') {
            Some(pos) => (&rest[..pos], &rest[pos..]),
            None => (rest, ""),
        };
        if authority.is_empty() {
            return Err(ResolveError::InvalidPath {
                path: normalize_git_url(trimmed),
                reason: "git URL is missing host".to_owned(),
            });
        }
        if let Some((user_info, host)) = authority.rsplit_once('@') {
            if host.is_empty() {
                return Err(ResolveError::InvalidPath {
                    path: normalize_git_url(trimmed),
                    reason: "git URL is missing host".to_owned(),
                });
            }
            if scheme == "http" || scheme == "https" {
                return Err(ResolveError::InvalidPath {
                    path: normalize_git_url(trimmed),
                    reason: "embedded userinfo/credentials in http(s) git URLs are not allowed; configure host git credentials instead".to_owned(),
                });
            }
            if user_info.contains(':') {
                return Err(ResolveError::InvalidPath {
                    path: normalize_git_url(trimmed),
                    reason: "embedded password in ssh git URL is not allowed".to_owned(),
                });
            }
        }
        return Ok(normalize_git_url(trimmed));
    }

    // SCP-like SSH syntax: `[user@]host:path` (must NOT contain `::` like `ext::`).
    if trimmed.contains("::") {
        return Err(ResolveError::InvalidPath {
            path: normalize_git_url(trimmed),
            reason: "disallowed git remote helper syntax (`::`)".to_owned(),
        });
    }
    if let Some((left, path)) = trimmed.split_once(':')
        && !left.is_empty()
        && !left.contains('/')
        && !path.is_empty()
    {
        if let Some((user_info, host)) = left.rsplit_once('@') {
            if host.is_empty() || user_info.contains(':') {
                return Err(ResolveError::InvalidPath {
                    path: normalize_git_url(trimmed),
                    reason: "invalid SSH git URL".to_owned(),
                });
            }
        }
        return Ok(normalize_git_url(trimmed));
    }

    Err(ResolveError::InvalidPath {
        path: normalize_git_url(trimmed),
        reason: "git URL must use an explicit scheme (`https://`, `http://`, `ssh://`, `file://`) or SCP-style `git@host:path`".to_owned(),
    })
}

/// Validate a git branch, tag, or rev selector against option injection and control chars.
pub fn validate_git_ref_name(raw: &str, kind: &str) -> Result<(), ResolveError> {
    if raw.is_empty() {
        return Err(ResolveError::InvalidPath {
            path: raw.to_owned(),
            reason: format!("git {kind} cannot be empty"),
        });
    }
    if raw.starts_with('-') {
        return Err(ResolveError::InvalidPath {
            path: raw.to_owned(),
            reason: format!("git {kind} `{raw}` cannot start with `-`"),
        });
    }
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(ResolveError::InvalidPath {
            path: raw.to_owned(),
            reason: format!("git {kind} `{raw}` cannot contain whitespace or control characters"),
        });
    }
    Ok(())
}

/// Deterministic 64-bit FNV-1a hash used for platform-independent package slugs.
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Sanitize a name/identifier into lowercase ASCII alphanumeric + `-`.
pub fn sanitize_slug_part(raw: &str, fallback: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Deterministic `<pkg-slug>` for Web asset mounting (`/_notist/pkgs/<pkg-slug>/...`)
/// and Custom Element tags (`notist-<pkg-slug>-<kebab-name>`).
pub fn package_slug(pkg_id: &PackageId, pkg_name: &str) -> String {
    let name_part = sanitize_slug_part(pkg_name, "pkg");
    let hash = fnv1a_64(pkg_id.as_str().as_bytes());
    let short = (hash ^ (hash >> 32)) as u32;
    format!("{name_part}-{short:08x}")
}

/// Check if `path` is an explicit external package module key (`git+...` or
/// `path+...`) whose prefix must not be mangled by `normalize_path`.
///
/// Built-in `"notist"` virtual modules are identified structurally via
/// [`PackageImportContext::is_builtin_module`] rather than string-prefix
/// guessing so workspace directories named `notist/` are never misclassified.
pub fn is_canonical_package_module(path: &str) -> bool {
    path.starts_with("git+") || path.starts_with("path+")
}

/// Pure in-memory package-aware import resolution context stored inside
/// [`crate::CheckedProject`], [`crate::ide::WorkspaceAnalysis`], and
/// [`crate::ide::SharedIdeModules`].
///
/// [`Default::default()`] mounts `notist-core`'s core built-in virtual modules
/// (such as `notist/exp/agents`) on the unified `"notist"` package. Use
/// [`Self::empty()`] if an unmounted context is explicitly needed.
#[derive(Debug, Clone)]
pub struct PackageImportContext {
    /// Structured origin (`Workspace`, `Package`, or `Builtin`) for each module key.
    pub module_origins: BTreeMap<String, ModuleOrigin>,
    /// Owning package for each module key in the graph.
    pub module_packages: BTreeMap<String, PackageId>,
    /// Prefix for module keys inside each package (`None` = root project relative keys;
    /// `Some(pkg_id)` = `<pkg_id>/<rel_path>` or `<pkg_id>#<rel_path>` for `path+`).
    pub package_prefixes: BTreeMap<PackageId, Option<String>>,
    /// Per-package dependency alias table: `from_pkg -> (alias -> (target_pkg, target_entry))`.
    pub package_deps: BTreeMap<PackageId, BTreeMap<String, (PackageId, String)>>,
    /// Known normalized `.not` file paths inside each package (used for unified
    /// `<pkg>/<subpath>` resolution and IDE import completions).
    pub package_files: BTreeMap<PackageId, BTreeSet<String>>,
    /// Read-only in-memory virtual file trees for loaded packages (used to read
    /// package-anchored `ResourcePath` assets via `read_json`/`read_text` and validate
    /// existence without filesystem IO).
    pub package_trees: BTreeMap<PackageId, Arc<dyn FileTree>>,
    /// Virtual `.not` modules mounted under the single built-in `"notist"` package,
    /// keyed by normalized relative path (e.g. `"ssg/lib.not"`, `"ssg/book.not"`).
    pub notist_modules: BTreeMap<String, Arc<str>>,
    /// Default package for standalone documents evaluated against this context.
    pub default_package: Option<PackageId>,
    /// When `true`, bare specifiers without `./` or `../` are strictly treated as
    /// package specifiers (no fallback to relative sibling files).
    pub strict_packages: bool,
    /// Explicit per-`(from_pkg, alias)` resolution errors (e.g. uncached git dep or cycle).
    pub explicit_errors: BTreeMap<(PackageId, String), String>,
    /// Explicit `(from_module, raw_relative_specifier) -> canonical_module_key`
    /// overrides used when a standalone or package file imports a relative `.not`
    /// module located outside its fixed logical root without shifting that root.
    pub relative_import_overrides: BTreeMap<(String, String), String>,
}

impl PartialEq for PackageImportContext {
    fn eq(&self, other: &Self) -> bool {
        self.module_origins == other.module_origins
            && self.module_packages == other.module_packages
            && self.package_prefixes == other.package_prefixes
            && self.package_deps == other.package_deps
            && self.package_files == other.package_files
            && self.notist_modules == other.notist_modules
            && self.default_package == other.default_package
            && self.strict_packages == other.strict_packages
            && self.explicit_errors == other.explicit_errors
            && self.relative_import_overrides == other.relative_import_overrides
            && self.package_trees.len() == other.package_trees.len()
            && self
                .package_trees
                .iter()
                .zip(&other.package_trees)
                .all(|((k1, v1), (k2, v2))| {
                    k1 == k2
                        && (Arc::ptr_eq(v1, v2)
                            || match (v1.tree_identity(), v2.tree_identity()) {
                                (Some(a), Some(b)) => a == b,
                                _ => false,
                            })
                })
    }
}

impl Eq for PackageImportContext {}

impl Default for PackageImportContext {
    fn default() -> Self {
        let mut ctx = Self::empty();
        ctx.mount_notist_modules(core_notist_modules());
        ctx
    }
}

impl PackageImportContext {
    /// Create a completely empty [`PackageImportContext`] with no built-in
    /// virtual modules mounted.
    pub fn empty() -> Self {
        Self {
            module_origins: BTreeMap::new(),
            module_packages: BTreeMap::new(),
            package_prefixes: BTreeMap::new(),
            package_deps: BTreeMap::new(),
            package_files: BTreeMap::new(),
            package_trees: BTreeMap::new(),
            notist_modules: BTreeMap::new(),
            default_package: None,
            strict_packages: false,
            explicit_errors: BTreeMap::new(),
            relative_import_overrides: BTreeMap::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.module_origins.is_empty()
            && self.module_packages.is_empty()
            && self.package_deps.is_empty()
            && self.package_files.is_empty()
            && self.package_trees.is_empty()
            && self.notist_modules.is_empty()
            && self.default_package.is_none()
            && !self.strict_packages
            && self.explicit_errors.is_empty()
            && self.relative_import_overrides.is_empty()
    }

    /// Register the structured origin of `module_key`, rejecting conflicting
    /// duplicate ownership by a different origin.
    pub fn register_module_origin(
        &mut self,
        module_key: String,
        origin: ModuleOrigin,
    ) -> Result<(), ResolveError> {
        if let Some(existing) = self.module_origins.get(&module_key)
            && existing != &origin
        {
            return Err(ResolveError::InvalidPath {
                path: module_key,
                reason: format!(
                    "conflicting module ownership: already owned by `{existing:?}`, cannot re-register as `{origin:?}`"
                ),
            });
        }
        match &origin {
            ModuleOrigin::Workspace { .. } => {
                if let Some(root_pkg) = self.default_package.clone() {
                    self.module_packages.insert(module_key.clone(), root_pkg);
                }
            }
            ModuleOrigin::Package { package_id, .. }
            | ModuleOrigin::Builtin { package_id, .. } => {
                self.module_packages
                    .insert(module_key.clone(), package_id.clone());
            }
        }
        self.module_origins.insert(module_key, origin);
        Ok(())
    }

    /// Register a workspace-owned module key explicitly.
    pub fn register_workspace_module(&mut self, rel_path: &str) -> Result<String, ResolveError> {
        let norm = normalize_path(rel_path).ok_or_else(|| ResolveError::InvalidPath {
            path: rel_path.to_owned(),
            reason: "invalid workspace module path".to_owned(),
        })?;
        self.register_module_origin(
            norm.clone(),
            ModuleOrigin::Workspace {
                rel_path: norm.clone(),
            },
        )?;
        Ok(norm)
    }

    /// Register a package-owned module key explicitly.
    pub fn register_package_module(
        &mut self,
        pkg: &PackageId,
        rel_path: &str,
    ) -> Result<String, ResolveError> {
        let norm = normalize_path(rel_path).ok_or_else(|| ResolveError::InvalidPath {
            path: rel_path.to_owned(),
            reason: "invalid package module path".to_owned(),
        })?;
        let module_key = self.module_key(pkg, &norm);
        let origin = if matches!(self.package_prefixes.get(pkg), Some(None)) {
            ModuleOrigin::Workspace { rel_path: norm }
        } else if pkg.is_builtin() {
            ModuleOrigin::Builtin {
                package_id: pkg.clone(),
                rel_path: norm,
            }
        } else {
            ModuleOrigin::Package {
                package_id: pkg.clone(),
                rel_path: norm,
            }
        };
        self.register_module_origin(module_key.clone(), origin)?;
        Ok(module_key)
    }

    pub fn module_origin(&self, module_key: &str) -> Option<&ModuleOrigin> {
        let trimmed = module_key.trim_start_matches('/');
        self.module_origins.get(trimmed)
    }

    /// Returns `true` when `module_key` is a virtual module mounted on the
    /// built-in `"notist"` package (never matches a user workspace file under
    /// `notist/`).
    pub fn is_builtin_module(&self, module_key: &str) -> bool {
        let trimmed = module_key.trim_start_matches('/');
        matches!(
            self.module_origins.get(trimmed),
            Some(ModuleOrigin::Builtin { .. })
        )
    }

    /// Returns `true` when `module_key` belongs to an external package or a
    /// mounted built-in `"notist"` virtual module (not a user workspace file).
    pub fn is_external_or_builtin_module(&self, module_key: &str) -> bool {
        let trimmed = module_key.trim_start_matches('/');
        match self.module_origins.get(trimmed) {
            Some(ModuleOrigin::Workspace { .. }) => false,
            Some(ModuleOrigin::Package { .. } | ModuleOrigin::Builtin { .. }) => true,
            None => is_canonical_package_module(trimmed),
        }
    }

    /// Merge `entries` into the virtual [`MemoryFileTree`] stored under the
    /// built-in `"notist"` package without dropping previously mounted files.
    fn merge_into_notist_tree(&mut self, entries: Vec<(String, Arc<[u8]>)>) {
        let notist_id = PackageId::notist();
        let mut merged = MemoryFileTree::new();
        if let Some(existing) = self.package_trees.get(&notist_id) {
            for rel in existing.list_files() {
                if let Ok(bytes) = existing.read(&rel) {
                    merged.insert(&rel, bytes);
                }
            }
        }
        for (rel, bytes) in entries {
            merged.insert(&rel, bytes);
        }
        self.package_prefixes
            .entry(notist_id.clone())
            .or_insert_with(|| Some("notist".to_owned()));
        self.package_trees.insert(notist_id, Arc::new(merged));
    }

    /// Mount a virtual `.not` module under the built-in `"notist"` package
    /// (e.g. `rel_path = "ssg/lib.not"` -> canonical module key `"notist/ssg/lib.not"`).
    pub fn mount_notist_module(
        &mut self,
        rel_path: &str,
        source: impl Into<Arc<str>>,
    ) -> &mut Self {
        if let Some(norm) = normalize_path(rel_path) {
            let src: Arc<str> = source.into();
            let notist_id = PackageId::notist();
            let module_key = notist_id.module_path(&norm);
            self.notist_modules.insert(norm.clone(), Arc::clone(&src));
            self.package_files
                .entry(notist_id.clone())
                .or_default()
                .insert(norm.clone());
            self.package_prefixes
                .entry(notist_id.clone())
                .or_insert_with(|| Some("notist".to_owned()));
            self.module_packages
                .insert(module_key.clone(), notist_id.clone());
            self.module_origins.insert(
                module_key,
                ModuleOrigin::Builtin {
                    package_id: notist_id,
                    rel_path: norm.clone(),
                },
            );
            self.merge_into_notist_tree(vec![(norm, Arc::from(src.as_bytes()))]);
        }
        self
    }

    /// Mount multiple virtual `(rel_path, source)` `.not` modules under `"notist"`.
    pub fn mount_notist_modules<P, S>(
        &mut self,
        modules: impl IntoIterator<Item = (P, S)>,
    ) -> &mut Self
    where
        P: AsRef<str>,
        S: Into<Arc<str>>,
    {
        for (rel_path, source) in modules {
            self.mount_notist_module(rel_path.as_ref(), source);
        }
        self
    }

    /// Mount all files from a [`FileTree`] under the built-in `"notist"` package,
    /// **merging** cleanly with any previously mounted `"notist"` trees/modules
    /// instead of dropping prior entries.
    pub fn mount_notist_tree(&mut self, tree: &dyn FileTree) -> &mut Self {
        let mut new_entries: Vec<(String, Arc<[u8]>)> = Vec::new();
        let notist_id = PackageId::notist();
        for rel_path in tree.list_files() {
            if let Some(norm) = normalize_path(&rel_path)
                && let Ok(bytes) = tree.read(&norm)
            {
                if norm.ends_with(".not")
                    && let Ok(text) = std::str::from_utf8(&bytes)
                {
                    let src: Arc<str> = Arc::from(text);
                    let module_key = notist_id.module_path(&norm);
                    self.notist_modules.insert(norm.clone(), src);
                    self.package_files
                        .entry(notist_id.clone())
                        .or_default()
                        .insert(norm.clone());
                    self.module_packages
                        .insert(module_key.clone(), notist_id.clone());
                    self.module_origins.insert(
                        module_key,
                        ModuleOrigin::Builtin {
                            package_id: notist_id.clone(),
                            rel_path: norm.clone(),
                        },
                    );
                }
                new_entries.push((norm, bytes));
            }
        }
        self.merge_into_notist_tree(new_entries);
        self
    }

    /// Attach a read-only [`FileTree`] for `pkg` (used for package-anchored
    /// `ResourcePath` reads and existence checks).
    pub fn insert_package_tree(&mut self, pkg: PackageId, tree: Arc<dyn FileTree>) -> &mut Self {
        self.package_trees.insert(pkg, tree);
        self
    }

    /// Return `(package_id, rel_within_package)` when `module_key` belongs to a
    /// non-root package or a mounted built-in `"notist"` virtual module.
    ///
    /// Never misclassifies a workspace file (such as `notist/helpers.not`) as
    /// belonging to the built-in `"notist"` package.
    pub fn package_source_location<'a>(&'a self, module_key: &'a str) -> Option<(&'a PackageId, &'a str)> {
        let trimmed = module_key.trim_start_matches('/');
        if let Some(origin) = self.module_origins.get(trimmed) {
            return match origin {
                ModuleOrigin::Workspace { .. } => None,
                ModuleOrigin::Package {
                    package_id,
                    rel_path,
                }
                | ModuleOrigin::Builtin {
                    package_id,
                    rel_path,
                } => Some((package_id, rel_path.as_str())),
            };
        }
        if let Some(pkg) = self.module_packages.get(trimmed) {
            return match self.package_prefixes.get(pkg) {
                Some(None) => None,
                Some(Some(prefix)) => strip_package_prefix(trimmed, prefix).map(|rel| (pkg, rel)),
                None => None,
            };
        }
        // Fallback only for explicit non-builtin package prefixes (`git+`, `path+`)
        // that were registered without `module_origins` (e.g. manual unit test setup).
        // Built-in `"notist"` modules MUST be registered in `module_origins` / `module_packages`
        // so workspace directories named `notist/` are NEVER guessed as built-in!
        let mut best: Option<(&'a PackageId, &'a str, usize)> = None;
        for (pkg, maybe_prefix) in &self.package_prefixes {
            if pkg.is_builtin() {
                continue;
            }
            if let Some(prefix) = maybe_prefix
                && let Some(rel) = strip_package_prefix(trimmed, prefix)
            {
                let len = prefix.len();
                if best.is_none_or(|(_, _, best_len)| len > best_len) {
                    best = Some((pkg, rel, len));
                }
            }
        }
        best.map(|(pkg, rel, _)| (pkg, rel))
    }

    /// Returns `true` when `module_key` is explicitly known to belong to the
    /// root consumer workspace (`ModuleOrigin::Workspace` or `package_prefixes[pkg] == None`).
    pub fn is_root_module(&self, module_key: &str) -> bool {
        let trimmed = module_key.trim_start_matches('/');
        if let Some(origin) = self.module_origins.get(trimmed) {
            return matches!(origin, ModuleOrigin::Workspace { .. });
        }
        self.module_packages
            .get(trimmed)
            .is_some_and(|pkg| matches!(self.package_prefixes.get(pkg), Some(None)))
    }

    /// Read raw bytes of `rel` from `pkg`'s in-memory [`FileTree`].
    pub fn read_package_bytes(&self, pkg: &PackageId, rel: &str) -> Result<Arc<[u8]>, String> {
        if rel.is_empty() {
            return Err(format!(
                "cannot read package root directory of `{pkg}` as a file"
            ));
        }
        if let Some(tree) = self.package_trees.get(pkg) {
            return tree.read(rel).map_err(|err| err.to_string());
        }
        if pkg.is_builtin()
            && let Some(src) = self.notist_modules.get(rel)
        {
            return Ok(Arc::from(src.as_bytes()));
        }
        Err(format!("package `{pkg}` has no file tree loaded for `{rel}`"))
    }

    /// Read UTF-8 text of `rel` from `pkg`'s in-memory [`FileTree`].
    pub fn read_package_str(&self, pkg: &PackageId, rel: &str) -> Result<Arc<str>, String> {
        if rel.is_empty() {
            return Err(format!(
                "cannot read package root directory of `{pkg}` as a file"
            ));
        }
        if let Some(tree) = self.package_trees.get(pkg) {
            return tree.read_str(rel).map_err(|err| err.to_string());
        }
        if pkg.is_builtin()
            && let Some(src) = self.notist_modules.get(rel)
        {
            return Ok(Arc::clone(src));
        }
        Err(format!("package `{pkg}` has no file tree loaded for `{rel}`"))
    }

    /// Check whether a file or directory `rel` exists inside `pkg`'s [`FileTree`].
    pub fn package_path_exists(&self, pkg: &PackageId, rel: &str) -> bool {
        if rel.is_empty() {
            return self.package_trees.contains_key(pkg)
                || self.package_files.contains_key(pkg)
                || (pkg.is_builtin() && !self.notist_modules.is_empty());
        }
        let dir_prefix = format!("{rel}/");
        if let Some(tree) = self.package_trees.get(pkg)
            && (tree.exists(rel) || tree.dir_exists(rel))
        {
            return true;
        }
        if pkg.is_builtin()
            && (self.notist_modules.contains_key(rel)
                || self
                    .notist_modules
                    .keys()
                    .any(|k| k.starts_with(&dir_prefix)))
        {
            return true;
        }
        if let Some(files) = self.package_files.get(pkg)
            && (files.contains(rel) || files.iter().any(|k| k.starts_with(&dir_prefix)))
        {
            return true;
        }
        false
    }

    /// Builder-style variant of [`Self::mount_notist_module`].
    pub fn with_notist_module(mut self, rel_path: &str, source: impl Into<Arc<str>>) -> Self {
        self.mount_notist_module(rel_path, source);
        self
    }

    /// Builder-style variant of [`Self::mount_notist_modules`].
    pub fn with_notist_modules<P, S>(mut self, modules: impl IntoIterator<Item = (P, S)>) -> Self
    where
        P: AsRef<str>,
        S: Into<Arc<str>>,
    {
        self.mount_notist_modules(modules);
        self
    }

    /// Look up the source of a mounted `"notist"` virtual module by its canonical
    /// module key (e.g. `"notist/ssg/lib.not"` or `"notist/ssg/book.not"`).
    pub fn notist_module_source(&self, module_key: &str) -> Option<&Arc<str>> {
        if matches!(
            self.module_origins.get(module_key),
            Some(ModuleOrigin::Workspace { .. } | ModuleOrigin::Package { .. })
        ) {
            return None;
        }
        let rel = module_key.strip_prefix("notist/")?;
        self.notist_modules.get(rel)
    }

    pub fn module_key(&self, pkg: &PackageId, rel_path: &str) -> String {
        let norm = normalize_path(rel_path).unwrap_or_else(|| rel_path.to_owned());
        match self.package_prefixes.get(pkg) {
            Some(Some(prefix)) => {
                if prefix.starts_with("path+") {
                    format!("{prefix}#{norm}")
                } else {
                    format!("{prefix}/{norm}")
                }
            }
            Some(None) => norm,
            None => pkg.module_path(&norm),
        }
    }

    pub fn owning_package(&self, module_key: &str) -> Option<&PackageId> {
        if let Some(origin) = self.module_origins.get(module_key) {
            return match origin {
                ModuleOrigin::Workspace { .. } => self.default_package.as_ref(),
                ModuleOrigin::Package { package_id, .. }
                | ModuleOrigin::Builtin { package_id, .. } => Some(package_id),
            };
        }
        self.module_packages
            .get(module_key)
            .or(self.default_package.as_ref())
    }

    fn resolve_in_package(
        &self,
        target_pkg: &PackageId,
        target_entry: &str,
        specifier: &str,
        sub_rel: Option<&str>,
    ) -> Result<String, TypeError> {
        let pkg_files = self.package_files.get(target_pkg);
        let exists = |rel: &str| -> bool {
            if target_pkg.is_builtin() {
                self.notist_modules.contains_key(rel)
                    || pkg_files.is_some_and(|files| files.contains(rel))
            } else {
                pkg_files.is_some_and(|files| files.contains(rel))
            }
        };

        let rel = match sub_rel {
            None => {
                let norm_entry = normalize_path(target_entry)
                    .ok_or_else(|| TypeError::InvalidImportPath(specifier.to_owned()))?;
                if (target_pkg.is_builtin() || pkg_files.is_some()) && !exists(&norm_entry) {
                    return Err(TypeError::MissingModule(specifier.to_owned()));
                }
                norm_entry
            }
            Some(sub) => {
                if target_pkg.is_builtin() || pkg_files.is_some() {
                    resolve_package_subpath(target_pkg, specifier, sub, exists).map_err(|err| {
                        match err {
                            ResolveError::InvalidPath { .. } => {
                                TypeError::InvalidImportPath(specifier.to_owned())
                            }
                            ResolveError::MissingEntry { .. } => {
                                TypeError::MissingModule(specifier.to_owned())
                            }
                            other => TypeError::PackageResolve(other.to_string()),
                        }
                    })?
                } else {
                    normalize_path(sub)
                        .ok_or_else(|| TypeError::InvalidImportPath(specifier.to_owned()))?
                }
            }
        };
        Ok(self.module_key(target_pkg, &rel))
    }

    /// Resolve `specifier` imported from `from_module`.
    ///
    /// All bare import specifiers split uniformly on the first `/`:
    /// - `<pkg>` -> resolves package `<pkg>`'s entry (`lib.not` or manifest `entry`)
    /// - `<pkg>/<subpath>` -> resolves submodule `<subpath>` inside `<pkg>`
    ///   (exact if ending in `.not`, otherwise checking `<subpath>.not` and `<subpath>/lib.not`)
    pub fn resolve_import(&self, from_module: &str, specifier: &str) -> Result<String, TypeError> {
        if specifier.is_empty() || specifier.starts_with('/') || specifier.contains('\\') {
            return Err(TypeError::InvalidImportPath(specifier.to_owned()));
        }

        // 1. Intra-package / relative path (`./` or `../`)
        if specifier.starts_with("./") || specifier.starts_with("../") {
            if let Some(override_key) = self
                .relative_import_overrides
                .get(&(from_module.to_owned(), specifier.to_owned()))
            {
                return Ok(override_key.clone());
            }
            if let Some((pkg, rel)) = self.package_source_location(from_module) {
                let target_rel = resolve_import_path(rel, specifier)?;
                return Ok(self.module_key(pkg, &target_rel));
            }
            return resolve_import_path(from_module, specifier);
        }

        // 2. Unified bare package specifier: split on the FIRST `/` for ALL packages.
        let (pkg_name, sub_rel) = match specifier.split_once('/') {
            Some((head, rest)) => (head, Some(rest)),
            None => (specifier, None),
        };
        if pkg_name.is_empty() {
            return Err(TypeError::InvalidImportPath(specifier.to_owned()));
        }

        // 2a. Built-in `"notist"` package (implicitly available without manifest declaration).
        if pkg_name == "notist" {
            let notist_id = PackageId::notist();
            return self.resolve_in_package(&notist_id, "lib.not", specifier, sub_rel);
        }

        // 2b. External dependency alias declared in the importing package's `[dependencies]`.
        if let Some(from_pkg) = self.owning_package(from_module) {
            if let Some(msg) = self
                .explicit_errors
                .get(&(from_pkg.clone(), pkg_name.to_owned()))
            {
                return Err(TypeError::PackageResolve(msg.clone()));
            }
            if let Some(deps) = self.package_deps.get(from_pkg)
                && let Some((target_pkg, target_entry)) = deps.get(pkg_name)
            {
                return self.resolve_in_package(target_pkg, target_entry, specifier, sub_rel);
            }
            if self.strict_packages {
                return Err(TypeError::MissingModule(specifier.to_owned()));
            }
        } else if self.strict_packages {
            return Err(TypeError::MissingModule(specifier.to_owned()));
        }

        // 3. Legacy unpackaged fallback (`check_project(&[("ui.not", ...)])` without Notist.toml)
        resolve_import_path(from_module, specifier)
    }

    /// Dependency aliases visible to `from_module`.
    pub fn dependency_aliases_for(&self, from_module: &str) -> Vec<(String, PackageId)> {
        let Some(pkg) = self.owning_package(from_module) else {
            return Vec::new();
        };
        self.package_deps
            .get(pkg)
            .map(|deps| {
                deps.iter()
                    .map(|(alias, (id, _))| (alias.clone(), id.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Suggest `(specifier, detail)` import completion candidates visible to `from_module`,
    /// covering mounted `"notist"` virtual submodules as well as declared dependency aliases
    /// and their submodules.
    pub fn import_completion_targets(&self, from_module: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();

        // 1. Mounted virtual submodules on the unified `"notist"` package.
        if !self.notist_modules.is_empty() {
            let files: BTreeSet<&str> = self.notist_modules.keys().map(String::as_str).collect();
            for &rel in &files {
                let spec = format_submodule_specifier("notist", rel, "lib.not", &files);
                out.push((spec, format!("builtin module notist/{rel}")));
            }
        }

        // 2. Declared dependency aliases and their submodules.
        if let Some(from_pkg) = self.owning_package(from_module)
            && let Some(deps) = self.package_deps.get(from_pkg)
        {
            for (alias, (target_pkg, entry)) in deps {
                out.push((alias.clone(), format!("package {target_pkg}")));
                if let Some(pkg_files) = self.package_files.get(target_pkg) {
                    let norm_entry = normalize_path(entry).unwrap_or_else(|| entry.clone());
                    let file_set: BTreeSet<&str> = pkg_files.iter().map(String::as_str).collect();
                    for &rel in &file_set {
                        if rel == norm_entry {
                            continue;
                        }
                        let spec = format_submodule_specifier(alias, rel, &norm_entry, &file_set);
                        out.push((spec, format!("module {rel} in {target_pkg}")));
                    }
                }
            }
        }

        out
    }
}

fn strip_package_prefix<'a>(module_key: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = module_key.strip_prefix(prefix)?;
    if prefix.starts_with("path+") {
        rest.strip_prefix('#').or_else(|| rest.strip_prefix('/'))
    } else {
        rest.strip_prefix('/')
    }
}

fn format_submodule_specifier(
    pkg_prefix: &str,
    rel_path: &str,
    entry_rel: &str,
    all_files: &BTreeSet<&str>,
) -> String {
    if rel_path == entry_rel {
        return pkg_prefix.to_owned();
    }
    if let Some(dir) = rel_path.strip_suffix("/lib.not") {
        let sibling_file = format!("{dir}.not");
        if !all_files.contains(sibling_file.as_str()) {
            return format!("{pkg_prefix}/{dir}");
        }
    } else if let Some(stem) = rel_path.strip_suffix(".not") {
        let sibling_dir = format!("{stem}/lib.not");
        if !all_files.contains(sibling_dir.as_str()) {
            return format!("{pkg_prefix}/{stem}");
        }
    }
    format!("{pkg_prefix}/{rel_path}")
}

/// Pure in-memory result of loading a transitive package graph via [`PackageResolver`].
#[derive(Debug, Clone)]
pub struct LoadedPackageGraph {
    pub packages: BTreeMap<PackageId, Arc<Package>>,
    pub modules: Vec<(String, Arc<str>)>,
    pub context: PackageImportContext,
}

impl LoadedPackageGraph {
    /// Mount a virtual `.not` module under `"notist"` on this loaded graph.
    pub fn mount_notist_module(
        &mut self,
        rel_path: &str,
        source: impl Into<Arc<str>>,
    ) -> &mut Self {
        self.context.mount_notist_module(rel_path, source);
        self
    }

    /// Mount multiple virtual `(rel_path, source)` `.not` modules under `"notist"`.
    pub fn mount_notist_modules<P, S>(
        &mut self,
        modules: impl IntoIterator<Item = (P, S)>,
    ) -> &mut Self
    where
        P: AsRef<str>,
        S: Into<Arc<str>>,
    {
        self.context.mount_notist_modules(modules);
        self
    }

    /// Builder-style variant of [`Self::mount_notist_modules`].
    pub fn with_notist_modules<P, S>(mut self, modules: impl IntoIterator<Item = (P, S)>) -> Self
    where
        P: AsRef<str>,
        S: Into<Arc<str>>,
    {
        self.mount_notist_modules(modules);
        self
    }
}

/// Load a complete transitive package & module graph starting from `root_pkg` and
/// optional initial entry files using a pure [`PackageResolver`].
///
/// Enforces per-package dependency alias isolation, rejects reserved `"notist"`
/// third-party declarations, and detects package dependency cycles.
pub fn load_package_graph(
    resolver: &dyn PackageResolver,
    root_pkg: &PackageId,
    entry_files: &[&str],
) -> Result<LoadedPackageGraph, ResolveError> {
    load_package_graph_with_notist_modules::<&str, &str>(resolver, root_pkg, entry_files, [])
}

/// Same as [`load_package_graph`], also mounting virtual `.not` modules under `"notist"`.
pub fn load_package_graph_with_notist_modules<P, S>(
    resolver: &dyn PackageResolver,
    root_pkg: &PackageId,
    entry_files: &[&str],
    notist_modules: impl IntoIterator<Item = (P, S)>,
) -> Result<LoadedPackageGraph, ResolveError>
where
    P: AsRef<str>,
    S: Into<Arc<str>>,
{
    let mut packages: BTreeMap<PackageId, Arc<Package>> = BTreeMap::new();
    let mut context = PackageImportContext {
        default_package: Some(root_pkg.clone()),
        strict_packages: true,
        ..PackageImportContext::default()
    };
    context.mount_notist_modules(notist_modules);

    // 1. Package-level DFS for cycle detection & dependency map construction.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum VisitState {
        Visiting,
        Done,
    }
    let mut visit_state: BTreeMap<PackageId, VisitState> = BTreeMap::new();
    let mut stack: Vec<PackageId> = Vec::new();

    fn visit_package(
        pkg_id: &PackageId,
        is_root: bool,
        resolver: &dyn PackageResolver,
        packages: &mut BTreeMap<PackageId, Arc<Package>>,
        context: &mut PackageImportContext,
        visit_state: &mut BTreeMap<PackageId, VisitState>,
        stack: &mut Vec<PackageId>,
    ) -> Result<(), ResolveError> {
        if let Some(state) = visit_state.get(pkg_id) {
            match state {
                VisitState::Done => return Ok(()),
                VisitState::Visiting => {
                    let start = stack.iter().position(|id| id == pkg_id).unwrap_or(0);
                    let mut cycle: Vec<String> =
                        stack[start..].iter().map(|id| id.to_string()).collect();
                    cycle.push(pkg_id.to_string());
                    return Err(ResolveError::DependencyCycle { cycle });
                }
            }
        }
        if pkg_id.is_reserved_builtin() {
            return Err(ResolveError::InvalidPath {
                path: pkg_id.to_string(),
                reason: "the `notist` package name is reserved for the built-in package".to_owned(),
            });
        }
        visit_state.insert(pkg_id.clone(), VisitState::Visiting);
        stack.push(pkg_id.clone());

        let pkg = resolver.load_package(pkg_id)?;
        if pkg.manifest.name == "notist" || pkg.manifest.name.starts_with("notist/") {
            return Err(ResolveError::InvalidPath {
                path: pkg.manifest.name.clone(),
                reason: "the `notist` package name is reserved for the built-in package".to_owned(),
            });
        }
        context.package_prefixes.insert(
            pkg_id.clone(),
            if is_root {
                None
            } else {
                Some(pkg_id.as_str().to_owned())
            },
        );
        let not_files: BTreeSet<String> = pkg
            .files
            .list_files()
            .into_iter()
            .filter(|p| p.ends_with(".not"))
            .collect();
        context.package_files.insert(pkg_id.clone(), not_files);
        context
            .package_trees
            .insert(pkg_id.clone(), Arc::clone(&pkg.files));

        let mut deps_map = BTreeMap::new();
        for (alias, dep_id) in &pkg.manifest.dependencies {
            if alias == "notist" || alias.starts_with("notist/") {
                return Err(ResolveError::InvalidPath {
                    path: alias.clone(),
                    reason: "the `notist` dependency alias is reserved for the built-in package"
                        .to_owned(),
                });
            }
            visit_package(
                dep_id,
                false,
                resolver,
                packages,
                context,
                visit_state,
                stack,
            )?;
            let dep_pkg = &packages[dep_id];
            deps_map.insert(alias.clone(), (dep_id.clone(), dep_pkg.manifest.entry.clone()));
        }
        context.package_deps.insert(pkg_id.clone(), deps_map);
        packages.insert(pkg_id.clone(), pkg);

        stack.pop();
        visit_state.insert(pkg_id.clone(), VisitState::Done);
        Ok(())
    }

    visit_package(
        root_pkg,
        true,
        resolver,
        &mut packages,
        &mut context,
        &mut visit_state,
        &mut stack,
    )?;

    // 2. Module-level BFS following imports inside each package's FileTree.
    let mut loaded_modules: BTreeMap<String, Arc<str>> = BTreeMap::new();
    let mut queue: VecDeque<(PackageId, String)> = VecDeque::new();
    let mut queued: BTreeSet<(PackageId, String)> = BTreeSet::new();

    for &entry in entry_files {
        let norm = normalize_path(entry).ok_or_else(|| ResolveError::InvalidPath {
            path: entry.to_owned(),
            reason: "invalid entry path".to_owned(),
        })?;
        if queued.insert((root_pkg.clone(), norm.clone())) {
            queue.push_back((root_pkg.clone(), norm));
        }
    }

    while let Some((pkg_id, rel_path)) = queue.pop_front() {
        let Some(pkg) = packages.get(&pkg_id) else {
            continue;
        };
        let src = pkg.files.read_str(&rel_path)?;
        let mod_key = context.register_package_module(&pkg_id, &rel_path)?;
        loaded_modules.insert(mod_key.clone(), Arc::clone(&src));

        let parsed = parse_file(&mod_key, &src);
        for decl in &parsed.program.root.declarations {
            let Decl::Import(import) = decl else {
                continue;
            };
            if import.path.starts_with("./") || import.path.starts_with("../") {
                if let Ok(target_rel) = resolve_import_path(&rel_path, &import.path)
                    && pkg.files.exists(&target_rel)
                    && queued.insert((pkg_id.clone(), target_rel.clone()))
                {
                    queue.push_back((pkg_id.clone(), target_rel));
                }
            } else {
                let (head, _) = match import.path.split_once('/') {
                    Some((h, r)) => (h, Some(r)),
                    None => (import.path.as_str(), None),
                };
                if head == "notist" {
                    // Built-in virtual modules are mounted on `context.notist_modules`.
                    continue;
                }
                if let Ok(resolved) = resolver.resolve(&pkg_id, &import.path)
                    && packages
                        .get(&resolved.package)
                        .is_some_and(|p| p.files.exists(&resolved.rel_path))
                    && queued.insert((resolved.package.clone(), resolved.rel_path.clone()))
                {
                    queue.push_back((resolved.package, resolved.rel_path));
                }
            }
        }
    }

    Ok(LoadedPackageGraph {
        packages,
        modules: loaded_modules.into_iter().collect(),
        context,
    })
}
