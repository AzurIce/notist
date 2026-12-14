//! Unified `Notist.toml` loader for packages, dependencies, and `[[extensions]]`.
use std::path::{Path, PathBuf};

pub(crate) use notist::ReplacementRule;
use notist::packages::{ResolveMode, ResolvedPackageEnv, resolve_manifest_packages};

pub(crate) struct LoadedConfig {
    pub manifest_path: Option<PathBuf>,
    pub rules: Vec<ReplacementRule>,
    pub specs: Vec<notist::ReplacementSpec>,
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
    vroot_override: Option<&Path>,
) -> Result<LoadedConfig, String> {
    let Some(manifest_path) = locate_manifest(file, config)? else {
        return Ok(LoadedConfig {
            manifest_path: None,
            rules: Vec::new(),
            specs: Vec::new(),
            packages: None,
        });
    };
    let manifest = notist::manifest::read_manifest(&manifest_path)?;
    let env = resolve_manifest_packages(&manifest_path, mode, None, None)?;
    let vroot = vroot_override.unwrap_or(env.root_dir.as_path());
    let (specs, rules, _) =
        env.resolve_extensions_split(&manifest_path, &manifest, vroot)?;
    Ok(LoadedConfig {
        manifest_path: Some(manifest_path),
        rules,
        specs,
        packages: Some(env),
    })
}
