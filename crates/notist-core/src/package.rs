//! Pure in-memory package identity, virtual file trees, resolver trait, and
//! embedded `notist/*` virtual protocol packages (`notist/ssg`, `notist/book`).
//!
//! `notist-core` performs zero filesystem IO and zero network calls; native
//! hosts populate [`Package`]s and [`PackageResolver`]s and inject them here.

use crate::ast::Decl;
use crate::check::TypeError;
use crate::data::TypeId;
use crate::module::{normalize_path, resolve_import_path};
use crate::parser::parse_file;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::sync::{Arc, OnceLock};

const BUILTIN_SSG_LIB: &str = include_str!("../builtins/ssg/lib.not");
const BUILTIN_BOOK_LIB: &str = include_str!("../builtins/book/lib.not");

/// Canonical global identity of a Notist package, decoupled from any local
/// alias in `[dependencies]`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PackageId(Arc<str>);

impl PackageId {
    pub fn new(raw: impl Into<Arc<str>>) -> Self {
        Self(raw.into())
    }

    pub fn notist() -> Self {
        Self(Arc::from("notist"))
    }

    pub fn builtin(name: &str) -> Self {
        Self(Arc::from(format!("notist/{name}")))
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

    pub fn is_builtin(&self) -> bool {
        self.0.as_ref() == "notist" || self.0.starts_with("notist/")
    }

    /// Canonical module path for `rel_path` inside this package
    /// (e.g. `notist/book/lib.not`, `git+https://...#pele/lib.not`).
    pub fn module_path(&self, rel_path: &str) -> String {
        let norm = normalize_path(rel_path).unwrap_or_else(|| rel_path.to_owned());
        format!("{}/{norm}", self.0)
    }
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

impl fmt::Debug for Package {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Package")
            .field("id", &self.id)
            .field("manifest", &self.manifest)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedImport {
    pub package: PackageId,
    pub rel_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    UnknownPackage { from: PackageId, alias: String },
    MissingEntry { package: PackageId, path: String },
    InvalidPath { path: String, reason: String },
    NotCached { package: String, message: String },
    DependencyCycle { cycle: Vec<String> },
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

/// Embedded official protocol package (`notist/ssg`, `notist/book`).
#[derive(Debug, Clone)]
pub struct BuiltinPackageInfo {
    pub id: PackageId,
    pub name: &'static str,
    pub entry: &'static str,
    pub module_path: &'static str,
    pub source: &'static str,
}

/// All embedded virtual protocol packages (`notist/ssg`, `notist/book`).
pub fn builtin_packages() -> &'static [BuiltinPackageInfo] {
    static BUILTINS: OnceLock<Vec<BuiltinPackageInfo>> = OnceLock::new();
    BUILTINS.get_or_init(|| {
        vec![
            BuiltinPackageInfo {
                id: PackageId::builtin("ssg"),
                name: "ssg",
                entry: "lib.not",
                module_path: "notist/ssg/lib.not",
                source: BUILTIN_SSG_LIB,
            },
            BuiltinPackageInfo {
                id: PackageId::builtin("book"),
                name: "book",
                entry: "lib.not",
                module_path: "notist/book/lib.not",
                source: BUILTIN_BOOK_LIB,
            },
        ]
    })
}

/// Resolve a `notist/*` specifier (e.g. `"notist/ssg"`, `"notist/book"`,
/// or `"notist/ssg/lib.not"`) to a [`BuiltinPackageInfo`].
pub fn builtin_package(specifier: &str) -> Option<&'static BuiltinPackageInfo> {
    let builtins = builtin_packages();
    builtins
        .iter()
        .find(|pkg| pkg.id.as_str() == specifier || pkg.module_path == specifier)
}

/// Return the embedded `.not` source for a builtin module path (e.g. `"notist/ssg/lib.not"`).
pub fn builtin_package_source(module_path: &str) -> Option<&'static str> {
    builtin_packages()
        .iter()
        .find(|pkg| pkg.module_path == module_path)
        .map(|pkg| pkg.source)
}

/// Return the builtin [`Package`] wrapper for a builtin [`PackageId`].
pub fn load_builtin_package(id: &PackageId) -> Option<Package> {
    let info = builtin_packages().iter().find(|p| &p.id == id)?;
    let mut files = MemoryFileTree::new();
    files.insert(info.entry, info.source.as_bytes());
    Some(Package {
        id: info.id.clone(),
        manifest: PackageManifest {
            name: info.name.to_owned(),
            version: None,
            entry: info.entry.to_owned(),
            dependencies: BTreeMap::new(),
            components: Vec::new(),
        },
        files: Arc::new(files),
    })
}

/// Canonical `TypeId` for `notist/ssg`'s `Page` struct (`notist/ssg/lib.not::Page`).
pub fn ssg_page_type_id() -> TypeId {
    TypeId::new("notist/ssg/lib.not", "Page")
}

/// Canonical `TypeId` for `notist/book`'s `Collapsed` struct (`notist/book/lib.not::Collapsed`).
pub fn book_collapsed_type_id() -> TypeId {
    TypeId::new("notist/book/lib.not", "Collapsed")
}

/// Resolve a `notist/*` import specifier.
pub fn resolve_builtin_specifier(specifier: &str) -> Result<String, TypeError> {
    if let Some(pkg) = builtin_package(specifier) {
        Ok(pkg.module_path.to_owned())
    } else {
        Err(TypeError::MissingModule(specifier.to_owned()))
    }
}

/// Normalize a Git repository URL so equivalent URLs (`.git` suffix, trailing `/`,
/// uppercase scheme/host) yield the same canonical string and `PackageId`.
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
        let norm_auth = if let Some((user, host)) = authority.split_once('@') {
            format!("{user}@{}", host.to_ascii_lowercase())
        } else {
            authority.to_ascii_lowercase()
        };
        format!("{scheme}://{norm_auth}{path}")
    } else if let Some((left, path)) = stripped.split_once(':') {
        if !left.contains('/') {
            let norm_left = if let Some((user, host)) = left.split_once('@') {
                format!("{user}@{}", host.to_ascii_lowercase())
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

/// Check if `path` is already a canonical package module key (`notist/<pkg>/...`,
/// `git+...`, or `path+...`) whose prefix must not be mangled by `normalize_path`.
pub fn is_canonical_package_module(path: &str) -> bool {
    path.starts_with("git+")
        || path.starts_with("path+")
        || builtin_packages().iter().any(|p| p.module_path == path)
}

/// Pure in-memory package-aware import resolution context stored inside
/// [`crate::CheckedProject`], [`crate::ide::WorkspaceAnalysis`], and
/// [`crate::ide::SharedIdeModules`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackageImportContext {
    /// Owning package for each module key in the graph.
    pub module_packages: BTreeMap<String, PackageId>,
    /// Prefix for module keys inside each package (`None` = root project relative keys;
    /// `Some(pkg_id)` = `<pkg_id>/<rel_path>`).
    pub package_prefixes: BTreeMap<PackageId, Option<String>>,
    /// Per-package dependency alias table: `from_pkg -> (alias -> (target_pkg, target_entry))`.
    pub package_deps: BTreeMap<PackageId, BTreeMap<String, (PackageId, String)>>,
    /// Default package for standalone documents evaluated against this context.
    pub default_package: Option<PackageId>,
    /// When `true`, bare specifiers without `./` or `../` are strictly treated as
    /// package specifiers (no fallback to relative sibling files).
    pub strict_packages: bool,
    /// Explicit per-`(from_pkg, alias)` resolution errors (e.g. uncached git dep or cycle).
    pub explicit_errors: BTreeMap<(PackageId, String), String>,
}

impl PackageImportContext {
    pub fn is_empty(&self) -> bool {
        self.module_packages.is_empty()
            && self.package_deps.is_empty()
            && self.default_package.is_none()
            && !self.strict_packages
            && self.explicit_errors.is_empty()
    }

    pub fn module_key(&self, pkg: &PackageId, rel_path: &str) -> String {
        let norm = normalize_path(rel_path).unwrap_or_else(|| rel_path.to_owned());
        match self.package_prefixes.get(pkg) {
            Some(Some(prefix)) => format!("{prefix}/{norm}"),
            Some(None) => norm,
            None => pkg.module_path(&norm),
        }
    }

    pub fn owning_package(&self, module_key: &str) -> Option<&PackageId> {
        self.module_packages
            .get(module_key)
            .or(self.default_package.as_ref())
    }

    /// Resolve `specifier` imported from `from_module`.
    pub fn resolve_import(&self, from_module: &str, specifier: &str) -> Result<String, TypeError> {
        if specifier.is_empty() || specifier.starts_with('/') || specifier.contains('\\') {
            return Err(TypeError::InvalidImportPath(specifier.to_owned()));
        }

        // 1. Intra-package / relative path (`./` or `../`)
        if specifier.starts_with("./") || specifier.starts_with("../") {
            if let Some(pkg) = self.owning_package(from_module)
                && let Some(Some(prefix)) = self.package_prefixes.get(pkg)
            {
                let rel = from_module
                    .strip_prefix(prefix.as_str())
                    .and_then(|s| s.strip_prefix('/'))
                    .unwrap_or(from_module);
                let target_rel = resolve_import_path(rel, specifier)?;
                return Ok(format!("{prefix}/{target_rel}"));
            }
            return resolve_import_path(from_module, specifier);
        }

        // 2. Builtin reserved namespace (`notist/*`)
        if specifier == "notist" || specifier.starts_with("notist/") {
            return resolve_builtin_specifier(specifier);
        }

        // 3. Bare package specifier (`<alias>` or `<alias>/<rel_path>`)
        let (alias, sub_rel) = match specifier.split_once('/') {
            Some((a, rest)) => (a, Some(rest)),
            None => (specifier, None),
        };
        if alias.is_empty() {
            return Err(TypeError::InvalidImportPath(specifier.to_owned()));
        }

        if let Some(from_pkg) = self.owning_package(from_module) {
            if let Some(msg) = self.explicit_errors.get(&(from_pkg.clone(), alias.to_owned())) {
                return Err(TypeError::PackageResolve(msg.clone()));
            }
            if let Some(deps) = self.package_deps.get(from_pkg)
                && let Some((target_pkg, target_entry)) = deps.get(alias)
            {
                let rel = match sub_rel {
                    Some(sub) => normalize_path(sub)
                        .ok_or_else(|| TypeError::InvalidImportPath(specifier.to_owned()))?,
                    None => target_entry.clone(),
                };
                return Ok(self.module_key(target_pkg, &rel));
            }
            if self.strict_packages {
                return Err(TypeError::MissingModule(specifier.to_owned()));
            }
        } else if self.strict_packages {
            return Err(TypeError::MissingModule(specifier.to_owned()));
        }

        // 4. Legacy unpackaged fallback (`check_project(&[("ui.not", ...)])` without Notist.toml)
        resolve_import_path(from_module, specifier)
    }

    /// Dependency aliases visible to `from_module` (used for LSP `#import "..."` completion).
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
}

/// Pure in-memory result of loading a transitive package graph via [`PackageResolver`].
#[derive(Debug, Clone)]
pub struct LoadedPackageGraph {
    pub packages: BTreeMap<PackageId, Arc<Package>>,
    pub modules: Vec<(String, Arc<str>)>,
    pub context: PackageImportContext,
}

/// Load a complete transitive package & module graph starting from `root_pkg` and
/// optional initial `(package_id, rel_path)` entry files using a pure [`PackageResolver`].
///
/// Enforces per-package dependency alias isolation and detects package dependency cycles.
pub fn load_package_graph(
    resolver: &dyn PackageResolver,
    root_pkg: &PackageId,
    entry_files: &[&str],
) -> Result<LoadedPackageGraph, ResolveError> {
    let mut packages: BTreeMap<PackageId, Arc<Package>> = BTreeMap::new();
    let mut context = PackageImportContext {
        default_package: Some(root_pkg.clone()),
        strict_packages: true,
        ..PackageImportContext::default()
    };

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
        if pkg_id.is_builtin() {
            return Err(ResolveError::InvalidPath {
                path: pkg_id.to_string(),
                reason: "the `notist/*` namespace is reserved for built-in virtual packages"
                    .to_owned(),
            });
        }
        visit_state.insert(pkg_id.clone(), VisitState::Visiting);
        stack.push(pkg_id.clone());

        let pkg = resolver.load_package(pkg_id)?;
        context.package_prefixes.insert(
            pkg_id.clone(),
            if is_root {
                None
            } else {
                Some(pkg_id.as_str().to_owned())
            },
        );

        let mut deps_map = BTreeMap::new();
        for (alias, dep_id) in &pkg.manifest.dependencies {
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
        let mod_key = context.module_key(&pkg_id, &rel_path);
        context.module_packages.insert(mod_key.clone(), pkg_id.clone());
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
            } else if import.path == "notist" || import.path.starts_with("notist/") {
                // Builtin virtual packages are injected automatically by notist-core.
                continue;
            } else if let Ok(resolved) = resolver.resolve(&pkg_id, &import.path) {
                if packages.contains_key(&resolved.package)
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
