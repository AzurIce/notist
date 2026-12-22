//! Shared, offline Web Component bundling for HTML, slides, and SSG.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use oxc::{
    allocator::Allocator,
    ast::ast::{Argument, CallExpression, Expression, ImportMeta, NewExpression},
    ast_visit::{Visit, walk},
    parser::Parser,
    span::SourceType,
};
use rolldown::{
    AddonOutputOption, Bundler, BundlerOptions, CodeSplittingMode, OutputFormat, plugin::*,
};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BundleFormat {
    Esm,
    Iife,
}

impl BundleFormat {
    fn rolldown(self) -> OutputFormat {
        match self {
            Self::Esm => OutputFormat::Esm,
            Self::Iife => OutputFormat::Iife,
        }
    }
}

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
    pub code: String,
    pub inputs: BTreeSet<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    exists: bool,
    len: u64,
    modified: Option<SystemTime>,
    digest: Option<[u8; 32]>,
}

impl FileStamp {
    fn of(path: &Path) -> Self {
        match std::fs::metadata(path) {
            Ok(meta) if meta.is_file() => {
                let len = meta.len();
                let digest = (len <= 256 * 1024)
                    .then(|| std::fs::read(path).ok().map(|b| Sha256::digest(&b).into()))
                    .flatten();
                Self {
                    exists: true,
                    len,
                    modified: meta.modified().ok(),
                    digest,
                }
            }
            _ => Self {
                exists: false,
                len: 0,
                modified: None,
                digest: None,
            },
        }
    }
}

struct CachedComponent {
    entry: PathBuf,
    tag: String,
    import_map: Option<OsString>,
    input_stamps: BTreeMap<PathBuf, FileStamp>,
    component: Component,
    code_hash: String,
}

/// Reusable dev-mode Rolldown bundler cache.
/// Avoids recreating a Tokio runtime and re-bundling unchanged Web Components on every save.
pub struct ComponentCache {
    runtime: tokio::runtime::Runtime,
    entries: BTreeMap<(String, String), CachedComponent>,
}

impl ComponentCache {
    pub fn new() -> Result<Self> {
        Ok(Self {
            runtime: new_runtime()?,
            entries: BTreeMap::new(),
        })
    }

    pub fn build_cached(
        &mut self,
        compiled: &notist::Compiled,
        packages: Option<&notist::packages::ResolvedPackageEnv>,
        module: &str,
        name: &str,
    ) -> Result<Option<(Component, String)>> {
        let Some((root, entry, tag, output)) = resolve_target(compiled, packages, module, name)?
        else {
            return Ok(None);
        };
        let import_map = std::env::var_os("NOTIST_IMPORT_MAP");
        let key = (module.to_owned(), name.to_owned());
        if let Some(cached) = self.entries.get(&key)
            && cached.entry == entry
            && cached.tag == tag
            && cached.import_map == import_map
            && cached
                .input_stamps
                .iter()
                .all(|(path, stamp)| FileStamp::of(path) == *stamp)
        {
            return Ok(Some((cached.component.clone(), cached.code_hash.clone())));
        }
        let component = build_with_runtime(
            &self.runtime,
            root,
            entry.clone(),
            tag.clone(),
            output,
            module,
            name,
        )?;
        let code_hash = format!("{:x}", Sha256::digest(component.code.as_bytes()));
        let mut input_stamps = BTreeMap::new();
        for path in &component.inputs {
            input_stamps.insert(path.clone(), FileStamp::of(path));
        }
        input_stamps
            .entry(entry.clone())
            .or_insert_with(|| FileStamp::of(&entry));
        self.entries.insert(
            key,
            CachedComponent {
                entry,
                tag,
                import_map,
                input_stamps,
                component: component.clone(),
                code_hash: code_hash.clone(),
            },
        );
        Ok(Some((component, code_hash)))
    }
}

fn new_runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?)
}

pub fn resolve_entry(
    compiled: &notist::Compiled,
    packages: Option<&notist::packages::ResolvedPackageEnv>,
    module: &str,
    name: &str,
) -> Result<Option<(BundleEntry, PathBuf)>> {
    let Some((root, entry, tag, output)) = resolve_target(compiled, packages, module, name)? else {
        return Ok(None);
    };
    Ok(Some((
        BundleEntry {
            tag,
            module: module.to_owned(),
            name: name.to_owned(),
            root,
            entry,
        },
        output,
    )))
}

fn resolve_target(
    compiled: &notist::Compiled,
    packages: Option<&notist::packages::ResolvedPackageEnv>,
    module: &str,
    name: &str,
) -> Result<Option<(PathBuf, PathBuf, String, PathBuf)>> {
    if let Some((pkg, c)) = packages.and_then(|p| p.resolve_component(module, name)) {
        let mut root = pkg.fs_root.clone().context("missing package root")?;
        if let Some(dir) = &c.pkg_asset_dir {
            ensure!(
                notist::RootedDir::open(&root)?.exists_dir(dir),
                "invalid component asset directory {dir}"
            );
            root.push(dir);
        }
        Ok(Some((
            root,
            c.fs_entry_path.clone().context("missing component entry")?,
            c.tag.clone(),
            PathBuf::from(&c.mount_entry_rel),
        )))
    } else {
        let root = compiled.vroot();
        let rooted = notist::RootedDir::open(root)?;
        let Some(rel) = notist_html::web_component_script_candidates(module, name)
            .into_iter()
            .find(|p| rooted.exists_regular_file(p))
        else {
            return Ok(None);
        };
        Ok(Some((
            root.to_owned(),
            root.join(&rel),
            notist_html::web_component_tag(module, name),
            Path::new("_notist/components").join(rel),
        )))
    }
}

fn load_import_map(
    roots: &mut Vec<PathBuf>,
    imports: &mut BTreeMap<String, PathBuf>,
    inputs: &mut BTreeSet<PathBuf>,
) -> Result<()> {
    if let Some(map) = std::env::var_os("NOTIST_IMPORT_MAP") {
        let map = PathBuf::from(map).canonicalize()?;
        let values: BTreeMap<String, PathBuf> = serde_json::from_slice(&std::fs::read(&map)?)?;
        for (url, path) in values {
            let file = map.parent().unwrap().join(path).canonicalize()?;
            roots.push(file.parent().context("invalid mapped file")?.to_owned());
            imports.insert(url, file);
        }
        inputs.insert(map);
    }
    Ok(())
}

fn resolve_entry_under_root(root: &Path, entry: &Path) -> Result<(PathBuf, PathBuf)> {
    let norm_root = notist::resources::normalize(root);
    let norm_entry = notist::resources::normalize(entry);
    let canon_root = norm_root
        .canonicalize()
        .with_context(|| format!("missing component root {}", root.display()))?;
    let rel = if let Ok(rel) = norm_entry.strip_prefix(&norm_root) {
        rel.to_path_buf()
    } else if let Ok(rel) = norm_entry.strip_prefix(&canon_root) {
        rel.to_path_buf()
    } else {
        bail!(
            "component entry {} is outside root {}",
            entry.display(),
            root.display()
        );
    };
    Ok((canon_root.clone(), canon_root.join(rel)))
}

fn build_with_runtime(
    runtime: &tokio::runtime::Runtime,
    root: PathBuf,
    entry: PathBuf,
    tag: String,
    output: PathBuf,
    module: &str,
    name: &str,
) -> Result<Component> {
    let (canon_root, resolved_entry) = resolve_entry_under_root(&root, &entry)?;
    let mut imports = BTreeMap::new();
    let mut roots = vec![canon_root];
    let mut inputs = BTreeSet::new();
    load_import_map(&mut roots, &mut imports, &mut inputs)?;
    let files = Arc::new(Files {
        roots,
        imports,
        inputs: Mutex::new(inputs),
    });
    let mut warnings = Vec::new();
    let code = bundle_target(
        runtime,
        files.clone(),
        BundleInput::File(&resolved_entry),
        BundleFormat::Esm,
        &mut Vec::new(),
        &mut warnings,
    )
    .with_context(|| format!("component {module}::{name} ({})", entry.display()))?;
    let inputs = files.inputs.lock().unwrap().clone();
    Ok(Component {
        tag,
        output,
        entry,
        code,
        inputs,
    })
}

pub fn build(
    compiled: &notist::Compiled,
    packages: Option<&notist::packages::ResolvedPackageEnv>,
    module: &str,
    name: &str,
) -> Result<Option<Component>> {
    let Some((root, entry, tag, output)) = resolve_target(compiled, packages, module, name)? else {
        return Ok(None);
    };
    let runtime = new_runtime()?;
    Ok(Some(build_with_runtime(
        &runtime, root, entry, tag, output, module, name,
    )?))
}

/// Bundle one or more Web Components and their `customElements.define(...)`
/// registrations into a single offline ES module or classic IIFE script.
pub fn bundle_components(format: BundleFormat, entries: &[BundleEntry]) -> Result<BundleResult> {
    ensure!(!entries.is_empty(), "no components to bundle");
    let runtime = new_runtime()?;
    let mut roots = Vec::new();
    let mut imports = BTreeMap::new();
    let mut inputs = BTreeSet::new();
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

    load_import_map(&mut roots, &mut imports, &mut inputs)?;
    let files = Arc::new(Files {
        roots,
        imports,
        inputs: Mutex::new(inputs),
    });
    let mut warnings = Vec::new();
    let code = bundle_target(
        &runtime,
        files.clone(),
        BundleInput::VirtualEntry {
            code: entry_source,
            entries: virtual_entries,
        },
        format,
        &mut Vec::new(),
        &mut warnings,
    )?;
    let inputs = files.inputs.lock().unwrap().clone();
    Ok(BundleResult {
        code,
        warnings,
        inputs,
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

#[derive(Debug)]
struct Files {
    roots: Vec<PathBuf>,
    imports: BTreeMap<String, PathBuf>,
    inputs: Mutex<BTreeSet<PathBuf>>,
}
impl Files {
    fn read(&self, path: &Path) -> Result<Vec<u8>> {
        let path = notist::resources::normalize(path);
        let root = self
            .roots
            .iter()
            .find(|root| path.starts_with(root))
            .with_context(|| format!("outside component root: {}", path.display()))?;
        let rel = path
            .strip_prefix(root)?
            .to_str()
            .context("non-UTF8 asset path")?;
        let bytes = notist::RootedDir::open(root)?
            .read_bounded(rel, notist::MAX_READ_BYTES)
            .with_context(|| path.display().to_string())?;
        self.inputs.lock().unwrap().insert(path);
        Ok(bytes)
    }
}

enum BundleInput<'a> {
    File(&'a Path),
    VirtualEntry {
        code: String,
        entries: BTreeMap<String, PathBuf>,
    },
}

const PELE: &str = "https://cdn.jsdelivr.net/npm/pele@1.9.0/dist/pele.js";
const BUILTIN: &str = "\0notist:pele.js";
const VIRTUAL_ENTRY: &str = "\0notist:components-entry.js";

#[derive(Debug)]
struct Offline {
    files: Arc<Files>,
    workers: Arc<Mutex<BTreeMap<String, PathBuf>>>,
    warnings: Arc<Mutex<Vec<String>>>,
    format: BundleFormat,
    virtual_entry_code: Option<String>,
    virtual_entries: BTreeMap<String, PathBuf>,
}

impl Plugin for Offline {
    fn name(&self) -> Cow<'static, str> {
        "notist-offline".into()
    }
    fn register_hook_usage(&self) -> HookUsage {
        HookUsage::ResolveId | HookUsage::Load
    }
    async fn resolve_id(
        &self,
        _: &PluginContext,
        args: &HookResolveIdArgs<'_>,
    ) -> HookResolveIdReturn {
        let id = args.specifier;
        if id == VIRTUAL_ENTRY && self.virtual_entry_code.is_some() {
            return Ok(Some(HookResolveIdOutput::from_id(VIRTUAL_ENTRY)));
        }
        if let Some(entry_path) = self.virtual_entries.get(id) {
            return Ok(Some(HookResolveIdOutput::from_id(
                entry_path.to_string_lossy().as_ref(),
            )));
        }
        if let Some(file) = self.files.imports.get(id) {
            return Ok(Some(HookResolveIdOutput::from_id(
                file.to_string_lossy().as_ref(),
            )));
        }
        if id == PELE {
            return Ok(Some(HookResolveIdOutput::from_id(BUILTIN)));
        }
        if id.starts_with("https:") || id.starts_with("http:") || id.starts_with("//") {
            bail!("map remote module {id} in NOTIST_IMPORT_MAP")
        }
        Ok(None)
    }
    async fn load(&self, _: SharedLoadPluginContext, args: &HookLoadArgs<'_>) -> HookLoadReturn {
        if args.id == VIRTUAL_ENTRY
            && let Some(code) = &self.virtual_entry_code
        {
            return Ok(Some(HookLoadOutput {
                code: code.clone().into(),
                ..Default::default()
            }));
        }
        let code = if args.id == BUILTIN {
            include_str!("web/pele-1.9.0.js").to_owned()
        } else {
            let path = Path::new(args.id);
            let mut code = String::from_utf8(self.files.read(path)?)?;
            if code.contains("import.meta") {
                for (range, file) in asset_urls(&code).into_iter().rev() {
                    let file = notist::resources::normalize(&path.parent().unwrap().join(file));
                    let url = match file.extension().and_then(|s| s.to_str()) {
                        Some("js" | "mjs" | "cjs") => {
                            let key = format!(
                                "notist-worker-{:x}",
                                Sha256::digest(file.as_os_str().as_encoded_bytes())
                            );
                            self.workers.lock().unwrap().insert(key.clone(), file);
                            key
                        }
                        ext => {
                            let mime = if ext == Some("wasm") {
                                "application/wasm"
                            } else {
                                "application/octet-stream"
                            };
                            format!(
                                "data:{mime};base64,{}",
                                STANDARD.encode(self.files.read(&file)?)
                            )
                        }
                    };
                    code.replace_range(range, &format!("new URL(\"{url}\")"));
                }
            }
            if self.format == BundleFormat::Iife {
                let found = collect_iife_warnings(&code, path);
                if !found.is_empty() {
                    self.warnings.lock().unwrap().extend(found);
                }
            }
            code
        };
        Ok(Some(HookLoadOutput {
            code: code.into(),
            ..Default::default()
        }))
    }
}

// Resolve relative URLs while each module still has its own base directory.
type Asset = (std::ops::Range<usize>, String);
fn asset_urls(code: &str) -> Vec<Asset> {
    #[derive(Default)]
    struct Visitor(Vec<Asset>);
    impl<'a> Visit<'a> for Visitor {
        fn visit_new_expression(&mut self, node: &NewExpression<'a>) {
            if matches!(&node.callee, Expression::Identifier(id) if id.name == "URL")
                && let [
                    Argument::StringLiteral(value),
                    Argument::StaticMemberExpression(base),
                ] = node.arguments.as_slice()
                && base.property.name == "url"
                && matches!(&base.object, Expression::ImportMeta(_))
            {
                self.0.push((
                    node.span.start as usize..node.span.end as usize,
                    value.value.to_string(),
                ));
            } else {
                walk::walk_new_expression(self, node)
            }
        }
    }
    let arena = Allocator::default();
    let parsed = Parser::new(&arena, code, SourceType::mjs()).parse();
    let mut visitor = Visitor::default();
    visitor.visit_program(&parsed.program);
    visitor.0
}

/// Detect patterns that cannot be statically inlined for `bundle = "iife"` and
/// are likely to fail under `file://` due to CORS or absent `import.meta`.
fn collect_iife_warnings(code: &str, path: &Path) -> Vec<String> {
    if !code.contains("import.meta") && !code.contains("fetch") {
        return Vec::new();
    }
    #[derive(Default)]
    struct Visitor {
        has_import_meta: bool,
        external_fetches: Vec<String>,
    }
    impl<'a> Visit<'a> for Visitor {
        fn visit_import_meta(&mut self, _: &ImportMeta) {
            self.has_import_meta = true;
        }
        fn visit_call_expression(&mut self, node: &CallExpression<'a>) {
            let is_fetch = match &node.callee {
                Expression::Identifier(id) => id.name == "fetch",
                Expression::StaticMemberExpression(m) => m.property.name == "fetch",
                _ => false,
            };
            if is_fetch && let Some(first) = node.arguments.first() {
                let target = match first {
                    Argument::StringLiteral(lit) => Some(lit.value.as_str()),
                    Argument::NewExpression(new_expr)
                        if matches!(&new_expr.callee, Expression::Identifier(id) if id.name == "URL") =>
                    {
                        match new_expr.arguments.first() {
                            Some(Argument::StringLiteral(lit)) => Some(lit.value.as_str()),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                if let Some(url) = target
                    && !url.starts_with("data:")
                    && !url.starts_with("blob:")
                {
                    self.external_fetches.push(url.to_owned());
                }
            }
            walk::walk_call_expression(self, node);
        }
    }
    let arena = Allocator::default();
    let parsed = Parser::new(&arena, code, SourceType::mjs()).parse();
    let mut visitor = Visitor::default();
    visitor.visit_program(&parsed.program);

    let mut warnings = Vec::new();
    if visitor.has_import_meta {
        warnings.push(format!(
            "{}: dynamic `import.meta` could not be statically inlined for `bundle = \"iife\"` and may fail under `file://`",
            path.display()
        ));
    }
    for url in visitor.external_fetches {
        warnings.push(format!(
            "{}: external `fetch({url:?})` in `bundle = \"iife\"` could not be inlined and may be blocked by CORS under `file://`",
            path.display()
        ));
    }
    warnings
}

fn bundle_target(
    runtime: &tokio::runtime::Runtime,
    files: Arc<Files>,
    input: BundleInput<'_>,
    format: BundleFormat,
    stack: &mut Vec<PathBuf>,
    warnings: &mut Vec<String>,
) -> Result<String> {
    let (input_spec, display_name, stack_entry, virtual_entry_code, virtual_entries) = match input {
        BundleInput::File(entry) => {
            let entry = notist::resources::normalize(entry);
            ensure!(
                !stack.contains(&entry),
                "circular Worker URL: {}",
                entry.display()
            );
            (
                entry.display().to_string(),
                entry.display().to_string(),
                Some(entry),
                None,
                BTreeMap::new(),
            )
        }
        BundleInput::VirtualEntry { code, entries } => (
            VIRTUAL_ENTRY.to_owned(),
            "components bundle".to_owned(),
            None,
            Some(code),
            entries,
        ),
    };
    let workers = Arc::new(Mutex::default());
    let load_warnings = Arc::new(Mutex::new(Vec::new()));
    let plugin = Pluginable::new_shared(Offline {
        files: files.clone(),
        workers: workers.clone(),
        warnings: load_warnings.clone(),
        format,
        virtual_entry_code,
        virtual_entries,
    });
    let intro = stack
        .is_empty()
        .then(|| AddonOutputOption::String(Some(include_str!("web/file-worker.js").to_owned())));
    // Keep the original path so RootedDir can reject symlinks before reading.
    let options = BundlerOptions {
        resolve: Some(rolldown::ResolveOptions {
            symlinks: Some(false),
            ..Default::default()
        }),
        cwd: Some(files.roots[0].clone()),
        input: Some(vec![input_spec.into()]),
        format: Some(format.rolldown()),
        intro,
        code_splitting: Some(CodeSplittingMode::Bool(false)),
        ..Default::default()
    };
    let result = runtime.block_on(async {
        let mut bundler = Bundler::with_plugins(options, vec![plugin.clone()])?;
        bundler.generate().await
    })?;
    let [rolldown_common::Output::Chunk(chunk)] = result.assets.as_slice() else {
        bail!("expected a single output chunk for {display_name}")
    };
    for warning in result.warnings {
        eprintln!("{warning}")
    }
    warnings.extend(std::mem::take(&mut *load_warnings.lock().unwrap()));
    // With splitting disabled Rolldown reports the current chunk for inlined imports.
    ensure!(
        chunk.imports.is_empty() && chunk.dynamic_imports.iter().all(|id| id == &chunk.filename),
        "unresolved imports: {:?} {:?}",
        chunk.imports,
        chunk.dynamic_imports
    );
    let mut code = chunk.code.clone();
    if chunk.module_ids.iter().any(|id| id.as_str() == BUILTIN) {
        code.insert_str(
            0,
            concat!("/*! Pele 1.9.0\n", include_str!("web/pele-LICENSE"), "*/\n"),
        );
    }
    let pushed = stack_entry.is_some();
    if let Some(entry) = stack_entry {
        stack.push(entry);
    }
    // Re-enter Rolldown only once the parent bundle has completed tree shaking.
    // Module workers always stay ESM regardless of the host script format.
    for (key, path) in std::mem::take(&mut *workers.lock().unwrap()) {
        if code.contains(&key) {
            let worker = bundle_target(
                runtime,
                files.clone(),
                BundleInput::File(&path),
                BundleFormat::Esm,
                stack,
                warnings,
            )?;
            let url = format!(
                "data:text/javascript,{}",
                percent_encoding::utf8_percent_encode(&worker, percent_encoding::NON_ALPHANUMERIC)
            );
            code = code.replace(&key, &url);
        }
    }
    if pushed {
        stack.pop();
    }
    Ok(code)
}
