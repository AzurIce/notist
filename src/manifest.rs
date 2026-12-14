//! Unified `Notist.toml` manifest parser and workspace discovery shared across
//! `notist`, `notist-cli`, and `notist-ssg`.

use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::resources::normalize;

pub const MANIFEST_FILE: &str = "Notist.toml";
pub const DEFAULT_WORKSPACE_OUTPUT: &str = "notist-output";

fn default_entry() -> String {
    "lib.not".to_owned()
}

fn default_output() -> PathBuf {
    DEFAULT_WORKSPACE_OUTPUT.into()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub package: Option<PackageSection>,
    pub workspace: Option<WorkspaceSection>,
    #[serde(default)]
    pub dependencies: BTreeMap<String, DependencySpec>,
    #[serde(default, rename = "component")]
    pub components: Vec<ComponentSpec>,
    pub site: Option<toml::Table>,
    #[serde(default)]
    pub extensions: Vec<ExtensionSpec>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageSection {
    pub name: String,
    pub version: Option<String>,
    #[serde(default = "default_entry")]
    pub entry: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceSection {
    pub members: Vec<String>,
    #[serde(default = "default_output")]
    pub output: PathBuf,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DependencySpec {
    pub path: Option<String>,
    pub git: Option<String>,
    pub tag: Option<String>,
    pub branch: Option<String>,
    pub rev: Option<String>,
    pub package: Option<String>,
    pub subdir: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ComponentSpec {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ExtensionSpec {
    pub kind: String,
    #[serde(default)]
    pub imports: BTreeMap<String, String>,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitRefSpec {
    Tag(String),
    Branch(String),
    Rev(String),
    Default,
}

impl DependencySpec {
    pub fn git_ref(&self) -> GitRefSpec {
        if let Some(tag) = &self.tag {
            GitRefSpec::Tag(tag.clone())
        } else if let Some(branch) = &self.branch {
            GitRefSpec::Branch(branch.clone())
        } else if let Some(rev) = &self.rev {
            GitRefSpec::Rev(rev.clone())
        } else {
            GitRefSpec::Default
        }
    }
}

pub fn is_valid_package_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn is_reserved_package_name(name: &str) -> bool {
    name == "notist" || name.starts_with("notist/")
}

pub fn parse_manifest(source: &str, label: &Path) -> Result<Manifest, String> {
    let value: toml::Value =
        toml::from_str(source).map_err(|e| format!("{}: {e}", label.display()))?;
    if ["project", "book", "ssg"]
        .iter()
        .any(|key| value.get(key).is_some())
        || value.get("site").is_some_and(toml::Value::is_array)
    {
        return Err(format!(
            "{}: use [package] and optional [site]; project and publication target arrays are not supported",
            label.display()
        ));
    }
    let manifest: Manifest = value
        .try_into()
        .map_err(|e: toml::de::Error| format!("{}: {e}", label.display()))?;

    if manifest.package.is_none()
        && (manifest.site.is_some()
            || !manifest.extensions.is_empty()
            || !manifest.dependencies.is_empty()
            || !manifest.components.is_empty())
    {
        return Err(
            "[site], [dependencies], [[component]] and document extensions require [package]".into(),
        );
    }
    if manifest.package.is_none() && manifest.workspace.is_none() {
        return Err("manifest requires [package] or [workspace]".into());
    }
    if let Some(package) = &manifest.package {
        if !is_valid_package_name(&package.name) {
            return Err("invalid package name: use ASCII letters, digits, '-' or '_'".into());
        }
        if is_reserved_package_name(&package.name) {
            return Err(format!(
                "{}: package name `{}` is reserved",
                label.display(),
                package.name
            ));
        }
        if notist_core::normalize_path(&package.entry).is_none() {
            return Err(format!(
                "{}: invalid package entry `{}`",
                label.display(),
                package.entry
            ));
        }
    }
    if manifest
        .workspace
        .as_ref()
        .is_some_and(|w| w.output.as_os_str().is_empty())
    {
        return Err("workspace output must not be empty".into());
    }

    for (alias, dep) in &manifest.dependencies {
        if !is_valid_package_name(alias) {
            return Err(format!(
                "{}: invalid dependency alias `{alias}`: use ASCII letters, digits, '-' or '_'",
                label.display()
            ));
        }
        if is_reserved_package_name(alias) {
            return Err(format!(
                "{}: dependency alias `{alias}` is reserved",
                label.display()
            ));
        }
        match (&dep.path, &dep.git) {
            (Some(path), None) => {
                if path.is_empty() {
                    return Err(format!(
                        "{}: dependency `{alias}` has empty `path`",
                        label.display()
                    ));
                }
                if dep.tag.is_some()
                    || dep.branch.is_some()
                    || dep.rev.is_some()
                    || dep.subdir.is_some()
                    || dep.package.is_some()
                {
                    return Err(format!(
                        "{}: path dependency `{alias}` cannot specify git options (tag/branch/rev/subdir/package)",
                        label.display()
                    ));
                }
            }
            (None, Some(git)) => {
                if git.is_empty() {
                    return Err(format!(
                        "{}: dependency `{alias}` has empty `git` URL",
                        label.display()
                    ));
                }
                let ref_count = usize::from(dep.tag.is_some())
                    + usize::from(dep.branch.is_some())
                    + usize::from(dep.rev.is_some());
                if ref_count > 1 {
                    return Err(format!(
                        "{}: git dependency `{alias}` may specify at most one of `tag`, `branch`, or `rev`",
                        label.display()
                    ));
                }
                for (field, val) in [
                    ("tag", &dep.tag),
                    ("branch", &dep.branch),
                    ("rev", &dep.rev),
                ] {
                    if val.as_deref().is_some_and(str::is_empty) {
                        return Err(format!(
                            "{}: git dependency `{alias}` `{field}` must not be empty",
                            label.display()
                        ));
                    }
                }
                if let Some(pkg) = &dep.package {
                    if !is_valid_package_name(pkg) || is_reserved_package_name(pkg) {
                        return Err(format!(
                            "{}: dependency `{alias}` has invalid target `package` name `{pkg}`",
                            label.display()
                        ));
                    }
                }
                if let Some(subdir) = &dep.subdir
                    && notist_core::normalize_path(subdir).is_none()
                {
                    return Err(format!(
                        "{}: dependency `{alias}` has invalid `subdir` `{subdir}`",
                        label.display()
                    ));
                }
            }
            (Some(_), Some(_)) => {
                return Err(format!(
                    "{}: dependency `{alias}` cannot specify both `path` and `git`",
                    label.display()
                ));
            }
            (None, None) => {
                return Err(format!(
                    "{}: dependency `{alias}` must specify either `path` or `git`",
                    label.display()
                ));
            }
        }
    }

    let mut comp_names = BTreeSet::new();
    for comp in &manifest.components {
        if comp.name.is_empty() || comp.name.contains(['/', '\\']) {
            return Err(format!(
                "{}: invalid [[component]] name `{}`",
                label.display(),
                comp.name
            ));
        }
        if notist_core::normalize_path(&comp.path).is_none() {
            return Err(format!(
                "{}: component `{}` has invalid path `{}`",
                label.display(),
                comp.name,
                comp.path
            ));
        }
        if !comp_names.insert(comp.name.as_str()) {
            return Err(format!(
                "{}: duplicate [[component]] entry for `{}`",
                label.display(),
                comp.name
            ));
        }
    }

    Ok(manifest)
}

pub fn read_manifest(path: &Path) -> Result<Manifest, String> {
    let source = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse_manifest(&source, path)
}

/// Snapshot-scoped manifest cache guaranteeing each `Notist.toml` is read and
/// parsed at most once across project discovery, workspace expansion, and
/// dependency resolution.
#[derive(Debug, Default, Clone)]
pub struct ManifestCache {
    entries: BTreeMap<PathBuf, Arc<Manifest>>,
}

impl ManifestCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn read(&mut self, path: &Path) -> Result<(PathBuf, Arc<Manifest>), String> {
        let canon = std::fs::canonicalize(path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if let Some(cached) = self.entries.get(&canon) {
            return Ok((canon, Arc::clone(cached)));
        }
        let manifest = Arc::new(read_manifest(&canon)?);
        self.entries.insert(canon.clone(), Arc::clone(&manifest));
        Ok((canon, manifest))
    }

    pub fn get(&self, canonical_path: &Path) -> Option<Arc<Manifest>> {
        self.entries.get(canonical_path).cloned()
    }
}

/// Locate the nearest `Notist.toml` for `start` (or validate explicit `config`).
pub fn locate_manifest(start: &Path, config: Option<&Path>) -> Result<Option<PathBuf>, String> {
    match config {
        Some(path) => std::fs::canonicalize(path)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display())),
        None => {
            let abs = std::fs::canonicalize(start).unwrap_or_else(|_| {
                if start.is_absolute() {
                    start.to_path_buf()
                } else {
                    std::env::current_dir().unwrap_or_default().join(start)
                }
            });
            let dir = if abs.is_dir() {
                abs.as_path()
            } else {
                abs.parent().unwrap_or(Path::new("."))
            };
            Ok(dir
                .ancestors()
                .map(|d| d.join(MANIFEST_FILE))
                .find(|p| p.is_file()))
        }
    }
}

/// Locate the nearest ancestor `Notist.toml` declaring `[package]` that owns
/// `start` (`R1`).
///
/// - When `config` is `Some(path)`, canonicalizes and parses that manifest once.
///   If it declares `[package]`, returns `Ok(Some((canon_path, manifest)))`.
/// - When `config` is `None`, walks ancestors from `start`'s directory looking
///   for the nearest `Notist.toml`:
///   - If it declares `[package]`, that manifest owns `start`.
///   - If it is a virtual `[workspace]` root without `[package]`, `start` is
///     standalone (no owning package manifest), returning `Ok(None)`.
pub fn locate_owning_package_manifest(
    start: &Path,
    config: Option<&Path>,
    cache: &mut ManifestCache,
) -> Result<Option<(PathBuf, Arc<Manifest>)>, String> {
    let Some(manifest_path) = locate_manifest(start, config)? else {
        return Ok(None);
    };
    let (canon, manifest) = cache.read(&manifest_path)?;
    if manifest.package.is_some() {
        Ok(Some((canon, manifest)))
    } else if config.is_some() {
        // Explicit `--config` pointing at a virtual workspace root has no `[package]`.
        Ok(None)
    } else {
        // Nearest `Notist.toml` is a virtual `[workspace]` root without `[package]`:
        // files directly under it (outside any member package) are standalone.
        Ok(None)
    }
}

/// Find the owning `[workspace]` `Notist.toml` for `manifest`, if any.
pub fn workspace_manifest_for(manifest: &Path, local: &Manifest) -> Option<PathBuf> {
    let mut cache = ManifestCache::new();
    workspace_manifest_for_cached(manifest, local, &mut cache)
}

pub fn workspace_manifest_for_cached(
    manifest: &Path,
    local: &Manifest,
    cache: &mut ManifestCache,
) -> Option<PathBuf> {
    if local.workspace.is_some() {
        return Some(manifest.to_path_buf());
    }
    manifest
        .parent()?
        .ancestors()
        .skip(1)
        .find_map(|directory| {
            let path = directory.join(MANIFEST_FILE);
            if !path.is_file() {
                return None;
            }
            if let Ok((canon, parsed)) = cache.read(&path) {
                return parsed.workspace.as_ref().map(|_| canon);
            }
            // If an ancestor `Notist.toml` declares `[workspace]` but has a
            // validation error (e.g. `output = ""`), still return it so
            // `discover_workspace_with_cache` surfaces the real workspace error!
            let text = std::fs::read_to_string(&path).ok()?;
            let value: toml::Value = toml::from_str(&text).ok()?;
            value
                .get("workspace")
                .map(|_| std::fs::canonicalize(&path).unwrap_or(path))
        })
}

fn has_glob_meta(pattern: &str) -> bool {
    pattern.contains(['*', '?', '[', '{'])
}

fn collect_manifest_dirs(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || matches!(name, "target" | "node_modules" | "notist-output") {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let manifest_path = path.join(MANIFEST_FILE);
        if manifest_path.is_file()
            && let Ok(rel) = path.strip_prefix(root)
        {
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            if !rel_str.is_empty() {
                out.push((rel_str, manifest_path));
            }
        }
        collect_manifest_dirs(root, &path, out);
    }
}

/// Expand `[workspace].members` entries (supporting exact paths and globs like `"modules/*"`),
/// returning canonical `Notist.toml` paths in deterministic order.
pub fn expand_workspace_members(
    workspace_root: &Path,
    members: &[String],
) -> Result<Vec<PathBuf>, String> {
    let canon_root = std::fs::canonicalize(workspace_root)
        .map_err(|e| format!("{}: {e}", workspace_root.display()))?;
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    let mut cached_dirs: Option<Vec<(String, PathBuf)>> = None;

    for pattern in members {
        let trimmed = pattern.trim().trim_end_matches('/');
        if has_glob_meta(trimmed) {
            let norm_pat = trimmed.strip_prefix("./").unwrap_or(trimmed);
            let glob = globset::GlobBuilder::new(norm_pat)
                .literal_separator(true)
                .build()
                .map_err(|e| format!("invalid workspace member glob `{pattern}`: {e}"))?
                .compile_matcher();
            let dirs = cached_dirs.get_or_insert_with(|| {
                let mut found = Vec::new();
                collect_manifest_dirs(&canon_root, &canon_root, &mut found);
                found
            });
            for (rel, manifest_path) in dirs.iter() {
                if glob.is_match(rel) {
                    let canon = std::fs::canonicalize(manifest_path).map_err(|e| {
                        format!("invalid workspace member {}: {e}", manifest_path.display())
                    })?;
                    if !canon.starts_with(&canon_root) {
                        return Err("workspace members must be inside the workspace root".into());
                    }
                    if !seen.insert(canon.clone()) {
                        return Err(format!("duplicate workspace member: {}", canon.display()));
                    }
                    result.push(canon);
                }
            }
        } else {
            let candidate = canon_root.join(pattern).join(MANIFEST_FILE);
            let canon = std::fs::canonicalize(&candidate)
                .map_err(|e| format!("invalid workspace member {}: {e}", candidate.display()))?;
            if !canon.starts_with(&canon_root) {
                return Err("workspace members must be inside the workspace root".into());
            }
            if !seen.insert(canon.clone()) {
                return Err(format!("duplicate workspace member: {}", canon.display()));
            }
            result.push(canon);
        }
    }

    Ok(result)
}

#[derive(Clone, Debug)]
pub struct WorkspacePackageInfo {
    pub manifest_path: PathBuf,
    pub root: PathBuf,
    pub name: String,
    pub manifest: Manifest,
    pub site_output: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct WorkspaceDiscovery {
    pub workspace_manifest: Option<PathBuf>,
    pub workspace_root: PathBuf,
    pub output_root: PathBuf,
    pub packages: Vec<WorkspacePackageInfo>,
}

/// Discover the workspace (or standalone package) containing `current_manifest`.
pub fn discover_workspace(current_manifest: &Path) -> Result<WorkspaceDiscovery, String> {
    let mut cache = ManifestCache::new();
    discover_workspace_with_cache(current_manifest, &mut cache)
}

/// Discover the workspace (or standalone package) containing `current_manifest`,
/// reusing `cache` so every `Notist.toml` is parsed at most once.
pub fn discover_workspace_with_cache(
    current_manifest: &Path,
    cache: &mut ManifestCache,
) -> Result<WorkspaceDiscovery, String> {
    let (current, local) = cache.read(current_manifest)?;
    let workspace = workspace_manifest_for_cached(&current, &local, cache);
    let mut manifests = BTreeSet::new();

    let (workspace_root, output_root) = if let Some(ws_path) = &workspace {
        let root = ws_path
            .parent()
            .ok_or("workspace manifest missing parent directory")?
            .to_path_buf();
        let (_, root_manifest) = cache.read(ws_path)?;
        let settings = root_manifest
            .workspace
            .as_ref()
            .ok_or("workspace configuration changed; retry")?;
        let members = expand_workspace_members(&root, &settings.members)?;
        for member in members {
            let (canon_member, member_manifest) = cache.read(&member)?;
            if canon_member != *ws_path && member_manifest.workspace.is_some() {
                return Err("nested workspaces are not supported".into());
            }
            if member_manifest.package.is_none() {
                return Err(format!(
                    "workspace member {} requires [package]",
                    canon_member.display()
                ));
            }
            manifests.insert(canon_member);
        }
        if root_manifest.package.is_some() {
            manifests.insert(ws_path.clone());
        }
        if current != *ws_path && !manifests.contains(&current) {
            return Err(format!(
                "{} is not a member of workspace {}",
                current.display(),
                ws_path.display()
            ));
        }
        let out = normalize(&root.join(&settings.output));
        (root, out)
    } else {
        manifests.insert(current.clone());
        let root = current.parent().unwrap().to_path_buf();
        let out = root.join(DEFAULT_WORKSPACE_OUTPUT);
        (root, out)
    };

    let mut names = BTreeSet::new();
    let mut packages = Vec::new();
    for path in manifests {
        let (_, manifest_arc) = cache.read(&path)?;
        let manifest = (*manifest_arc).clone();
        let name = manifest
            .package
            .as_ref()
            .ok_or("workspace member requires [package]")?
            .name
            .clone();
        if !names.insert(name.clone()) {
            return Err(format!("duplicate package name in workspace: {name}"));
        }
        let root = path.parent().unwrap().to_path_buf();
        let site_output = manifest
            .site
            .as_ref()
            .map(|site| match site.get("output") {
                None => Ok(output_root.join(&name)),
                Some(toml::Value::String(p)) if !p.is_empty() => Ok(normalize(&root.join(p))),
                _ => Err("site output must be a nonempty path".to_owned()),
            })
            .transpose()?;
        packages.push(WorkspacePackageInfo {
            manifest_path: path,
            root,
            name,
            manifest,
            site_output,
        });
    }

    Ok(WorkspaceDiscovery {
        workspace_manifest: workspace,
        workspace_root,
        output_root,
        packages,
    })
}
