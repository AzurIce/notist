use crate::{
    BundleMode, ComponentBundler, ComponentEntry, Diagnostic, DiagnosticCode, Error, Page, Phase,
    SiteConfig, SourceDiagnostic, TextRange, Vault,
    assets,
    document::diagnostic,
    prepared::{PathRef, PreparedPage, Reference},
    publication::{
        Assets,
        url::{fragment, relative_url},
    },
    templates,
};
use notist::{
    CompileError, Compiled, CompiledDoc, Data, DataHost, Engine, InputRead, ResourcePath,
    ResourceRoot, Resources,
    engine::to_virtual_path,
    resources::{ResourceKind, ResourceReader, normalize},
};
use serde::Serialize;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};

/// Owned, validated output. Publishing it is a separate host operation.
#[derive(Debug)]
pub struct BuildOutput {
    pub files: BTreeMap<PathBuf, Vec<u8>>,
    pub pages: Vec<Page>,
    pub warnings: Vec<SourceDiagnostic>,
    pub bundle_warnings: Vec<String>,
    pub diagnostics: Vec<SourceDiagnostic>,
    pub data: BTreeMap<String, serde_json::Value>,
}

struct Directory {
    path: String,
    name: String,
    index: Option<usize>,
    pages: Vec<usize>,
    directories: Vec<String>,
}

/// Engine values stay inside the template boundary. Page maps are serialized
/// once; site listings, directory listings and the current page share them.
struct TemplateContext {
    context: tera::Context,
    pages: Vec<tera::Value>,
    directories: BTreeMap<String, tera::Value>,
}

impl TemplateContext {
    fn new(
        config: &SiteConfig,
        bundle_mode: BundleMode,
        pages: &[Page],
        directories: &BTreeMap<String, Directory>,
        data: &BTreeMap<String, serde_json::Value>,
    ) -> Result<Self, Error> {
        use tera::Value;

        let pages: Vec<_> = pages
            .iter()
            .map(Value::try_from_serializable)
            .collect::<Result<_, _>>()
            .map_err(|e| Error::Message(e.to_string()))?;
        let directories: BTreeMap<_, _> = directories
            .iter()
            .map(|(key, directory)| {
                let value = Value::from(BTreeMap::from([
                    ("path", Value::from(directory.path.as_str())),
                    ("name", Value::from(directory.name.as_str())),
                    (
                        "index",
                        directory
                            .index
                            .map_or_else(Value::none, |i| pages[i].clone()),
                    ),
                    (
                        "pages",
                        Value::from(
                            directory
                                .pages
                                .iter()
                                .map(|&i| pages[i].clone())
                                .collect::<Vec<_>>(),
                        ),
                    ),
                    (
                        "directories",
                        Value::from(
                            directory
                                .directories
                                .iter()
                                .map(|key| Value::from(key.as_str()))
                                .collect::<Vec<_>>(),
                        ),
                    ),
                ]));
                (key.clone(), value)
            })
            .collect();
        let site = Value::from(BTreeMap::from([
            ("title", Value::from(config.title.as_str())),
            ("base_url", Value::from(config.base_url.as_str())),
            ("bundle", Value::from(bundle_mode.as_str())),
            ("pages", Value::from(pages.clone())),
            ("directories", Value::from(directories.clone())),
            (
                "params",
                Value::try_from_serializable(&config.params)
                    .map_err(|e| Error::Message(e.to_string()))?,
            ),
            (
                "data",
                Value::try_from_serializable(data).map_err(|e| Error::Message(e.to_string()))?,
            ),
        ]));
        let mut context = tera::Context::new();
        context.insert_value("site", site);
        Ok(Self {
            context,
            pages,
            directories,
        })
    }
}

#[derive(Serialize)]
struct PageAssets<'a> {
    components: Option<&'a String>,
    components_module: bool,
    highlight: String,
    styles: Vec<String>,
    scripts: Vec<String>,
}

fn directories(pages: &[Page], paths: &[PathBuf], content: &Path) -> BTreeMap<String, Directory> {
    let mut result = BTreeMap::new();
    for directory in paths.iter().map(|p| p.strip_prefix(content).unwrap()) {
        let key = directory.to_string_lossy().replace('\\', "/");
        result.insert(
            key.clone(),
            Directory {
                path: key,
                name: directory
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                index: None,
                pages: vec![],
                directories: vec![],
            },
        );
    }
    let keys: Vec<_> = result.keys().cloned().collect();
    for key in keys.into_iter().filter(|key| !key.is_empty()) {
        let parent = Path::new(&key).parent().unwrap().to_string_lossy();
        result
            .get_mut(parent.as_ref())
            .unwrap()
            .directories
            .push(key);
    }
    for (i, page) in pages.iter().enumerate() {
        let dir = result.get_mut(&page.directory).unwrap();
        if page
            .route
            .output
            .file_name()
            .is_some_and(|s| s == "index.html")
            && page.route.output.parent() == page.route.path.parent()
        {
            dir.index = Some(i);
        } else {
            dir.pages.push(i);
        }
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn discover<R: Resources>(
    vault: &Vault<R>,
    path: &Path,
    config: &SiteConfig,
    mounts: &crate::mounts::Mounts,
    include: &globset::GlobSet,
    exclude: &globset::GlobSet,
    sources: &mut Vec<PathBuf>,
    assets: &mut Vec<PathBuf>,
    directories: &mut Vec<PathBuf>,
) -> Result<(), Error> {
    let logical = mounts.path(path).unwrap();
    if !logical.as_os_str().is_empty() && exclude.is_match(&logical) {
        return Ok(());
    }
    directories.push(vault.resources().resolve(&config.content).join(&logical));
    for entry in vault.resources().entries(path)? {
        if entry
            .file_name()
            .is_some_and(notist::is_default_ignored_name)
        {
            continue;
        }
        let excluded_roots = [
            &config.output,
            &config.templates,
            &config.static_dir,
            &config.data,
            &config.sass,
        ];
        if excluded_roots
            .into_iter()
            .any(|p| entry.starts_with(vault.resources().resolve(p)))
            || config
                .theme
                .as_ref()
                .filter(|p| !crate::themes::is_builtin(p))
                .is_some_and(|p| entry.starts_with(vault.resources().resolve(p)))
        {
            continue;
        }
        let logical = mounts.path(&entry).unwrap();
        if exclude.is_match(&logical) {
            continue;
        }
        match vault.resources().kind(&entry)? {
            Some(ResourceKind::Directory) => discover(
                vault,
                &entry,
                config,
                mounts,
                include,
                exclude,
                sources,
                assets,
                directories,
            )?,
            Some(ResourceKind::File) if vault.supports(&entry) => {
                if include.is_match(&logical) {
                    sources.push(entry)
                }
            }
            Some(ResourceKind::File) if !entry.extension().is_some_and(|s| s == "not") => {
                assets.push(entry)
            }
            _ => {}
        }
    }
    Ok(())
}

struct DocumentTarget {
    route: crate::Route,
    ids: BTreeSet<String>,
}
struct DocumentIndex {
    targets: Vec<DocumentTarget>,
    sources: HashMap<PathBuf, usize>,
    outputs: HashMap<PathBuf, usize>,
    logical: HashMap<String, usize>,
}
impl DocumentIndex {
    fn new<'a>(
        documents: impl IntoIterator<Item = (&'a crate::Route, &'a BTreeSet<String>)>,
    ) -> Self {
        // Link destinations need routes and anchors, never another page's tree.
        // Own that small projection so rendered trees can be released in order.
        let targets: Vec<_> = documents
            .into_iter()
            .map(|(route, ids)| DocumentTarget {
                route: route.clone(),
                ids: ids.clone(),
            })
            .collect();
        let sources: BTreeMap<_, _> = targets
            .iter()
            .enumerate()
            .map(|(i, document)| (document.route.source.clone(), i))
            .collect();
        let mut outputs = HashMap::new();
        let mut logical = HashMap::new();
        // Keep source-path precedence, including ambiguous aliases, exactly as
        // the former ordered sources.values().find lookup did.
        for &i in sources.values() {
            let path = &targets[i].route.output;
            outputs.entry(path.clone()).or_insert(i);
            if path.file_name().is_some_and(|name| name == "index.html") {
                outputs.entry(path.parent().unwrap().into()).or_insert(i);
            }
            let rel = targets[i].route.path.to_string_lossy().replace('\\', "/");
            logical.entry(rel).or_insert(i);
        }
        Self {
            targets,
            // Ordering determines alias precedence above, not exact lookups.
            sources: sources.into_iter().collect(),
            outputs,
            logical,
        }
    }
    fn find(&self, source: &Path, content: &Path) -> Option<&DocumentTarget> {
        self.sources
            .get(source)
            .copied()
            .or_else(|| {
                self.outputs
                    .get(source.strip_prefix(content).ok()?)
                    .copied()
            })
            .map(|i| &self.targets[i])
    }
    fn find_logical(&self, rel: &str) -> Option<&DocumentTarget> {
        self.logical.get(rel).copied().map(|i| &self.targets[i])
    }
    fn wikilink_workspace_files(&self, published_outputs: &BTreeSet<PathBuf>) -> Vec<String> {
        let mut files: BTreeSet<String> = self.logical.keys().cloned().collect();
        for out in published_outputs {
            if self.outputs.contains_key(out) || out.starts_with("_notist") {
                continue;
            }
            let rel = out.to_string_lossy().replace('\\', "/");
            if !rel.is_empty() {
                files.insert(rel);
            }
        }
        files.into_iter().collect()
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_link(
    route: &crate::Route,
    target: &str,
    node: &Reference,
    content: &Path,
    documents: &DocumentIndex,
    wikilink_files: &[String],
    outputs: &BTreeSet<PathBuf>,
    mounts: &crate::mounts::Mounts,
    directory_urls: bool,
    warnings: &mut Vec<SourceDiagnostic>,
) -> Result<Option<String>, String> {
    if node.is_wikilink {
        return resolve_wikilink_ssg(
            route,
            target,
            node,
            documents,
            wikilink_files,
            outputs,
            directory_urls,
            warnings,
        );
    }
    if target.starts_with("//")
        || target
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("")
            .contains(':')
    {
        return Ok(None);
    }
    let (before, anchor) = target
        .split_once('#')
        .map_or((target, None), |(p, a)| (p, Some(a)));
    let (path, query) = before
        .split_once('?')
        .map_or((before, None), |(p, q)| (p, Some(q)));
    let path = percent_encoding::percent_decode_str(path)
        .decode_utf8()
        .map_err(|_| "invalid UTF-8 in link path")?;
    if path.contains(['\\', '\0']) {
        return Err("invalid local link path".into());
    }
    // Generated nodes retain their defining document as the reference base.
    let origin = &node.origin;
    let source = if path.is_empty() {
        Cow::Borrowed(origin.as_path())
    } else if path.starts_with('/') {
        Cow::Owned(normalize(&content.join(path.trim_start_matches('/'))))
    } else {
        Cow::Owned(normalize(&origin.parent().unwrap().join(path.as_ref())))
    };
    let source = mounts.resolve(&source);
    let logical = mounts.path(&source).map(|p| content.join(p));
    let destination_doc = documents
        .find(&source, content)
        .or_else(|| logical.as_ref().and_then(|p| documents.find(p, content)));
    let destination = if let Some(destination) = destination_doc {
        if let Some(anchor) = anchor.filter(|a| !a.is_empty()) {
            let decoded = percent_encoding::percent_decode_str(anchor)
                .decode_utf8()
                .map_err(|_| "invalid UTF-8 in anchor")?;
            if !destination.ids.contains(decoded.as_ref()) {
                warnings.push(node.issue(format!(
                    "missing anchor `{anchor}` in `{}`",
                    destination.route.path.display()
                )));
            }
        }
        Cow::Borrowed(destination.route.output.as_path())
    } else {
        let Some(published) = mounts.path(&source) else {
            let mut warning = node.issue(format!(
                "reference `{target}` is outside the content directory and configured mounts"
            ));
            warning.diagnostic.code = Some(DiagnosticCode::OutsideVault);
            warnings.push(warning);
            return Ok(None);
        };
        if published.starts_with("_notist") {
            return Err("_notist is reserved for generated resources".into());
        }
        if outputs.contains(&published) {
            Cow::Owned(published)
        } else {
            let index = published.join("index.html");
            if !outputs.contains(&index) {
                warnings.push(node.issue(format!(
                    "missing local reference `{target}` (not published)"
                )));
                if source
                    .extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(notist::is_document_extension)
                {
                    Cow::Owned(
                        crate::Route::plan(content.join(&published), content, directory_urls)
                            .map_err(|e| e.to_string())?
                            .output,
                    )
                } else {
                    Cow::Owned(published)
                }
            } else {
                Cow::Owned(index)
            }
        }
    };
    let mut url = if path.is_empty() && destination.as_ref() == route.output {
        String::new()
    } else {
        if directory_urls && destination.file_name().is_some_and(|s| s == "index.html") {
            relative_url(&route.output, destination.parent().unwrap(), true)
        } else {
            relative_url(&route.output, &destination, false)
        }
    };
    if let Some(query) = query {
        url.push('?');
        url.push_str(query);
    }
    if let Some(anchor) = anchor {
        let decoded = percent_encoding::percent_decode_str(anchor)
            .decode_utf8()
            .map_err(|_| "invalid UTF-8 in anchor")?;
        url.push('#');
        url.push_str(&fragment(&decoded));
    }
    if url.is_empty() {
        if directory_urls {
            url.push_str("./");
        } else {
            url.push_str(&relative_url(&route.output, &route.output, false));
        }
    }
    Ok(Some(url))
}

#[allow(clippy::too_many_arguments)]
fn resolve_wikilink_ssg(
    route: &crate::Route,
    target: &str,
    node: &Reference,
    documents: &DocumentIndex,
    wikilink_files: &[String],
    outputs: &BTreeSet<PathBuf>,
    directory_urls: bool,
    warnings: &mut Vec<SourceDiagnostic>,
) -> Result<Option<String>, String> {
    let from_rel = route.path.to_string_lossy().replace('\\', "/");
    match notist_core::resolve_wikilink_target(&from_rel, target, wikilink_files) {
        notist_core::WikiLinkResolution::Resolved {
            target: resolved_rel,
            anchor,
        } => {
            let (destination, resolved_anchor) = if let Some(dest) =
                documents.find_logical(&resolved_rel)
            {
                let matched_anchor = anchor.as_deref().map(|a| {
                    if dest.ids.contains(a) {
                        a.to_owned()
                    } else {
                        let slug = notist_core::heading_slug(a);
                        if dest.ids.contains(&slug) {
                            slug
                        } else {
                            warnings.push(node.issue(format!(
                                "missing anchor `{a}` in `{}`",
                                dest.route.path.display()
                            )));
                            slug
                        }
                    }
                });
                (Cow::Borrowed(dest.route.output.as_path()), matched_anchor)
            } else {
                let rel_pb = PathBuf::from(&resolved_rel);
                if outputs.contains(&rel_pb) {
                    (Cow::Owned(rel_pb), anchor)
                } else {
                    warnings.push(node.issue(format!(
                        "missing local reference `{target}` (not published)"
                    )));
                    return Ok(None);
                }
            };

            let is_same_page = destination.as_ref() == route.output && resolved_anchor.is_some();
            let mut url = if is_same_page {
                String::new()
            } else if directory_urls
                && destination.file_name().is_some_and(|s| s == "index.html")
            {
                relative_url(&route.output, destination.parent().unwrap(), true)
            } else {
                relative_url(&route.output, &destination, false)
            };
            if let Some(a) = resolved_anchor {
                url.push('#');
                url.push_str(&fragment(&a));
            }
            if url.is_empty() {
                if directory_urls {
                    url.push_str("./");
                } else {
                    url.push_str(&relative_url(&route.output, &route.output, false));
                }
            }
            Ok(Some(url))
        }
        notist_core::WikiLinkResolution::Ambiguous {
            candidates,
            extension_collision,
            ..
        } => {
            warnings.push(node.issue(notist_core::format_wikilink_ambiguity_message(
                target,
                &candidates,
                extension_collision,
            )));
            Ok(None)
        }
        notist_core::WikiLinkResolution::NotFound { .. } => {
            warnings.push(node.issue(format!(
                "missing local reference `{target}` (not published)"
            )));
            Ok(None)
        }
        notist_core::WikiLinkResolution::Invalid(msg) => Err(msg),
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_resource_path(
    route: &crate::Route,
    path: &ResourcePath,
    node: &PathRef,
    vroot: &Path,
    content: &Path,
    documents: &DocumentIndex,
    outputs: &BTreeSet<PathBuf>,
    pkg_published_paths: &BTreeMap<ResourcePath, PathBuf>,
    mounts: &crate::mounts::Mounts,
    directory_urls: bool,
) -> Result<String, SourceDiagnostic> {
    match path.root() {
        ResourceRoot::Package(pkg_id) => {
            if path.is_root() {
                return Err(node.issue("cannot expose package root directory as a public URL".into()));
            }
            if let Some(published) = pkg_published_paths.get(path) {
                Ok(relative_url(&route.output, published, false))
            } else {
                Err(node.issue(format!(
                    "missing or unpublished package resource path `{path}` in package `{pkg_id}`"
                )))
            }
        }
        ResourceRoot::Workspace => {
            if path.is_root() {
                return Err(node.issue("cannot expose workspace root directory as a public URL".into()));
            }
            let target_fs = normalize(&vroot.join(path.rel()));
            let source = mounts.resolve(&target_fs);
            let logical = mounts.path(&source).map(|p| content.join(p));
            let destination_doc = documents
                .find(&source, content)
                .or_else(|| logical.as_ref().and_then(|p| documents.find(p, content)));
            if let Some(destination) = destination_doc {
                let dest = destination.route.output.as_path();
                let url = if directory_urls && dest.file_name().is_some_and(|s| s == "index.html") {
                    relative_url(&route.output, dest.parent().unwrap(), true)
                } else {
                    relative_url(&route.output, dest, false)
                };
                return Ok(url);
            }
            let Some(published) = mounts.path(&source) else {
                let mut err = node.issue(format!(
                    "path `{path}` is outside the content directory and cannot be published as a public URL"
                ));
                err.diagnostic.code = Some(DiagnosticCode::OutsideVault);
                return Err(err);
            };
            if published.starts_with("_notist") {
                return Err(node.issue("_notist is reserved for generated resources".into()));
            }
            if outputs.contains(&published) {
                Ok(relative_url(&route.output, &published, false))
            } else {
                Err(node.issue(format!(
                    "missing or unpublished resource path `{path}`"
                )))
            }
        }
    }
}

/// Rendering uses only immutable prepared values. Resource reads, document
/// hooks and publication remain ordered host operations.
#[allow(clippy::too_many_arguments)]
fn render_templates(
    engine: &tera::Tera,
    config: &SiteConfig,
    pages: &[Page],
    values: &TemplateContext,
    components: &BTreeMap<PathBuf, String>,
    components_module: bool,
    highlight_css: &Path,
    executor: &notist::Executor,
) -> Result<Vec<Vec<u8>>, Error> {
    let render = |start: usize, chunk: &[Page]| {
        let mut context = values.context.clone();
        let mut current_directory: Option<&str> = None;
        let mut output = Vec::with_capacity(chunk.len());
        for (offset, page) in chunk.iter().enumerate() {
            let i = start + offset;
            let timing = notist::progress::Span::stage("site.template.page", || {
                format!("Template {}", page.route.path.display())
            });
            timing.attribute("source", || page.route.source.display().to_string());
            let template = page
                .template
                .as_deref()
                .unwrap_or(&config.template);
            if current_directory != Some(page.directory.as_str()) {
                context.insert_value("directory", values.directories[&page.directory].clone());
                current_directory = Some(&page.directory);
            }
            context.insert_value("page", values.pages[i].clone());
            context.insert(
                "assets",
                &PageAssets {
                    components: components.get(&page.route.path),
                    components_module,
                    highlight: relative_url(&page.route.output, highlight_css, false),
                    styles: config
                        .styles
                        .iter()
                        .map(|p| relative_url(&page.route.output, p, false))
                        .collect(),
                    scripts: config
                        .scripts
                        .iter()
                        .map(|p| relative_url(&page.route.output, p, false))
                        .collect(),
                },
            );
            let html = engine
                .render(template, &context)
                .map_err(|e| Error::Message(format!("{}: {e}", page.route.path.display())))?;
            output.push(html.into_bytes());
            timing.finish();
        }
        Ok::<_, Error>(output)
    };
    // Chunk sizing is a batching choice, not an independent concurrency limit.
    let chunk = pages.len().div_ceil(executor.jobs()).max(128);
    let chunks = executor.map_chunks(pages, chunk, render);
    let mut output = Vec::with_capacity(pages.len());
    // Ordered collection preserves the first page error and deterministic output.
    for chunk in chunks {
        output.extend(chunk?);
    }
    Ok(output)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build<R: Resources + Send>(
    vault: &mut Vault<R>,
    config: &SiteConfig,
    extensions: &[Box<dyn crate::extensions::ExtensionFactory>],
    replacements: &[crate::ReplacementRule],
    replacement_specs: &[notist::ReplacementSpec],
    resolved_replacements: &[crate::ResolvedReplacement],
    #[cfg(not(target_arch = "wasm32"))] package_env: Option<&notist::packages::ResolvedPackageEnv>,
    bundler: Option<&dyn ComponentBundler>,
    recover: bool,
    executor: &notist::Executor,
) -> Result<BuildOutput, Error> {
    notist::progress::run_stage(
        "site.build",
        || "Assemble site".into(),
        || {
            let config = &{
                let mut config = config.clone();
                let mounts = crate::mounts::Mounts::new(vault.resources(), &config)?;
                let content = vault.resources().resolve(&config.content);
                for path in config.styles.iter_mut().chain(&mut config.scripts) {
                    let source = mounts.resolve(&normalize(&content.join(&*path)));
                    *path = mounts.path(&source).ok_or_else(|| {
                        Error::Message(
                            "additional site assets must be within content or configured mounts"
                                .into(),
                        )
                    })?;
                }
                config
            };
            config.validate()?;
            let mut extensions: Vec<_> = extensions.iter().map(|e| e.create()).collect();
            extensions.extend(crate::extensions::configured(config)?);
            let content = vault.resources().resolve(&config.content);
            let mounts = crate::mounts::Mounts::new(vault.resources(), config)?;
            let output = vault.resources().resolve(&config.output);
            if content.starts_with(&output) || vault.resources().root().starts_with(&output) {
                return Err(Error::Message(
                    "site output and content sources overlap".into(),
                ));
            }
            let mut inputs = vec![
                config.templates.clone(),
                config.static_dir.clone(),
                config.data.clone(),
                config.sass.clone(),
            ];
            if let Some(theme) = &config.theme
                && !crate::themes::is_builtin(theme)
            {
                inputs.push(theme.clone());
            }
            for input in inputs {
                let input = vault.resources().resolve(&input);
                if input.starts_with(&output)
                    || output.starts_with(&input)
                    || content.starts_with(&input)
                {
                    return Err(Error::Message(format!(
                        "site input `{}` overlaps content or output",
                        input.display()
                    )));
                }
            }
            let content_kind = vault.resources().kind(&content)?;
            let generated_only =
                content_kind.is_none() && (!extensions.is_empty() || !config.extensions.is_empty());
            if content_kind != Some(ResourceKind::Directory) && !generated_only {
                return Err(Error::Message(format!(
                    "content directory `{}` does not exist",
                    content.display()
                )));
            }
            let mut sources = vec![];
            let discovery =
                notist::progress::Span::stage("site.discover", || "Discover documents".into());
            let mut content_assets = vec![];
            let mut source_dirs = vec![];
            let globs = |patterns: &[String]| -> Result<globset::GlobSet, Error> {
                let mut builder = globset::GlobSetBuilder::new();
                for pattern in patterns {
                    builder.add(
                        globset::GlobBuilder::new(pattern)
                            .literal_separator(true)
                            .build()
                            .map_err(|e| {
                                Error::Message(format!("invalid site glob `{pattern}`: {e}"))
                            })?,
                    );
                }
                builder.build().map_err(|e| Error::Message(e.to_string()))
            };
            let include = globs(&config.include)?;
            let exclude = globs(&config.exclude)?;
            if generated_only {
                source_dirs.push(content.clone());
            } else {
                for (root, _) in mounts.roots() {
                    discover(
                        vault,
                        root,
                        config,
                        &mounts,
                        &include,
                        &exclude,
                        &mut sources,
                        &mut content_assets,
                        &mut source_dirs,
                    )?;
                }
            }
            let mut input = crate::extensions::CompileInput {
                documents: sources
                    .into_iter()
                    .map(|source| {
                        let relative = mounts.path(&source).unwrap();
                        let path = relative_path::RelativePathBuf::from_path(&relative).map_err(
                            |error| {
                                Error::Message(format!(
                                    "invalid site document path `{}`: {error}",
                                    relative.display()
                                ))
                            },
                        )?;
                        Ok((PathBuf::from(path.into_string()), vault.source(&source)?))
                    })
                    .collect::<Result<_, Error>>()?,
                data_files: BTreeMap::new(),
            };
            discovery.finish();
            let routes = notist::progress::run_stage(
                "site.routes",
                || "Run site extensions and plan routes".into(),
                || crate::extensions::before_compile(vault, config, &mut extensions, &mut input),
            )?;
            let mut source_dirs: BTreeSet<_> = source_dirs.into_iter().collect();
            // Mounts may introduce virtual ancestors without documents of their own.
            for directory in source_dirs.clone() {
                for parent in directory.ancestors().skip(1) {
                    if !parent.starts_with(&content) {
                        break;
                    }
                    source_dirs.insert(parent.into());
                }
            }
            for path in input.documents.keys() {
                for parent in content.join(path).parent().unwrap().ancestors() {
                    source_dirs.insert(parent.into());
                    if parent == content {
                        break;
                    }
                }
            }
            let source_dirs: Vec<_> = source_dirs.into_iter().collect();
            let mut errors = vec![];
            let mut outputs: BTreeSet<_> =
                routes.iter().map(|route| route.output.clone()).collect();

            #[cfg(not(target_arch = "wasm32"))]
            let mut effective_pkg_env: Option<notist::packages::ResolvedPackageEnv> = match package_env
            {
                Some(env) => Some(env.clone()),
                None => notist::packages::resolve_resources_root_package(vault.resources())
                    .map_err(Error::Message)?,
            };

            let analysis_stage = notist::progress::Span::stage("site.analyze", || {
                format!("Analyze modules and {} documents", routes.len())
            });
            let (vroot, shared_compiled, shared_errors) = compile_shared_notc_modules(
                vault.resources(),
                &routes,
                &input.documents,
                replacements,
                replacement_specs,
                resolved_replacements,
                #[cfg(not(target_arch = "wasm32"))]
                effective_pkg_env.as_ref(),
            )?;
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(env) = &mut effective_pkg_env {
                env.bind_vroot(&vroot);
            }
            errors.extend(shared_errors);
            if !errors.is_empty() && !recover {
                analysis_stage.finish();
                return Err(Error::Diagnostics(errors));
            }

            struct AnalyzedPage {
                route: crate::Route,
                source: Arc<str>,
                checked: Option<CompiledDoc>,
            }
            let doc_inputs: Vec<(crate::Route, String)> = routes
                .into_iter()
                .zip(input.documents.into_values())
                .collect();
            let page_count = doc_inputs.len();
            let analyze_chunk_size = page_count.div_ceil(executor.jobs()).max(64);
            let analyze_chunks = executor.map_chunks(
                &doc_inputs,
                analyze_chunk_size,
                |_, chunk| -> (Vec<AnalyzedPage>, Vec<SourceDiagnostic>) {
                    let mut chunk_checked = Vec::with_capacity(chunk.len());
                    let mut chunk_errors = Vec::new();
                    for (route, text) in chunk {
                        let virtual_path = to_virtual_path(&vroot, &route.source);
                        let source_arc: Arc<str> = Arc::from(text.as_str());
                        match shared_compiled.compile_doc_with_path(
                            &virtual_path,
                            Some(&route.source),
                            &source_arc,
                        ) {
                            Ok(checked_doc) => {
                                chunk_checked.push(AnalyzedPage {
                                    route: route.clone(),
                                    source: source_arc,
                                    checked: Some(checked_doc),
                                });
                            }
                            Err(err) => {
                                for diag in err.diagnostics() {
                                    let phase = if diag.is_parse() {
                                        Phase::Syntax
                                    } else {
                                        Phase::Type
                                    };
                                    let span = diag.span();
                                    let range =
                                        TextRange::new(span.start.into(), span.end.into());
                                    let diag_path = diag
                                        .path
                                        .clone()
                                        .unwrap_or_else(|| vroot.join(diag.module()));
                                    chunk_errors.push(diagnostic(
                                        &diag_path,
                                        diag.source.as_ref(),
                                        Diagnostic::new(phase, range, diag.message()),
                                    ));
                                }
                                if recover {
                                    chunk_checked.push(AnalyzedPage {
                                        route: route.clone(),
                                        source: source_arc,
                                        checked: None,
                                    });
                                }
                            }
                        }
                    }
                    (chunk_checked, chunk_errors)
                },
            );
            drop(doc_inputs);
            let mut checked_pages = Vec::with_capacity(page_count);
            for (chunk_checked, chunk_errors) in analyze_chunks {
                errors.extend(chunk_errors);
                checked_pages.extend(chunk_checked);
            }
            analysis_stage.finish();

            let mut diagnostics = vec![];
            if !errors.is_empty() {
                if recover {
                    diagnostics.extend(std::mem::take(&mut errors));
                } else {
                    return Err(Error::Diagnostics(errors));
                }
            }

            let evaluation_stage = notist::progress::Span::stage("site.evaluate", || {
                format!("Evaluate and prepare {} pages", checked_pages.len())
            });
            let data_host = {
                // Extensions contribute in-memory data inputs. Keep the source
                // tree untouched while `read_text` / `read_json` see them.
                let overlays: BTreeMap<_, _> = input
                    .data_files
                    .iter()
                    .map(|(path, source)| (content.join(path), source.clone()))
                    .collect();
                let resources = notist::OverlayResources::new(vault.resources(), &overlays);
                SsgDataHost::new(
                    vroot.clone(),
                    &resources,
                    #[cfg(not(target_arch = "wasm32"))]
                    effective_pkg_env.as_ref(),
                )
            };
            #[cfg(not(target_arch = "wasm32"))]
            let layout = effective_pkg_env
                .as_ref()
                .and_then(|env| env.dependency_entry("layout"));
            #[cfg(target_arch = "wasm32")]
            let layout = None;
            let annotations = notist_html::Annotations::layout(layout);
            let eval_chunk_size = checked_pages.len().div_ceil(executor.jobs()).max(64);
            let eval_chunks = executor.map_chunks(
                &checked_pages,
                eval_chunk_size,
                |_, chunk| -> Result<(Vec<PreparedPage>, Vec<SourceDiagnostic>), Error> {
                    let mut chunk_docs = Vec::with_capacity(chunk.len());
                    let mut chunk_errors = Vec::new();
                    for page in chunk {
                        let block = match &page.checked {
                            Some(doc) => match doc.eval_with_host(&data_host) {
                                Ok(block) => block,
                                Err(err) => {
                                    if recover {
                                        let range = match &err {
                                            notist_core::ExecutionError::InvalidPath { span, .. } => {
                                                TextRange::new(span.start.into(), span.end.into())
                                            }
                                            _ => TextRange::empty(0.into()),
                                        };
                                        chunk_errors.push(diagnostic(
                                            &page.route.source,
                                            &page.source,
                                            Diagnostic::new(
                                                Phase::Semantic,
                                                range,
                                                format!("runtime error evaluating document: {err}"),
                                            ),
                                        ));
                                        notist_core::Block::empty(notist_core::Span::DUMMY)
                                    } else {
                                        return Err(Error::Message(format!(
                                            "{}: runtime error evaluating document: {err}",
                                            page.route.path.display()
                                        )));
                                    }
                                }
                            },
                            None => notist_core::Block::empty(notist_core::Span::DUMMY),
                        };
                        let prepared = PreparedPage::new(
                            page.route.clone(),
                            Arc::clone(&page.source),
                            block,
                            &config.title,
                            &annotations,
                        )?;
                        chunk_docs.push(prepared);
                    }
                    Ok((chunk_docs, chunk_errors))
                },
            );
            drop(checked_pages);
            let mut documents = Vec::with_capacity(outputs.len());
            for chunk in eval_chunks {
                let (chunk_docs, chunk_errors) = chunk?;
                if recover {
                    diagnostics.extend(chunk_errors);
                } else {
                    errors.extend(chunk_errors);
                }
                documents.extend(chunk_docs);
            }
            for pkg_file in data_host.observed_package_files() {
                vault.resources().observe_external(&pkg_file);
            }
            evaluation_stage.finish();
            if !errors.is_empty() {
                return Err(Error::Diagnostics(errors));
            }
            // Exclude `@!Page { draft: true }` pages unless `--drafts` / `include_drafts` is set.
            if !config.include_drafts {
                let draft_outputs: BTreeSet<PathBuf> = documents
                    .iter()
                    .filter(|doc| doc.page.draft)
                    .map(|doc| doc.page.route.output.clone())
                    .collect();
                if !draft_outputs.is_empty() {
                    documents.retain(|doc| !doc.page.draft);
                    outputs.retain(|out| !draft_outputs.contains(out));
                }
            }
            let asset_stage =
                notist::progress::Span::stage("site.assets", || "Prepare assets and Sass".into());
            let mut assets = Assets::new(output);
            let mut publish_plan = notist::PublishPlan::new();
            for document in &documents {
                assets.reserve_generated(document.page.route.output.clone())?;
                publish_plan
                    .claim(
                        &document.page.route.output,
                        notist::PublishOwner::Page {
                            source: document.page.route.path.display().to_string(),
                        },
                        format!("page:{}", document.page.route.source.display()),
                    )
                    .map_err(Error::Message)?;
            }
            let prepared_assets = assets::prepare(
                vault.resources(),
                config,
                &content_assets,
                &mounts,
                &mut assets,
            )?;
            for asset_path in &prepared_assets {
                let _ = publish_plan.claim(
                    asset_path,
                    notist::PublishOwner::WorkspaceAsset {
                        source: asset_path.display().to_string(),
                    },
                    format!("site-asset:{}", asset_path.display()),
                );
            }
            outputs.extend(prepared_assets);
            let highlight_css = PathBuf::from("_notist/highlight.css");
            publish_plan
                .claim(
                    &highlight_css,
                    notist::PublishOwner::Generated {
                        kind: "highlight-css".into(),
                    },
                    "generated:_notist/highlight.css",
                )
                .map_err(Error::Message)?;
            assets.generated(
                highlight_css.clone(),
                notist_html::highlight::CSS.as_bytes().to_vec(),
            )?;
            for path in config.styles.iter().chain(&config.scripts) {
                if !crate::extensions::valid_path(path) || path.starts_with("_notist") {
                    return Err(Error::Message(
                        "additional site assets must be content-relative paths outside _notist"
                            .into(),
                    ));
                }
                if !outputs.contains(path) {
                    let source = mounts.resolve(&content.join(path));
                    if source.starts_with(vault.resources().resolve(&config.output)) {
                        return Err(Error::Message(
                            "additional site asset and output overlap".into(),
                        ));
                    }
                    if vault.resources().kind(&source)? != Some(ResourceKind::File) {
                        return Err(Error::Message(format!(
                            "additional site asset `{}` is not a file",
                            path.display()
                        )));
                    }
                    assets.copy(vault.resources(), &source, path)?;
                    outputs.insert(path.clone());
                }
            }
            asset_stage.finish();
            let by_source = DocumentIndex::new(documents.iter().map(|d| (&d.page.route, &d.ids)));
            for document in &mut documents {
                document.ids.clear();
            }
            let mut warnings = vec![];
            let mut bundle_warnings = vec![];
            let mut pages = vec![];
            let mut components: BTreeMap<PathBuf, String> = BTreeMap::new();
            let effective_bundle = if recover {
                BundleMode::Raw
            } else {
                config.bundle
            };
            let mut bundled_entries: BTreeMap<(String, String), ComponentEntry> = BTreeMap::new();
            #[allow(unused_mut)]
            let mut pkg_published_paths: BTreeMap<ResourcePath, PathBuf> = BTreeMap::new();
            let rendering = notist::progress::Span::stage("site.render", || {
                "Resolve links and render HTML".into()
            });
            // Pre-pass: copy any referenced local content assets not already published,
            // and register per-page SSG Web Components / math components.
            let mut page_web_component_maps: HashMap<usize, BTreeMap<(String, String), String>> =
                HashMap::new();
            for (doc_idx, document) in documents.iter().enumerate() {
                for node in &document.references {
                    let local = node.target.split(['?', '#']).next().unwrap_or("");
                    if local.is_empty()
                        || local.starts_with("//")
                        || local.split('/').next().unwrap_or("").contains(':')
                    {
                        continue;
                    }
                    let Ok(decoded) = percent_encoding::percent_decode_str(local).decode_utf8()
                    else {
                        continue;
                    };
                    let referenced = if decoded.starts_with('/') {
                        normalize(&content.join(decoded.trim_start_matches('/')))
                    } else {
                        normalize(&node.origin.parent().unwrap().join(decoded.as_ref()))
                    };
                    let source = mounts.resolve(&referenced);
                    if let Some(destination) = mounts.path(&source) {
                        if destination.starts_with("_notist") {
                            errors.push(
                                node.issue("_notist is reserved for generated resources".into()),
                            );
                            continue;
                        }
                        if !outputs.contains(&destination)
                            && !vault.supports(&source)
                            && !source.extension().is_some_and(|s| s == "not")
                            && !destination
                                .components()
                                .any(|p| p.as_os_str().to_string_lossy().starts_with('.'))
                            && vault.resources().kind(&source)? == Some(ResourceKind::File)
                        {
                            if publish_plan
                                .claim(
                                    &destination,
                                    notist::PublishOwner::WorkspaceAsset {
                                        source: source.display().to_string(),
                                    },
                                    format!("ws:{}", source.display()),
                                )
                                .map_err(Error::Message)?
                            {
                                assets.copy(vault.resources(), &source, &destination)?;
                            }
                            outputs.insert(destination);
                        }
                    }
                }
                for path_ref in &document.path_refs {
                    if path_ref.path.is_root() {
                        continue;
                    }
                    match path_ref.path.root() {
                        ResourceRoot::Workspace => {
                            let referenced = normalize(&vroot.join(path_ref.path.rel()));
                            let source = mounts.resolve(&referenced);
                            if let Some(destination) = mounts.path(&source) {
                                if destination.starts_with("_notist") {
                                    errors.push(path_ref.issue(
                                        "_notist is reserved for generated resources".into(),
                                    ));
                                    continue;
                                }
                                if !outputs.contains(&destination)
                                    && !vault.supports(&source)
                                    && !source.extension().is_some_and(|s| s == "not")
                                    && !destination
                                        .components()
                                        .any(|p| p.as_os_str().to_string_lossy().starts_with('.'))
                                    && vault.resources().kind(&source)?
                                        == Some(ResourceKind::File)
                                {
                                    if publish_plan
                                        .claim(
                                            &destination,
                                            notist::PublishOwner::WorkspaceAsset {
                                                source: source.display().to_string(),
                                            },
                                            format!("ws:{}", source.display()),
                                        )
                                        .map_err(Error::Message)?
                                    {
                                        assets.copy(vault.resources(), &source, &destination)?;
                                    }
                                    outputs.insert(destination);
                                }
                            }
                        }
                        ResourceRoot::Package(pkg_id) => {
                            if pkg_published_paths.contains_key(&path_ref.path) {
                                continue;
                            }
                            #[cfg(not(target_arch = "wasm32"))]
                            if let Some(env) = effective_pkg_env.as_ref()
                                && let Some(mount_rel) =
                                    env.package_mount_path(pkg_id, path_ref.path.rel())
                                && let Some(bytes) =
                                    env.read_package_resource(pkg_id, path_ref.path.rel())
                            {
                                if pkg_id.as_str().starts_with("path+")
                                    && let Some(fs_path) =
                                        env.package_fs_path(pkg_id, path_ref.path.rel())
                                {
                                    vault.resources().observe_external(&fs_path);
                                }
                                let out_path = PathBuf::from(&mount_rel);
                                if publish_plan
                                    .claim(
                                        &out_path,
                                        notist::PublishOwner::PackageAsset {
                                            package_id: pkg_id.as_str().to_owned(),
                                            rel: path_ref.path.rel().to_owned(),
                                        },
                                        format!("pkg:{}/{}", pkg_id.as_str(), path_ref.path.rel()),
                                    )
                                    .map_err(Error::Message)?
                                {
                                    assets.generated(out_path.clone(), bytes.to_vec())?;
                                }
                                pkg_published_paths.insert(path_ref.path.clone(), out_path);
                            }
                            #[cfg(target_arch = "wasm32")]
                            let _ = pkg_id;
                        }
                    }
                }
                if !document.custom_nodes.is_empty() {
                    let mut page_web_components: BTreeMap<(String, String), String> =
                        BTreeMap::new();
                    for (module_rel, name) in &document.custom_nodes {
                        let key = (module_rel.clone(), name.clone());
                        if let Some((tag, _)) = publish_plan.get_component(module_rel, name) {
                            page_web_components.insert(key, tag.to_owned());
                        } else {
                            #[cfg(not(target_arch = "wasm32"))]
                            let pkg_match = effective_pkg_env
                                .as_ref()
                                .and_then(|env| env.resolve_component(module_rel, name));
                            #[cfg(not(target_arch = "wasm32"))]
                            if let Some((comps, comp)) = pkg_match {
                                if effective_bundle == BundleMode::Raw {
                                    let pkg_assets = comps
                                        .collect_assets_for(&[comp.name.as_str()])
                                        .map_err(Error::Message)?;
                                    if let Some(files) = &comps.files {
                                        for (pkg_rel, mount_rel) in pkg_assets {
                                            let out_path = PathBuf::from(&mount_rel);
                                            if publish_plan
                                                .claim(
                                                    &out_path,
                                                    notist::PublishOwner::ComponentAsset {
                                                        component: comp.name.clone(),
                                                        source: pkg_rel.clone(),
                                                    },
                                                    format!("pkg:{}/{}", comps.pkg_id.as_str(), pkg_rel),
                                                )
                                                .map_err(Error::Message)?
                                            {
                                                let bytes = files
                                                    .read(&pkg_rel)
                                                    .map_err(|e| Error::Message(e.to_string()))?;
                                                assets.generated(out_path, bytes.to_vec())?;
                                            }
                                        }
                                    }
                                } else {
                                    let mut root = comps.fs_root.clone().ok_or_else(|| {
                                        Error::Message(format!(
                                            "cannot bundle component `{module_rel}::{name}`: missing filesystem package root"
                                        ))
                                    })?;
                                    if let Some(dir) = &comp.pkg_asset_dir {
                                        root.push(dir);
                                    }
                                    let entry = comp.fs_entry_path.clone().ok_or_else(|| {
                                        Error::Message(format!(
                                            "cannot bundle component `{module_rel}::{name}`: missing filesystem entry path"
                                        ))
                                    })?;
                                    bundled_entries.insert(
                                        key.clone(),
                                        ComponentEntry {
                                            tag: comp.tag.clone(),
                                            module: module_rel.clone(),
                                            name: name.clone(),
                                            root,
                                            entry,
                                        },
                                    );
                                }
                                let entry_out = PathBuf::from(&comp.mount_entry_rel);
                                publish_plan
                                    .register_component(
                                        module_rel.clone(),
                                        name.clone(),
                                        comp.tag.clone(),
                                        entry_out,
                                    )
                                    .map_err(Error::Message)?;
                                page_web_components.insert(key, comp.tag.clone());
                                continue;
                            }
                            let module_fs_override = shared_compiled
                                .files()
                                .iter()
                                .find(|f| f.virtual_path == *module_rel)
                                .map(|f| f.path.as_path());
                            if effective_bundle == BundleMode::Raw {
                                if let Some((tag, entry_out)) = resolve_ssg_web_component(
                                    vault.resources(),
                                    &vroot,
                                    module_rel,
                                    module_fs_override,
                                    name,
                                    &mut assets,
                                    &mut publish_plan,
                                )? {
                                    publish_plan
                                        .register_component(
                                            module_rel.clone(),
                                            name.clone(),
                                            tag.clone(),
                                            entry_out,
                                        )
                                        .map_err(Error::Message)?;
                                    page_web_components.insert(key, tag);
                                }
                            } else if let Some((tag, entry_fs, entry_out)) =
                                locate_ssg_web_component(
                                    vault.resources(),
                                    &vroot,
                                    module_rel,
                                    module_fs_override,
                                    name,
                                )?
                            {
                                publish_plan
                                    .register_component(
                                        module_rel.clone(),
                                        name.clone(),
                                        tag.clone(),
                                        entry_out,
                                    )
                                    .map_err(Error::Message)?;
                                bundled_entries.insert(
                                    key.clone(),
                                    ComponentEntry {
                                        tag: tag.clone(),
                                        module: module_rel.clone(),
                                        name: name.clone(),
                                        root: vroot.clone(),
                                        entry: entry_fs,
                                    },
                                );
                                page_web_components.insert(key, tag);
                            }
                        }
                    }
                    if !page_web_components.is_empty() {
                        components.insert(
                            document.page.route.path.clone(),
                            relative_url(
                                &document.page.route.output,
                                Path::new("_notist/components.js"),
                                false,
                            ),
                        );
                        page_web_component_maps.insert(doc_idx, page_web_components);
                    }
                }
            }
            if !publish_plan.is_components_empty() {
                let component_path = PathBuf::from("_notist/components.js");
                let script = if effective_bundle == BundleMode::Raw {
                    publish_plan
                        .generate_component_script(&component_path)
                        .map_err(Error::Message)?
                } else {
                    let bundler = bundler.ok_or_else(|| {
                        Error::Message(format!(
                            "site bundle mode `{}` requires a host component bundler",
                            effective_bundle.as_str()
                        ))
                    })?;
                    let entries: Vec<ComponentEntry> = bundled_entries.into_values().collect();
                    let bundled = notist::progress::run_stage(
                        "site.bundle",
                        || format!("Bundle {} component(s) ({})", entries.len(), effective_bundle),
                        || bundler.bundle(effective_bundle, &entries).map_err(Error::Message),
                    )?;
                    for input in &bundled.inputs {
                        vault.resources().observe_external(input);
                    }
                    bundle_warnings.extend(bundled.warnings);
                    bundled.code
                };
                publish_plan
                    .claim(
                        &component_path,
                        notist::PublishOwner::Generated {
                            kind: "component-registrations".into(),
                        },
                        "generated:_notist/components.js",
                    )
                    .map_err(Error::Message)?;
                assets.generated(component_path, script.into_bytes())?;
            }

            // Parallel link resolution and HTML splicing across all CPU cores.
            let wikilink_files = by_source.wikilink_workspace_files(&outputs);
            let empty_wc: BTreeMap<(String, String), String> = BTreeMap::new();
            let render_chunk_size = documents.len().div_ceil(executor.jobs()).max(128);
            let render_chunks = executor.map_chunks(&documents, render_chunk_size, |start, chunk| {
                let mut chunk_pages = Vec::with_capacity(chunk.len());
                let mut chunk_warnings = Vec::new();
                let mut chunk_errors = Vec::new();
                let mut resolved = Vec::new();
                for (offset, document) in chunk.iter().enumerate() {
                    let doc_idx = start + offset;
                    resolved.clear();
                    resolved.resize(document.references.len(), None);
                    for (key, node) in document.references.iter().enumerate() {
                        let mut local_warnings = Vec::new();
                        match resolve_link(
                            &document.page.route,
                            &node.target,
                            node,
                            &content,
                            &by_source,
                            &wikilink_files,
                            &outputs,
                            &mounts,
                            config.directory_urls,
                            &mut local_warnings,
                        ) {
                            Ok(Some(url)) => {
                                resolved[key] = Some(url);
                            }
                            Ok(None) => {}
                            Err(message) => {
                                chunk_errors.push(node.issue(message));
                            }
                        }
                        if node.is_image {
                            chunk_errors.extend(local_warnings);
                        } else {
                            chunk_warnings.extend(local_warnings);
                        }
                    }
                    let mut resolved_paths: BTreeMap<ResourcePath, String> = BTreeMap::new();
                    for path_ref in &document.path_refs {
                        if resolved_paths.contains_key(&path_ref.path) {
                            continue;
                        }
                        match resolve_resource_path(
                            &document.page.route,
                            &path_ref.path,
                            path_ref,
                            &vroot,
                            &content,
                            &by_source,
                            &outputs,
                            &pkg_published_paths,
                            &mounts,
                            config.directory_urls,
                        ) {
                            Ok(url) => {
                                resolved_paths.insert(path_ref.path.clone(), url);
                            }
                            Err(err) => {
                                chunk_errors.push(err);
                            }
                        }
                    }
                    let page_wcs = page_web_component_maps.get(&doc_idx).unwrap_or(&empty_wc);
                    let html = document.render_html(&annotations, &resolved, &resolved_paths, page_wcs);
                    let mut page = document.page.clone();
                    page.html = html;
                    chunk_pages.push(page);
                }
                (chunk_pages, chunk_warnings, chunk_errors)
            });
            drop(documents);
            for (chunk_pages, chunk_warnings, chunk_errors) in render_chunks {
                pages.extend(chunk_pages);
                warnings.extend(chunk_warnings);
                errors.extend(chunk_errors);
            }
            if !errors.is_empty() {
                return Err(Error::Diagnostics(errors));
            }
            rendering.finish();
            let mut template_input = crate::extensions::TemplateInput {
                pages: &pages,
                data: assets::data(vault.resources(), &vault.resources().resolve(&config.data))?,
                files: BTreeMap::new(),
            };
            crate::extensions::before_template(
                vault.resources(),
                config,
                &mut extensions,
                &mut template_input,
                &assets,
            )?;
            for (path, bytes) in template_input.files {
                assets.generated(path, bytes)?;
            }
            let data = template_input.data;
            crate::extensions::finish(&mut extensions)?;
            let templates_stage = notist::progress::Span::stage("site.templates", || {
                format!("Render templates ({} pages)", pages.len())
            });
            let engine = templates::load(vault.resources(), config)?;
            let dirs = directories(&pages, &source_dirs, &content);
            let values = TemplateContext::new(config, effective_bundle, &pages, &dirs, &data)?;
            let rendered = render_templates(
                &engine,
                config,
                &pages,
                &values,
                &components,
                effective_bundle != BundleMode::Iife,
                &highlight_css,
                executor,
            )?;
            for (page, bytes) in pages.iter().zip(rendered) {
                assets.write_reserved(&page.route.output, bytes)?;
            }
            templates_stage.finish();
            Ok(BuildOutput {
                files: assets.finish()?,
                pages,
                warnings,
                bundle_warnings,
                diagnostics,
                data,
            })
        },
    )
}

/// Locate a local convention Web Component (`<dir>/<name>.js` or `<dir>/<name>/index.js`)
/// without copying raw files (used when a host bundler will bundle it).
fn locate_ssg_web_component<R: Resources>(
    resources: &R,
    vroot: &Path,
    module_rel: &str,
    module_fs_override: Option<&Path>,
    name: &str,
) -> Result<Option<(String, PathBuf, PathBuf)>, Error> {
    let module_fs = module_fs_override
        .map(Path::to_path_buf)
        .unwrap_or_else(|| vroot.join(module_rel));
    let Some(module_dir) = module_fs.parent() else {
        return Ok(None);
    };
    let single_file = module_dir.join(format!("{name}.js"));
    let dir_entry = module_dir.join(name).join("index.js");
    let mod_rel_dir = Path::new(module_rel).parent().unwrap_or(Path::new(""));
    let out_base = PathBuf::from("_notist/components").join(mod_rel_dir);
    let (entry_fs, entry_out) = if resources.kind(&single_file)? == Some(ResourceKind::File) {
        (single_file, out_base.join(format!("{name}.js")))
    } else if resources.kind(&dir_entry)? == Some(ResourceKind::File) {
        (dir_entry, out_base.join(name).join("index.js"))
    } else {
        return Ok(None);
    };
    let tag = notist_html::web_component_tag(module_rel, name);
    Ok(Some((tag, entry_fs, entry_out)))
}

/// Resolve an SSG-only Web Component entry (`<dir>/<name>.js` or `<dir>/<name>/index.js`)
/// by convention for a custom content node declared in `module_rel`.
/// Returns `Some((custom_element_tag, published_entry_path))` if a JS implementation exists.
#[allow(clippy::too_many_arguments)]
fn resolve_ssg_web_component<R: Resources>(
    resources: &R,
    vroot: &Path,
    module_rel: &str,
    module_fs_override: Option<&Path>,
    name: &str,
    assets: &mut Assets,
    publish_plan: &mut notist::PublishPlan,
) -> Result<Option<(String, PathBuf)>, Error> {
    let module_fs = module_fs_override
        .map(Path::to_path_buf)
        .unwrap_or_else(|| vroot.join(module_rel));
    let Some(module_dir) = module_fs.parent() else {
        return Ok(None);
    };
    let single_file = module_dir.join(format!("{name}.js"));
    let dir_entry = module_dir.join(name).join("index.js");
    let (entry_fs, copy_dir) = if resources.kind(&single_file)? == Some(ResourceKind::File) {
        (single_file, None)
    } else if resources.kind(&dir_entry)? == Some(ResourceKind::File) {
        (dir_entry, Some(module_dir.join(name)))
    } else {
        return Ok(None);
    };

    let mod_rel_dir = Path::new(module_rel).parent().unwrap_or(Path::new(""));
    let out_base = PathBuf::from("_notist/components").join(mod_rel_dir);

    let entry_out = if let Some(dir) = copy_dir {
        let dir_out = out_base.join(name);
        copy_component_dir(resources, &dir, &dir_out, name, assets, publish_plan)?;
        dir_out.join("index.js")
    } else {
        let file_out = out_base.join(format!("{name}.js"));
        if publish_plan
            .claim(
                &file_out,
                notist::PublishOwner::ComponentAsset {
                    component: name.to_owned(),
                    source: entry_fs.display().to_string(),
                },
                format!("local-comp:{}", entry_fs.display()),
            )
            .map_err(Error::Message)?
        {
            assets.copy(resources, &entry_fs, &file_out)?;
        }
        file_out
    };

    let tag = notist_html::web_component_tag(module_rel, name);
    Ok(Some((tag, entry_out)))
}

fn copy_component_dir<R: Resources>(
    resources: &R,
    src_dir: &Path,
    out_dir: &Path,
    component: &str,
    assets: &mut Assets,
    publish_plan: &mut notist::PublishPlan,
) -> Result<(), Error> {
    assets.check_source_overlap(src_dir)?;
    let mut stack = vec![(src_dir.to_path_buf(), out_dir.to_path_buf())];
    while let Some((cur_src, cur_out)) = stack.pop() {
        for entry in resources.entries_with_kind(&cur_src)? {
            let Some(file_name) = entry.path.file_name() else {
                continue;
            };
            let dst = cur_out.join(file_name);
            let kind = match entry.kind_hint {
                Some(kind) => Some(kind),
                None => resources.kind(&entry.path)?,
            };
            match kind {
                Some(ResourceKind::File) => {
                    if publish_plan
                        .claim(
                            &dst,
                            notist::PublishOwner::ComponentAsset {
                                component: component.to_owned(),
                                source: entry.path.display().to_string(),
                            },
                            format!("local-comp:{}", entry.path.display()),
                        )
                        .map_err(Error::Message)?
                    {
                        assets.copy(resources, &entry.path, &dst)?;
                    }
                }
                Some(ResourceKind::Directory) => {
                    stack.push((entry.path, dst));
                }
                None => {}
            }
        }
    }
    Ok(())
}

/// Thread-safe cached data host for `notist-core` evaluation inside `notist-ssg`.
/// Reads each referenced file at most once across all parallel page workers.
struct SsgDataHost {
    vroot: PathBuf,
    project_root: PathBuf,
    reader: Option<Arc<dyn ResourceReader>>,
    json_cache: RwLock<HashMap<PathBuf, Data>>,
    text_cache: RwLock<HashMap<PathBuf, String>>,
    #[cfg(not(target_arch = "wasm32"))]
    pkg_roots: BTreeMap<notist_core::PackageId, PathBuf>,
    observed_pkg_files: RwLock<BTreeSet<PathBuf>>,
}

impl SsgDataHost {
    fn new<R: Resources>(
        vroot: PathBuf,
        resources: &R,
        #[cfg(not(target_arch = "wasm32"))] package_env: Option<&notist::packages::ResolvedPackageEnv>,
    ) -> Self {
        let project_root = resources.root().to_path_buf();
        let reader = resources.read_root(&project_root).ok();
        #[cfg(not(target_arch = "wasm32"))]
        let pkg_roots = package_env
            .map(|env| {
                env.package_components
                    .iter()
                    .filter(|(id, _)| id.as_str().starts_with("path+"))
                    .filter_map(|(id, comps)| {
                        comps.fs_root.as_ref().map(|root| (id.clone(), root.clone()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            vroot,
            project_root,
            reader,
            json_cache: RwLock::new(HashMap::new()),
            text_cache: RwLock::new(HashMap::new()),
            #[cfg(not(target_arch = "wasm32"))]
            pkg_roots,
            observed_pkg_files: RwLock::new(BTreeSet::new()),
        }
    }

    fn observed_package_files(&self) -> Vec<PathBuf> {
        self.observed_pkg_files
            .read()
            .unwrap()
            .iter()
            .cloned()
            .collect()
    }

    fn resolve_target(&self, path: &ResourcePath) -> Result<PathBuf, String> {
        let Some(rel) = path.workspace_path() else {
            return Err(format!(
                "package resource path `{path}` cannot be read via workspace SsgDataHost"
            ));
        };
        if rel.is_empty() {
            return Err("cannot read workspace root directory as a file".into());
        }
        Ok(normalize(&self.vroot.join(rel)))
    }

    fn read_utf8(
        &self,
        target_fs: &Path,
        path: &ResourcePath,
        kind: &str,
    ) -> Result<String, String> {
        let Some(reader) = &self.reader else {
            return Err(format!(
                "cannot read {kind} `{path}`: resource backend does not support rooted data reads"
            ));
        };
        let rel_to_root = target_fs.strip_prefix(&self.project_root).map_err(|_| {
            format!(
                "{kind} path `{path}` escapes project root `{}`",
                self.project_root.display()
            )
        })?;
        const MAX_DATA_BYTES: usize = 64 * 1024 * 1024;
        let bytes = match reader.read_bounded(rel_to_root, MAX_DATA_BYTES) {
            InputRead::Ready(bytes) => bytes,
            InputRead::Failed(err) => {
                return Err(format!("failed to read {kind} `{path}`: {err:?}"));
            }
            InputRead::Pending => {
                return Err(format!("{kind} `{path}` is unavailable"));
            }
        };
        String::from_utf8(bytes.to_vec())
            .map_err(|_| format!("{kind} `{path}` is not valid UTF-8"))
    }
}

impl DataHost for SsgDataHost {
    fn read_text(&self, path: &ResourcePath) -> Result<String, String> {
        let target_fs = self.resolve_target(path)?;
        if let Some(cached) = self.text_cache.read().unwrap().get(&target_fs) {
            return Ok(cached.clone());
        }
        let text = self.read_utf8(&target_fs, path, "text")?;
        let mut guard = self.text_cache.write().unwrap();
        Ok(guard.entry(target_fs).or_insert(text).clone())
    }

    fn read_json(&self, path: &ResourcePath) -> Result<Data, String> {
        let target_fs = self.resolve_target(path)?;
        if let Some(cached) = self.json_cache.read().unwrap().get(&target_fs) {
            return Ok(cached.clone());
        }
        let text = self.read_utf8(&target_fs, path, "JSON")?;
        let parsed = Data::parse(&text)
            .map_err(|err| format!("invalid JSON in `{path}`: {err}"))?;
        let mut guard = self.json_cache.write().unwrap();
        Ok(guard.entry(target_fs).or_insert(parsed).clone())
    }

    fn on_package_read(&self, pkg: &notist_core::PackageId, rel: &str) {
        #[cfg(not(target_arch = "wasm32"))]
        if !rel.is_empty()
            && let Some(root) = self.pkg_roots.get(pkg)
        {
            self.observed_pkg_files
                .write()
                .unwrap()
                .insert(normalize(&root.join(rel)));
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (pkg, rel);
    }
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn compile_shared_notc_modules<R: Resources>(
    resources: &R,
    routes: &[crate::Route],
    documents: &BTreeMap<PathBuf, String>,
    replacements: &[crate::ReplacementRule],
    replacement_specs: &[notist::ReplacementSpec],
    resolved_replacements: &[crate::ResolvedReplacement],
    #[cfg(not(target_arch = "wasm32"))] package_env: Option<&notist::packages::ResolvedPackageEnv>,
) -> Result<(PathBuf, Compiled, Vec<SourceDiagnostic>), Error> {
    if routes.is_empty()
        && replacements.is_empty()
        && replacement_specs.is_empty()
        && resolved_replacements.is_empty()
    {
        let empty = Engine::new()
            .with_notist_modules(crate::virtual_modules())
            .compile_sources(&[])
            .expect("empty module set always checks");
        return Ok((resources.root().to_path_buf(), empty, Vec::new()));
    }

    let base_paths: Vec<PathBuf> = routes.iter().map(|r| r.source.clone()).collect();
    let import_seeds: Vec<(&Path, &str)> = routes
        .iter()
        .zip(documents.values())
        .map(|(route, text)| (route.source.as_path(), text.as_str()))
        .collect();

    #[allow(unused_mut)]
    let mut engine = Engine::new()
        .with_notist_modules(crate::virtual_modules())
        .with_path_replacements(replacements.iter().cloned())
        .with_replacements(replacement_specs.iter().cloned())
        .with_resolved_replacements(resolved_replacements.iter().cloned());
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(env) = package_env {
        engine = engine.with_resolved_packages(env);
    }
    match engine.compile_shared_modules(resources, &base_paths, &import_seeds) {
        Ok(compiled) => {
            let vroot = compiled.vroot().to_path_buf();
            Ok((vroot, compiled, Vec::new()))
        }
        Err(CompileError::Diagnostics(diags)) => {
            let mut errors = Vec::with_capacity(diags.len());
            for diag in diags {
                let phase = if diag.is_parse() {
                    Phase::Syntax
                } else {
                    Phase::Type
                };
                let span = diag.span();
                let range = TextRange::new(span.start.into(), span.end.into());
                let fs_path = diag
                    .path
                    .clone()
                    .unwrap_or_else(|| PathBuf::from(diag.module()));
                errors.push(diagnostic(
                    &fs_path,
                    diag.source.as_ref(),
                    Diagnostic::new(phase, range, diag.message()),
                ));
            }
            let empty = Engine::new()
                .with_notist_modules(crate::virtual_modules())
                .compile_sources(&[])
                .expect("empty module set always checks");
            Ok((resources.root().to_path_buf(), empty, errors))
        }
        Err(other) => Err(Error::Message(other.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Route;
    use crate::document::Document;

    #[test]
    fn destination_index_owns_only_metadata_and_preserves_alias_precedence() {
        let content = Path::new("/site/content");
        let mut documents: Vec<_> = [
            ("a.markdown", "markdown-long"),
            ("a.md", "markdown"),
            ("nested/index.md", "index"),
        ]
        .into_iter()
        .map(|(source, id)| {
            let root = notist_core::Block::new(
                notist_core::BlockKind::Paragraph(notist_core::Inline::text(
                    Arc::from("x"),
                    notist_core::Span::DUMMY,
                )),
                notist_core::Attrs::default(),
                notist_core::Span::DUMMY,
            )
            .with_attr(Arc::from("id"), notist_core::Data::String(Arc::from(id)));
            Document::from_block(
                Route::new(content.join(source), content).unwrap(),
                root,
                "Site",
            )
            .unwrap()
        })
        .collect();
        let index = DocumentIndex::new(documents.iter().map(|d| (&d.page.route, &d.ids)));
        documents.reverse();
        let reversed = DocumentIndex::new(documents.iter().map(|d| (&d.page.route, &d.ids)));
        drop(documents);
        for index in [index, reversed] {
            let alias = index.find(&content.join("a.html"), content).unwrap();
            assert_eq!(alias.route.source, content.join("a.markdown"));
            assert!(alias.ids.contains("markdown-long"));
            let direct = index.find(&content.join("a.md"), content).unwrap();
            assert!(direct.ids.contains("markdown"));
            let directory = index.find(&content.join("nested"), content).unwrap();
            assert_eq!(directory.route.output, Path::new("nested/index.html"));
            assert!(directory.ids.contains("index"));
        }
    }

    fn field<'a>(value: &'a tera::Value, key: &str) -> &'a tera::Value {
        value
            .as_map()
            .unwrap()
            .get(&tera::value::Key::from(key.to_owned()))
            .unwrap()
    }

    #[test]
    fn template_context_shares_page_and_directory_maps_without_losing_data() {
        let content = Path::new("/site/content");
        let pages: Vec<_> = ["index.md", "a.md", "folder/index.md"]
            .into_iter()
            .map(|path| Page {
                route: Route::new(content.join(path), content).unwrap(),
                title: path.into(),
                description: String::new(),
                template: None,
                draft: false,
                attrs: BTreeMap::from([(
                    "nested".into(),
                    serde_json::json!({"enabled": true, "values": [42, null, "<&>"]}),
                )]),
                headings: vec![],
                html: "<strong>body</strong>".into(),
                root: String::new(),
                directory: Path::new(path)
                    .parent()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
                ancestors: vec![],
            })
            .collect();
        let dirs = directories(
            &pages,
            &[
                content.into(),
                content.join("empty"),
                content.join("folder"),
            ],
            content,
        );
        let mut values = TemplateContext::new(
            &SiteConfig::default(),
            BundleMode::Raw,
            &pages,
            &dirs,
            &BTreeMap::new(),
        )
        .unwrap();
        values.context.insert_value("page", values.pages[0].clone());
        values
            .context
            .insert_value("directory", values.directories[""].clone());
        let site = values.context.get("site").unwrap();
        let shared_pages = field(site, "pages").as_array().unwrap();
        let root = field(field(site, "directories"), "");
        for (left, right) in [
            (&values.pages[0], &shared_pages[0]),
            (&values.pages[0], field(root, "index")),
            (&values.pages[0], values.context.get("page").unwrap()),
            (
                &values.pages[1],
                &field(root, "pages").as_array().unwrap()[0],
            ),
            (
                &values.pages[2],
                field(field(field(site, "directories"), "folder"), "index"),
            ),
            (root, values.context.get("directory").unwrap()),
        ] {
            assert!(std::ptr::eq(
                left.as_map().unwrap(),
                right.as_map().unwrap()
            ));
        }
        let empty = field(field(site, "directories"), "empty");
        assert!(field(empty, "index").is_none());
        assert!(field(empty, "pages").as_array().unwrap().is_empty());
        for (page, value) in pages.iter().zip(shared_pages) {
            assert_eq!(
                serde_json::to_value(page).unwrap(),
                serde_json::to_value(value).unwrap()
            );
        }
    }

    #[test]
    fn template_context_accepts_an_empty_generated_site() {
        let values = TemplateContext::new(
            &SiteConfig::default(),
            BundleMode::Raw,
            &[],
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        let site = values.context.get("site").unwrap();
        assert!(field(site, "pages").as_array().unwrap().is_empty());
        assert!(field(site, "directories").as_map().unwrap().is_empty());
        assert!(field(site, "data").as_map().unwrap().is_empty());
    }
    #[test]
    fn parallel_templates_preserve_values_order_and_first_error() {
        let serial_executor = notist::Executor::new(std::num::NonZeroUsize::MIN).unwrap();
        let parallel_executor =
            notist::Executor::new(std::num::NonZeroUsize::new(4).unwrap()).unwrap();
        let content = Path::new("/site/content");
        let pages: Vec<_> = (0..521)
            .map(|i| Page {
                route: Route::new(content.join(format!("p{i}.md")), content).unwrap(),
                title: format!("page-{i}"),
                description: String::new(),
                template: None,
                draft: false,
                attrs: BTreeMap::new(),
                headings: vec![],
                html: format!("<strong>{i}</strong>"),
                root: String::new(),
                directory: String::new(),
                ancestors: vec![],
            })
            .collect();
        let config = SiteConfig::default();
        let dirs = directories(&pages, &[content.into()], content);
        let values =
            TemplateContext::new(&config, BundleMode::Raw, &pages, &dirs, &BTreeMap::new())
                .unwrap();
        let mut engine = tera::Tera::default();
        engine.add_raw_template("page", "{{page.title}}|{{page.html | safe}}|{{directory.pages | length}}|{{site.pages | length}}").unwrap();
        let components = BTreeMap::new();
        let highlight = Path::new("_notist/highlight.css");
        let serial = render_templates(
            &engine,
            &config,
            &pages,
            &values,
            &components,
            true,
            highlight,
            &serial_executor,
        )
        .unwrap();
        let (parallel, timings) = notist::timings::capture(|| {
            let parent = notist::progress::Span::stage("site.templates", || "Templates".into());
            let result = render_templates(
                &engine,
                &config,
                &pages,
                &values,
                &components,
                true,
                highlight,
                &parallel_executor,
            )
            .unwrap();
            parent.finish();
            result
        });
        assert_eq!(timings.spans.len(), 522);
        assert!(
            timings.spans[1..]
                .iter()
                .all(|span| span.parent == Some(0) && span.status == "finished")
        );
        assert!(
            timings.spans[1..]
                .iter()
                .map(|span| span.lane)
                .collect::<BTreeSet<_>>()
                .len()
                <= parallel_executor.jobs()
        );
        assert_eq!(serial, parallel);
        assert!(
            String::from_utf8(parallel[7].clone())
                .unwrap()
                .starts_with("page-7|<strong>7</strong>|521|521")
        );
        let mut invalid = pages;
        for index in [3, 318] {
            invalid[index].template = Some("missing".into());
        }
        let serial = render_templates(
            &engine,
            &config,
            &invalid,
            &values,
            &components,
            true,
            highlight,
            &serial_executor,
        )
        .unwrap_err()
        .to_string();
        let parallel = render_templates(
            &engine,
            &config,
            &invalid,
            &values,
            &components,
            true,
            highlight,
            &parallel_executor,
        )
        .unwrap_err()
        .to_string();
        assert_eq!(serial, parallel);
        assert!(serial.contains("p3.md"));
    }
}
