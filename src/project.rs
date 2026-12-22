//! Unified immutable [`ProjectContext`] snapshot shared across `notist check`,
//! `notist html`, `notist ssg build`, and `notist lsp`.
//!
//! Guarantees that all four entry points agree 100% on:
//! - Canonical project identity ([`ProjectKey`]) and logical root (`R1`: nearest
//!   ancestor `Notist.toml` declaring `[package]`, else the file's directory for
//!   standalone files).
//! - Single-pass `Notist.toml` parsing per snapshot via [`ManifestCache`].
//! - Resolved package graph, read-only [`notist_core::FileTree`]s, module
//!   origins, and component inventory.
//! - Structured `[[extensions]]` replacement rules and all local endpoint seeds (`R5`).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::engine::{Engine, ReplacementEndpoint, ResolvedReplacement, to_virtual_path};
use crate::manifest::{
    Manifest, ManifestCache, WorkspaceDiscovery, locate_owning_package_manifest,
};
use crate::packages::{
    ResolveMode, ResolvedPackageEnv, resolve_manifest_packages_cached,
};
use crate::resources::normalize;
use notist_core::ReplacementSpec;

/// Canonical identity of a Notist project boundary (`R1` / `L1`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProjectKey {
    /// Owned by a `Notist.toml` declaring `[package]` (canonical manifest path).
    Manifest(PathBuf),
    /// Standalone file(s) with no owning `[package]` manifest (canonical directory path).
    Standalone(PathBuf),
}

impl ProjectKey {
    /// Logical root directory for this project key (`R1`).
    pub fn logical_root(&self) -> &Path {
        match self {
            Self::Manifest(manifest_path) => manifest_path.parent().unwrap_or(Path::new(".")),
            Self::Standalone(dir) => dir.as_path(),
        }
    }

    pub fn manifest_path(&self) -> Option<&Path> {
        match self {
            Self::Manifest(p) => Some(p.as_path()),
            Self::Standalone(_) => None,
        }
    }
}

/// Immutable resolved project snapshot consumed by CLI `check`, `html`,
/// `notist-ssg`, and `notist lsp`.
#[derive(Debug, Clone)]
pub struct ProjectContext {
    pub key: ProjectKey,
    /// Canonical logical root (`R1`): owning `[package]` manifest directory, or
    /// the standalone file's directory.
    pub logical_root: PathBuf,
    /// Owning `Notist.toml` path if this project has a `[package]` manifest.
    pub manifest_path: Option<PathBuf>,
    /// Parsed `Notist.toml` (parsed at most once per snapshot).
    pub manifest: Option<Arc<Manifest>>,
    /// Workspace root directory (equals `logical_root` for standalone or
    /// non-workspace packages).
    pub workspace_root: PathBuf,
    /// Resolved package graph, dependency modules, file trees, and components.
    pub packages: Option<Arc<ResolvedPackageEnv>>,
    /// All structured `[[extensions]]` replacement rules (`R5`).
    pub replacements: Vec<ResolvedReplacement>,
    /// Non-fatal per-rule extension diagnostics (populated in `ResolveMode::CacheOnly`).
    pub extension_errors: Vec<String>,
}

fn canonical_or_norm(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            normalize(path)
        } else {
            std::env::current_dir()
                .map(|cwd| normalize(&cwd.join(path)))
                .unwrap_or_else(|_| normalize(path))
        }
    })
}

impl ProjectContext {
    /// Determine the canonical [`ProjectKey`] owning `path` without resolving
    /// dependencies.
    ///
    /// - When `config` is `Some(cfg)`: uses that manifest if it declares
    ///   `[package]`, otherwise falls back to `Standalone(dir)`.
    /// - When `config` is `None`: walks ancestors of `path` for the nearest
    ///   `Notist.toml` declaring `[package]`.
    pub fn resolve_key_for_path(
        path: &Path,
        config: Option<&Path>,
        cache: &mut ManifestCache,
    ) -> Result<ProjectKey, String> {
        if let Some((canon_manifest, _)) = locate_owning_package_manifest(path, config, cache)? {
            return Ok(ProjectKey::Manifest(canon_manifest));
        }
        let abs = canonical_or_norm(path);
        let dir = if abs.is_dir() {
            abs
        } else {
            abs.parent().unwrap_or(abs.as_path()).to_path_buf()
        };
        Ok(ProjectKey::Standalone(dir))
    }

    /// Resolve a complete [`ProjectContext`] snapshot for `path` (or explicit
    /// `config`), parsing each `Notist.toml` at most once.
    pub fn resolve_for_path(
        path: &Path,
        config: Option<&Path>,
        mode: ResolveMode,
    ) -> Result<Self, String> {
        let mut cache = ManifestCache::new();
        Self::resolve_for_path_with_cache(path, config, mode, None, &mut cache)
    }

    /// Resolve a complete [`ProjectContext`] snapshot for `path`, reusing an
    /// existing [`ManifestCache`] across multi-project scans (e.g. `notist check <dir>`
    /// or multi-member LSP sessions).
    pub fn resolve_for_path_with_cache(
        path: &Path,
        config: Option<&Path>,
        mode: ResolveMode,
        cache_override: Option<&Path>,
        manifest_cache: &mut ManifestCache,
    ) -> Result<Self, String> {
        if let Some((canon_manifest, manifest)) =
            locate_owning_package_manifest(path, config, manifest_cache)?
        {
            return Self::from_manifest(
                canon_manifest,
                manifest,
                mode,
                cache_override,
                None,
                manifest_cache,
            );
        }
        let abs = canonical_or_norm(path);
        let logical_root = if abs.is_dir() {
            abs
        } else {
            abs.parent().unwrap_or(abs.as_path()).to_path_buf()
        };
        Ok(Self {
            key: ProjectKey::Standalone(logical_root.clone()),
            logical_root: logical_root.clone(),
            manifest_path: None,
            manifest: None,
            workspace_root: logical_root,
            packages: None,
            replacements: Vec::new(),
            extension_errors: Vec::new(),
        })
    }

    /// Resolve a [`ProjectContext`] from an already-located `[package]` manifest
    /// and optional pre-computed [`WorkspaceDiscovery`] (used by `notist-ssg`).
    pub fn from_manifest(
        canon_manifest: PathBuf,
        manifest: Arc<Manifest>,
        mode: ResolveMode,
        cache_override: Option<&Path>,
        ws_discovery: Option<&WorkspaceDiscovery>,
        manifest_cache: &mut ManifestCache,
    ) -> Result<Self, String> {
        let env = resolve_manifest_packages_cached(
            &canon_manifest,
            mode,
            cache_override,
            None,
            ws_discovery,
            manifest_cache,
        )?;
        let (replacements, extension_errors) = if mode == ResolveMode::CacheOnly {
            env.resolve_structured_extensions_lenient(&canon_manifest, &manifest)
        } else {
            (
                env.resolve_structured_extensions(&canon_manifest, &manifest)?,
                Vec::new(),
            )
        };
        let logical_root = env.root_dir.clone();
        let workspace_root = env.workspace_root.clone();
        Ok(Self {
            key: ProjectKey::Manifest(canon_manifest.clone()),
            logical_root,
            manifest_path: Some(canon_manifest),
            manifest: Some(manifest),
            workspace_root,
            packages: Some(Arc::new(env)),
            replacements,
            extension_errors,
        })
    }

    /// Resolve a [`ProjectContext`] directly from a [`ProjectKey`].
    pub fn resolve_key(
        key: &ProjectKey,
        mode: ResolveMode,
        cache_override: Option<&Path>,
        manifest_cache: &mut ManifestCache,
    ) -> Result<Self, String> {
        match key {
            ProjectKey::Manifest(manifest_path) => {
                let (canon, manifest) = manifest_cache.read(manifest_path)?;
                Self::from_manifest(canon, manifest, mode, cache_override, None, manifest_cache)
            }
            ProjectKey::Standalone(dir) => {
                let logical_root = canonical_or_norm(dir);
                Ok(Self {
                    key: ProjectKey::Standalone(logical_root.clone()),
                    logical_root: logical_root.clone(),
                    manifest_path: None,
                    manifest: None,
                    workspace_root: logical_root,
                    packages: None,
                    replacements: Vec::new(),
                    extension_errors: Vec::new(),
                })
            }
        }
    }

    /// Apply this project snapshot's logical root, package environment, and
    /// structured replacement rules to an [`Engine`].
    pub fn configure_engine(&self, mut engine: Engine) -> Engine {
        engine = engine.with_logical_root(&self.logical_root);
        if let Some(pkg_env) = &self.packages {
            engine = engine.with_resolved_packages(pkg_env);
        }
        if !self.replacements.is_empty() {
            engine = engine.with_resolved_replacements(self.replacements.clone());
        }
        engine
    }

    /// Return all local `.not` file paths referenced by `[[extensions]]`
    /// replacement endpoints (`R5`) so callers seed them into compilation graphs.
    pub fn local_replacement_seeds(&self) -> Vec<PathBuf> {
        let mut seeds = Vec::new();
        for rule in &self.replacements {
            for p in rule.local_files() {
                seeds.push(canonical_or_norm(p));
            }
        }
        seeds
    }

    /// Lower structured [`ResolvedReplacement`] rules into [`ReplacementSpec`]s
    /// using `fs_to_vkey` (with fallback relative to `self.logical_root`).
    pub fn replacement_specs(&self, fs_to_vkey: &HashMap<PathBuf, String>) -> Vec<ReplacementSpec> {
        self.replacements
            .iter()
            .map(|rule| {
                let map_ep = |ep: &ReplacementEndpoint| -> String {
                    match ep {
                        ReplacementEndpoint::BuiltinNotist => "notist".into(),
                        ReplacementEndpoint::LocalFile(p) => {
                            let norm = canonical_or_norm(p);
                            fs_to_vkey
                                .get(&norm)
                                .cloned()
                                .unwrap_or_else(|| to_virtual_path(&self.logical_root, &norm))
                        }
                        ReplacementEndpoint::PackageModule(k) => k.clone(),
                    }
                };
                ReplacementSpec {
                    from_module: map_ep(&rule.from),
                    from_name: rule.from_name.clone(),
                    to_module: map_ep(&rule.to),
                    to_name: rule.to_name.clone(),
                }
            })
            .collect()
    }

    /// Map canonical filesystem paths of dependency package `.not` modules to
    /// their canonical module keys (`path+...#...` or `git+...`).
    pub fn dep_fs_to_module_key(&self) -> BTreeMap<PathBuf, String> {
        let mut map = BTreeMap::new();
        if let Some(pkg_env) = &self.packages {
            for dep_mod in &pkg_env.dep_modules {
                map.insert(canonical_or_norm(&dep_mod.fs_path), dep_mod.module_key.clone());
            }
        }
        map
    }
}
