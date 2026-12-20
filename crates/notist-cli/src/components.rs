//! Shared, offline Web Component bundling for HTML and slides.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use oxc::{
    allocator::Allocator,
    ast::ast::{Argument, Expression, NewExpression},
    ast_visit::{Visit, walk},
    parser::Parser,
    span::SourceType,
};
use rolldown::{Bundler, BundlerOptions, CodeSplittingMode, plugin::*};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};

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
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        Ok(Self {
            runtime,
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
        let component = build_with_runtime(&self.runtime, root, entry.clone(), tag.clone(), output, module, name)?;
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

fn build_with_runtime(
    runtime: &tokio::runtime::Runtime,
    root: PathBuf,
    entry: PathBuf,
    tag: String,
    output: PathBuf,
    module: &str,
    name: &str,
) -> Result<Component> {
    let mut imports = BTreeMap::new();
    let mut roots = vec![root.canonicalize()?];
    let mut inputs = BTreeSet::new();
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
    let files = Arc::new(Files {
        roots,
        imports,
        inputs: Mutex::new(inputs),
    });
    let code = bundle(runtime, files.clone(), &entry, &mut Vec::new())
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
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    Ok(Some(build_with_runtime(
        &runtime, root, entry, tag, output, module, name,
    )?))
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
#[derive(Debug)]
struct Offline {
    files: Arc<Files>,
    workers: Arc<Mutex<BTreeMap<String, PathBuf>>>,
}
const PELE: &str = "https://cdn.jsdelivr.net/npm/pele@1.9.0/dist/pele.js";
const BUILTIN: &str = "\0notist:pele.js";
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
            if matches!(&node.callee,Expression::Identifier(id) if id.name=="URL")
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

fn bundle(
    runtime: &tokio::runtime::Runtime,
    files: Arc<Files>,
    entry: &Path,
    stack: &mut Vec<PathBuf>,
) -> Result<String> {
    let entry = notist::resources::normalize(entry);
    ensure!(
        !stack.contains(&entry),
        "circular Worker URL: {}",
        entry.display()
    );
    let workers = Arc::new(Mutex::default());
    let plugin = Pluginable::new_shared(Offline {
        files: files.clone(),
        workers: workers.clone(),
    });
    // Keep the original path so RootedDir can reject symlinks before reading.
    let options = BundlerOptions {
        resolve: Some(rolldown::ResolveOptions {
            symlinks: Some(false),
            ..Default::default()
        }),
        cwd: Some(files.roots[0].clone()),
        input: Some(vec![entry.display().to_string().into()]),
        code_splitting: Some(CodeSplittingMode::Bool(false)),
        ..Default::default()
    };
    let result = runtime.block_on(async {
        let mut bundler = Bundler::with_plugins(options, vec![plugin.clone()])?;
        bundler.generate().await
    })?;
    let [rolldown_common::Output::Chunk(chunk)] = result.assets.as_slice() else {
        bail!("expected a single ES module for {}", entry.display())
    };
    for warning in result.warnings {
        eprintln!("{warning}")
    }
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
    if stack.is_empty() {
        code.insert_str(0, include_str!("web/file-worker.js"));
    }
    stack.push(entry);
    // Re-enter Rolldown only once the parent bundle has completed tree shaking.
    for (key, path) in std::mem::take(&mut *workers.lock().unwrap()) {
        if code.contains(&key) {
            let worker = bundle(runtime, files.clone(), &path, stack)?;
            let url = format!(
                "data:text/javascript,{}",
                percent_encoding::utf8_percent_encode(&worker, percent_encoding::NON_ALPHANUMERIC)
            );
            code = code.replace(&key, &url);
        }
    }
    stack.pop();
    Ok(code)
}
