//! Unified Notist language engine, compilation artifacts, and IDE analysis facade.
//!
//! ```text
//! Engine (configuration, resources, overlays, frontends, replacements, limits)
//!   ├──► eval_doc / eval_doc_file / eval_expr  (one-shot evaluation)
//!   ├──► Compiled / CompiledDoc / PreparedFn   (immutable Sync checked artifacts)
//!   └──► Analysis                              (error-tolerant IDE / LSP view)
//! ```
//!
//! `.not` files are pure declaration modules (functions, methods, atomic
//! external components). Evaluation enters through `.md` documents (`__doc__`),
//! named function calls (`Compiled::call`), or standalone expressions
//! (`Engine::eval_expr`).

use crate::{
    Resources,
    resources::{ResourceError, ResourceKind, normalize},
};
use notist_core::{
    Block, CheckedDocument, CheckedProgram, CheckedProject, CoreDiagnostic, DataHost, Decl,
    DiagnosticPhase, DocumentError, DocumentFrontend, EvalLimits, ExecutionError, FromValue,
    Data, IntoArgs, Module, NoDataHost, PackageImportContext, ProjectDiagnosticKind,
    ReplacementError, ReplacementSpec, ResourcePath, Span, check_parsed_modules_with_context,
    format_replacement_error,
    ide::{
        CompletionCandidate, DefinitionTarget, DocumentSymbol, HoverInfo, WorkspaceAnalysis,
    },
    normalize_module_key, parse_file_with_frontends,
};
#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
use notist_core::{BlockPiece, Expr, ExprKind, InlinePiece, resolve_import_path};
use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    fmt,
    path::{Component, Path, PathBuf},
    sync::Arc,
};
#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
use std::collections::BTreeMap;

/// Unified diagnostic emitted by both strict compilation (`CompileError`) and
/// error-tolerant IDE analysis (`Analysis`), pairing the structured core
/// diagnostic with optional filesystem path and source text context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub core: CoreDiagnostic,
    pub path: Option<PathBuf>,
    pub source: Arc<str>,
}

impl Diagnostic {
    pub fn module(&self) -> &str {
        &self.core.module
    }

    pub fn span(&self) -> Span {
        self.core.span()
    }

    pub fn phase(&self) -> DiagnosticPhase {
        self.core.phase()
    }

    pub fn is_parse(&self) -> bool {
        self.core.is_parse()
    }

    pub fn message(&self) -> String {
        self.core.message()
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let span = self.span();
        write!(
            f,
            "{}:{}..{}: {}",
            self.module(),
            span.start,
            span.end,
            self.message()
        )
    }
}

/// Static compilation, loading, or replacement failure.
#[derive(Debug, Clone)]
pub enum CompileError {
    Diagnostics(Vec<Diagnostic>),
    Replacement(Vec<ReplacementError>),
    Io(String),
}

impl CompileError {
    pub fn io(message: impl Into<String>) -> Self {
        Self::Io(message.into())
    }

    pub fn diagnostics(&self) -> &[Diagnostic] {
        match self {
            Self::Diagnostics(diags) => diags,
            Self::Replacement(_) | Self::Io(_) => &[],
        }
    }
}

impl fmt::Display for CompileError {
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
            Self::Replacement(errs) => {
                for (i, err) in errs.iter().enumerate() {
                    if i > 0 {
                        f.write_str("\n")?;
                    }
                    f.write_str(&format_replacement_error(err))?;
                }
                Ok(())
            }
            Self::Io(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for CompileError {}

impl From<ResourceError> for CompileError {
    fn from(error: ResourceError) -> Self {
        Self::Io(error.to_string())
    }
}

/// Runtime evaluation error.
pub type EvalError = ExecutionError;

/// Combined error returned by one-shot `Engine::eval_*` helpers.
#[derive(Debug, Clone)]
pub enum Error {
    Compile(CompileError),
    Eval(EvalError),
}

impl Error {
    pub fn diagnostics(&self) -> &[Diagnostic] {
        match self {
            Self::Compile(err) => err.diagnostics(),
            Self::Eval(_) => &[],
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Compile(err) => write!(f, "{err}"),
            Self::Eval(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<CompileError> for Error {
    fn from(err: CompileError) -> Self {
        Self::Compile(err)
    }
}

impl From<EvalError> for Error {
    fn from(err: EvalError) -> Self {
        Self::Eval(err)
    }
}

/// Structured endpoint of a replacement rule, preserving exact origin
/// (`BuiltinNotist`, `LocalFile`, or `PackageModule`) across all four
/// replacement directions (`local->local`, `local->pkg`, `pkg->local`, `pkg->pkg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplacementEndpoint {
    BuiltinNotist,
    LocalFile(PathBuf),
    PackageModule(String),
}

/// Structured replacement rule retaining exact source/target endpoint identities
/// so every local `.not` file referenced by a replacement is loaded into the
/// compilation graph regardless of whether the opposite side is a package or builtin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedReplacement {
    pub from: ReplacementEndpoint,
    pub from_name: String,
    pub to: ReplacementEndpoint,
    pub to_name: String,
}

impl ResolvedReplacement {
    /// Yield every local `.not` filesystem path referenced by either endpoint.
    pub fn local_files(&self) -> Vec<&PathBuf> {
        let mut out = Vec::new();
        if let ReplacementEndpoint::LocalFile(p) = &self.from {
            out.push(p);
        }
        if let ReplacementEndpoint::LocalFile(p) = &self.to {
            out.push(p);
        }
        out
    }

    /// Yield every canonical package module key referenced by either endpoint.
    pub fn package_modules(&self) -> Vec<&str> {
        let mut out = Vec::new();
        if let ReplacementEndpoint::PackageModule(k) = &self.from {
            out.push(k.as_str());
        }
        if let ReplacementEndpoint::PackageModule(k) = &self.to {
            out.push(k.as_str());
        }
        out
    }

    /// Lower this structured replacement into a core [`ReplacementSpec`] relative to `vroot`.
    pub fn to_spec(&self, vroot: &Path) -> ReplacementSpec {
        let map_ep = |ep: &ReplacementEndpoint| -> String {
            match ep {
                ReplacementEndpoint::BuiltinNotist => "notist".to_owned(),
                ReplacementEndpoint::LocalFile(p) => to_virtual_path(vroot, p),
                ReplacementEndpoint::PackageModule(k) => k.clone(),
            }
        };
        ReplacementSpec {
            from_module: map_ep(&self.from),
            from_name: self.from_name.clone(),
            to_module: map_ep(&self.to),
            to_name: self.to_name.clone(),
        }
    }
}

/// A filesystem/resource-path declaration replacement rule.
///
/// `None` for `from_module` / `to_module` refers to the built-in `notist`
/// module (e.g. `notist.math`); `Some(path)` refers to a `.not` module file
/// resolved against the host filesystem or [`Resources`] root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacementRule {
    pub from_module: Option<PathBuf>,
    pub from_name: String,
    pub to_module: Option<PathBuf>,
    pub to_name: String,
}

impl From<ReplacementRule> for ResolvedReplacement {
    fn from(rule: ReplacementRule) -> Self {
        Self {
            from: match rule.from_module {
                Some(p) => ReplacementEndpoint::LocalFile(p),
                None => ReplacementEndpoint::BuiltinNotist,
            },
            from_name: rule.from_name,
            to: match rule.to_module {
                Some(p) => ReplacementEndpoint::LocalFile(p),
                None => ReplacementEndpoint::BuiltinNotist,
            },
            to_name: rule.to_name,
        }
    }
}

/// A single source file loaded into a [`Compiled`] program or [`Analysis`].
#[derive(Debug, Clone)]
pub struct LoadedSource {
    pub virtual_path: String,
    pub path: PathBuf,
    pub source: Arc<str>,
}

/// Unified Notist engine holding source resources, overlays, pluggable document
/// frontends, replacement rules, data host, and sandbox execution limits.
#[derive(Clone, Default)]
pub struct Engine {
    resources: Option<Arc<dyn Resources + Send + Sync>>,
    logical_root: Option<PathBuf>,
    inline_sources: Vec<(String, Arc<str>)>,
    package_context: Arc<PackageImportContext>,
    overlays: Vec<(PathBuf, String)>,
    virtual_overlays: Vec<(String, String)>,
    frontends: Vec<Arc<dyn DocumentFrontend + Send + Sync>>,
    replacements: Vec<ReplacementSpec>,
    path_replacements: Vec<ReplacementRule>,
    resolved_replacements: Vec<ResolvedReplacement>,
    data_host: Option<Arc<dyn DataHost + Send + Sync>>,
    limits: EvalLimits,
}

impl fmt::Debug for Engine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Engine")
            .field("has_resources", &self.resources.is_some())
            .field("inline_sources", &self.inline_sources.len())
            .field("overlays", &self.overlays.len())
            .field("frontends", &self.frontends.len())
            .field("replacements", &self.replacements.len())
            .field("path_replacements", &self.path_replacements.len())
            .field("limits", &self.limits)
            .finish()
    }
}

impl Engine {
    /// Create a pure in-memory engine (WASM-compatible, zero filesystem IO).
    pub fn new() -> Self {
        Self::default()
    }

    /// Create an on-demand filesystem engine (used by CLI and LSP).
    #[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
    pub fn fs() -> Self {
        Self::default()
    }

    /// Create an engine rooted at a filesystem directory via [`crate::FsResources`].
    #[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
    pub fn from_dir(root: impl Into<PathBuf>) -> Self {
        Self::with_resources(Arc::new(crate::FsResources::new(root.into())))
    }

    /// Create an engine backed by a custom [`Resources`] implementation.
    pub fn with_resources(resources: Arc<dyn Resources + Send + Sync>) -> Self {
        Self {
            resources: Some(resources),
            ..Self::default()
        }
    }

    /// Attach an in-memory `.not` module or document source to this engine.
    pub fn with_source(mut self, path: impl Into<String>, source: impl Into<String>) -> Self {
        self.inline_sources
            .push((path.into(), Arc::from(source.into())));
        self
    }

    /// Attach an unsaved filesystem overlay (taking precedence over disk during
    /// [`Self::analyze_workspace`]).
    pub fn with_overlay(mut self, path: PathBuf, source: String) -> Self {
        self.overlays.push((path, source));
        self
    }

    /// Attach multiple unsaved filesystem overlays.
    pub fn with_overlays(
        mut self,
        overlays: impl IntoIterator<Item = (PathBuf, String)>,
    ) -> Self {
        self.overlays.extend(overlays);
        self
    }

    /// Attach an unsaved virtual-only overlay (e.g. an unsaved untitled editor buffer).
    pub fn with_virtual_overlay(mut self, virtual_path: String, source: String) -> Self {
        self.virtual_overlays.push((virtual_path, source));
        self
    }

    /// Mount a virtual `.not` module under the built-in `"notist"` package
    /// (e.g. `rel_path = "ssg/lib.not"` -> `#import "notist/ssg"`).
    pub fn with_notist_module(
        mut self,
        rel_path: impl AsRef<str>,
        source: impl Into<Arc<str>>,
    ) -> Self {
        Arc::make_mut(&mut self.package_context).mount_notist_module(rel_path.as_ref(), source);
        self
    }

    /// Mount multiple virtual `(rel_path, source)` `.not` modules under the
    /// built-in `"notist"` package.
    pub fn with_notist_modules<P, S>(mut self, modules: impl IntoIterator<Item = (P, S)>) -> Self
    where
        P: AsRef<str>,
        S: Into<Arc<str>>,
    {
        Arc::make_mut(&mut self.package_context).mount_notist_modules(modules);
        self
    }

    /// Configure pure in-memory [`PackageImportContext`] for package & builtin resolution.
    /// Any virtual `"notist"` modules already mounted on this engine are preserved
    /// unless overridden by `context`.
    pub fn with_package_context(mut self, mut context: PackageImportContext) -> Self {
        for (rel_path, source) in &self.package_context.notist_modules {
            if !context.notist_modules.contains_key(rel_path) {
                context.mount_notist_module(rel_path, Arc::clone(source));
            }
        }
        self.package_context = Arc::new(context);
        self
    }

    /// Fix the workspace logical root directory used for `p"/..."` paths and
    /// virtual module naming (never shifted by relative `../` imports or `[site] content`).
    pub fn with_logical_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.logical_root = Some(root.into());
        self
    }

    /// Attach a [`crate::packages::ResolvedPackageEnv`] (package import graph + dependency `.not` modules)
    /// and lock the logical root to the package's `Notist.toml` directory (`env.root_dir`).
    /// Any virtual `"notist"` modules already mounted on this engine are preserved.
    #[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
    pub fn with_resolved_packages(mut self, env: &crate::packages::ResolvedPackageEnv) -> Self {
        let mut context = env.import_context.clone();
        for (rel_path, source) in &self.package_context.notist_modules {
            if !context.notist_modules.contains_key(rel_path) {
                context.mount_notist_module(rel_path, Arc::clone(source));
            }
        }
        self.package_context = Arc::new(context);
        if !env.root_dir.as_os_str().is_empty() && self.logical_root.is_none() {
            self.logical_root = Some(env.root_dir.clone());
        }
        for module in &env.dep_modules {
            self.inline_sources
                .push((module.module_key.clone(), Arc::clone(&module.source)));
        }
        self
    }

    /// Register a custom [`DocumentFrontend`] (in addition to the built-in Markdown frontend).
    pub fn with_frontend(mut self, frontend: Arc<dyn DocumentFrontend + Send + Sync>) -> Self {
        self.frontends.push(frontend);
        self
    }

    /// Register virtual-path [`ReplacementSpec`] rules.
    pub fn with_replacements(
        mut self,
        specs: impl IntoIterator<Item = ReplacementSpec>,
    ) -> Self {
        self.replacements.extend(specs);
        self
    }

    /// Register filesystem/resource-path [`ReplacementRule`] rules.
    ///
    /// Referenced `.not` modules are automatically seeded during graph loading
    /// and mapped to their virtual module paths relative to `vroot`.
    pub fn with_path_replacements(
        mut self,
        rules: impl IntoIterator<Item = ReplacementRule>,
    ) -> Self {
        self.path_replacements.extend(rules);
        self
    }

    /// Register structured [`ResolvedReplacement`] rules spanning any combination
    /// of local `.not` files, package modules, and the built-in `notist` module.
    ///
    /// Every referenced local `.not` file and package module is loaded into the
    /// compilation graph uniformly across all four directions.
    pub fn with_resolved_replacements(
        mut self,
        rules: impl IntoIterator<Item = ResolvedReplacement>,
    ) -> Self {
        self.resolved_replacements.extend(rules);
        self
    }

    /// Configure a default read-only [`DataHost`] for evaluations launched from this engine.
    pub fn with_data_host(mut self, host: Arc<dyn DataHost + Send + Sync>) -> Self {
        self.data_host = Some(host);
        self
    }

    /// Configure sandbox execution limits (`max_call_depth`, `max_steps`).
    pub fn with_limits(mut self, limits: EvalLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Configure maximum call recursion depth (default: `64`).
    pub fn with_max_call_depth(mut self, max_call_depth: usize) -> Self {
        self.limits.max_call_depth = max_call_depth;
        self
    }

    /// Configure maximum evaluation step budget (`None` = unlimited).
    pub fn with_max_steps(mut self, max_steps: usize) -> Self {
        self.limits.max_steps = Some(max_steps);
        self
    }

    pub fn limits(&self) -> EvalLimits {
        self.limits
    }

    /// Match relative resource paths against a glob pattern, sorted and deduplicated.
    pub fn glob(&self, pattern: &str) -> Result<Vec<String>, CompileError> {
        let Some(resources) = &self.resources else {
            return Err(CompileError::io(
                "Engine::glob requires configured Resources (e.g. Engine::from_dir or Engine::with_resources)",
            ));
        };
        glob_resources(resources.as_ref(), pattern)
    }

    // -------------------------------------------------------------------------
    // 1. One-shot evaluation helpers
    // -------------------------------------------------------------------------

    /// Parse, check, and evaluate an in-memory Markdown document into a [`Block`].
    /// Any modules attached via [`Self::with_source`] or [`Self::with_resources`]
    /// are available for `#import`.
    pub fn eval_doc(&self, markdown: &str) -> Result<Block, Error> {
        let compiled = self.compile_sources(&[("__inline__.md", markdown)])?;
        Ok(compiled.eval_doc("__inline__.md")?)
    }

    /// Load, check, and evaluate a Markdown document file (and its transitive
    /// `.not` imports) from disk into a [`Block`].
    #[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
    pub fn eval_doc_file(&self, path: impl AsRef<Path>) -> Result<Block, Error> {
        let compiled = self.compile_file(path)?;
        Ok(compiled.eval_entry_doc()?)
    }

    /// Parse, check, and evaluate a standalone `.not` expression against the
    /// built-in `notist` prelude and convert the result into `T`.
    pub fn eval_expr<T: FromValue>(&self, expr: &str) -> Result<T, Error> {
        let compiled = self.compile_sources(&[])?;
        compiled.eval_expr(expr, None)
    }

    // -------------------------------------------------------------------------
    // 2. Compilation (strict static checking -> immutable Sync Compiled)
    // -------------------------------------------------------------------------

    /// Compile an explicit in-memory set of `(virtual_path, source)` files
    /// (merged with any sources configured on this `Engine`).
    pub fn compile_sources(&self, files: &[(&str, &str)]) -> Result<Compiled, CompileError> {
        let (vroot, loaded) = self.collect_in_memory_sources(files)?;
        let entry = files
            .first()
            .map(|(p, _)| (*p).to_owned())
            .or_else(|| loaded.first().map(|f| f.virtual_path.clone()));
        let default_host = self.resolve_default_host(None);
        self.check_loaded(vroot, entry, loaded, default_host, None)
    }

    /// Compile every `.not` module discovered under configured [`Resources`]
    /// (plus any [`Self::with_source`] files).
    pub fn compile_all(&self) -> Result<Compiled, CompileError> {
        self.compile_sources(&[])
    }

    /// Load a module, document or directory from disk, seed any
    /// configured [`ReplacementRule`] modules, transitively follow all
    /// `#import` / `import` edges, check the full graph, and apply replacements.
    #[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
    pub fn compile_file(&self, entry: impl AsRef<Path>) -> Result<Compiled, CompileError> {
        let seeds = self.path_replacement_seeds();
        let mut pkg_ctx = (*self.package_context).clone();
        let (vroot, entry_rel, mut loaded, ext_fs_keys) = load_graph_from_path(
            entry.as_ref(),
            self.logical_root.as_deref(),
            &seeds,
            &self.frontends,
            &mut pkg_ctx,
        )?;
        let extra_keys = self.extra_replacement_virtual_keys();
        let extra_refs: Vec<&str> = extra_keys.iter().map(String::as_str).collect();
        expand_package_imports(
            &mut loaded,
            &pkg_ctx,
            &self.inline_sources,
            &extra_refs,
            &[],
            &self.frontend_refs(),
        );
        let default_host = self.resolve_default_host(Some(&vroot));
        self.check_loaded_with_ctx(
            vroot,
            entry_rel,
            loaded,
            Arc::new(pkg_ctx),
            default_host,
            None,
            &ext_fs_keys,
        )
    }

    /// Discover and compile shared `.not` modules reachable from document
    /// `import_seeds` and configured replacement rules through `resources`.
    ///
    /// Missing document imports are deferred so per-document checks report them
    /// with exact source spans; missing replacement modules fail immediately.
    pub fn compile_shared_modules<R: Resources + ?Sized>(
        &self,
        resources: &R,
        base_paths: &[PathBuf],
        import_seeds: &[(&Path, &str)],
    ) -> Result<Compiled, CompileError> {
        let required_seeds = self.path_replacement_seeds();
        let extra_keys = self.extra_replacement_virtual_keys();
        let extra_refs: Vec<&str> = extra_keys.iter().map(String::as_str).collect();
        let (vroot, loaded, mut pkg_ctx) = load_shared_modules_from_resources(
            resources,
            self.logical_root.as_deref(),
            base_paths,
            import_seeds,
            &required_seeds,
            &self.package_context,
            &self.inline_sources,
            &extra_refs,
            &self.frontend_refs(),
        )?;
        for file in &loaded {
            if !pkg_ctx.is_external_or_builtin_module(&file.virtual_path)
                && pkg_ctx.module_origin(&file.virtual_path).is_none()
            {
                let _ = pkg_ctx.register_workspace_module(&file.virtual_path);
            }
        }
        let default_host = self.resolve_default_host(None);
        let empty_ext = HashMap::new();
        self.check_loaded_with_ctx(
            vroot,
            None,
            loaded,
            Arc::new(pkg_ctx),
            default_host,
            Some(&|p| normalize(&resources.resolve(p))),
            &empty_ext,
        )
    }

    // -------------------------------------------------------------------------
    // 3. Error-tolerant IDE / LSP analysis (-> Analysis)
    // -------------------------------------------------------------------------

    /// Run error-tolerant IDE semantic analysis over explicit in-memory sources
    /// (merged with any [`Self::with_source`] files).
    pub fn analyze_sources(&self, files: &[(&str, &str)]) -> Analysis {
        let (vroot, loaded) = self
            .collect_in_memory_sources(files)
            .unwrap_or_else(|_| (PathBuf::from("."), Vec::new()));
        let entry = files
            .first()
            .map(|(p, _)| (*p).to_owned())
            .or_else(|| loaded.first().map(|f| f.virtual_path.clone()));
        self.run_analysis(vroot, entry, loaded)
    }

    /// Load an entry file or directory (plus transitive imports and replacement
    /// seeds) and run error-tolerant IDE analysis (used by `notist core` / `json`).
    #[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
    pub fn analyze_file(&self, entry: impl AsRef<Path>) -> Result<Analysis, CompileError> {
        let seeds = self.path_replacement_seeds();
        let mut pkg_ctx = (*self.package_context).clone();
        let (vroot, entry_rel, mut loaded, _) = load_graph_from_path(
            entry.as_ref(),
            self.logical_root.as_deref(),
            &seeds,
            &self.frontends,
            &mut pkg_ctx,
        )?;
        let extra_keys = self.extra_replacement_virtual_keys();
        let extra_refs: Vec<&str> = extra_keys.iter().map(String::as_str).collect();
        expand_package_imports(
            &mut loaded,
            &pkg_ctx,
            &self.inline_sources,
            &extra_refs,
            &[],
            &self.frontend_refs(),
        );
        Ok(self.run_analysis_with_ctx(vroot, entry_rel, loaded, &pkg_ctx))
    }

    /// Discover workspace sources with unsaved overlays applied, returning both
    /// the common virtual root directory and the loaded source files (used by
    /// `notist lsp` to sync disk & overlay state into [`crate::WorkspaceSession`]).
    #[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
    pub fn load_workspace_sources_with_root(
        &self,
        workspace_root: Option<&Path>,
        follow_doc_links: bool,
    ) -> (PathBuf, Vec<LoadedSource>) {
        let (vroot, mut loaded) = load_graph_with_overlays(
            workspace_root,
            &self.overlays,
            &self.virtual_overlays,
            follow_doc_links,
            &self.frontends,
            self.package_context.strict_packages,
        );
        expand_package_imports(
            &mut loaded,
            &self.package_context,
            &self.inline_sources,
            &[],
            &[],
            &self.frontend_refs(),
        );
        (vroot, loaded)
    }

    /// Discover workspace sources with unsaved overlays applied (used by
    /// `notist lsp` to sync disk & overlay state into [`crate::WorkspaceSession`]).
    #[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
    pub fn load_workspace_sources(
        &self,
        workspace_root: Option<&Path>,
        follow_doc_links: bool,
    ) -> Vec<LoadedSource> {
        self.load_workspace_sources_with_root(workspace_root, follow_doc_links)
            .1
    }

    /// Build an error-tolerant workspace analysis seeded with configured
    /// overlays (`with_overlay` / `with_virtual_overlay`), transitively
    /// discovering imported `.not` modules and optionally linked Markdown
    /// documents from disk (used by `notist lsp`).
    #[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
    pub fn analyze_workspace(
        &self,
        workspace_root: Option<&Path>,
        follow_doc_links: bool,
    ) -> Analysis {
        let (vroot, loaded) = self.load_workspace_sources_with_root(workspace_root, follow_doc_links);
        self.run_analysis(vroot, None, loaded)
    }

    // -------------------------------------------------------------------------
    // Internal helpers
    // -------------------------------------------------------------------------

    fn path_replacement_seeds(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = self
            .path_replacements
            .iter()
            .flat_map(|rule| [&rule.from_module, &rule.to_module].into_iter().flatten())
            .cloned()
            .collect();
        for rule in &self.resolved_replacements {
            for p in rule.local_files() {
                out.push(p.clone());
            }
        }
        out
    }

    fn extra_replacement_virtual_keys(&self) -> Vec<String> {
        let mut out = Vec::new();
        for r in &self.replacements {
            out.push(r.from_module.clone());
            out.push(r.to_module.clone());
        }
        for r in &self.resolved_replacements {
            for k in r.package_modules() {
                out.push(k.to_owned());
            }
        }
        out
    }

    fn resolve_default_host(&self, fs_vroot: Option<&Path>) -> Option<Arc<dyn DataHost + Send + Sync>> {
        if let Some(host) = &self.data_host {
            return Some(Arc::clone(host));
        }
        if let Some(resources) = &self.resources {
            return Some(Arc::new(ResourcesDataHost::new(Arc::clone(resources))));
        }
        #[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
        if let Some(vroot) = fs_vroot {
            return Some(Arc::new(FsDataHost::new(vroot.to_path_buf())));
        }
        let _ = fs_vroot;
        None
    }

    fn collect_in_memory_sources(
        &self,
        files: &[(&str, &str)],
    ) -> Result<(PathBuf, Vec<LoadedSource>), CompileError> {
        let vroot = self
            .resources
            .as_ref()
            .map(|r| r.root().to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        let mut loaded: Vec<LoadedSource> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        // Explicit call-site files come first so entry order is preserved.
        for &(virtual_path, src) in files {
            if seen.insert(virtual_path.to_owned()) {
                loaded.push(LoadedSource {
                    path: vroot.join(virtual_path),
                    virtual_path: virtual_path.to_owned(),
                    source: Arc::from(src),
                });
            }
        }
        for (virtual_path, src) in &self.inline_sources {
            if seen.insert(virtual_path.clone()) {
                loaded.push(LoadedSource {
                    path: vroot.join(virtual_path),
                    virtual_path: virtual_path.clone(),
                    source: Arc::clone(src),
                });
            }
        }
        if let Some(resources) = &self.resources {
            for (virtual_path, src) in collect_not_sources(resources.as_ref())? {
                if seen.insert(virtual_path.clone()) {
                    loaded.push(LoadedSource {
                        path: resources.root().join(&virtual_path),
                        virtual_path,
                        source: Arc::from(src),
                    });
                }
            }
        }

        Ok((vroot, loaded))
    }

    fn frontend_refs(&self) -> Vec<&dyn DocumentFrontend> {
        self.frontends
            .iter()
            .map(|f| f.as_ref() as &dyn DocumentFrontend)
            .collect()
    }

    fn resolve_all_replacements(
        &self,
        vroot: &Path,
        resolve_path: Option<&dyn Fn(&Path) -> PathBuf>,
        ext_fs_keys: &HashMap<PathBuf, String>,
    ) -> Vec<ReplacementSpec> {
        let map_local = |path: &Path| -> String {
            let resolved = if let Some(resolver) = resolve_path {
                resolver(path)
            } else {
                #[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
                {
                    canonical_or_norm(path)
                }
                #[cfg(not(all(feature = "fs", not(target_arch = "wasm32"))))]
                {
                    normalize(path)
                }
            };
            if let Some(ext_key) = ext_fs_keys.get(&resolved) {
                return ext_key.clone();
            }
            to_virtual_path(vroot, &resolved)
        };
        let mut specs = self.replacements.clone();
        for rule in &self.path_replacements {
            specs.push(ReplacementSpec {
                from_module: rule
                    .from_module
                    .as_deref()
                    .map(&map_local)
                    .unwrap_or_else(|| "notist".to_owned()),
                from_name: rule.from_name.clone(),
                to_module: rule
                    .to_module
                    .as_deref()
                    .map(&map_local)
                    .unwrap_or_else(|| "notist".to_owned()),
                to_name: rule.to_name.clone(),
            });
        }
        for rule in &self.resolved_replacements {
            let map_ep = |ep: &ReplacementEndpoint| -> String {
                match ep {
                    ReplacementEndpoint::BuiltinNotist => "notist".to_owned(),
                    ReplacementEndpoint::LocalFile(p) => map_local(p),
                    ReplacementEndpoint::PackageModule(k) => k.clone(),
                }
            };
            specs.push(ReplacementSpec {
                from_module: map_ep(&rule.from),
                from_name: rule.from_name.clone(),
                to_module: map_ep(&rule.to),
                to_name: rule.to_name.clone(),
            });
        }
        specs
    }

    fn check_loaded(
        &self,
        vroot: PathBuf,
        entry: Option<String>,
        files: Vec<LoadedSource>,
        data_host: Option<Arc<dyn DataHost + Send + Sync>>,
        resolve_path: Option<&dyn Fn(&Path) -> PathBuf>,
    ) -> Result<Compiled, CompileError> {
        let empty_ext = HashMap::new();
        self.check_loaded_with_ctx(
            vroot,
            entry,
            files,
            Arc::clone(&self.package_context),
            data_host,
            resolve_path,
            &empty_ext,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn check_loaded_with_ctx(
        &self,
        vroot: PathBuf,
        entry: Option<String>,
        files: Vec<LoadedSource>,
        package_context: Arc<PackageImportContext>,
        data_host: Option<Arc<dyn DataHost + Send + Sync>>,
        resolve_path: Option<&dyn Fn(&Path) -> PathBuf>,
        ext_fs_keys: &HashMap<PathBuf, String>,
    ) -> Result<Compiled, CompileError> {
        let frontends = self.frontend_refs();
        let mut diagnostics = Vec::new();
        let mut parsed_modules: Vec<(&str, Module)> = Vec::with_capacity(files.len());
        let mut meta_by_rel: HashMap<&str, (&Path, &Arc<str>)> =
            HashMap::with_capacity(files.len());

        for file in &files {
            meta_by_rel.insert(file.virtual_path.as_str(), (file.path.as_path(), &file.source));
            let parsed = parse_file_with_frontends(&file.virtual_path, &file.source, &frontends);
            for diag in parsed.diagnostics {
                diagnostics.push(Diagnostic {
                    core: CoreDiagnostic {
                        module: file.virtual_path.clone(),
                        kind: ProjectDiagnosticKind::Parse(diag),
                    },
                    path: Some(file.path.clone()),
                    source: Arc::clone(&file.source),
                });
            }
            parsed_modules.push((file.virtual_path.as_str(), parsed.program.root));
        }

        let module_refs: Vec<(&str, &Module)> = parsed_modules
            .iter()
            .map(|(rel, module)| (*rel, module))
            .collect();

        let project = match check_parsed_modules_with_context(&module_refs, package_context) {
            Ok(project) if diagnostics.is_empty() => project,
            Ok(_) => return Err(CompileError::Diagnostics(diagnostics)),
            Err(type_diags) => {
                for core in type_diags {
                    let (path, source) = meta_by_rel
                        .get(core.module.as_str())
                        .map(|&(p, s)| (Some(p.to_path_buf()), Arc::clone(s)))
                        .unwrap_or_else(|| (None, Arc::from("")));
                    diagnostics.push(Diagnostic { core, path, source });
                }
                return Err(CompileError::Diagnostics(diagnostics));
            }
        };

        let specs = self.resolve_all_replacements(&vroot, resolve_path, ext_fs_keys);
        let project = if specs.is_empty() {
            project
        } else {
            project
                .with_replacements(&specs)
                .map_err(CompileError::Replacement)?
        };

        Ok(Compiled {
            vroot,
            entry,
            files,
            project: Arc::new(project),
            frontends: self.frontends.clone(),
            data_host,
            limits: self.limits,
        })
    }

    fn run_analysis(
        &self,
        vroot: PathBuf,
        entry: Option<String>,
        files: Vec<LoadedSource>,
    ) -> Analysis {
        self.run_analysis_with_ctx(vroot, entry, files, &self.package_context)
    }

    fn run_analysis_with_ctx(
        &self,
        vroot: PathBuf,
        entry: Option<String>,
        files: Vec<LoadedSource>,
        package_context: &PackageImportContext,
    ) -> Analysis {
        let frontends = self.frontend_refs();
        let pairs: Vec<(&str, &str)> = files
            .iter()
            .map(|f| (f.virtual_path.as_str(), f.source.as_ref()))
            .collect();
        let workspace = WorkspaceAnalysis::analyze_with_context(
            &pairs,
            &frontends,
            package_context,
        );

        let meta_by_rel: HashMap<&str, (&Path, &Arc<str>)> = files
            .iter()
            .map(|f| (f.virtual_path.as_str(), (f.path.as_path(), &f.source)))
            .collect();
        let diagnostics = workspace
            .diagnostics()
            .iter()
            .cloned()
            .map(|core| {
                let (path, source) = meta_by_rel
                    .get(core.module.as_str())
                    .map(|&(p, s)| (Some(p.to_path_buf()), Arc::clone(s)))
                    .unwrap_or_else(|| (None, Arc::from("")));
                Diagnostic { core, path, source }
            })
            .collect();

        Analysis {
            vroot,
            entry,
            files,
            diagnostics,
            workspace,
        }
    }
}

/// Immutable, `Send + Sync` statically checked Notist compilation artifact.
///
/// Can be evaluated repeatedly, called with Rust arguments, forked with
/// declaration replacements without re-parsing, or shared across worker threads
/// to compile and evaluate standalone documents with zero cloning.
#[derive(Clone)]
pub struct Compiled {
    vroot: PathBuf,
    entry: Option<String>,
    files: Vec<LoadedSource>,
    project: Arc<CheckedProject>,
    frontends: Vec<Arc<dyn DocumentFrontend + Send + Sync>>,
    data_host: Option<Arc<dyn DataHost + Send + Sync>>,
    limits: EvalLimits,
}

impl fmt::Debug for Compiled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Compiled")
            .field("vroot", &self.vroot)
            .field("entry", &self.entry)
            .field("files", &self.files.len())
            .field("limits", &self.limits)
            .finish()
    }
}

impl Compiled {
    /// Virtual root directory against which module paths are normalized.
    pub fn vroot(&self) -> &Path {
        &self.vroot
    }

    /// Entry virtual path when compiled from a primary file or source.
    pub fn entry(&self) -> Option<&str> {
        self.entry.as_deref()
    }

    /// All source files included in this compiled graph.
    pub fn files(&self) -> &[LoadedSource] {
        &self.files
    }

    /// Look up a loaded source file by its normalized virtual path.
    pub fn file(&self, virtual_path: &str) -> Option<&LoadedSource> {
        self.files.iter().find(|f| f.virtual_path == virtual_path)
    }

    /// Underlying pure `notist-core` [`CheckedProject`].
    pub fn project(&self) -> &Arc<CheckedProject> {
        &self.project
    }

    /// Derive a new `Compiled` sharing the same checked ASTs while rebinding
    /// declarations according to `specs`.
    pub fn with_replacements(&self, specs: &[ReplacementSpec]) -> Result<Self, CompileError> {
        if specs.is_empty() {
            return Ok(self.clone());
        }
        let project = self
            .project
            .with_replacements(specs)
            .map_err(CompileError::Replacement)?;
        Ok(Self {
            project: Arc::new(project),
            ..self.clone()
        })
    }

    /// Override sandbox evaluation limits on a cloned view of this artifact.
    pub fn with_limits(&self, limits: EvalLimits) -> Self {
        Self {
            limits,
            ..self.clone()
        }
    }

    fn effective_host<'a>(&'a self, override_host: Option<&'a dyn DataHost>) -> &'a dyn DataHost {
        if let Some(host) = override_host {
            host
        } else if let Some(host) = &self.data_host {
            host.as_ref()
        } else {
            &NoDataHost
        }
    }

    /// Evaluate the entry document (`__doc__`) when compiled via [`Engine::compile_file`].
    pub fn eval_entry_doc(&self) -> Result<Block, EvalError> {
        let entry = self
            .entry
            .as_deref()
            .ok_or_else(|| ExecutionError::UnknownEntry("<entry>".into()))?;
        self.eval_doc(entry)
    }

    /// Evaluate a compiled document's `__doc__` entry into a [`Block`].
    pub fn eval_doc(&self, path: &str) -> Result<Block, EvalError> {
        self.eval_doc_with_host(path, self.effective_host(None))
    }

    /// Evaluate a compiled document's `__doc__` entry with an explicit [`DataHost`].
    pub fn eval_doc_with_host(&self, path: &str, host: &dyn DataHost) -> Result<Block, EvalError> {
        self.project
            .eval_document_with_options(path, host, self.limits)
    }

    /// Invoke a named function in `module` with Rust arguments (tuples, `()`, or
    /// `&[Value]`) and convert the return value into `T`.
    pub fn call<T: FromValue>(
        &self,
        module: &str,
        entry: &str,
        args: impl IntoArgs,
    ) -> Result<T, EvalError> {
        self.call_with_host(module, entry, args, self.effective_host(None))
    }

    /// Invoke a named function in `module` with an explicit [`DataHost`].
    pub fn call_with_host<T: FromValue>(
        &self,
        module: &str,
        entry: &str,
        args: impl IntoArgs,
        host: &dyn DataHost,
    ) -> Result<T, EvalError> {
        let args = args.into_args();
        let value = self
            .project
            .call_with_options(module, entry, &args, host, self.limits)?;
        T::from_value(value)
    }

    /// Pre-lower a single `(module, entry)` subgraph for repeated low-overhead calls.
    pub fn prepare(&self, module: &str, entry: &str) -> Result<PreparedFn, EvalError> {
        let program = self.project.lower_entry(module, entry)?;
        let normalized = normalize_module_key(module).unwrap_or_else(|| module.to_owned());
        Ok(PreparedFn {
            program,
            module: normalized,
            entry: entry.to_owned(),
            data_host: self.data_host.clone(),
            limits: self.limits,
        })
    }

    /// Evaluate a standalone `.not` expression either in the `notist` prelude
    /// (`in_module: None`) or in the scope of a module in this `Compiled` graph.
    pub fn eval_expr<T: FromValue>(
        &self,
        expr: &str,
        in_module: Option<&str>,
    ) -> Result<T, Error> {
        let host = self.effective_host(None);
        let value = self
            .project
            .eval_expr_with_options(expr, in_module, host, self.limits)
            .map_err(|err| match err {
                DocumentError::Diagnostics(diags) => {
                    let wrapped = diags
                        .into_iter()
                        .map(|core| Diagnostic {
                            core,
                            path: None,
                            source: Arc::from(expr),
                        })
                        .collect();
                    Error::Compile(CompileError::Diagnostics(wrapped))
                }
                DocumentError::Execution(exec) => Error::Eval(exec),
            })?;
        Ok(T::from_value(value)?)
    }

    /// Statically check and specialize a standalone document (`.md` / `.not`)
    /// against this shared compiled project without evaluating it or running
    /// any `DataHost` IO.
    ///
    /// Safe to invoke concurrently from many threads without cloning shared modules.
    pub fn compile_doc(
        &self,
        virtual_path: &str,
        source: &str,
    ) -> Result<CompiledDoc, CompileError> {
        self.compile_doc_with_path(virtual_path, None, source)
    }

    /// Same as [`Self::compile_doc`], attaching a backing filesystem `path` to
    /// any emitted [`Diagnostic`]s.
    pub fn compile_doc_with_path(
        &self,
        virtual_path: &str,
        fs_path: Option<&Path>,
        source: &str,
    ) -> Result<CompiledDoc, CompileError> {
        let frontends: Vec<&dyn DocumentFrontend> = self
            .frontends
            .iter()
            .map(|f| f.as_ref() as &dyn DocumentFrontend)
            .collect();
        let source_arc: Arc<str> = Arc::from(source);
        let parsed = parse_file_with_frontends(virtual_path, &source_arc, &frontends);
        if !parsed.diagnostics.is_empty() {
            let diags = parsed
                .diagnostics
                .into_iter()
                .map(|diag| Diagnostic {
                    core: CoreDiagnostic {
                        module: virtual_path.to_owned(),
                        kind: ProjectDiagnosticKind::Parse(diag),
                    },
                    path: fs_path.map(Path::to_path_buf),
                    source: Arc::clone(&source_arc),
                })
                .collect();
            return Err(CompileError::Diagnostics(diags));
        }

        let checked = self
            .project
            .check_standalone_document(virtual_path, &parsed.program.root)
            .map_err(|errs| {
                let diags = errs
                    .into_iter()
                    .map(|core| {
                        let (path, src) = if core.module == virtual_path {
                            (fs_path.map(Path::to_path_buf), Arc::clone(&source_arc))
                        } else if let Some(loaded) = self.file(&core.module) {
                            (Some(loaded.path.clone()), Arc::clone(&loaded.source))
                        } else {
                            (Some(self.vroot.join(&core.module)), Arc::from(""))
                        };
                        Diagnostic {
                            core,
                            path,
                            source: src,
                        }
                    })
                    .collect();
                CompileError::Diagnostics(diags)
            })?;

        Ok(CompiledDoc {
            project: Arc::clone(&self.project),
            inner: checked,
            data_host: self.data_host.clone(),
            limits: self.limits,
        })
    }
}

/// A pre-checked standalone document sharing pre-lowered functions from its
/// parent [`Compiled`] project. Safe to evaluate concurrently across threads.
pub struct CompiledDoc {
    project: Arc<CheckedProject>,
    inner: CheckedDocument,
    data_host: Option<Arc<dyn DataHost + Send + Sync>>,
    limits: EvalLimits,
}

impl fmt::Debug for CompiledDoc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompiledDoc")
            .field("path", &self.inner.path())
            .field("limits", &self.limits)
            .finish()
    }
}

impl CompiledDoc {
    pub fn path(&self) -> &str {
        self.inner.path()
    }

    pub fn eval(&self) -> Result<Block, EvalError> {
        let host: &dyn DataHost = match &self.data_host {
            Some(h) => h.as_ref(),
            None => &NoDataHost,
        };
        self.eval_with_host(host)
    }

    pub fn eval_with_host(&self, host: &dyn DataHost) -> Result<Block, EvalError> {
        self.project
            .eval_checked_document_with_limits(&self.inner, host, self.limits)
    }
}

/// A pre-lowered single function entry ready for repeated calls without
/// re-specializing its call graph.
pub struct PreparedFn {
    program: CheckedProgram,
    module: String,
    entry: String,
    data_host: Option<Arc<dyn DataHost + Send + Sync>>,
    limits: EvalLimits,
}

impl PreparedFn {
    /// Retain the lowered program without retaining the execution host.
    pub fn into_program(self) -> CheckedProgram {
        self.program
    }

    pub fn call<T: FromValue>(&self, args: impl IntoArgs) -> Result<T, EvalError> {
        let host: &dyn DataHost = match &self.data_host {
            Some(h) => h.as_ref(),
            None => &NoDataHost,
        };
        self.call_with_host(args, host)
    }

    pub fn call_with_host<T: FromValue>(
        &self,
        args: impl IntoArgs,
        host: &dyn DataHost,
    ) -> Result<T, EvalError> {
        let args = args.into_args();
        let value = self
            .program
            .call_with_options(&self.entry, &args, &self.module, host, self.limits)?;
        T::from_value(value)
    }
}

/// Error-tolerant semantic analysis result produced by [`Engine::analyze_*`].
/// Serves LSP features (hover, goto-definition, outline symbols, type-aware
/// completions) and CLI inspection commands (`core`, `json`).
#[derive(Debug)]
pub struct Analysis {
    vroot: PathBuf,
    entry: Option<String>,
    files: Vec<LoadedSource>,
    diagnostics: Vec<Diagnostic>,
    workspace: WorkspaceAnalysis,
}

impl Analysis {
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

    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    pub fn diagnostics_for(&self, path: &str) -> Vec<&Diagnostic> {
        let key = normalize_module_key(path).unwrap_or_else(|| path.to_owned());
        self.diagnostics
            .iter()
            .filter(|d| d.module() == key)
            .collect()
    }

    pub fn symbols(&self, path: &str) -> &[DocumentSymbol] {
        self.workspace.document_symbols(path)
    }

    pub fn hover(&self, path: &str, offset: u32) -> Option<&HoverInfo> {
        self.workspace.hover(path, offset)
    }

    pub fn goto_definition(&self, path: &str, offset: u32) -> Option<DefinitionTarget> {
        self.workspace.goto_definition(path, offset)
    }

    pub fn completions(&self, path: &str, offset: u32) -> Vec<CompletionCandidate> {
        self.workspace.completions(path, offset)
    }

    pub fn raw(&self) -> &WorkspaceAnalysis {
        &self.workspace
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

    fn resolve_target(&self, path: &ResourcePath) -> Result<PathBuf, String> {
        let Some(rel) = path.workspace_path() else {
            return Err(format!(
                "package resource path `{path}` cannot be read via workspace ResourcesDataHost"
            ));
        };
        if rel.is_empty() {
            return Err("cannot read workspace root directory as a file".into());
        }
        Ok(self.resources.root().join(rel))
    }
}

impl DataHost for ResourcesDataHost {
    fn read_json(&self, path: &ResourcePath) -> Result<Data, String> {
        let target = self.resolve_target(path)?;
        let text = self
            .resources
            .source(&target)
            .map_err(|err| err.to_string())?;
        Data::parse(&text)
    }

    fn read_text(&self, path: &ResourcePath) -> Result<String, String> {
        let target = self.resolve_target(path)?;
        self.resources
            .source(&target)
            .map_err(|err| err.to_string())
    }
}

/// Read-only filesystem [`DataHost`] rooted at a virtual root (`vroot`) that
/// enforces component-wise no-follow symlink rejection and a 64 MiB size cap.
#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
pub struct FsDataHost {
    vroot: PathBuf,
}

#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
impl FsDataHost {
    pub fn new(vroot: PathBuf) -> Self {
        Self { vroot }
    }

    fn read_regular_text(&self, path: &ResourcePath, kind: &str) -> Result<String, String> {
        let Some(rel) = path.workspace_path() else {
            return Err(format!(
                "package {kind} `{path}` cannot be read via workspace FsDataHost"
            ));
        };
        if rel.is_empty() {
            return Err(format!("{kind} `{path}` must be a regular file"));
        }
        let dir = crate::resources::RootedDir::open(&self.vroot)
            .map_err(|err| format!("failed to open root for {kind} `{path}`: {err}"))?;
        dir.read_to_string_bounded(rel, crate::resources::MAX_READ_BYTES)
            .map_err(|err| format!("failed to read {kind} `{path}`: {err}"))
    }
}

#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
impl DataHost for FsDataHost {
    fn read_text(&self, path: &ResourcePath) -> Result<String, String> {
        self.read_regular_text(path, "text")
    }

    fn read_json(&self, path: &ResourcePath) -> Result<Data, String> {
        let text = self.read_regular_text(path, "JSON")?;
        Data::parse(&text).map_err(|err| format!("invalid JSON in `{path}`: {err}"))
    }
}

/// Compute the deepest common ancestor directory of `paths` for virtualizing
/// relative imports across files.
pub fn common_root_dir(paths: &[PathBuf]) -> PathBuf {
    let mut iter = paths.iter().map(|p| {
        if p.is_dir() {
            p.as_path()
        } else if p.is_file() || p.extension().is_some() {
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
/// (skipping fenced code blocks).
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

#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
fn canonical_or_norm(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| normalize(path))
}

#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
fn load_graph_from_path(
    entry: &Path,
    logical_root: Option<&Path>,
    extra_seeds: &[PathBuf],
    frontends: &[Arc<dyn DocumentFrontend + Send + Sync>],
    pkg_ctx: &mut PackageImportContext,
) -> Result<(PathBuf, Option<String>, Vec<LoadedSource>, HashMap<PathBuf, String>), CompileError> {
    let abs = std::fs::canonicalize(entry).unwrap_or_else(|_| {
        if entry.is_absolute() {
            entry.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| normalize(&cwd.join(entry)))
                .unwrap_or_else(|_| entry.to_path_buf())
        }
    });

    // Unique Workspace Logical Root (`R1`):
    // - Packaged: always the package's `Notist.toml` directory (`logical_root`).
    // - Standalone: always the entry file's directory (or the entry dir itself),
    //   NEVER shifted by adding a relative `../foo.not` import.
    let vroot = if let Some(root) = logical_root {
        canonical_or_norm(root)
    } else if abs.is_dir() {
        abs.clone()
    } else {
        abs.parent().unwrap_or(abs.as_path()).to_path_buf()
    };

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
                } else if crate::is_workspace_source_path(&p) {
                    out.push(p);
                }
            }
        }
        let mut discovered = Vec::new();
        walk_dir(&abs, &mut discovered);
        for fs_path in discovered {
            let norm = canonical_or_norm(&fs_path);
            if let Ok(src) = std::fs::read_to_string(&norm)
                && visited.insert(norm.clone())
            {
                queue.push_back(norm.clone());
                raw_files.push((norm, Arc::from(src)));
            }
        }
    } else {
        let norm = canonical_or_norm(&abs);
        let src = std::fs::read_to_string(&norm)
            .map_err(|err| CompileError::io(format!("{}: {err}", norm.display())))?;
        visited.insert(norm.clone());
        queue.push_back(norm.clone());
        raw_files.push((norm, Arc::from(src)));
    }

    for seed in extra_seeds {
        let norm = canonical_or_norm(seed);
        if visited.insert(norm.clone()) {
            let src = std::fs::read_to_string(&norm)
                .map_err(|err| CompileError::io(format!("{}: {err}", norm.display())))?;
            queue.push_back(norm.clone());
            raw_files.push((norm, Arc::from(src)));
        }
    }

    let strict_packages = pkg_ctx.strict_packages;
    let frontend_refs: Vec<&dyn DocumentFrontend> = frontends
        .iter()
        .map(|f| f.as_ref() as &dyn DocumentFrontend)
        .collect();

    // Assign a stable virtual key for every filesystem path:
    // - Inside `vroot`: POSIX path relative to `vroot`, registered as `Workspace`.
    // - Outside `vroot` (e.g. standalone `sub/page.md` importing `../helper.not`):
    //   anchored under its own external `PackageId::path(<parent>)` with its own
    //   `DiskFileTree` so `vroot` (the logical root of `p"/..."`) NEVER shifts!
    let mut path_to_vkey: HashMap<PathBuf, String> = HashMap::new();
    let mut ext_fs_keys: HashMap<PathBuf, String> = HashMap::new();
    let assign_key = |fs_path: &Path,
                      vroot: &Path,
                      pkg_ctx: &mut PackageImportContext,
                      path_to_vkey: &mut HashMap<PathBuf, String>,
                      ext_fs_keys: &mut HashMap<PathBuf, String>|
     -> String {
        if let Some(existing) = path_to_vkey.get(fs_path) {
            return existing.clone();
        }
        let vkey = if fs_path.starts_with(vroot) {
            let rel = to_virtual_path(vroot, fs_path);
            let _ = pkg_ctx.register_workspace_module(&rel);
            rel
        } else {
            let parent_dir = fs_path.parent().unwrap_or(Path::new("/"));
            let file_name = fs_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "mod.not".to_owned());
            let ext_pkg = notist_core::PackageId::path(&parent_dir.to_string_lossy().replace('\\', "/"));
            pkg_ctx
                .package_prefixes
                .entry(ext_pkg.clone())
                .or_insert_with(|| Some(ext_pkg.as_str().to_owned()));
            pkg_ctx
                .package_trees
                .entry(ext_pkg.clone())
                .or_insert_with(|| Arc::new(crate::packages::DiskFileTree::new(parent_dir.to_path_buf())));
            let key = pkg_ctx
                .register_package_module(&ext_pkg, &file_name)
                .unwrap_or_else(|_| ext_pkg.module_path(&file_name));
            ext_fs_keys.insert(fs_path.to_path_buf(), key.clone());
            key
        };
        path_to_vkey.insert(fs_path.to_path_buf(), vkey.clone());
        vkey
    };

    for (p, _) in &raw_files {
        assign_key(p, &vroot, pkg_ctx, &mut path_to_vkey, &mut ext_fs_keys);
    }

    while let Some(fs_path) = queue.pop_front() {
        let Some(src) = raw_files
            .iter()
            .find(|(p, _)| p == &fs_path)
            .map(|(_, s)| Arc::clone(s))
        else {
            continue;
        };
        let from_vkey = assign_key(&fs_path, &vroot, pkg_ctx, &mut path_to_vkey, &mut ext_fs_keys);
        let hint = fs_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let parsed = parse_file_with_frontends(&hint, &src, &frontend_refs);
        let parent = fs_path.parent().unwrap_or(Path::new("."));
        for decl in &parsed.program.root.declarations {
            if let Decl::Import(import) = decl
                && (!strict_packages
                    || import.path.starts_with("./")
                    || import.path.starts_with("../"))
            {
                let target_raw = normalize(&parent.join(&import.path));
                let target_fs = canonical_or_norm(&target_raw);
                if visited.insert(target_fs.clone())
                    && let Ok(target_src) = std::fs::read_to_string(&target_fs)
                {
                    queue.push_back(target_fs.clone());
                    raw_files.push((target_fs.clone(), Arc::from(target_src)));
                }
                // If either importer or target is outside `vroot`, record an explicit
                // relative import override so core resolves the edge without shifting `vroot`.
                if !target_fs.starts_with(&vroot) || !fs_path.starts_with(&vroot) {
                    if target_fs.is_file() {
                        let target_vkey = assign_key(
                            &target_fs,
                            &vroot,
                            pkg_ctx,
                            &mut path_to_vkey,
                            &mut ext_fs_keys,
                        );
                        pkg_ctx
                            .relative_import_overrides
                            .insert((from_vkey.clone(), import.path.clone()), target_vkey);
                    }
                }
            }
        }
    }

    let files: Vec<LoadedSource> = raw_files
        .into_iter()
        .map(|(path, source)| {
            let virtual_path = path_to_vkey
                .get(&path)
                .cloned()
                .unwrap_or_else(|| to_virtual_path(&vroot, &path));
            LoadedSource {
                virtual_path,
                path,
                source,
            }
        })
        .collect();
    let entry_rel = files.first().map(|f| f.virtual_path.clone());
    Ok((vroot, entry_rel, files, ext_fs_keys))
}

#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
fn load_graph_with_overlays(
    workspace_root: Option<&Path>,
    overlays: &[(PathBuf, String)],
    extra_virtual: &[(String, String)],
    follow_doc_links: bool,
    frontends: &[Arc<dyn DocumentFrontend + Send + Sync>],
    strict_packages: bool,
) -> (PathBuf, Vec<LoadedSource>) {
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

    let frontend_refs: Vec<&dyn DocumentFrontend> = frontends
        .iter()
        .map(|f| f.as_ref() as &dyn DocumentFrontend)
        .collect();

    while let Some(rel) = queue.pop_front() {
        let Some(source) = by_rel.get(&rel).map(|f| Arc::clone(&f.source)) else {
            continue;
        };
        let parsed = parse_file_with_frontends(&rel, &source, &frontend_refs);
        let mut refs: Vec<String> = Vec::new();
        for decl in &parsed.program.root.declarations {
            match decl {
                Decl::Import(import) => {
                    if !strict_packages
                        || import.path.starts_with("./")
                        || import.path.starts_with("../")
                    {
                        refs.push(import.path.clone());
                    }
                }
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

    (vroot, by_rel.into_values().collect())
}

#[allow(clippy::too_many_arguments)]
fn load_shared_modules_from_resources<R: Resources + ?Sized>(
    resources: &R,
    logical_root: Option<&Path>,
    base_paths: &[PathBuf],
    import_seeds: &[(&Path, &str)],
    required_seeds: &[PathBuf],
    package_context: &PackageImportContext,
    inline_sources: &[(String, Arc<str>)],
    extra_virtual_keys: &[&str],
    frontends: &[&dyn DocumentFrontend],
) -> Result<(PathBuf, Vec<LoadedSource>, PackageImportContext), CompileError> {
    let mut all_paths: Vec<PathBuf> = Vec::with_capacity(1 + base_paths.len());
    all_paths.push(resources.root().to_path_buf());
    all_paths.extend(base_paths.iter().cloned());

    let mut raw_modules: Vec<(PathBuf, Arc<str>)> = Vec::new();
    let mut visited: HashSet<PathBuf> = HashSet::new();
    let mut queue: VecDeque<PathBuf> = VecDeque::new();
    let mut required_set: HashSet<PathBuf> = HashSet::new();
    let mut doc_pkg_seeds: Vec<String> = Vec::new();
    let mut rel_edges: Vec<(PathBuf, String, PathBuf)> = Vec::new();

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
            if !package_context.strict_packages
                || import_path.starts_with("./")
                || import_path.starts_with("../")
            {
                let target_fs = normalize(&parent.join(&import_path));
                rel_edges.push((normalize(doc_path), import_path.clone(), target_fs.clone()));
                if visited.insert(target_fs.clone()) {
                    queue.push_back(target_fs);
                }
            }
            if !import_path.starts_with("./") && !import_path.starts_with("../") {
                doc_pkg_seeds.push(import_path);
            }
        }
    }

    while let Some(target_fs) = queue.pop_front() {
        let bytes = match resources.read(&target_fs) {
            Ok(bytes) => bytes,
            Err(err) => {
                if required_set.contains(&target_fs) {
                    return Err(CompileError::io(format!(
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
                    return Err(CompileError::io(format!(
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
            if let Decl::Import(import) = decl
                && (!package_context.strict_packages
                    || import.path.starts_with("./")
                    || import.path.starts_with("../"))
            {
                let next_fs = normalize(&parent.join(&import.path));
                rel_edges.push((target_fs.clone(), import.path.clone(), next_fs.clone()));
                if visited.insert(next_fs.clone()) {
                    queue.push_back(next_fs);
                }
            }
        }
        raw_modules.push((target_fs, source_arc));
    }

    let vroot = if let Some(root) = logical_root {
        normalize(root)
    } else {
        common_root_dir(&all_paths)
    };
    let mut pkg_ctx = package_context.clone();
    let vkey_for = |path: &Path| -> String {
        if path.starts_with(&vroot) {
            to_virtual_path(&vroot, path)
        } else {
            let shared = common_root_dir(&[vroot.clone(), path.to_path_buf()]);
            to_virtual_path(&shared, path)
        }
    };
    let mut files: Vec<LoadedSource> = raw_modules
        .into_iter()
        .map(|(path, source)| {
            let virtual_path = vkey_for(&path);
            LoadedSource {
                virtual_path,
                path,
                source,
            }
        })
        .collect();
    let loaded_paths: HashSet<PathBuf> = files.iter().map(|f| f.path.clone()).collect();
    for (from_fs, raw_spec, target_fs) in rel_edges {
        if (!target_fs.starts_with(&vroot) || !from_fs.starts_with(&vroot))
            && loaded_paths.contains(&target_fs)
        {
            let from_key = vkey_for(&from_fs);
            let target_key = vkey_for(&target_fs);
            pkg_ctx
                .relative_import_overrides
                .insert((from_key, raw_spec), target_key);
        }
    }
    expand_package_imports(
        &mut files,
        &pkg_ctx,
        inline_sources,
        extra_virtual_keys,
        &doc_pkg_seeds,
        frontends,
    );
    Ok((vroot, files, pkg_ctx))
}

fn expand_package_imports(
    files: &mut Vec<LoadedSource>,
    package_context: &PackageImportContext,
    inline_sources: &[(String, Arc<str>)],
    extra_virtual_keys: &[&str],
    extra_doc_pkg_specs: &[String],
    frontends: &[&dyn DocumentFrontend],
) {
    if inline_sources.is_empty() && extra_virtual_keys.is_empty() {
        return;
    }
    let inline_map: HashMap<&str, &Arc<str>> = inline_sources
        .iter()
        .map(|(k, v)| (k.as_str(), v))
        .collect();
    let mut visited: HashSet<String> = files.iter().map(|f| f.virtual_path.clone()).collect();
    let mut queue: VecDeque<String> = VecDeque::new();

    for &key in extra_virtual_keys {
        if inline_map.contains_key(key) && visited.insert(key.to_owned()) {
            queue.push_back(key.to_owned());
        }
    }

    for spec in extra_doc_pkg_specs {
        if let Ok(canon_key) = package_context.resolve_import("", spec)
            && inline_map.contains_key(canon_key.as_str())
            && visited.insert(canon_key.clone())
        {
            queue.push_back(canon_key);
        }
    }

    for file in files.iter() {
        let parsed = parse_file_with_frontends(&file.virtual_path, &file.source, frontends);
        for decl in &parsed.program.root.declarations {
            if let Decl::Import(import) = decl
                && let Ok(canon_key) =
                    package_context.resolve_import(&file.virtual_path, &import.path)
                && inline_map.contains_key(canon_key.as_str())
                && visited.insert(canon_key.clone())
            {
                queue.push_back(canon_key);
            }
        }
    }

    while let Some(canon_key) = queue.pop_front() {
        let Some(&source) = inline_map.get(canon_key.as_str()) else {
            continue;
        };
        let parsed = parse_file_with_frontends(&canon_key, source, frontends);
        for decl in &parsed.program.root.declarations {
            if let Decl::Import(import) = decl
                && let Ok(next_key) =
                    package_context.resolve_import(&canon_key, &import.path)
                && inline_map.contains_key(next_key.as_str())
                && visited.insert(next_key.clone())
            {
                queue.push_back(next_key);
            }
        }
        files.push(LoadedSource {
            path: PathBuf::from(&canon_key),
            virtual_path: canon_key,
            source: Arc::clone(source),
        });
    }
}

fn should_skip_dir_name(name: &str) -> bool {
    name.starts_with('.') || name == "target"
}

fn walk_resource_files(
    resources: &dyn Resources,
    dir: &Path,
    out: &mut BTreeSet<String>,
) -> Result<(), CompileError> {
    let entries = match resources.entries_with_kind(dir) {
        Ok(entries) => entries,
        Err(ResourceError::NotFound(_)) => return Ok(()),
        Err(err) => return Err(CompileError::from(err)),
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
                out.insert(to_virtual_path(resources.root(), &entry.path));
            }
            None => {}
        }
    }
    Ok(())
}

fn collect_not_sources(resources: &dyn Resources) -> Result<Vec<(String, String)>, CompileError> {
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

fn glob_resources(resources: &dyn Resources, pattern: &str) -> Result<Vec<String>, CompileError> {
    let matcher = globset::GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .and_then(|glob| {
            let mut set = globset::GlobSetBuilder::new();
            set.add(glob);
            set.build()
        })
        .map_err(|err| CompileError::io(format!("invalid glob `{pattern}`: {err}")))?;

    let mut files = BTreeSet::new();
    walk_resource_files(resources, resources.root(), &mut files)?;
    Ok(files
        .into_iter()
        .filter(|rel| matcher.is_match(rel))
        .collect())
}

/// Extract all normalized virtual paths referenced by `#import` declarations
/// (and optionally Markdown document links) in `source`.
#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
pub fn extract_file_refs(rel: &str, source: &str, follow_doc_links: bool) -> BTreeSet<String> {
    let parsed = parse_file_with_frontends(rel, source, &[]);
    let mut raw_refs: Vec<String> = Vec::new();
    for decl in &parsed.program.root.declarations {
        match decl {
            Decl::Import(import) => raw_refs.push(import.path.clone()),
            Decl::Function(func) if follow_doc_links && !rel.ends_with(".not") => {
                if let Some(body) = &func.body {
                    collect_link_paths(body, &mut raw_refs);
                }
            }
            _ => {}
        }
    }
    let mut resolved = BTreeSet::new();
    for raw in raw_refs {
        if let Ok(target) = resolve_import_path(rel, &raw) {
            resolved.insert(target);
        }
    }
    resolved
}

#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
fn collect_link_paths(expr: &Expr, out: &mut Vec<String>) {
    match &expr.kind {
        ExprKind::BlockLiteral(blocks) => {
            for b in blocks {
                collect_block_link_paths(b, out);
            }
        }
        ExprKind::Document { body, .. } | ExprKind::AttachAttrs(_, body) => {
            collect_link_paths(body, out)
        }
        _ => {}
    }
}

#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
fn collect_block_link_paths(block: &BlockPiece, out: &mut Vec<String>) {
    match block {
        BlockPiece::Paragraph { inlines, .. } | BlockPiece::Heading { title: inlines, .. } => {
            for inl in inlines {
                collect_inline_link_paths(inl, out);
            }
        }
        BlockPiece::List { items, .. } => {
            for item in items {
                for b in &item.blocks {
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

#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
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
                if notist_core::has_document_extension(path_part) {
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
    use notist_core::Inline;

    #[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
    #[test]
    fn notist_markdown_extensions_work_in_directories_and_linked_documents() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let source = "[One](./one.nmd#first) and [Two](two.notmd) and [asset](pic.png)";
        std::fs::write(root.join("index.md"), source).unwrap();
        std::fs::write(root.join("one.nmd"), "# First").unwrap();
        std::fs::write(root.join("two.notmd"), "# Second").unwrap();
        std::fs::write(root.join("pic.png"), b"image").unwrap();
        let compiled = Engine::new().compile_file(root).unwrap();
        for path in ["one.nmd", "two.notmd"] {
            compiled.eval_doc(path).unwrap();
        }
        assert_eq!(
            extract_file_refs("index.md", source, true),
            BTreeSet::from(["one.nmd".into(), "two.notmd".into()])
        );
    }

    #[test]
    fn engine_supports_one_shot_eval_typed_calls_prepared_fn_and_limits() {
        let engine = Engine::new();

        // One-shot Markdown document evaluation
        let doc = engine.eval_doc("# Hello *Notist*\n\nBody text.").unwrap();
        assert!(doc.plain_text().contains("Hello Notist"));

        // One-shot standalone expression evaluation
        let n: i64 = engine.eval_expr("let x = 20; x + 22").unwrap();
        assert_eq!(n, 42);

        // Compile pure `.not` module, call with tuple args + typed return, and prepare
        let compiled = engine
            .compile_sources(&[(
                "lib.not",
                r#"
                fn greet(who: String, loud: Bool = false) -> Inline {
                    if loud { [Hi, #strong[#text(who)]!] } else { [Hi, #text(who)] }
                }
                fn countdown(n: Int) -> Int {
                    if n <= 0 { 0 } else { countdown(n - 1) }
                }
                "#,
            )])
            .unwrap();

        let inl: Inline = compiled.call("lib.not", "greet", ("Notist", true)).unwrap();
        assert_eq!(inl.plain_text(), "Hi, Notist!");

        let prepared = compiled.prepare("lib.not", "greet").unwrap();
        let inl2: Inline = prepared.call(("World",)).unwrap();
        assert_eq!(inl2.plain_text(), "Hi, World");

        // Sandbox step budget enforcement
        let err = compiled
            .with_limits(EvalLimits {
                max_call_depth: 64,
                max_steps: Some(10),
            })
            .call::<i64>("lib.not", "countdown", (10_i64,))
            .unwrap_err();
        assert_eq!(err, EvalError::StepLimitExceeded);
    }

    #[test]
    fn engine_supports_resources_replacements_standalone_docs_and_unified_diagnostics() {
        let mut mem = MemoryResources::new(PathBuf::from("/virtual"));
        mem.insert(
            "custom/math.not",
            "fn math<C: Type = Inline>(text: String) -> C where C == Inline || C == Block;\n",
        );
        mem.insert(
            "lib.not",
            "fn greet(who: String) -> Inline { [Hi, #text(who)!] }\n",
        );

        let engine = Engine::with_resources(Arc::new(mem)).with_replacements([ReplacementSpec {
            from_module: "notist".into(),
            from_name: "math".into(),
            to_module: "custom/math.not".into(),
            to_name: "math".into(),
        }]);

        let compiled = engine.compile_all().unwrap();
        let doc = compiled
            .compile_doc("a.md", "#import \"./lib.not\" as lib\n\n#lib.greet(\"Notist\") and $x+1$.\n")
            .unwrap();
        let block = doc.eval().unwrap();
        assert!(block.plain_text().contains("Hi, Notist!"));

        // Unified structured diagnostics on type error
        let err = compiled
            .compile_doc("bad.md", "#import \"./lib.not\" as lib\n#lib.greet(42)\n")
            .unwrap_err();
        assert_eq!(err.diagnostics().len(), 1);
        assert_eq!(err.diagnostics()[0].module(), "bad.md");
        assert_eq!(err.diagnostics()[0].phase(), DiagnosticPhase::Type);
        assert!(err.diagnostics()[0].message().contains("String"));

        // Unified IDE analysis
        let analysis = engine.analyze_sources(&[(
            "bad.md",
            "#import \"./lib.not\" as lib\n#lib.greet(42)\n",
        )]);
        assert_eq!(analysis.diagnostics().len(), 1);
        assert_eq!(analysis.diagnostics()[0].module(), "bad.md");
        assert_eq!(analysis.diagnostics()[0].phase(), DiagnosticPhase::Type);
    }
}
