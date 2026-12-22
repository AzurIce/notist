//! Package identity, workspace membership and isolated publication directories
//! loaded from `Notist.toml`.
use super::{publish::Files, runner};
use crate::{ComponentBundler, ResolvedReplacement, SiteConfig, SiteOverrides};
use notist::manifest::{
    ManifestCache, WorkspaceDiscovery, discover_workspace_with_cache, expand_workspace_members,
    locate_manifest, read_manifest,
};
use notist::packages::{ResolveMode, ResolvedPackageEnv};
use notist::project::ProjectContext;
use notist::resources::normalize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};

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
    overrides: SiteOverrides,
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

fn discover(
    current: &Path,
    offline: bool,
    manifest_cache: &mut ManifestCache,
) -> Result<(Scope, WorkspaceDiscovery), String> {
    let ws = discover_workspace_with_cache(current, manifest_cache)?;
    let workspace = ws.workspace_manifest.clone();
    let output_root = ws.output_root.clone();

    let mut packages = Vec::with_capacity(ws.packages.len());
    for info in &ws.packages {
        let output = info.site_output.clone();
        packages.push(Package {
            manifest: info.manifest_path.clone(),
            workspace: workspace.clone(),
            name: info.name.clone(),
            root: info.root.clone(),
            output,
            output_override: None,
            params: BTreeMap::new(),
            offline,
            overrides: SiteOverrides::default(),
        });
    }

    let scope = Scope {
        workspace,
        output_root,
        packages,
    };
    scope.validate()?;
    Ok((scope, ws))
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
        let mut manifest_cache = ManifestCache::new();
        let (mut scope, _) = discover(&current, offline, &mut manifest_cache)?;
        let index = scope
            .packages
            .iter()
            .position(|p| name.map_or(p.manifest == current, |name| p.name == name))
            .ok_or(
                "package not found or workspace root has no package site; use -p <package> for ssg serve",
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
        scope.packages[index].overrides.drafts = drafts;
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
        let mut manifest_cache = ManifestCache::new();
        let (mut scope, ws_discovery) = discover(&self.manifest, self.offline, &mut manifest_cache)?;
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
        let (canon_manifest, manifest) = manifest_cache.read(&self.manifest)?;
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
        self.overrides.apply(&mut options);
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
        let project = ProjectContext::from_manifest(
            canon_manifest,
            manifest,
            mode,
            None,
            Some(&ws_discovery),
            &mut manifest_cache,
        )?;
        let resolved_replacements = project.replacements;
        let packages = project.packages;

        let mut inputs = fresh.inputs();
        inputs.extend(scope.packages.iter().map(|p| p.manifest.clone()));
        for rule in &resolved_replacements {
            for p in rule.local_files() {
                inputs.insert(p.clone());
            }
        }
        if let Some(env) = &packages {
            // Watch `Notist.lock`, external `path` package manifests, `.not`
            // modules, and `path` package component asset files (`D6`).
            inputs.insert(env.lock_path.clone());
            for (pkg_id, pkg_manifest) in &env.package_manifests {
                if pkg_id.as_str().starts_with("path+") {
                    inputs.insert(pkg_manifest.clone());
                }
            }
            for dep_mod in &env.dep_modules {
                if dep_mod.pkg_id.as_str().starts_with("path+") {
                    inputs.insert(dep_mod.fs_path.clone());
                }
            }
            for (pkg_id, comps) in &env.package_components {
                if !pkg_id.as_str().starts_with("path+") {
                    continue;
                }
                let names: Vec<&str> = comps.by_name.keys().map(String::as_str).collect();
                if let Ok(assets) = comps.collect_assets_for(&names) {
                    for (rel, _) in assets {
                        if let Some(fs_path) = env.package_fs_path(pkg_id, &rel) {
                            inputs.insert(fs_path);
                        }
                    }
                }
            }
        }
        Ok(Prepared {
            files: Files::new(&self.root).with_inputs(inputs),
            options,
            resolved_replacements,
            packages,
        })
    }
}

/// Options for building or checking one or more package sites from `Notist.toml`.
#[derive(Clone, Default)]
pub struct BuildOptions {
    pub output: Option<PathBuf>,
    pub all: bool,
    pub names: Vec<String>,
    pub jobs: Option<std::num::NonZeroUsize>,
    pub params: BTreeMap<String, String>,
    pub dry_run: bool,
    pub offline: bool,
    pub overrides: SiteOverrides,
    pub bundler: Option<Arc<dyn ComponentBundler>>,
}

/// Build or dry-run check one or more package sites with full CLI options and optional component bundler.
pub fn run_build(config: Option<&Path>, options: &BuildOptions) -> ExitCode {
    run_site(
        config,
        options.output.as_deref(),
        options.all,
        &options.names,
        options.jobs,
        &options.params,
        options.dry_run,
        options.offline,
        &options.overrides,
        options.bundler.as_ref(),
    )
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
    run_site(
        config,
        output,
        all,
        names,
        jobs,
        params,
        false,
        false,
        &SiteOverrides::default(),
        None,
    )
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
    run_site(
        config,
        output,
        all,
        names,
        jobs,
        params,
        false,
        offline,
        &SiteOverrides::default(),
        None,
    )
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
    run_site(
        config,
        output,
        all,
        names,
        jobs,
        params,
        false,
        offline,
        &SiteOverrides {
            drafts,
            ..SiteOverrides::default()
        },
        None,
    )
}

/// Dry-run check one or more package sites configured via `Notist.toml`.
pub fn check(
    config: Option<&Path>,
    all: bool,
    names: &[String],
    jobs: Option<std::num::NonZeroUsize>,
    params: &BTreeMap<String, String>,
) -> ExitCode {
    run_site(
        config,
        None,
        all,
        names,
        jobs,
        params,
        true,
        false,
        &SiteOverrides::default(),
        None,
    )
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
    run_site(
        config,
        None,
        all,
        names,
        jobs,
        params,
        true,
        offline,
        &SiteOverrides::default(),
        None,
    )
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
    run_site(
        config,
        None,
        all,
        names,
        jobs,
        params,
        true,
        offline,
        &SiteOverrides {
            drafts,
            ..SiteOverrides::default()
        },
        None,
    )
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
    overrides: &SiteOverrides,
    bundler: Option<&Arc<dyn ComponentBundler>>,
) -> ExitCode {
    let result = (|| {
        let current = locate(config)?;
        let mut manifest_cache = ManifestCache::new();
        let (mut scope, _) = discover(&current, offline, &mut manifest_cache)?;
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
        let root_is_virtual = manifest_cache.read(&current)?.1.package.is_none();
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
            scope.packages[index].overrides = overrides.clone();
            scope.packages[index].prepare()?;
        }
        let executor = runner::executor(jobs)?;
        for index in indices {
            let result = if dry_run {
                runner::check_package(&scope.packages[index], &executor, bundler)
            } else {
                runner::build_package(&scope.packages[index], &executor, bundler)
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

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn d6_watch_inputs_and_observed_reads_include_path_pkg_data_components_manifest_and_lock() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();

        std::fs::write(
            root.join("Notist.toml"),
            r#"[package]
name = "site"

[dependencies]
pkg = { path = "./pkg" }

[site]
title = "Watch Test"
content = "docs"
"#,
        )
        .unwrap();
        std::fs::write(root.join("Notist.lock"), "version = 1\n").unwrap();
        std::fs::create_dir_all(root.join("pkg/components")).unwrap();
        std::fs::write(root.join("pkg/Notist.toml"), "[package]\nname = \"pkg\"\n").unwrap();
        std::fs::write(root.join("pkg/data.txt"), "observed-data").unwrap();
        std::fs::write(
            root.join("pkg/lib.not"),
            r#"
fn card(label: String) -> Block;
fn msg() -> Inline { text(read_text(p"/data.txt")) }
"#,
        )
        .unwrap();
        std::fs::write(
            root.join("pkg/components/card.js"),
            "export default class Card extends HTMLElement {}\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(
            root.join("docs/index.md"),
            "#import \"pkg\" as pkg\n\n#pkg.msg()\n\n#pkg.card(\"ok\")\n",
        )
        .unwrap();

        let mut cache = ManifestCache::new();
        let (scope, _) = discover(&root.join("Notist.toml"), true, &mut cache).unwrap();
        assert_eq!(scope.packages.len(), 1);
        let executor = runner::executor(None).unwrap();
        let built = runner::assemble(&scope.packages[0], false, &executor, None).unwrap();
        assert!(!built.artifact.pages.is_empty());

        let observed: Vec<PathBuf> = built
            .observed
            .into_iter()
            .map(|p| std::fs::canonicalize(&p).unwrap_or(p))
            .collect();
        let has = |rel: &str| {
            let expected = std::fs::canonicalize(root.join(rel)).unwrap();
            observed.contains(&expected)
        };
        assert!(has("Notist.lock"), "Notist.lock missing: {observed:?}");
        assert!(has("pkg/Notist.toml"), "pkg/Notist.toml missing: {observed:?}");
        assert!(has("pkg/lib.not"), "pkg/lib.not missing: {observed:?}");
        assert!(
            has("pkg/components/card.js"),
            "pkg/components/card.js missing: {observed:?}"
        );
        assert!(has("pkg/data.txt"), "pkg/data.txt missing: {observed:?}");
    }
}
