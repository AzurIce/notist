//! Web Component resolution on top of the generic offline ES module bundler.
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use super::bundler::{ModuleBundler, ModuleEntry};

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
            module_entry: ModuleEntry::disk(root, entry.clone(), label),
            tag: c.tag.clone(),
            output: PathBuf::from(&c.mount_entry_rel),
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
            entry,
        }))
    }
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
