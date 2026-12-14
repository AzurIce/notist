//! Package identity, workspace membership and isolated publication directories
//! loaded from `Notist.toml`.
use super::{publish::Files, runner};
use crate::{ResolvedReplacement, SiteConfig};
use notist::manifest::{
    Manifest, discover_workspace, expand_workspace_members, locate_manifest, read_manifest,
};
use notist::packages::{ResolveMode, ResolvedPackageEnv, resolve_manifest_packages};
use notist::resources::normalize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};

const OUTPUT: &str = "notist-output";

#[derive(Clone, Debug)]
pub(super) struct Package {
    manifest: PathBuf,
    workspace: Option<PathBuf>,
    pub name: String,
    pub root: PathBuf,
    output: Option<PathBuf>,
    output_override: Option<PathBuf>,
    params: BTreeMap<String, String>,
    offline: bool,
    drafts: bool,
}

pub(super) struct Prepared {
    pub files: Files,
    pub options: SiteConfig,
    pub resolved_replacements: Vec<ResolvedReplacement>,
    pub packages: Option<Arc<ResolvedPackageEnv>>,
}

struct Scope {
    workspace: Option<PathBuf>,
    output_root: PathBuf,
    packages: Vec<Package>,
}

fn locate(config: Option<&Path>) -> Result<PathBuf, String> {
    let start = std::env::current_dir().map_err(|e| e.to_string())?;
    locate_manifest(&start, config)?
        .ok_or_else(|| "no Notist.toml found in this directory or its ancestors".to_owned())
}

fn discover(current: &Path, offline: bool) -> Result<Scope, String> {
    let ws = discover_workspace(current)?;
    let workspace = ws.workspace_manifest.clone();
    let output_root = if let Some(ws_manifest) = &workspace {
        let root_manifest = read_manifest(ws_manifest)?;
        let ws_dir = ws_manifest.parent().unwrap_or(Path::new("."));
        let rel_out = root_manifest
            .workspace
            .map(|w| w.output)
            .unwrap_or_else(|| PathBuf::from(OUTPUT));
        normalize(&ws_dir.join(rel_out))
    } else {
        current
            .parent()
            .unwrap_or(Path::new("."))
            .join(OUTPUT)
    };

    let mut packages = Vec::with_capacity(ws.packages.len());
    for info in ws.packages {
        let output = info
            .manifest
            .site
            .map(|site| match site.get("output") {
                None => Ok(output_root.join(&info.name)),
                Some(toml::Value::String(path)) if !path.is_empty() => {
                    Ok(normalize(&info.root.join(path)))
                }
                _ => Err("site output must be a nonempty path".to_owned()),
            })
            .transpose()?;
        packages.push(Package {
            manifest: info.manifest_path,
            workspace: workspace.clone(),
            name: info.name,
            root: info.root,
            output,
            output_override: None,
            params: BTreeMap::new(),
            offline,
            drafts: false,
        });
    }

    let scope = Scope {
        workspace,
        output_root,
        packages,
    };
    scope.validate()?;
    Ok(scope)
}

impl Scope {
    fn validate(&self) -> Result<(), String> {
        if self.workspace.is_some()
            && self
                .packages
                .iter()
                .any(|p| p.root.starts_with(&self.output_root))
        {
            return Err("workspace output collection must not contain package inputs".into());
        }
        let mut outputs = BTreeMap::<&Path, &str>::new();
        for package in &self.packages {
            let Some(output) = package.output.as_deref() else {
                continue;
            };
            if self.packages.iter().any(|p| p.root.starts_with(output))
                || self
                    .workspace
                    .as_ref()
                    .is_some_and(|p| p.starts_with(output))
            {
                return Err(format!(
                    "output would replace package inputs: {}",
                    output.display()
                ));
            }
            for (previous, name) in &outputs {
                if output.starts_with(previous) || previous.starts_with(output) {
                    return Err(format!(
                        "overlapping package outputs: {name} and {}",
                        package.name
                    ));
                }
            }
            outputs.insert(output, &package.name);
        }
        Ok(())
    }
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

impl Package {
    pub(super) fn load(
        config: Option<&Path>,
        output: Option<&Path>,
        name: Option<&str>,
        params: &BTreeMap<String, String>,
        offline: bool,
        drafts: bool,
    ) -> Result<Self, String> {
        let current = locate(config)?;
        let mut scope = discover(&current, offline)?;
        let index = scope
            .packages
            .iter()
            .position(|p| name.map_or(p.manifest == current, |name| p.name == name))
            .ok_or(
                "package not found or workspace root has no package site; use -p <package> for serve",
            )?;
        if scope.packages[index].output.is_none() {
            return Err(format!(
                "package `{}` has no [site] to build or serve",
                scope.packages[index].name
            ));
        }
        if let Some(path) = output {
            let output = override_output(path)?;
            scope.packages[index].output = Some(output.clone());
            scope.packages[index].output_override = Some(output);
            scope.validate()?;
        }
        scope.packages[index].params = params.clone();
        scope.packages[index].drafts = drafts;
        Ok(scope.packages.remove(index))
    }

    pub(super) fn inputs(&self) -> BTreeSet<PathBuf> {
        let mut inputs = BTreeSet::from([self.manifest.clone()]);
        if let Some(path) = &self.workspace {
            inputs.insert(path.clone());
            if let Ok(manifest) = read_manifest(path)
                && let Some(workspace) = manifest.workspace
                && let Some(ws_root) = path.parent()
                && let Ok(members) = expand_workspace_members(ws_root, &workspace.members)
            {
                inputs.extend(members);
            }
        }
        inputs
    }

    /// Re-read membership, output ownership and package configuration on every build.
    pub(super) fn prepare(&self) -> Result<Prepared, String> {
        let mut scope = discover(&self.manifest, self.offline)?;
        let fresh = scope
            .packages
            .iter_mut()
            .find(|p| p.manifest == self.manifest)
            .ok_or("package was removed from workspace; restart serve")?;
        if fresh.name != self.name {
            return Err("package name changed; restart serve".into());
        }
        if let Some(output) = &self.output_override {
            fresh.output = Some(output.clone());
        }
        scope.validate()?;
        let fresh = scope
            .packages
            .iter()
            .find(|p| p.manifest == self.manifest)
            .unwrap();
        let manifest: Manifest = read_manifest(&self.manifest)?;
        let mut site = manifest
            .site
            .clone()
            .ok_or("package has no [site] to build or serve")?;
        // The host owns the package-aware default; the SSG library has no package identity.
        let output = fresh
            .output
            .as_ref()
            .ok_or("site configuration changed; retry")?;
        site.insert(
            "output".into(),
            output.to_string_lossy().into_owned().into(),
        );
        let mut options: SiteConfig = toml::Value::Table(site)
            .try_into()
            .map_err(|e: toml::de::Error| format!("{}: {e}", self.manifest.display()))?;
        if self.drafts {
            options.include_drafts = true;
        }
        options.params.extend(
            self.params
                .iter()
                .map(|(key, value)| (key.clone(), serde_json::Value::String(value.clone()))),
        );
        options.validate().map_err(|e| e.to_string())?;
        let content = normalize(&self.root.join(&options.content));
        if let Ok(relative) = scope.output_root.strip_prefix(&content)
            && !relative.as_os_str().is_empty()
        {
            options
                .exclude
                .push(relative.to_string_lossy().replace('\\', "/"));
            options.exclude.push(format!(
                "{}/**",
                relative.to_string_lossy().replace('\\', "/")
            ));
        }

        let mode = if self.offline {
            ResolveMode::Offline
        } else {
            ResolveMode::OnlineFetch
        };
        let env = resolve_manifest_packages(&self.manifest, mode, None, None)?;
        let resolved_replacements = env.resolve_structured_extensions(&self.manifest, &manifest)?;

        let mut inputs = fresh.inputs();
        inputs.extend(scope.packages.iter().map(|p| p.manifest.clone()));
        for rule in &resolved_replacements {
            for p in rule.local_files() {
                inputs.insert(p.clone());
            }
        }
        for dep_mod in &env.dep_modules {
            inputs.insert(dep_mod.fs_path.clone());
        }
        Ok(Prepared {
            files: Files::new(&self.root).with_inputs(inputs),
            options,
            resolved_replacements,
            packages: Some(Arc::new(env)),
        })
    }
}

/// Build one or more package sites configured via `Notist.toml`.
pub fn build(
    config: Option<&Path>,
    output: Option<&Path>,
    all: bool,
    names: &[String],
    jobs: Option<std::num::NonZeroUsize>,
    params: &BTreeMap<String, String>,
) -> ExitCode {
    run_site(config, output, all, names, jobs, params, false, false, false)
}

/// Build one or more package sites configured via `Notist.toml`, with offline control.
pub fn build_with_options(
    config: Option<&Path>,
    output: Option<&Path>,
    all: bool,
    names: &[String],
    jobs: Option<std::num::NonZeroUsize>,
    params: &BTreeMap<String, String>,
    offline: bool,
) -> ExitCode {
    run_site(config, output, all, names, jobs, params, false, offline, false)
}

/// Build one or more package sites configured via `Notist.toml`, with offline and draft control.
#[allow(clippy::too_many_arguments)]
pub fn build_with_site_options(
    config: Option<&Path>,
    output: Option<&Path>,
    all: bool,
    names: &[String],
    jobs: Option<std::num::NonZeroUsize>,
    params: &BTreeMap<String, String>,
    offline: bool,
    drafts: bool,
) -> ExitCode {
    run_site(config, output, all, names, jobs, params, false, offline, drafts)
}

/// Dry-run check one or more package sites configured via `Notist.toml`.
pub fn check(
    config: Option<&Path>,
    all: bool,
    names: &[String],
    jobs: Option<std::num::NonZeroUsize>,
    params: &BTreeMap<String, String>,
) -> ExitCode {
    run_site(config, None, all, names, jobs, params, true, false, false)
}

/// Dry-run check one or more package sites configured via `Notist.toml`, with offline control.
pub fn check_with_options(
    config: Option<&Path>,
    all: bool,
    names: &[String],
    jobs: Option<std::num::NonZeroUsize>,
    params: &BTreeMap<String, String>,
    offline: bool,
) -> ExitCode {
    run_site(config, None, all, names, jobs, params, true, offline, false)
}

/// Dry-run check one or more package sites configured via `Notist.toml`, with offline and draft control.
#[allow(clippy::too_many_arguments)]
pub fn check_with_site_options(
    config: Option<&Path>,
    all: bool,
    names: &[String],
    jobs: Option<std::num::NonZeroUsize>,
    params: &BTreeMap<String, String>,
    offline: bool,
    drafts: bool,
) -> ExitCode {
    run_site(config, None, all, names, jobs, params, true, offline, drafts)
}

#[allow(clippy::too_many_arguments)]
fn run_site(
    config: Option<&Path>,
    output: Option<&Path>,
    all: bool,
    names: &[String],
    jobs: Option<std::num::NonZeroUsize>,
    params: &BTreeMap<String, String>,
    dry_run: bool,
    offline: bool,
    drafts: bool,
) -> ExitCode {
    let result = (|| {
        let current = locate(config)?;
        let mut scope = discover(&current, offline)?;
        for name in names {
            let package = scope
                .packages
                .iter()
                .find(|p| p.name == *name)
                .ok_or_else(|| format!("unknown package: {name}"))?;
            if package.output.is_none() {
                return Err(format!("package `{name}` has no [site] to build"));
            }
        }
        let root_is_virtual = read_manifest(&current)?.package.is_none();
        let indices: Vec<_> = scope
            .packages
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                (p.output.is_some()
                    && if names.is_empty() {
                        all || root_is_virtual || p.manifest == current
                    } else {
                        names.contains(&p.name)
                    })
                .then_some(i)
            })
            .collect();
        if indices.is_empty() {
            return Err(
                match scope.packages.iter().find(|p| p.manifest == current) {
                    Some(package) => {
                        format!("package `{}` has no [site] to build or serve", package.name)
                    }
                    None => "workspace has no package with [site] to build".to_owned(),
                },
            );
        }
        if let Some(path) = output {
            if indices.len() != 1 {
                return Err("--out-dir requires exactly one package site".into());
            }
            let output = override_output(path)?;
            let package = &mut scope.packages[indices[0]];
            package.output = Some(output.clone());
            package.output_override = Some(output);
            scope.validate()?;
        }
        for &index in &indices {
            scope.packages[index].params = params.clone();
            scope.packages[index].drafts = drafts;
            scope.packages[index].prepare()?;
        }
        let executor = runner::executor(jobs)?;
        for index in indices {
            let result = if dry_run {
                runner::check_package(&scope.packages[index], &executor)
            } else {
                runner::build_package(&scope.packages[index], &executor)
            };
            if result != ExitCode::SUCCESS {
                return Ok(result);
            }
        }
        Ok(ExitCode::SUCCESS)
    })();
    match result {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
