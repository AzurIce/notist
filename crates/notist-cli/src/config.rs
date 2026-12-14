//! Unified `Notist.toml` loader for packages, dependencies, and `[[extensions]]`.
use std::path::{Path, PathBuf};

use notist::ResolvedReplacement;
use notist::packages::{ResolveMode, ResolvedPackageEnv, resolve_manifest_packages};

pub(crate) struct LoadedConfig {
    pub manifest_path: Option<PathBuf>,
    pub replacements: Vec<ResolvedReplacement>,
    pub packages: Option<ResolvedPackageEnv>,
}

/// Locate the nearest `Notist.toml` for `file` (or use explicit `config`).
pub(crate) fn locate_manifest(
    file: &Path,
    config: Option<&Path>,
) -> Result<Option<PathBuf>, String> {
    notist::manifest::locate_manifest(file, config)
}

/// Load packages, dependencies, components, and `[[extensions]]` replacement rules
/// from an explicit `--config` manifest or the nearest ancestor `Notist.toml`
/// containing `file`.
pub(crate) fn load_config_for(
    file: &Path,
    config: Option<&Path>,
    mode: ResolveMode,
) -> Result<LoadedConfig, String> {
    let Some(manifest_path) = locate_manifest(file, config)? else {
        return Ok(LoadedConfig {
            manifest_path: None,
            replacements: Vec::new(),
            packages: None,
        });
    };
    let manifest = notist::manifest::read_manifest(&manifest_path)?;
    let env = resolve_manifest_packages(&manifest_path, mode, None, None)?;
    let replacements = env.resolve_structured_extensions(&manifest_path, &manifest)?;
    Ok(LoadedConfig {
        manifest_path: Some(manifest_path),
        replacements,
        packages: Some(env),
    })
}
