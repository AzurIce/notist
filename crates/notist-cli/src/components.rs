//! Web Component resolution and bundling on top of the generic offline ES module bundler.
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    path::{Path, PathBuf},
};

pub use super::bundler::BundleFormat;
use super::bundler::{ModuleBundler, ModuleEntry, bundle_virtual_entry, resolve_entry_under_root};

#[derive(Clone, Debug)]
pub struct BundleEntry {
    pub tag: String,
    pub module: String,
    pub name: String,
    pub root: PathBuf,
    pub entry: PathBuf,
}

#[derive(Clone, Debug)]
pub struct BundleResult {
    pub code: String,
    pub warnings: Vec<String>,
    pub inputs: BTreeSet<PathBuf>,
}

#[derive(Clone)]
pub struct Component {
    pub tag: String,
    pub output: PathBuf,
    pub entry: PathBuf,
    pub hash: String,
    pub code: String,
    pub inputs: BTreeSet<PathBuf>,
}

pub struct ComponentTarget {
    pub module_entry: ModuleEntry,
    pub tag: String,
    pub output: PathBuf,
    pub root: PathBuf,
    pub entry: PathBuf,
}

pub fn resolve_target(
    compiled: &notist::Compiled,
    packages: Option<&notist::packages::ResolvedPackageEnv>,
    module: &str,
    name: &str,
) -> Result<Option<ComponentTarget>> {
    if let Some((pkg, c)) = packages.and_then(|p| p.resolve_component(module, name)) {
        let mut root = pkg.fs_root.clone().context("missing package root")?;
        if let Some(dir) = &c.pkg_asset_dir {
            ensure!(
                notist::RootedDir::open(&root)?.exists_dir(dir),
                "invalid component asset directory {dir}"
            );
            root.push(dir);
        }
        let entry = c.fs_entry_path.clone().context("missing component entry")?;
        let label = format!("component {module}::{name} ({})", entry.display());
        Ok(Some(ComponentTarget {
            module_entry: ModuleEntry::disk(root.clone(), entry.clone(), label),
            tag: c.tag.clone(),
            output: PathBuf::from(&c.mount_entry_rel),
            root,
            entry,
        }))
    } else {
        let root = compiled.vroot();
        let rooted = notist::RootedDir::open(root)?;
        let Some(rel) = notist_html::web_component_script_candidates(module, name)
            .into_iter()
            .find(|p| rooted.exists_regular_file(p))
        else {
            return Ok(None);
        };
        let entry = root.join(&rel);
        let label = format!("component {module}::{name} ({})", entry.display());
        Ok(Some(ComponentTarget {
            module_entry: ModuleEntry::disk(root.to_owned(), entry.clone(), label),
            tag: notist_html::web_component_tag(module, name),
            output: Path::new("_notist/components").join(rel),
            root: root.to_owned(),
            entry,
        }))
    }
}

pub fn resolve_entry(
    compiled: &notist::Compiled,
    packages: Option<&notist::packages::ResolvedPackageEnv>,
    module: &str,
    name: &str,
) -> Result<Option<(BundleEntry, PathBuf)>> {
    let Some(target) = resolve_target(compiled, packages, module, name)? else {
        return Ok(None);
    };
    Ok(Some((
        BundleEntry {
            tag: target.tag,
            module: module.to_owned(),
            name: name.to_owned(),
            root: target.root,
            entry: target.entry,
        },
        target.output,
    )))
}

pub fn build_with(
    bundler: &mut ModuleBundler,
    compiled: &notist::Compiled,
    packages: Option<&notist::packages::ResolvedPackageEnv>,
    module: &str,
    name: &str,
) -> Result<Option<Component>> {
    let Some(target) = resolve_target(compiled, packages, module, name)? else {
        return Ok(None);
    };
    let bundled = bundler.bundle(&target.module_entry)?;
    Ok(Some(Component {
        tag: target.tag,
        output: target.output,
        entry: bundled.entry.unwrap_or(target.entry),
        hash: bundled.hash,
        code: bundled.code,
        inputs: bundled.inputs,
    }))
}

/// Bundle one or more Web Components and their `customElements.define(...)`
/// registrations into a single offline ES module or classic IIFE script.
pub fn bundle_components(format: BundleFormat, entries: &[BundleEntry]) -> Result<BundleResult> {
    ensure!(!entries.is_empty(), "no components to bundle");
    let mut roots = Vec::new();
    let mut virtual_entries = BTreeMap::new();
    let mut entry_source = String::new();

    for (idx, item) in entries.iter().enumerate() {
        let (canon_root, resolved_entry) = resolve_entry_under_root(&item.root, &item.entry)
            .with_context(|| {
                format!(
                    "component {}::{} ({})",
                    item.module,
                    item.name,
                    item.entry.display()
                )
            })?;
        if !roots.contains(&canon_root) {
            roots.push(canon_root);
        }
        let virtual_spec = format!("\0notist:component-entry-{idx}");
        virtual_entries.insert(virtual_spec.clone(), resolved_entry);
        let spec_lit = notist::js_string_literal(&virtual_spec);
        let tag_lit = notist::js_string_literal(&item.tag);
        let _ = writeln!(
            entry_source,
            "import * as _c_{idx} from {spec_lit};\nif (!customElements.get({tag_lit})) {{ const C = _c_{idx}.default ?? Object.values(_c_{idx}).find(v => typeof v === 'function'); if (C) customElements.define({tag_lit}, C); }}"
        );
    }

    let bundled = bundle_virtual_entry(format, entry_source, roots, virtual_entries)?;
    Ok(BundleResult {
        code: bundled.code,
        warnings: bundled.warnings,
        inputs: bundled.inputs,
    })
}

#[cfg(feature = "ssg")]
#[derive(Debug, Default)]
pub struct SsgComponentBundler;

#[cfg(feature = "ssg")]
impl notist_ssg::ComponentBundler for SsgComponentBundler {
    fn bundle(
        &self,
        mode: notist_ssg::BundleMode,
        entries: &[notist_ssg::ComponentEntry],
    ) -> std::result::Result<notist_ssg::BundledComponents, String> {
        let format = match mode {
            notist_ssg::BundleMode::Raw => {
                return Err("raw bundle mode does not invoke the component bundler".into());
            }
            notist_ssg::BundleMode::Esm => BundleFormat::Esm,
            notist_ssg::BundleMode::Iife => BundleFormat::Iife,
        };
        let bundle_entries: Vec<BundleEntry> = entries
            .iter()
            .map(|e| BundleEntry {
                tag: e.tag.clone(),
                module: e.module.clone(),
                name: e.name.clone(),
                root: e.root.clone(),
                entry: e.entry.clone(),
            })
            .collect();
        let result = bundle_components(format, &bundle_entries).map_err(|e| format!("{e:#}"))?;
        Ok(notist_ssg::BundledComponents {
            code: result.code,
            warnings: result.warnings,
            inputs: result.inputs.into_iter().collect(),
        })
    }
}
