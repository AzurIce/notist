//! Read-only logical resources. Async hosts can prepare a MemoryResources snapshot.
use crate::{InputError, InputRead};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// A host-created, rooted reader. Paths are relative to this capability's root.
/// Implementations must enforce that boundary and bound allocation before
/// reading/copying. ResourceSession fixes the result of the first read.
pub trait ResourceReader: Send + Sync {
    fn read_bounded(&self, path: &Path, limit: usize) -> InputRead;
    /// Verify actual bytes through this same rooted capability. Implementations
    /// may stream without retaining a second full file. Failure is never proof
    /// that an output is unchanged; the default preserves bounded-reader hosts.
    fn matches_bytes(
        &self,
        path: &Path,
        expected: &[u8],
        buffer: &mut [u8],
    ) -> Result<bool, InputError> {
        if buffer.is_empty() {
            return Err(InputError::Io("empty comparison buffer".into()));
        }
        match self.read_bounded(path, expected.len()) {
            InputRead::Ready(actual) => Ok(actual.as_ref() == expected),
            InputRead::Failed(error) => Err(error),
            InputRead::Pending => Err(InputError::Unavailable),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceKind {
    File,
    Directory,
}

/// A directory entry with an optional classification hint. The hint is neither
/// an access grant nor a promise that the entry still has this type when read.
#[derive(Debug, Clone)]
pub struct ResourceEntry {
    pub path: PathBuf,
    pub kind_hint: Option<ResourceKind>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourceError {
    NotFound(PathBuf),
    InvalidUtf8(PathBuf),
    Access { path: PathBuf, message: String },
}
impl std::fmt::Display for ResourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(path) => write!(f, "resource not found: {}", path.display()),
            Self::InvalidUtf8(path) => write!(f, "resource is not UTF-8: {}", path.display()),
            Self::Access { path, message } => write!(f, "{}: {message}", path.display()),
        }
    }
}
impl std::error::Error for ResourceError {}

/// Paths are logical resource identities, never browser URLs. ResourceSession
/// caches reads within one batch. Missing entries are distinct
/// from access failures. There is no write or browser execution capability.
pub trait Resources {
    /// An absolute logical root; resolved identities must be stable on re-resolution.
    fn root(&self) -> &Path;
    /// Lexical Path root for a loaded source; this conveys no read permission.
    fn source_root(&self, path: &Path) -> PathBuf {
        if path.starts_with(self.root()) {
            self.root().into()
        } else {
            path.parent().unwrap_or(self.root()).into()
        }
    }
    fn read(&self, path: &Path) -> Result<Vec<u8>, ResourceError>;
    fn kind(&self, path: &Path) -> Result<Option<ResourceKind>, ResourceError>;
    fn entries(&self, directory: &Path) -> Result<Vec<PathBuf>, ResourceError>;
    /// Enumerate without requiring a separate kind lookup for every entry.
    /// Legacy backends retain their ordinary `entries`/`kind` behavior.
    fn entries_with_kind(&self, directory: &Path) -> Result<Vec<ResourceEntry>, ResourceError> {
        self.entries(directory).map(|entries| {
            entries
                .into_iter()
                .map(|path| ResourceEntry {
                    path,
                    kind_hint: None,
                })
                .collect()
        })
    }
    /// Capture one regular file. Classification hints never replace this
    /// operation's checks. This returns owned bytes, not a deferred source path;
    /// it does not introduce a cache or change rooted data-read permissions.
    fn capture_file(&self, path: &Path) -> Result<Vec<u8>, ResourceError> {
        match self.kind(path)? {
            Some(ResourceKind::File) => self.read(path),
            Some(ResourceKind::Directory) => Err(ResourceError::Access {
                path: self.resolve(path),
                message: "not a regular file".into(),
            }),
            None => Err(ResourceError::NotFound(self.resolve(path))),
        }
    }
    /// Explicit bounded data capability. Legacy backends remain source-only;
    /// there is intentionally no default that calls the unbounded `read`.
    fn read_root(&self, _root: &Path) -> Result<Arc<dyn ResourceReader>, InputError> {
        Err(InputError::Unavailable)
    }
    fn resolve(&self, path: &Path) -> PathBuf {
        if path.is_absolute() {
            normalize(path)
        } else {
            normalize(&self.root().join(path))
        }
    }
    fn source(&self, path: &Path) -> Result<String, ResourceError> {
        String::from_utf8(self.read(path)?)
            .map_err(|_| ResourceError::InvalidUtf8(self.resolve(path)))
    }
    /// Shared UTF-8 source text. Hosts may retain this within their input batch.
    fn source_shared(&self, path: &Path) -> Result<Arc<str>, ResourceError> {
        self.source(path).map(Arc::from)
    }
    /// Record an observed external dependency file (e.g. a `path` package data
    /// file, manifest, or component asset) for file watching and invalidation.
    fn observe_external(&self, _path: &Path) {}
}

impl<R: Resources + ?Sized> Resources for &R {
    fn root(&self) -> &Path {
        (**self).root()
    }
    fn read(&self, path: &Path) -> Result<Vec<u8>, ResourceError> {
        (**self).read(path)
    }
    fn kind(&self, path: &Path) -> Result<Option<ResourceKind>, ResourceError> {
        (**self).kind(path)
    }
    fn entries(&self, path: &Path) -> Result<Vec<PathBuf>, ResourceError> {
        (**self).entries(path)
    }
    fn entries_with_kind(&self, path: &Path) -> Result<Vec<ResourceEntry>, ResourceError> {
        (**self).entries_with_kind(path)
    }
    fn capture_file(&self, path: &Path) -> Result<Vec<u8>, ResourceError> {
        (**self).capture_file(path)
    }
    fn resolve(&self, path: &Path) -> PathBuf {
        (**self).resolve(path)
    }
    fn read_root(&self, root: &Path) -> Result<Arc<dyn ResourceReader>, InputError> {
        (**self).read_root(root)
    }
    fn source_root(&self, path: &Path) -> PathBuf {
        (**self).source_root(path)
    }
    fn source_shared(&self, path: &Path) -> Result<Arc<str>, ResourceError> {
        (**self).source_shared(path)
    }
    fn observe_external(&self, path: &Path) {
        (**self).observe_external(path);
    }
}

/// A prepared, owned resource snapshot suitable for an analysis Worker.
#[derive(Debug, Clone)]
pub struct MemoryResources {
    root: PathBuf,
    files: Arc<BTreeMap<PathBuf, Vec<u8>>>,
}
impl MemoryResources {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: normalize(&Path::new("/").join(root)),
            files: Arc::default(),
        }
    }
    pub fn insert(&mut self, path: impl AsRef<Path>, contents: impl Into<Vec<u8>>) {
        let path = self.resolve(path.as_ref());
        Arc::make_mut(&mut self.files).insert(path, contents.into());
    }
    pub fn files(&self) -> &BTreeMap<PathBuf, Vec<u8>> {
        &self.files
    }
}
impl Resources for MemoryResources {
    fn root(&self) -> &Path {
        &self.root
    }
    fn read(&self, path: &Path) -> Result<Vec<u8>, ResourceError> {
        let path = self.resolve(path);
        match self.files.get(&path) {
            Some(contents) => Ok(contents.clone()),
            None if self.kind(&path)? == Some(ResourceKind::Directory) => {
                Err(ResourceError::Access {
                    path,
                    message: "cannot read a directory".into(),
                })
            }
            None => Err(ResourceError::NotFound(path)),
        }
    }
    fn kind(&self, path: &Path) -> Result<Option<ResourceKind>, ResourceError> {
        let path = self.resolve(path);
        Ok(if self.files.contains_key(&path) {
            Some(ResourceKind::File)
        } else if path == self.root || self.files.keys().any(|file| file.starts_with(&path)) {
            Some(ResourceKind::Directory)
        } else {
            None
        })
    }
    fn entries(&self, directory: &Path) -> Result<Vec<PathBuf>, ResourceError> {
        let directory = self.resolve(directory);
        match self.kind(&directory)? {
            None => return Err(ResourceError::NotFound(directory)),
            Some(ResourceKind::File) => {
                return Err(ResourceError::Access {
                    path: directory,
                    message: "not a directory".into(),
                });
            }
            Some(ResourceKind::Directory) => {}
        }
        let mut entries = std::collections::BTreeSet::new();
        for path in self.files.keys() {
            if let Ok(relative) = path.strip_prefix(&directory)
                && let Some(first) = relative.components().next()
            {
                entries.insert(directory.join(first));
            }
        }
        Ok(entries.into_iter().collect())
    }
    fn read_root(&self, root: &Path) -> Result<Arc<dyn ResourceReader>, InputError> {
        Ok(Arc::new(MemoryReader {
            root: self.resolve(root),
            files: self.files.clone(),
        }))
    }
}

struct MemoryReader {
    root: PathBuf,
    files: Arc<BTreeMap<PathBuf, Vec<u8>>>,
}
impl MemoryReader {
    fn bytes(&self, path: &Path) -> Result<&[u8], InputError> {
        let path = within(&self.root, path)?;
        self.files.get(&path).map(Vec::as_slice).ok_or_else(|| {
            if path == self.root || self.files.keys().any(|p| p.starts_with(&path)) {
                InputError::NotFile
            } else {
                InputError::NotFound
            }
        })
    }
}
impl ResourceReader for MemoryReader {
    fn read_bounded(&self, path: &Path, limit: usize) -> InputRead {
        match self.bytes(path) {
            Ok(bytes) if bytes.len() <= limit => InputRead::Ready(Arc::from(bytes)),
            Ok(_) => InputRead::Failed(InputError::TooLarge),
            Err(error) => InputRead::Failed(error),
        }
    }
}

fn within(root: &Path, relative: &Path) -> Result<PathBuf, InputError> {
    validate_relative(relative)?;
    Ok(root.join(relative))
}

fn validate_relative(relative: &Path) -> Result<(), InputError> {
    if relative
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(InputError::AccessDenied);
    }
    Ok(())
}

/// Filesystem adapter. Its root determines relative-path resolution, not a
/// sandbox; explicit dependency paths may refer to sibling directories.
#[derive(Debug, Clone)]
pub struct FsResources {
    root: PathBuf,
}
/// An already resolved lexical filesystem identity. This carries no grant,
/// kind, metadata, or byte snapshot and never bypasses a reader capability.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResolvedPath(PathBuf);
impl ResolvedPath {
    pub fn as_path(&self) -> &Path {
        &self.0
    }
}
impl FsResources {
    pub fn new(root: impl AsRef<Path>) -> Self {
        let root = std::env::current_dir().unwrap_or_default().join(root);
        Self {
            root: normalize(&root),
        }
    }
    pub fn resolve_path(&self, path: &Path) -> ResolvedPath {
        ResolvedPath(self.resolve(path))
    }
    pub fn read_resolved(&self, path: &ResolvedPath) -> Result<Vec<u8>, ResourceError> {
        std::fs::read(path.as_path()).map_err(|e| io_error(path.0.clone(), e))
    }
    /// Check the opened object, rather than checking a path and then opening a
    /// potentially different object. Link policy belongs to the host adapter.
    pub fn capture_file_resolved(&self, path: &ResolvedPath) -> Result<Vec<u8>, ResourceError> {
        use std::io::Read;
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // Opening a FIFO must not block before checking the actual object.
            options.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
        }
        let mut file = options
            .open(path.as_path())
            .map_err(|e| io_error(path.0.clone(), e))?;
        let metadata = file.metadata().map_err(|e| io_error(path.0.clone(), e))?;
        if !metadata.is_file() {
            return Err(ResourceError::Access {
                path: path.0.clone(),
                message: "not a regular file".into(),
            });
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|e| io_error(path.0.clone(), e))?;
        Ok(bytes)
    }
    pub fn kind_resolved(
        &self,
        path: &ResolvedPath,
    ) -> Result<Option<ResourceKind>, ResourceError> {
        match std::fs::metadata(path.as_path()) {
            Ok(meta) if meta.is_file() => Ok(Some(ResourceKind::File)),
            Ok(meta) if meta.is_dir() => Ok(Some(ResourceKind::Directory)),
            Ok(_) => Err(ResourceError::Access {
                path: path.0.clone(),
                message: "not a regular file or directory".into(),
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_error(path.0.clone(), e)),
        }
    }
    pub fn entries_resolved(&self, path: &ResolvedPath) -> Result<Vec<PathBuf>, ResourceError> {
        let mut entries = std::fs::read_dir(path.as_path())
            .map_err(|e| io_error(path.0.clone(), e))?
            .map(|entry| {
                entry
                    .map(|entry| entry.path())
                    .map_err(|e| io_error(path.0.clone(), e))
            })
            .collect::<Result<Vec<_>, _>>()?;
        entries.sort();
        Ok(entries)
    }
    pub fn entries_with_kind_resolved(
        &self,
        path: &ResolvedPath,
    ) -> Result<Vec<ResourceEntry>, ResourceError> {
        let mut entries = std::fs::read_dir(path.as_path())
            .map_err(|e| io_error(path.0.clone(), e))?
            .map(|entry| {
                let entry = entry.map_err(|e| io_error(path.0.clone(), e))?;
                // Unknown types, symlinks and errors keep the ordinary kind
                // lookup. In particular, hidden entries can still be skipped
                // before performing a fallible classification.
                let kind_hint = entry.file_type().ok().and_then(|kind| {
                    if kind.is_symlink() {
                        None
                    } else if kind.is_file() {
                        Some(ResourceKind::File)
                    } else if kind.is_dir() {
                        Some(ResourceKind::Directory)
                    } else {
                        None
                    }
                });
                Ok(ResourceEntry {
                    path: entry.path(),
                    kind_hint,
                })
            })
            .collect::<Result<Vec<_>, ResourceError>>()?;
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(entries)
    }
    pub fn read_root_resolved(
        &self,
        root: &ResolvedPath,
    ) -> Result<Arc<dyn ResourceReader>, InputError> {
        #[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
        {
            let directory =
                cap_std::fs::Dir::open_ambient_dir(root.as_path(), cap_std::ambient_authority())
                    .map_err(input_io)?;
            Ok(Arc::new(FsReader(directory)))
        }
        #[cfg(not(all(feature = "fs", not(target_arch = "wasm32"))))]
        {
            let _ = root;
            Err(InputError::Unavailable)
        }
    }
}
impl Default for FsResources {
    fn default() -> Self {
        Self::new(".")
    }
}
fn io_error(path: PathBuf, error: std::io::Error) -> ResourceError {
    if error.kind() == std::io::ErrorKind::NotFound {
        ResourceError::NotFound(path)
    } else {
        ResourceError::Access {
            path,
            message: error.to_string(),
        }
    }
}
impl Resources for FsResources {
    fn root(&self) -> &Path {
        &self.root
    }
    fn read(&self, path: &Path) -> Result<Vec<u8>, ResourceError> {
        self.read_resolved(&self.resolve_path(path))
    }
    fn kind(&self, path: &Path) -> Result<Option<ResourceKind>, ResourceError> {
        self.kind_resolved(&self.resolve_path(path))
    }
    fn entries(&self, path: &Path) -> Result<Vec<PathBuf>, ResourceError> {
        self.entries_resolved(&self.resolve_path(path))
    }
    fn entries_with_kind(&self, path: &Path) -> Result<Vec<ResourceEntry>, ResourceError> {
        self.entries_with_kind_resolved(&self.resolve_path(path))
    }
    fn capture_file(&self, path: &Path) -> Result<Vec<u8>, ResourceError> {
        self.capture_file_resolved(&self.resolve_path(path))
    }
    fn read_root(&self, root: &Path) -> Result<Arc<dyn ResourceReader>, InputError> {
        self.read_root_resolved(&self.resolve_path(root))
    }
}

/// Maximum byte size permitted for a single host-bounded file read (64 MiB).
pub const MAX_READ_BYTES: usize = 64 * 1024 * 1024;

/// Failure returned by [`RootedDir`] component-wise no-follow file operations.
#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootedIoError {
    InvalidPath { path: String, reason: String },
    NotFound(String),
    Symlink(String),
    NotRegularFile(String),
    TooLarge { path: String, limit: usize },
    AccessDenied { path: String, message: String },
    Io { path: String, message: String },
}

#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
impl std::fmt::Display for RootedIoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPath { path, reason } => {
                write!(f, "invalid relative path `{path}`: {reason}")
            }
            Self::NotFound(path) => write!(f, "file `{path}` not found"),
            Self::Symlink(path) => {
                write!(f, "refusing to traverse or read symlink `{path}`")
            }
            Self::NotRegularFile(path) => {
                write!(f, "`{path}` is not a regular file")
            }
            Self::TooLarge { path, limit } => {
                write!(f, "`{path}` exceeds maximum read size of {limit} bytes")
            }
            Self::AccessDenied { path, message } => {
                write!(f, "access denied for `{path}`: {message}")
            }
            Self::Io { path, message } => write!(f, "{path}: {message}"),
        }
    }
}

#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
impl std::error::Error for RootedIoError {}

/// Capability-rooted directory reader enforcing component-wise no-follow
/// traversal, regular-file-only reads, and an explicit read size cap.
///
/// Rejects intermediate directory symlinks, leaf symlinks, non-regular files
/// (FIFOs, sockets, devices, directories), path escapes, and oversized files
/// consistently across both `exists` and `read`.
#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
#[derive(Debug)]
pub struct RootedDir {
    root: PathBuf,
    dir: cap_std::fs::Dir,
}

#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
impl RootedDir {
    pub fn open(root: impl AsRef<Path>) -> Result<Self, RootedIoError> {
        let root_path = root.as_ref().to_path_buf();
        let dir = cap_std::fs::Dir::open_ambient_dir(&root_path, cap_std::ambient_authority())
            .map_err(|err| classify_rooted_io(&root_path.display().to_string(), err))?;
        Ok(Self {
            root: root_path,
            dir,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Walk every intermediate directory component under `self.dir` without
    /// following symlinks, returning the parent directory handle and final
    /// leaf filename.
    fn walk_parent_no_follow(
        &self,
        rel_path: &str,
    ) -> Result<(Option<cap_std::fs::Dir>, String, String), RootedIoError> {
        let norm = notist_core::normalize_relative_path(rel_path).map_err(|err| {
            RootedIoError::InvalidPath {
                path: rel_path.to_owned(),
                reason: err.to_string(),
            }
        })?;
        let segments: Vec<&str> = norm.split('/').collect();
        let (parents, leaf) = segments.split_at(segments.len() - 1);
        let leaf_name = leaf[0].to_owned();

        let mut owned_dir: Option<cap_std::fs::Dir> = None;
        let mut prefix = String::new();
        for &seg in parents {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(seg);
            let cur: &cap_std::fs::Dir = owned_dir.as_ref().unwrap_or(&self.dir);
            let meta = cur
                .symlink_metadata(seg)
                .map_err(|err| classify_rooted_io(&prefix, err))?;
            if meta.file_type().is_symlink() {
                return Err(RootedIoError::Symlink(prefix));
            }
            if !meta.is_dir() {
                return Err(RootedIoError::NotRegularFile(norm.clone()));
            }
            let next_dir = cur
                .open_dir(seg)
                .map_err(|err| classify_rooted_io(&prefix, err))?;
            owned_dir = Some(next_dir);
        }
        Ok((owned_dir, leaf_name, norm))
    }

    /// Open a regular non-symlink file under `self.dir`, rejecting intermediate
    /// directory symlinks, leaf symlinks, and non-regular files.
    fn open_regular_file(
        &self,
        rel_path: &str,
    ) -> Result<(cap_std::fs::File, cap_std::fs::Metadata, String), RootedIoError> {
        let (parent_opt, leaf, norm) = self.walk_parent_no_follow(rel_path)?;
        let parent: &cap_std::fs::Dir = parent_opt.as_ref().unwrap_or(&self.dir);

        let lmeta = parent
            .symlink_metadata(&leaf)
            .map_err(|err| classify_rooted_io(&norm, err))?;
        if lmeta.file_type().is_symlink() {
            return Err(RootedIoError::Symlink(norm));
        }
        if !lmeta.is_file() {
            return Err(RootedIoError::NotRegularFile(norm));
        }

        let mut options = cap_std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            // O_NOFOLLOW protects against a symlink swap between symlink_metadata and open.
            // O_NONBLOCK avoids blocking if replaced with a FIFO before the metadata check.
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY);
        }
        let file = parent.open_with(&leaf, &options).map_err(|err| {
            #[cfg(unix)]
            if err.raw_os_error() == Some(libc::ELOOP) {
                return RootedIoError::Symlink(norm.clone());
            }
            classify_rooted_io(&norm, err)
        })?;
        let fmeta = file
            .metadata()
            .map_err(|err| classify_rooted_io(&norm, err))?;
        if !fmeta.is_file() {
            return Err(RootedIoError::NotRegularFile(norm));
        }
        Ok((file, fmeta, norm))
    }

    /// Returns `true` iff `rel_path` resolves via strictly non-symlink
    /// components to a regular file inside `self.dir`.
    pub fn exists_regular_file(&self, rel_path: &str) -> bool {
        self.open_regular_file(rel_path).is_ok()
    }

    /// Returns `true` iff `rel_path` resolves via strictly non-symlink
    /// components to a regular directory inside `self.dir`.
    pub fn exists_dir(&self, rel_path: &str) -> bool {
        let Ok((parent_opt, leaf, _)) = self.walk_parent_no_follow(rel_path) else {
            return false;
        };
        let parent: &cap_std::fs::Dir = parent_opt.as_ref().unwrap_or(&self.dir);
        parent
            .symlink_metadata(&leaf)
            .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir())
    }

    /// Read a regular non-symlink file inside `self.dir`, enforcing `limit` bytes.
    pub fn read_bounded(&self, rel_path: &str, limit: usize) -> Result<Vec<u8>, RootedIoError> {
        use std::io::Read;
        let (file, fmeta, norm) = self.open_regular_file(rel_path)?;
        if fmeta.len() > limit as u64 {
            return Err(RootedIoError::TooLarge { path: norm, limit });
        }
        let mut bytes = Vec::with_capacity((fmeta.len() as usize).min(limit));
        (&file)
            .take((limit as u64).saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|err| classify_rooted_io(&norm, err))?;
        if bytes.len() > limit {
            return Err(RootedIoError::TooLarge { path: norm, limit });
        }
        let after = file
            .metadata()
            .map_err(|err| classify_rooted_io(&norm, err))?;
        if !same_metadata(&fmeta, &after) {
            return Err(RootedIoError::Io {
                path: norm,
                message: "file changed while being read".into(),
            });
        }
        Ok(bytes)
    }

    /// Read a UTF-8 regular non-symlink file inside `self.dir`, enforcing `limit` bytes.
    pub fn read_to_string_bounded(
        &self,
        rel_path: &str,
        limit: usize,
    ) -> Result<String, RootedIoError> {
        let bytes = self.read_bounded(rel_path, limit)?;
        String::from_utf8(bytes).map_err(|err| RootedIoError::Io {
            path: rel_path.to_owned(),
            message: format!("invalid UTF-8: {err}"),
        })
    }
}

#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
fn classify_rooted_io(path: &str, err: std::io::Error) -> RootedIoError {
    match err.kind() {
        std::io::ErrorKind::NotFound => RootedIoError::NotFound(path.to_owned()),
        std::io::ErrorKind::PermissionDenied => RootedIoError::AccessDenied {
            path: path.to_owned(),
            message: err.to_string(),
        },
        std::io::ErrorKind::IsADirectory | std::io::ErrorKind::NotADirectory => {
            RootedIoError::NotRegularFile(path.to_owned())
        }
        _ => RootedIoError::Io {
            path: path.to_owned(),
            message: err.to_string(),
        },
    }
}

#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
fn input_io(error: std::io::Error) -> InputError {
    match error.kind() {
        std::io::ErrorKind::NotFound => InputError::NotFound,
        std::io::ErrorKind::PermissionDenied => InputError::AccessDenied,
        std::io::ErrorKind::IsADirectory | std::io::ErrorKind::NotADirectory => InputError::NotFile,
        _ => InputError::Io(error.to_string()),
    }
}

#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
struct FsReader(cap_std::fs::Dir);
#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
impl FsReader {
    fn checked_file(
        &self,
        path: &Path,
        limit: usize,
    ) -> Result<(cap_std::fs::File, cap_std::fs::Metadata), InputError> {
        validate_relative(path)?;
        if path.as_os_str().is_empty() {
            return Err(InputError::NotFile);
        }
        let mut options = cap_std::fs::OpenOptions::new();
        options.read(true);
        // Opening a FIFO must not block before the regular-file check.
        // Reject intermediate and leaf symlinks consistently across all rooted reads.
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY);
        }
        let mut owned_dir: Option<cap_std::fs::Dir> = None;
        let components: Vec<&std::ffi::OsStr> = path
            .components()
            .filter_map(|c| match c {
                Component::Normal(s) => Some(s),
                _ => None,
            })
            .collect();
        if components.is_empty() {
            return Err(InputError::NotFile);
        }
        let (parents, leaf) = components.split_at(components.len() - 1);
        for &seg in parents {
            let cur = owned_dir.as_ref().unwrap_or(&self.0);
            let meta = cur.symlink_metadata(seg).map_err(input_io)?;
            if meta.file_type().is_symlink() {
                return Err(InputError::AccessDenied);
            }
            if !meta.is_dir() {
                return Err(InputError::NotFile);
            }
            owned_dir = Some(cur.open_dir(seg).map_err(input_io)?);
        }
        let parent = owned_dir.as_ref().unwrap_or(&self.0);
        let lmeta = parent.symlink_metadata(leaf[0]).map_err(input_io)?;
        if lmeta.file_type().is_symlink() {
            return Err(InputError::AccessDenied);
        }
        if !lmeta.is_file() {
            return Err(InputError::NotFile);
        }
        let file = parent.open_with(leaf[0], &options).map_err(|err| {
            #[cfg(unix)]
            if err.raw_os_error() == Some(libc::ELOOP) {
                return InputError::AccessDenied;
            }
            input_io(err)
        })?;
        let metadata = file.metadata().map_err(input_io)?;
        if !metadata.is_file() {
            return Err(InputError::NotFile);
        }
        if metadata.len() > limit as u64 {
            return Err(InputError::TooLarge);
        }
        Ok((file, metadata))
    }
}
#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
impl ResourceReader for FsReader {
    fn read_bounded(&self, path: &Path, limit: usize) -> InputRead {
        use std::io::Read;
        let read = (|| {
            let (file, metadata) = self.checked_file(path, limit)?;
            let mut bytes = Vec::new();
            (&file)
                .take((limit as u64).saturating_add(1))
                .read_to_end(&mut bytes)
                .map_err(input_io)?;
            if bytes.len() > limit {
                return Err(InputError::TooLarge);
            }
            if !same_metadata(&metadata, &file.metadata().map_err(input_io)?) {
                return Err(InputError::Io("file changed while being read".into()));
            }
            Ok(Arc::from(bytes))
        })();
        match read {
            Ok(bytes) => InputRead::Ready(bytes),
            Err(error) => InputRead::Failed(error),
        }
    }
    fn matches_bytes(
        &self,
        path: &Path,
        expected: &[u8],
        buffer: &mut [u8],
    ) -> Result<bool, InputError> {
        use std::io::Read;
        if buffer.is_empty() {
            return Err(InputError::Io("empty comparison buffer".into()));
        }
        let (mut file, metadata) = self.checked_file(path, expected.len())?;
        if metadata.len() != expected.len() as u64 {
            return Ok(false);
        }
        for chunk in expected.chunks(buffer.len()) {
            file.read_exact(&mut buffer[..chunk.len()])
                .map_err(input_io)?;
            if &buffer[..chunk.len()] != chunk {
                return Ok(false);
            }
        }
        if !same_metadata(&metadata, &file.metadata().map_err(input_io)?) {
            return Err(InputError::Io("file changed while being read".into()));
        }
        Ok(true)
    }
}
#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
fn same_metadata(a: &cap_std::fs::Metadata, b: &cap_std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        (
            a.len(),
            a.mtime(),
            a.mtime_nsec(),
            a.ctime(),
            a.ctime_nsec(),
        ) == (
            b.len(),
            b.mtime(),
            b.mtime_nsec(),
            b.ctime(),
            b.ctime_nsec(),
        )
    }
    #[cfg(not(unix))]
    {
        a.len() == b.len() && a.modified().ok() == b.modified().ok()
    }
}

/// Unsaved text takes precedence over the underlying resources, including a
/// configuration or declaration that does not yet exist on disk.
pub struct OverlayResources<'a, R: ?Sized> {
    base: &'a R,
    sources: Arc<BTreeMap<PathBuf, String>>,
}
impl<'a, R: Resources + ?Sized> OverlayResources<'a, R> {
    pub fn new(base: &'a R, sources: &BTreeMap<PathBuf, String>) -> Self {
        Self {
            base,
            sources: sources
                .iter()
                .map(|(path, source)| (base.resolve(path), source.clone()))
                .collect::<BTreeMap<_, _>>()
                .into(),
        }
    }
}
impl<R: Resources + ?Sized> Resources for OverlayResources<'_, R> {
    fn root(&self) -> &Path {
        self.base.root()
    }
    fn source_root(&self, path: &Path) -> PathBuf {
        self.base.source_root(path)
    }
    fn read(&self, path: &Path) -> Result<Vec<u8>, ResourceError> {
        let path = self.resolve(path);
        match self.sources.get(&path) {
            Some(source) => Ok(source.as_bytes().to_vec()),
            None if self.kind(&path)? == Some(ResourceKind::Directory) => {
                Err(ResourceError::Access {
                    path,
                    message: "cannot read a directory".into(),
                })
            }
            None => self.base.read(&path),
        }
    }
    fn kind(&self, path: &Path) -> Result<Option<ResourceKind>, ResourceError> {
        let path = self.resolve(path);
        if self.sources.contains_key(&path) {
            Ok(Some(ResourceKind::File))
        } else if self.sources.keys().any(|source| source.starts_with(&path)) {
            Ok(Some(ResourceKind::Directory))
        } else {
            self.base.kind(&path)
        }
    }
    fn entries(&self, path: &Path) -> Result<Vec<PathBuf>, ResourceError> {
        let path = self.resolve(path);
        let mut entries = match self.base.kind(&path)? {
            Some(ResourceKind::Directory) => self.base.entries(&path)?,
            _ => Vec::new(),
        };
        match self.kind(&path)? {
            None => return Err(ResourceError::NotFound(path)),
            Some(ResourceKind::File) => {
                return Err(ResourceError::Access {
                    path,
                    message: "not a directory".into(),
                });
            }
            Some(ResourceKind::Directory) => {}
        }
        for source in self.sources.keys() {
            if let Ok(relative) = source.strip_prefix(&path)
                && let Some(first) = relative.components().next()
            {
                entries.push(path.join(first));
            }
        }
        entries.sort();
        entries.dedup();
        Ok(entries)
    }
    fn read_root(&self, root: &Path) -> Result<Arc<dyn ResourceReader>, InputError> {
        let root = self.resolve(root);
        Ok(Arc::new(OverlayReader {
            base: self.base.read_root(&root),
            sources: self.sources.clone(),
            root,
        }))
    }
    fn observe_external(&self, path: &Path) {
        self.base.observe_external(path);
    }
}

struct OverlayReader {
    root: PathBuf,
    sources: Arc<BTreeMap<PathBuf, String>>,
    base: Result<Arc<dyn ResourceReader>, InputError>,
}
impl ResourceReader for OverlayReader {
    fn read_bounded(&self, path: &Path, limit: usize) -> InputRead {
        let absolute = match within(&self.root, path) {
            Ok(path) => path,
            Err(error) => return InputRead::Failed(error),
        };
        match self.sources.get(&absolute) {
            Some(source) if source.len() <= limit => InputRead::Ready(Arc::from(source.as_bytes())),
            Some(_) => InputRead::Failed(InputError::TooLarge),
            None => match &self.base {
                Ok(base) => base.read_bounded(path, limit),
                Err(error) => InputRead::Failed(error.clone()),
            },
        }
    }
}

/// Normalize logical paths without reading the filesystem.
pub fn normalize(path: &Path) -> PathBuf {
    // Normalization removes components; reserve for the input instead of
    // repeatedly growing a buffer while rebuilding the same logical path.
    let mut out = PathBuf::with_capacity(path.as_os_str().len());
    for component in path.components() {
        match component {
            Component::ParentDir => {
                if out.file_name().is_some_and(|name| name != "..") {
                    out.pop();
                } else if !out.has_root() {
                    out.push("..");
                }
            }
            Component::CurDir => {}
            component => out.push(component.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod path_tests {
    use super::*;

    #[test]
    fn normalization_preserves_lexical_components() {
        for (input, expected) in [
            ("", ""),
            (".", ""),
            ("a//./b/../c/", "a/c"),
            ("../../a/../b", "../../b"),
            ("a/../../b", "../b"),
            ("/../../a/../b", "/b"),
            ("/a/./b/../../", "/"),
        ] {
            assert_eq!(normalize(Path::new(input)), Path::new(expected), "{input}");
        }
    }

    #[test]
    fn resolve_retains_absolute_and_relative_path_semantics() {
        let resources = MemoryResources::new("/project");
        for (input, expected) in [
            ("nested/../file", "/project/file"),
            ("../other/file", "/other/file"),
            ("/other/./file", "/other/file"),
            ("", "/project"),
        ] {
            assert_eq!(resources.resolve(Path::new(input)), Path::new(expected));
        }
    }

    #[cfg(unix)]
    #[test]
    fn normalization_preserves_non_utf8_components() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let input = Path::new(OsStr::from_bytes(b"/a/../\xff/./b"));
        let expected = Path::new(OsStr::from_bytes(b"/\xff/b"));
        assert_eq!(normalize(input), expected);
    }
}
