//! Native package resolution, `Notist.lock` management, system `git` fetching
//! with `$XDG_CACHE_HOME/notist/git/` caching, Cargo-style `components/` +
//! `[[component]]` discovery, and `/_notist/pkgs/<pkg-slug>/...` asset mapping.

use crate::manifest::{
    DependencySpec, GitRefSpec, MANIFEST_FILE, Manifest, ManifestCache, WorkspaceDiscovery,
    discover_workspace_with_cache, expand_workspace_members, locate_manifest,
};
use crate::resources::normalize;
use notist_core::{
    ComponentOverride, FileTree, Package, PackageId, PackageImportContext, PackageManifest,
    ReplacementSpec, package_slug,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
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
///
/// Enforces component-wise no-follow symlink rejection and the 64 MiB read size
/// cap via [`crate::resources::RootedDir`] consistently across both `exists`
/// and `read`.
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

    fn open_rooted(&self) -> Result<crate::resources::RootedDir, notist_core::ResolveError> {
        crate::resources::RootedDir::open(&self.root)
            .map_err(|err| notist_core::ResolveError::Io(err.to_string()))
    }

    /// List regular non-symlink files inside `sub_rel` (relative to package root)
    /// WITHOUT skipping dot-prefixed directories when `sub_rel` itself was
    /// explicitly declared (e.g. `[[component]] path = ".dist/chart.js"`).
    pub fn list_files_under_explicit_dir(&self, sub_rel: &str) -> Result<Vec<String>, notist_core::ResolveError> {
        let norm = notist_core::normalize_relative_path(sub_rel).map_err(|err| {
            notist_core::ResolveError::InvalidPath {
                path: sub_rel.to_owned(),
                reason: err.to_string(),
            }
        })?;
        // Verify every component of `norm` is a non-symlink directory inside `self.root`.
        let mut cur = self.root.clone();
        for seg in norm.split('/') {
            cur = cur.join(seg);
            let meta = std::fs::symlink_metadata(&cur)
                .map_err(|err| notist_core::ResolveError::Io(format!("{}: {err}", cur.display())))?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(notist_core::ResolveError::InvalidPath {
                    path: sub_rel.to_owned(),
                    reason: "explicit component asset directory must be a real non-symlink directory".to_owned(),
                });
            }
        }
        fn walk_explicit(root: &Path, dir: &Path, out: &mut Vec<String>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            paths.sort();
            for path in paths {
                let Ok(meta) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.file_type().is_symlink() {
                    continue;
                }
                if meta.is_dir() {
                    walk_explicit(root, &path, out);
                } else if meta.is_file()
                    && let Ok(rel) = path.strip_prefix(root)
                {
                    let rel_str = rel.to_string_lossy().replace('\\', "/");
                    if let Ok(canonical) = notist_core::normalize_relative_path(&rel_str) {
                        out.push(canonical);
                    }
                }
            }
        }
        let mut out = Vec::new();
        walk_explicit(&self.root, &cur, &mut out);
        out.sort();
        Ok(out)
    }
}

impl FileTree for DiskFileTree {
    fn read(&self, rel_path: &str) -> Result<Arc<[u8]>, notist_core::ResolveError> {
        let dir = self.open_rooted()?;
        let bytes = dir
            .read_bounded(rel_path, crate::resources::MAX_READ_BYTES)
            .map_err(|err| match err {
                crate::resources::RootedIoError::InvalidPath { path, reason } => {
                    notist_core::ResolveError::InvalidPath { path, reason }
                }
                crate::resources::RootedIoError::Symlink(path) => {
                    notist_core::ResolveError::InvalidPath {
                        path,
                        reason: "package files and parent directories must not be symlinks"
                            .to_owned(),
                    }
                }
                crate::resources::RootedIoError::NotRegularFile(path) => {
                    notist_core::ResolveError::InvalidPath {
                        path,
                        reason: "package files must be regular files".to_owned(),
                    }
                }
                other => notist_core::ResolveError::Io(other.to_string()),
            })?;
        Ok(Arc::from(bytes))
    }

    fn exists(&self, rel_path: &str) -> bool {
        self.open_rooted()
            .is_ok_and(|dir| dir.exists_regular_file(rel_path))
    }

    fn dir_exists(&self, rel_dir: &str) -> bool {
        self.open_rooted().is_ok_and(|dir| dir.exists_dir(rel_dir))
    }

    fn tree_identity(&self) -> Option<String> {
        Some(format!("disk:{}", self.root.display()))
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
                    // Do not claim files inside a nested Notist package (with its own Notist.toml).
                    if path.join(MANIFEST_FILE).is_file() {
                        continue;
                    }
                    walk(root, &path, out);
                } else if meta.is_file()
                    && let Ok(rel) = path.strip_prefix(root)
                {
                    let rel_str = rel.to_string_lossy().replace('\\', "/");
                    if let Ok(canonical) = notist_core::normalize_relative_path(&rel_str) {
                        out.push(canonical);
                    }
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
        let mut seen: BTreeSet<(String, LockedGitRef)> = BTreeSet::new();
        for entry in &lock.git {
            let validated_url = notist_core::validate_git_url(&entry.url).map_err(|err| {
                format!("{}: invalid locked git URL: {err}", path.display())
            })?;
            if entry.url != validated_url {
                let display_url = if entry.url.contains('@') {
                    notist_core::normalize_git_url(&entry.url)
                } else {
                    entry.url.clone()
                };
                return Err(format!(
                    "{}: non-canonical locked git URL `{display_url}` (expected `{validated_url}`)",
                    path.display(),
                ));
            }
            if !is_valid_sha40(&entry.rev) {
                return Err(format!(
                    "{}: invalid 40-char git rev `{}` for `{}`",
                    path.display(),
                    entry.rev,
                    validated_url
                ));
            }
            match &entry.git_ref {
                LockedGitRef::Default { default: false } => {
                    return Err(format!(
                        "{}: malformed git ref `{{ default = false }}` for `{validated_url}` (default must be true)",
                        path.display()
                    ));
                }
                LockedGitRef::Default { default: true } => {}
                LockedGitRef::Tag { tag } => {
                    notist_core::validate_git_ref_name(tag, "tag")
                        .map_err(|e| format!("{}: {e}", path.display()))?;
                }
                LockedGitRef::Branch { branch } => {
                    notist_core::validate_git_ref_name(branch, "branch")
                        .map_err(|e| format!("{}: {e}", path.display()))?;
                }
                LockedGitRef::Rev { rev } => {
                    notist_core::validate_git_ref_name(rev, "rev")
                        .map_err(|e| format!("{}: {e}", path.display()))?;
                    if is_valid_sha40(rev) && !rev.eq_ignore_ascii_case(&entry.rev) {
                        return Err(format!(
                            "{}: inconsistent locked rev for `{validated_url}`: explicit rev `{rev}` does not match locked commit `{}`",
                            path.display(),
                            entry.rev
                        ));
                    }
                }
            }
            if !seen.insert((entry.url.clone(), entry.git_ref.clone())) {
                return Err(format!(
                    "{}: duplicate lockfile entry for `{validated_url}` ({:?})",
                    path.display(),
                    entry.git_ref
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
        write_file_atomic(path, content.as_bytes())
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
    // Isolate fallback temp cache per-user so shared /tmp never mixes users.
    #[cfg(unix)]
    let suffix = {
        let uid = unsafe { libc::geteuid() };
        format!("notist-cache-{uid}")
    };
    #[cfg(not(unix))]
    let suffix = {
        let user = std::env::var("USERNAME")
            .or_else(|_| std::env::var("USER"))
            .unwrap_or_else(|_| "user".to_owned());
        format!("notist-cache-{}", notist_core::sanitize_slug_part(&user, "user"))
    };
    std::env::temp_dir().join(suffix).join("git")
}

/// Pure-Rust FIPS 180-4 SHA-256 digest (32 bytes).
fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity((data.len() + 9 + 63) & !63);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Strong cryptographic SHA-256 hex digest of a normalized Git repository URL.
pub fn git_url_hash(norm_url: &str) -> String {
    let digest = sha256(norm_url.as_bytes());
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

const CHECKOUT_META_VERSION: u32 = 1;

/// Host-controlled checkout cache metadata stored OUTSIDE the checked-out
/// repository tree (`checkouts/<sha>.meta.json`), so repository files can never
/// spoof, collide with, or hijack cache control markers.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct CheckoutMeta {
    version: u32,
    url: String,
    sha: String,
}

fn ensure_private_dir(path: &Path) -> Result<(), String> {
    std::fs::create_dir_all(path).map_err(|e| format!("{}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn write_file_atomic(path: &Path, content: &[u8]) -> Result<(), String> {
    let Some(parent) = path.parent() else {
        return Err(format!("{}: missing parent directory", path.display()));
    };
    std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("tmp");
    let tmp = parent.join(format!(".{file_name}.tmp-{pid}-{seq}"));
    if let Err(e) = std::fs::write(&tmp, content) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{}: {e}", tmp.display()));
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{}: {e}", path.display()));
    }
    Ok(())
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

    /// Sibling host-controlled metadata path OUTSIDE the checked-out tree:
    /// `<repo-dir>/checkouts/<sha>.meta.toml`.
    pub fn checkout_meta_path(&self, norm_url: &str, sha: &str) -> PathBuf {
        self.repo_dir(norm_url)
            .join("checkouts")
            .join(format!("{sha}.meta.toml"))
    }

    pub fn is_checked_out(&self, norm_url: &str, sha: &str) -> bool {
        let checkout = self.checkout_dir(norm_url, sha);
        let Ok(dir_meta) = std::fs::symlink_metadata(&checkout) else {
            return false;
        };
        if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
            return false;
        }
        let meta_path = self.checkout_meta_path(norm_url, sha);
        let Ok(file_meta) = std::fs::symlink_metadata(&meta_path) else {
            return false;
        };
        if file_meta.file_type().is_symlink() || !file_meta.is_file() {
            return false;
        }
        let Ok(text) = std::fs::read_to_string(&meta_path) else {
            return false;
        };
        let Ok(meta) = toml::from_str::<CheckoutMeta>(&text) else {
            return false;
        };
        meta.version == CHECKOUT_META_VERSION && meta.url == norm_url && meta.sha == sha
    }

    fn sanitize_arg_for_log(arg: &str) -> String {
        if arg.contains("://") || (arg.contains('@') && arg.contains(':')) {
            notist_core::normalize_git_url(arg)
        } else {
            arg.to_owned()
        }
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
            let safe_args: Vec<String> = args.iter().map(|a| Self::sanitize_arg_for_log(a)).collect();
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            return Err(format!(
                "git {} failed: {}{}",
                safe_args.join(" "),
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
        notist_core::validate_git_url(raw_url).map_err(|e| e.to_string())?;
        ensure_private_dir(&self.root)?;
        let bare = self.bare_dir(norm_url);
        if bare.join("HEAD").is_file() {
            let _ = Self::run_git(
                &[
                    "-C",
                    &bare.to_string_lossy(),
                    "remote",
                    "set-url",
                    "origin",
                    "--",
                    raw_url,
                ],
                &[],
            );
            return Ok(bare);
        }
        if let Some(parent) = bare.parent() {
            ensure_private_dir(parent)?;
        }
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = bare.with_file_name(format!(".tmp-repo-{}-{seq}.git", std::process::id()));
        if tmp.exists() {
            let _ = std::fs::remove_dir_all(&tmp);
        }
        let res = Self::run_git(&["clone", "--bare", "--", raw_url, &tmp.to_string_lossy()], &[]);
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
        notist_core::validate_git_url(raw_url).map_err(|e| e.to_string())?;
        match git_ref {
            GitRefSpec::Tag(tag) => {
                notist_core::validate_git_ref_name(tag, "tag").map_err(|e| e.to_string())?;
                let peeled = format!("refs/tags/{tag}^{{}}");
                let direct = format!("refs/tags/{tag}");
                let out = Self::run_git(&["ls-remote", "--", raw_url, &peeled, &direct], &[])?;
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
                    .ok_or_else(|| format!("git tag `{tag}` not found in `{norm_url}`"))
            }
            GitRefSpec::Branch(branch) => {
                notist_core::validate_git_ref_name(branch, "branch")
                    .map_err(|e| e.to_string())?;
                let target = format!("refs/heads/{branch}");
                let out = Self::run_git(&["ls-remote", "--", raw_url, &target], &[])?;
                out.lines()
                    .find_map(|line| {
                        let (sha, r) = line.split_once('\t')?;
                        (r.trim() == target && is_valid_sha40(sha.trim()))
                            .then(|| sha.trim().to_owned())
                    })
                    .ok_or_else(|| format!("git branch `{branch}` not found in `{norm_url}`"))
            }
            GitRefSpec::Default => {
                let out = Self::run_git(&["ls-remote", "--", raw_url, "HEAD"], &[])?;
                out.lines()
                    .find_map(|line| {
                        let (sha, r) = line.split_once('\t')?;
                        (r.trim() == "HEAD" && is_valid_sha40(sha.trim()))
                            .then(|| sha.trim().to_owned())
                    })
                    .ok_or_else(|| format!("failed to resolve default HEAD for `{norm_url}`"))
            }
            GitRefSpec::Rev(rev) => {
                notist_core::validate_git_ref_name(rev, "rev").map_err(|e| e.to_string())?;
                let bare = self.ensure_bare_repo(raw_url, norm_url)?;
                let rev_commit = format!("{rev}^{{commit}}");
                if is_valid_sha40(rev)
                    && let Ok(sha) = Self::run_git(
                        &["-C", &bare.to_string_lossy(), "rev-parse", "--verify", &rev_commit],
                        &[],
                    )
                {
                    let sha = sha.trim().to_owned();
                    if is_valid_sha40(&sha) && sha.eq_ignore_ascii_case(rev) {
                        return Ok(sha);
                    }
                }
                if Self::run_git(
                    &["-C", &bare.to_string_lossy(), "fetch", "origin", "--", rev],
                    &[],
                )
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
                    if is_valid_sha40(rev) && !sha.eq_ignore_ascii_case(rev) {
                        return Err(format!(
                            "resolved commit `{sha}` does not match explicit rev `{rev}` for `{norm_url}`"
                        ));
                    }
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
        if self.is_checked_out(norm_url, sha) {
            return Ok(checkout);
        }
        ensure_private_dir(&self.root)?;
        let bare = self.ensure_bare_repo(raw_url, norm_url)?;
        let bare_str = bare.to_string_lossy().into_owned();
        let commit_obj = format!("{sha}^{{commit}}");
        if Self::run_git(&["-C", &bare_str, "cat-file", "-e", &commit_obj], &[]).is_err() {
            if Self::run_git(&["-C", &bare_str, "fetch", "origin", "--", sha], &[]).is_err() {
                Self::run_git(
                    &["-C", &bare_str, "fetch", "--all", "--tags", "--prune"],
                    &[],
                )?;
            }
            Self::run_git(&["-C", &bare_str, "cat-file", "-e", &commit_obj], &[])?;
        }

        if let Some(parent) = checkout.parent() {
            ensure_private_dir(parent)?;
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
            // NEVER write any host control marker inside `tmp_dir`!
            Ok(())
        })();
        let _ = std::fs::remove_file(&tmp_index);
        if let Err(err) = res {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(err);
        }

        // If a broken/corrupted checkout directory exists without valid sibling
        // metadata, clear it before publishing the verified tree.
        if checkout.exists() && !self.is_checked_out(norm_url, sha) {
            let _ = std::fs::remove_dir_all(&checkout);
            let _ = std::fs::remove_file(self.checkout_meta_path(norm_url, sha));
        }

        if let Err(err) = std::fs::rename(&tmp_dir, &checkout) {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            if !self.is_checked_out(norm_url, sha) {
                return Err(format!("{}: {err}", checkout.display()));
            }
            return Ok(checkout);
        }

        let meta = CheckoutMeta {
            version: CHECKOUT_META_VERSION,
            url: norm_url.to_owned(),
            sha: sha.to_owned(),
        };
        let meta_content = toml::to_string_pretty(&meta)
            .map_err(|e| format!("failed to encode checkout metadata: {e}"))?;
        let meta_path = self.checkout_meta_path(norm_url, sha);
        write_file_atomic(&meta_path, meta_content.as_bytes())?;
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
    ///
    /// Guarantees that every explicit `[[component]]` entry (including entries in
    /// dot-prefixed directories such as `.dist/chart.js`) is both validated and
    /// present in the returned file list.
    pub fn collect_assets_for(
        &self,
        used_component_names: &[&str],
    ) -> Result<Vec<(String, String)>, String> {
        let mut dir_roots: BTreeSet<String> = BTreeSet::new();
        let mut required_entries: BTreeSet<String> = BTreeSet::new();

        for &name in used_component_names {
            let Some(comp) = self.by_name.get(name) else {
                continue;
            };
            required_entries.insert(comp.pkg_entry_rel.clone());
            if let Some(dir) = &comp.pkg_asset_dir {
                dir_roots.insert(dir.clone());
            }
        }

        let mut all_pkg_files = BTreeSet::new();
        if let Some(files) = &self.files
            && !dir_roots.is_empty()
        {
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
            // Explicit `[[component]]` asset roots may live under dot-prefixed
            // or otherwise filtered directories (e.g. `.dist/chart.js`). Enumerate
            // them directly from the rooted disk tree when present.
            if let Some(fs_root) = &self.fs_root {
                let disk = DiskFileTree::new(fs_root.clone());
                for dir in &dir_roots {
                    let is_filtered_dir = dir.split('/').any(|seg| {
                        seg.starts_with('.')
                            || matches!(seg, "target" | "node_modules" | "notist-output")
                    });
                    if is_filtered_dir {
                        for rel in disk
                            .list_files_under_explicit_dir(dir)
                            .map_err(|e| format!("package `{}` component dir `{dir}`: {e}", self.pkg_name))?
                        {
                            all_pkg_files.insert(rel);
                        }
                    }
                }
            }
        }

        for entry_rel in &required_entries {
            if let Some(files) = &self.files
                && !files.exists(entry_rel)
            {
                return Err(format!(
                    "package `{}` component entry `{entry_rel}` does not exist or is unreadable",
                    self.pkg_name
                ));
            }
            all_pkg_files.insert(entry_rel.clone());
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
/// overrides for `pkg`, failing on ambiguity, missing `[[component]]` path, duplicate
/// overrides, or Custom Element tag collisions (e.g. `Chart` vs `chart`).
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

    let mut seen_overrides = BTreeSet::new();
    for override_entry in &pkg.manifest.components {
        if !seen_overrides.insert(override_entry.name.clone()) {
            return Err(format!(
                "package `{}` declares duplicate [[component]] override for `{}`",
                pkg.manifest.name, override_entry.name
            ));
        }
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

    // Enforce unique Custom Element tag -> component entry mapping (`O2`).
    let mut tag_owners: BTreeMap<String, (&str, &str)> = BTreeMap::new();
    for comp in by_name.values() {
        if let Some(&(prev_name, prev_entry)) = tag_owners.get(&comp.tag) {
            return Err(format!(
                "package `{}` has Custom Element tag collision `{}` between component `{prev_name}` (`{prev_entry}`) and `{}` (`{}`)",
                pkg.manifest.name, comp.tag, comp.name, comp.pkg_entry_rel
            ));
        }
        tag_owners.insert(comp.tag.clone(), (&comp.name, &comp.pkg_entry_rel));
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
    /// Resolved 40-char git commit SHA for each git-sourced package in this graph.
    pub package_commits: BTreeMap<PackageId, String>,
    /// Manifest (`Notist.toml`) path for each disk-backed package in this graph
    /// (used for SSG file watching and manifest invalidation).
    pub package_manifests: BTreeMap<PackageId, PathBuf>,
    /// Non-fatal diagnostics (only populated in `ResolveMode::CacheOnly` for LSP).
    pub warnings: Vec<String>,
}

impl ResolvedPackageEnv {
    /// Unique direct dependency by declared package name, independent of import aliases.
    /// Ambiguous package identities require explicit host selection.
    pub fn dependency_entry(&self, name: &str) -> Option<String> {
        let mut entries = self
            .import_context
            .package_deps
            .get(&self.root_pkg_id)?
            .values()
            .filter(|(id, _)| {
                self.package_components
                    .get(id)
                    .is_some_and(|pkg| pkg.pkg_name == name)
            })
            .map(|(id, entry)| id.module_path(entry));
        let first = entries.next()?;
        entries.all(|entry| entry == first).then_some(first)
    }

    /// Direct dependency alias -> canonical entry module path mapping for the root package.
    pub fn dependency_entries(&self) -> BTreeMap<String, String> {
        self.import_context
            .package_deps
            .get(&self.root_pkg_id)
            .map(|deps| {
                deps.iter()
                    .map(|(alias, (id, entry))| (alias.clone(), id.module_path(entry)))
                    .collect()
            })
            .unwrap_or_default()
    }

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
        Some(self.package_fs_root(pkg_id)?.join(rel))
    }

    /// Real filesystem root directory of a disk-backed package.
    pub fn package_fs_root(&self, pkg_id: &PackageId) -> Option<&Path> {
        self.package_components
            .get(pkg_id)?
            .fs_root
            .as_deref()
    }

    /// Resolve all `[[extensions]]` replacement rules from `manifest` into
    /// structured [`crate::ResolvedReplacement`] values covering all four
    /// endpoint combinations (`local->local`, `local->pkg`, `pkg->local`,
    /// `pkg->pkg`) plus built-in `notist` targets.
    pub fn resolve_structured_extensions(
        &self,
        manifest_path: &Path,
        manifest: &Manifest,
    ) -> Result<Vec<crate::ResolvedReplacement>, String> {
        let base_dir = manifest_path.parent().unwrap_or(Path::new("."));
        let mut out = Vec::with_capacity(manifest.extensions.len());
        for (idx, ext) in manifest.extensions.iter().enumerate() {
            if ext.kind != "replace" {
                return Err(format!(
                    "{}: extension #{idx}: unsupported kind `{}` (expected \"replace\")",
                    manifest_path.display(),
                    ext.kind
                ));
            }
            let (from, from_name) = self.resolve_endpoint(
                manifest_path,
                idx,
                "from",
                &ext.from,
                &ext.imports,
                base_dir,
            )?;
            let (to, to_name) = self.resolve_endpoint(
                manifest_path,
                idx,
                "to",
                &ext.to,
                &ext.imports,
                base_dir,
            )?;
            out.push(crate::ResolvedReplacement {
                from,
                from_name,
                to,
                to_name,
            });
        }
        Ok(out)
    }

    /// Lenient variant for `ResolveMode::CacheOnly` (LSP): resolves every healthy
    /// extension rule while collecting per-rule errors without discarding healthy
    /// extensions or packages.
    pub fn resolve_structured_extensions_lenient(
        &self,
        manifest_path: &Path,
        manifest: &Manifest,
    ) -> (Vec<crate::ResolvedReplacement>, Vec<String>) {
        let base_dir = manifest_path.parent().unwrap_or(Path::new("."));
        let mut out = Vec::with_capacity(manifest.extensions.len());
        let mut errors = Vec::new();
        for (idx, ext) in manifest.extensions.iter().enumerate() {
            if ext.kind != "replace" {
                errors.push(format!(
                    "{}: extension #{idx}: unsupported kind `{}` (expected \"replace\")",
                    manifest_path.display(),
                    ext.kind
                ));
                continue;
            }
            let from = self.resolve_endpoint(
                manifest_path,
                idx,
                "from",
                &ext.from,
                &ext.imports,
                base_dir,
            );
            let to = self.resolve_endpoint(
                manifest_path,
                idx,
                "to",
                &ext.to,
                &ext.imports,
                base_dir,
            );
            match (from, to) {
                (Ok((from, from_name)), Ok((to, to_name))) => {
                    out.push(crate::ResolvedReplacement {
                        from,
                        from_name,
                        to,
                        to_name,
                    });
                }
                (Err(e1), Err(e2)) => {
                    errors.push(e1);
                    errors.push(e2);
                }
                (Err(e), Ok(_)) | (Ok(_), Err(e)) => {
                    errors.push(e);
                }
            }
        }
        (out, errors)
    }

    /// Resolve `[[extensions]]` replacement rules from a manifest into `ReplacementSpec`s
    /// relative to `vroot`, returning `(specs, extra_fs_seeds)`.
    pub fn resolve_extensions(
        &self,
        manifest_path: &Path,
        manifest: &Manifest,
        vroot: &Path,
    ) -> Result<(Vec<ReplacementSpec>, Vec<PathBuf>), String> {
        let structured = self.resolve_structured_extensions(manifest_path, manifest)?;
        let mut fs_seeds = Vec::new();
        let mut specs = Vec::with_capacity(structured.len());
        for rule in &structured {
            for p in rule.local_files() {
                fs_seeds.push(p.clone());
            }
            specs.push(rule.to_spec(vroot));
        }
        Ok((specs, fs_seeds))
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

    fn resolve_endpoint(
        &self,
        manifest_path: &Path,
        idx: usize,
        field: &str,
        spec: &str,
        imports: &BTreeMap<String, String>,
        base_dir: &Path,
    ) -> Result<(crate::ReplacementEndpoint, String), String> {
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
            return Ok((crate::ReplacementEndpoint::BuiltinNotist, name.to_owned()));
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
            Ok((crate::ReplacementEndpoint::LocalFile(canon), name.to_owned()))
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
            Ok((
                crate::ReplacementEndpoint::PackageModule(mod_key),
                name.to_owned(),
            ))
        }
    }
}

#[derive(Debug, Clone)]
struct LoadedPkgNode {
    dir: PathBuf,
    manifest: Manifest,
    files: Arc<DiskFileTree>,
    is_root: bool,
    git_commit: Option<String>,
    dep_chain: Vec<String>,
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
    manifest_cache: &mut ManifestCache,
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
            let (_, manifest_arc) = manifest_cache.read(&manifest_path)?;
            let manifest = (*manifest_arc).clone();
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
        // Derive deterministic package name independent of caller alias (`R4`).
        let fallback_name = dep
            .package
            .as_deref()
            .or_else(|| norm_sub.rsplit('/').next())
            .unwrap_or("pkg")
            .to_owned();
        let manifest = Manifest {
            package: Some(crate::manifest::PackageSection {
                name: fallback_name,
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
    let (_, root_manifest_arc) = manifest_cache.read(&root_manifest_path)?;
    let root_manifest = (*root_manifest_arc).clone();
    // Validate that no duplicate package names exist across the git workspace (`R4`).
    let mut seen_names: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut matched: Option<(PathBuf, PackageId, Manifest)> = None;

    if let Some(pkg) = &root_manifest.package {
        seen_names.insert(pkg.name.clone(), root_manifest_path.clone());
        if pkg.name == target_name {
            let id = PackageId::git(norm_url, &pkg.name);
            matched = Some((canon_repo.clone(), id, root_manifest.clone()));
        }
    }
    if let Some(ws) = &root_manifest.workspace {
        let members = expand_workspace_members(&canon_repo, &ws.members)?;
        for member_manifest_path in members {
            let (_, member_manifest_arc) = manifest_cache.read(&member_manifest_path)?;
            let member_manifest = (*member_manifest_arc).clone();
            if let Some(pkg) = &member_manifest.package {
                if let Some(prev) = seen_names.insert(pkg.name.clone(), member_manifest_path.clone())
                    && prev != member_manifest_path
                {
                    return Err(format!(
                        "git repository `{norm_url}` defines duplicate package `{}` at `{}` and `{}`",
                        pkg.name,
                        prev.display(),
                        member_manifest_path.display()
                    ));
                }
                if pkg.name == target_name && matched.is_none() {
                    let member_dir = member_manifest_path
                        .parent()
                        .unwrap_or(&canon_repo)
                        .to_path_buf();
                    let id = PackageId::git(norm_url, &pkg.name);
                    matched = Some((member_dir, id, member_manifest));
                }
            }
        }
    }

    if let Some(found) = matched {
        return Ok(found);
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
    let mut manifest_cache = ManifestCache::new();
    resolve_manifest_packages_cached(
        manifest_path,
        mode,
        cache_override,
        update_filter,
        None,
        &mut manifest_cache,
    )
}

/// Resolve all dependencies using a shared [`ManifestCache`] and optional
/// pre-computed [`WorkspaceDiscovery`] so each `Notist.toml` is parsed once.
pub fn resolve_manifest_packages_cached(
    manifest_path: &Path,
    mode: ResolveMode,
    cache_override: Option<&Path>,
    update_filter: Option<&[String]>,
    ws_discovery: Option<&WorkspaceDiscovery>,
    manifest_cache: &mut ManifestCache,
) -> Result<ResolvedPackageEnv, String> {
    let canon_manifest = std::fs::canonicalize(manifest_path)
        .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    let mut early_warnings = Vec::new();
    let workspace_root = if let Some(ws) = ws_discovery {
        ws.workspace_root.clone()
    } else {
        match discover_workspace_with_cache(&canon_manifest, manifest_cache) {
            Ok(ws) => ws.workspace_root,
            Err(err) if mode == ResolveMode::CacheOnly => {
                // In LSP `CacheOnly`, a broken sibling workspace member must not
                // wipe packages for the current member.
                early_warnings.push(err);
                canon_manifest
                    .parent()
                    .unwrap_or(Path::new("."))
                    .to_path_buf()
            }
            Err(err) => return Err(err),
        }
    };
    let lock_path = workspace_root.join(LOCK_FILE);
    let mut lock = match LockFile::load(&lock_path) {
        Ok(lock) => lock,
        Err(err) if mode == ResolveMode::CacheOnly => {
            early_warnings.push(err);
            LockFile::default()
        }
        Err(err) => return Err(err),
    };
    let mut lock_dirty = false;
    let cache = match cache_override {
        Some(dir) => GitCache::new(dir.to_path_buf()),
        None => GitCache::default(),
    };
    let mut remote_cache: BTreeMap<(String, LockedGitRef), String> = BTreeMap::new();
    let mut matched_updates: BTreeSet<String> = BTreeSet::new();

    let mut env = resolve_manifest_packages_with_lock(
        &canon_manifest,
        &workspace_root,
        &lock_path,
        mode,
        update_filter,
        &cache,
        &mut lock,
        &mut lock_dirty,
        &mut remote_cache,
        &mut matched_updates,
        manifest_cache,
    )?;
    if !early_warnings.is_empty() {
        early_warnings.extend(env.warnings);
        env.warnings = early_warnings;
    }

    if mode == ResolveMode::OnlineUpdate
        && let Some(filter) = update_filter
        && !filter.is_empty()
    {
        let unmatched: Vec<&str> = filter
            .iter()
            .filter(|name| !matched_updates.contains(name.as_str()))
            .map(String::as_str)
            .collect();
        if !unmatched.is_empty() {
            return Err(format!(
                "update filter did not match any git dependency: {}",
                unmatched.join(", ")
            ));
        }
    }

    // Write `Notist.lock` atomically ONLY AFTER full graph & component validation succeeds (`O4`).
    if lock_dirty && matches!(mode, ResolveMode::OnlineFetch | ResolveMode::OnlineUpdate) {
        lock.save(&lock_path)?;
    }

    Ok(env)
}

#[allow(clippy::too_many_arguments)]
fn resolve_manifest_packages_with_lock(
    canon_manifest: &Path,
    workspace_root: &Path,
    lock_path: &Path,
    mode: ResolveMode,
    update_filter: Option<&[String]>,
    cache: &GitCache,
    lock: &mut LockFile,
    lock_dirty: &mut bool,
    remote_cache: &mut BTreeMap<(String, LockedGitRef), String>,
    matched_updates: &mut BTreeSet<String>,
    manifest_cache: &mut ManifestCache,
) -> Result<ResolvedPackageEnv, String> {
    let (_, root_manifest_arc) = manifest_cache.read(canon_manifest)?;
    let root_manifest_parsed = (*root_manifest_arc).clone();
    let root_dir = canon_manifest
        .parent()
        .ok_or("manifest has no parent directory")?
        .to_path_buf();
    let root_pkg_id = path_package_id(Some(workspace_root), &root_dir);
    let root_label = root_manifest_parsed
        .package
        .as_ref()
        .map(|p| p.name.clone())
        .unwrap_or_else(|| root_pkg_id.to_string());

    let mut env = ResolvedPackageEnv {
        root_manifest: canon_manifest.to_path_buf(),
        root_dir: root_dir.clone(),
        root_entry_fs: None,
        workspace_root: workspace_root.to_path_buf(),
        lock_path: lock_path.to_path_buf(),
        root_pkg_id: root_pkg_id.clone(),
        import_context: PackageImportContext {
            default_package: Some(root_pkg_id.clone()),
            strict_packages: true,
            ..PackageImportContext::default()
        },
        dep_modules: Vec::new(),
        package_components: BTreeMap::new(),
        package_commits: BTreeMap::new(),
        package_manifests: BTreeMap::new(),
        warnings: Vec::new(),
    };

    let mut nodes: BTreeMap<PackageId, LoadedPkgNode> = BTreeMap::new();
    let mut visiting: BTreeSet<PackageId> = BTreeSet::new();
    let mut visit_stack: Vec<PackageId> = Vec::new();
    let mut chain_stack: Vec<String> = vec![root_label];

    resolve_pkg_recursive(
        root_pkg_id.clone(),
        root_dir.clone(),
        root_manifest_parsed,
        true,
        None,
        None,
        workspace_root,
        mode,
        update_filter,
        cache,
        lock,
        lock_dirty,
        remote_cache,
        matched_updates,
        manifest_cache,
        &mut nodes,
        &mut visiting,
        &mut visit_stack,
        &mut chain_stack,
        &mut env,
    )?;

    // Discover & validate components on every loaded package (including root package).
    for (id, node) in &nodes {
        if let Some(commit) = &node.git_commit {
            env.package_commits.insert(id.clone(), commit.clone());
        }
        let pkg_manifest_path = node.dir.join(MANIFEST_FILE);
        if pkg_manifest_path.is_file() {
            env.package_manifests.insert(id.clone(), pkg_manifest_path);
        }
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
        match discover_package_components(&pkg_view, Some(&node.dir)) {
            Ok(comps) => {
                env.package_components.insert(id.clone(), comps);
            }
            Err(err) if mode == ResolveMode::CacheOnly => {
                env.warnings.push(err);
                let pkg_slug = package_slug(id, &pkg_view.manifest.name);
                env.package_components.insert(
                    id.clone(),
                    PackageComponents {
                        pkg_id: id.clone(),
                        pkg_name: pkg_view.manifest.name.clone(),
                        mount_prefix: format!("_notist/pkgs/{pkg_slug}"),
                        pkg_slug,
                        by_name: BTreeMap::new(),
                        fs_root: Some(node.dir.clone()),
                        files: Some(Arc::clone(&node.files) as Arc<dyn FileTree>),
                    },
                );
            }
            Err(err) => return Err(err),
        }
    }

    // Load all `.not` modules inside dependency packages (and register structured module origins).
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
                    if let Err(e) = env.import_context.register_package_module(id, &entry_norm) {
                        if mode == ResolveMode::CacheOnly {
                            env.warnings.push(e.to_string());
                        } else {
                            return Err(e.to_string());
                        }
                    }
                }
            }
            continue;
        }
        for rel in not_files {
            let source = match node.files.read_str(&rel) {
                Ok(src) => src,
                Err(_) => continue,
            };
            let module_key = match env.import_context.register_package_module(id, &rel) {
                Ok(key) => key,
                Err(e) if mode == ResolveMode::CacheOnly => {
                    env.warnings.push(e.to_string());
                    continue;
                }
                Err(e) => return Err(e.to_string()),
            };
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
    git_commit: Option<String>,
    workspace_root: &Path,
    mode: ResolveMode,
    update_filter: Option<&[String]>,
    cache: &GitCache,
    lock: &mut LockFile,
    lock_dirty: &mut bool,
    remote_cache: &mut BTreeMap<(String, LockedGitRef), String>,
    matched_updates: &mut BTreeSet<String>,
    manifest_cache: &mut ManifestCache,
    nodes: &mut BTreeMap<PackageId, LoadedPkgNode>,
    visiting: &mut BTreeSet<PackageId>,
    visit_stack: &mut Vec<PackageId>,
    chain_stack: &mut Vec<String>,
    env: &mut ResolvedPackageEnv,
) -> Result<(), String> {
    if let Some(existing) = nodes.get(&pkg_id) {
        // V1 Single-Version Strategy (`R4`):
        // Same normalized source + package name resolving to two different
        // commits or canonical directories MUST fail with a clear conflict
        // diagnostic showing BOTH dependency chains!
        if existing.git_commit != git_commit || existing.dir != pkg_dir {
            let first_desc = existing
                .git_commit
                .as_deref()
                .map(|c| format!("commit `{c}`"))
                .unwrap_or_else(|| format!("directory `{}`", existing.dir.display()));
            let second_desc = git_commit
                .as_deref()
                .map(|c| format!("commit `{c}`"))
                .unwrap_or_else(|| format!("directory `{}`", pkg_dir.display()));
            return Err(format!(
                "version conflict for package `{pkg_id}`:\n  first resolved to {first_desc} via: {}\n  also resolved to {second_desc} via: {}\nNotist v1 allows only a single commit/version per package in one workspace graph.",
                existing.dep_chain.join(" -> "),
                chain_stack.join(" -> "),
            ));
        }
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
        // Isolate per-edge resolution so `CacheOnly` mode never aborts unrelated edges via `?`.
        let resolved_child: Result<
            (
                PackageId,
                PathBuf,
                Manifest,
                Option<(String, PathBuf)>,
                Option<String>,
                String,
            ),
            String,
        > = (|| {
            if let Some(rel_path) = &dep.path {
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
                let (_, child_manifest_arc) = manifest_cache.read(&child_manifest_path)?;
                let child_manifest = (*child_manifest_arc).clone();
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
                let edge_label = format!("{alias} (path `{rel_path}`) -> {}", child_pkg.name);
                Ok((
                    child_id,
                    target_dir,
                    child_manifest,
                    git_origin.clone(),
                    git_commit.clone(),
                    edge_label,
                ))
            } else if let Some(raw_url) = &dep.git {
                let norm_url = notist_core::validate_git_url(raw_url).map_err(|e| e.to_string())?;
                let git_ref_spec = dep.git_ref();
                match &git_ref_spec {
                    GitRefSpec::Tag(t) => {
                        notist_core::validate_git_ref_name(t, "tag").map_err(|e| e.to_string())?;
                    }
                    GitRefSpec::Branch(b) => {
                        notist_core::validate_git_ref_name(b, "branch")
                            .map_err(|e| e.to_string())?;
                    }
                    GitRefSpec::Rev(r) => {
                        notist_core::validate_git_ref_name(r, "rev").map_err(|e| e.to_string())?;
                    }
                    GitRefSpec::Default => {}
                }
                let locked_ref = LockedGitRef::from(&git_ref_spec);
                let target_name = dep.package.as_deref().unwrap_or(alias);
                let ref_desc = match &git_ref_spec {
                    GitRefSpec::Tag(t) => format!("tag `{t}`"),
                    GitRefSpec::Branch(b) => format!("branch `{b}`"),
                    GitRefSpec::Rev(r) => format!("rev `{r}`"),
                    GitRefSpec::Default => "default HEAD".to_owned(),
                };
                let should_update = mode == ResolveMode::OnlineUpdate
                    && update_filter.is_none_or(|list| {
                        let matched = list.is_empty()
                            || list
                                .iter()
                                .any(|item| item == alias || item == target_name);
                        if matched {
                            for item in list {
                                if item == alias || item == target_name {
                                    matched_updates.insert(item.clone());
                                }
                            }
                        }
                        matched
                    });

                let existing_locked = lock.find_git(&norm_url, &locked_ref).map(str::to_owned);
                // Strict explicit 40-char rev vs `Notist.lock` consistency check (`O4`):
                // NEVER let `Notist.lock` silently override an explicit full 40-hex `rev`!
                if let GitRefSpec::Rev(explicit_rev) = &git_ref_spec
                    && is_valid_sha40(explicit_rev)
                    && let Some(locked_sha) = &existing_locked
                    && !locked_sha.eq_ignore_ascii_case(explicit_rev)
                {
                    return Err(format!(
                        "lockfile mismatch for git dependency `{alias}` ({norm_url}): manifest pins explicit rev `{explicit_rev}` but {LOCK_FILE} records `{locked_sha}`"
                    ));
                }

                let locked_sha = if should_update {
                    None
                } else {
                    existing_locked
                };

                let sha: String = match (locked_sha, mode) {
                    (Some(sha), _) => sha,
                    (None, ResolveMode::OnlineFetch | ResolveMode::OnlineUpdate) => {
                        let cache_key = (norm_url.clone(), locked_ref.clone());
                        let sha = if let Some(cached) = remote_cache.get(&cache_key) {
                            cached.clone()
                        } else {
                            let resolved =
                                cache.resolve_remote_sha(raw_url, &norm_url, &git_ref_spec)?;
                            remote_cache.insert(cache_key, resolved.clone());
                            resolved
                        };
                        if lock.upsert_git(&norm_url, locked_ref.clone(), sha.clone()) {
                            *lock_dirty = true;
                        }
                        sha
                    }
                    (None, ResolveMode::Offline) => {
                        return Err(format!(
                            "git dependency `{alias}` ({norm_url}) is missing from {LOCK_FILE} in --offline mode; run `notist fetch`"
                        ));
                    }
                    (None, ResolveMode::CacheOnly) => {
                        return Err(format!(
                            "git dependency `{alias}` ({norm_url}) is not cached locally; run `notist fetch`"
                        ));
                    }
                };

                let repo_dir = if cache.is_checked_out(&norm_url, &sha) {
                    cache.checkout_dir(&norm_url, &sha)
                } else {
                    match mode {
                        ResolveMode::OnlineFetch | ResolveMode::OnlineUpdate => {
                            cache.ensure_checkout_online(raw_url, &norm_url, &sha)?
                        }
                        ResolveMode::Offline => {
                            return Err(format!(
                                "git dependency `{alias}` ({norm_url}@{sha}) is not cached locally in --offline mode; run `notist fetch`"
                            ));
                        }
                        ResolveMode::CacheOnly => {
                            return Err(format!(
                                "git dependency `{alias}` ({norm_url}) is not cached locally; run `notist fetch`"
                            ));
                        }
                    }
                };

                let (child_dir, child_id, child_manifest) =
                    discover_git_package_dir(&repo_dir, &norm_url, alias, dep, manifest_cache)?;
                let child_name = child_manifest
                    .package
                    .as_ref()
                    .map(|p| p.name.as_str())
                    .unwrap_or(target_name);
                let edge_label = format!("{alias} ({ref_desc}) -> {child_name}");
                Ok((
                    child_id,
                    child_dir,
                    child_manifest,
                    Some((norm_url, repo_dir)),
                    Some(sha),
                    edge_label,
                ))
            } else {
                Err(format!(
                    "dependency `{alias}` must specify `path` or `git`"
                ))
            }
        })();

        match resolved_child {
            Ok((child_id, child_dir, child_manifest, child_git_origin, child_git_commit, edge_label)) => {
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
                chain_stack.push(edge_label);
                let rec = resolve_pkg_recursive(
                    child_id.clone(),
                    child_dir,
                    child_manifest,
                    false,
                    child_git_origin,
                    child_git_commit,
                    workspace_root,
                    mode,
                    update_filter,
                    cache,
                    lock,
                    lock_dirty,
                    remote_cache,
                    matched_updates,
                    manifest_cache,
                    nodes,
                    visiting,
                    visit_stack,
                    chain_stack,
                    env,
                );
                chain_stack.pop();
                match rec {
                    Ok(()) => {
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
            git_commit,
            dep_chain: chain_stack.clone(),
        },
    );
    visit_stack.pop();
    visiting.remove(&pkg_id);
    Ok(())
}

/// Convenience helper for `notist fetch` and `notist update`: resolves all packages
/// in the workspace (or the nearest manifest) transactionally against a single
/// workspace `Notist.lock`, writing it atomically ONCE only after every member
/// graph and component table validates cleanly.
pub fn sync_workspace_dependencies(
    start: &Path,
    config: Option<&Path>,
    mode: ResolveMode,
    cache_override: Option<&Path>,
    update_filter: Option<&[String]>,
) -> Result<Vec<ResolvedPackageEnv>, String> {
    let manifest_path = locate_manifest(start, config)?
        .ok_or_else(|| "no Notist.toml found in this directory or its ancestors".to_owned())?;
    let mut manifest_cache = ManifestCache::new();
    let ws = discover_workspace_with_cache(&manifest_path, &mut manifest_cache)?;
    let lock_path = ws.workspace_root.join(LOCK_FILE);
    let mut lock = LockFile::load(&lock_path)?;
    let mut lock_dirty = false;
    let cache = match cache_override {
        Some(dir) => GitCache::new(dir.to_path_buf()),
        None => GitCache::default(),
    };
    let mut remote_cache: BTreeMap<(String, LockedGitRef), String> = BTreeMap::new();
    let mut matched_updates: BTreeSet<String> = BTreeSet::new();

    let mut envs = Vec::with_capacity(ws.packages.len());
    for pkg in &ws.packages {
        let canon = std::fs::canonicalize(&pkg.manifest_path)
            .map_err(|e| format!("{}: {e}", pkg.manifest_path.display()))?;
        let env = resolve_manifest_packages_with_lock(
            &canon,
            &ws.workspace_root,
            &lock_path,
            mode,
            update_filter,
            &cache,
            &mut lock,
            &mut lock_dirty,
            &mut remote_cache,
            &mut matched_updates,
            &mut manifest_cache,
        )?;
        envs.push(env);
    }

    if mode == ResolveMode::OnlineUpdate
        && let Some(filter) = update_filter
        && !filter.is_empty()
    {
        let unmatched: Vec<&str> = filter
            .iter()
            .filter(|name| !matched_updates.contains(name.as_str()))
            .map(String::as_str)
            .collect();
        if !unmatched.is_empty() {
            return Err(format!(
                "update filter did not match any git dependency: {}",
                unmatched.join(", ")
            ));
        }
    }

    if lock_dirty && matches!(mode, ResolveMode::OnlineFetch | ResolveMode::OnlineUpdate) {
        lock.save(&lock_path)?;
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
                    if res
                        .kind(&entry.path.join(MANIFEST_FILE))
                        .map_err(|e| e.to_string())?
                        == Some(crate::resources::ResourceKind::File)
                    {
                        continue;
                    }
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
        package_commits: BTreeMap::new(),
        package_manifests: BTreeMap::new(),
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
        // Also populate explicit `[[component]]` paths (and their asset dirs)
        // even when located inside dot-prefixed directories like `.dist/`.
        for comp in &manifest.components {
            if let Some(norm) = notist_core::normalize_path(&comp.path) {
                let comp_fs = pkg_dir.join(&norm);
                if let Ok(bytes) = resources.read(&comp_fs) {
                    tree.insert(&norm, bytes);
                }
                if let Some((dir, _)) = norm.rsplit_once('/') {
                    let dir_fs = pkg_dir.join(dir);
                    if let Ok(entries) = resources.entries_with_kind(&dir_fs) {
                        for entry in entries {
                            if let Ok(rel) = entry.path.strip_prefix(&pkg_dir)
                                && let Ok(bytes) = resources.read(&entry.path)
                            {
                                tree.insert(&rel.to_string_lossy().replace('\\', "/"), bytes);
                            }
                        }
                    }
                }
            }
        }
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
                        .register_package_module(id, &entry_norm)
                        .map_err(|e| e.to_string())?;
                }
            }
        } else {
            for rel in not_files {
                let Ok(source) = node.tree.read_str(&rel) else {
                    continue;
                };
                let module_key = env
                    .import_context
                    .register_package_module(id, &rel)
                    .map_err(|e| e.to_string())?;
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
