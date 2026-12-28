//! Unified `Notist.toml` loader backed by [`notist::ProjectContext`].
use std::path::Path;

use notist::packages::ResolveMode;
use notist::ProjectContext;

pub(crate) struct LoadedConfig {
    pub context: ProjectContext,
    pub packages: Option<notist::packages::ResolvedPackageEnv>,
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
