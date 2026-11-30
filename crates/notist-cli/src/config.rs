//! Core `Notist.toml` loader for document-level declaration replacements (`[[extensions]]`).
use notist::resources::normalize;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const CONFIG_FILE: &str = "Notist.toml";

/// A declaration replacement rule applied by `notist-core` during compilation.
/// `None` for `from_module` / `to_module` refers to the built-in `notist` module;
/// `Some(path)` refers to a `.not` module path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReplacementRule {
    pub from_module: Option<PathBuf>,
    pub from_name: String,
    pub to_module: Option<PathBuf>,
    pub to_name: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    #[allow(dead_code)]
    package: Option<Metadata>,
    #[serde(default)]
    extensions: Vec<DocumentExtension>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Metadata {
    #[allow(dead_code)]
    name: String,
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
    if ["site", "workspace", "book", "ssg", "project"]
        .iter()
        .any(|key| value.get(key).is_some())
    {
        return Err(format!(
            "{}: SSG site and workspace configuration has moved to notist-ssg.toml",
            path.display()
        ));
    }
    toml::from_str(&source).map_err(|e| format!("{}: {e}", path.display()))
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

/// Load `[[extensions]]` replacement rules from an explicit `--config` manifest
/// or from the nearest ancestor `Notist.toml` containing `file`.
pub(crate) fn load_document_replacements(
    file: &Path,
    config: Option<&Path>,
) -> Result<Vec<ReplacementRule>, String> {
    let manifest_path = match config {
        Some(path) => std::fs::canonicalize(path)
            .map_err(|e| format!("{}: {e}", path.display()))?,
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
            let Some(found) = start_dir
                .ancestors()
                .map(|dir| dir.join(CONFIG_FILE))
                .find(|p| p.is_file())
            else {
                return Ok(Vec::new());
            };
            found
        }
    };
    let manifest = read(&manifest_path)?;
    resolve_extensions(&manifest_path, &manifest.extensions)
}
