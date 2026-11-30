//! Flat `notist-ssg.toml` discovery, validation, and optional sibling `Notist.toml`
//! declaration-replacement loading for single-site builds.
use crate::cli::publish::Files;
use notist::resources::normalize;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

pub(crate) const CONFIG_FILE: &str = "notist-ssg.toml";
const CORE_CONFIG_FILE: &str = "Notist.toml";

#[derive(Debug, Deserialize)]
struct CoreManifest {
    #[serde(default)]
    extensions: Vec<DocumentExtension>,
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

#[derive(Clone, Debug)]
pub(crate) struct Site {
    pub manifest: PathBuf,
    pub root: PathBuf,
    pub name: String,
    output_override: Option<PathBuf>,
    params: BTreeMap<String, String>,
}

pub(crate) struct Prepared {
    pub files: Files,
    pub options: notist_ssg::SiteConfig,
    pub replacements: Vec<notist_ssg::ReplacementRule>,
}

fn locate(config: Option<&Path>) -> Result<PathBuf, String> {
    let path = match config {
        Some(path) => path.to_path_buf(),
        None => std::env::current_dir()
            .map_err(|e| e.to_string())?
            .ancestors()
            .map(|p| p.join(CONFIG_FILE))
            .find(|p| p.is_file())
            .ok_or_else(|| format!("no {CONFIG_FILE} found in this directory or its ancestors"))?,
    };
    std::fs::canonicalize(&path).map_err(|e| format!("{}: {e}", path.display()))
}

fn override_output(path: &Path) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err("--out-dir requires a nonempty output path".into());
    }
    Ok(normalize(
        &std::env::current_dir()
            .map_err(|e| e.to_string())?
            .join(path),
    ))
}

fn resolve_extensions(
    manifest_path: &Path,
    extensions: &[DocumentExtension],
) -> Result<Vec<notist_ssg::ReplacementRule>, String> {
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
        rules.push(notist_ssg::ReplacementRule {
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

fn load_core_replacements(site_root: &Path) -> Result<Vec<notist_ssg::ReplacementRule>, String> {
    let path = site_root.join(CORE_CONFIG_FILE);
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let source = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let manifest: CoreManifest =
        toml::from_str(&source).map_err(|e| format!("{}: {e}", path.display()))?;
    resolve_extensions(&path, &manifest.extensions)
}

impl Site {
    pub(crate) fn load(
        config: Option<&Path>,
        output: Option<&Path>,
        params: &BTreeMap<String, String>,
    ) -> Result<Self, String> {
        let manifest = locate(config)?;
        let root = manifest
            .parent()
            .ok_or_else(|| format!("invalid manifest path: {}", manifest.display()))?
            .to_path_buf();
        let output_override = match output {
            Some(path) => {
                let resolved = override_output(path)?;
                if root.starts_with(&resolved) {
                    return Err(format!(
                        "output would replace site inputs: {}",
                        resolved.display()
                    ));
                }
                Some(resolved)
            }
            None => None,
        };
        let name = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "site".into());
        Ok(Self {
            manifest,
            root,
            name,
            output_override,
            params: params.clone(),
        })
    }

    pub(crate) fn inputs(&self) -> BTreeSet<PathBuf> {
        BTreeSet::from([self.manifest.clone(), self.root.join(CORE_CONFIG_FILE)])
    }

    /// Re-read `notist-ssg.toml` (and optional sibling `Notist.toml`) on every build.
    pub(crate) fn prepare(&self) -> Result<Prepared, String> {
        let source = std::fs::read_to_string(&self.manifest)
            .map_err(|e| format!("{}: {e}", self.manifest.display()))?;
        let value: toml::Value =
            toml::from_str(&source).map_err(|e| format!("{}: {e}", self.manifest.display()))?;
        if ["package", "workspace", "site", "project", "book", "ssg"]
            .iter()
            .any(|key| value.get(key).is_some())
        {
            return Err(format!(
                "{}: notist-ssg.toml uses flat top-level site fields (e.g. title, content, output); [package], [workspace], and [site] wrappers are not supported",
                self.manifest.display()
            ));
        }
        let mut options: notist_ssg::SiteConfig = toml::from_str(&source)
            .map_err(|e| format!("{}: {e}", self.manifest.display()))?;
        options.params.extend(
            self.params
                .iter()
                .map(|(key, value)| (key.clone(), serde_json::Value::String(value.clone()))),
        );
        options.validate().map_err(|e| e.to_string())?;
        let resolved_output = match &self.output_override {
            Some(output) => output.clone(),
            None => normalize(&self.root.join(&options.output)),
        };
        if self.root.starts_with(&resolved_output) {
            return Err(format!(
                "output would replace site inputs: {}",
                resolved_output.display()
            ));
        }
        options.output = resolved_output.clone();

        let content = normalize(&self.root.join(&options.content));
        if let Ok(relative) = resolved_output.strip_prefix(&content)
            && !relative.as_os_str().is_empty()
        {
            let rel_str = relative.to_string_lossy().replace('\\', "/");
            options.exclude.push(rel_str.clone());
            options.exclude.push(format!("{rel_str}/**"));
        }

        let replacements = load_core_replacements(&self.root)?;
        let mut inputs = self.inputs();
        for rule in &replacements {
            for mod_path in [&rule.from_module, &rule.to_module].into_iter().flatten() {
                inputs.insert(mod_path.clone());
            }
        }
        Ok(Prepared {
            files: Files::new(&self.root).with_inputs(inputs),
            options,
            replacements,
        })
    }
}
