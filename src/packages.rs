//! Native package resolution, `Notist.lock` management, system `git` fetching
//! with `$XDG_CACHE_HOME/notist/git/` caching, Cargo-style `components/` +
//! `[[component]]` discovery, and `/_notist/pkgs/<pkg-slug>/...` asset mapping.

use crate::manifest::{
    DependencySpec, GitRefSpec, MANIFEST_FILE, Manifest, discover_workspace,
    expand_workspace_members, locate_manifest, read_manifest,
};
use crate::resources::normalize;
use notist_core::{
    ComponentOverride, FileTree, Package, PackageId, PackageImportContext, PackageManifest,
    ReplacementSpec, package_slug,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Controls whether git resolution may invoke network `git` commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolveMode {
    /// Fetch missing dependencies and write/update missing `Notist.lock` entries.
    OnlineFetch,
    /// Re-resolve remote refs for selected (or all) git dependencies and update `Notist.lock`.
    OnlineUpdate,
    /// Strictly offline: use `Notist.lock` + local cache only; error if missing.
    Offline,
    /// Cache-only for LSP: never invoke network `git`; record actionable diagnostics
    /// in [`PackageImportContext::explicit_errors`] if a git dependency is uncached.
    CacheOnly,
}

/// Read-only [`FileTree`] backed by a directory on disk (live-read, no copy).
#[derive(Debug, Clone)]
pub struct DiskFileTree {
    root: PathBuf,
}

impl DiskFileTree {
    pub fn new(root: PathBuf) -> Self {
        let canon = std::fs::canonicalize(&root).unwrap_or_else(|_| normalize(&root));
        Self { root: canon }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn resolve_safe(&self, rel_path: &str) -> Result<PathBuf, notist_core::ResolveError> {
        let norm =
            notist_core::normalize_path(rel_path).ok_or_else(|| notist_core::ResolveError::InvalidPath {
                path: rel_path.to_owned(),
                reason: "invalid relative package path".to_owned(),
            })?;
        let candidate = self.root.join(&norm);
        let meta = std::fs::symlink_metadata(&candidate).map_err(|err| {
            notist_core::ResolveError::Io(format!("{}: {err}", candidate.display()))
        })?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(notist_core::ResolveError::InvalidPath {
                path: rel_path.to_owned(),
                reason: "package files must be regular non-symlink files".to_owned(),
            });
        }
        Ok(candidate)
    }
}

impl FileTree for DiskFileTree {
    fn read(&self, rel_path: &str) -> Result<Arc<[u8]>, notist_core::ResolveError> {
        let path = self.resolve_safe(rel_path)?;
        let bytes = std::fs::read(&path).map_err(|err| {
            notist_core::ResolveError::Io(format!("{}: {err}", path.display()))
        })?;
        Ok(Arc::from(bytes))
    }

    fn exists(&self, rel_path: &str) -> bool {
        self.resolve_safe(rel_path).is_ok()
    }

    fn list_files(&self) -> Vec<String> {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            paths.sort();
            for path in paths {
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if name.starts_with('.')
                    || matches!(name, "target" | "node_modules" | "notist-output")
                {
                    continue;
                }
                let Ok(meta) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.file_type().is_symlink() {
                    continue;
                }
                if meta.is_dir() {
                    walk(root, &path, out);
                } else if meta.is_file()
                    && let Ok(rel) = path.strip_prefix(root)
                {
                    out.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.root, &self.root, &mut out);
        out.sort();
        out
    }
}

// ============================================================================
// `Notist.lock`
// ============================================================================

pub const LOCK_FILE: &str = "Notist.lock";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LockFile {
    pub version: u32,
    #[serde(default)]
    pub git: Vec<LockedGitEntry>,
}

impl Default for LockFile {
    fn default() -> Self {
        Self {
            version: 1,
            git: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LockedGitEntry {
    pub url: String,
    #[serde(rename = "ref")]
    pub git_ref: LockedGitRef,
    pub rev: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(untagged)]
pub enum LockedGitRef {
    Tag { tag: String },
    Branch { branch: String },
    Rev { rev: String },
    Default { default: bool },
}

impl From<&GitRefSpec> for LockedGitRef {
    fn from(value: &GitRefSpec) -> Self {
        match value {
            GitRefSpec::Tag(tag) => Self::Tag { tag: tag.clone() },
            GitRefSpec::Branch(branch) => Self::Branch {
                branch: branch.clone(),
            },
            GitRefSpec::Rev(rev) => Self::Rev { rev: rev.clone() },
            GitRefSpec::Default => Self::Default { default: true },
        }
    }
}

fn is_valid_sha40(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

impl LockFile {
    pub fn load(path: &Path) -> Result<Self, String> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let text =
            std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let lock: Self =
            toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        if lock.version != 1 {
            return Err(format!(
                "{}: unsupported Notist.lock version {} (expected 1)",
                path.display(),
                lock.version
            ));
        }
        for entry in &lock.git {
            if !is_valid_sha40(&entry.rev) {
                return Err(format!(
                    "{}: invalid 40-char git rev `{}` for `{}`",
                    path.display(),
                    entry.rev,
                    entry.url
                ));
            }
        }
        Ok(lock)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let mut sorted = self.clone();
        sorted.git.sort_by(|a, b| {
            a.url
                .cmp(&b.url)
                .then_with(|| a.git_ref.cmp(&b.git_ref))
                .then_with(|| a.rev.cmp(&b.rev))
        });
        sorted
            .git
            .dedup_by(|a, b| a.url == b.url && a.git_ref == b.git_ref);
        let content =
            toml::to_string_pretty(&sorted).map_err(|e| format!("{}: {e}", path.display()))?;
        std::fs::write(path, content).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn find_git(&self, norm_url: &str, git_ref: &LockedGitRef) -> Option<&str> {
        self.git
            .iter()
            .find(|e| e.url == norm_url && &e.git_ref == git_ref)
            .map(|e| e.rev.as_str())
    }

    pub fn upsert_git(&mut self, norm_url: &str, git_ref: LockedGitRef, sha: String) -> bool {
        if let Some(existing) = self
            .git
            .iter_mut()
            .find(|e| e.url == norm_url && e.git_ref == git_ref)
        {
            if existing.rev == sha {
                return false;
            }
            existing.rev = sha;
            return true;
        }
        self.git.push(LockedGitEntry {
            url: norm_url.to_owned(),
            git_ref,
            rev: sha,
        });
        true
    }
}

// ============================================================================
// Git Fetching & Global Cache (`$XDG_CACHE_HOME/notist/git/<url-hash>/`)
// ============================================================================

pub fn default_git_cache_root() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("notist/git");
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home).join(".cache/notist/git");
    }
    std::env::temp_dir().join("notist-cache/git")
}

pub fn git_url_hash(norm_url: &str) -> String {
    let h1 = notist_core::fnv1a_64(norm_url.as_bytes());
    let mut second = String::with_capacity(norm_url.len() + 2);
    second.push_str(norm_url);
    second.push_str("\0v1");
    let h2 = notist_core::fnv1a_64(second.as_bytes());
    format!("{h1:016x}{h2:016x}")
}

#[derive(Debug, Clone)]
pub struct GitCache {
    root: PathBuf,
}

impl Default for GitCache {
    fn default() -> Self {
        Self::new(default_git_cache_root())
    }
}

impl GitCache {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn repo_dir(&self, norm_url: &str) -> PathBuf {
        self.root.join(git_url_hash(norm_url))
    }

    fn bare_dir(&self, norm_url: &str) -> PathBuf {
        self.repo_dir(norm_url).join("repo.git")
    }

    pub fn checkout_dir(&self, norm_url: &str, sha: &str) -> PathBuf {
        self.repo_dir(norm_url).join("checkouts").join(sha)
    }

    pub fn is_checked_out(&self, norm_url: &str, sha: &str) -> bool {
        self.checkout_dir(norm_url, sha)
            .join(".notist-checked-out")
            .is_file()
    }

    fn run_git(args: &[&str], envs: &[(&str, &str)]) -> Result<String, String> {
        let mut cmd = Command::new("git");
        cmd.args(args).env("GIT_TERMINAL_PROMPT", "0");
        for &(k, v) in envs {
            cmd.env(k, v);
        }
        let output = cmd
            .output()
            .map_err(|e| format!("failed to invoke `git`: {e}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            return Err(format!(
                "git {} failed: {}{}",
                args.join(" "),
                stderr.trim(),
                if stderr.trim().is_empty() {
                    stdout.trim()
                } else {
                    ""
                }
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn ensure_bare_repo(&self, raw_url: &str, norm_url: &str) -> Result<PathBuf, String> {
        let bare = self.bare_dir(norm_url);
        if bare.join("HEAD").is_file() {
            let _ = Self::run_git(
                &[
                    "-C",
                    &bare.to_string_lossy(),
                    "remote",
                    "set-url",
                    "origin",
                    raw_url,
                ],
                &[],
            );
            return Ok(bare);
        }
        if let Some(parent) = bare.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = bare.with_file_name(format!(".tmp-repo-{}-{seq}.git", std::process::id()));
        if tmp.exists() {
            let _ = std::fs::remove_dir_all(&tmp);
        }
        let res = Self::run_git(&["clone", "--bare", raw_url, &tmp.to_string_lossy()], &[]);
        if let Err(err) = res {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(err);
        }
        if let Err(err) = std::fs::rename(&tmp, &bare) {
            let _ = std::fs::remove_dir_all(&tmp);
            if !bare.join("HEAD").is_file() {
                return Err(format!("{}: {err}", bare.display()));
            }
        }
        Ok(bare)
    }

    fn resolve_remote_sha(
        &self,
        raw_url: &str,
        norm_url: &str,
        git_ref: &GitRefSpec,
    ) -> Result<String, String> {
        match git_ref {
            GitRefSpec::Tag(tag) => {
                let peeled = format!("refs/tags/{tag}^{{}}");
                let direct = format!("refs/tags/{tag}");
                let out = Self::run_git(&["ls-remote", raw_url, &peeled, &direct], &[])?;
                let mut direct_sha = None;
                let mut peeled_sha = None;
                for line in out.lines() {
                    let Some((sha, r)) = line.split_once('\t') else {
                        continue;
                    };
                    let sha = sha.trim();
                    if !is_valid_sha40(sha) {
                        continue;
                    }
                    if r.trim() == peeled {
                        peeled_sha = Some(sha.to_owned());
                    } else if r.trim() == direct {
                        direct_sha = Some(sha.to_owned());
                    }
                }
                peeled_sha
                    .or(direct_sha)
                    .ok_or_else(|| format!("git tag `{tag}` not found in `{raw_url}`"))
            }
            GitRefSpec::Branch(branch) => {
                let target = format!("refs/heads/{branch}");
                let out = Self::run_git(&["ls-remote", raw_url, &target], &[])?;
                out.lines()
                    .find_map(|line| {
                        let (sha, r) = line.split_once('\t')?;
                        (r.trim() == target && is_valid_sha40(sha.trim()))
                            .then(|| sha.trim().to_owned())
                    })
                    .ok_or_else(|| format!("git branch `{branch}` not found in `{raw_url}`"))
            }
            GitRefSpec::Default => {
                let out = Self::run_git(&["ls-remote", raw_url, "HEAD"], &[])?;
                out.lines()
                    .find_map(|line| {
                        let (sha, r) = line.split_once('\t')?;
                        (r.trim() == "HEAD" && is_valid_sha40(sha.trim()))
                            .then(|| sha.trim().to_owned())
                    })
                    .ok_or_else(|| format!("failed to resolve default HEAD for `{raw_url}`"))
            }
            GitRefSpec::Rev(rev) => {
                let bare = self.ensure_bare_repo(raw_url, norm_url)?;
                let rev_commit = format!("{rev}^{{commit}}");
                if let Ok(sha) = Self::run_git(
                    &["-C", &bare.to_string_lossy(), "rev-parse", "--verify", &rev_commit],
                    &[],
                ) {
                    let sha = sha.trim().to_owned();
                    if is_valid_sha40(&sha) {
                        return Ok(sha);
                    }
                }
                if Self::run_git(&["-C", &bare.to_string_lossy(), "fetch", "origin", rev], &[])
                    .is_err()
                {
                    Self::run_git(
                        &[
                            "-C",
                            &bare.to_string_lossy(),
                            "fetch",
                            "--all",
                            "--tags",
                            "--prune",
                        ],
                        &[],
                    )?;
                }
                let sha = Self::run_git(
                    &["-C", &bare.to_string_lossy(), "rev-parse", "--verify", &rev_commit],
                    &[],
                )?;
                let sha = sha.trim().to_owned();
                if is_valid_sha40(&sha) {
                    Ok(sha)
                } else {
                    Err(format!("invalid resolved commit `{sha}` for rev `{rev}`"))
                }
            }
        }
    }

    fn ensure_checkout_online(
        &self,
        raw_url: &str,
        norm_url: &str,
        sha: &str,
    ) -> Result<PathBuf, String> {
        let checkout = self.checkout_dir(norm_url, sha);
        if checkout.join(".notist-checked-out").is_file() {
            return Ok(checkout);
        }
        let bare = self.ensure_bare_repo(raw_url, norm_url)?;
        let bare_str = bare.to_string_lossy().into_owned();
        let commit_obj = format!("{sha}^{{commit}}");
        if Self::run_git(&["-C", &bare_str, "cat-file", "-e", &commit_obj], &[]).is_err() {
            if Self::run_git(&["-C", &bare_str, "fetch", "origin", sha], &[]).is_err() {
                Self::run_git(
                    &["-C", &bare_str, "fetch", "--all", "--tags", "--prune"],
                    &[],
                )?;
            }
            Self::run_git(&["-C", &bare_str, "cat-file", "-e", &commit_obj], &[])?;
        }

        if let Some(parent) = checkout.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let tmp_dir = checkout.with_file_name(format!(".tmp-checkout-{pid}-{seq}"));
        let tmp_index = checkout.with_file_name(format!(".tmp-index-{pid}-{seq}"));
        if tmp_dir.exists() {
            let _ = std::fs::remove_dir_all(&tmp_dir);
        }
        std::fs::create_dir_all(&tmp_dir).map_err(|e| format!("{}: {e}", tmp_dir.display()))?;

        let tmp_idx_str = tmp_index.to_string_lossy().into_owned();
        let tmp_dir_str = tmp_dir.to_string_lossy().into_owned();
        let res = (|| -> Result<(), String> {
            Self::run_git(
                &["--git-dir", &bare_str, "read-tree", sha],
                &[("GIT_INDEX_FILE", &tmp_idx_str)],
            )?;
            // Only run checkout-index if the tree has entries.
            let ls = Self::run_git(&["--git-dir", &bare_str, "ls-tree", sha], &[])?;
            if !ls.trim().is_empty() {
                Self::run_git(
                    &[
                        "--git-dir",
                        &bare_str,
                        "--work-tree",
                        &tmp_dir_str,
                        "checkout-index",
                        "-a",
                        "-f",
                    ],
                    &[("GIT_INDEX_FILE", &tmp_idx_str)],
                )?;
            }
            std::fs::write(tmp_dir.join(".notist-checked-out"), format!("{sha}\n"))
                .map_err(|e| e.to_string())?;
            Ok(())
        })();
        let _ = std::fs::remove_file(&tmp_index);
        if let Err(err) = res {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(err);
        }

        if let Err(err) = std::fs::rename(&tmp_dir, &checkout) {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            if !checkout.join(".notist-checked-out").is_file() {
                return Err(format!("{}: {err}", checkout.display()));
            }
        }
        Ok(checkout)
    }
}

// ============================================================================
// Component Auto-Discovery (`components/`) + `[[component]]`
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPackageComponent {
    pub name: String,
    pub tag: String,
    pub pkg_id: PackageId,
    pub pkg_slug: String,
    /// Relative mount path inside output / server root:
    /// `_notist/pkgs/<pkg-slug>/<pkg_entry_rel>`.
    pub mount_entry_rel: String,
    /// Path relative to the package root (e.g. `components/diagram.js`, `dist/bar.js`).
    pub pkg_entry_rel: String,
    /// Asset directory relative to package root (`Some("components")`, `Some("dist")`, or `None`).
    pub pkg_asset_dir: Option<String>,
    /// Real filesystem entry path if backed by disk.
    pub fs_entry_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct PackageComponents {
    pub pkg_id: PackageId,
    pub pkg_name: String,
    pub pkg_slug: String,
    pub mount_prefix: String,
    pub by_name: BTreeMap<String, ResolvedPackageComponent>,
    pub fs_root: Option<PathBuf>,
    pub files: Option<Arc<dyn FileTree>>,
}

impl PackageComponents {
    /// Collect all asset `(pkg_rel_path, mount_out_rel_path)` pairs required when
    /// `used_component_names` from this package are referenced on a document/site.
    pub fn collect_assets_for(
        &self,
        used_component_names: &[&str],
    ) -> Result<Vec<(String, String)>, String> {
        let mut dir_roots: BTreeSet<String> = BTreeSet::new();
        let mut single_files: BTreeSet<String> = BTreeSet::new();

        for &name in used_component_names {
            let Some(comp) = self.by_name.get(name) else {
                continue;
            };
            match &comp.pkg_asset_dir {
                Some(dir) => {
                    dir_roots.insert(dir.clone());
                }
                None => {
                    single_files.insert(comp.pkg_entry_rel.clone());
                }
            }
        }

        let mut all_pkg_files = BTreeSet::new();
        if let Some(files) = &self.files {
            if !dir_roots.is_empty() {
                for rel in files.list_files() {
                    if dir_roots.iter().any(|dir| {
                        rel == *dir
                            || rel
                                .strip_prefix(dir.as_str())
                                .is_some_and(|rest| rest.starts_with('/'))
                    }) {
                        all_pkg_files.insert(rel);
                    }
                }
            }
        }
        for rel in single_files {
            all_pkg_files.insert(rel);
        }

        Ok(all_pkg_files
            .into_iter()
            .map(|rel| {
                let mount = format!("{}/{rel}", self.mount_prefix);
                (rel, mount)
            })
            .collect())
    }
}

/// Discover `components/<name>.js` / `components/<name>/index.js` and `[[component]]`
/// overrides for `pkg`, failing on ambiguity or missing `[[component]]` path.
pub fn discover_package_components(
    pkg: &Package,
    fs_root: Option<&Path>,
) -> Result<PackageComponents, String> {
    let pkg_slug = package_slug(&pkg.id, &pkg.manifest.name);
    let mount_prefix = format!("_notist/pkgs/{pkg_slug}");
    let mut single_files: BTreeMap<String, String> = BTreeMap::new();
    let mut dir_entries: BTreeMap<String, String> = BTreeMap::new();

    for rel in pkg.files.list_files() {
        let Some(after) = rel.strip_prefix("components/") else {
            continue;
        };
        if let Some(stem) = after.strip_suffix(".js")
            && !stem.is_empty()
            && !stem.contains('/')
        {
            single_files.insert(stem.to_owned(), rel);
        } else if let Some(dir_name) = after.strip_suffix("/index.js")
            && !dir_name.is_empty()
            && !dir_name.contains('/')
        {
            dir_entries.insert(dir_name.to_owned(), rel);
        }
    }

    for name in single_files.keys() {
        if dir_entries.contains_key(name) {
            return Err(format!(
                "package `{}` has ambiguous component `{name}`: both `components/{name}.js` and `components/{name}/index.js` exist",
                pkg.manifest.name
            ));
        }
    }

    let mut by_name = BTreeMap::new();
    for (name, pkg_entry_rel) in single_files.into_iter().chain(dir_entries) {
        let tag = format!(
            "notist-{pkg_slug}-{}",
            notist_core::sanitize_slug_part(&name, "component")
        );
        let mount_entry_rel = format!("{mount_prefix}/{pkg_entry_rel}");
        let fs_entry_path = fs_root.map(|r| r.join(&pkg_entry_rel));
        by_name.insert(
            name.clone(),
            ResolvedPackageComponent {
                name,
                tag,
                pkg_id: pkg.id.clone(),
                pkg_slug: pkg_slug.clone(),
                mount_entry_rel,
                pkg_entry_rel,
                pkg_asset_dir: Some("components".to_owned()),
                fs_entry_path,
            },
        );
    }

    for override_entry in &pkg.manifest.components {
        let norm_path = notist_core::normalize_path(&override_entry.path).ok_or_else(|| {
            format!(
                "package `{}` component `{}` has invalid path `{}`",
                pkg.manifest.name, override_entry.name, override_entry.path
            )
        })?;
        if !pkg.files.exists(&norm_path) {
            return Err(format!(
                "package `{}` component `{}` path `{norm_path}` does not exist",
                pkg.manifest.name, override_entry.name
            ));
        }
        let pkg_asset_dir = norm_path.rsplit_once('/').map(|(d, _)| d.to_owned());
        let tag = format!(
            "notist-{pkg_slug}-{}",
            notist_core::sanitize_slug_part(&override_entry.name, "component")
        );
        let mount_entry_rel = format!("{mount_prefix}/{norm_path}");
        let fs_entry_path = fs_root.map(|r| r.join(&norm_path));
        by_name.insert(
            override_entry.name.clone(),
            ResolvedPackageComponent {
                name: override_entry.name.clone(),
                tag,
                pkg_id: pkg.id.clone(),
                pkg_slug: pkg_slug.clone(),
                mount_entry_rel,
                pkg_entry_rel: norm_path,
                pkg_asset_dir,
                fs_entry_path,
            },
        );
    }

    Ok(PackageComponents {
        pkg_id: pkg.id.clone(),
        pkg_name: pkg.manifest.name.clone(),
        pkg_slug,
        mount_prefix,
        by_name,
        fs_root: fs_root.map(Path::to_path_buf),
        files: Some(Arc::clone(&pkg.files)),
    })
}

// ============================================================================
// Native Package Graph Resolution
// ============================================================================

#[derive(Debug, Clone)]
pub struct LoadedPackageModule {
    pub module_key: String,
    pub fs_path: PathBuf,
    pub source: Arc<str>,
    pub pkg_id: PackageId,
}

/// Complete resolved package environment for a manifest / workspace.
#[derive(Debug, Clone, Default)]
pub struct ResolvedPackageEnv {
    pub root_manifest: PathBuf,
    pub root_dir: PathBuf,
    pub root_entry_fs: Option<PathBuf>,
    pub workspace_root: PathBuf,
    pub lock_path: PathBuf,
    pub root_pkg_id: PackageId,
    pub import_context: PackageImportContext,
    pub dep_modules: Vec<LoadedPackageModule>,
    pub package_components: BTreeMap<PackageId, PackageComponents>,
    /// Non-fatal diagnostics (only populated in `ResolveMode::CacheOnly` for LSP).
    pub warnings: Vec<String>,
}

impl ResolvedPackageEnv {
    /// Ensure `import_context.module_packages` knows the virtual module key of the
    /// root package's entry file relative to `vroot` (e.g. when `vroot` is the
    /// workspace root above the package directory).
    pub fn bind_vroot(&mut self, vroot: &Path) {
        if let Some(entry_fs) = &self.root_entry_fs
            && let Ok(rel) = entry_fs.strip_prefix(vroot)
        {
            let key = rel.to_string_lossy().replace('\\', "/");
            if let Some(norm) = notist_core::normalize_path(&key) {
                self.import_context
                    .module_packages
                    .insert(norm, self.root_pkg_id.clone());
            }
        }
    }

    /// Look up package-based Web Component metadata for `(module_key, fn_name)`.
    ///
    /// Returns `None` if `module_key` is a legacy non-package relative module
    /// (unless the root package itself defines `components/` or `[[component]]`
    /// matching `fn_name` in its entry module).
    pub fn resolve_component(
        &self,
        module_key: &str,
        fn_name: &str,
    ) -> Option<(&PackageComponents, &ResolvedPackageComponent)> {
        let pkg_id = self.import_context.module_packages.get(module_key)?;
        let comps = self.package_components.get(pkg_id)?;
        let comp = comps.by_name.get(fn_name)?;
        Some((comps, comp))
    }

    /// Deterministic output mount path (`_notist/pkgs/<pkg-slug>/<rel>`) for a
    /// package-anchored resource file. Returns `None` for the package root (`rel == ""`)
    /// or an unknown package.
    pub fn package_mount_path(&self, pkg_id: &PackageId, rel: &str) -> Option<String> {
        if rel.is_empty() {
            return None;
        }
        if let Some(comps) = self.package_components.get(pkg_id) {
            return Some(format!("{}/{rel}", comps.mount_prefix));
        }
        if pkg_id.is_builtin() {
            let slug = package_slug(pkg_id, "notist");
            return Some(format!("_notist/pkgs/{slug}/{rel}"));
        }
        None
    }

    /// Read raw bytes of a single package-anchored file from its in-memory [`FileTree`].
    pub fn read_package_resource(&self, pkg_id: &PackageId, rel: &str) -> Option<Arc<[u8]>> {
        if rel.is_empty() {
            return None;
        }
        if let Some(comps) = self.package_components.get(pkg_id)
            && let Some(files) = &comps.files
        {
            return files.read(rel).ok();
        }
        self.import_context.read_package_bytes(pkg_id, rel).ok()
    }

    /// Real filesystem path of a package-anchored file when the package is disk-backed.
    pub fn package_fs_path(&self, pkg_id: &PackageId, rel: &str) -> Option<PathBuf> {
        if rel.is_empty() {
            return None;
        }
        let comps = self.package_components.get(pkg_id)?;
        let fs_root = comps.fs_root.as_ref()?;
        Some(fs_root.join(rel))
    }

    /// Resolve `[[extensions]]` replacement rules from a manifest into `ReplacementSpec`s
    /// (supporting both relative `.not` paths and `[dependencies]` package specifiers),
    /// returning `(specs, extra_fs_seeds)`.
    pub fn resolve_extensions(
        &self,
        manifest_path: &Path,
        manifest: &Manifest,
        vroot: &Path,
    ) -> Result<(Vec<ReplacementSpec>, Vec<PathBuf>), String> {
        let base_dir = manifest_path.parent().unwrap_or(Path::new("."));
        let mut specs = Vec::with_capacity(manifest.extensions.len());
        let mut fs_seeds = Vec::new();
        for (idx, ext) in manifest.extensions.iter().enumerate() {
            if ext.kind != "replace" {
                return Err(format!(
                    "{}: extension #{idx}: unsupported kind `{}` (expected \"replace\")",
                    manifest_path.display(),
                    ext.kind
                ));
            }
            let from = self.resolve_extension_target(
                manifest_path,
                idx,
                "from",
                &ext.from,
                &ext.imports,
                base_dir,
                vroot,
                &mut fs_seeds,
            )?;
            let to = self.resolve_extension_target(
                manifest_path,
                idx,
                "to",
                &ext.to,
                &ext.imports,
                base_dir,
                vroot,
                &mut fs_seeds,
            )?;
            specs.push(ReplacementSpec {
                from_module: from.0,
                from_name: from.1,
                to_module: to.0,
                to_name: to.1,
            });
        }
        Ok((specs, fs_seeds))
    }

    /// Resolve `[[extensions]]` replacement rules from a manifest into a split of
    /// canonical [`ReplacementSpec`]s (when package or builtin targets are involved)
    /// and path-based [`crate::ReplacementRule`]s (when only relative `.not` /
    /// `notist` targets are involved, preserving cross-root `vroot` computation),
    /// plus `extra_fs_seeds` for watch tracking.
    pub fn resolve_extensions_split(
        &self,
        manifest_path: &Path,
        manifest: &Manifest,
        vroot: &Path,
    ) -> Result<(Vec<ReplacementSpec>, Vec<crate::ReplacementRule>, Vec<PathBuf>), String> {
        enum Target<'a> {
            Notist,
            LocalFs(PathBuf),
            Package(String),
            #[allow(dead_code)]
            Phantom(&'a ()),
        }

        let base_dir = manifest_path.parent().unwrap_or(Path::new("."));
        let mut specs = Vec::new();
        let mut rules = Vec::new();
        let mut fs_seeds = Vec::new();

        for (idx, ext) in manifest.extensions.iter().enumerate() {
            if ext.kind != "replace" {
                return Err(format!(
                    "{}: extension #{idx}: unsupported kind `{}` (expected \"replace\")",
                    manifest_path.display(),
                    ext.kind
                ));
            }
            let parse_target = |field: &str,
                                spec: &str,
                                fs_seeds: &mut Vec<PathBuf>|
             -> Result<(Target<'_>, String), String> {
                let Some((alias, name)) = spec.split_once('.') else {
                    return Err(format!(
                        "{}: extension #{idx}: `{field}` must be `<module>.<function>`, got `{spec}`",
                        manifest_path.display()
                    ));
                };
                if alias.is_empty() || name.is_empty() || name.contains('.') {
                    return Err(format!(
                        "{}: extension #{idx}: invalid `{field}` target `{spec}`",
                        manifest_path.display()
                    ));
                }
                if alias == "notist" && !ext.imports.contains_key("notist") {
                    return Ok((Target::Notist, name.to_owned()));
                }
                let Some(import_target) = ext.imports.get(alias) else {
                    return Err(format!(
                        "{}: extension #{idx}: `{field}` references unknown import alias `{alias}`",
                        manifest_path.display()
                    ));
                };
                let is_pkg_spec = self.is_package_import_spec(import_target);
                if !is_pkg_spec
                    && (import_target.starts_with("./")
                        || import_target.starts_with("../")
                        || import_target.ends_with(".not"))
                {
                    let fs_path = normalize(&base_dir.join(import_target));
                    let canon = std::fs::canonicalize(&fs_path).unwrap_or(fs_path);
                    fs_seeds.push(canon.clone());
                    Ok((Target::LocalFs(canon), name.to_owned()))
                } else {
                    let mod_key = self.resolve_extension_target(
                        manifest_path,
                        idx,
                        field,
                        spec,
                        &ext.imports,
                        base_dir,
                        vroot,
                        fs_seeds,
                    )?;
                    Ok((Target::Package(mod_key.0), mod_key.1))
                }
            };

            let (from_t, from_name) = parse_target("from", &ext.from, &mut fs_seeds)?;
            let (to_t, to_name) = parse_target("to", &ext.to, &mut fs_seeds)?;

            match (from_t, to_t) {
                (
                    from_local @ (Target::Notist | Target::LocalFs(_)),
                    to_local @ (Target::Notist | Target::LocalFs(_)),
                ) => {
                    rules.push(crate::ReplacementRule {
                        from_module: match from_local {
                            Target::Notist => None,
                            Target::LocalFs(p) => Some(p),
                            Target::Package(_) | Target::Phantom(_) => unreachable!(),
                        },
                        from_name,
                        to_module: match to_local {
                            Target::Notist => None,
                            Target::LocalFs(p) => Some(p),
                            Target::Package(_) | Target::Phantom(_) => unreachable!(),
                        },
                        to_name,
                    });
                }
                (from_other, to_other) => {
                    let into_mod_key = |t: Target<'_>| -> String {
                        match t {
                            Target::Notist => "notist".to_owned(),
                            Target::LocalFs(p) => to_posix_rel(vroot, &p),
                            Target::Package(s) => s,
                            Target::Phantom(_) => unreachable!(),
                        }
                    };
                    specs.push(ReplacementSpec {
                        from_module: into_mod_key(from_other),
                        from_name,
                        to_module: into_mod_key(to_other),
                        to_name,
                    });
                }
            }
        }
        Ok((specs, rules, fs_seeds))
    }

    fn is_package_import_spec(&self, import_target: &str) -> bool {
        if import_target.starts_with("./") || import_target.starts_with("../") {
            return false;
        }
        let head = import_target
            .split_once('/')
            .map_or(import_target, |(a, _)| a);
        head == "notist"
            || self
                .import_context
                .explicit_errors
                .contains_key(&(self.root_pkg_id.clone(), head.to_owned()))
            || self
                .import_context
                .package_deps
                .get(&self.root_pkg_id)
                .is_some_and(|deps| deps.contains_key(head))
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_extension_target(
        &self,
        manifest_path: &Path,
        idx: usize,
        field: &str,
        spec: &str,
        imports: &BTreeMap<String, String>,
        base_dir: &Path,
        vroot: &Path,
        fs_seeds: &mut Vec<PathBuf>,
    ) -> Result<(String, String), String> {
        let Some((alias, name)) = spec.split_once('.') else {
            return Err(format!(
                "{}: extension #{idx}: `{field}` must be `<module>.<function>`, got `{spec}`",
                manifest_path.display()
            ));
        };
        if alias.is_empty() || name.is_empty() || name.contains('.') {
            return Err(format!(
                "{}: extension #{idx}: invalid `{field}` target `{spec}`",
                manifest_path.display()
            ));
        }
        if alias == "notist" && !imports.contains_key("notist") {
            return Ok(("notist".to_owned(), name.to_owned()));
        }
        let Some(import_target) = imports.get(alias) else {
            return Err(format!(
                "{}: extension #{idx}: `{field}` references unknown import alias `{alias}`",
                manifest_path.display()
            ));
        };
        let is_pkg_spec = self.is_package_import_spec(import_target);
        if !is_pkg_spec
            && (import_target.starts_with("./")
                || import_target.starts_with("../")
                || import_target.ends_with(".not"))
        {
            let fs_path = normalize(&base_dir.join(import_target));
            let canon = std::fs::canonicalize(&fs_path).unwrap_or(fs_path);
            fs_seeds.push(canon.clone());
            let mod_key = to_posix_rel(vroot, &canon);
            Ok((mod_key, name.to_owned()))
        } else {
            let mod_key = self
                .import_context
                .resolve_import("", import_target)
                .map_err(|err| {
                    format!(
                        "{}: extension #{idx}: `{field}` import `{import_target}`: {}",
                        manifest_path.display(),
                        notist_core::format_type_error(&err)
                    )
                })?;
            Ok((mod_key, name.to_owned()))
        }
    }
}

fn to_posix_rel(vroot: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(vroot).unwrap_or(path);
    let mut parts = Vec::new();
    for comp in rel.components() {
        if let Component::Normal(s) = comp {
            parts.push(s.to_string_lossy().into_owned());
        }
    }
    parts.join("/")
}

#[derive(Debug, Clone)]
struct LoadedPkgNode {
    dir: PathBuf,
    manifest: Manifest,
    files: Arc<DiskFileTree>,
    is_root: bool,
}

fn path_package_id(workspace_root: Option<&Path>, pkg_dir: &Path) -> PackageId {
    let canon_dir = std::fs::canonicalize(pkg_dir).unwrap_or_else(|_| normalize(pkg_dir));
    if let Some(ws_root) = workspace_root {
        let canon_ws = std::fs::canonicalize(ws_root).unwrap_or_else(|_| normalize(ws_root));
        if let Ok(rel) = canon_dir.strip_prefix(&canon_ws) {
            let rel_posix = rel.to_string_lossy().replace('\\', "/");
            if rel_posix.is_empty() {
                return PackageId::path(".");
            }
            return PackageId::path(&rel_posix);
        }
    }
    PackageId::path(&canon_dir.to_string_lossy().replace('\\', "/"))
}

fn discover_git_package_dir(
    repo_dir: &Path,
    norm_url: &str,
    alias: &str,
    dep: &DependencySpec,
) -> Result<(PathBuf, PackageId, Manifest), String> {
    let canon_repo = std::fs::canonicalize(repo_dir).unwrap_or_else(|_| repo_dir.to_path_buf());
    let target_name = dep.package.as_deref().unwrap_or(alias);

    if let Some(subdir) = &dep.subdir {
        let norm_sub = notist_core::normalize_path(subdir)
            .ok_or_else(|| format!("invalid git dependency subdir `{subdir}`"))?;
        let candidate = canon_repo.join(&norm_sub);
        let canon_pkg = std::fs::canonicalize(&candidate).map_err(|e| {
            format!("git dependency `{alias}` subdir `{norm_sub}` not found: {e}")
        })?;
        if !canon_pkg.starts_with(&canon_repo) {
            return Err(format!(
                "git dependency `{alias}` subdir `{norm_sub}` escapes repository root"
            ));
        }
        let manifest_path = canon_pkg.join(MANIFEST_FILE);
        if manifest_path.is_file() {
            let manifest = read_manifest(&manifest_path)?;
            let pkg_name = manifest
                .package
                .as_ref()
                .ok_or_else(|| {
                    format!(
                        "git dependency `{alias}` at `{norm_sub}` requires [package]"
                    )
                })?
                .name
                .clone();
            if let Some(expected) = &dep.package
                && &pkg_name != expected
            {
                return Err(format!(
                    "git dependency `{alias}` expected package `{expected}` in subdir `{norm_sub}`, found `{pkg_name}`"
                ));
            }
            let id = PackageId::git(norm_url, &pkg_name);
            return Ok((canon_pkg, id, manifest));
        }
        if !canon_pkg.join("lib.not").is_file() {
            return Err(format!(
                "git dependency `{alias}` subdir `{norm_sub}` has neither Notist.toml nor lib.not"
            ));
        }
        let manifest = Manifest {
            package: Some(crate::manifest::PackageSection {
                name: target_name.to_owned(),
                version: None,
                entry: "lib.not".to_owned(),
            }),
            workspace: None,
            dependencies: BTreeMap::new(),
            components: Vec::new(),
            site: None,
            extensions: Vec::new(),
        };
        let id = PackageId::git(norm_url, &norm_sub);
        return Ok((canon_pkg, id, manifest));
    }

    let root_manifest_path = canon_repo.join(MANIFEST_FILE);
    if !root_manifest_path.is_file() {
        return Err(format!(
            "git repository `{norm_url}` has no root Notist.toml (specify `subdir` if needed)"
        ));
    }
    let root_manifest = read_manifest(&root_manifest_path)?;
    if let Some(pkg) = &root_manifest.package
        && pkg.name == target_name
    {
        let id = PackageId::git(norm_url, &pkg.name);
        return Ok((canon_repo, id, root_manifest));
    }
    if let Some(ws) = &root_manifest.workspace {
        let members = expand_workspace_members(&canon_repo, &ws.members)?;
        for member_manifest_path in members {
            let member_manifest = read_manifest(&member_manifest_path)?;
            if let Some(pkg) = &member_manifest.package
                && pkg.name == target_name
            {
                let member_dir = member_manifest_path
                    .parent()
                    .unwrap_or(&canon_repo)
                    .to_path_buf();
                let id = PackageId::git(norm_url, &pkg.name);
                return Ok((member_dir, id, member_manifest));
            }
        }
    }

    Err(format!(
        "package `{target_name}` not found in git repository `{norm_url}`"
    ))
}

/// Resolve all dependencies (`path` and `git`), `components/`, `[[component]]`,
/// and `Notist.lock` for the package owning `manifest_path`.
pub fn resolve_manifest_packages(
    manifest_path: &Path,
    mode: ResolveMode,
    cache_override: Option<&Path>,
    update_filter: Option<&[String]>,
) -> Result<ResolvedPackageEnv, String> {
    let canon_manifest = std::fs::canonicalize(manifest_path)
        .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    let root_manifest_parsed = read_manifest(&canon_manifest)?;
    let ws_discovery = discover_workspace(&canon_manifest)?;
    let workspace_root = ws_discovery.workspace_root.clone();
    let lock_path = workspace_root.join(LOCK_FILE);
    let mut lock = LockFile::load(&lock_path)?;
    let mut lock_dirty = false;

    let cache = match cache_override {
        Some(dir) => GitCache::new(dir.to_path_buf()),
        None => GitCache::default(),
    };

    let root_dir = canon_manifest
        .parent()
        .ok_or("manifest has no parent directory")?
        .to_path_buf();
    let root_pkg_id = path_package_id(Some(&workspace_root), &root_dir);

    let mut env = ResolvedPackageEnv {
        root_manifest: canon_manifest.clone(),
        root_dir: root_dir.clone(),
        root_entry_fs: None,
        workspace_root: workspace_root.clone(),
        lock_path: lock_path.clone(),
        root_pkg_id: root_pkg_id.clone(),
        import_context: PackageImportContext {
            default_package: Some(root_pkg_id.clone()),
            strict_packages: true,
            ..PackageImportContext::default()
        },
        dep_modules: Vec::new(),
        package_components: BTreeMap::new(),
        warnings: Vec::new(),
    };

    let mut nodes: BTreeMap<PackageId, LoadedPkgNode> = BTreeMap::new();
    let mut visiting: BTreeSet<PackageId> = BTreeSet::new();
    let mut visit_stack: Vec<PackageId> = Vec::new();

    resolve_pkg_recursive(
        root_pkg_id.clone(),
        root_dir.clone(),
        root_manifest_parsed,
        true,
        None,
        &workspace_root,
        mode,
        update_filter,
        &cache,
        &mut lock,
        &mut lock_dirty,
        &mut nodes,
        &mut visiting,
        &mut visit_stack,
        &mut env,
    )?;

    if lock_dirty && matches!(mode, ResolveMode::OnlineFetch | ResolveMode::OnlineUpdate) {
        lock.save(&lock_path)?;
    }

    // Discover & validate components on every loaded package (including root package).
    for (id, node) in &nodes {
        let pkg_meta = node.manifest.package.as_ref();
        let pkg_view = Package {
            id: id.clone(),
            manifest: PackageManifest {
                name: pkg_meta.map(|p| p.name.clone()).unwrap_or_default(),
                version: pkg_meta.and_then(|p| p.version.clone()),
                entry: pkg_meta
                    .map(|p| p.entry.clone())
                    .unwrap_or_else(|| "lib.not".to_owned()),
                dependencies: env
                    .import_context
                    .package_deps
                    .get(id)
                    .map(|m| m.iter().map(|(k, (v, _))| (k.clone(), v.clone())).collect())
                    .unwrap_or_default(),
                components: node
                    .manifest
                    .components
                    .iter()
                    .map(|c| ComponentOverride {
                        name: c.name.clone(),
                        path: c.path.clone(),
                    })
                    .collect(),
            },
            files: Arc::clone(&node.files) as Arc<dyn FileTree>,
        };
        let comps = discover_package_components(&pkg_view, Some(&node.dir))?;
        env.package_components.insert(id.clone(), comps);
    }

    // Load all `.not` modules inside dependency packages (and map root entry module).
    for (id, node) in &nodes {
        let not_files: BTreeSet<String> = node
            .files
            .list_files()
            .into_iter()
            .filter(|rel| rel.ends_with(".not"))
            .collect();
        env.import_context
            .package_files
            .insert(id.clone(), not_files.clone());
        env.import_context
            .package_trees
            .insert(id.clone(), Arc::clone(&node.files) as Arc<dyn FileTree>);
        if node.is_root {
            if let Some(pkg_meta) = &node.manifest.package {
                let entry_norm = notist_core::normalize_path(&pkg_meta.entry)
                    .unwrap_or_else(|| pkg_meta.entry.clone());
                if node.files.exists(&entry_norm) {
                    env.root_entry_fs = Some(node.dir.join(&entry_norm));
                    env.import_context
                        .module_packages
                        .insert(entry_norm, id.clone());
                }
            }
            continue;
        }
        for rel in not_files {
            let Ok(source) = node.files.read_str(&rel) else {
                continue;
            };
            let module_key = env.import_context.module_key(id, &rel);
            env.import_context
                .module_packages
                .insert(module_key.clone(), id.clone());
            env.dep_modules.push(LoadedPackageModule {
                module_key,
                fs_path: node.dir.join(&rel),
                source,
                pkg_id: id.clone(),
            });
        }
    }

    Ok(env)
}

#[allow(clippy::too_many_arguments)]
fn resolve_pkg_recursive(
    pkg_id: PackageId,
    pkg_dir: PathBuf,
    manifest: Manifest,
    is_root: bool,
    git_origin: Option<(String, PathBuf)>,
    workspace_root: &Path,
    mode: ResolveMode,
    update_filter: Option<&[String]>,
    cache: &GitCache,
    lock: &mut LockFile,
    lock_dirty: &mut bool,
    nodes: &mut BTreeMap<PackageId, LoadedPkgNode>,
    visiting: &mut BTreeSet<PackageId>,
    visit_stack: &mut Vec<PackageId>,
    env: &mut ResolvedPackageEnv,
) -> Result<(), String> {
    if nodes.contains_key(&pkg_id) {
        return Ok(());
    }
    if !visiting.insert(pkg_id.clone()) {
        let start = visit_stack.iter().position(|id| id == &pkg_id).unwrap_or(0);
        let mut cycle: Vec<String> = visit_stack[start..]
            .iter()
            .map(|id| id.to_string())
            .collect();
        cycle.push(pkg_id.to_string());
        return Err(format!("cyclic package dependency: {}", cycle.join(" -> ")));
    }
    visit_stack.push(pkg_id.clone());

    env.import_context.package_prefixes.insert(
        pkg_id.clone(),
        if is_root {
            None
        } else {
            Some(pkg_id.as_str().to_owned())
        },
    );

    let mut deps_map = BTreeMap::new();
    for (alias, dep) in &manifest.dependencies {
        let resolved_child = if let Some(rel_path) = &dep.path {
            let target_raw = normalize(&pkg_dir.join(rel_path));
            let target_dir = std::fs::canonicalize(&target_raw).map_err(|e| {
                format!(
                    "dependency `{alias}` path `{}` not found: {e}",
                    target_raw.display()
                )
            })?;
            if let Some((repo_url, repo_root)) = &git_origin
                && !target_dir.starts_with(repo_root)
            {
                return Err(format!(
                    "dependency `{alias}` path `{}` escapes git repository `{repo_url}`",
                    rel_path
                ));
            }
            let child_manifest_path = target_dir.join(MANIFEST_FILE);
            let child_manifest = read_manifest(&child_manifest_path)?;
            let child_pkg = child_manifest.package.as_ref().ok_or_else(|| {
                format!(
                    "dependency `{alias}` at `{}` requires [package]",
                    child_manifest_path.display()
                )
            })?;
            let child_id = if let Some((repo_url, _)) = &git_origin {
                PackageId::git(repo_url, &child_pkg.name)
            } else {
                path_package_id(Some(workspace_root), &target_dir)
            };
            Ok((child_id, target_dir, child_manifest, git_origin.clone()))
        } else if let Some(raw_url) = &dep.git {
            let norm_url = notist_core::normalize_git_url(raw_url);
            let git_ref_spec = dep.git_ref();
            let locked_ref = LockedGitRef::from(&git_ref_spec);
            let target_name = dep.package.as_deref().unwrap_or(alias);
            let should_update = mode == ResolveMode::OnlineUpdate
                && update_filter.is_none_or(|list| {
                    list.is_empty()
                        || list.iter().any(|item| item == alias || item == target_name)
                });

            let locked_sha = if should_update {
                None
            } else {
                lock.find_git(&norm_url, &locked_ref).map(str::to_owned)
            };

            let sha_res: Result<String, String> = match (locked_sha, mode) {
                (Some(sha), _) => Ok(sha),
                (None, ResolveMode::OnlineFetch | ResolveMode::OnlineUpdate) => {
                    let sha = cache.resolve_remote_sha(raw_url, &norm_url, &git_ref_spec)?;
                    if lock.upsert_git(&norm_url, locked_ref.clone(), sha.clone()) {
                        *lock_dirty = true;
                    }
                    Ok(sha)
                }
                (None, ResolveMode::Offline) => Err(format!(
                    "git dependency `{alias}` ({norm_url}) is missing from {LOCK_FILE} in --offline mode; run `notist fetch`"
                )),
                (None, ResolveMode::CacheOnly) => Err(format!(
                    "git dependency `{alias}` ({norm_url}) is not cached locally; run `notist fetch`"
                )),
            };

            match sha_res {
                Ok(sha) => {
                    let checkout_res = if cache.is_checked_out(&norm_url, &sha) {
                        Ok(cache.checkout_dir(&norm_url, &sha))
                    } else {
                        match mode {
                            ResolveMode::OnlineFetch | ResolveMode::OnlineUpdate => {
                                cache.ensure_checkout_online(raw_url, &norm_url, &sha)
                            }
                            ResolveMode::Offline => Err(format!(
                                "git dependency `{alias}` ({norm_url}@{sha}) is not cached locally in --offline mode; run `notist fetch`"
                            )),
                            ResolveMode::CacheOnly => Err(format!(
                                "git dependency `{alias}` ({norm_url}) is not cached locally; run `notist fetch`"
                            )),
                        }
                    };
                    match checkout_res {
                        Ok(repo_dir) => {
                            let (child_dir, child_id, child_manifest) =
                                discover_git_package_dir(&repo_dir, &norm_url, alias, dep)?;
                            Ok((
                                child_id,
                                child_dir,
                                child_manifest,
                                Some((norm_url, repo_dir)),
                            ))
                        }
                        Err(msg) => Err(msg),
                    }
                }
                Err(msg) => Err(msg),
            }
        } else {
            Err(format!(
                "dependency `{alias}` must specify `path` or `git`"
            ))
        };

        match resolved_child {
            Ok((child_id, child_dir, child_manifest, child_git_origin)) => {
                let child_entry = child_manifest
                    .package
                    .as_ref()
                    .map(|p| p.entry.clone())
                    .unwrap_or_else(|| "lib.not".to_owned());
                if visiting.contains(&child_id) {
                    let start = visit_stack
                        .iter()
                        .position(|id| id == &child_id)
                        .unwrap_or(0);
                    let mut cycle: Vec<String> = visit_stack[start..]
                        .iter()
                        .map(|id| id.to_string())
                        .collect();
                    cycle.push(child_id.to_string());
                    let msg = format!("cyclic package dependency: {}", cycle.join(" -> "));
                    if mode == ResolveMode::CacheOnly {
                        env.import_context
                            .explicit_errors
                            .insert((pkg_id.clone(), alias.clone()), msg.clone());
                        env.warnings.push(msg);
                        continue;
                    }
                    visit_stack.pop();
                    visiting.remove(&pkg_id);
                    return Err(msg);
                }
                resolve_pkg_recursive(
                    child_id.clone(),
                    child_dir,
                    child_manifest,
                    false,
                    child_git_origin,
                    workspace_root,
                    mode,
                    update_filter,
                    cache,
                    lock,
                    lock_dirty,
                    nodes,
                    visiting,
                    visit_stack,
                    env,
                )?;
                deps_map.insert(alias.clone(), (child_id, child_entry));
            }
            Err(msg) if mode == ResolveMode::CacheOnly => {
                env.import_context
                    .explicit_errors
                    .insert((pkg_id.clone(), alias.clone()), msg.clone());
                env.warnings.push(msg);
            }
            Err(msg) => {
                visit_stack.pop();
                visiting.remove(&pkg_id);
                return Err(msg);
            }
        }
    }

    env.import_context.package_deps.insert(pkg_id.clone(), deps_map);
    let files = Arc::new(DiskFileTree::new(pkg_dir.clone()));
    nodes.insert(
        pkg_id.clone(),
        LoadedPkgNode {
            dir: pkg_dir,
            manifest,
            files,
            is_root,
        },
    );
    visit_stack.pop();
    visiting.remove(&pkg_id);
    Ok(())
}

/// Convenience helper for `notist fetch` and `notist update`: resolves all packages
/// in the workspace (or the nearest manifest) with the requested [`ResolveMode`].
pub fn sync_workspace_dependencies(
    start: &Path,
    config: Option<&Path>,
    mode: ResolveMode,
    cache_override: Option<&Path>,
    update_filter: Option<&[String]>,
) -> Result<Vec<ResolvedPackageEnv>, String> {
    let manifest_path = locate_manifest(start, config)?
        .ok_or_else(|| "no Notist.toml found in this directory or its ancestors".to_owned())?;
    let ws = discover_workspace(&manifest_path)?;
    let mut envs = Vec::with_capacity(ws.packages.len());
    for pkg in &ws.packages {
        let env = resolve_manifest_packages(&pkg.manifest_path, mode, cache_override, update_filter)?;
        envs.push(env);
    }
    Ok(envs)
}

/// Resolve `[[extensions]]` for a manifest file when no full `ResolvedPackageEnv`
/// is needed, while supporting both relative paths and package dependencies.
pub fn resolve_manifest_extensions(
    manifest_path: &Path,
    manifest: &Manifest,
    env: Option<&ResolvedPackageEnv>,
    vroot: &Path,
) -> Result<(Vec<ReplacementSpec>, Vec<PathBuf>), String> {
    if let Some(env) = env {
        return env.resolve_extensions(manifest_path, manifest, vroot);
    }
    let dummy = ResolvedPackageEnv::default();
    dummy.resolve_extensions(manifest_path, manifest, vroot)
}

/// Map a virtual/filesystem `Resources` package (e.g., `MemoryResources` in tests)
/// rooted at `root` if a `Notist.toml` is present, discovering components and
/// local `path` dependencies inside `resources`.
pub fn resolve_resources_root_package(
    resources: &dyn crate::Resources,
) -> Result<Option<ResolvedPackageEnv>, String> {
    let manifest_path = resources.resolve(Path::new(MANIFEST_FILE));
    if resources.kind(&manifest_path).map_err(|e| e.to_string())?
        != Some(crate::resources::ResourceKind::File)
    {
        return Ok(None);
    }
    let source = resources
        .source(&manifest_path)
        .map_err(|e| e.to_string())?;
    if source.trim().is_empty() {
        return Ok(None);
    }
    let root_manifest = crate::manifest::parse_manifest(&source, &manifest_path)?;
    if root_manifest.package.is_none() {
        return Ok(None);
    }

    fn walk_mem(
        res: &dyn crate::Resources,
        pkg_root: &Path,
        dir: &Path,
        tree: &mut notist_core::MemoryFileTree,
    ) -> Result<(), String> {
        let entries = res.entries_with_kind(dir).map_err(|e| e.to_string())?;
        for entry in entries {
            let Some(name) = entry.path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with('.') || matches!(name, "target" | "node_modules" | "notist-output") {
                continue;
            }
            let kind = match entry.kind_hint {
                Some(k) => Some(k),
                None => res.kind(&entry.path).map_err(|e| e.to_string())?,
            };
            match kind {
                Some(crate::resources::ResourceKind::Directory) => {
                    walk_mem(res, pkg_root, &entry.path, tree)?;
                }
                Some(crate::resources::ResourceKind::File) => {
                    if let Ok(rel) = entry.path.strip_prefix(pkg_root) {
                        let rel_str = rel.to_string_lossy().replace('\\', "/");
                        let bytes = res.read(&entry.path).map_err(|e| e.to_string())?;
                        tree.insert(&rel_str, bytes);
                    }
                }
                None => {}
            }
        }
        Ok(())
    }

    struct MemPkgNode {
        dir: PathBuf,
        manifest: Manifest,
        tree: Arc<notist_core::MemoryFileTree>,
        is_root: bool,
    }

    let root_dir = resources.root().to_path_buf();
    let root_pkg_id = PackageId::path(".");
    let mut env = ResolvedPackageEnv {
        root_manifest: manifest_path,
        root_dir: root_dir.clone(),
        root_entry_fs: None,
        workspace_root: root_dir.clone(),
        lock_path: root_dir.join(LOCK_FILE),
        root_pkg_id: root_pkg_id.clone(),
        import_context: PackageImportContext {
            default_package: Some(root_pkg_id.clone()),
            strict_packages: true,
            ..PackageImportContext::default()
        },
        dep_modules: Vec::new(),
        package_components: BTreeMap::new(),
        warnings: Vec::new(),
    };

    let mut nodes: BTreeMap<PackageId, MemPkgNode> = BTreeMap::new();
    let mut visiting: BTreeSet<PackageId> = BTreeSet::new();
    let mut stack: Vec<PackageId> = Vec::new();

    #[allow(clippy::too_many_arguments)]
    fn visit_mem_pkg(
        resources: &dyn crate::Resources,
        root_dir: &Path,
        pkg_id: PackageId,
        pkg_dir: PathBuf,
        manifest: Manifest,
        is_root: bool,
        nodes: &mut BTreeMap<PackageId, MemPkgNode>,
        visiting: &mut BTreeSet<PackageId>,
        stack: &mut Vec<PackageId>,
        env: &mut ResolvedPackageEnv,
    ) -> Result<(), String> {
        if nodes.contains_key(&pkg_id) {
            return Ok(());
        }
        if !visiting.insert(pkg_id.clone()) {
            return Err(format!("cyclic package dependency at `{pkg_id}`"));
        }
        stack.push(pkg_id.clone());

        env.import_context.package_prefixes.insert(
            pkg_id.clone(),
            if is_root {
                None
            } else {
                Some(pkg_id.as_str().to_owned())
            },
        );

        let mut deps_map = BTreeMap::new();
        for (alias, dep) in &manifest.dependencies {
            let Some(rel_path) = &dep.path else {
                return Err(format!(
                    "dependency `{alias}` uses non-path source which requires filesystem package resolution"
                ));
            };
            let child_dir = normalize(&pkg_dir.join(rel_path));
            let child_manifest_path = child_dir.join(MANIFEST_FILE);
            if resources
                .kind(&child_manifest_path)
                .map_err(|e| e.to_string())?
                != Some(crate::resources::ResourceKind::File)
            {
                return Err(format!(
                    "dependency `{alias}` path `{}` missing {MANIFEST_FILE}",
                    child_dir.display()
                ));
            }
            let child_src = resources
                .source(&child_manifest_path)
                .map_err(|e| e.to_string())?;
            let child_manifest = crate::manifest::parse_manifest(&child_src, &child_manifest_path)?;
            let child_pkg = child_manifest.package.as_ref().ok_or_else(|| {
                format!(
                    "dependency `{alias}` at `{}` requires [package]",
                    child_manifest_path.display()
                )
            })?;
            let child_id = if let Ok(rel_to_root) = child_dir.strip_prefix(root_dir) {
                let s = rel_to_root.to_string_lossy().replace('\\', "/");
                PackageId::path(if s.is_empty() { "." } else { &s })
            } else {
                PackageId::path(&child_dir.to_string_lossy().replace('\\', "/"))
            };
            if visiting.contains(&child_id) {
                let start = stack.iter().position(|id| id == &child_id).unwrap_or(0);
                let mut cycle: Vec<String> =
                    stack[start..].iter().map(|id| id.to_string()).collect();
                cycle.push(child_id.to_string());
                return Err(format!("cyclic package dependency: {}", cycle.join(" -> ")));
            }
            let child_entry = child_pkg.entry.clone();
            visit_mem_pkg(
                resources,
                root_dir,
                child_id.clone(),
                child_dir,
                child_manifest,
                false,
                nodes,
                visiting,
                stack,
                env,
            )?;
            deps_map.insert(alias.clone(), (child_id, child_entry));
        }

        env.import_context
            .package_deps
            .insert(pkg_id.clone(), deps_map);
        let mut tree = notist_core::MemoryFileTree::new();
        walk_mem(resources, &pkg_dir, &pkg_dir, &mut tree)?;
        nodes.insert(
            pkg_id.clone(),
            MemPkgNode {
                dir: pkg_dir,
                manifest,
                tree: Arc::new(tree),
                is_root,
            },
        );
        stack.pop();
        visiting.remove(&pkg_id);
        Ok(())
    }

    visit_mem_pkg(
        resources,
        &root_dir,
        root_pkg_id.clone(),
        root_dir.clone(),
        root_manifest,
        true,
        &mut nodes,
        &mut visiting,
        &mut stack,
        &mut env,
    )?;

    for (id, node) in &nodes {
        let pkg_meta = node.manifest.package.as_ref();
        let pkg = Package {
            id: id.clone(),
            manifest: PackageManifest {
                name: pkg_meta.map(|p| p.name.clone()).unwrap_or_default(),
                version: pkg_meta.and_then(|p| p.version.clone()),
                entry: pkg_meta
                    .map(|p| p.entry.clone())
                    .unwrap_or_else(|| "lib.not".to_owned()),
                dependencies: env
                    .import_context
                    .package_deps
                    .get(id)
                    .map(|m| m.iter().map(|(k, (v, _))| (k.clone(), v.clone())).collect())
                    .unwrap_or_default(),
                components: node
                    .manifest
                    .components
                    .iter()
                    .map(|c| ComponentOverride {
                        name: c.name.clone(),
                        path: c.path.clone(),
                    })
                    .collect(),
            },
            files: Arc::clone(&node.tree) as Arc<dyn FileTree>,
        };
        let comps = discover_package_components(&pkg, None)?;
        env.package_components.insert(id.clone(), comps);

        let not_files: BTreeSet<String> = node
            .tree
            .list_files()
            .into_iter()
            .filter(|rel| rel.ends_with(".not"))
            .collect();
        env.import_context
            .package_files
            .insert(id.clone(), not_files.clone());
        env.import_context
            .package_trees
            .insert(id.clone(), Arc::clone(&node.tree) as Arc<dyn FileTree>);

        if node.is_root {
            if let Some(pkg_meta) = pkg_meta {
                let entry_norm = notist_core::normalize_path(&pkg_meta.entry)
                    .unwrap_or_else(|| pkg_meta.entry.clone());
                if node.tree.exists(&entry_norm) {
                    env.root_entry_fs = Some(node.dir.join(&entry_norm));
                    env.import_context
                        .module_packages
                        .insert(entry_norm, id.clone());
                }
            }
        } else {
            for rel in not_files {
                let Ok(source) = node.tree.read_str(&rel) else {
                    continue;
                };
                let module_key = env.import_context.module_key(id, &rel);
                env.import_context
                    .module_packages
                    .insert(module_key.clone(), id.clone());
                env.dep_modules.push(LoadedPackageModule {
                    module_key,
                    fs_path: node.dir.join(&rel),
                    source,
                    pkg_id: id.clone(),
                });
            }
        }
    }

    Ok(Some(env))
}
