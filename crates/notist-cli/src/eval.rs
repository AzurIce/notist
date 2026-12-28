//! Shared document evaluation and [`RenderManifest`] construction used by
//! both `notist eval` (CLI) and `notist lsp` (`notist/evaluateDocument` /
//! `notist/evalWidgets`).
//!
//! Keeps a strict boundary between transport-neutral [`RenderManifest`] (zero
//! host absolute paths, safe for LSP) and CLI-only [`EvalDiskFiles`] (exact
//! host disk paths for downstream tools such as `notist-slides` and
//! `notist-timeline`).

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use notist::manifest::ManifestCache;
use notist::packages::{
    DiskFileTree, PackageComponents, ResolveMode, ResolvedPackageComponent, ResolvedPackageEnv,
};
use notist::{
    Block, BlockKind, CustomValue, DOCUMENT_FRONTEND_EXTENSIONS, DiscoverOptions, FileTree, Inline,
    InlineKind, LinkKind, MAX_READ_BYTES, PackageId, ProjectContext, ProjectKey, PublishOwner,
    PublishPlan, ResourcePath, ResourceRoot, RootedDir, WikiLinkResolution, WorkspaceSession,
    discover_workspace_sources, heading_slug, is_workspace_source_path, relative_posix_path,
    resolve_document_anchor, resolve_wikilink_target, split_wikilink_raw,
};
use notist_core::ide::resolve_local_link_target;
use notist_html::{
    collect_custom_nodes, collect_document_headings, collect_resource_paths,
    web_component_script_candidates, web_component_tag,
};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PackageMountEntry {
    pub package_id: String,
    pub rel: String,
    pub mount_rel: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RequiredComponent {
    pub tag: String,
    pub module_path: String,
    pub name: String,
    pub entry_path: Option<String>,
    pub script_candidates: Vec<String>,
    #[serde(rename = "assetHash", skip_serializing_if = "Option::is_none")]
    pub asset_hash: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RenderManifest {
    pub components: Vec<RequiredComponent>,
    pub component_tags: BTreeMap<String, String>,
    pub package_assets: Vec<String>,
    pub verified_package_mounts: Vec<PackageMountEntry>,
    pub wikilink_hrefs: BTreeMap<String, String>,
    pub vroot_prefix: Option<String>,
    pub dependencies: BTreeMap<String, String>,
    pub layout_module_key: Option<String>,
    pub missing_assets: Vec<String>,
}

/// CLI-only host disk path mappings accompanying a [`RenderManifest`].
/// Never included in LSP responses so the LSP protocol leaks zero host paths.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EvalDiskFiles {
    pub workspace_root: String,
    pub project_root: String,
    pub doc_path: String,
    pub doc_rel_path: String,
    pub package_mounts: BTreeMap<String, String>,
    pub component_entries: BTreeMap<String, String>,
}

/// JSON response emitted by `notist eval <file>`, isomorphic to LSP
/// `EvaluateDocumentResponse` with the CLI-only `files` disk map.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CliEvaluateDocumentResponse {
    pub ir_version: u32,
    pub ir: Option<notist::wire::BlockWire>,
    pub title: Option<String>,
    pub manifest: RenderManifest,
    pub files: EvalDiskFiles,
    pub error: Option<String>,
    pub missing_imports: Vec<String>,
    pub missing_data: Vec<String>,
}

#[cfg_attr(not(feature = "lsp"), allow(dead_code))]
#[derive(Clone)]
pub(crate) struct AuthorizedPackageAsset {
    pub rel: String,
    pub files: Arc<dyn FileTree>,
}

pub(crate) struct PlannedAssets {
    pub tags: BTreeMap<(String, String), String>,
    pub components: Vec<RequiredComponent>,
    pub verified_pkg_mounts: BTreeMap<ResourcePath, String>,
    pub authorized_assets: HashMap<String, AuthorizedPackageAsset>,
    pub missing_assets: Vec<String>,
    pub disk_package_mounts: BTreeMap<String, PathBuf>,
    pub disk_component_entries: BTreeMap<String, PathBuf>,
}

pub(crate) struct DocumentManifestInputs {
    pub custom_nodes: BTreeSet<(String, String)>,
    pub resource_paths: Vec<ResourcePath>,
    pub wikilink_targets: Vec<String>,
}

struct Fnv1a64(u64);

impl Fnv1a64 {
    const OFFSET_BASIS: u64 = 0xcbf29ce484222325;
    const PRIME: u64 = 0x100000001b3;

    fn new() -> Self {
        Self(Self::OFFSET_BASIS)
    }

    fn update(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
    }

    fn update_file(&mut self, rel_path: &str, bytes: &[u8]) {
        self.update(&(rel_path.len() as u64).to_le_bytes());
        self.update(rel_path.as_bytes());
        self.update(&[0xff]);
        self.update(&(bytes.len() as u64).to_le_bytes());
        self.update(bytes);
        self.update(&[0x00]);
    }

    fn finish_hex(self) -> String {
        format!("{:016x}", self.0)
    }
}

fn is_rel_under_dir(rel: &str, dir: &str) -> bool {
    rel == dir
        || rel
            .strip_prefix(dir)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn component_owns_asset_for_hash(
    comps: &PackageComponents,
    comp: &ResolvedPackageComponent,
    pkg_rel: &str,
) -> bool {
    if pkg_rel == comp.pkg_entry_rel {
        return true;
    }
    for other in comps.by_name.values() {
        if other.name == comp.name {
            continue;
        }
        if pkg_rel == other.pkg_entry_rel {
            return false;
        }
        if let Some(other_dir) = other.pkg_entry_rel.strip_suffix("/index.js")
            && !is_rel_under_dir(&comp.pkg_entry_rel, other_dir)
            && is_rel_under_dir(pkg_rel, other_dir)
        {
            return false;
        }
        if let Some(other_dir) = other.pkg_asset_dir.as_deref()
            && other_dir != "components"
            && comp.pkg_asset_dir.as_deref() != Some(other_dir)
            && !is_rel_under_dir(&comp.pkg_entry_rel, other_dir)
            && is_rel_under_dir(pkg_rel, other_dir)
        {
            return false;
        }
    }
    true
}

#[cfg_attr(not(feature = "lsp"), allow(dead_code))]
pub(crate) fn compute_package_asset_hash(rel: &str, files: &dyn FileTree) -> Option<String> {
    let bytes = files.read(rel).ok()?;
    let mut hasher = Fnv1a64::new();
    hasher.update_file(rel, &bytes);
    Some(hasher.finish_hex())
}

fn compute_package_component_asset_hash(
    comps: &PackageComponents,
    comp: &ResolvedPackageComponent,
    files: &dyn FileTree,
    asset_pairs: &[(String, String)],
) -> Option<String> {
    let mut rels: Vec<&str> = asset_pairs
        .iter()
        .map(|(pkg_rel, _)| pkg_rel.as_str())
        .filter(|pkg_rel| component_owns_asset_for_hash(comps, comp, pkg_rel))
        .collect();
    rels.sort_unstable();
    rels.dedup();
    if rels.is_empty() {
        return None;
    }
    let mut hasher = Fnv1a64::new();
    let mut hashed_any = false;
    for pkg_rel in rels {
        if let Ok(bytes) = files.read(pkg_rel) {
            hasher.update_file(pkg_rel, &bytes);
            hashed_any = true;
        }
    }
    hashed_any.then(|| hasher.finish_hex())
}

fn compute_local_component_asset_hash(
    vroot: &Path,
    rooted_vroot: Option<&RootedDir>,
    entry_path: &str,
) -> Option<String> {
    let rooted = rooted_vroot?;
    let mut hasher = Fnv1a64::new();
    let mut hashed_any = false;
    if let Some(comp_dir) = entry_path.strip_suffix("/index.js") {
        let tree = DiskFileTree::new(vroot.to_path_buf());
        let mut rels = tree.list_files_under_explicit_dir(comp_dir).ok()?;
        rels.sort();
        rels.dedup();
        for rel in rels {
            if let Ok(bytes) = rooted.read_bounded(&rel, MAX_READ_BYTES) {
                hasher.update_file(&rel, &bytes);
                hashed_any = true;
            }
        }
    } else if let Ok(bytes) = rooted.read_bounded(entry_path, MAX_READ_BYTES) {
        hasher.update_file(entry_path, &bytes);
        hashed_any = true;
    }
    hashed_any.then(|| hasher.finish_hex())
}

pub(crate) fn canonical_or_norm(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            notist::resources::normalize(path)
        } else {
            std::env::current_dir()
                .map(|cwd| notist::resources::normalize(&cwd.join(path)))
                .unwrap_or_else(|_| notist::resources::normalize(path))
        }
    })
}

pub(crate) fn is_safe_rel_path(rel: &str) -> bool {
    let path = Path::new(rel);
    !rel.is_empty()
        && !path.is_absolute()
        && !path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
}

pub(crate) fn normalize_rel(path: &str) -> String {
    let owned = path.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for seg in owned.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

pub(crate) fn path_to_rel_under_vroot(vroot: &Path, path: &Path) -> String {
    if let Ok(rel) = path.strip_prefix(vroot) {
        return normalize_rel(&rel.to_string_lossy());
    }
    if let (Ok(canon_root), Ok(canon_path)) =
        (std::fs::canonicalize(vroot), std::fs::canonicalize(path))
        && let Ok(rel) = canon_path.strip_prefix(&canon_root)
    {
        return normalize_rel(&rel.to_string_lossy());
    }
    notist::engine::to_virtual_path(vroot, path)
}

/// Compute the POSIX relative prefix from `workspace_root` to a project's
/// logical root `vroot` (e.g. `"book"` when `workspace_root` is `/repo` and
/// the document belongs to member `/repo/book`).
///
/// Returns `None` when `workspace_root` is unset, equals `vroot`, or `vroot`
/// is outside `workspace_root`.
pub(crate) fn vroot_prefix_under_workspace(
    workspace_root: Option<&Path>,
    vroot: &Path,
) -> Option<String> {
    let ws_root = workspace_root?;
    let rel = if let Ok(r) = vroot.strip_prefix(ws_root) {
        r.to_path_buf()
    } else {
        let canon_ws = canonical_or_norm(ws_root);
        let canon_vroot = canonical_or_norm(vroot);
        canon_vroot.strip_prefix(&canon_ws).ok()?.to_path_buf()
    };
    let norm = normalize_rel(&rel.to_string_lossy());
    (!norm.is_empty()).then_some(norm)
}

/// Prefix a `vroot`-relative POSIX path with `vroot_prefix` (if any) so that
/// workspace-local component entries and media asset paths are relative to the
/// workspace root.
pub(crate) fn prefix_workspace_rel(vroot_prefix: Option<&str>, vroot_rel: &str) -> String {
    let clean = normalize_rel(vroot_rel);
    match vroot_prefix {
        Some(prefix) if !prefix.is_empty() => {
            if clean.is_empty() {
                prefix.to_owned()
            } else {
                format!("{prefix}/{clean}")
            }
        }
        _ => clean,
    }
}

/// Build a bounded, no-follow on-demand data loader (`D7.2`) reading workspace
/// files via `RootedDir` and package files via `FileTree`.
pub(crate) fn make_on_demand_loader(
    vroot: PathBuf,
    pkg_trees: BTreeMap<PackageId, Arc<dyn FileTree>>,
) -> impl Fn(&ResourcePath) -> std::result::Result<Option<String>, String> + Sync + use<> {
    move |path: &ResourcePath| match path.root() {
        ResourceRoot::Workspace => {
            if path.is_root() {
                return Err("cannot read workspace root directory as a file".into());
            }
            let rel = path.rel();
            if !is_safe_rel_path(rel) {
                return Ok(None);
            }
            let Ok(rooted) = RootedDir::open(&vroot) else {
                return Ok(None);
            };
            match rooted.read_bounded(rel, MAX_READ_BYTES) {
                Ok(bytes) => String::from_utf8(bytes)
                    .map(Some)
                    .map_err(|_| format!("data resource `{rel}` is not valid UTF-8")),
                Err(notist::RootedIoError::NotFound(_)) => Ok(None),
                Err(err) => Err(format!("failed to read `{rel}`: {err}")),
            }
        }
        ResourceRoot::Package(pkg_id) => {
            if path.is_root() {
                return Err(format!(
                    "cannot read package root directory of `{pkg_id}` as a file"
                ));
            }
            let Some(tree) = pkg_trees.get(pkg_id) else {
                return Ok(None);
            };
            match tree.read_str(path.rel()) {
                Ok(text) => Ok(Some(text.to_string())),
                Err(_) => Ok(None),
            }
        }
    }
}

/// Extract document title matching `notist/evaluateDocument`: explicit
/// `@!Page { title }` (when `ssg` feature is enabled), falling back to the
/// first heading text.
pub(crate) fn extract_document_title(block: &Block) -> Option<String> {
    #[cfg(feature = "ssg")]
    let explicit_title = notist_ssg::extract_page_metadata(block).title;
    #[cfg(not(feature = "ssg"))]
    let explicit_title: Option<String> = None;

    explicit_title.or_else(|| {
        collect_document_headings(block)
            .into_iter()
            .next()
            .map(|h| h.text)
    })
}

/// Collect custom nodes, resource paths, and WikiLink targets from an
/// evaluated document block.
pub(crate) fn collect_document_manifest_inputs(block: &Block) -> DocumentManifestInputs {
    let custom_nodes = collect_custom_nodes(block);
    let resource_paths: Vec<ResourcePath> = collect_resource_paths(block).into_iter().collect();
    let mut wikilink_targets = Vec::new();
    collect_block_wikilink_targets(block, &mut wikilink_targets);
    DocumentManifestInputs {
        custom_nodes,
        resource_paths,
        wikilink_targets,
    }
}

/// Build the fallback [`RenderManifest`] returned when document evaluation
/// fails (preserving `vrootPrefix`, `dependencies`, and `layoutModuleKey`).
pub(crate) fn error_render_manifest(
    vroot_prefix: Option<String>,
    package_env: Option<&ResolvedPackageEnv>,
) -> RenderManifest {
    let dependencies = package_env
        .map(ResolvedPackageEnv::dependency_entries)
        .unwrap_or_default();
    let layout_module_key = package_env.and_then(|e| e.dependency_entry("layout"));
    RenderManifest {
        vroot_prefix,
        dependencies,
        layout_module_key,
        ..RenderManifest::default()
    }
}

/// Reuse [`PublishPlan`] to compute the exact authorized set of package assets
/// (used component closures + verified referenced `ResourceRoot::Package`
/// assets), align missing-JS component fallback with HTML/SSG (`L4`), and
/// record real disk paths for CLI callers.
pub(crate) fn plan_assets(
    custom_nodes: BTreeSet<(String, String)>,
    resource_paths: &[ResourcePath],
    vroot: &Path,
    vroot_prefix: Option<&str>,
    package_env: Option<&ResolvedPackageEnv>,
) -> PlannedAssets {
    let mut publish_plan = PublishPlan::new();
    let mut tags: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut components: Vec<RequiredComponent> = Vec::with_capacity(custom_nodes.len());
    let mut authorized_assets: HashMap<String, AuthorizedPackageAsset> = HashMap::new();
    let mut missing_assets: Vec<String> = Vec::new();
    let mut disk_package_mounts: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut disk_component_entries: BTreeMap<String, PathBuf> = BTreeMap::new();
    let rooted_vroot = RootedDir::open(vroot).ok();

    for (module_path, name) in custom_nodes {
        if let Some((comps, comp)) =
            package_env.and_then(|env| env.resolve_component(&module_path, &name))
        {
            let mut component_ready = false;
            let mut asset_hash = None;
            match comps.collect_assets_for(&[comp.name.as_str()]) {
                Ok(asset_pairs) => {
                    if let Some(files) = &comps.files {
                        let mut claim_ok = true;
                        for (pkg_rel, mount_rel) in &asset_pairs {
                            if let Err(err) = publish_plan.claim(
                                mount_rel,
                                PublishOwner::ComponentAsset {
                                    component: comp.name.clone(),
                                    source: pkg_rel.clone(),
                                },
                                format!("pkg:{}/{}", comp.pkg_id.as_str(), pkg_rel),
                            ) {
                                missing_assets.push(err);
                                claim_ok = false;
                                break;
                            }
                            authorized_assets.insert(
                                mount_rel.clone(),
                                AuthorizedPackageAsset {
                                    rel: pkg_rel.clone(),
                                    files: Arc::clone(files),
                                },
                            );
                            if let Some(fs_root) = &comps.fs_root {
                                disk_package_mounts.insert(
                                    mount_rel.clone(),
                                    canonical_or_norm(&fs_root.join(pkg_rel)),
                                );
                            }
                        }
                        if claim_ok
                            && publish_plan
                                .register_component(
                                    module_path.clone(),
                                    name.clone(),
                                    comp.tag.clone(),
                                    &comp.mount_entry_rel,
                                )
                                .is_ok()
                        {
                            component_ready = true;
                            asset_hash = compute_package_component_asset_hash(
                                comps,
                                comp,
                                files.as_ref(),
                                &asset_pairs,
                            );
                        }
                    }
                }
                Err(err) => {
                    missing_assets.push(err);
                }
            }
            if component_ready {
                tags.insert((module_path.clone(), name.clone()), comp.tag.clone());
                let fs_entry = comp
                    .fs_entry_path
                    .as_deref()
                    .map(canonical_or_norm)
                    .or_else(|| {
                        comps
                            .fs_root
                            .as_deref()
                            .map(|r| canonical_or_norm(&r.join(&comp.pkg_entry_rel)))
                    });
                if let Some(fs_entry) = fs_entry {
                    disk_component_entries.insert(comp.mount_entry_rel.clone(), fs_entry);
                }
            }
            components.push(RequiredComponent {
                tag: comp.tag.clone(),
                module_path,
                name,
                entry_path: component_ready.then(|| comp.mount_entry_rel.clone()),
                script_candidates: vec![comp.mount_entry_rel.clone()],
                asset_hash,
            });
        } else {
            let tag = web_component_tag(&module_path, &name);
            let vroot_candidates = web_component_script_candidates(&module_path, &name);
            let vroot_entry_path = vroot_candidates
                .iter()
                .find(|cand| {
                    is_safe_rel_path(cand)
                        && rooted_vroot
                            .as_ref()
                            .is_some_and(|dir| dir.exists_regular_file(cand))
                })
                .cloned();
            let asset_hash = vroot_entry_path.as_deref().and_then(|entry| {
                compute_local_component_asset_hash(vroot, rooted_vroot.as_ref(), entry)
            });
            // Align fallback with HTML/SSG (`L4`): ONLY register a custom element tag
            // when a real JS module entry exists! Otherwise `notist-html` emits the
            // unified semantic fallback (`<div class="notist-component-fallback">`).
            if vroot_entry_path.is_some() {
                tags.insert((module_path.clone(), name.clone()), tag.clone());
            }
            let entry_path = vroot_entry_path
                .as_deref()
                .map(|entry| prefix_workspace_rel(vroot_prefix, entry));
            if let (Some(entry_key), Some(vroot_entry)) = (&entry_path, &vroot_entry_path) {
                disk_component_entries
                    .insert(entry_key.clone(), canonical_or_norm(&vroot.join(vroot_entry)));
            }
            let script_candidates = vroot_candidates
                .iter()
                .map(|cand| prefix_workspace_rel(vroot_prefix, cand))
                .collect();
            components.push(RequiredComponent {
                tag,
                module_path,
                name,
                entry_path,
                script_candidates,
                asset_hash,
            });
        }
    }

    // Verify existence of every referenced `ResourceRoot::Package` asset and add
    // ONLY existing referenced files to the `PublishPlan` allowlist (`L4`).
    let mut verified_pkg_mounts: BTreeMap<ResourcePath, String> = BTreeMap::new();
    let mut seen_missing: BTreeSet<String> = BTreeSet::new();
    for path in resource_paths {
        let ResourceRoot::Package(pkg_id) = path.root() else {
            continue;
        };
        if path.is_root() || verified_pkg_mounts.contains_key(path) {
            continue;
        }
        let rel = path.rel();
        let resolved_tree: Option<Arc<dyn FileTree>> = package_env.and_then(|env| {
            env.package_components
                .get(pkg_id)
                .and_then(|c| c.files.clone())
                .or_else(|| env.import_context.package_trees.get(pkg_id).cloned())
        });
        let mount_rel = package_env.and_then(|env| env.package_mount_path(pkg_id, rel));

        if let (Some(files), Some(mount_rel)) = (resolved_tree, mount_rel)
            && files.exists(rel)
        {
            match publish_plan.claim(
                &mount_rel,
                PublishOwner::PackageAsset {
                    package_id: pkg_id.as_str().to_owned(),
                    rel: rel.to_owned(),
                },
                format!("pkg:{}/{rel}", pkg_id.as_str()),
            ) {
                Ok(_) => {
                    authorized_assets.insert(
                        mount_rel.clone(),
                        AuthorizedPackageAsset {
                            rel: rel.to_owned(),
                            files,
                        },
                    );
                    if let Some(fs_path) =
                        package_env.and_then(|env| env.package_fs_path(pkg_id, rel))
                    {
                        disk_package_mounts.insert(mount_rel.clone(), canonical_or_norm(&fs_path));
                    }
                    verified_pkg_mounts.insert(path.clone(), mount_rel);
                }
                Err(err) => {
                    if seen_missing.insert(err.clone()) {
                        missing_assets.push(err);
                    }
                }
            }
        } else {
            let msg = format!("missing package asset `{path}`");
            if seen_missing.insert(msg.clone()) {
                missing_assets.push(msg);
            }
        }
    }

    PlannedAssets {
        tags,
        components,
        verified_pkg_mounts,
        authorized_assets,
        missing_assets,
        disk_package_mounts,
        disk_component_entries,
    }
}

/// Resolve WikiLink targets (including cross-document anchor canonicalization)
/// against a [`WorkspaceSession`].
pub(crate) fn resolve_wikilink_hrefs(
    session: &WorkspaceSession,
    rel: &str,
    wikilink_targets: Vec<String>,
) -> BTreeMap<String, String> {
    let ws_files = session.workspace_files();
    let mut resolved_map = BTreeMap::new();
    for raw in wikilink_targets {
        if resolved_map.contains_key(&raw) {
            continue;
        }
        if let WikiLinkResolution::Resolved { target, anchor } =
            resolve_wikilink_target(rel, &raw, &ws_files)
        {
            let mut href = if target == rel && anchor.is_some() {
                String::new()
            } else {
                relative_posix_path(rel, &target)
            };
            if let Some(a) = anchor {
                let canonical = session
                    .document_summary(&target)
                    .and_then(|s| {
                        resolve_document_anchor(&s.anchors, &a).map(|(k, _)| k.to_owned())
                    })
                    .unwrap_or_else(|| heading_slug(&a));
                href.push('#');
                href.push_str(&canonical);
            }
            resolved_map.insert(raw, href);
        }
    }
    resolved_map
}

/// Assemble the transport-neutral [`RenderManifest`] from [`PlannedAssets`]
/// and pre-resolved `wikilink_hrefs`.
pub(crate) fn assemble_render_manifest(
    planned: &PlannedAssets,
    wikilink_hrefs: BTreeMap<String, String>,
    vroot_prefix: Option<String>,
    package_env: Option<&ResolvedPackageEnv>,
) -> RenderManifest {
    let mut package_assets: Vec<String> = planned.authorized_assets.keys().cloned().collect();
    package_assets.sort();

    let component_tags: BTreeMap<String, String> = planned
        .tags
        .iter()
        .map(|((module, name), tag)| (format!("{module}::{name}"), tag.clone()))
        .collect();

    let verified_package_mounts: Vec<PackageMountEntry> = planned
        .verified_pkg_mounts
        .iter()
        .filter_map(|(res_path, mount_rel)| {
            let ResourceRoot::Package(pkg_id) = res_path.root() else {
                return None;
            };
            Some(PackageMountEntry {
                package_id: pkg_id.as_str().to_owned(),
                rel: res_path.rel().to_owned(),
                mount_rel: mount_rel.clone(),
            })
        })
        .collect();

    let dependencies = package_env
        .map(ResolvedPackageEnv::dependency_entries)
        .unwrap_or_default();
    let layout_module_key = package_env.and_then(|e| e.dependency_entry("layout"));

    RenderManifest {
        components: planned.components.clone(),
        component_tags,
        package_assets,
        verified_package_mounts,
        wikilink_hrefs,
        vroot_prefix,
        dependencies,
        layout_module_key,
        missing_assets: planned.missing_assets.clone(),
    }
}

pub(crate) fn collect_block_wikilink_targets(block: &Block, out: &mut Vec<String>) {
    fn walk_cv(v: &CustomValue, out: &mut Vec<String>) {
        match v {
            CustomValue::Inline(inl) => walk_inline(inl, out),
            CustomValue::Block(blk) => collect_block_wikilink_targets(blk, out),
            CustomValue::DataList(items) | CustomValue::ContentList(items) => {
                for item in items.iter() {
                    walk_cv(item, out);
                }
            }
            _ => {}
        }
    }
    fn walk_inline(inline: &Inline, out: &mut Vec<String>) {
        match &inline.node().kind {
            InlineKind::WikiLink { target, label } => {
                out.push(target.to_string());
                walk_inline(label, out);
            }
            InlineKind::Fragment(items) => {
                for item in items.iter() {
                    walk_inline(item, out);
                }
            }
            InlineKind::Strong(inner)
            | InlineKind::Emph(inner)
            | InlineKind::Strike(inner)
            | InlineKind::Underline(inner)
            | InlineKind::Link { label: inner, .. }
            | InlineKind::LinkPath { label: inner, .. } => walk_inline(inner, out),
            InlineKind::Custom(custom) => {
                for (_, v) in custom.props.iter() {
                    walk_cv(v, out);
                }
                if let Some(slot) = &custom.default_slot {
                    walk_cv(slot, out);
                }
            }
            _ => {}
        }
    }

    match &block.node().kind {
        BlockKind::Fragment(items) | BlockKind::List { items, .. } => {
            for item in items.iter() {
                collect_block_wikilink_targets(item, out);
            }
        }
        BlockKind::Paragraph(inl) | BlockKind::Heading { title: inl, .. } => {
            walk_inline(inl, out);
        }
        BlockKind::Document(body)
        | BlockKind::Callout { body, .. }
        | BlockKind::ListItem(body)
        | BlockKind::Quote(body)
        | BlockKind::Div(body)
        | BlockKind::SectionBox(body) => collect_block_wikilink_targets(body, out),
        BlockKind::Section { heading, body } => {
            collect_block_wikilink_targets(heading, out);
            collect_block_wikilink_targets(body, out);
        }
        BlockKind::Table { headers, rows, .. } => {
            for cell in headers.iter() {
                walk_inline(cell, out);
            }
            for row in rows.iter() {
                for cell in row.iter() {
                    walk_inline(cell, out);
                }
            }
        }
        BlockKind::Custom(custom) => {
            for (_, v) in custom.props.iter() {
                walk_cv(v, out);
            }
            if let Some(slot) = &custom.default_slot {
                walk_cv(slot, out);
            }
        }
        _ => {}
    }
}

/// Load any reachable `.not` imports or statically linked documents under
/// `vroot` that were not discovered by `discover_workspace_sources` (for
/// example, files inside dot-prefixed directories).
fn load_reachable_disk_deps_into_session(
    session: &mut WorkspaceSession,
    vroot: &Path,
    start_rel: &str,
    fs_to_vkey: &mut HashMap<PathBuf, String>,
) {
    let mut queue: VecDeque<String> = VecDeque::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    seen.insert(start_rel.to_owned());
    queue.push_back(start_rel.to_owned());

    while let Some(cur) = queue.pop_front() {
        let Some(summary) = session.document_summary(&cur) else {
            continue;
        };
        let mut candidates: Vec<String> = summary.imports.clone();
        if !cur.ends_with(".not") {
            for link in &summary.links {
                if link.kind == LinkKind::WikiLink {
                    let (raw_path, _) = split_wikilink_raw(&link.target);
                    if (raw_path.starts_with("./")
                        || raw_path.starts_with("../")
                        || raw_path.starts_with('/'))
                        && let Some(Ok((target_rel, _))) =
                            resolve_local_link_target(&cur, raw_path)
                    {
                        if is_workspace_source_path(&target_rel) {
                            candidates.push(target_rel);
                        } else {
                            for ext in DOCUMENT_FRONTEND_EXTENSIONS {
                                candidates.push(format!("{target_rel}.{ext}"));
                            }
                        }
                    }
                } else if let Some(Ok((target_rel, _))) =
                    resolve_local_link_target(&cur, &link.target)
                    && is_workspace_source_path(&target_rel)
                {
                    candidates.push(target_rel);
                }
            }
        }
        for target_rel in candidates {
            if !seen.insert(target_rel.clone()) {
                continue;
            }
            if session.has_file(&target_rel) {
                if target_rel.ends_with(".not") {
                    queue.push_back(target_rel);
                }
                continue;
            }
            if session.notist_module_source(&target_rel).is_some() {
                continue;
            }
            if !is_safe_rel_path(&target_rel) {
                continue;
            }
            let Ok(rooted) = RootedDir::open(vroot) else {
                continue;
            };
            let Ok(bytes) = rooted.read_bounded(&target_rel, MAX_READ_BYTES) else {
                continue;
            };
            let Ok(text) = String::from_utf8(bytes) else {
                continue;
            };
            let fs_path = canonical_or_norm(&vroot.join(&target_rel));
            session.set_file(&target_rel, text);
            fs_to_vkey.insert(fs_path, target_rel.clone());
            if target_rel.ends_with(".not") {
                queue.push_back(target_rel);
            }
        }
    }
}

fn cli_error_response(
    files: EvalDiskFiles,
    manifest: RenderManifest,
    error: String,
    missing_imports: Vec<String>,
    missing_data: Vec<String>,
) -> CliEvaluateDocumentResponse {
    CliEvaluateDocumentResponse {
        ir_version: notist::wire::WIRE_IR_VERSION,
        ir: None,
        title: None,
        manifest,
        files,
        error: Some(error),
        missing_imports,
        missing_data,
    }
}

/// Evaluate a single Notist document on disk using the exact same
/// [`ProjectContext`] + [`WorkspaceSession`] + [`PublishPlan`] pipeline as
/// `notist lsp`'s `notist/evaluateDocument`.
pub(crate) fn evaluate_file(
    file: &Path,
    config: Option<&Path>,
    mode: ResolveMode,
) -> CliEvaluateDocumentResponse {
    let doc_path = canonical_or_norm(file);
    let fallback_dir = doc_path
        .parent()
        .map(canonical_or_norm)
        .unwrap_or_else(|| canonical_or_norm(Path::new(".")));
    let fallback_rel = doc_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    let mut manifest_cache = ManifestCache::new();
    let ctx = match ProjectContext::resolve_for_path_with_cache(
        &doc_path,
        config,
        mode,
        None,
        &mut manifest_cache,
    ) {
        Ok(ctx) => ctx,
        Err(err) => {
            return cli_error_response(
                EvalDiskFiles {
                    workspace_root: fallback_dir.display().to_string(),
                    project_root: fallback_dir.display().to_string(),
                    doc_path: doc_path.display().to_string(),
                    doc_rel_path: fallback_rel,
                    package_mounts: BTreeMap::new(),
                    component_entries: BTreeMap::new(),
                },
                RenderManifest::default(),
                err,
                Vec::new(),
                Vec::new(),
            );
        }
    };

    let vroot = canonical_or_norm(&ctx.logical_root);
    let workspace_root = canonical_or_norm(&ctx.workspace_root);
    let vroot_prefix = vroot_prefix_under_workspace(Some(&workspace_root), &vroot);
    let doc_rel_path = path_to_rel_under_vroot(&vroot, &doc_path);

    let mut pkg_env = ctx.packages.as_deref().cloned();
    if let Some(env) = pkg_env.as_mut() {
        env.bind_vroot(&vroot);
    }

    let base_files = EvalDiskFiles {
        workspace_root: workspace_root.display().to_string(),
        project_root: vroot.display().to_string(),
        doc_path: doc_path.display().to_string(),
        doc_rel_path: doc_rel_path.clone(),
        package_mounts: BTreeMap::new(),
        component_entries: BTreeMap::new(),
    };

    if doc_rel_path.is_empty() {
        return cli_error_response(
            base_files,
            error_render_manifest(vroot_prefix, pkg_env.as_ref()),
            format!("cannot resolve relative document path for `{}`", file.display()),
            Vec::new(),
            Vec::new(),
        );
    }
    if doc_rel_path.ends_with(".not") {
        return cli_error_response(
            base_files,
            error_render_manifest(vroot_prefix, pkg_env.as_ref()),
            format!("cannot evaluate `.not` module `{}` as a document", file.display()),
            Vec::new(),
            Vec::new(),
        );
    }

    let doc_source = match std::fs::read_to_string(&doc_path) {
        Ok(src) => src,
        Err(err) => {
            return cli_error_response(
                base_files,
                error_render_manifest(vroot_prefix, pkg_env.as_ref()),
                format!("{}: {err}", file.display()),
                Vec::new(),
                Vec::new(),
            );
        }
    };

    #[allow(unused_mut)]
    let mut session = WorkspaceSession::new();
    #[cfg(feature = "ssg")]
    session.mount_notist_modules(notist_ssg::virtual_modules());

    let dep_fs_set: BTreeSet<PathBuf> = ctx.dep_fs_to_module_key().into_keys().collect();
    let mut fs_to_vkey: HashMap<PathBuf, String> = HashMap::new();

    if let Some(env) = &pkg_env {
        for dep_mod in &env.dep_modules {
            session.set_file(&dep_mod.module_key, Arc::clone(&dep_mod.source));
            fs_to_vkey.insert(
                canonical_or_norm(&dep_mod.fs_path),
                dep_mod.module_key.clone(),
            );
        }
        session.set_package_context(env.import_context.clone());
    }

    // Discover project workspace files for cross-document WikiLink resolution
    // and local `.not` imports, strictly isolating nested `[package]` subprojects
    // exactly like `notist lsp`.
    for fs_path in discover_workspace_sources(&vroot, &DiscoverOptions::default()) {
        let canon = canonical_or_norm(&fs_path);
        if dep_fs_set.contains(&canon) {
            continue;
        }
        let owned_by_project = match ProjectContext::resolve_key_for_path(
            &canon,
            None,
            &mut manifest_cache,
        ) {
            Ok(ProjectKey::Manifest(m)) => ctx.manifest_path.as_deref() == Some(m.as_path()),
            Ok(ProjectKey::Standalone(_)) => {
                matches!(ctx.key, ProjectKey::Standalone(_)) || config.is_some()
            }
            Err(_) => false,
        };
        if !owned_by_project {
            continue;
        }
        let rel = path_to_rel_under_vroot(&vroot, &canon);
        if rel.is_empty() || rel == doc_rel_path {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&canon) {
            session.set_file(&rel, text);
            fs_to_vkey.insert(canon, rel);
        }
    }

    // Register the target document itself.
    session.set_file(&doc_rel_path, doc_source);
    fs_to_vkey.insert(doc_path.clone(), doc_rel_path.clone());
    load_reachable_disk_deps_into_session(&mut session, &vroot, &doc_rel_path, &mut fs_to_vkey);

    // Seed all local replacement endpoint files (`R5`).
    for seed_fs in ctx.local_replacement_seeds() {
        if dep_fs_set.contains(&seed_fs) {
            continue;
        }
        let rel = path_to_rel_under_vroot(&vroot, &seed_fs);
        if !rel.is_empty() {
            fs_to_vkey.insert(seed_fs.clone(), rel.clone());
            if !session.has_file(&rel)
                && seed_fs.is_file()
                && let Ok(text) = std::fs::read_to_string(&seed_fs)
            {
                session.set_file(&rel, text);
                load_reachable_disk_deps_into_session(&mut session, &vroot, &rel, &mut fs_to_vkey);
            }
        }
    }

    session.set_replacements(ctx.replacement_specs(&fs_to_vkey));

    let pkg_trees = session.package_context().package_trees.clone();
    let loader = make_on_demand_loader(vroot.clone(), pkg_trees);
    let Some(evaluated) = session.eval_document_with_loader(&doc_rel_path, &loader) else {
        return cli_error_response(
            base_files,
            error_render_manifest(vroot_prefix, pkg_env.as_ref()),
            format!("document `{doc_rel_path}` could not be evaluated"),
            Vec::new(),
            Vec::new(),
        );
    };

    let missing_imports = evaluated.missing_imports;
    let missing_data = evaluated.missing_data;
    let block = match evaluated.value {
        Ok(block) => block,
        Err(error) => {
            return cli_error_response(
                base_files,
                error_render_manifest(vroot_prefix, pkg_env.as_ref()),
                error,
                missing_imports,
                missing_data,
            );
        }
    };

    let title = extract_document_title(&block);
    let inputs = collect_document_manifest_inputs(&block);
    let planned = plan_assets(
        inputs.custom_nodes,
        &inputs.resource_paths,
        &vroot,
        vroot_prefix.as_deref(),
        pkg_env.as_ref(),
    );
    let wikilink_hrefs = resolve_wikilink_hrefs(&session, &doc_rel_path, inputs.wikilink_targets);
    let manifest = assemble_render_manifest(
        &planned,
        wikilink_hrefs,
        vroot_prefix,
        pkg_env.as_ref(),
    );

    let package_mounts = planned
        .disk_package_mounts
        .into_iter()
        .map(|(k, p)| (k, p.display().to_string()))
        .collect();
    let component_entries = planned
        .disk_component_entries
        .into_iter()
        .map(|(k, p)| (k, p.display().to_string()))
        .collect();

    CliEvaluateDocumentResponse {
        ir_version: notist::wire::WIRE_IR_VERSION,
        ir: Some(block.to_wire()),
        title,
        manifest,
        files: EvalDiskFiles {
            workspace_root: workspace_root.display().to_string(),
            project_root: vroot.display().to_string(),
            doc_path: doc_path.display().to_string(),
            doc_rel_path,
            package_mounts,
            component_entries,
        },
        error: None,
        missing_imports,
        missing_data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vroot_prefix_under_workspace_handles_member_root_and_outside() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        let book = ws.join("book");
        let nested = book.join("_components/item_tree");
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(&nested).unwrap();

        assert_eq!(vroot_prefix_under_workspace(None, &book), None);
        assert_eq!(vroot_prefix_under_workspace(Some(ws), ws), None);
        assert_eq!(
            vroot_prefix_under_workspace(Some(ws), &book),
            Some("book".to_owned())
        );
        assert_eq!(
            vroot_prefix_under_workspace(Some(ws), &nested),
            Some("book/_components/item_tree".to_owned())
        );
        assert_eq!(vroot_prefix_under_workspace(Some(ws), outside.path()), None);

        assert_eq!(
            prefix_workspace_rel(Some("book"), "_components/ranim/example/index.js"),
            "book/_components/ranim/example/index.js"
        );
        assert_eq!(
            prefix_workspace_rel(None, "_components/ranim/example/index.js"),
            "_components/ranim/example/index.js"
        );
        assert_eq!(prefix_workspace_rel(Some("book"), ""), "book");
    }
}
