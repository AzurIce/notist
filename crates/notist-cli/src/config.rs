//! Core `Notist.toml` loader for document-level declaration replacements (`[[extensions]]`).
use notist::resources::normalize;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const CONFIG_FILE: &str = "Notist.toml";

pub(crate) use notist::ReplacementRule;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    #[allow(dead_code)]
    package: Option<Metadata>,
    #[allow(dead_code)]
    workspace: Option<Workspace>,
    #[allow(dead_code)]
    site: Option<toml::Table>,
    #[serde(default)]
    extensions: Vec<DocumentExtension>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Metadata {
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Workspace {
    #[allow(dead_code)]
    members: Vec<PathBuf>,
    #[serde(default = "default_output")]
    output: PathBuf,
}

fn default_output() -> PathBuf {
    "notist-output".into()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentExtension {
    kind: String,
    #[serde(default)]
    imports: BTreeMap<String, PathBuf>,
    from: String,
    to: String,
}

fn read(path: &Path) -> Result<Manifest, String> {
    let source = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let value: toml::Value =
        toml::from_str(&source).map_err(|e| format!("{}: {e}", path.display()))?;
    if ["project", "book", "ssg"]
        .iter()
        .any(|key| value.get(key).is_some())
        || value.get("site").is_some_and(toml::Value::is_array)
    {
        return Err(format!(
            "{}: use [package] and optional [site]; project and publication target arrays are not supported",
            path.display()
        ));
    }
    let manifest: Manifest =
        toml::from_str(&source).map_err(|e| format!("{}: {e}", path.display()))?;
    if manifest.package.is_none() && (manifest.site.is_some() || !manifest.extensions.is_empty()) {
        return Err("[site] and document extensions require [package]".into());
    }
    if manifest.package.is_none() && manifest.workspace.is_none() {
        return Err("manifest requires [package] or [workspace]".into());
    }
    if let Some(package) = &manifest.package
        && (package.name.is_empty()
            || !package
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
    {
        return Err("invalid package name: use ASCII letters, digits, '-' or '_'".into());
    }
    if manifest
        .workspace
        .as_ref()
        .is_some_and(|w| w.output.as_os_str().is_empty())
    {
        return Err("workspace output must not be empty".into());
    }
    Ok(manifest)
}

fn resolve_extensions(
    manifest_path: &Path,
    extensions: &[DocumentExtension],
) -> Result<Vec<ReplacementRule>, String> {
    let base_dir = manifest_path.parent().unwrap_or(Path::new("."));
    let mut rules = Vec::with_capacity(extensions.len());
    for (idx, ext) in extensions.iter().enumerate() {
        if ext.kind != "replace" {
            return Err(format!(
                "{}: extension #{idx}: unsupported kind `{}` (expected \"replace\")",
                manifest_path.display(),
                ext.kind
            ));
        }
        let (from_module, from_name) =
            resolve_extension_target(manifest_path, idx, "from", &ext.from, &ext.imports, base_dir)?;
        let (to_module, to_name) =
            resolve_extension_target(manifest_path, idx, "to", &ext.to, &ext.imports, base_dir)?;
        rules.push(ReplacementRule {
            from_module,
            from_name,
            to_module,
            to_name,
        });
    }
    Ok(rules)
}

fn resolve_extension_target(
    manifest_path: &Path,
    idx: usize,
    field: &str,
    spec: &str,
    imports: &BTreeMap<String, PathBuf>,
    base_dir: &Path,
) -> Result<(Option<PathBuf>, String), String> {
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
        return Ok((None, name.to_owned()));
    }
    let Some(rel_path) = imports.get(alias) else {
        return Err(format!(
            "{}: extension #{idx}: `{field}` references unknown import alias `{alias}`",
            manifest_path.display()
        ));
    };
    Ok((Some(normalize(&base_dir.join(rel_path))), name.to_owned()))
}

/// Locate the nearest `Notist.toml` for `file` (or use explicit `config`).
pub(crate) fn locate_manifest(
    file: &Path,
    config: Option<&Path>,
) -> Result<Option<PathBuf>, String> {
    match config {
        Some(path) => std::fs::canonicalize(path)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display())),
        None => {
            let abs = std::fs::canonicalize(file).unwrap_or_else(|_| {
                if file.is_absolute() {
                    file.to_path_buf()
                } else {
                    std::env::current_dir().unwrap_or_default().join(file)
                }
            });
            let start_dir = if abs.is_dir() {
                abs.as_path()
            } else {
                abs.parent().unwrap_or(Path::new("."))
            };
            Ok(start_dir
                .ancestors()
                .map(|dir| dir.join(CONFIG_FILE))
                .find(|p| p.is_file()))
        }
    }
}

/// Load `[[extensions]]` replacement rules along with the resolved `Notist.toml`
/// path (if any) from an explicit `--config` manifest or the nearest ancestor
/// `Notist.toml` containing `file`.
pub(crate) fn load_document_replacements_with_manifest(
    file: &Path,
    config: Option<&Path>,
) -> Result<(Option<PathBuf>, Vec<ReplacementRule>), String> {
    let Some(manifest_path) = locate_manifest(file, config)? else {
        return Ok((None, Vec::new()));
    };
    let manifest = read(&manifest_path)?;
    let rules = resolve_extensions(&manifest_path, &manifest.extensions)?;
    Ok((Some(manifest_path), rules))
}

/// Load `[[extensions]]` replacement rules from an explicit `--config` manifest
/// or from the nearest ancestor `Notist.toml` containing `file`.
pub(crate) fn load_document_replacements(
    file: &Path,
    config: Option<&Path>,
) -> Result<Vec<ReplacementRule>, String> {
    load_document_replacements_with_manifest(file, config).map(|(_, rules)| rules)
}
