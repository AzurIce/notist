//! Shared, offline ES module bundling via Rolldown for Web Components
//! and package/workspace scripts.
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
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileStamp {
    pub exists: bool,
    pub len: u64,
    pub modified: Option<SystemTime>,
    pub digest: Option<[u8; 32]>,
}

impl FileStamp {
    pub fn of(path: &Path) -> Self {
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

#[derive(Clone)]
pub struct ModuleEntry {
    pub key: String,
    pub label: String,
    pub root: PathBuf,
    pub entry: PathBuf,
}

impl ModuleEntry {
    pub fn disk(root: PathBuf, entry: PathBuf, label: impl Into<String>) -> Self {
        let entry = notist::resources::normalize(&entry);
        let root = notist::resources::normalize(&root);
        let key = format!("disk:{}", entry.display());
        Self {
            key,
            label: label.into(),
            root,
            entry,
        }
    }

    fn source_id(&self) -> String {
        format!("disk:{}|{}", self.root.display(), self.entry.display())
    }
}

#[derive(Clone)]
pub struct BundledModule {
    pub entry: PathBuf,
    pub code: String,
    pub inputs: BTreeSet<PathBuf>,
}

struct CachedBundle {
    source_id: String,
    import_map: Option<OsString>,
    input_stamps: BTreeMap<PathBuf, FileStamp>,
    module: BundledModule,
}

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
pub struct VirtualBundle {
    pub code: String,
    pub warnings: Vec<String>,
    pub inputs: BTreeSet<PathBuf>,
}

fn new_runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?)
}

pub fn resolve_entry_under_root(root: &Path, entry: &Path) -> Result<(PathBuf, PathBuf)> {
    let norm_root = notist::resources::normalize(root);
    let norm_entry = notist::resources::normalize(entry);
    let canon_root = norm_root
        .canonicalize()
        .with_context(|| format!("module root {}", root.display()))?;
    let rel = if let Ok(rel) = norm_entry.strip_prefix(&norm_root) {
        rel.to_path_buf()
    } else if let Ok(rel) = norm_entry.strip_prefix(&canon_root) {
        rel.to_path_buf()
    } else {
        bail!(
            "{}: outside module root {}",
            norm_entry.display(),
            root.display()
        );
    };
    Ok((
        canon_root.clone(),
        notist::resources::normalize(&canon_root.join(rel)),
    ))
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

/// Bundle a synthetic virtual entry (e.g. multi-component registration script)
/// into a single offline ES module or classic IIFE script.
pub fn bundle_virtual_entry(
    format: BundleFormat,
    entry_code: String,
    mut roots: Vec<PathBuf>,
    virtual_entries: BTreeMap<String, PathBuf>,
) -> Result<VirtualBundle> {
    ensure!(!roots.is_empty(), "missing module roots for virtual bundle");
    let runtime = new_runtime()?;
    let mut imports = BTreeMap::new();
    let mut inputs = BTreeSet::new();
    load_import_map(&mut roots, &mut imports, &mut inputs)?;
    let cwd = roots[0].clone();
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
            code: entry_code,
            entries: virtual_entries,
        },
        format,
        Some(&cwd),
        &mut Vec::new(),
        &mut warnings,
    )?;
    let inputs = files.inputs.lock().unwrap().clone();
    Ok(VirtualBundle {
        code,
        warnings,
        inputs,
    })
}

/// Reusable offline Rolldown bundler with per-entry incremental caching.
pub struct ModuleBundler {
    runtime: tokio::runtime::Runtime,
    entries: BTreeMap<String, CachedBundle>,
}

impl ModuleBundler {
    pub fn new() -> Result<Self> {
        Ok(Self {
            runtime: new_runtime()?,
            entries: BTreeMap::new(),
        })
    }

    /// Bundle a single ES module entry (reusing the cached output when inputs are unchanged).
    pub fn bundle(&mut self, target: &ModuleEntry) -> Result<BundledModule> {
        let import_map = std::env::var_os("NOTIST_IMPORT_MAP");
        let source_id = target.source_id();
        if let Some(cached) = self.entries.get(&target.key)
            && cached.source_id == source_id
            && cached.import_map == import_map
            && cached
                .input_stamps
                .iter()
                .all(|(path, stamp)| FileStamp::of(path) == *stamp)
        {
            return Ok(cached.module.clone());
        }

        let module = bundle_with_runtime(&self.runtime, target)?;
        let mut input_stamps = BTreeMap::new();
        for path in &module.inputs {
            input_stamps.insert(path.clone(), FileStamp::of(path));
        }
        input_stamps
            .entry(module.entry.clone())
            .or_insert_with(|| FileStamp::of(&module.entry));
        self.entries.insert(
            target.key.clone(),
            CachedBundle {
                source_id,
                import_map,
                input_stamps,
                module: module.clone(),
            },
        );
        Ok(module)
    }
}

fn bundle_with_runtime(
    runtime: &tokio::runtime::Runtime,
    target: &ModuleEntry,
) -> Result<BundledModule> {
    let mut imports = BTreeMap::new();
    let mut roots = Vec::new();
    let mut inputs = BTreeSet::new();
    let (canon_root, canon_entry) = resolve_entry_under_root(&target.root, &target.entry)?;
    roots.push(canon_root.clone());
    let entry_id = canon_entry.display().to_string();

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
        BundleInput::Id(&entry_id),
        BundleFormat::Esm,
        Some(canon_root.as_path()),
        &mut Vec::new(),
        &mut warnings,
    )
    .with_context(|| target.label.clone())?;
    let inputs = files.inputs.lock().unwrap().clone();
    Ok(BundledModule {
        entry: canon_entry,
        code,
        inputs,
    })
}

#[derive(Debug)]
struct Files {
    roots: Vec<PathBuf>,
    imports: BTreeMap<String, PathBuf>,
    inputs: Mutex<BTreeSet<PathBuf>>,
}

impl Files {
    fn read_disk(&self, path: &Path) -> Result<Vec<u8>> {
        let path = notist::resources::normalize(path);
        let root = self
            .roots
            .iter()
            .find(|root| path.starts_with(root))
            .with_context(|| format!("outside module root: {}", path.display()))?;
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
    Id(&'a str),
    VirtualEntry {
        code: String,
        entries: BTreeMap<String, PathBuf>,
    },
}

#[derive(Debug)]
struct Offline {
    files: Arc<Files>,
    workers: Arc<Mutex<BTreeMap<String, String>>>,
    warnings: Arc<Mutex<Vec<String>>>,
    format: BundleFormat,
    virtual_entry_code: Option<String>,
    virtual_entries: BTreeMap<String, PathBuf>,
}

const PELE: &str = "https://cdn.jsdelivr.net/npm/pele@1.9.0/dist/pele.js";
const BUILTIN: &str = "\0notist:pele.js";
const VIRTUAL_ENTRY: &str = "\0notist:components-entry.js";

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
            include_str!("bundler_assets/pele-1.9.0.js").to_owned()
        } else {
            let path = Path::new(args.id);
            let mut code = String::from_utf8(self.files.read_disk(path)?)?;
            if code.contains("import.meta") {
                for (range, file) in asset_urls(&code).into_iter().rev() {
                    let file = notist::resources::normalize(&path.parent().unwrap().join(file));
                    let url = match file.extension().and_then(|s| s.to_str()) {
                        Some("js" | "mjs" | "cjs") => {
                            let key = format!(
                                "notist-worker-{:x}",
                                Sha256::digest(file.as_os_str().as_encoded_bytes())
                            );
                            self.workers
                                .lock()
                                .unwrap()
                                .insert(key.clone(), file.display().to_string());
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
                                STANDARD.encode(self.files.read_disk(&file)?)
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
    cwd: Option<&Path>,
    stack: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> Result<String> {
    let (input_spec, display_name, stack_entry, virtual_entry_code, virtual_entries) = match input {
        BundleInput::Id(entry_id) => {
            let normalized = notist::resources::normalize(Path::new(entry_id))
                .display()
                .to_string();
            ensure!(
                !stack.contains(&normalized),
                "circular Worker URL: {normalized}"
            );
            (
                normalized.clone(),
                normalized.clone(),
                Some(normalized),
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
    // For IIFE bundles, inject the file:// module Worker shim via Rolldown's `intro`
    // so `class Worker` stays scoped inside the IIFE wrapper instead of polluting global scope.
    let intro = (stack.is_empty() && format == BundleFormat::Iife)
        .then(|| AddonOutputOption::String(Some(include_str!("bundler_assets/file-worker.js").to_owned())));
    // Keep the original path so RootedDir can reject symlinks before reading.
    let options = BundlerOptions {
        resolve: Some(rolldown::ResolveOptions {
            symlinks: Some(false),
            ..Default::default()
        }),
        cwd: cwd.map(Path::to_path_buf),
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
            concat!("/*! Pele 1.9.0\n", include_str!("bundler_assets/pele-LICENSE"), "*/\n"),
        );
    }
    if stack.is_empty() && format == BundleFormat::Esm && code.contains("Worker") {
        code.insert_str(0, include_str!("bundler_assets/file-worker.js"));
    }
    let pushed = stack_entry.is_some();
    if let Some(entry) = stack_entry {
        stack.push(entry);
    }
    // Re-enter Rolldown only once the parent bundle has completed tree shaking.
    // Module workers always stay ESM regardless of the host script format.
    for (key, worker_id) in std::mem::take(&mut *workers.lock().unwrap()) {
        if code.contains(&key) {
            let worker = bundle_target(
                runtime,
                files.clone(),
                BundleInput::Id(&worker_id),
                BundleFormat::Esm,
                cwd,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_bundle_resolves_relative_imports_assets_and_reuses_cache() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("components")).unwrap();
        std::fs::write(
            root.join("components/shared.js"),
            "export const TAG = 'DISK_SHARED';\n",
        )
        .unwrap();
        std::fs::write(root.join("components/data.wasm"), b"\0asm\x01\0\0\0").unwrap();
        let entry_path = root.join("components/entry.js");
        std::fs::write(
            &entry_path,
            "import { TAG } from './shared.js';\nexport default () => [TAG, new URL('./data.wasm', import.meta.url).href];\n",
        )
        .unwrap();

        let entry = ModuleEntry::disk(root.to_path_buf(), entry_path, "disk component");
        let mut bundler = ModuleBundler::new().unwrap();
        let first = bundler.bundle(&entry).unwrap();
        let second = bundler.bundle(&entry).unwrap();
        assert_eq!(first.code, second.code);
        assert!(first.code.contains("DISK_SHARED"));
        assert!(
            first
                .code
                .contains("data:application/wasm;base64,AGFzbQEAAAA=")
        );
        assert!(
            !first.code.contains("class Worker extends"),
            "non-worker modules should omit file-worker wrapper"
        );
    }
}
