//! Unified `Notist.toml` loader backed by [`notist::ProjectContext`].
use std::path::{Path, PathBuf};

use notist::packages::ResolveMode;
use notist::ProjectContext;

pub(crate) struct LoadedConfig {
    pub context: ProjectContext,
    pub packages: Option<notist::packages::ResolvedPackageEnv>,
}

/// Locate the nearest `Notist.toml` for `file` (or use explicit `config`).
#[allow(dead_code)]
pub(crate) fn locate_manifest(
    file: &Path,
    config: Option<&Path>,
) -> Result<Option<PathBuf>, String> {
    notist::manifest::locate_manifest(file, config)
}

/// Load a unified [`ProjectContext`] snapshot (packages, dependencies, components,
/// and `[[extensions]]` replacement rules) from an explicit `--config` manifest or
/// the nearest ancestor `[package]` `Notist.toml` owning `file`.
pub(crate) fn load_config_for(
    file: &Path,
    config: Option<&Path>,
    mode: ResolveMode,
) -> Result<LoadedConfig, String> {
    let context = ProjectContext::resolve_for_path(file, config, mode)?;
    let packages = context.packages.as_deref().cloned();
    Ok(LoadedConfig { context, packages })
}
