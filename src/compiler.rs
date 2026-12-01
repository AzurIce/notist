//! Orchestrated Notist compiler built on `notist-core`, `Resources`, and `Executor`.
//!
//! ```text
//! Resources / SourceGraph ──► Compiler ──► SourceSet ──► Analyzed ──► Evaluated (path → Block)
//!                                │
//!                                └──► WorkspaceAnalysis (IDE / LSP)
//! ```
//!
//! The compiler stops at evaluated Content trees (`Block`) and typed runtime
//! values (`Value`); HTML rendering, templates, Sass, Web Components, and site
//! publication live in downstream crates (`notist-html`, `notist-ssg`, `notist-cli`).

use crate::{
    Executor, Resources,
    resources::{ResourceError, ResourceKind, normalize},
};
use notist_core::{
    Block, CheckedDocument, CheckedProject, DataHost, Decl, JsonValue, Module, ProjectDiagnostic,
    ReplacementSpec, Span, Value, ide::WorkspaceAnalysis, parse_document, parse_file,
    resolve_import_path,
};
#[cfg(not(target_arch = "wasm32"))]
use notist_core::{BlockPiece, Expr, ExprKind, InlinePiece};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    fmt,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

/// Structured diagnostic produced by [`Compiler`] or [`SourceGraph`], carrying
/// the normalized virtual module path, optional backing filesystem/resource
/// path, source text, exact byte span, phase, and human-readable message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledDiagnostic {
    pub module: String,
    pub path: Option<PathBuf>,
    pub source: Arc<str>,
    pub span: Span,
    pub is_parse: bool,
    pub message: String,
}

impl fmt::Display for CompiledDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}..{}: {}",
            self.module, self.span.start, self.span.end, self.message
        )
    }
}

#[derive(Debug, Clone)]
pub enum CompilerError {
    Diagnostics(Vec<CompiledDiagnostic>),
    Message(String),
}

impl CompilerError {
    pub fn new(message: impl Into<String>) -> Self {
        Self::Message(message.into())
    }

    pub fn diagnostics(&self) -> &[CompiledDiagnostic] {
        match self {
            Self::Diagnostics(diags) => diags,
            Self::Message(_) => &[],
        }
    }
}

impl fmt::Display for CompilerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Diagnostics(diags) => {
                for (i, d) in diags.iter().enumerate() {
                    if i > 0 {
                        f.write_str("\n")?;
                    }
                    write!(f, "{d}")?;
                }
                Ok(())
            }
            Self::Message(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for CompilerError {}

impl From<ResourceError> for CompilerError {
    fn from(error: ResourceError) -> Self {
        Self::new(error.to_string())
    }
}

/// A single source file loaded into a [`SourceGraph`].
#[derive(Debug, Clone)]
pub struct LoadedSource {
    pub virtual_path: String,
    pub path: PathBuf,
    pub source: Arc<str>,
}

/// Self-contained, transitively discovered set of `.not` modules and documents
/// sharing a single virtual root (`vroot`).
///
/// Used as the single source-loading and checking foundation across:
/// - CLI single-file / directory commands (`load_from_path`)
/// - LSP workspace snapshots with unsaved overlays (`load_with_overlays`)
/// - SSG shared-module discovery (`load_shared_modules`)
#[derive(Debug, Clone)]
pub struct SourceGraph {
    vroot: PathBuf,
    entry: Option<String>,
    files: Vec<LoadedSource>,
}

impl SourceGraph {
    /// Construct a `SourceGraph` directly from explicit in-memory sources.
    pub fn from_sources(vroot: PathBuf, entry: Option<String>, files: Vec<LoadedSource>) -> Self {
        Self {
            vroot,
            entry,
            files,
        }
    }

    /// Load an entry `.not`/`.md` file or directory from disk, seed any extra
    /// required module paths (e.g. `[[extensions]]` replacement modules), and
    /// transitively follow all `#import` / `import` edges.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn load_from_path(entry: &Path, extra_seeds: &[PathBuf]) -> Result<Self, CompilerError> {
        let abs = std::fs::canonicalize(entry).unwrap_or_else(|_| {
            if entry.is_absolute() {
                entry.to_path_buf()
            } else {
                std::env::current_dir()
                    .map(|cwd| normalize(&cwd.join(entry)))
                    .unwrap_or_else(|_| entry.to_path_buf())
            }
        });

        let mut raw_files: Vec<(PathBuf, Arc<str>)> = Vec::new();
        let mut visited: HashSet<PathBuf> = HashSet::new();
        let mut queue: VecDeque<PathBuf> = VecDeque::new();

        if abs.is_dir() {
            fn walk_dir(dir: &Path, out: &mut Vec<PathBuf>) {
                let Ok(entries) = std::fs::read_dir(dir) else {
                    return;
                };
                let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
                paths.sort();
                for p in paths {
                    if p.file_name()
                        .is_some_and(|n| n.to_string_lossy().starts_with('.'))
                    {
                        continue;
                    }
                    if p.is_dir() {
                        walk_dir(&p, out);
                    } else if p
                        .extension()
                        .is_some_and(|e| e == "not" || e == "md" || e == "markdown")
                    {
                        out.push(p);
                    }
                }
            }
            let mut discovered = Vec::new();
            walk_dir(&abs, &mut discovered);
            for fs_path in discovered {
                let norm = normalize(&fs_path);
                if let Ok(src) = std::fs::read_to_string(&norm)
                    && visited.insert(norm.clone())
                {
                    queue.push_back(norm.clone());
                    raw_files.push((norm, Arc::from(src)));
                }
            }
        } else {
            let norm = normalize(&abs);
            let src = std::fs::read_to_string(&norm)
                .map_err(|err| CompilerError::new(format!("{}: {err}", norm.display())))?;
            visited.insert(norm.clone());
            queue.push_back(norm.clone());
            raw_files.push((norm, Arc::from(src)));
        }

        for seed in extra_seeds {
            let norm = canonical_or_norm(seed);
            if visited.insert(norm.clone()) {
                let src = std::fs::read_to_string(&norm)
                    .map_err(|err| CompilerError::new(format!("{}: {err}", norm.display())))?;
                queue.push_back(norm.clone());
                raw_files.push((norm, Arc::from(src)));
            }
        }

        while let Some(fs_path) = queue.pop_front() {
            let Some(src) = raw_files
                .iter()
                .find(|(p, _)| p == &fs_path)
                .map(|(_, s)| Arc::clone(s))
            else {
                continue;
            };
            let hint = fs_path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let parsed = parse_file(&hint, &src);
            let parent = fs_path.parent().unwrap_or(Path::new("."));
            for decl in &parsed.program.root.declarations {
                if let Decl::Import(import) = decl {
                    let target_fs = normalize(&parent.join(&import.path));
                    if visited.insert(target_fs.clone())
                        && let Ok(target_src) = std::fs::read_to_string(&target_fs)
                    {
                        queue.push_back(target_fs.clone());
                        raw_files.push((target_fs, Arc::from(target_src)));
                    }
                }
            }
        }

        let all_paths: Vec<PathBuf> = raw_files.iter().map(|(p, _)| p.clone()).collect();
        let vroot = common_root_dir(&all_paths);
        let files: Vec<LoadedSource> = raw_files
            .into_iter()
            .map(|(path, source)| LoadedSource {
                virtual_path: to_virtual_path(&vroot, &path),
                path,
                source,
            })
            .collect();
        let entry = files.first().map(|f| f.virtual_path.clone());

        Ok(Self {
            vroot,
            entry,
            files,
        })
    }

    /// Load an error-tolerant graph seeded with unsaved in-memory overlays
    /// (which take precedence over disk), transitively following `#import` /
    /// `import` edges and optionally relative Markdown document links.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn load_with_overlays(
        workspace_root: Option<&Path>,
        overlays: &[(PathBuf, String)],
        extra_virtual: &[(String, String)],
        follow_doc_links: bool,
    ) -> Self {
        let mut fs_paths: Vec<PathBuf> = overlays.iter().map(|(p, _)| p.clone()).collect();
        if let Some(root) = workspace_root {
            fs_paths.push(root.to_path_buf());
        }
        let vroot = common_root_dir(&fs_paths);

        let mut by_rel: BTreeMap<String, LoadedSource> = BTreeMap::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        let mut visited: HashSet<String> = HashSet::new();

        for (fs_path, source) in overlays {
            let rel = to_virtual_path(&vroot, fs_path);
            if rel.is_empty() {
                continue;
            }
            visited.insert(rel.clone());
            queue.push_back(rel.clone());
            by_rel.insert(
                rel.clone(),
                LoadedSource {
                    virtual_path: rel,
                    path: fs_path.clone(),
                    source: Arc::from(source.as_str()),
                },
            );
        }

        for (rel, source) in extra_virtual {
            if rel.is_empty() || !visited.insert(rel.clone()) {
                continue;
            }
            queue.push_back(rel.clone());
            by_rel.insert(
                rel.clone(),
                LoadedSource {
                    virtual_path: rel.clone(),
                    path: vroot.join(rel),
                    source: Arc::from(source.as_str()),
                },
            );
        }

        while let Some(rel) = queue.pop_front() {
            let Some(source) = by_rel.get(&rel).map(|f| Arc::clone(&f.source)) else {
                continue;
            };
            let parsed = parse_file(&rel, &source);
            let mut refs: Vec<String> = Vec::new();
            for decl in &parsed.program.root.declarations {
                match decl {
                    Decl::Import(import) => refs.push(import.path.clone()),
                    Decl::Function(func) if follow_doc_links && !rel.ends_with(".not") => {
                        if let Some(body) = &func.body {
                            collect_link_paths(body, &mut refs);
                        }
                    }
                    _ => {}
                }
            }
            for target_raw in refs {
                let Ok(target_rel) = resolve_import_path(&rel, &target_raw) else {
                    continue;
                };
                if !visited.insert(target_rel.clone()) {
                    continue;
                }
                let target_fs = vroot.join(&target_rel);
                let Ok(text) = std::fs::read_to_string(&target_fs) else {
                    continue;
                };
                queue.push_back(target_rel.clone());
                by_rel.insert(
                    target_rel.clone(),
                    LoadedSource {
                        virtual_path: target_rel,
                        path: target_fs,
                        source: Arc::from(text),
                    },
                );
            }
        }

        Self {
            vroot,
            entry: None,
            files: by_rel.into_values().collect(),
        }
    }

    /// Discover and load all shared `.not` modules reachable from `import_seeds`
    /// (pairs of `(document_path, document_source)`) and `required_seeds`
    /// through an abstract [`Resources`] backend.
    ///
    /// Missing `required_seeds` return `Err(CompilerError::Message(..))`, while
    /// missing document imports are deferred so the document checker reports
    /// them with exact spans.
    pub fn load_shared_modules<R: Resources + ?Sized>(
        resources: &R,
        base_paths: &[PathBuf],
        import_seeds: &[(&Path, &str)],
        required_seeds: &[PathBuf],
    ) -> Result<Self, CompilerError> {
        let mut all_paths: Vec<PathBuf> = Vec::with_capacity(1 + base_paths.len());
        all_paths.push(resources.root().to_path_buf());
        all_paths.extend(base_paths.iter().cloned());

        let mut raw_modules: Vec<(PathBuf, Arc<str>)> = Vec::new();
        let mut visited: HashSet<PathBuf> = HashSet::new();
        let mut queue: VecDeque<PathBuf> = VecDeque::new();
        let mut required_set: HashSet<PathBuf> = HashSet::new();

        for mod_path in required_seeds {
            let target_fs = normalize(&resources.resolve(mod_path));
            required_set.insert(target_fs.clone());
            if visited.insert(target_fs.clone()) {
                queue.push_back(target_fs);
            }
        }

        for &(doc_path, text) in import_seeds {
            let import_paths = scan_import_paths(text);
            if import_paths.is_empty() {
                continue;
            }
            let parent = doc_path.parent().unwrap_or(resources.root());
            for import_path in import_paths {
                let target_fs = normalize(&parent.join(&import_path));
                if visited.insert(target_fs.clone()) {
                    queue.push_back(target_fs);
                }
            }
        }

        while let Some(target_fs) = queue.pop_front() {
            let bytes = match resources.read(&target_fs) {
                Ok(bytes) => bytes,
                Err(err) => {
                    if required_set.contains(&target_fs) {
                        return Err(CompilerError::new(format!(
                            "cannot read replacement module `{}`: {err}",
                            target_fs.display()
                        )));
                    }
                    continue;
                }
            };
            let text = match String::from_utf8(bytes) {
                Ok(text) => text,
                Err(err) => {
                    if required_set.contains(&target_fs) {
                        return Err(CompilerError::new(format!(
                            "replacement module `{}` is not valid UTF-8: {err}",
                            target_fs.display()
                        )));
                    }
                    continue;
                }
            };
            all_paths.push(target_fs.clone());
            let source_arc: Arc<str> = Arc::from(text);
            let parsed = notist_core::parse(&source_arc);
            let parent = target_fs.parent().unwrap_or(resources.root());
            for decl in &parsed.program.root.declarations {
                if let Decl::Import(import) = decl {
                    let next_fs = normalize(&parent.join(&import.path));
                    if visited.insert(next_fs.clone()) {
                        queue.push_back(next_fs);
                    }
                }
            }
            raw_modules.push((target_fs, source_arc));
        }

        let vroot = common_root_dir(&all_paths);
        let files = raw_modules
            .into_iter()
            .map(|(path, source)| LoadedSource {
                virtual_path: to_virtual_path(&vroot, &path),
                path,
                source,
            })
            .collect();

        Ok(Self {
            vroot,
            entry: None,
            files,
        })
    }

    pub fn vroot(&self) -> &Path {
        &self.vroot
    }

    pub fn entry(&self) -> Option<&str> {
        self.entry.as_deref()
    }

    pub fn files(&self) -> &[LoadedSource] {
        &self.files
    }

    pub fn file(&self, virtual_path: &str) -> Option<&LoadedSource> {
        self.files.iter().find(|f| f.virtual_path == virtual_path)
    }

    /// Single-pass parse and static check of every file in this graph.
    ///
    /// Returns a checked [`CheckedProject`] or structured [`CompilerError::Diagnostics`]
    /// without re-running analysis.
    pub fn check(&self) -> Result<CheckedProject, CompilerError> {
        let mut diagnostics = Vec::new();
        let mut parsed_modules: Vec<(&str, Module)> = Vec::with_capacity(self.files.len());
        let mut meta_by_rel: HashMap<&str, (&Path, &Arc<str>)> =
            HashMap::with_capacity(self.files.len());

        for file in &self.files {
            meta_by_rel.insert(file.virtual_path.as_str(), (file.path.as_path(), &file.source));
            let parsed = parse_file(&file.virtual_path, &file.source);
            for diag in parsed.diagnostics {
                diagnostics.push(CompiledDiagnostic {
                    module: file.virtual_path.clone(),
                    path: Some(file.path.clone()),
                    source: Arc::clone(&file.source),
                    span: diag.span,
                    is_parse: true,
                    message: diag.message,
                });
            }
            parsed_modules.push((file.virtual_path.as_str(), parsed.program.root));
        }

        let module_refs: Vec<(&str, &Module)> = parsed_modules
            .iter()
            .map(|(rel, module)| (*rel, module))
            .collect();

        match notist_core::check_parsed_modules(&module_refs) {
            Ok(project) if diagnostics.is_empty() => Ok(project),
            Ok(_) => Err(CompilerError::Diagnostics(diagnostics)),
            Err(type_diags) => {
                for diag in type_diags {
                    let (path, source) = meta_by_rel
                        .get(diag.module.as_str())
                        .map(|&(p, s)| (Some(p.to_path_buf()), Arc::clone(s)))
                        .unwrap_or_else(|| (None, Arc::from("")));
                    diagnostics.push(from_project_diagnostic(diag, path, source));
                }
                Err(CompilerError::Diagnostics(diagnostics))
            }
        }
    }

    /// Run error-tolerant IDE / LSP semantic analysis over every file in this graph.
    pub fn analyze_ide(&self) -> WorkspaceAnalysis {
        let pairs: Vec<(&str, &str)> = self
            .files
            .iter()
            .map(|f| (f.virtual_path.as_str(), f.source.as_ref()))
            .collect();
        WorkspaceAnalysis::analyze(&pairs)
    }

    /// Construct a filesystem [`DataHost`] rooted at this graph's `vroot` that
    /// rejects symlinks and non-regular files.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn data_host(&self) -> FsDataHost {
        FsDataHost::new(self.vroot.clone())
    }
}

/// Orchestrated Notist compiler holding a read-only `Resources` view, a shared
/// `Executor` worker pool, and a statically checked shared `.not` module graph.
#[derive(Clone)]
pub struct Compiler {
    resources: Arc<dyn Resources + Send + Sync>,
    executor: Arc<Executor>,
    project: Arc<CheckedProject>,
}

impl fmt::Debug for Compiler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Compiler")
            .field("root", &self.resources.root())
            .field("jobs", &self.executor.jobs())
            .finish()
    }
}

impl Compiler {
    /// Discover and statically check every `.not` module reachable under
    /// `resources`.
    pub fn new(
        resources: Arc<dyn Resources + Send + Sync>,
        executor: Arc<Executor>,
    ) -> Result<Self, CompilerError> {
        let project = check_shared_project(resources.as_ref())?;
        Ok(Self {
            resources,
            executor,
            project: Arc::new(project),
        })
    }

    /// Convenience constructor rooted at a filesystem directory.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn from_dir(
        root: impl Into<PathBuf>,
        executor: Arc<Executor>,
    ) -> Result<Self, CompilerError> {
        let resources = Arc::new(crate::FsResources::new(root.into()));
        Self::new(resources, executor)
    }

    pub fn resources(&self) -> &Arc<dyn Resources + Send + Sync> {
        &self.resources
    }

    pub fn executor(&self) -> &Arc<Executor> {
        &self.executor
    }

    pub fn project(&self) -> &Arc<CheckedProject> {
        &self.project
    }

    /// Derive a new `Compiler` sharing the same checked module ASTs while
    /// rebinding declarations according to `specs`.
    pub fn with_replacements(&self, specs: &[ReplacementSpec]) -> Result<Self, CompilerError> {
        if specs.is_empty() {
            return Ok(self.clone());
        }
        let project = self.project.with_replacements(specs).map_err(|errs| {
            CompilerError::new(
                errs.iter()
                    .map(notist_core::format_replacement_error)
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        })?;
        Ok(Self {
            resources: Arc::clone(&self.resources),
            executor: Arc::clone(&self.executor),
            project: Arc::new(project),
        })
    }

    /// Match relative resource paths against a glob pattern, sorted and
    /// deduplicated.
    pub fn glob(&self, pattern: &str) -> Result<Vec<String>, CompilerError> {
        glob_resources(self.resources.as_ref(), pattern)
    }

    /// Read a UTF-8 text resource relative to the compiler's root.
    pub fn read_text(&self, path: &str) -> Result<String, CompilerError> {
        let target = self.resources.root().join(path);
        self.resources.source(&target).map_err(CompilerError::from)
    }

    /// Invoke a `.not` function entry with explicit runtime arguments against
    /// this compiler's [`Resources`] data host.
    pub fn call(
        &self,
        module: &str,
        entry: &str,
        args: &[Value],
    ) -> Result<Value, CompilerError> {
        let host = ResourcesDataHost::new(Arc::clone(&self.resources));
        self.project
            .call_with_host(module, entry, args, &host)
            .map_err(|err| CompilerError::new(format!("{module}::{entry}: {err:?}")))
    }

    /// Run error-tolerant IDE / LSP analysis over every `.not` module under
    /// `resources` plus any additional document paths in `sources`.
    pub fn analyze_ide(&self, sources: &SourceSet) -> Result<WorkspaceAnalysis, CompilerError> {
        let mut loaded = collect_not_sources(self.resources.as_ref())?;
        for doc in &sources.docs {
            if !loaded.iter().any(|(rel, _)| rel == doc) {
                let target = self.resources.root().join(doc);
                let source = self.resources.source(&target)?;
                loaded.push((doc.clone(), source));
            }
        }
        let pairs: Vec<(&str, &str)> = loaded
            .iter()
            .map(|(rel, src)| (rel.as_str(), src.as_str()))
            .collect();
        Ok(WorkspaceAnalysis::analyze(&pairs))
    }

    /// Create an empty immutable [`SourceSet`].
    pub fn sources(&self) -> SourceSet {
        SourceSet::default()
    }

    /// Parse and statically check all documents in `sources` in parallel using
    /// the shared `Executor`.
    pub fn analyze(&self, sources: &SourceSet) -> Result<Analyzed, CompilerError> {
        let docs = &sources.docs;
        if docs.is_empty() {
            return Ok(Analyzed {
                resources: Arc::clone(&self.resources),
                executor: Arc::clone(&self.executor),
                project: Arc::clone(&self.project),
                pages: Vec::new(),
            });
        }

        let resources = &self.resources;
        let project = &self.project;
        let results: Vec<Result<(String, CheckedDocument), CompilerError>> = self
            .executor
            .map_chunks(docs, 1, |_, chunk| {
                let path = &chunk[0];
                let target = resources.root().join(path);
                let source: Arc<str> = resources
                    .source(&target)
                    .map(Arc::from)
                    .map_err(|err| CompilerError::new(format!("{path}: {err}")))?;
                let parsed = parse_document(&source);
                if !parsed.diagnostics.is_empty() {
                    let diags = parsed
                        .diagnostics
                        .into_iter()
                        .map(|diag| CompiledDiagnostic {
                            module: path.clone(),
                            path: Some(target.clone()),
                            source: Arc::clone(&source),
                            span: diag.span,
                            is_parse: true,
                            message: diag.message,
                        })
                        .collect();
                    return Err(CompilerError::Diagnostics(diags));
                }
                let checked = project
                    .check_standalone_document(path, &parsed.program.root)
                    .map_err(|errs| {
                        let diags = errs
                            .into_iter()
                            .map(|diag| {
                                let (p, src) = if diag.module == *path {
                                    (Some(target.clone()), Arc::clone(&source))
                                } else {
                                    (Some(resources.root().join(&diag.module)), Arc::from(""))
                                };
                                from_project_diagnostic(diag, p, src)
                            })
                            .collect();
                        CompilerError::Diagnostics(diags)
                    })?;
                Ok((path.clone(), checked))
            });

        let mut pages = Vec::with_capacity(results.len());
        let mut all_diags = Vec::new();
        let mut messages = Vec::new();
        for res in results {
            match res {
                Ok(page) => pages.push(page),
                Err(CompilerError::Diagnostics(diags)) => all_diags.extend(diags),
                Err(CompilerError::Message(msg)) => messages.push(msg),
            }
        }
        if !all_diags.is_empty() && messages.is_empty() {
            return Err(CompilerError::Diagnostics(all_diags));
        }
        if !all_diags.is_empty() || !messages.is_empty() {
            for d in all_diags {
                messages.push(d.to_string());
            }
            return Err(CompilerError::new(messages.join("\n")));
        }

        Ok(Analyzed {
            resources: Arc::clone(&self.resources),
            executor: Arc::clone(&self.executor),
            project: Arc::clone(&self.project),
            pages,
        })
    }
}

/// Immutable set of document paths selected for analysis.
#[derive(Debug, Clone, Default)]
pub struct SourceSet {
    docs: Vec<String>,
}

impl SourceSet {
    pub fn docs(&self) -> &[String] {
        &self.docs
    }

    pub fn add(&self, path: impl Into<String>) -> Self {
        let path = path.into();
        let mut docs = self.docs.clone();
        if !docs.iter().any(|existing| existing == &path) {
            docs.push(path);
        }
        Self { docs }
    }

    pub fn add_all<I, S>(&self, paths: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut docs = self.docs.clone();
        for path in paths {
            let path = path.into();
            if !docs.iter().any(|existing| existing == &path) {
                docs.push(path);
            }
        }
        Self { docs }
    }
}

/// Statically checked documents paired with their shared `CheckedProject`.
pub struct Analyzed {
    resources: Arc<dyn Resources + Send + Sync>,
    executor: Arc<Executor>,
    project: Arc<CheckedProject>,
    pages: Vec<(String, CheckedDocument)>,
}

impl Analyzed {
    pub fn documents(&self) -> Vec<String> {
        self.pages.iter().map(|(path, _)| path.clone()).collect()
    }

    pub fn project(&self) -> &Arc<CheckedProject> {
        &self.project
    }

    /// Evaluate every analyzed document's `__doc__` entry in parallel using the
    /// shared `Executor`.
    pub fn eval(&self) -> Result<Evaluated, CompilerError> {
        if self.pages.is_empty() {
            return Ok(Evaluated {
                pages: BTreeMap::new(),
            });
        }

        let host = ResourcesDataHost::new(Arc::clone(&self.resources));
        let project = &self.project;
        let results: Vec<Result<(String, Block), String>> = self
            .executor
            .map_chunks(&self.pages, 1, |_, chunk| {
                let (path, checked) = &chunk[0];
                let block = project
                    .eval_checked_document(checked, &host)
                    .map_err(|err| format!("{path}: {err:?}"))?;
                Ok((path.clone(), block))
            });

        let mut pages = BTreeMap::new();
        let mut errors = Vec::new();
        for res in results {
            match res {
                Ok((path, block)) => {
                    pages.insert(path, block);
                }
                Err(err) => errors.push(err),
            }
        }
        if !errors.is_empty() {
            return Err(CompilerError::new(errors.join("\n")));
        }

        Ok(Evaluated { pages })
    }
}

/// Read-only evaluated document content trees keyed by normalized document path.
#[derive(Debug, Clone)]
pub struct Evaluated {
    pages: BTreeMap<String, Block>,
}

impl Evaluated {
    pub fn pages(&self) -> &BTreeMap<String, Block> {
        &self.pages
    }

    pub fn page(&self, path: &str) -> Option<&Block> {
        self.pages.get(path)
    }
}

/// Read-only [`DataHost`] backed by a [`Resources`] implementation.
pub struct ResourcesDataHost {
    resources: Arc<dyn Resources + Send + Sync>,
}

impl ResourcesDataHost {
    pub fn new(resources: Arc<dyn Resources + Send + Sync>) -> Self {
        Self { resources }
    }

    fn resolve_target(&self, from_doc: &str, rel_path: &str) -> Result<PathBuf, String> {
        let resolved = resolve_import_path(from_doc, rel_path)
            .map_err(|err| notist_core::format_type_error(&err))?;
        Ok(self.resources.root().join(resolved))
    }
}

impl DataHost for ResourcesDataHost {
    fn read_json(&self, from_doc: &str, rel_path: &str) -> Result<JsonValue, String> {
        let target = self.resolve_target(from_doc, rel_path)?;
        let text = self
            .resources
            .source(&target)
            .map_err(|err| err.to_string())?;
        JsonValue::parse(&text)
    }

    fn read_text(&self, from_doc: &str, rel_path: &str) -> Result<String, String> {
        let target = self.resolve_target(from_doc, rel_path)?;
        self.resources
            .source(&target)
            .map_err(|err| err.to_string())
    }
}

/// Read-only filesystem [`DataHost`] rooted at a virtual root (`vroot`) that
/// rejects symlinks and non-regular files.
#[cfg(not(target_arch = "wasm32"))]
pub struct FsDataHost {
    vroot: PathBuf,
}

#[cfg(not(target_arch = "wasm32"))]
impl FsDataHost {
    pub fn new(vroot: PathBuf) -> Self {
        Self { vroot }
    }

    fn read_regular_text(&self, from_doc: &str, rel_path: &str, kind: &str) -> Result<String, String> {
        let target_fs = if rel_path.starts_with('/') {
            normalize(&self.vroot.join(rel_path.trim_start_matches('/')))
        } else {
            let doc_fs = self.vroot.join(from_doc);
            let parent = doc_fs.parent().unwrap_or(&self.vroot);
            normalize(&parent.join(rel_path))
        };
        let meta = std::fs::symlink_metadata(&target_fs)
            .map_err(|err| format!("failed to read {kind} `{rel_path}`: {err}"))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(format!(
                "{kind} `{rel_path}` must be a regular file (symlinks and directories are not allowed)"
            ));
        }
        std::fs::read_to_string(&target_fs)
            .map_err(|err| format!("failed to read {kind} `{rel_path}`: {err}"))
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl DataHost for FsDataHost {
    fn read_text(&self, from_doc: &str, rel_path: &str) -> Result<String, String> {
        self.read_regular_text(from_doc, rel_path, "text")
    }

    fn read_json(&self, from_doc: &str, rel_path: &str) -> Result<JsonValue, String> {
        let text = self.read_regular_text(from_doc, rel_path, "JSON")?;
        JsonValue::parse(&text).map_err(|err| format!("invalid JSON in `{rel_path}`: {err}"))
    }
}

/// Compute the deepest common ancestor directory of `paths` for virtualizing
/// relative imports across files.
pub fn common_root_dir(paths: &[PathBuf]) -> PathBuf {
    let mut iter = paths.iter().map(|p| {
        if p.extension().is_some() {
            p.parent().unwrap_or(p.as_path())
        } else {
            p.as_path()
        }
    });
    let Some(first) = iter.next() else {
        return PathBuf::from(".");
    };
    let mut prefix: Vec<Component<'_>> = first.components().collect();
    for path in iter {
        let comps: Vec<Component<'_>> = path.components().collect();
        let common = prefix
            .iter()
            .zip(&comps)
            .take_while(|(a, b)| a == b)
            .count();
        prefix.truncate(common);
    }
    if prefix.is_empty() {
        PathBuf::from("/")
    } else {
        prefix.into_iter().collect()
    }
}

/// Convert a normalized path under `vroot` into a POSIX-separated virtual module
/// path suitable for `notist-core`.
pub fn to_virtual_path(vroot: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(vroot).unwrap_or(path);
    let mut parts = Vec::new();
    for comp in rel.components() {
        if let Component::Normal(s) = comp {
            parts.push(s.to_string_lossy().into_owned());
        }
    }
    parts.join("/")
}

/// Fast lexical scan of `#import "..."` paths anywhere in a Markdown document
/// (skipping fenced code blocks) so shared `.not` modules can be discovered
/// before fanning out document parsing and evaluation.
pub fn scan_import_paths(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut fence: Option<(u8, usize)> = None;
    for line in source.lines() {
        let trimmed = line.trim_start();
        if let Some((fch, flen)) = fence {
            let count = trimmed.bytes().take_while(|&b| b == fch).count();
            if count >= flen && trimmed[count..].trim().is_empty() {
                fence = None;
            }
            continue;
        }
        let first = trimmed.as_bytes().first().copied();
        if matches!(first, Some(b'`' | b'~')) {
            let fch = first.unwrap();
            let count = trimmed.bytes().take_while(|&b| b == fch).count();
            if count >= 3 {
                fence = Some((fch, count));
                continue;
            }
        }
        if let Some(rest) = trimmed.strip_prefix("#import") {
            let rest = rest.trim_start();
            if let Some(after_quote) = rest.strip_prefix('"')
                && let Some(end_quote) = after_quote.find('"')
            {
                out.push(after_quote[..end_quote].to_owned());
            }
        }
    }
    out
}

#[cfg(not(target_arch = "wasm32"))]
fn canonical_or_norm(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| normalize(path))
}

fn from_project_diagnostic(
    diag: ProjectDiagnostic,
    path: Option<PathBuf>,
    source: Arc<str>,
) -> CompiledDiagnostic {
    let span = diag.span();
    let is_parse = diag.is_parse();
    let message = diag.message();
    CompiledDiagnostic {
        module: diag.module,
        path,
        source,
        span,
        is_parse,
        message,
    }
}

fn check_shared_project(resources: &dyn Resources) -> Result<CheckedProject, CompilerError> {
    let loaded = collect_not_sources(resources)?;
    let files = loaded
        .into_iter()
        .map(|(virtual_path, src)| LoadedSource {
            path: resources.root().join(&virtual_path),
            virtual_path,
            source: Arc::from(src),
        })
        .collect();
    SourceGraph::from_sources(resources.root().to_path_buf(), None, files).check()
}

fn should_skip_dir_name(name: &str) -> bool {
    name.starts_with('.') || name == "target"
}

fn relative_posix(root: &Path, path: &Path) -> String {
    to_virtual_path(root, path)
}

fn walk_resource_files(
    resources: &dyn Resources,
    dir: &Path,
    out: &mut BTreeSet<String>,
) -> Result<(), CompilerError> {
    let entries = match resources.entries_with_kind(dir) {
        Ok(entries) => entries,
        Err(ResourceError::NotFound(_)) => return Ok(()),
        Err(err) => return Err(CompilerError::from(err)),
    };
    for entry in entries {
        let Some(name) = entry.path.file_name().map(|n| n.to_string_lossy()) else {
            continue;
        };
        if should_skip_dir_name(&name) {
            continue;
        }
        let kind = match entry.kind_hint {
            Some(kind) => Some(kind),
            None => resources.kind(&entry.path).ok().flatten(),
        };
        match kind {
            Some(ResourceKind::Directory) => walk_resource_files(resources, &entry.path, out)?,
            Some(ResourceKind::File) => {
                out.insert(relative_posix(resources.root(), &entry.path));
            }
            None => {}
        }
    }
    Ok(())
}

fn collect_not_sources(resources: &dyn Resources) -> Result<Vec<(String, String)>, CompilerError> {
    let mut files = BTreeSet::new();
    walk_resource_files(resources, resources.root(), &mut files)?;
    let mut out = Vec::new();
    for relative in files {
        if relative.ends_with(".not") {
            let target = resources.root().join(&relative);
            let source = resources.source(&target)?;
            out.push((relative, source));
        }
    }
    Ok(out)
}

fn glob_resources(resources: &dyn Resources, pattern: &str) -> Result<Vec<String>, CompilerError> {
    let matcher = globset::GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .and_then(|glob| {
            let mut set = globset::GlobSetBuilder::new();
            set.add(glob);
            set.build()
        })
        .map_err(|err| CompilerError::new(format!("invalid glob `{pattern}`: {err}")))?;

    let mut files = BTreeSet::new();
    walk_resource_files(resources, resources.root(), &mut files)?;
    Ok(files
        .into_iter()
        .filter(|rel| matcher.is_match(rel))
        .collect())
}

#[cfg(not(target_arch = "wasm32"))]
fn collect_link_paths(expr: &Expr, out: &mut Vec<String>) {
    match &expr.kind {
        ExprKind::BlockLiteral(blocks) => {
            for b in blocks {
                collect_block_link_paths(b, out);
            }
        }
        ExprKind::AttachAttrs(_, inner) => collect_link_paths(inner, out),
        _ => {}
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn collect_block_link_paths(block: &BlockPiece, out: &mut Vec<String>) {
    match block {
        BlockPiece::Paragraph { inlines, .. } | BlockPiece::Heading { title: inlines, .. } => {
            for inl in inlines {
                collect_inline_link_paths(inl, out);
            }
        }
        BlockPiece::List { items, .. } => {
            for item in items {
                for b in item {
                    collect_block_link_paths(b, out);
                }
            }
        }
        BlockPiece::Quote { body, .. } => {
            for b in body {
                collect_block_link_paths(b, out);
            }
        }
        BlockPiece::Table { headers, rows, .. } => {
            for cell in headers {
                for inl in cell {
                    collect_inline_link_paths(inl, out);
                }
            }
            for row in rows {
                for cell in row {
                    for inl in cell {
                        collect_inline_link_paths(inl, out);
                    }
                }
            }
        }
        BlockPiece::Attr { .. }
        | BlockPiece::CodeBlock { .. }
        | BlockPiece::Math { .. }
        | BlockPiece::Divider { .. }
        | BlockPiece::Expr { .. } => {}
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn collect_inline_link_paths(inline: &InlinePiece, out: &mut Vec<String>) {
    match inline {
        InlinePiece::Strong(xs, _)
        | InlinePiece::Emph(xs, _)
        | InlinePiece::Strike(xs, _) => {
            for x in xs {
                collect_inline_link_paths(x, out);
            }
        }
        InlinePiece::Link { target, label, .. } => {
            if !target.starts_with("http://") && !target.starts_with("https://") {
                let path_part = target.split_once('#').map_or(target.as_str(), |(p, _)| p);
                if !path_part.is_empty()
                    && (path_part.ends_with(".md") || path_part.ends_with(".markdown"))
                {
                    out.push(path_part.to_owned());
                }
            }
            for x in label {
                collect_inline_link_paths(x, out);
            }
        }
        InlinePiece::Attributed { target, .. } => collect_inline_link_paths(target, out),
        InlinePiece::Attr { .. }
        | InlinePiece::Text(_, _)
        | InlinePiece::Raw(_, _)
        | InlinePiece::Math(_, _)
        | InlinePiece::Image { .. }
        | InlinePiece::Expr(_, _) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemoryResources;

    #[test]
    fn compiler_analyzes_evaluates_and_replaces_in_memory() {
        let mut mem = MemoryResources::new(PathBuf::from("/virtual"));
        mem.insert(
            "custom/math.not",
            "fn math<C: Type = Inline>(text: String) -> C where C == Inline || C == Block;\n",
        );
        mem.insert("content/a.md", "# Hello\n\nInline $x + 1$.\n");
        mem.insert("content/b.md", "# World\n\nPlain text.\n");

        let executor = Arc::new(Executor::auto().unwrap());
        let compiler = Compiler::new(Arc::new(mem), executor)
            .unwrap()
            .with_replacements(&[ReplacementSpec {
                from_module: "notist".into(),
                from_name: "math".into(),
                to_module: "custom/math.not".into(),
                to_name: "math".into(),
            }])
            .unwrap();

        let docs = compiler.glob("content/**/*.md").unwrap();
        assert_eq!(docs, vec!["content/a.md", "content/b.md"]);

        let analyzed = compiler.analyze(&compiler.sources().add_all(docs)).unwrap();
        let evaluated = analyzed.eval().unwrap();
        assert_eq!(evaluated.pages().len(), 2);
        assert!(
            evaluated
                .page("content/a.md")
                .unwrap()
                .plain_text()
                .contains("Hello")
        );
    }

    #[test]
    fn compiler_preserves_structured_diagnostics_and_supports_calls() {
        let mut mem = MemoryResources::new(PathBuf::from("/virtual"));
        mem.insert(
            "lib.not",
            "fn greet(who: String) -> Inline { [Hi, #text(who)!] }\n",
        );
        mem.insert("bad.md", "#import \"./lib.not\" as lib\n#lib.greet(42)\n");

        let executor = Arc::new(Executor::auto().unwrap());
        let compiler = Compiler::new(Arc::new(mem), executor).unwrap();

        // Parameterized call
        let Value::Inline(inl) = compiler
            .call("lib.not", "greet", &[Value::String(Arc::from("Notist"))])
            .unwrap()
        else {
            panic!("expected Inline");
        };
        assert_eq!(inl.plain_text(), "Hi, Notist!");

        // Structured diagnostics on type error
        let err = compiler
            .analyze(&compiler.sources().add("bad.md"))
            .err()
            .expect("expected type error");
        assert_eq!(err.diagnostics().len(), 1);
        assert_eq!(err.diagnostics()[0].module, "bad.md");
        assert!(!err.diagnostics()[0].is_parse);
        assert!(err.diagnostics()[0].message.contains("String"));
    }
}
