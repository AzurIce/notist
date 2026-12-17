//! Shared safe workspace source discovery and default ignore rules.
//!
//! Used by both `notist-ssg` (`discover`) and `notist lsp` (full-vault scanning)
//! so directory filtering and symlink safety stay consistent across CLI, SSG,
//! and LSP.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::resources::{ResourceKind, Resources};

/// Default directory / file names skipped during workspace discovery across
/// both SSG builds and LSP vault indexing.
pub fn is_default_ignored_name(name: &OsStr) -> bool {
    let s = name.to_string_lossy();
    s.starts_with('.') || s == "Notist.toml" || s == "target" || s == "node_modules"
}

/// Recognize code modules and registered documents on disk and in the virtual workspace.
pub fn is_workspace_source_path(path: impl AsRef<Path>) -> bool {
    path.as_ref()
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("not") || notist_core::is_document_extension(ext))
}

/// Configuration for [`discover_sources_with_resources`] / [`discover_workspace_sources`].
#[derive(Debug, Clone)]
pub struct DiscoverOptions {
    /// Additional directory names (or root-relative prefixes) to exclude
    /// (defaults to `["notist-output", "dist"]`).
    pub exclude_names: Vec<String>,
    /// Optional cap on total discovered source files to bound huge directories.
    pub max_files: Option<usize>,
}

impl Default for DiscoverOptions {
    fn default() -> Self {
        Self {
            exclude_names: vec!["notist-output".into(), "dist".into()],
            max_files: Some(10_000),
        }
    }
}

/// Safely discover all workspace sources under `resources.root()`
/// without following symlinks or descending into ignored directories.
pub fn discover_sources_with_resources<R: Resources>(
    resources: &R,
    options: &DiscoverOptions,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let root = resources.root().to_path_buf();
    walk_dir(resources, &root, options, &mut out);
    out.sort();
    out
}

/// Convenience wrapper over [`crate::FsResources`] for native filesystem discovery.
#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
pub fn discover_workspace_sources(root: &Path, options: &DiscoverOptions) -> Vec<PathBuf> {
    let resources = crate::FsResources::new(root.to_path_buf());
    discover_sources_with_resources(&resources, options)
}

fn walk_dir<R: Resources>(
    resources: &R,
    dir: &Path,
    options: &DiscoverOptions,
    out: &mut Vec<PathBuf>,
) {
    if options.max_files.is_some_and(|limit| out.len() >= limit) {
        return;
    }
    let Ok(entries) = resources.entries_with_kind(dir) else {
        return;
    };
    for entry in entries {
        if options.max_files.is_some_and(|limit| out.len() >= limit) {
            return;
        }
        if let Some(name) = entry.path.file_name() {
            if is_default_ignored_name(name) {
                continue;
            }
            let name_str = name.to_string_lossy();
            if options.exclude_names.iter().any(|ex| ex == name_str.as_ref()) {
                continue;
            }
        }
        let kind = match entry.kind_hint {
            Some(k) => Some(k),
            None => resources.kind(&entry.path).ok().flatten(),
        };
        match kind {
            Some(ResourceKind::Directory) => walk_dir(resources, &entry.path, options, out),
            Some(ResourceKind::File) if is_workspace_source_path(&entry.path) => {
                out.push(entry.path);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemoryResources;

    #[test]
    fn discovery_skips_hidden_build_dirs_and_collects_sources() {
        let mut mem = MemoryResources::new("/vault");
        mem.insert("/vault/README.md", "# Hi");
        mem.insert("/vault/notes/draft.nmd", "# Draft");
        mem.insert("/vault/notes/guide.md", "# Guide");
        mem.insert("/vault/notes/memo.notmd", "# Memo");
        mem.insert("/vault/notes/other.MARKDOWN", "# Other");
        mem.insert("/vault/modules/ui/lib.not", "fn a() -> Inline { text(\"x\") }");
        mem.insert("/vault/.git/config.md", "ignored");
        mem.insert("/vault/.celestite/state.md", "ignored");
        mem.insert("/vault/target/doc.md", "ignored");
        mem.insert("/vault/node_modules/pkg/README.md", "ignored");
        mem.insert("/vault/notist-output/index.md", "ignored");
        mem.insert("/vault/Notist.toml", "[package]\nname = \"x\"\n");
        mem.insert("/vault/assets/img.png", "binary");

        let found = discover_sources_with_resources(&mem, &DiscoverOptions::default());
        assert_eq!(
            found,
            vec![
                PathBuf::from("/vault/README.md"),
                PathBuf::from("/vault/modules/ui/lib.not"),
                PathBuf::from("/vault/notes/draft.nmd"),
                PathBuf::from("/vault/notes/guide.md"),
                PathBuf::from("/vault/notes/memo.notmd"),
                PathBuf::from("/vault/notes/other.MARKDOWN"),
            ]
        );
    }
}
