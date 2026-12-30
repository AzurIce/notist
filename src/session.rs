//! Stateful, `comemo`-backed incremental workspace session shared by both
//! `notist lsp` and live-preview editors (Native & WASM).
//!
//! `WorkspaceSession` tracks in-memory source & data files using globally
//! unique revision IDs (`VersionedStr`) and delegates transitive dependency
//! tracking to [`comemo`]:
//! - Editing a `.md` paragraph never recompiles `.not` modules, never
//!   re-analyzes unrelated `.md` documents in the Vault, and never
//!   re-evaluates unchanged widget snippets (even when byte/line offsets shift!).
//! - Editing a `.not` module, `Notist.toml` replacements, or a `DataHost` file
//!   automatically invalidates only the queries and widgets that actually read
//!   that input.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use comemo::{Track, Tracked, memoize, track};
use notist_core::{
    Block, CheckedDocument, CheckedProject, CoreDiagnostic, DOCUMENT_FRONTEND_EXTENSIONS, Data,
    DataHost, Decl, DiagnosticPhase, DocumentError, EditorDocument, EvalLimits, ExecutionError,
    Import, LineIndex, LinkKind, Module, ModuleOrigin, PackageId, PackageImportContext,
    ParseResult, ProjectDiagnosticKind, ReplacementErrorKind, ReplacementSpec, ResourcePath,
    ResourceRoot, Span, TypeError, Utf16OffsetMap, Utf16Range, WidgetSlotKind, WidgetValue,
    WikiLinkResolution, check_project_with_context, format_replacement_error,
    has_document_extension, heading_slug,
    ide::{
        CompletionCandidate, CompletionKind, DefinitionTarget, DocumentSummary, DocumentSymbol,
        HoverInfo, LinkWarning, SemanticToken, SharedIdeModules, SignatureHelpInfo,
        SingleDocAnalysis, StaticLink, SymbolKind, WorkspaceAnalysis, check_document_images,
        check_document_links_with_extensions, check_document_paths_with_context,
        extract_document_summary_with_context, is_valid_anchor_id, is_valid_ident,
        relative_posix_path, resolve_local_link_target,
    },
    normalize_module_key, normalize_path, parse_document, parse_file,
    parse_markdown_editor_decor, resolve_document_anchor, resolve_wikilink_target,
    resolve_wikilink_target_with_extensions, shortest_unique_wikilink,
    shortest_unique_wikilink_with_extensions, split_wikilink_raw,
    strip_document_extension_with,
};

static NEXT_FILE_REV: AtomicU64 = AtomicU64::new(1);

fn next_global_rev() -> u64 {
    NEXT_FILE_REV.fetch_add(1, Ordering::Relaxed)
}

/// Immutable file snapshot whose `Hash`/`Eq` compare only its globally unique
/// revision ID so `comemo` constraint validation is O(1).
#[derive(Debug, Clone)]
struct VersionedStr {
    rev: u64,
    text: Arc<str>,
}

impl PartialEq for VersionedStr {
    fn eq(&self, other: &Self) -> bool {
        self.rev == other.rev
    }
}

impl Eq for VersionedStr {}

impl Hash for VersionedStr {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.rev.hash(state);
    }
}

/// Immutable snapshot of active `Notist.toml` replacement specifications keyed
/// by globally unique revision ID for O(1) `comemo` validation.
#[derive(Debug, Clone)]
struct VersionedReplacements {
    rev: u64,
    specs: Arc<[ReplacementSpec]>,
}

impl Default for VersionedReplacements {
    fn default() -> Self {
        Self {
            rev: next_global_rev(),
            specs: Arc::from([]),
        }
    }
}

impl PartialEq for VersionedReplacements {
    fn eq(&self, other: &Self) -> bool {
        self.rev == other.rev
    }
}

impl Eq for VersionedReplacements {}

impl Hash for VersionedReplacements {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.rev.hash(state);
    }
}

#[derive(Debug, Clone)]
struct VersionedPackageContext {
    rev: u64,
    ctx: Arc<PackageImportContext>,
}

impl Default for VersionedPackageContext {
    fn default() -> Self {
        Self {
            rev: next_global_rev(),
            ctx: Arc::new(PackageImportContext::default()),
        }
    }
}

impl PartialEq for VersionedPackageContext {
    fn eq(&self, other: &Self) -> bool {
        self.rev == other.rev
    }
}

impl Eq for VersionedPackageContext {}

impl Hash for VersionedPackageContext {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.rev.hash(state);
    }
}

struct WorkspaceWorld {
    files: BTreeMap<String, VersionedStr>,
    package_data: BTreeMap<(PackageId, String), VersionedStr>,
    manifest_rev: u64,
    replacements: VersionedReplacements,
    package_context: VersionedPackageContext,
}

impl Default for WorkspaceWorld {
    fn default() -> Self {
        Self {
            files: BTreeMap::new(),
            package_data: BTreeMap::new(),
            manifest_rev: next_global_rev(),
            replacements: VersionedReplacements::default(),
            package_context: VersionedPackageContext::default(),
        }
    }
}

#[track]
impl WorkspaceWorld {
    fn file(&self, path: &str) -> Option<VersionedStr> {
        self.files.get(path).cloned()
    }

    fn package_data(&self, pkg: &PackageId, rel: &str) -> Option<VersionedStr> {
        self.package_data.get(&(pkg.clone(), rel.to_owned())).cloned()
    }

    fn all_source_paths(&self) -> Arc<[String]> {
        let _ = self.manifest_rev;
        let paths: Vec<String> = self
            .files
            .keys()
            .filter(|p| crate::is_workspace_source_path(p))
            .cloned()
            .collect();
        Arc::from(paths)
    }

    fn all_workspace_files(&self) -> Arc<[String]> {
        let _ = self.manifest_rev;
        let _ = self.package_context.rev;
        let pkg_ctx = &self.package_context.ctx;
        let paths: Vec<String> = self
            .files
            .keys()
            .filter(|p| !pkg_ctx.is_external_or_builtin_module(p))
            .cloned()
            .collect();
        Arc::from(paths)
    }

    fn replacements(&self) -> VersionedReplacements {
        self.replacements.clone()
    }

    fn package_context(&self) -> VersionedPackageContext {
        self.package_context.clone()
    }
}

fn parse_source_file(path: &str, source: &str) -> ParseResult {
    if path.ends_with(".not") {
        parse_file(path, source)
    } else {
        parse_document(source)
    }
}

/// Result of evaluating a single live-preview widget slot in a document.
#[derive(Debug, Clone)]
pub struct EvaluatedWidget {
    pub slot_id: u32,
    pub kind: WidgetSlotKind,
    pub is_block: bool,
    pub byte_span: Span,
    pub range: Utf16Range,
    pub value: Result<WidgetValue, String>,
}

/// Complete warm-path widget evaluation result for a single document.
#[derive(Debug, Clone, Default)]
pub struct DocumentWidgets {
    pub widgets: Vec<EvaluatedWidget>,
    /// Normalized relative `.not` import paths referenced by the document (or
    /// its transitive imports) that are not yet present in the session.
    pub missing_imports: Vec<String>,
    /// Normalized relative data paths requested by `read_json`/`read_text`
    /// that are not yet present in the session.
    pub missing_data: Vec<String>,
    /// Workspace data paths observed during evaluation.
    pub observed_workspace_reads: Vec<String>,
    /// Package data `(PackageId, rel_path)` files observed during evaluation (`D6`).
    pub observed_package_reads: Vec<(PackageId, String)>,
}

/// Complete full-document evaluation result for preview rendering.
#[derive(Debug, Clone)]
pub struct EvaluatedDocument {
    pub value: Result<Block, String>,
    /// Normalized relative `.not` import paths referenced by the document (or
    /// its transitive imports) that are not yet present in the session.
    pub missing_imports: Vec<String>,
    /// Normalized relative data paths requested by `read_json`/`read_text`
    /// that are not yet present in the session.
    pub missing_data: Vec<String>,
    /// Workspace data paths observed during evaluation.
    pub observed_workspace_reads: Vec<String>,
    /// Package data `(PackageId, rel_path)` files observed during evaluation (`D6`).
    pub observed_package_reads: Vec<(PackageId, String)>,
}

/// Stage selection flags for [`WorkspaceSession::inspect_document_with_loader`]
/// and [`WorkspaceSession::inspect_transient_document_with_loader`].
#[derive(Debug, Clone, Copy, Default)]
pub struct InspectOptions {
    pub include_lowered: bool,
    pub include_evaluated: bool,
}

/// Phase that produced an [`InspectDiagnostic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectDiagnosticPhase {
    Parse,
    Type,
    Replacement,
    Eval,
}

impl InspectDiagnosticPhase {
    /// Diagnostic source string reported by `notist lsp`.
    pub fn lsp_source(self) -> &'static str {
        match self {
            Self::Parse => "notc:parse",
            Self::Type => "notc:type",
            Self::Replacement => "notist:replacement",
            Self::Eval => "notc:eval",
        }
    }
}

/// Structured diagnostic emitted during multi-stage document inspection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectDiagnostic {
    pub module: String,
    pub span: Span,
    pub severity: DiagnosticSeverity,
    pub phase: InspectDiagnosticPhase,
    pub message: String,
}

/// Multi-stage inspection snapshot for a single document (AST, lowered IR,
/// evaluated Content IR, and structured diagnostics), reusing
/// [`WorkspaceSession`]'s incremental `comemo` shared-project cache.
pub struct InspectedDocument {
    pub source: Arc<str>,
    pub module: Module,
    pub checked_project: Option<Arc<CheckedProject>>,
    pub checked_document: Option<CheckedDocument>,
    pub evaluated: Option<Block>,
    pub diagnostics: Vec<InspectDiagnostic>,
    pub missing_imports: Vec<String>,
    pub missing_data: Vec<String>,
    pub observed_workspace_reads: Vec<String>,
    pub observed_package_reads: Vec<(PackageId, String)>,
}

#[derive(Default)]
struct LoadedDataSnapshot {
    workspace: BTreeMap<String, Arc<str>>,
    packages: BTreeMap<(PackageId, String), Arc<str>>,
}

/// A cross-workspace reference or Markdown backlink location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceLocation {
    pub module: String,
    pub span: Span,
}

/// A flattened workspace-wide symbol returned for `workspace/symbol`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSymbolItem {
    pub module: String,
    pub name: String,
    pub detail: Option<String>,
    pub kind: SymbolKind,
    pub span: Span,
    pub container_name: Option<String>,
}

/// Range and current text of a renameable symbol returned by `prepareRename`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepareRenameInfo {
    pub span: Span,
    pub placeholder: String,
}

/// A single byte-span replacement edit in a workspace file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextReplacement {
    pub module: String,
    pub span: Span,
    pub new_text: String,
}

/// Severity of a unified workspace diagnostic (shared by `notist check` and `notist lsp`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiagnosticSeverity {
    Error,
    Warning,
}

/// Origin category of a unified workspace diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WorkspaceDiagnosticKind {
    Parse,
    Type,
    Link,
    Image,
    Path,
    Replacement,
}

impl WorkspaceDiagnosticKind {
    /// Short code label rendered by `notist check` (`codespan-reporting`).
    pub fn cli_code(self) -> &'static str {
        match self {
            Self::Parse => "syntax",
            Self::Type => "type",
            Self::Link => "link",
            Self::Image => "image",
            Self::Path => "path",
            Self::Replacement => "replacement",
        }
    }

    /// Diagnostic source string reported by `notist lsp`.
    pub fn lsp_source(self) -> &'static str {
        match self {
            Self::Parse => "notc:parse",
            Self::Type => "notc:type",
            Self::Link => "notist:link",
            Self::Image => "notist:image",
            Self::Path => "notist:path",
            Self::Replacement => "notist:replacement",
        }
    }
}

/// Unified static diagnostic emitted by [`WorkspaceSession`] and consumed
/// identically by both `notist check` and `notist lsp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceDiagnostic {
    pub module: String,
    pub span: Span,
    pub severity: DiagnosticSeverity,
    pub kind: WorkspaceDiagnosticKind,
    pub message: String,
}

/// A quick-fix code action suggestion (e.g. auto-import for an unresolved symbol).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeActionSuggestion {
    pub title: String,
    pub is_preferred: bool,
    pub edits: Vec<TextReplacement>,
}

/// Incremental, pure-memory workspace session backed by [`comemo`].
pub struct WorkspaceSession {
    world: WorkspaceWorld,
    mounted_notist_modules: BTreeMap<String, Arc<str>>,
    widget_limits: EvalLimits,
    evict_age: usize,
}

impl Default for WorkspaceSession {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspaceSession {
    pub fn new() -> Self {
        Self {
            world: WorkspaceWorld::default(),
            mounted_notist_modules: BTreeMap::new(),
            widget_limits: EvalLimits {
                max_call_depth: 64,
                max_steps: Some(100_000),
            },
            evict_age: 64,
        }
    }

    /// Override the sandbox execution limits used for live-preview widget evaluation.
    pub fn with_widget_limits(mut self, limits: EvalLimits) -> Self {
        self.widget_limits = limits;
        self
    }

    /// Mount a virtual `.not` module under the built-in `"notist"` package.
    /// Mounted modules are preserved across [`Self::set_package_context`] calls.
    pub fn mount_notist_module(&mut self, rel_path: &str, source: impl Into<Arc<str>>) -> bool {
        let Some(norm) = normalize_path(rel_path) else {
            return false;
        };
        let src: Arc<str> = source.into();
        if self
            .mounted_notist_modules
            .get(&norm)
            .is_some_and(|existing| existing.as_ref() == src.as_ref())
        {
            return false;
        }
        self.mounted_notist_modules.insert(norm.clone(), Arc::clone(&src));
        let mut ctx = (*self.world.package_context.ctx).clone();
        ctx.mount_notist_module(&norm, src);
        self.world.package_context = VersionedPackageContext {
            rev: next_global_rev(),
            ctx: Arc::new(ctx),
        };
        true
    }

    /// Mount multiple virtual `(rel_path, source)` `.not` modules under `"notist"`.
    pub fn mount_notist_modules<P, S>(
        &mut self,
        modules: impl IntoIterator<Item = (P, S)>,
    ) -> bool
    where
        P: AsRef<str>,
        S: Into<Arc<str>>,
    {
        let mut changed = false;
        for (rel_path, source) in modules {
            if self.mount_notist_module(rel_path.as_ref(), source) {
                changed = true;
            }
        }
        changed
    }

    /// Look up the source of a mounted virtual `"notist"` module by its canonical
    /// module key (e.g. `"notist/ssg/lib.not"` or `"notist/ssg/book.not"`).
    pub fn notist_module_source(&self, module_key: &str) -> Option<Arc<str>> {
        self.world
            .package_context
            .ctx
            .notist_module_source(module_key)
            .cloned()
    }

    /// Update active `Notist.toml` declaration replacement specifications.
    /// Returns `true` if the effective replacement list changed.
    pub fn set_replacements(&mut self, specs: Vec<ReplacementSpec>) -> bool {
        if self.world.replacements.specs.as_ref() == specs.as_slice() {
            return false;
        }
        self.world.replacements = VersionedReplacements {
            rev: next_global_rev(),
            specs: Arc::from(specs),
        };
        true
    }

    /// Update active package & builtin import context for this workspace.
    /// Any virtual `"notist"` modules mounted via [`Self::mount_notist_module`] /
    /// [`Self::mount_notist_modules`] are preserved automatically.
    /// Returns `true` if the effective context changed.
    pub fn set_package_context(&mut self, mut ctx: PackageImportContext) -> bool {
        for (rel_path, source) in &self.mounted_notist_modules {
            if !ctx.notist_modules.contains_key(rel_path) {
                ctx.mount_notist_module(rel_path, Arc::clone(source));
            }
        }
        if self.world.package_context.ctx.as_ref() == &ctx {
            return false;
        }
        self.world.package_context = VersionedPackageContext {
            rev: next_global_rev(),
            ctx: Arc::new(ctx),
        };
        true
    }

    /// Return the current monotonic revision of the active [`PackageImportContext`].
    /// Remains unchanged when structurally equivalent contexts are passed to
    /// [`Self::set_package_context`] (`D6`).
    pub fn package_context_revision(&self) -> u64 {
        self.world.package_context.rev
    }

    /// Return a shared handle to the active [`PackageImportContext`].
    pub fn package_context(&self) -> &Arc<PackageImportContext> {
        &self.world.package_context.ctx
    }

    /// Insert or update a tracked package data file (`read_text`/`read_json`)
    /// so `comemo` invalidates ONLY evaluations that read `(pkg, rel)` (`D6`).
    /// Returns `true` if the stored text actually changed.
    pub fn set_package_data(
        &mut self,
        pkg: &PackageId,
        rel: &str,
        content: impl Into<Arc<str>>,
    ) -> bool {
        let Some(norm_rel) = normalize_path(rel) else {
            return false;
        };
        let key = (pkg.clone(), norm_rel);
        let text: Arc<str> = content.into();
        if let Some(existing) = self.world.package_data.get(&key)
            && existing.text.as_ref() == text.as_ref()
        {
            return false;
        }
        self.world.package_data.insert(
            key,
            VersionedStr {
                rev: next_global_rev(),
                text,
            },
        );
        true
    }

    /// Remove a tracked package data file entry (e.g. when deleted on disk).
    pub fn remove_package_data(&mut self, pkg: &PackageId, rel: &str) -> bool {
        let Some(norm_rel) = normalize_path(rel) else {
            return false;
        };
        self.world
            .package_data
            .remove(&(pkg.clone(), norm_rel))
            .is_some()
    }

    /// Return `true` iff `module` belongs to a writable origin (`Workspace` or
    /// local `path+` package). Built-in `"notist"` virtual modules and Git
    /// snapshots (`git+...`) are strictly read-only (`L5`).
    pub fn is_module_writable(&self, module: &str) -> bool {
        let norm = normalize_virtual_path(module);
        let ctx = &self.world.package_context.ctx;
        if let Some(origin) = ctx.module_origin(&norm) {
            return match origin {
                ModuleOrigin::Workspace { .. } => true,
                ModuleOrigin::Builtin { .. } => false,
                ModuleOrigin::Package { package_id, .. } => {
                    package_id.as_str().starts_with("path+")
                }
            };
        }
        if ctx.is_builtin_module(&norm) || norm.starts_with("git+") {
            return false;
        }
        true
    }

    /// Insert or update a file (source or data) by relative POSIX path.
    /// Returns `true` if the content actually changed.
    pub fn set_file(&mut self, path: &str, content: impl Into<Arc<str>>) -> bool {
        let norm = normalize_virtual_path(path);
        let text: Arc<str> = content.into();
        if let Some(existing) = self.world.files.get(&norm) {
            if existing.text.as_ref() == text.as_ref() {
                return false;
            }
            self.world.files.insert(
                norm,
                VersionedStr {
                    rev: next_global_rev(),
                    text,
                },
            );
            true
        } else {
            self.world.files.insert(
                norm,
                VersionedStr {
                    rev: next_global_rev(),
                    text,
                },
            );
            self.world.manifest_rev = next_global_rev();
            true
        }
    }

    /// Remove a file from the session. Returns `true` if it existed.
    pub fn remove_file(&mut self, path: &str) -> bool {
        let norm = normalize_virtual_path(path);
        if self.world.files.remove(&norm).is_some() {
            self.world.manifest_rev = next_global_rev();
            true
        } else {
            false
        }
    }

    /// Synchronize the session's file set with an exact snapshot of `(path, content)`
    /// entries, preserving revision IDs for unchanged files and removing stale paths.
    pub fn sync_files<P, S>(&mut self, entries: impl IntoIterator<Item = (P, S)>)
    where
        P: AsRef<str>,
        S: Into<Arc<str>>,
    {
        let mut live = BTreeSet::new();
        for (path, content) in entries {
            let norm = normalize_virtual_path(path.as_ref());
            live.insert(norm.clone());
            self.set_file(&norm, content);
        }
        let stale: Vec<String> = self
            .world
            .files
            .keys()
            .filter(|k| !live.contains(*k))
            .cloned()
            .collect();
        for path in stale {
            self.remove_file(&path);
        }
    }

    /// Synchronize only source files (code modules and documents), preserving
    /// non-source data files (e.g. `.json` / `.txt` loaded for `DataHost`) and
    /// revision IDs for unchanged source files.
    pub fn sync_source_files<P, S>(&mut self, entries: impl IntoIterator<Item = (P, S)>)
    where
        P: AsRef<str>,
        S: Into<Arc<str>>,
    {
        let mut live = BTreeSet::new();
        for (path, content) in entries {
            let norm = normalize_virtual_path(path.as_ref());
            live.insert(norm.clone());
            self.set_file(&norm, content);
        }
        let stale: Vec<String> = self
            .world
            .files
            .keys()
            .filter(|k| crate::is_workspace_source_path(k) && !live.contains(*k))
            .cloned()
            .collect();
        for path in stale {
            self.remove_file(&path);
        }
    }

    /// Read the current in-memory source of a file.
    pub fn get_file(&self, path: &str) -> Option<Arc<str>> {
        let norm = normalize_virtual_path(path);
        self.world.files.get(&norm).map(|v| Arc::clone(&v.text))
    }

    /// Check whether a file (source or data) is present in this session.
    pub fn has_file(&self, path: &str) -> bool {
        let norm = normalize_virtual_path(path);
        self.world.files.contains_key(&norm)
    }

    /// Return all registered workspace source paths in sorted order.
    pub fn source_paths(&self) -> Vec<String> {
        self.world
            .files
            .keys()
            .filter(|p| crate::is_workspace_source_path(p))
            .cloned()
            .collect()
    }

    /// Return all normalized workspace file paths in sorted order, strictly
    /// excluding canonical external/builtin package module keys.
    pub fn workspace_files(&self) -> Vec<String> {
        let pkg_ctx = &self.world.package_context.ctx;
        self.world
            .files
            .keys()
            .filter(|p| !pkg_ctx.is_external_or_builtin_module(p))
            .cloned()
            .collect()
    }

    /// Resolve a static Markdown or WikiLink from `from_path` against this
    /// workspace's registered files, returning `Some((target_rel, anchor))`
    /// when uniquely resolved.
    pub fn resolve_static_link_target(
        &self,
        from_path: &str,
        link: &StaticLink,
    ) -> Option<(String, Option<String>)> {
        let norm = normalize_virtual_path(from_path);
        match link.kind {
            LinkKind::Markdown => resolve_local_link_target(&norm, &link.target)?.ok(),
            LinkKind::WikiLink => {
                let ws_files = self.workspace_files();
                match resolve_wikilink_target(&norm, &link.target, &ws_files) {
                    WikiLinkResolution::Resolved { target, anchor } => Some((target, anchor)),
                    _ => None,
                }
            }
        }
    }

    /// Return normalized relative `.not` import paths reachable from `path`
    /// that have not yet been loaded into this session.
    pub fn list_missing_imports(&self, path: &str) -> Vec<String> {
        let norm = normalize_virtual_path(path);
        let tracked = self.world.track();
        let (_, missing) = collect_not_closure(tracked, &norm);
        missing
    }

    /// Return the cached [`LineIndex`] for `path`.
    pub fn line_index(&self, path: &str) -> Option<Arc<LineIndex>> {
        let norm = normalize_virtual_path(path);
        memo_line_index(self.world.track(), &norm)
    }

    /// Return the cached [`Utf16OffsetMap`] for `path`.
    pub fn utf16_map(&self, path: &str) -> Option<Arc<Utf16OffsetMap>> {
        let norm = normalize_virtual_path(path);
        memo_editor_decor(self.world.track(), &norm).map(|c| Arc::clone(&c.utf16_map))
    }

    /// Return the memoized lightweight [`DocumentSummary`] (imports, outline,
    /// static anchors, and static links) for `path`.
    pub fn document_summary(&self, path: &str) -> Option<Arc<DocumentSummary>> {
        let norm = normalize_virtual_path(path);
        memo_document_summary(self.world.track(), &norm)
    }

    /// Hot path: return UTF-16 source-mapped [`EditorDocument`] for `path`.
    pub fn editor_decors(&self, path: &str) -> Option<Arc<EditorDocument<Utf16Range>>> {
        let norm = normalize_virtual_path(path);
        memo_editor_decor(self.world.track(), &norm).map(|c| Arc::clone(&c.utf16_doc))
    }

    /// Per-file incremental static diagnostics (syntax + type) for `path`.
    ///
    /// - For a document, analyzes only `path` against its transitive
    ///   `.not` closure via [`SharedIdeModules::analyze_document`], never
    ///   touching unrelated documents in the workspace.
    /// - For `.not`: analyzes only `path`'s transitive `.not` closure.
    pub fn file_diagnostics(&self, path: &str) -> Vec<CoreDiagnostic> {
        let norm = normalize_virtual_path(path);
        if !self.world.files.contains_key(&norm) {
            return Vec::new();
        }
        let tracked = self.world.track();
        if norm.ends_with(".not") {
            let shared = shared_ide_for_not_file(tracked, &norm);
            shared
                .diagnostics_for(&norm)
                .into_iter()
                .cloned()
                .collect()
        } else {
            memo_single_doc_analysis(tracked, &norm)
                .map(|a| a.diagnostics().to_vec())
                .unwrap_or_default()
        }
    }

    /// Per-file incremental static link & anchor warnings for `path`.
    ///
    /// `extra_exists` is queried only when a local link points to a path not
    /// registered as a source file in this session (e.g. a local PDF or image
    /// on disk).
    pub fn file_link_warnings(
        &self,
        path: &str,
        extra_exists: impl Fn(&str) -> bool,
    ) -> Vec<LinkWarning> {
        self.file_link_warnings_with_options(
            path,
            &[],
            DOCUMENT_FRONTEND_EXTENSIONS,
            extra_exists,
        )
    }

    /// Parameterized version of [`Self::file_link_warnings`] accepting an
    /// explicit list of registered document frontend extensions.
    pub fn file_link_warnings_with_extensions(
        &self,
        path: &str,
        doc_extensions: &[&str],
        extra_exists: impl Fn(&str) -> bool,
    ) -> Vec<LinkWarning> {
        self.file_link_warnings_with_options(path, &[], doc_extensions, extra_exists)
    }

    /// Per-file link & anchor warnings supplying additional workspace-relative
    /// paths (e.g. non-source assets on disk) for cross-folder WikiLink resolution.
    pub fn file_link_warnings_with_options(
        &self,
        path: &str,
        extra_paths: &[String],
        doc_extensions: &[&str],
        extra_exists: impl Fn(&str) -> bool,
    ) -> Vec<LinkWarning> {
        let norm = normalize_virtual_path(path);
        if norm.ends_with(".not") {
            return Vec::new();
        }
        let tracked = self.world.track();
        let Some(summary) = memo_document_summary(tracked, &norm) else {
            return Vec::new();
        };
        if summary.links.is_empty() {
            return Vec::new();
        }

        let ws_files = self.workspace_files_with_extra(extra_paths);
        let mut target_summaries: HashMap<String, Arc<DocumentSummary>> = HashMap::new();
        for link in &summary.links {
            let resolved_target = match link.kind {
                LinkKind::Markdown => {
                    resolve_local_link_target(&norm, &link.target)
                        .and_then(|res| res.ok())
                        .map(|(t, _)| t)
                }
                LinkKind::WikiLink => match resolve_wikilink_target_with_extensions(
                    &norm,
                    &link.target,
                    &ws_files,
                    doc_extensions,
                ) {
                    WikiLinkResolution::Resolved { target, .. } => Some(target),
                    _ => None,
                },
            };
            if let Some(target_rel) = resolved_target
                && !target_summaries.contains_key(&target_rel)
                && !target_rel.ends_with(".not")
                && let Some(target_summary) = memo_document_summary(tracked, &target_rel)
            {
                target_summaries.insert(target_rel, target_summary);
            }
        }

        check_document_links_with_extensions(
            &norm,
            &summary.links,
            &ws_files,
            doc_extensions,
            |target_rel| target_summaries.get(target_rel).map(|s| &s.anchors),
            |target_rel| self.world.files.contains_key(target_rel) || extra_exists(target_rel),
        )
    }

    fn workspace_files_with_extra(&self, extra_paths: &[String]) -> Vec<String> {
        if extra_paths.is_empty() {
            return self.workspace_files();
        }
        let pkg_ctx = &self.world.package_context.ctx;
        let mut set: BTreeSet<String> = self
            .world
            .files
            .keys()
            .filter(|p| !pkg_ctx.is_external_or_builtin_module(p))
            .cloned()
            .collect();
        for extra in extra_paths {
            let norm_extra = normalize_virtual_path(extra);
            if !norm_extra.is_empty() && !pkg_ctx.is_external_or_builtin_module(&norm_extra) {
                set.insert(norm_extra);
            }
        }
        set.into_iter().collect()
    }

    /// Per-file incremental static image diagnostics for `path`.
    pub fn file_image_errors(
        &self,
        path: &str,
        extra_exists: impl Fn(&str) -> bool,
    ) -> Vec<LinkWarning> {
        let norm = normalize_virtual_path(path);
        if norm.ends_with(".not") {
            return Vec::new();
        }
        let tracked = self.world.track();
        let Some(summary) = memo_document_summary(tracked, &norm) else {
            return Vec::new();
        };
        if summary.images.is_empty() {
            return Vec::new();
        }
        check_document_images(&norm, &summary.images, |target_rel| {
            self.world.files.contains_key(target_rel) || extra_exists(target_rel)
        })
    }

    /// Check whether a workspace-relative path (file or directory) exists in
    /// this session or according to `extra_exists`.
    fn workspace_path_exists(&self, target_rel: &str, extra_exists: &impl Fn(&str) -> bool) -> bool {
        if target_rel.is_empty() {
            return true;
        }
        if !self
            .world
            .package_context
            .ctx
            .is_external_or_builtin_module(target_rel)
            && self.world.files.contains_key(target_rel)
        {
            return true;
        }
        let dir_prefix = format!("{target_rel}/");
        if self.world.files.keys().any(|k| {
            !self
                .world
                .package_context
                .ctx
                .is_external_or_builtin_module(k)
                && k.starts_with(&dir_prefix)
        }) {
            return true;
        }
        extra_exists(target_rel)
    }

    fn resource_path_exists(
        &self,
        path: &ResourcePath,
        extra_exists: &impl Fn(&str) -> bool,
    ) -> bool {
        if path.is_root() {
            return true;
        }
        match path.root() {
            ResourceRoot::Workspace => self.workspace_path_exists(path.rel(), extra_exists),
            ResourceRoot::Package(pkg_id) => self
                .world
                .package_context
                .ctx
                .package_path_exists(pkg_id, path.rel()),
        }
    }

    /// Per-file incremental static `p"..."` path literal warnings for `path`.
    pub fn file_path_warnings(
        &self,
        path: &str,
        extra_exists: impl Fn(&str) -> bool,
    ) -> Vec<LinkWarning> {
        let norm = normalize_virtual_path(path);
        let tracked = self.world.track();
        let Some(summary) = memo_document_summary(tracked, &norm) else {
            return Vec::new();
        };
        if summary.paths.is_empty() {
            return Vec::new();
        }
        check_document_paths_with_context(
            &norm,
            &summary.paths,
            &self.world.package_context.ctx,
            |resolved| self.resource_path_exists(resolved, &extra_exists),
        )
    }

    /// Memoized static diagnostics for active `Notist.toml` replacement rules.
    pub fn replacement_diagnostics(&self) -> Vec<WorkspaceDiagnostic> {
        memo_replacement_diagnostics(self.world.track()).to_vec()
    }

    /// Unified per-file static diagnostics shared by `notist check` and `notist lsp`:
    /// - Syntax / type / specialization errors (`DiagnosticSeverity::Error`)
    /// - Static local image errors (`DiagnosticSeverity::Error`, aligned with Typst)
    /// - Static local link & anchor warnings (`DiagnosticSeverity::Warning`)
    /// - Active `Notist.toml` replacement diagnostics attributed to `path` (`DiagnosticSeverity::Error`)
    pub fn check_file(
        &self,
        path: &str,
        extra_exists: impl Fn(&str) -> bool,
    ) -> Vec<WorkspaceDiagnostic> {
        self.check_file_with_extra_paths(path, &[], extra_exists)
    }

    /// Unified per-file static diagnostics supplying additional workspace-relative
    /// asset paths for cross-folder WikiLink resolution (e.g. `[[arch.png]]`).
    pub fn check_file_with_extra_paths(
        &self,
        path: &str,
        extra_paths: &[String],
        extra_exists: impl Fn(&str) -> bool,
    ) -> Vec<WorkspaceDiagnostic> {
        let norm = normalize_virtual_path(path);
        if !self.world.files.contains_key(&norm) {
            return Vec::new();
        }

        let mut out = Vec::new();
        for diag in self.file_diagnostics(&norm) {
            let kind = match diag.phase() {
                DiagnosticPhase::Parse => WorkspaceDiagnosticKind::Parse,
                DiagnosticPhase::Type => WorkspaceDiagnosticKind::Type,
            };
            out.push(WorkspaceDiagnostic {
                module: diag.module.clone(),
                span: diag.span(),
                severity: DiagnosticSeverity::Error,
                kind,
                message: diag.message(),
            });
        }

        if !norm.ends_with(".not") {
            for warn in self.file_link_warnings_with_options(
                &norm,
                extra_paths,
                DOCUMENT_FRONTEND_EXTENSIONS,
                &extra_exists,
            ) {
                out.push(WorkspaceDiagnostic {
                    module: norm.clone(),
                    span: warn.span,
                    severity: DiagnosticSeverity::Warning,
                    kind: WorkspaceDiagnosticKind::Link,
                    message: warn.message,
                });
            }
            for err in self.file_image_errors(&norm, &extra_exists) {
                out.push(WorkspaceDiagnostic {
                    module: norm.clone(),
                    span: err.span,
                    severity: DiagnosticSeverity::Error,
                    kind: WorkspaceDiagnosticKind::Image,
                    message: err.message,
                });
            }
        }

        for warn in self.file_path_warnings(&norm, &extra_exists) {
            out.push(WorkspaceDiagnostic {
                module: norm.clone(),
                span: warn.span,
                severity: DiagnosticSeverity::Warning,
                kind: WorkspaceDiagnosticKind::Path,
                message: warn.message,
            });
        }

        for diag in self.replacement_diagnostics() {
            if diag.module == norm {
                out.push(diag);
            }
        }

        dedup_diagnostics(&mut out);
        out
    }

    /// Per-file document symbols (outline headings for `.md`, functions/methods for `.not`).
    pub fn file_symbols(&self, path: &str) -> Vec<DocumentSymbol> {
        let norm = normalize_virtual_path(path);
        memo_document_summary(self.world.track(), &norm)
            .map(|s| s.outline.clone())
            .unwrap_or_default()
    }

    /// Per-file hover info at UTF-8 `byte_offset`.
    pub fn file_hover(&self, path: &str, byte_offset: u32) -> Option<HoverInfo> {
        self.file_hover_with_exists(path, byte_offset, |_| false)
    }

    /// Per-file hover info at UTF-8 `byte_offset`, enriching `p"..."` path
    /// literals with target existence status via `extra_exists`.
    pub fn file_hover_with_exists(
        &self,
        path: &str,
        byte_offset: u32,
        extra_exists: impl Fn(&str) -> bool,
    ) -> Option<HoverInfo> {
        let norm = normalize_virtual_path(path);
        if !self.world.files.contains_key(&norm) {
            return None;
        }
        let tracked = self.world.track();
        if let Some(summary) = memo_document_summary(tracked, &norm)
            && let Some(item) = summary
                .paths
                .iter()
                .find(|p| p.span.contains_inclusive(byte_offset))
            && !item.raw.is_empty()
            && let Ok(resolved) = ResourcePath::resolve_with_context(
                &norm,
                &item.raw,
                &self.world.package_context.ctx,
            )
        {
            let exists = self.resource_path_exists(&resolved, &extra_exists);
            let status = if exists { "exists" } else { "not found" };
            let detail = match resolved.root() {
                ResourceRoot::Workspace => format!("Workspace path: `{resolved}` ({status})"),
                ResourceRoot::Package(pkg_id) => {
                    let rel_display = if resolved.is_root() { "." } else { resolved.rel() };
                    format!("Package `{pkg_id}` path: `{rel_display}` ({status})")
                }
            };
            return Some(HoverInfo {
                span: item.span,
                contents: format!("```not\nPath: {resolved}\n```\n\n{detail}"),
            });
        }
        if norm.ends_with(".not") {
            let shared = shared_ide_for_not_file(tracked, &norm);
            shared.hover(&norm, byte_offset).cloned()
        } else {
            memo_single_doc_analysis(tracked, &norm)?.hover(byte_offset).cloned()
        }
    }

    /// Per-file go-to-definition target at UTF-8 `byte_offset`.
    pub fn file_goto_definition(&self, path: &str, byte_offset: u32) -> Option<DefinitionTarget> {
        let norm = normalize_virtual_path(path);
        if !self.world.files.contains_key(&norm) {
            return None;
        }
        let tracked = self.world.track();
        if norm.ends_with(".not") {
            let shared = shared_ide_for_not_file(tracked, &norm);
            shared.goto_definition(&norm, byte_offset)
        } else {
            memo_single_doc_analysis(tracked, &norm)?.goto_definition(byte_offset)
        }
    }

    /// Per-file completions at UTF-8 `byte_offset` (covering `p"..."` paths,
    /// `#import` paths, Markdown link paths & `#anchor`s, and `.not`/Notist code symbols).
    pub fn file_completions(&self, path: &str, byte_offset: u32) -> Vec<CompletionCandidate> {
        self.file_completions_with_extra_paths(path, byte_offset, &[])
    }

    /// Per-file completions at UTF-8 `byte_offset`, supplying additional
    /// workspace-relative file paths (e.g. non-source assets on disk) for
    /// `p"..."` path literal completions.
    pub fn file_completions_with_extra_paths(
        &self,
        path: &str,
        byte_offset: u32,
        extra_paths: &[String],
    ) -> Vec<CompletionCandidate> {
        let norm = normalize_virtual_path(path);
        let Some(file) = self.world.files.get(&norm) else {
            return Vec::new();
        };
        let tracked = self.world.track();

        if let Some(items) = self.try_path_or_anchor_completions(
            tracked,
            &norm,
            &file.text,
            byte_offset as usize,
            extra_paths,
        ) {
            return items;
        }

        if norm.ends_with(".not") {
            let shared = shared_ide_for_not_file(tracked, &norm);
            shared.completions(&norm, byte_offset)
        } else {
            let (present, _) = collect_not_closure(tracked, &norm);
            let shared = memo_shared_ide_modules(tracked, Arc::from(present));
            memo_single_doc_analysis(tracked, &norm)
                .map(|doc| doc.completions(&shared, byte_offset))
                .unwrap_or_default()
        }
    }

    /// Per-file call signature help at UTF-8 `byte_offset`.
    pub fn file_signature_help(&self, path: &str, byte_offset: u32) -> Option<SignatureHelpInfo> {
        let norm = normalize_virtual_path(path);
        if !self.world.files.contains_key(&norm) {
            return None;
        }
        let tracked = self.world.track();
        if norm.ends_with(".not") {
            let shared = shared_ide_for_not_file(tracked, &norm);
            shared.signature_help(&norm, byte_offset)
        } else {
            let (present, _) = collect_not_closure(tracked, &norm);
            let shared = memo_shared_ide_modules(tracked, Arc::from(present));
            memo_single_doc_analysis(tracked, &norm)?.signature_help(&shared, byte_offset)
        }
    }

    /// Per-file semantic highlight tokens (keywords, types, functions, methods,
    /// namespaces, parameters, variables, strings, numbers, comments).
    pub fn file_semantic_tokens(&self, path: &str) -> Vec<SemanticToken> {
        let norm = normalize_virtual_path(path);
        if !self.world.files.contains_key(&norm) {
            return Vec::new();
        }
        let tracked = self.world.track();
        if norm.ends_with(".not") {
            let shared = shared_ide_for_not_file(tracked, &norm);
            shared.semantic_tokens(&norm).to_vec()
        } else {
            memo_single_doc_analysis(tracked, &norm)
                .map(|doc| doc.semantic_tokens().to_vec())
                .unwrap_or_default()
        }
    }

    /// Workspace-wide find-references & Markdown heading/document backlinks.
    ///
    /// - On a local variable / parameter: returns all occurrences within `path`.
    /// - On a Markdown heading or `@(id)` anchor: returns all incoming links
    ///   (backlinks) across the workspace pointing to that anchor (and
    ///   whole-document links when positioned on the first heading).
    /// - On a `.not` function / method / module (declaration or usage): returns
    ///   all references across `target_module` and every importing file.
    pub fn file_references(
        &self,
        path: &str,
        byte_offset: u32,
        include_declaration: bool,
    ) -> Vec<ReferenceLocation> {
        let norm = normalize_virtual_path(path);
        if !self.world.files.contains_key(&norm) {
            return Vec::new();
        }
        let tracked = self.world.track();

        // 1. Local variable / parameter references (within the same file)
        let local_refs = if norm.ends_with(".not") {
            let shared = shared_ide_for_not_file(tracked, &norm);
            shared.local_references_at(&norm, byte_offset, include_declaration)
        } else {
            memo_single_doc_analysis(tracked, &norm)
                .and_then(|doc| doc.local_references_at(byte_offset, include_declaration))
        };
        if let Some(spans) = local_refs {
            return spans
                .into_iter()
                .map(|span| ReferenceLocation {
                    module: norm.clone(),
                    span,
                })
                .collect();
        }

        // 2. Markdown heading / anchor backlinks across all workspace `.md` files
        if !norm.ends_with(".not")
            && let Some(summary) = memo_document_summary(tracked, &norm)
        {
            let matched_anchors: Vec<(&String, Span)> = summary
                .anchors
                .iter()
                .filter(|(_, span)| !span.is_empty() && span.contains_inclusive(byte_offset))
                .map(|(id, span)| (id, *span))
                .collect();
            if !matched_anchors.is_empty() {
                let first_heading_span = summary.outline.first().map(|s| s.span);
                let is_doc_title =
                    first_heading_span.is_some_and(|s| s.contains_inclusive(byte_offset));
                let anchor_ids: BTreeSet<&str> =
                    matched_anchors.iter().map(|(id, _)| id.as_str()).collect();
                let mut refs = Vec::new();
                if include_declaration {
                    refs.push(ReferenceLocation {
                        module: norm.clone(),
                        span: matched_anchors[0].1,
                    });
                }
                let ws_files = self.workspace_files();
                for candidate in self.source_paths() {
                    if candidate.ends_with(".not") {
                        continue;
                    }
                    let Some(cand_summary) = memo_document_summary(tracked, &candidate) else {
                        continue;
                    };
                    for link in &cand_summary.links {
                        if let Some((target_rel, anchor)) =
                            resolve_link_with_workspace(&candidate, link, &ws_files)
                            && target_rel == norm
                        {
                            let matches = match anchor.as_deref() {
                                Some(a) => {
                                    anchor_ids.contains(a)
                                        || anchor_ids.contains(heading_slug(a).as_str())
                                }
                                None => is_doc_title,
                            };
                            if matches {
                                refs.push(ReferenceLocation {
                                    module: candidate.clone(),
                                    span: link.span,
                                });
                            }
                        }
                    }
                }
                dedup_references(&mut refs);
                return refs;
            }
        }

        // 3. `.not` declaration / call / module references across the workspace
        let target = if norm.ends_with(".not") {
            let shared = shared_ide_for_not_file(tracked, &norm);
            shared.symbol_target_at(&norm, byte_offset)
        } else {
            memo_single_doc_analysis(tracked, &norm).and_then(|doc| doc.goto_definition(byte_offset))
        };
        let Some(target) = target else {
            return Vec::new();
        };

        // If a Markdown/WikiLink pointed at another `.md` file / heading, return its backlinks too.
        if !target.module.ends_with(".not") {
            let mut refs =
                self.file_references(&target.module, target.span.start, include_declaration);
            if refs.is_empty() && target.span == Span::new(0, 0) {
                let ws_files = self.workspace_files();
                for candidate in self.source_paths() {
                    if candidate.ends_with(".not") {
                        continue;
                    }
                    let Some(cand_summary) = memo_document_summary(tracked, &candidate) else {
                        continue;
                    };
                    for link in &cand_summary.links {
                        if let Some((target_rel, None)) =
                            resolve_link_with_workspace(&candidate, link, &ws_files)
                            && target_rel == target.module
                        {
                            refs.push(ReferenceLocation {
                                module: candidate.clone(),
                                span: link.span,
                            });
                        }
                    }
                }
                dedup_references(&mut refs);
            }
            return refs;
        }

        let mut refs = Vec::new();
        if include_declaration && !target.span.is_empty() {
            refs.push(ReferenceLocation {
                module: target.module.clone(),
                span: target.span,
            });
        }

        // Collect all files in the workspace that can reference `target.module`
        // (itself + transitive importers).
        let candidates = self.importers_of_module(tracked, &target.module);
        for candidate in candidates {
            let spans = if candidate.ends_with(".not") {
                let shared = shared_ide_for_not_file(tracked, &candidate);
                shared.definitions_to(&candidate, &target.module, target.span)
            } else {
                memo_single_doc_analysis(tracked, &candidate)
                    .map(|doc| doc.definitions_to(&target.module, target.span))
                    .unwrap_or_default()
            };
            for span in spans {
                refs.push(ReferenceLocation {
                    module: candidate.clone(),
                    span,
                });
            }
        }

        dedup_references(&mut refs);
        refs
    }

    /// Search headings, functions, and methods across all workspace files.
    pub fn workspace_symbols(&self, query: &str, limit: usize) -> Vec<WorkspaceSymbolItem> {
        let query_lower = query.trim().to_lowercase();
        let tracked = self.world.track();
        let mut results = Vec::new();

        for path in self.source_paths() {
            if results.len() >= limit {
                break;
            }
            let Some(summary) = memo_document_summary(tracked, &path) else {
                continue;
            };
            collect_matching_symbols(
                &path,
                &summary.outline,
                None,
                &query_lower,
                limit,
                &mut results,
            );
        }
        results
    }

    /// Check whether the symbol/anchor at `byte_offset` in `path` supports safe
    /// workspace rename, returning its exact editable span and current name.
    pub fn prepare_rename(&self, path: &str, byte_offset: u32) -> Option<PrepareRenameInfo> {
        let target = self.resolve_rename_target(path, byte_offset)?;
        Some(match target {
            RenameTarget::Local {
                placeholder_span,
                old_name,
                ..
            }
            | RenameTarget::Symbol {
                placeholder_span,
                old_name,
                ..
            } => PrepareRenameInfo {
                span: placeholder_span,
                placeholder: old_name,
            },
            RenameTarget::ExplicitAnchor {
                placeholder_span,
                anchor_id,
                ..
            } => PrepareRenameInfo {
                span: placeholder_span,
                placeholder: anchor_id,
            },
        })
    }

    /// Compute workspace-wide edits to safely rename a local variable/parameter,
    /// local import alias, user `.not` function/method, or explicit `@(id: "...")` anchor.
    ///
    /// Strictly refuses renaming symbols defined in read-only origins (`Builtin` or
    /// Git-sourced `Package`) and verifies every outgoing edit targets a writable file (`L5`).
    pub fn rename(
        &self,
        path: &str,
        byte_offset: u32,
        new_name: &str,
    ) -> Result<Vec<TextReplacement>, String> {
        let target = match self.resolve_rename_target(path, byte_offset) {
            Some(target) => target,
            None => {
                // Provide an explicit refusal message if the cursor points at a
                // symbol defined in a read-only module (`Builtin` or Git `Package`).
                let norm = normalize_virtual_path(path);
                if let Some(def) = self.file_goto_definition(&norm, byte_offset)
                    && !self.is_module_writable(&def.module)
                {
                    return Err(format!(
                        "cannot rename symbol defined in read-only module `{}`",
                        def.module
                    ));
                }
                return Err("symbol at cursor cannot be renamed".into());
            }
        };
        let tracked = self.world.track();
        let mut edits = Vec::new();

        match target {
            RenameTarget::Local {
                module,
                old_name,
                ..
            } => {
                if !self.is_module_writable(&module) {
                    return Err(format!("cannot edit read-only module `{module}`"));
                }
                if !is_valid_ident(new_name) {
                    return Err(format!("`{new_name}` is not a valid Notist identifier"));
                }
                let src = self
                    .world
                    .files
                    .get(&module)
                    .map(|f| Arc::clone(&f.text))
                    .ok_or_else(|| "source file not loaded".to_owned())?;
                let refs = self.file_references(&module, byte_offset, true);
                for r in refs {
                    if r.module == module && slice_matches(&src, r.span, &old_name) {
                        edits.push(TextReplacement {
                            module: module.clone(),
                            span: r.span,
                            new_text: new_name.to_owned(),
                        });
                    }
                }
            }
            RenameTarget::Symbol { old_name, .. } => {
                if !is_valid_ident(new_name) {
                    return Err(format!("`{new_name}` is not a valid Notist identifier"));
                }
                let refs = self.file_references(path, byte_offset, true);
                for r in refs {
                    if !self.is_module_writable(&r.module) {
                        return Err(format!(
                            "cannot rename symbol because reference or definition resides in read-only module `{}`",
                            r.module
                        ));
                    }
                    let Some(file) = self.world.files.get(&r.module) else {
                        continue;
                    };
                    // Guard: skip aliased member imports (`foo as bar`) where the
                    // source slice is the alias rather than `old_name`.
                    if slice_matches(&file.text, r.span, &old_name) {
                        edits.push(TextReplacement {
                            module: r.module,
                            span: r.span,
                            new_text: new_name.to_owned(),
                        });
                    }
                }
            }
            RenameTarget::ExplicitAnchor {
                target_module,
                anchor_id,
                decl_value_span,
                ..
            } => {
                if !self.is_module_writable(&target_module) {
                    return Err(format!(
                        "cannot rename anchor in read-only module `{target_module}`"
                    ));
                }
                if !is_valid_anchor_id(new_name) {
                    return Err(format!("`{new_name}` is not a valid anchor id"));
                }
                edits.push(TextReplacement {
                    module: target_module.clone(),
                    span: decl_value_span,
                    new_text: new_name.to_owned(),
                });
                let ws_files = self.workspace_files();
                for cand in self.source_paths() {
                    if cand.ends_with(".not") {
                        continue;
                    }
                    let Some(cand_file) = self.world.files.get(&cand) else {
                        continue;
                    };
                    let Some(cand_summary) = memo_document_summary(tracked, &cand) else {
                        continue;
                    };
                    for link in &cand_summary.links {
                        if let Some((t_rel, Some(anchor))) =
                            resolve_link_with_workspace(&cand, link, &ws_files)
                            && t_rel == target_module
                            && anchor == anchor_id
                            && let Some(frag_span) =
                                extract_link_anchor_span(&cand_file.text, link.span, &anchor_id)
                        {
                            edits.push(TextReplacement {
                                module: cand.clone(),
                                span: frag_span,
                                new_text: new_name.to_owned(),
                            });
                        }
                    }
                }
            }
        }

        // Final safety invariant: reject the entire rename if ANY edit targets a read-only module.
        for edit in &edits {
            if !self.is_module_writable(&edit.module) {
                return Err(format!(
                    "refusing rename targeting read-only module `{}`",
                    edit.module
                ));
            }
        }

        edits.sort_by(|a, b| {
            a.module
                .cmp(&b.module)
                .then_with(|| a.span.start.cmp(&b.span.start))
                .then_with(|| a.span.end.cmp(&b.span.end))
        });
        edits.dedup();
        Ok(edits)
    }

    /// Quick-fix code actions overlapping `range` in `path` (auto-import for
    /// unresolved module namespaces / exported `.not` functions, and WikiLink
    /// disambiguation / close-match quick fixes).
    pub fn file_code_actions(&self, path: &str, range: Span) -> Vec<CodeActionSuggestion> {
        self.file_code_actions_with_extensions(path, range, DOCUMENT_FRONTEND_EXTENSIONS)
    }

    /// Parameterized version of [`Self::file_code_actions`] accepting an explicit
    /// list of registered document frontend extensions.
    pub fn file_code_actions_with_extensions(
        &self,
        path: &str,
        range: Span,
        doc_extensions: &[&str],
    ) -> Vec<CodeActionSuggestion> {
        let norm = normalize_virtual_path(path);
        let Some(file) = self.world.files.get(&norm) else {
            return Vec::new();
        };
        let tracked = self.world.track();
        let is_not = norm.ends_with(".not");
        let doc_summary = memo_document_summary(tracked, &norm);
        let already_imported: BTreeSet<String> = doc_summary
            .as_ref()
            .map(|s| s.imports.iter().cloned().collect())
            .unwrap_or_default();

        let mut actions = Vec::new();
        let mut seen_titles = BTreeSet::new();

        // 0. WikiLink disambiguation & close-match Quick Fixes for document files.
        if !is_not
            && let Some(summary) = &doc_summary
        {
            let ws_files = self.workspace_files();
            for link in &summary.links {
                if link.kind != LinkKind::WikiLink {
                    continue;
                }
                if !(link.span.start <= range.end && range.start <= link.span.end) {
                    continue;
                }
                let Some(path_span) = extract_wikilink_path_span(&file.text, link.span) else {
                    continue;
                };
                match resolve_wikilink_target_with_extensions(
                    &norm,
                    &link.target,
                    &ws_files,
                    doc_extensions,
                ) {
                    WikiLinkResolution::Ambiguous { candidates, .. } => {
                        for cand in candidates {
                            let replacement = shortest_unique_wikilink_with_extensions(
                                &cand,
                                &ws_files,
                                doc_extensions,
                            );
                            let title = format!("Replace wikilink with `{replacement}` ({cand})");
                            if seen_titles.insert(title.clone()) {
                                actions.push(CodeActionSuggestion {
                                    title,
                                    is_preferred: false,
                                    edits: vec![TextReplacement {
                                        module: norm.clone(),
                                        span: path_span,
                                        new_text: replacement,
                                    }],
                                });
                            }
                        }
                    }
                    WikiLinkResolution::NotFound { .. } => {
                        let (raw_path, _) = split_wikilink_raw(&link.target);
                        let raw_lower = raw_path.to_lowercase();
                        if !raw_lower.is_empty() {
                            let mut suggestions: Vec<(String, String)> = ws_files
                                .iter()
                                .filter(|f| f.as_str() != norm && !f.ends_with(".not"))
                                .filter_map(|f| {
                                    let stem_or_full =
                                        strip_document_extension_with(f, doc_extensions)
                                            .unwrap_or(f.as_str());
                                    let basename =
                                        stem_or_full.rsplit('/').next().unwrap_or(stem_or_full);
                                    if basename.to_lowercase() == raw_lower
                                        || stem_or_full.to_lowercase().ends_with(&format!("/{raw_lower}"))
                                    {
                                        let replacement = shortest_unique_wikilink_with_extensions(
                                            f,
                                            &ws_files,
                                            doc_extensions,
                                        );
                                        Some((replacement, f.clone()))
                                    } else {
                                        None
                                    }
                                })
                                .collect();
                            suggestions.sort();
                            suggestions.truncate(5);
                            for (replacement, cand) in suggestions {
                                let title = format!("Replace wikilink with `{replacement}` ({cand})");
                                if seen_titles.insert(title.clone()) {
                                    actions.push(CodeActionSuggestion {
                                        title,
                                        is_preferred: false,
                                        edits: vec![TextReplacement {
                                            module: norm.clone(),
                                            span: path_span,
                                            new_text: replacement,
                                        }],
                                    });
                                }
                            }
                        }
                    }
                    WikiLinkResolution::Resolved { .. } | WikiLinkResolution::Invalid(_) => {}
                }
            }
        }

        let mut missing_names: Vec<String> = Vec::new();
        for diag in self.file_diagnostics(&norm) {
            if diag.module != norm {
                continue;
            }
            let span = diag.span();
            if span.start <= range.end && range.start <= span.end
                && let ProjectDiagnosticKind::Type {
                    error: TypeError::UnknownName(name),
                    ..
                } = &diag.kind
                && !missing_names.contains(name)
            {
                missing_names.push(name.clone());
            }
        }
        if missing_names.is_empty() {
            return actions;
        }

        let (insert_offset, extra_blank_line) = find_import_insert_position(&file.text, is_not);
        let insert_span = Span::new(insert_offset as u32, insert_offset as u32);
        let not_files: Vec<String> = self
            .source_paths()
            .into_iter()
            .filter(|p| p.ends_with(".not") && p != &norm)
            .collect();

        for missing in &missing_names {
            // 1. Module alias matches (e.g. `modules/pele/lib.not` -> `pele`, `lib/ui.not` -> `ui`)
            for cand in &not_files {
                if already_imported.contains(cand) {
                    continue;
                }
                if default_module_alias_for_path(cand).as_deref() == Some(missing.as_str()) {
                    let rel = relative_posix_path(&norm, cand);
                    let mut line = if is_not {
                        format!("import \"{rel}\" as {missing};\n")
                    } else {
                        format!("#import \"{rel}\" as {missing}\n")
                    };
                    if extra_blank_line {
                        line.push('\n');
                    }
                    let title = format!("Import module `{missing}` from \"{rel}\"");
                    if seen_titles.insert(title.clone()) {
                        actions.push(CodeActionSuggestion {
                            title,
                            is_preferred: true,
                            edits: vec![TextReplacement {
                                module: norm.clone(),
                                span: insert_span,
                                new_text: line,
                            }],
                        });
                    }
                }
            }

            // 2. Direct exported value matches (`#import "./lib.not": fn_name`)
            for cand in &not_files {
                let Some(summary) = memo_document_summary(tracked, cand) else {
                    continue;
                };
                let exports_value = summary.outline.iter().any(|sym| {
                    matches!(sym.kind, SymbolKind::Function | SymbolKind::Constant)
                        && sym.name == *missing
                });
                if exports_value {
                    let rel = relative_posix_path(&norm, cand);
                    let mut line = if is_not {
                        format!("import \"{rel}\": {missing};\n")
                    } else {
                        format!("#import \"{rel}\": {missing}\n")
                    };
                    if extra_blank_line {
                        line.push('\n');
                    }
                    let title = format!("Import `{missing}` from \"{rel}\"");
                    if seen_titles.insert(title.clone()) {
                        actions.push(CodeActionSuggestion {
                            title,
                            is_preferred: false,
                            edits: vec![TextReplacement {
                                module: norm.clone(),
                                span: insert_span,
                                new_text: line,
                            }],
                        });
                    }
                }
            }
        }
        actions
    }

    fn resolve_rename_target(&self, path: &str, byte_offset: u32) -> Option<RenameTarget> {
        let norm = normalize_virtual_path(path);
        let file = self.world.files.get(&norm)?;
        let tracked = self.world.track();

        // 1. Local variable / parameter
        let local_refs = if norm.ends_with(".not") {
            let shared = shared_ide_for_not_file(tracked, &norm);
            shared.local_references_at(&norm, byte_offset, true)
        } else {
            memo_single_doc_analysis(tracked, &norm)
                .and_then(|doc| doc.local_references_at(byte_offset, true))
        };
        if let Some(spans) = local_refs
            && let Some(placeholder_span) = spans
                .iter()
                .copied()
                .find(|s| !s.is_empty() && s.contains_inclusive(byte_offset))
        {
            if !self.is_module_writable(&norm) {
                return None;
            }
            let old_name = slice_span(&file.text, placeholder_span)?.to_owned();
            if is_valid_ident(&old_name) {
                return Some(RenameTarget::Local {
                    module: norm,
                    placeholder_span,
                    old_name,
                });
            }
        }

        // 2. Explicit `@(id: "...")` anchor in Markdown (either at `@(id: "...")` or on a link `#id`)
        if !norm.ends_with(".not")
            && let Some(summary) = memo_document_summary(tracked, &norm)
        {
            // 2a. Cursor on `@(id: "...")` declaration itself
            for (anchor_id, &entry_span) in &summary.explicit_anchor_spans {
                if !entry_span.is_empty()
                    && entry_span.contains_inclusive(byte_offset)
                    && let Some(val_span) =
                        extract_quoted_value_span(&file.text, entry_span, anchor_id)
                {
                    return Some(RenameTarget::ExplicitAnchor {
                        target_module: norm,
                        anchor_id: anchor_id.clone(),
                        decl_value_span: val_span,
                        placeholder_span: val_span,
                    });
                }
            }
            // 2b. Cursor on a link `[...](...#anchor)` or `[[...#anchor]]` pointing to an explicit `@(id: "...")`
            let ws_files = self.workspace_files();
            for link in &summary.links {
                if !link.span.is_empty()
                    && link.span.contains_inclusive(byte_offset)
                    && let Some((target_rel, Some(anchor_id))) =
                        resolve_link_with_workspace(&norm, link, &ws_files)
                    && let Some(target_file) = self.world.files.get(&target_rel)
                    && let Some(target_summary) = memo_document_summary(tracked, &target_rel)
                    && let Some(&entry_span) = target_summary.explicit_anchor_spans.get(&anchor_id)
                    && let Some(decl_value_span) =
                        extract_quoted_value_span(&target_file.text, entry_span, &anchor_id)
                    && let Some(frag_span) =
                        extract_link_anchor_span(&file.text, link.span, &anchor_id)
                {
                    return Some(RenameTarget::ExplicitAnchor {
                        target_module: target_rel,
                        anchor_id,
                        decl_value_span,
                        placeholder_span: frag_span,
                    });
                }
            }
        }

        // 3. `.not` function / method declaration or call reference
        let target = if norm.ends_with(".not") {
            let shared = shared_ide_for_not_file(tracked, &norm);
            shared.symbol_target_at(&norm, byte_offset)?
        } else {
            memo_single_doc_analysis(tracked, &norm)?.goto_definition(byte_offset)?
        };
        // Only writable user `.not` declarations with non-empty `name_span` can be
        // renamed (never built-ins or read-only Git package snapshots, `L5`).
        if !target.module.ends_with(".not")
            || target.span.is_empty()
            || !self.is_module_writable(&target.module)
        {
            return None;
        }
        let target_file = self.world.files.get(&target.module)?;
        let old_name = slice_span(&target_file.text, target.span)?.to_owned();
        if !is_valid_ident(&old_name) {
            return None;
        }
        let placeholder_span = self
            .file_references(&norm, byte_offset, true)
            .into_iter()
            .find(|r| {
                r.module == norm
                    && !r.span.is_empty()
                    && r.span.contains_inclusive(byte_offset)
                    && slice_matches(&file.text, r.span, &old_name)
            })?
            .span;

        Some(RenameTarget::Symbol {
            placeholder_span,
            old_name,
        })
    }

    fn try_path_or_anchor_completions(
        &self,
        tracked: Tracked<WorkspaceWorld>,
        norm: &str,
        source: &str,
        offset: usize,
        extra_paths: &[String],
    ) -> Option<Vec<CompletionCandidate>> {
        let offset = source.floor_char_boundary(offset.min(source.len()));
        let line_start = source[..offset].rfind('\n').map_or(0, |i| i + 1);
        let line_end = source[offset..]
            .find('\n')
            .map_or(source.len(), |i| offset + i);
        let before = &source[line_start..offset];
        let trimmed = before.trim_start();

        // 0. Path literal `p"..."` completion (works in both `.not` and `.md`,
        //    supporting both relative and `/`-anchored workspace OR package root paths `D7.1`).
        if let Some(content_start_rel) = find_active_path_literal(before) {
            let path_start = line_start + content_start_rel;
            let path_end = find_closing_quote(&source[offset..line_end])
                .map_or(offset, |rel| offset + rel);
            let partial = &source[path_start..offset];
            let replace_span = Span::new(path_start as u32, path_end as u32);
            let root_relative = partial.starts_with('/');

            let pkg_ctx = &self.world.package_context.ctx;
            let (base_rel, all_files): (String, BTreeSet<String>) =
                if let Some((pkg_id, pkg_rel)) = pkg_ctx.package_source_location(norm) {
                    // Inside a package (`path`, Git, or builtin): list candidates STRICTLY
                    // from THAT package's `FileTree` (never mixing consumer workspace files!).
                    let mut files = BTreeSet::new();
                    if let Some(tree) = pkg_ctx.package_trees.get(pkg_id) {
                        for rel in tree.list_files() {
                            if let Some(norm_f) = normalize_path(&rel) {
                                files.insert(norm_f);
                            }
                        }
                    }
                    if pkg_id.is_builtin() {
                        for rel in pkg_ctx.notist_modules.keys() {
                            files.insert(rel.clone());
                        }
                    }
                    (pkg_rel.to_owned(), files)
                } else {
                    let mut files: BTreeSet<String> = self
                        .world
                        .files
                        .keys()
                        .filter(|p| !pkg_ctx.is_external_or_builtin_module(p))
                        .cloned()
                        .collect();
                    for extra in extra_paths {
                        let norm_extra = normalize_virtual_path(extra);
                        if !norm_extra.is_empty() {
                            files.insert(norm_extra);
                        }
                    }
                    (norm.to_owned(), files)
                };
            let mut all_dirs: BTreeSet<String> = BTreeSet::new();
            for p in &all_files {
                let mut cur = p.as_str();
                while let Some((dir, _)) = cur.rsplit_once('/') {
                    if !dir.is_empty() {
                        all_dirs.insert(dir.to_owned());
                    }
                    cur = dir;
                }
            }

            let partial_lower = partial.to_lowercase();
            let mut candidates: Vec<(bool, bool, String, String)> = Vec::new();
            let mut seen_labels: BTreeSet<String> = BTreeSet::new();

            let mut push_candidate = |is_dir: bool, full: String| {
                let label = if root_relative {
                    if is_dir {
                        format!("/{full}/")
                    } else {
                        format!("/{full}")
                    }
                } else {
                    let rel = relative_posix_path(&base_rel, &full);
                    if is_dir {
                        if rel.ends_with('/') {
                            rel
                        } else {
                            format!("{rel}/")
                        }
                    } else {
                        rel
                    }
                };
                if !seen_labels.insert(label.clone()) {
                    return;
                }
                let stripped = label.strip_prefix("./").unwrap_or(&label);
                let is_prefix = label.starts_with(partial)
                    || (!root_relative && !partial.starts_with("./") && stripped.starts_with(partial));
                if partial.is_empty()
                    || is_prefix
                    || label.to_lowercase().contains(&partial_lower)
                {
                    let detail = if is_dir {
                        format!("{full}/")
                    } else {
                        full
                    };
                    candidates.push((!is_prefix, !is_dir, label, detail));
                }
            };

            for dir in all_dirs {
                push_candidate(true, dir);
            }
            for file in all_files {
                push_candidate(false, file);
            }

            candidates.sort();
            return Some(
                candidates
                    .into_iter()
                    .map(|(_, _, label, detail)| CompletionCandidate {
                        label,
                        kind: CompletionKind::File,
                        detail: Some(detail),
                        replace_span,
                    })
                    .collect(),
            );
        }

        // 1. `#import "..."` (in `.md`) or `import "..."` (in `.not`)
        let import_prefix = if norm.ends_with(".not") {
            trimmed.strip_prefix("import")
        } else {
            trimmed.strip_prefix("#import")
        };
        if let Some(rest) = import_prefix
            && rest.starts_with(|c: char| c.is_ascii_whitespace())
            && let Some(rel_q) = before.find('"')
        {
            let q_abs = line_start + rel_q;
            if offset > q_abs && !source[q_abs + 1..offset].contains('"') {
                let path_start = q_abs + 1;
                let path_end = source[offset..line_end]
                    .find('"')
                    .map_or(offset, |i| offset + i);
                let partial = &source[path_start..offset];
                let replace_span = Span::new(path_start as u32, path_end as u32);
                let mut candidates: Vec<(bool, String, String)> = self
                    .source_paths()
                    .into_iter()
                    .filter(|p| {
                        p.ends_with(".not")
                            && p != norm
                            && !self.world.package_context.ctx.is_external_or_builtin_module(p)
                    })
                    .filter_map(|p| {
                        let rel = relative_posix_path(norm, &p);
                        let is_prefix = rel.starts_with(partial);
                        if partial.is_empty()
                            || is_prefix
                            || rel.to_lowercase().contains(&partial.to_lowercase())
                        {
                            Some((!is_prefix, rel, p))
                        } else {
                            None
                        }
                    })
                    .collect();
                for (spec, detail) in self.world.package_context.ctx.import_completion_targets(norm) {
                    let is_prefix = spec.starts_with(partial);
                    if partial.is_empty()
                        || is_prefix
                        || spec.to_lowercase().contains(&partial.to_lowercase())
                    {
                        candidates.push((!is_prefix, spec, detail));
                    }
                }
                candidates.sort();
                return Some(
                    candidates
                        .into_iter()
                        .map(|(_, rel, full)| CompletionCandidate {
                            label: rel,
                            kind: CompletionKind::File,
                            detail: Some(full),
                            replace_span,
                        })
                        .collect(),
                );
            }
        }

        // 1.5. WikiLink `[[<target>]]` and `[[<target>#<anchor>]]` completion
        if !norm.ends_with(".not")
            && let Some(dest_start_rel) = find_active_wikilink(before)
        {
            let dest_start = line_start + dest_start_rel;
            let dest_before = &source[dest_start..offset];
            let after = &source[offset..line_end];
            let pkg_ctx = &self.world.package_context.ctx;

            let mut ws_set: BTreeSet<String> = self
                .world
                .files
                .keys()
                .filter(|p| !pkg_ctx.is_external_or_builtin_module(p))
                .cloned()
                .collect();
            for extra in extra_paths {
                let norm_extra = normalize_virtual_path(extra);
                if !norm_extra.is_empty() && !pkg_ctx.is_external_or_builtin_module(&norm_extra) {
                    ws_set.insert(norm_extra);
                }
            }
            let all_workspace_files: Vec<String> = ws_set.into_iter().collect();

            if let Some(hash_rel) = dest_before.find('#') {
                // WikiLink `#anchor` completion
                let target_part = &dest_before[..hash_rel];
                let anchor_start = dest_start + hash_rel + 1;
                let partial = &dest_before[hash_rel + 1..];
                let anchor_end = find_wikilink_anchor_end(after, offset);
                let replace_span = Span::new(anchor_start as u32, anchor_end as u32);

                let target_doc = if target_part.trim().is_empty() {
                    norm.to_owned()
                } else {
                    match resolve_wikilink_target(norm, target_part, &all_workspace_files) {
                        WikiLinkResolution::Resolved { target, .. } => target,
                        _ => return Some(Vec::new()),
                    }
                };
                let Some(summary) = memo_document_summary(tracked, &target_doc) else {
                    return Some(Vec::new());
                };
                let partial_lower = partial.to_lowercase();
                let partial_slug = (!partial.is_empty()).then(|| heading_slug(partial));
                let mut items: Vec<(bool, String)> = summary
                    .anchors
                    .keys()
                    .filter_map(|id| {
                        let id_lower = id.to_lowercase();
                        let is_prefix = id.starts_with(partial)
                            || id_lower.starts_with(&partial_lower)
                            || partial_slug
                                .as_deref()
                                .is_some_and(|s| id_lower.starts_with(s));
                        if partial.is_empty()
                            || is_prefix
                            || id_lower.contains(&partial_lower)
                            || partial_slug
                                .as_deref()
                                .is_some_and(|s| id_lower.contains(s))
                        {
                            Some((!is_prefix, id.clone()))
                        } else {
                            None
                        }
                    })
                    .collect();
                items.sort();
                return Some(
                    items
                        .into_iter()
                        .map(|(_, id)| CompletionCandidate {
                            label: id,
                            kind: CompletionKind::Anchor,
                            detail: Some(format!("anchor in {target_doc}")),
                            replace_span,
                        })
                        .collect(),
                );
            } else {
                // WikiLink target completion (shortest unique suffix)
                let partial = dest_before;
                let path_end = find_wikilink_path_end(after, offset);
                let replace_span = Span::new(dest_start as u32, path_end as u32);
                let partial_lower = partial.to_lowercase();
                let mut candidates: Vec<(bool, bool, bool, String, String)> = all_workspace_files
                    .iter()
                    .filter(|p| {
                        p.as_str() != norm
                            && !p.ends_with(".not")
                            && !is_manifest_filename(p)
                    })
                    .filter_map(|full| {
                        let is_doc = has_document_extension(full);
                        let shortest = shortest_unique_wikilink(full, &all_workspace_files);
                        let short_lower = shortest.to_lowercase();
                        let full_lower = full.to_lowercase();
                        let is_short_prefix =
                            !partial.is_empty() && short_lower.starts_with(&partial_lower);
                        let is_full_prefix =
                            !partial.is_empty() && full_lower.starts_with(&partial_lower);
                        if partial.is_empty()
                            || is_short_prefix
                            || is_full_prefix
                            || short_lower.contains(&partial_lower)
                            || full_lower.contains(&partial_lower)
                        {
                            Some((
                                !is_doc,
                                !is_short_prefix,
                                !is_full_prefix,
                                shortest,
                                full.clone(),
                            ))
                        } else {
                            None
                        }
                    })
                    .collect();
                candidates.sort();
                return Some(
                    candidates
                        .into_iter()
                        .map(|(_, _, _, label, full)| CompletionCandidate {
                            label,
                            kind: CompletionKind::File,
                            detail: Some(full),
                            replace_span,
                        })
                        .collect(),
                );
            }
        }

        // 2. Markdown link path `[label](<path>` and anchor `[label](<path>#<anchor>`
        if !norm.ends_with(".not")
            && let Some(rel_open) = before.rfind("](")
        {
            let dest_start = line_start + rel_open + 2;
            let dest_before = &source[dest_start..offset];
            if !dest_before.contains(')') && !dest_before.contains('\n') {
                let dest_end = source[offset..line_end]
                    .find(|c: char| c == ')' || c.is_whitespace())
                    .map_or(offset, |i| offset + i);
                if let Some(hash_rel) = dest_before.find('#') {
                    // Anchor completion
                    let path_part = &dest_before[..hash_rel];
                    let anchor_start = dest_start + hash_rel + 1;
                    let partial = &dest_before[hash_rel + 1..];
                    let replace_span = Span::new(anchor_start as u32, dest_end as u32);
                    let target_doc = if path_part.is_empty() {
                        norm.to_owned()
                    } else {
                        match resolve_local_link_target(norm, path_part) {
                            Some(Ok((rel, _))) => rel,
                            _ => return Some(Vec::new()),
                        }
                    };
                    let Some(summary) = memo_document_summary(tracked, &target_doc) else {
                        return Some(Vec::new());
                    };
                    let partial_lower = partial.to_lowercase();
                    let partial_slug = (!partial.is_empty()).then(|| heading_slug(partial));
                    let mut items: Vec<(bool, String)> = summary
                        .anchors
                        .keys()
                        .filter_map(|id| {
                            let id_lower = id.to_lowercase();
                            let is_prefix = id.starts_with(partial)
                                || id_lower.starts_with(&partial_lower)
                                || partial_slug
                                    .as_deref()
                                    .is_some_and(|s| id_lower.starts_with(s));
                            if partial.is_empty()
                                || is_prefix
                                || id_lower.contains(&partial_lower)
                                || partial_slug
                                    .as_deref()
                                    .is_some_and(|s| id_lower.contains(s))
                            {
                                Some((!is_prefix, id.clone()))
                            } else {
                                None
                            }
                        })
                        .collect();
                    items.sort();
                    return Some(
                        items
                            .into_iter()
                            .map(|(_, id)| CompletionCandidate {
                                label: id,
                                kind: CompletionKind::Anchor,
                                detail: Some(format!("anchor in {target_doc}")),
                                replace_span,
                            })
                            .collect(),
                    );
                } else {
                    // File path completion inside `](...)`
                    let partial = dest_before;
                    if partial.contains("://") || partial.starts_with("mailto:") {
                        return Some(Vec::new());
                    }
                    let path_end = source[offset..dest_end]
                        .find('#')
                        .map_or(dest_end, |i| offset + i);
                    let replace_span = Span::new(dest_start as u32, path_end as u32);
                    let partial_lower = partial.to_lowercase();
                    let pkg_ctx = &self.world.package_context.ctx;

                    let mut all_targets: BTreeSet<String> = self
                        .world
                        .files
                        .keys()
                        .filter(|p| {
                            !pkg_ctx.is_external_or_builtin_module(p)
                                && p.as_str() != norm
                                && !is_manifest_filename(p)
                        })
                        .cloned()
                        .collect();
                    for extra in extra_paths {
                        let norm_extra = normalize_virtual_path(extra);
                        if !norm_extra.is_empty()
                            && norm_extra != norm
                            && !pkg_ctx.is_external_or_builtin_module(&norm_extra)
                            && !is_manifest_filename(&norm_extra)
                        {
                            all_targets.insert(norm_extra);
                        }
                    }

                    let mut candidates: Vec<(bool, String, String)> = all_targets
                        .into_iter()
                        .filter_map(|p| {
                            let rel = relative_posix_path(norm, &p);
                            let rel_lower = rel.to_lowercase();
                            let stripped_lower = rel_lower.strip_prefix("./").unwrap_or(&rel_lower);
                            let is_prefix = rel.starts_with(partial)
                                || rel_lower.starts_with(&partial_lower)
                                || (!partial.starts_with("./")
                                    && stripped_lower.starts_with(&partial_lower));
                            if partial.is_empty()
                                || is_prefix
                                || rel_lower.contains(&partial_lower)
                                || p.to_lowercase().contains(&partial_lower)
                            {
                                Some((!is_prefix, rel, p))
                            } else {
                                None
                            }
                        })
                        .collect();
                    candidates.sort();
                    return Some(
                        candidates
                            .into_iter()
                            .map(|(_, rel, full)| CompletionCandidate {
                                label: rel,
                                kind: CompletionKind::File,
                                detail: Some(full),
                                replace_span,
                            })
                            .collect(),
                    );
                }
            }
        }

        None
    }

    fn importers_of_module(
        &self,
        tracked: Tracked<WorkspaceWorld>,
        target_not: &str,
    ) -> Vec<String> {
        let mut reverse: HashMap<String, Vec<String>> = HashMap::new();
        for path in self.source_paths() {
            if let Some(summary) = memo_document_summary(tracked, &path) {
                for imp in &summary.imports {
                    reverse.entry(imp.clone()).or_default().push(path.clone());
                }
            }
        }
        let mut visited: BTreeSet<String> = BTreeSet::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        visited.insert(target_not.to_owned());
        queue.push_back(target_not.to_owned());
        let mut out = vec![target_not.to_owned()];
        while let Some(cur) = queue.pop_front() {
            if let Some(parents) = reverse.get(&cur) {
                for parent in parents {
                    if visited.insert(parent.clone()) {
                        out.push(parent.clone());
                        if parent.ends_with(".not") {
                            queue.push_back(parent.clone());
                        }
                    }
                }
            }
        }
        out
    }

    /// Warm path: evaluate every widget slot in `path` independently with
    /// `comemo` per-snippet memoization and automatic transitive `.not` &
    /// `DataHost` dependency tracking.
    pub fn eval_widgets(&self, path: &str) -> Option<DocumentWidgets> {
        let norm = normalize_virtual_path(path);
        let source = self.world.files.get(&norm)?.text.clone();
        let tracked = self.world.track();
        let decor = memo_editor_decor(tracked, &norm)?;
        let imports = memo_file_imports(tracked, &norm);
        let (_, missing_imports) = collect_not_closure(tracked, &norm);

        let mut widgets = Vec::with_capacity(decor.byte_doc.widget_slots.len());
        let mut missing_data_set = BTreeSet::new();
        let mut observed_ws_set = BTreeSet::new();
        let mut observed_pkg_set = BTreeSet::new();

        for (byte_slot, utf16_slot) in decor
            .byte_doc
            .widget_slots
            .iter()
            .zip(decor.utf16_doc.widget_slots.iter())
        {
            let start = (byte_slot.span.start as usize).min(source.len());
            let end = (byte_slot.span.end as usize).min(source.len()).max(start);
            let snippet = decor.widget_snippet(&source, start, end, byte_slot.kind);

            let outcome = memo_eval_single_widget(
                tracked,
                &norm,
                Arc::clone(&imports),
                snippet,
                byte_slot.kind,
                self.widget_limits,
            );
            for dep in outcome.missing_data.iter() {
                missing_data_set.insert(dep.clone());
            }
            for dep in outcome.observed_workspace_reads.iter() {
                observed_ws_set.insert(dep.clone());
            }
            for dep in outcome.observed_package_reads.iter() {
                observed_pkg_set.insert(dep.clone());
            }
            widgets.push(EvaluatedWidget {
                slot_id: byte_slot.id,
                kind: byte_slot.kind,
                is_block: byte_slot.is_block,
                byte_span: byte_slot.span,
                range: utf16_slot.span,
                value: outcome.value.clone(),
            });
        }

        Some(DocumentWidgets {
            widgets,
            missing_imports,
            missing_data: missing_data_set.into_iter().collect(),
            observed_workspace_reads: observed_ws_set.into_iter().collect(),
            observed_package_reads: observed_pkg_set.into_iter().collect(),
        })
    }

    /// Evaluate every widget slot in `path` using on-demand tracked data loading
    /// (replacing multi-round retry loops, `D7.2`), caching any loaded workspace
    /// or package data into `self` for subsequent `comemo` hits.
    pub fn eval_widgets_with_loader(
        &mut self,
        path: &str,
        loader: &(dyn Fn(&ResourcePath) -> Result<Option<String>, String> + Sync),
    ) -> Option<DocumentWidgets> {
        let norm = normalize_virtual_path(path);
        if !self.world.files.contains_key(&norm) {
            return None;
        }
        // Fast warm path: if all data dependencies are already in `self.world`,
        // return straight from `comemo` memoization.
        if let Some(cached) = self.eval_widgets(&norm)
            && cached.missing_data.is_empty()
        {
            self.seed_observed_package_data(&cached.observed_package_reads, loader);
            return Some(cached);
        }

        let source = self.world.files.get(&norm)?.text.clone();
        let tracked = self.world.track();
        let decor = memo_editor_decor(tracked, &norm)?;
        let imports = memo_file_imports(tracked, &norm);
        let (_, missing_imports) = collect_not_closure(tracked, &norm);

        let pkg_ctx = self.world.package_context.ctx.clone();
        let not_paths = collect_not_closure_from_imports(tracked, &norm, &imports);
        let shared = memo_shared_project(tracked, Arc::from(not_paths));

        let mut widgets = Vec::with_capacity(decor.byte_doc.widget_slots.len());
        let mut missing_data_set = BTreeSet::new();
        let mut observed_ws_set = BTreeSet::new();
        let mut observed_pkg_set = BTreeSet::new();
        let mut newly_loaded_ws: BTreeMap<String, Arc<str>> = BTreeMap::new();
        let mut newly_loaded_pkg: BTreeMap<(PackageId, String), Arc<str>> = BTreeMap::new();

        for (byte_slot, utf16_slot) in decor
            .byte_doc
            .widget_slots
            .iter()
            .zip(decor.utf16_doc.widget_slots.iter())
        {
            let start = (byte_slot.span.start as usize).min(source.len());
            let end = (byte_slot.span.end as usize).min(source.len()).max(start);
            let snippet = decor.widget_snippet(&source, start, end, byte_slot.kind);

            let host = OnDemandDataHost::new(&self.world, &pkg_ctx, loader);
            let value = shared
                .project
                .eval_widget_snippet(&norm, &imports, snippet, byte_slot.kind, &host, self.widget_limits)
                .map_err(format_doc_error);
            let collected = host.into_collected();
            missing_data_set.extend(collected.missing_data);
            observed_ws_set.extend(collected.observed_ws);
            observed_pkg_set.extend(collected.observed_pkg);
            newly_loaded_ws.extend(collected.loaded_ws);
            newly_loaded_pkg.extend(collected.loaded_pkg);

            widgets.push(EvaluatedWidget {
                slot_id: byte_slot.id,
                kind: byte_slot.kind,
                is_block: byte_slot.is_block,
                byte_span: byte_slot.span,
                range: utf16_slot.span,
                value,
            });
        }

        for (rel, text) in newly_loaded_ws {
            self.set_file(&rel, text);
        }
        for ((pkg, rel), text) in newly_loaded_pkg {
            self.set_package_data(&pkg, &rel, text);
        }

        Some(DocumentWidgets {
            widgets,
            missing_imports,
            missing_data: missing_data_set.into_iter().collect(),
            observed_workspace_reads: observed_ws_set.into_iter().collect(),
            observed_package_reads: observed_pkg_set.into_iter().collect(),
        })
    }

    /// Evaluate a full Notist Markdown document to its root [`Block`] IR with
    /// `comemo` memoization, `Notist.toml` replacement support, and transitive
    /// `.not` & `DataHost` dependency tracking.
    ///
    /// Returns `None` if `path` is not present in the session or is a `.not`
    /// code module rather than a Markdown document.
    pub fn eval_document(&self, path: &str) -> Option<EvaluatedDocument> {
        let norm = normalize_virtual_path(path);
        if norm.ends_with(".not") {
            return None;
        }
        self.world.files.get(&norm)?;
        let tracked = self.world.track();
        let (_, missing_imports) = collect_not_closure(tracked, &norm);
        let outcome = memo_eval_document(tracked, &norm, self.widget_limits)?;
        Some(EvaluatedDocument {
            value: outcome.value.clone(),
            missing_imports,
            missing_data: outcome.missing_data.iter().cloned().collect(),
            observed_workspace_reads: outcome.observed_workspace_reads.iter().cloned().collect(),
            observed_package_reads: outcome.observed_package_reads.iter().cloned().collect(),
        })
    }

    /// Evaluate `path` with single-pass on-demand tracked data loading (`D7.2`)
    /// so sequential reads across arbitrary numbers of files succeed on the very
    /// first request (bounded by an explicit read-count & byte budget).
    pub fn eval_document_with_loader(
        &mut self,
        path: &str,
        loader: &(dyn Fn(&ResourcePath) -> Result<Option<String>, String> + Sync),
    ) -> Option<EvaluatedDocument> {
        let norm = normalize_virtual_path(path);
        if norm.ends_with(".not") || !self.world.files.contains_key(&norm) {
            return None;
        }
        // Fast warm path: hit `comemo` memoization directly when nothing is missing.
        if let Some(cached) = self.eval_document(&norm)
            && cached.missing_data.is_empty()
        {
            self.seed_observed_package_data(&cached.observed_package_reads, loader);
            return Some(cached);
        }

        let source = self.world.files.get(&norm)?.text.clone();
        let (evaluated, loaded_ws, loaded_pkg) =
            self.eval_source_with_loader(&norm, &source, loader);
        for (rel, text) in loaded_ws {
            self.set_file(&rel, text);
        }
        for ((pkg, rel), text) in loaded_pkg {
            self.set_package_data(&pkg, &rel, text);
        }
        Some(evaluated)
    }

    /// Evaluate transient document `transient_text` at logical `doc_path` against
    /// an isolated read-only snapshot WITHOUT mutating `self` (`L3`).
    pub fn eval_transient_document_with_loader(
        &self,
        doc_path: &str,
        transient_text: &str,
        loader: &(dyn Fn(&ResourcePath) -> Result<Option<String>, String> + Sync),
    ) -> EvaluatedDocument {
        let norm = normalize_virtual_path(doc_path);
        let (evaluated, _, _) = self.eval_source_with_loader(&norm, transient_text, loader);
        evaluated
    }

    /// Inspect `path` across requested compilation stages (AST, lowered IR,
    /// evaluated Content IR) with on-demand tracked `DataHost` loading.
    ///
    /// Returns `None` if `path` is not present in the session.
    pub fn inspect_document_with_loader(
        &mut self,
        path: &str,
        options: InspectOptions,
        loader: &(dyn Fn(&ResourcePath) -> Result<Option<String>, String> + Sync),
    ) -> Option<InspectedDocument> {
        let norm = normalize_virtual_path(path);
        let source = self.world.files.get(&norm)?.text.clone();
        let (inspected, loaded) = self.inspect_source_with_loader(&norm, source, options, loader);
        for (rel, text) in loaded.workspace {
            self.set_file(&rel, text);
        }
        for ((pkg, rel), text) in loaded.packages {
            self.set_package_data(&pkg, &rel, text);
        }
        Some(inspected)
    }

    /// Inspect transient source `transient_text` at logical `doc_path` against
    /// an isolated read-only snapshot WITHOUT mutating `self` (`L3`).
    pub fn inspect_transient_document_with_loader(
        &self,
        doc_path: &str,
        transient_text: impl Into<Arc<str>>,
        options: InspectOptions,
        loader: &(dyn Fn(&ResourcePath) -> Result<Option<String>, String> + Sync),
    ) -> InspectedDocument {
        let norm = normalize_virtual_path(doc_path);
        let (inspected, _) =
            self.inspect_source_with_loader(&norm, transient_text.into(), options, loader);
        inspected
    }

    fn inspect_source_with_loader(
        &self,
        norm: &str,
        source: Arc<str>,
        options: InspectOptions,
        loader: &(dyn Fn(&ResourcePath) -> Result<Option<String>, String> + Sync),
    ) -> (InspectedDocument, LoadedDataSnapshot) {
        let parsed = parse_source_file(norm, &source);
        let mut diagnostics: Vec<InspectDiagnostic> = parsed
            .diagnostics
            .into_iter()
            .map(|d| InspectDiagnostic {
                module: norm.to_owned(),
                span: d.span,
                severity: DiagnosticSeverity::Error,
                phase: InspectDiagnosticPhase::Parse,
                message: d.message,
            })
            .collect();
        let module = parsed.program.root;

        let needs_check = options.include_lowered || options.include_evaluated;
        if !needs_check || norm.ends_with(".not") || !diagnostics.is_empty() {
            return (
                InspectedDocument {
                    source,
                    module,
                    checked_project: None,
                    checked_document: None,
                    evaluated: None,
                    diagnostics,
                    missing_imports: Vec::new(),
                    missing_data: Vec::new(),
                    observed_workspace_reads: Vec::new(),
                    observed_package_reads: Vec::new(),
                },
                LoadedDataSnapshot::default(),
            );
        }

        let imports: Vec<Import> = module
            .declarations
            .iter()
            .filter_map(|d| match d {
                Decl::Import(imp) => Some(imp.clone()),
                _ => None,
            })
            .collect();
        let tracked = self.world.track();
        let (present, missing_imports) =
            collect_not_closure_from_imports_with_missing(tracked, norm, &imports);
        let shared = memo_shared_project(tracked, Arc::from(present));

        if !shared.replacement_errors.is_empty() {
            for err in shared.replacement_errors.iter() {
                diagnostics.push(InspectDiagnostic {
                    module: norm.to_owned(),
                    span: Span::DUMMY,
                    severity: DiagnosticSeverity::Error,
                    phase: InspectDiagnosticPhase::Replacement,
                    message: err.clone(),
                });
            }
            return (
                InspectedDocument {
                    source,
                    module,
                    checked_project: None,
                    checked_document: None,
                    evaluated: None,
                    diagnostics,
                    missing_imports,
                    missing_data: Vec::new(),
                    observed_workspace_reads: Vec::new(),
                    observed_package_reads: Vec::new(),
                },
                LoadedDataSnapshot::default(),
            );
        }

        let checked = match shared.project.check_standalone_document(norm, &module) {
            Ok(doc) => doc,
            Err(diags) => {
                for d in diags {
                    let phase = match d.phase() {
                        DiagnosticPhase::Parse => InspectDiagnosticPhase::Parse,
                        DiagnosticPhase::Type => InspectDiagnosticPhase::Type,
                    };
                    diagnostics.push(InspectDiagnostic {
                        module: d.module.clone(),
                        span: d.span(),
                        severity: DiagnosticSeverity::Error,
                        phase,
                        message: d.message(),
                    });
                }
                return (
                    InspectedDocument {
                        source,
                        module,
                        checked_project: None,
                        checked_document: None,
                        evaluated: None,
                        diagnostics,
                        missing_imports,
                        missing_data: Vec::new(),
                        observed_workspace_reads: Vec::new(),
                        observed_package_reads: Vec::new(),
                    },
                    LoadedDataSnapshot::default(),
                );
            }
        };

        if !options.include_evaluated {
            return (
                InspectedDocument {
                    source,
                    module,
                    checked_project: Some(Arc::clone(&shared.project)),
                    checked_document: Some(checked),
                    evaluated: None,
                    diagnostics,
                    missing_imports,
                    missing_data: Vec::new(),
                    observed_workspace_reads: Vec::new(),
                    observed_package_reads: Vec::new(),
                },
                LoadedDataSnapshot::default(),
            );
        }

        let pkg_ctx = &self.world.package_context.ctx;
        let host = OnDemandDataHost::new(&self.world, pkg_ctx, loader);
        let evaluated = match shared.project.eval_checked_document_with_limits(
            &checked,
            &host,
            self.widget_limits,
        ) {
            Ok(block) => Some(block),
            Err(err) => {
                let span = match &err {
                    ExecutionError::InvalidPath { span, .. } => *span,
                    _ => Span::DUMMY,
                };
                diagnostics.push(InspectDiagnostic {
                    module: norm.to_owned(),
                    span,
                    severity: DiagnosticSeverity::Error,
                    phase: InspectDiagnosticPhase::Eval,
                    message: err.to_string(),
                });
                None
            }
        };
        let collected = host.into_collected();
        (
            InspectedDocument {
                source,
                module,
                checked_project: Some(Arc::clone(&shared.project)),
                checked_document: Some(checked),
                evaluated,
                diagnostics,
                missing_imports,
                missing_data: collected.missing_data.into_iter().collect(),
                observed_workspace_reads: collected.observed_ws.into_iter().collect(),
                observed_package_reads: collected.observed_pkg.into_iter().collect(),
            },
            LoadedDataSnapshot {
                workspace: collected.loaded_ws,
                packages: collected.loaded_pkg,
            },
        )
    }

    fn seed_observed_package_data(
        &mut self,
        observed: &[(PackageId, String)],
        loader: &(dyn Fn(&ResourcePath) -> Result<Option<String>, String> + Sync),
    ) {
        for (pkg, rel) in observed {
            if let Some(norm_rel) = normalize_path(rel)
                && !self.world.package_data.contains_key(&(pkg.clone(), norm_rel.clone()))
            {
                let res_path = ResourcePath::from_package_canonical(pkg.clone(), &norm_rel);
                if let Ok(rp) = res_path
                    && let Ok(Some(text)) = loader(&rp)
                {
                    self.set_package_data(pkg, &norm_rel, text);
                } else if let Ok(text) = self.world.package_context.ctx.read_package_str(pkg, &norm_rel) {
                    self.set_package_data(pkg, &norm_rel, text);
                }
            }
        }
    }

    fn eval_source_with_loader(
        &self,
        norm: &str,
        source: &str,
        loader: &(dyn Fn(&ResourcePath) -> Result<Option<String>, String> + Sync),
    ) -> (
        EvaluatedDocument,
        BTreeMap<String, Arc<str>>,
        BTreeMap<(PackageId, String), Arc<str>>,
    ) {
        let parsed = parse_source_file(norm, source);
        if !parsed.diagnostics.is_empty() {
            let message = parsed
                .diagnostics
                .into_iter()
                .map(|d| d.message)
                .collect::<Vec<_>>()
                .join("\n");
            return (
                EvaluatedDocument {
                    value: Err(message),
                    missing_imports: Vec::new(),
                    missing_data: Vec::new(),
                    observed_workspace_reads: Vec::new(),
                    observed_package_reads: Vec::new(),
                },
                BTreeMap::new(),
                BTreeMap::new(),
            );
        }

        let imports: Vec<Import> = parsed
            .program
            .root
            .declarations
            .iter()
            .filter_map(|d| match d {
                Decl::Import(imp) => Some(imp.clone()),
                _ => None,
            })
            .collect();
        let tracked = self.world.track();
        let (present, missing_imports) =
            collect_not_closure_from_imports_with_missing(tracked, norm, &imports);
        let shared = memo_shared_project(tracked, Arc::from(present));
        if let Some(err) = shared.replacement_errors.first() {
            return (
                EvaluatedDocument {
                    value: Err(err.clone()),
                    missing_imports,
                    missing_data: Vec::new(),
                    observed_workspace_reads: Vec::new(),
                    observed_package_reads: Vec::new(),
                },
                BTreeMap::new(),
                BTreeMap::new(),
            );
        }
        let checked = match shared
            .project
            .check_standalone_document(norm, &parsed.program.root)
        {
            Ok(doc) => doc,
            Err(diags) => {
                let message = diags
                    .into_iter()
                    .map(|d| d.message())
                    .collect::<Vec<_>>()
                    .join("\n");
                return (
                    EvaluatedDocument {
                        value: Err(message),
                        missing_imports,
                        missing_data: Vec::new(),
                        observed_workspace_reads: Vec::new(),
                        observed_package_reads: Vec::new(),
                    },
                    BTreeMap::new(),
                    BTreeMap::new(),
                );
            }
        };

        let pkg_ctx = &self.world.package_context.ctx;
        let host = OnDemandDataHost::new(&self.world, pkg_ctx, loader);
        let value = shared
            .project
            .eval_checked_document_with_limits(&checked, &host, self.widget_limits)
            .map_err(|err| err.to_string());
        let collected = host.into_collected();
        (
            EvaluatedDocument {
                value,
                missing_imports,
                missing_data: collected.missing_data.into_iter().collect(),
                observed_workspace_reads: collected.observed_ws.into_iter().collect(),
                observed_package_reads: collected.observed_pkg.into_iter().collect(),
            },
            collected.loaded_ws,
            collected.loaded_pkg,
        )
    }

    /// Analyze a single document together with its transitive `.not` imports
    /// (legacy combined `WorkspaceAnalysis` view for single-tab callers).
    pub fn analyze_doc(&self, path: &str) -> Arc<WorkspaceAnalysis> {
        let norm = normalize_virtual_path(path);
        let tracked = self.world.track();
        let (mut closure, _) = collect_not_closure(tracked, &norm);
        if !closure.iter().any(|p| p == &norm) {
            closure.insert(0, norm);
        }
        memo_workspace_analysis(tracked, Arc::from(closure))
    }

    /// Analyze all workspace sources currently registered in
    /// the session as a single combined [`WorkspaceAnalysis`].
    pub fn analyze_all(&self) -> Arc<WorkspaceAnalysis> {
        let tracked = self.world.track();
        let paths = tracked.all_source_paths();
        let analysis = memo_workspace_analysis(tracked, paths);
        comemo::evict(self.evict_age);
        analysis
    }

    /// Manually trigger `comemo` cache eviction.
    pub fn evict(&self, max_age: usize) {
        comemo::evict(max_age);
    }
}

fn normalize_virtual_path(path: &str) -> String {
    normalize_module_key(path).unwrap_or_else(|| path.replace('\\', "/"))
}

enum RenameTarget {
    Local {
        module: String,
        placeholder_span: Span,
        old_name: String,
    },
    Symbol {
        placeholder_span: Span,
        old_name: String,
    },
    ExplicitAnchor {
        target_module: String,
        anchor_id: String,
        decl_value_span: Span,
        placeholder_span: Span,
    },
}

fn slice_span(source: &str, span: Span) -> Option<&str> {
    let start = span.start as usize;
    let end = span.end as usize;
    if start <= end
        && end <= source.len()
        && source.is_char_boundary(start)
        && source.is_char_boundary(end)
    {
        Some(&source[start..end])
    } else {
        None
    }
}

fn slice_matches(source: &str, span: Span, expected: &str) -> bool {
    slice_span(source, span) == Some(expected)
}

/// Find the exact inner byte span of `"expected"` inside an attribute entry span
/// (e.g. `id: "sec"` -> span of `sec`).
fn extract_quoted_value_span(source: &str, entry_span: Span, expected: &str) -> Option<Span> {
    let slice = slice_span(source, entry_span)?;
    let needle = format!("\"{expected}\"");
    let rel = slice.find(&needle)?;
    let inner_start = entry_span.start + (rel as u32) + 1;
    let inner_end = inner_start + (expected.len() as u32);
    Some(Span::new(inner_start, inner_end))
}

/// Find the exact byte span of `#expected_anchor` (excluding `#`) inside a
/// Markdown link `[label](dest#expected_anchor)` or WikiLink `[[dest#expected_anchor]]`
/// / `[[dest#expected_anchor|label]]`.
fn extract_link_anchor_span(source: &str, link_span: Span, expected_anchor: &str) -> Option<Span> {
    let slice = slice_span(source, link_span)?;
    if let Some(inner) = slice.strip_prefix("[[").and_then(|s| s.strip_suffix("]]")) {
        let before_pipe = inner.split_once('|').map_or(inner, |(t, _)| t);
        let hash_rel = before_pipe.find('#')?;
        let after_hash = &before_pipe[hash_rel + 1..];
        let lead_ws = after_hash.len() - after_hash.trim_start().len();
        let trimmed = after_hash[lead_ws..].trim_end();
        if trimmed == expected_anchor {
            let start = link_span.start + (2 + hash_rel + 1 + lead_ws) as u32;
            let end = start + expected_anchor.len() as u32;
            return Some(Span::new(start, end));
        }
        return None;
    }
    let open = slice.find("](")? + 2;
    let dest = &slice[open..];
    let hash_rel = dest.find('#')?;
    let after_hash = &dest[hash_rel + 1..];
    if after_hash.starts_with(expected_anchor) {
        let rest = &after_hash[expected_anchor.len()..];
        if rest.is_empty() || rest.starts_with([')', '>', ' ', '\t']) {
            let start = link_span.start + (open + hash_rel + 1) as u32;
            let end = start + expected_anchor.len() as u32;
            return Some(Span::new(start, end));
        }
    }
    None
}

/// Extract the exact byte span of the path target inside `[[path]]`,
/// `[[path#anchor]]`, `[[path|label]]`, or `[[path#anchor|label]]`.
fn extract_wikilink_path_span(source: &str, link_span: Span) -> Option<Span> {
    let slice = slice_span(source, link_span)?;
    let inner = slice.strip_prefix("[[")?.strip_suffix("]]")?;
    let before_pipe = inner.split_once('|').map_or(inner, |(t, _)| t);
    let before_hash = before_pipe.split_once('#').map_or(before_pipe, |(p, _)| p);
    let lead_ws = before_hash.len() - before_hash.trim_start().len();
    let trimmed = before_hash.trim();
    let start = link_span.start + 2 + lead_ws as u32;
    let end = start + trimmed.len() as u32;
    Some(Span::new(start, end))
}

fn resolve_link_with_workspace(
    from_path: &str,
    link: &StaticLink,
    ws_files: &[String],
) -> Option<(String, Option<String>)> {
    match link.kind {
        LinkKind::Markdown => resolve_local_link_target(from_path, &link.target)?.ok(),
        LinkKind::WikiLink => match resolve_wikilink_target(from_path, &link.target, ws_files) {
            WikiLinkResolution::Resolved { target, anchor } => Some((target, anchor)),
            _ => None,
        },
    }
}

fn is_manifest_filename(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name == "Notist.toml" || name == "Notist.lock"
}

/// Derive the conventional module alias for a `.not` file path:
/// `modules/pele/lib.not` -> `Some("pele")`, `lib/ui.not` -> `Some("ui")`.
fn default_module_alias_for_path(path: &str) -> Option<String> {
    let stripped = path.strip_suffix(".not")?;
    let (dir, stem) = match stripped.rsplit_once('/') {
        Some((d, s)) => (d, s),
        None => ("", stripped),
    };
    let alias = if stem == "lib" {
        dir.rsplit('/').next().filter(|s| !s.is_empty())?
    } else {
        stem
    };
    if is_valid_ident(alias) {
        Some(alias.to_owned())
    } else {
        None
    }
}

/// Compute `(insert_byte_offset, add_trailing_blank_line)` for inserting a new
/// `#import` / `import` directive at the top of `source`.
fn find_import_insert_position(source: &str, is_not: bool) -> (usize, bool) {
    let prefix = if is_not { "import" } else { "#import" };
    let mut last_import_end: Option<usize> = None;
    let mut offset = 0usize;
    for line in source.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            offset += line.len();
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix(prefix)
            && rest.starts_with(|c: char| c.is_ascii_whitespace())
        {
            offset += line.len();
            last_import_end = Some(offset);
            continue;
        }
        break;
    }
    if let Some(pos) = last_import_end {
        (pos, false)
    } else {
        let needs_blank = !is_not && !source.is_empty() && !source.starts_with('\n');
        (0, needs_blank)
    }
}

fn dedup_references(refs: &mut Vec<ReferenceLocation>) {
    refs.sort_by(|a, b| {
        a.module
            .cmp(&b.module)
            .then_with(|| a.span.start.cmp(&b.span.start))
            .then_with(|| a.span.end.cmp(&b.span.end))
    });
    refs.dedup();
}

fn dedup_diagnostics(diags: &mut Vec<WorkspaceDiagnostic>) {
    let mut seen = BTreeSet::new();
    diags.retain(|d| {
        seen.insert((
            d.module.clone(),
            d.span.start,
            d.span.end,
            d.severity,
            d.kind,
            d.message.clone(),
        ))
    });
}

fn collect_matching_symbols(
    module: &str,
    symbols: &[DocumentSymbol],
    container: Option<&str>,
    query_lower: &str,
    limit: usize,
    out: &mut Vec<WorkspaceSymbolItem>,
) {
    for sym in symbols {
        if out.len() >= limit {
            return;
        }
        if query_lower.is_empty() || sym.name.to_lowercase().contains(query_lower) {
            out.push(WorkspaceSymbolItem {
                module: module.to_owned(),
                name: sym.name.clone(),
                detail: sym.detail.clone(),
                kind: sym.kind,
                span: sym.span,
                container_name: Some(container.unwrap_or(module).to_owned()),
            });
        }
        if !sym.children.is_empty() {
            collect_matching_symbols(
                module,
                &sym.children,
                Some(&sym.name),
                query_lower,
                limit,
                out,
            );
        }
    }
}

fn shared_ide_for_not_file(world: Tracked<WorkspaceWorld>, norm: &str) -> Arc<SharedIdeModules> {
    let (mut present, _) = collect_not_closure(world, norm);
    if !present.iter().any(|p| p == norm) {
        present.push(norm.to_owned());
        present.sort();
    }
    memo_shared_ide_modules(world, Arc::from(present))
}

#[derive(Clone)]
struct CachedEditorDecor {
    byte_doc: Arc<EditorDocument<Span>>,
    utf16_doc: Arc<EditorDocument<Utf16Range>>,
    utf16_map: Arc<Utf16OffsetMap>,
}

impl CachedEditorDecor {
    // Evaluate attached annotations with the expression, while leaving the editor's
    // replacement range and the separate annotation decorations intact.
    fn widget_snippet<'a>(
        &self,
        source: &'a str,
        mut start: usize,
        end: usize,
        kind: WidgetSlotKind,
    ) -> &'a str {
        if kind == WidgetSlotKind::NotistBlockExpr {
            let decors = &self.byte_doc.decors;
            let prior = decors.partition_point(|d| (d.span.start as usize) < start);
            for d in decors[..prior].iter().rev() {
                if !matches!(
                    d.kind,
                    notist_core::EditorDecorKind::NotistAttr { is_doc: false }
                ) || !source
                    .get(d.span.end as usize..start)
                    .is_some_and(|s| s.trim().is_empty())
                {
                    break;
                }
                start = d.span.start as usize;
            }
        }
        source.get(start..end).unwrap_or("")
    }
}

#[memoize]
fn memo_line_index(world: Tracked<WorkspaceWorld>, path: &str) -> Option<Arc<LineIndex>> {
    let file = world.file(path)?;
    Some(Arc::new(LineIndex::new(&file.text)))
}

#[memoize]
fn memo_document_summary(
    world: Tracked<WorkspaceWorld>,
    path: &str,
) -> Option<Arc<DocumentSummary>> {
    let file = world.file(path)?;
    let pkg_ctx = world.package_context();
    let parsed = parse_source_file(path, &file.text);
    Some(Arc::new(extract_document_summary_with_context(
        path,
        &parsed.program.root,
        pkg_ctx.ctx.as_ref(),
    )))
}

#[memoize]
fn memo_editor_decor(world: Tracked<WorkspaceWorld>, path: &str) -> Option<Arc<CachedEditorDecor>> {
    let file = world.file(path)?;
    let byte_doc = if path.ends_with(".not") {
        EditorDocument::default()
    } else {
        parse_markdown_editor_decor(&file.text)
    };
    let utf16_map = Utf16OffsetMap::new(&file.text);
    let utf16_doc = byte_doc.to_utf16(&utf16_map);
    Some(Arc::new(CachedEditorDecor {
        byte_doc: Arc::new(byte_doc),
        utf16_doc: Arc::new(utf16_doc),
        utf16_map: Arc::new(utf16_map),
    }))
}

#[memoize]
fn memo_file_imports(world: Tracked<WorkspaceWorld>, path: &str) -> Arc<[Import]> {
    let Some(file) = world.file(path) else {
        return Arc::from([]);
    };
    let parsed = parse_source_file(path, &file.text);
    let imports: Vec<Import> = parsed
        .program
        .root
        .declarations
        .into_iter()
        .filter_map(|decl| match decl {
            Decl::Import(imp) => Some(imp),
            _ => None,
        })
        .collect();
    Arc::from(imports)
}

/// BFS over `.not` imports reachable from `entry_path`.
/// Returns `(present_not_paths, missing_not_paths)` in deterministic sorted order.
fn collect_not_closure(
    world: Tracked<WorkspaceWorld>,
    entry_path: &str,
) -> (Vec<String>, Vec<String>) {
    let pkg_ctx = world.package_context();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut present: BTreeSet<String> = BTreeSet::new();
    let mut missing: BTreeSet<String> = BTreeSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();

    visited.insert(entry_path.to_owned());
    queue.push_back(entry_path.to_owned());

    while let Some(cur) = queue.pop_front() {
        let imports = memo_file_imports(world, &cur);
        for imp in imports.iter() {
            let Ok(target) = pkg_ctx.ctx.resolve_import(&cur, &imp.path) else {
                continue;
            };
            if pkg_ctx.ctx.notist_module_source(&target).is_some() {
                continue;
            }
            if !visited.insert(target.clone()) {
                continue;
            }
            if world.file(&target).is_some() {
                present.insert(target.clone());
                queue.push_back(target);
            } else {
                missing.insert(target);
            }
        }
    }

    (present.into_iter().collect(), missing.into_iter().collect())
}

#[memoize]
fn memo_shared_ide_modules(
    world: Tracked<WorkspaceWorld>,
    not_paths: Arc<[String]>,
) -> Arc<SharedIdeModules> {
    let pkg_ctx = world.package_context();
    let mut sources: Vec<(String, Arc<str>)> = Vec::with_capacity(not_paths.len());
    for path in not_paths.iter() {
        if let Some(file) = world.file(path) {
            sources.push((path.clone(), file.text));
        }
    }
    let pairs: Vec<(&str, &str)> = sources
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_ref()))
        .collect();
    Arc::new(SharedIdeModules::analyze_with_context(
        &pairs,
        Arc::clone(&pkg_ctx.ctx),
    ))
}

#[memoize]
fn memo_single_doc_analysis(
    world: Tracked<WorkspaceWorld>,
    doc_path: &str,
) -> Option<Arc<SingleDocAnalysis>> {
    let file = world.file(doc_path)?;
    let (present, _) = collect_not_closure(world, doc_path);
    let shared = memo_shared_ide_modules(world, Arc::from(present));

    let analysis = shared.analyze_document_with_resolver(doc_path, &file.text, |raw_target, kind| {
        let (target_rel, anchor) = match kind {
            LinkKind::Markdown => resolve_local_link_target(doc_path, raw_target)?.ok()?,
            LinkKind::WikiLink => {
                let ws_files = world.all_workspace_files();
                match resolve_wikilink_target(doc_path, raw_target, &ws_files) {
                    WikiLinkResolution::Resolved { target, anchor } => (target, anchor),
                    _ => return None,
                }
            }
        };
        if world.file(&target_rel).is_none() {
            return None;
        }
        let span = if let Some(anchor_name) = anchor {
            memo_document_summary(world, &target_rel)
                .and_then(|s| resolve_document_anchor(&s.anchors, &anchor_name).map(|(_, sp)| sp))
                .unwrap_or(Span::new(0, 0))
        } else {
            Span::new(0, 0)
        };
        Some((target_rel, span))
    });
    Some(Arc::new(analysis))
}

#[memoize]
fn memo_replacement_diagnostics(world: Tracked<WorkspaceWorld>) -> Arc<[WorkspaceDiagnostic]> {
    let reps = world.replacements();
    if reps.specs.is_empty() {
        return Arc::from([]);
    }
    let pkg_ctx = world.package_context();

    let mut path_set: BTreeSet<String> = BTreeSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    for spec in reps.specs.iter() {
        for m in [&spec.from_module, &spec.to_module] {
            if m == "notist" {
                continue;
            }
            let norm = normalize_virtual_path(m);
            if world.file(&norm).is_some() && path_set.insert(norm.clone()) {
                queue.push_back(norm);
            }
        }
    }
    while let Some(cur) = queue.pop_front() {
        for imp in memo_file_imports(world, &cur).iter() {
            if let Ok(target) = pkg_ctx.ctx.resolve_import(&cur, &imp.path)
                && world.file(&target).is_some()
                && path_set.insert(target.clone())
            {
                queue.push_back(target);
            }
        }
    }

    let mut sources: Vec<(String, Arc<str>)> = Vec::with_capacity(path_set.len());
    for path in path_set {
        if let Some(file) = world.file(&path) {
            sources.push((path, file.text));
        }
    }
    let pairs: Vec<(&str, &str)> = sources
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_ref()))
        .collect();

    let mut out = Vec::new();
    match check_project_with_context(&pairs, Arc::clone(&pkg_ctx.ctx)) {
        Ok(project) => {
            if let Err(errs) = project.with_replacements(&reps.specs) {
                for err in errs {
                    let (module, span) = match &err.kind {
                        ReplacementErrorKind::SpecializationDiagnostic(diag) => {
                            (diag.module.clone(), diag.span())
                        }
                        ReplacementErrorKind::UnknownModule { .. } => {
                            ("Notist.toml".to_owned(), Span::new(0, 0))
                        }
                        _ => {
                            let target = reps
                                .specs
                                .get(err.index)
                                .and_then(|spec| {
                                    [&spec.to_module, &spec.from_module]
                                        .into_iter()
                                        .find(|m| m.as_str() != "notist")
                                        .map(|m| normalize_virtual_path(m))
                                        .filter(|m| world.file(m).is_some())
                                })
                                .unwrap_or_else(|| "Notist.toml".to_owned());
                            (target, Span::new(0, 0))
                        }
                    };
                    out.push(WorkspaceDiagnostic {
                        module,
                        span,
                        severity: DiagnosticSeverity::Error,
                        kind: WorkspaceDiagnosticKind::Replacement,
                        message: format_replacement_error(&err),
                    });
                }
            }
        }
        Err(diags) => {
            for diag in diags {
                let kind = match diag.phase() {
                    DiagnosticPhase::Parse => WorkspaceDiagnosticKind::Parse,
                    DiagnosticPhase::Type => WorkspaceDiagnosticKind::Type,
                };
                out.push(WorkspaceDiagnostic {
                    module: diag.module.clone(),
                    span: diag.span(),
                    severity: DiagnosticSeverity::Error,
                    kind,
                    message: diag.message(),
                });
            }
        }
    }

    dedup_diagnostics(&mut out);
    Arc::from(out)
}

fn collect_not_closure_from_imports(
    world: Tracked<WorkspaceWorld>,
    doc_path: &str,
    doc_imports: &[Import],
) -> Vec<String> {
    collect_not_closure_from_imports_with_missing(world, doc_path, doc_imports).0
}

fn collect_not_closure_from_imports_with_missing(
    world: Tracked<WorkspaceWorld>,
    doc_path: &str,
    doc_imports: &[Import],
) -> (Vec<String>, Vec<String>) {
    let pkg_ctx = world.package_context();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut present: BTreeSet<String> = BTreeSet::new();
    let mut missing: BTreeSet<String> = BTreeSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    for imp in doc_imports {
        if let Ok(target) = pkg_ctx.ctx.resolve_import(doc_path, &imp.path)
            && pkg_ctx.ctx.notist_module_source(&target).is_none()
            && visited.insert(target.clone())
        {
            if world.file(&target).is_some() {
                present.insert(target.clone());
                queue.push_back(target);
            } else {
                missing.insert(target);
            }
        }
    }
    while let Some(cur) = queue.pop_front() {
        let nested = memo_file_imports(world, &cur);
        for imp in nested.iter() {
            if let Ok(target) = pkg_ctx.ctx.resolve_import(&cur, &imp.path)
                && pkg_ctx.ctx.notist_module_source(&target).is_none()
                && visited.insert(target.clone())
            {
                if world.file(&target).is_some() {
                    present.insert(target.clone());
                    queue.push_back(target);
                } else {
                    missing.insert(target);
                }
            }
        }
    }
    (present.into_iter().collect(), missing.into_iter().collect())
}

#[derive(Clone)]
struct SharedProjectCache {
    project: Arc<CheckedProject>,
    replacement_errors: Arc<[String]>,
}

/// Topologically isolate failing subgraphs when the full `.not` closure fails
/// typechecking (`D7.3`): accept healthy modules along with their transitive
/// dependencies in bottom-up dependency order so healthy dependent modules
/// don't spuriously fail solo re-checks.
fn isolate_healthy_modules(
    world: Tracked<WorkspaceWorld>,
    pkg_ctx: &Arc<PackageImportContext>,
    sources: &[(String, Arc<str>)],
) -> CheckedProject {
    let source_map: BTreeMap<&str, &Arc<str>> =
        sources.iter().map(|(p, s)| (p.as_str(), s)).collect();

    // Build direct dependency edges within `sources`.
    let mut deps_of: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for (path, _) in sources {
        let mut deps = Vec::new();
        for imp in memo_file_imports(world, path).iter() {
            if let Ok(target) = pkg_ctx.resolve_import(path, &imp.path)
                && source_map.contains_key(target.as_str())
                && target != *path
            {
                deps.push(target);
            }
        }
        deps.sort();
        deps.dedup();
        deps_of.insert(path.as_str(), deps);
    }

    // Post-order DFS ordering so dependencies are considered before dependents.
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut order: Vec<String> = Vec::with_capacity(sources.len());
    fn dfs<'a>(
        node: &'a str,
        deps_of: &BTreeMap<&'a str, Vec<String>>,
        visited: &mut BTreeSet<String>,
        order: &mut Vec<String>,
    ) {
        if !visited.insert(node.to_owned()) {
            return;
        }
        if let Some(deps) = deps_of.get(node) {
            for dep in deps {
                if let Some((&dep_key, _)) = deps_of.get_key_value(dep.as_str()) {
                    dfs(dep_key, deps_of, visited, order);
                }
            }
        }
        order.push(node.to_owned());
    }
    for (path, _) in sources {
        dfs(path.as_str(), &deps_of, &mut visited, &mut order);
    }

    let mut accepted: BTreeSet<String> = BTreeSet::new();
    let mut last_good: Option<CheckedProject> = None;

    for cand in order {
        // If any direct dependency within `sources` was already rejected, skip `cand`.
        if deps_of
            .get(cand.as_str())
            .is_some_and(|deps| deps.iter().any(|d| !accepted.contains(d)))
        {
            continue;
        }
        let mut trial: Vec<(&str, &str)> = accepted
            .iter()
            .filter_map(|p| source_map.get(p.as_str()).map(|s| (p.as_str(), s.as_ref())))
            .collect();
        if let Some(src) = source_map.get(cand.as_str()) {
            trial.push((cand.as_str(), src.as_ref()));
        }
        if let Ok(proj) = check_project_with_context(&trial, Arc::clone(pkg_ctx)) {
            accepted.insert(cand);
            last_good = Some(proj);
        }
    }

    last_good.unwrap_or_else(|| {
        check_project_with_context(&[], Arc::clone(pkg_ctx)).expect("empty project always checks")
    })
}

fn apply_replacements_tracking_errors(
    project: CheckedProject,
    specs: &[ReplacementSpec],
) -> (CheckedProject, Arc<[String]>) {
    if specs.is_empty() {
        return (project, Arc::from([]));
    }
    match project.with_replacements(specs) {
        Ok(replaced) => (replaced, Arc::from([])),
        Err(errs) => {
            let messages: Vec<String> = errs.iter().map(format_replacement_error).collect();
            (project, Arc::from(messages))
        }
    }
}

#[memoize]
fn memo_shared_project(
    world: Tracked<WorkspaceWorld>,
    not_paths: Arc<[String]>,
) -> Arc<SharedProjectCache> {
    let reps = world.replacements();
    let pkg_ctx = world.package_context();
    let mut path_set: BTreeSet<String> = not_paths.iter().cloned().collect();
    // Ensure any `.not` modules referenced by active `Notist.toml` replacement
    // rules (and their transitive imports) are included in the shared project.
    let mut rep_queue: VecDeque<String> = VecDeque::new();
    for spec in reps.specs.iter() {
        for m in [&spec.from_module, &spec.to_module] {
            if m == "notist" {
                continue;
            }
            let norm = normalize_virtual_path(m);
            if world.file(&norm).is_some() && path_set.insert(norm.clone()) {
                rep_queue.push_back(norm);
            }
        }
    }
    while let Some(cur) = rep_queue.pop_front() {
        for imp in memo_file_imports(world, &cur).iter() {
            if let Ok(target) = pkg_ctx.ctx.resolve_import(&cur, &imp.path)
                && world.file(&target).is_some()
                && path_set.insert(target.clone())
            {
                rep_queue.push_back(target);
            }
        }
    }

    let mut sources: Vec<(String, Arc<str>)> = Vec::with_capacity(path_set.len());
    for path in path_set {
        if let Some(file) = world.file(&path) {
            sources.push((path, file.text));
        }
    }

    let pairs: Vec<(&str, &str)> = sources
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_ref()))
        .collect();

    if let Ok(project) = check_project_with_context(&pairs, Arc::clone(&pkg_ctx.ctx)) {
        let (project, replacement_errors) = apply_replacements_tracking_errors(project, &reps.specs);
        return Arc::new(SharedProjectCache {
            project: Arc::new(project),
            replacement_errors,
        });
    }

    // Topology-aware subgraph isolation (`D7.3`).
    let isolated = isolate_healthy_modules(world, &pkg_ctx.ctx, &sources);
    let (project, replacement_errors) = apply_replacements_tracking_errors(isolated, &reps.specs);
    Arc::new(SharedProjectCache {
        project: Arc::new(project),
        replacement_errors,
    })
}

const MAX_ON_DEMAND_READS: usize = 512;
const MAX_ON_DEMAND_BYTES: usize = 64 * 1024 * 1024;

struct TrackedDataHost<'a> {
    world: Tracked<'a, WorkspaceWorld>,
    missing: Mutex<BTreeSet<String>>,
    observed_ws: Mutex<BTreeSet<String>>,
    observed_pkg: Mutex<BTreeSet<(PackageId, String)>>,
}

impl<'a> TrackedDataHost<'a> {
    fn new(world: Tracked<'a, WorkspaceWorld>) -> Self {
        Self {
            world,
            missing: Mutex::new(BTreeSet::new()),
            observed_ws: Mutex::new(BTreeSet::new()),
            observed_pkg: Mutex::new(BTreeSet::new()),
        }
    }
}

impl DataHost for TrackedDataHost<'_> {
    fn read_json(&self, path: &ResourcePath) -> Result<Data, String> {
        let text = self.read_text(path)?;
        Data::parse(&text)
    }

    fn read_text(&self, path: &ResourcePath) -> Result<String, String> {
        match path.root() {
            ResourceRoot::Package(pkg_id) => {
                if let Some(res) = self.read_package_text(pkg_id, path.rel(), None) {
                    res
                } else {
                    self.world
                        .package_context()
                        .ctx
                        .read_package_str(pkg_id, path.rel())
                        .map(|s| s.to_string())
                }
            }
            ResourceRoot::Workspace => {
                if path.is_root() {
                    return Err("cannot read workspace root directory as a file".into());
                }
                let target = path.rel();
                if let Ok(mut guard) = self.observed_ws.lock() {
                    guard.insert(target.to_owned());
                }
                match self.world.file(target) {
                    Some(file) => Ok(file.text.to_string()),
                    None => {
                        if let Ok(mut guard) = self.missing.lock() {
                            guard.insert(target.to_owned());
                        }
                        Err(format!("data resource `{target}` is not loaded"))
                    }
                }
            }
        }
    }

    fn read_package_text(
        &self,
        pkg: &PackageId,
        rel: &str,
        ctx: Option<&PackageImportContext>,
    ) -> Option<Result<String, String>> {
        if rel.is_empty() {
            return Some(Err(format!(
                "cannot read package root directory of `{pkg}` as a file"
            )));
        }
        let norm_rel = normalize_path(rel).unwrap_or_else(|| rel.to_owned());
        if let Ok(mut guard) = self.observed_pkg.lock() {
            guard.insert((pkg.clone(), norm_rel.clone()));
        }
        if let Some(tracked) = self.world.package_data(pkg, &norm_rel) {
            return Some(Ok(tracked.text.to_string()));
        }
        let res = match ctx {
            Some(c) => c.read_package_str(pkg, &norm_rel).map(|s| s.to_string()),
            None => self
                .world
                .package_context()
                .ctx
                .read_package_str(pkg, &norm_rel)
                .map(|s| s.to_string()),
        };
        Some(res)
    }

    fn on_package_read(&self, pkg: &PackageId, rel: &str) {
        if !rel.is_empty()
            && let Some(norm_rel) = normalize_path(rel)
            && let Ok(mut guard) = self.observed_pkg.lock()
        {
            guard.insert((pkg.clone(), norm_rel));
        }
    }
}

struct OnDemandState {
    reads_count: usize,
    total_bytes: usize,
    local_ws: HashMap<String, Arc<str>>,
    local_pkg: HashMap<(PackageId, String), Arc<str>>,
    loaded_ws: BTreeMap<String, Arc<str>>,
    loaded_pkg: BTreeMap<(PackageId, String), Arc<str>>,
    observed_ws: BTreeSet<String>,
    observed_pkg: BTreeSet<(PackageId, String)>,
    missing_data: BTreeSet<String>,
}

struct CollectedOnDemand {
    loaded_ws: BTreeMap<String, Arc<str>>,
    loaded_pkg: BTreeMap<(PackageId, String), Arc<str>>,
    observed_ws: BTreeSet<String>,
    observed_pkg: BTreeSet<(PackageId, String)>,
    missing_data: BTreeSet<String>,
}

struct OnDemandDataHost<'a> {
    world: &'a WorkspaceWorld,
    pkg_ctx: &'a PackageImportContext,
    loader: &'a (dyn Fn(&ResourcePath) -> Result<Option<String>, String> + Sync),
    state: Mutex<OnDemandState>,
}

impl<'a> OnDemandDataHost<'a> {
    fn new(
        world: &'a WorkspaceWorld,
        pkg_ctx: &'a PackageImportContext,
        loader: &'a (dyn Fn(&ResourcePath) -> Result<Option<String>, String> + Sync),
    ) -> Self {
        Self {
            world,
            pkg_ctx,
            loader,
            state: Mutex::new(OnDemandState {
                reads_count: 0,
                total_bytes: 0,
                local_ws: HashMap::new(),
                local_pkg: HashMap::new(),
                loaded_ws: BTreeMap::new(),
                loaded_pkg: BTreeMap::new(),
                observed_ws: BTreeSet::new(),
                observed_pkg: BTreeSet::new(),
                missing_data: BTreeSet::new(),
            }),
        }
    }

    fn into_collected(self) -> CollectedOnDemand {
        let state = self.state.into_inner().expect("on-demand lock");
        CollectedOnDemand {
            loaded_ws: state.loaded_ws,
            loaded_pkg: state.loaded_pkg,
            observed_ws: state.observed_ws,
            observed_pkg: state.observed_pkg,
            missing_data: state.missing_data,
        }
    }
}

impl DataHost for OnDemandDataHost<'_> {
    fn read_json(&self, path: &ResourcePath) -> Result<Data, String> {
        let text = self.read_text(path)?;
        Data::parse(&text)
    }

    fn read_text(&self, path: &ResourcePath) -> Result<String, String> {
        match path.root() {
            ResourceRoot::Package(pkg_id) => self
                .read_package_text(pkg_id, path.rel(), Some(self.pkg_ctx))
                .unwrap_or_else(|| {
                    self.pkg_ctx
                        .read_package_str(pkg_id, path.rel())
                        .map(|s| s.to_string())
                }),
            ResourceRoot::Workspace => {
                if path.is_root() {
                    return Err("cannot read workspace root directory as a file".into());
                }
                let target = path.rel();
                {
                    let mut st = self.state.lock().unwrap();
                    st.observed_ws.insert(target.to_owned());
                    if let Some(cached) = st.local_ws.get(target) {
                        return Ok(cached.to_string());
                    }
                }
                if let Some(file) = self.world.files.get(target) {
                    return Ok(file.text.to_string());
                }
                {
                    let mut st = self.state.lock().unwrap();
                    if st.reads_count >= MAX_ON_DEMAND_READS {
                        return Err(format!(
                            "data read limit exceeded (maximum {MAX_ON_DEMAND_READS} on-demand reads per evaluation)"
                        ));
                    }
                    st.reads_count += 1;
                }
                match (self.loader)(path)? {
                    Some(text) => {
                        let mut st = self.state.lock().unwrap();
                        if st.total_bytes.saturating_add(text.len()) > MAX_ON_DEMAND_BYTES {
                            return Err(format!(
                                "data read byte budget exceeded (maximum {MAX_ON_DEMAND_BYTES} bytes per evaluation)"
                            ));
                        }
                        st.total_bytes += text.len();
                        let arc: Arc<str> = Arc::from(text.as_str());
                        st.local_ws.insert(target.to_owned(), Arc::clone(&arc));
                        st.loaded_ws.insert(target.to_owned(), arc);
                        Ok(text)
                    }
                    None => {
                        let mut st = self.state.lock().unwrap();
                        st.missing_data.insert(target.to_owned());
                        Err(format!("data resource `{target}` is not loaded"))
                    }
                }
            }
        }
    }

    fn read_package_text(
        &self,
        pkg: &PackageId,
        rel: &str,
        ctx: Option<&PackageImportContext>,
    ) -> Option<Result<String, String>> {
        if rel.is_empty() {
            return Some(Err(format!(
                "cannot read package root directory of `{pkg}` as a file"
            )));
        }
        let norm_rel = normalize_path(rel).unwrap_or_else(|| rel.to_owned());
        let key = (pkg.clone(), norm_rel.clone());
        {
            let mut st = self.state.lock().unwrap();
            st.observed_pkg.insert(key.clone());
            if let Some(cached) = st.local_pkg.get(&key) {
                return Some(Ok(cached.to_string()));
            }
        }
        if let Some(tracked) = self.world.package_data.get(&key) {
            return Some(Ok(tracked.text.to_string()));
        }
        {
            let mut st = self.state.lock().unwrap();
            if st.reads_count >= MAX_ON_DEMAND_READS {
                return Some(Err(format!(
                    "data read limit exceeded (maximum {MAX_ON_DEMAND_READS} on-demand reads per evaluation)"
                )));
            }
            st.reads_count += 1;
        }
        let rp = match ResourcePath::from_package_canonical(pkg.clone(), &norm_rel) {
            Ok(rp) => rp,
            Err(err) => return Some(Err(err.to_string())),
        };
        let loaded = match (self.loader)(&rp) {
            Ok(Some(text)) => Ok(text),
            Ok(None) => {
                let active_ctx = ctx.unwrap_or(self.pkg_ctx);
                active_ctx
                    .read_package_str(pkg, &norm_rel)
                    .map(|s| s.to_string())
            }
            Err(err) => Err(err),
        };
        match loaded {
            Ok(text) => {
                let mut st = self.state.lock().unwrap();
                if st.total_bytes.saturating_add(text.len()) > MAX_ON_DEMAND_BYTES {
                    return Some(Err(format!(
                        "data read byte budget exceeded (maximum {MAX_ON_DEMAND_BYTES} bytes per evaluation)"
                    )));
                }
                st.total_bytes += text.len();
                let arc: Arc<str> = Arc::from(text.as_str());
                st.local_pkg.insert(key.clone(), Arc::clone(&arc));
                st.loaded_pkg.insert(key, arc);
                Some(Ok(text))
            }
            Err(err) => Some(Err(err)),
        }
    }

    fn on_package_read(&self, pkg: &PackageId, rel: &str) {
        if !rel.is_empty()
            && let Some(norm_rel) = normalize_path(rel)
            && let Ok(mut st) = self.state.lock()
        {
            st.observed_pkg.insert((pkg.clone(), norm_rel));
        }
    }
}

#[derive(Clone)]
struct DocumentEvalOutcome {
    value: Result<Block, String>,
    missing_data: Arc<[String]>,
    observed_workspace_reads: Arc<[String]>,
    observed_package_reads: Arc<[(PackageId, String)]>,
}

#[memoize]
fn memo_eval_document(
    world: Tracked<WorkspaceWorld>,
    doc_path: &str,
    limits: EvalLimits,
) -> Option<Arc<DocumentEvalOutcome>> {
    let file = world.file(doc_path)?;
    let parsed = parse_source_file(doc_path, &file.text);
    if !parsed.diagnostics.is_empty() {
        let message = parsed
            .diagnostics
            .into_iter()
            .map(|d| d.message)
            .collect::<Vec<_>>()
            .join("\n");
        return Some(Arc::new(DocumentEvalOutcome {
            value: Err(message),
            missing_data: Arc::from([]),
            observed_workspace_reads: Arc::from([]),
            observed_package_reads: Arc::from([]),
        }));
    }

    let (present, _) = collect_not_closure(world, doc_path);
    let not_paths: Arc<[String]> = Arc::from(present);
    let shared = memo_shared_project(world, not_paths);
    if let Some(err) = shared.replacement_errors.first() {
        return Some(Arc::new(DocumentEvalOutcome {
            value: Err(err.clone()),
            missing_data: Arc::from([]),
            observed_workspace_reads: Arc::from([]),
            observed_package_reads: Arc::from([]),
        }));
    }
    let checked = match shared
        .project
        .check_standalone_document(doc_path, &parsed.program.root)
    {
        Ok(doc) => doc,
        Err(diags) => {
            let message = diags
                .into_iter()
                .map(|d| d.message())
                .collect::<Vec<_>>()
                .join("\n");
            return Some(Arc::new(DocumentEvalOutcome {
                value: Err(message),
                missing_data: Arc::from([]),
                observed_workspace_reads: Arc::from([]),
                observed_package_reads: Arc::from([]),
            }));
        }
    };

    let host = TrackedDataHost::new(world);
    let value = shared
        .project
        .eval_checked_document_with_limits(&checked, &host, limits)
        .map_err(|err| err.to_string());
    let missing_data: Arc<[String]> = Arc::from(
        host.missing
            .into_inner()
            .unwrap_or_default()
            .into_iter()
            .collect::<Vec<_>>(),
    );
    let observed_workspace_reads: Arc<[String]> = Arc::from(
        host.observed_ws
            .into_inner()
            .unwrap_or_default()
            .into_iter()
            .collect::<Vec<_>>(),
    );
    let observed_package_reads: Arc<[(PackageId, String)]> = Arc::from(
        host.observed_pkg
            .into_inner()
            .unwrap_or_default()
            .into_iter()
            .collect::<Vec<_>>(),
    );

    Some(Arc::new(DocumentEvalOutcome {
        value,
        missing_data,
        observed_workspace_reads,
        observed_package_reads,
    }))
}

#[derive(Clone)]
struct SingleWidgetOutcome {
    value: Result<WidgetValue, String>,
    missing_data: Arc<[String]>,
    observed_workspace_reads: Arc<[String]>,
    observed_package_reads: Arc<[(PackageId, String)]>,
}

#[memoize]
fn memo_eval_single_widget(
    world: Tracked<WorkspaceWorld>,
    doc_path: &str,
    doc_imports: Arc<[Import]>,
    snippet: &str,
    kind: WidgetSlotKind,
    limits: EvalLimits,
) -> Arc<SingleWidgetOutcome> {
    let not_paths: Arc<[String]> =
        Arc::from(collect_not_closure_from_imports(world, doc_path, &doc_imports));
    let shared = memo_shared_project(world, not_paths);
    if let Some(err) = shared.replacement_errors.first() {
        return Arc::new(SingleWidgetOutcome {
            value: Err(err.clone()),
            missing_data: Arc::from([]),
            observed_workspace_reads: Arc::from([]),
            observed_package_reads: Arc::from([]),
        });
    }
    let host = TrackedDataHost::new(world);

    let value = shared
        .project
        .eval_widget_snippet(doc_path, &doc_imports, snippet, kind, &host, limits)
        .map_err(format_doc_error);
    let missing_data: Arc<[String]> = Arc::from(
        host.missing
            .into_inner()
            .unwrap_or_default()
            .into_iter()
            .collect::<Vec<_>>(),
    );
    let observed_workspace_reads: Arc<[String]> = Arc::from(
        host.observed_ws
            .into_inner()
            .unwrap_or_default()
            .into_iter()
            .collect::<Vec<_>>(),
    );
    let observed_package_reads: Arc<[(PackageId, String)]> = Arc::from(
        host.observed_pkg
            .into_inner()
            .unwrap_or_default()
            .into_iter()
            .collect::<Vec<_>>(),
    );

    Arc::new(SingleWidgetOutcome {
        value,
        missing_data,
        observed_workspace_reads,
        observed_package_reads,
    })
}

fn format_doc_error(err: DocumentError) -> String {
    match err {
        DocumentError::Diagnostics(diags) => diags
            .into_iter()
            .map(|d| d.message())
            .collect::<Vec<_>>()
            .join("\n"),
        DocumentError::Execution(exec) => exec.to_string(),
    }
}

#[memoize]
fn memo_workspace_analysis(
    world: Tracked<WorkspaceWorld>,
    paths: Arc<[String]>,
) -> Arc<WorkspaceAnalysis> {
    let pkg_ctx = world.package_context();
    let mut loaded: Vec<(String, Arc<str>)> = Vec::with_capacity(paths.len());
    for path in paths.iter() {
        if let Some(file) = world.file(path) {
            loaded.push((path.clone(), file.text));
        }
    }
    let pairs: Vec<(&str, &str)> = loaded
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_ref()))
        .collect();
    Arc::new(WorkspaceAnalysis::analyze_with_context(
        &pairs,
        &[],
        &pkg_ctx.ctx,
    ))
}

/// Return `true` when UTF-8 byte `offset` in `source` lies inside a single-line
/// `p"..."` path literal (after `p"` and before any closing `"` or newline).
pub fn is_inside_path_literal(source: &str, offset: usize) -> bool {
    let offset = source.floor_char_boundary(offset.min(source.len()));
    let line_start = source[..offset].rfind('\n').map_or(0, |i| i + 1);
    find_active_path_literal(&source[line_start..offset]).is_some()
}

/// Return `true` when UTF-8 byte `offset` in `source` lies inside a single-line
/// `p"..."` path literal, Markdown link destination `](...)`, or WikiLink target `[[...]]`
/// (before `|` / `]]`) so callers (e.g. `notist lsp`) know to supply workspace asset paths.
pub fn is_inside_path_or_link_completion(source: &str, offset: usize, is_not: bool) -> bool {
    let offset = source.floor_char_boundary(offset.min(source.len()));
    let line_start = source[..offset].rfind('\n').map_or(0, |i| i + 1);
    let before = &source[line_start..offset];
    if find_active_path_literal(before).is_some() {
        return true;
    }
    if is_not {
        return false;
    }
    if find_active_wikilink(before).is_some() {
        return true;
    }
    if let Some(rel_open) = before.rfind("](") {
        let dest_before = &before[rel_open + 2..];
        if !dest_before.contains(')') && !dest_before.contains('\n') {
            return true;
        }
    }
    false
}

/// If the end of `line_before_cursor` is inside an unclosed `[[...` WikiLink
/// target (not yet closed by `]]` and not past a `|` display-label separator),
/// returns the byte offset (relative to `line_before_cursor`) right after `[[`.
fn find_active_wikilink(line_before_cursor: &str) -> Option<usize> {
    let open = line_before_cursor.rfind("[[")?;
    let after_open = &line_before_cursor[open + 2..];
    if after_open.contains("]]") || after_open.contains('|') {
        return None;
    }
    Some(open + 2)
}

fn find_wikilink_path_end(after: &str, offset: usize) -> usize {
    let next_open = after.find("[[");
    let mut best: Option<usize> = None;
    for delim in ["#", "|", "]]"] {
        if let Some(pos) = after.find(delim)
            && next_open.is_none_or(|o| pos < o)
        {
            best = Some(best.map_or(pos, |cur| cur.min(pos)));
        }
    }
    best.map_or(offset, |rel| offset + rel)
}

fn find_wikilink_anchor_end(after: &str, offset: usize) -> usize {
    let next_open = after.find("[[");
    let mut best: Option<usize> = None;
    for delim in ["|", "]]"] {
        if let Some(pos) = after.find(delim)
            && next_open.is_none_or(|o| pos < o)
        {
            best = Some(best.map_or(pos, |cur| cur.min(pos)));
        }
    }
    best.map_or(offset, |rel| offset + rel)
}

/// If the end of `line_before_cursor` is inside an open `p"..."` path literal,
/// returns the byte offset (relative to `line_before_cursor`) immediately after
/// the opening `"` of that literal.
fn find_active_path_literal(line_before_cursor: &str) -> Option<usize> {
    let bytes = line_before_cursor.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        if bytes[i] == b'"' {
            let is_path = i >= 1
                && bytes[i - 1] == b'p'
                && (i == 1 || !(bytes[i - 2].is_ascii_alphanumeric() || bytes[i - 2] == b'_'));
            let content_start = i + 1;
            i += 1;
            let mut closed = false;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                } else if bytes[i] == b'"' {
                    i += 1;
                    closed = true;
                    break;
                } else {
                    i += 1;
                }
            }
            if !closed {
                return is_path.then_some(content_start);
            }
        } else {
            i += 1;
        }
    }
    None
}

fn find_closing_quote(rest_of_line: &str) -> Option<usize> {
    let bytes = rest_of_line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
        } else if bytes[i] == b'"' {
            return Some(i);
        } else {
            i += 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use notist_core::{BlockKind, InlineKind};

    #[test]
    fn incremental_session_evaluates_widgets_tracks_data_deps_and_discovers_missing_imports() {
        let mut session = WorkspaceSession::new();
        session.set_file(
            "notes/doc.md",
            r#"#import "../lib/ui.not" as ui

# 标题

状态：#ui.show_ver()

#ui.banner()
"#,
        );

        assert_eq!(
            session.list_missing_imports("notes/doc.md"),
            vec!["lib/ui.not".to_owned()]
        );

        session.set_file(
            "lib/ui.not",
            r#"
fn show_ver() -> Inline {
    let v = read_text(p"../data/version.txt");
    strong(text(v))
}

fn banner() -> Block {
    callout("tip")[
        Hello from Notist!
    ]
}
"#,
        );
        assert!(session.list_missing_imports("notes/doc.md").is_empty());

        // Before data file is loaded, `banner` succeeds while `show_ver` reports missing data.
        let first = session.eval_widgets("notes/doc.md").expect("widgets");
        assert_eq!(first.widgets.len(), 2);
        assert!(first.widgets[0].value.is_err());
        assert_eq!(first.missing_data, vec!["data/version.txt".to_owned()]);
        assert!(matches!(
            &first.widgets[1].value,
            Ok(WidgetValue::Block(b)) if matches!(b.node().kind, BlockKind::Callout { .. })
        ));

        // Load data file -> `show_ver` automatically invalidates and succeeds.
        session.set_file("data/version.txt", "v2.1");
        let second = session.eval_widgets("notes/doc.md").expect("widgets");
        assert!(second.missing_data.is_empty());
        assert!(matches!(
            &second.widgets[0].value,
            Ok(WidgetValue::Inline(i))
                if matches!(i.node().kind, InlineKind::Strong(_)) && i.plain_text() == "v2.1"
        ));

        // Update unrelated data file & add lines above widgets -> both widgets stay valid
        // with updated UTF-16 ranges.
        session.set_file("data/other.txt", "ignored");
        session.set_file(
            "notes/doc.md",
            r#"#import "../lib/ui.not" as ui

# 标题

新增一行😀

状态：#ui.show_ver()

#ui.banner()
"#,
        );
        let third = session.eval_widgets("notes/doc.md").expect("widgets");
        assert!(third.widgets[0].value.is_ok());
        assert!(third.widgets[1].value.is_ok());
        assert!(third.widgets[0].range.from > second.widgets[0].range.from);

        // Mutate tracked data file -> `show_ver` immediately reflects v3.0.
        session.set_file("data/version.txt", "v3.0");
        let fourth = session.eval_widgets("notes/doc.md").expect("widgets");
        assert!(matches!(
            &fourth.widgets[0].value,
            Ok(WidgetValue::Inline(i)) if i.plain_text() == "v3.0"
        ));
    }

    #[test]
    fn per_file_ide_queries_auto_heading_slugs_link_warnings_and_replacements() {
        let mut session = WorkspaceSession::new();
        session.set_file(
            "lib/ui.not",
            "fn badge[label: Inline] -> Inline { strong(label) }\n",
        );
        session.set_file(
            "lib/custom_math.not",
            r#"fn math<C: Type = Inline>(source: String) -> C
where C == Inline || C == Block
{
    match C {
        Inline => strong(text(source)),
        Block => para(strong(text(source))),
        _ => compile_error("unreachable"),
    }
}
"#,
        );
        session.set_file(
            "notes/target.md",
            "# Guide\n\n## System Architecture\n\nDetails.\n",
        );
        session.set_file(
            "notes/index.md",
            r#"#import "../lib/ui.not" as ui

# Home

See [arch](./target.md#system-architecture), [bad anchor](./target.md#nope), [missing](./gone.md), and [pdf](./slides.pdf).

#ui.badge[OK] and $x^2$
"#,
        );

        // No syntax/type errors in `notes/index.md`
        let diags = session.file_diagnostics("notes/index.md");
        assert!(diags.is_empty(), "unexpected diagnostics: {diags:#?}");

        // Broken link + missing anchor warnings (while existing `slides.pdf` is accepted)
        let warnings = session.file_link_warnings("notes/index.md", |p| p == "notes/slides.pdf");
        assert_eq!(warnings.len(), 2, "warnings: {warnings:?}");
        assert!(warnings[0].message.contains("missing anchor `nope`"));
        assert!(warnings[1].message.contains("broken link `./gone.md`"));

        // Goto-definition on `[arch](./target.md#system-architecture)` jumps to line 2 heading
        let src = session.get_file("notes/index.md").unwrap();
        let link_pos = src.find("[arch]").unwrap() as u32 + 2;
        let def = session
            .file_goto_definition("notes/index.md", link_pos)
            .expect("goto heading slug");
        assert_eq!(def.module, "notes/target.md");
        let target_src = session.get_file("notes/target.md").unwrap();
        assert!(target_src[def.span.start as usize..].starts_with("## System Architecture"));

        // Applying `Notist.toml` replacement redirects `notist.math` -> `lib/custom_math.not::math`
        assert!(session.set_replacements(vec![ReplacementSpec {
            from_module: "notist".into(),
            from_name: "math".into(),
            to_module: "lib/custom_math.not".into(),
            to_name: "math".into(),
        }]));
        let widgets = session.eval_widgets("notes/index.md").expect("widgets");
        assert_eq!(widgets.widgets.len(), 2);
        assert!(matches!(
            &widgets.widgets[1].value,
            Ok(WidgetValue::Inline(i)) if matches!(i.node().kind, InlineKind::Strong(_)) && i.plain_text() == "x^2"
        ));
    }

    #[test]
    fn unified_check_file_reports_links_images_cross_module_compile_error_and_replacements() {
        let mut session = WorkspaceSession::new();
        session.set_file(
            "lib/check.not",
            r#"fn strict<C: Type>() -> Inline {
    match C {
        Inline => text("ok"),
        _ => compile_error("bad type arg"),
    }
}
"#,
        );
        session.set_file(
            "notes/index.md",
            r#"#import "../lib/check.not" as c

# Home

![ok](./logo.png)
![missing](./gone.png)
[broken](./nope.md)

#c.strict<Int>()
"#,
        );

        let diags = session.check_file("notes/index.md", |p| p == "notes/logo.png");
        assert!(diags.iter().any(|d| {
            d.severity == DiagnosticSeverity::Error
                && d.kind == WorkspaceDiagnosticKind::Image
                && d.message.contains("gone.png")
        }));
        assert!(!diags.iter().any(|d| d.message.contains("logo.png")));
        assert!(diags.iter().any(|d| {
            d.severity == DiagnosticSeverity::Warning
                && d.kind == WorkspaceDiagnosticKind::Link
                && d.message.contains("nope.md")
        }));
        assert!(diags.iter().any(|d| {
            d.severity == DiagnosticSeverity::Error
                && d.kind == WorkspaceDiagnosticKind::Type
                && d.module == "lib/check.not"
                && d.message.contains("bad type arg")
        }));

        // Replacement errors surface via `replacement_diagnostics`
        session.set_replacements(vec![ReplacementSpec {
            from_module: "notist".into(),
            from_name: "math".into(),
            to_module: "lib/missing.not".into(),
            to_name: "math".into(),
        }]);
        let rep_diags = session.replacement_diagnostics();
        assert_eq!(rep_diags.len(), 1);
        assert_eq!(rep_diags[0].kind, WorkspaceDiagnosticKind::Replacement);
        assert_eq!(rep_diags[0].severity, DiagnosticSeverity::Error);
        assert!(rep_diags[0].message.contains("lib/missing.not"));
    }

    #[test]
    fn path_completions_and_existence_ignore_canonical_package_module_keys() {
        let mut session = WorkspaceSession::new();
        session.set_file(
            "git+https://github.com/org/cards#cards/lib.not",
            "fn card(src: Path) -> Block;\n",
        );
        session.set_file("path+vendor/ui/lib.not", "fn badge() -> Inline;\n");
        session.set_file("docs/asset.json", "{}");
        session.set_file("docs/page.md", "# Test\n\n#card(p\"/\")\n");

        let offset = "# Test\n\n#card(p\"/".len() as u32;
        let completions = session.file_completions("docs/page.md", offset);
        let labels: Vec<&str> = completions.iter().map(|c| c.label.as_str()).collect();
        assert!(labels.contains(&"/docs/asset.json"), "labels: {labels:?}");
        assert!(
            !labels
                .iter()
                .any(|l| l.contains("git+") || l.contains("path+")),
            "canonical package keys must never leak into p\"...\" completions: {labels:?}"
        );
    }

    #[test]
    fn workspace_session_validates_and_evaluates_package_anchored_paths_against_file_tree() {
        use notist_core::{MemoryFileTree, PackageId};

        let foo_id = PackageId::path("vendor/foo");
        let foo_mod_key = foo_id.module_path("lib.not");

        let mut foo_tree = MemoryFileTree::new();
        foo_tree.insert("logo.png", b"png-bytes");
        foo_tree.insert("assets/icon.svg", b"<svg/>");
        foo_tree.insert("data.json", r#"{"title": "Session Foo"}"#);
        foo_tree.insert("note.txt", "Hello from FileTree");

        let valid_lib = r#"
fn card() -> Block {
    let title = read_json(p"./data.json").get("title").as_string("");
    let note = read_text(p"./note.txt");
    para(inlines((
        text(title + "|" + note + " "),
        image(p"./logo.png", "logo"),
        image(p"/assets/icon.svg", "icon"),
    )))
}
"#;
        foo_tree.insert("lib.not", valid_lib);

        let mut pkg_ctx = PackageImportContext {
            default_package: Some(PackageId::path(".")),
            strict_packages: true,
            ..PackageImportContext::default()
        };
        pkg_ctx.package_prefixes.insert(PackageId::path("."), None);
        pkg_ctx
            .package_prefixes
            .insert(foo_id.clone(), Some(foo_id.as_str().to_owned()));
        pkg_ctx
            .module_packages
            .insert(foo_mod_key.clone(), foo_id.clone());
        pkg_ctx
            .package_files
            .insert(foo_id.clone(), ["lib.not".to_owned()].into_iter().collect());
        pkg_ctx.package_deps.insert(
            PackageId::path("."),
            [("foo".to_owned(), (foo_id.clone(), "lib.not".to_owned()))]
                .into_iter()
                .collect(),
        );
        pkg_ctx.insert_package_tree(foo_id.clone(), Arc::new(foo_tree));

        let mut session = WorkspaceSession::new();
        session.set_file(&foo_mod_key, valid_lib);
        session.set_file("docs/page.md", "#import \"foo\" as foo\n\n#foo.card()\n");
        session.set_package_context(pkg_ctx);

        // Existing package files produce ZERO broken-path diagnostics!
        let ok_diags = session.check_file(&foo_mod_key, |_| false);
        assert!(
            ok_diags.is_empty(),
            "valid package paths must have zero diagnostics, got: {ok_diags:?}"
        );

        // Hover on `p"./logo.png"` reports the PackageId, relative path, and `exists`.
        let logo_offset = valid_lib.find("p\"./logo.png\"").unwrap() as u32 + 3;
        let hover = session
            .file_hover(&foo_mod_key, logo_offset)
            .expect("hover on package path");
        assert!(hover.contents.contains(foo_id.as_str()), "{}", hover.contents);
        assert!(hover.contents.contains("logo.png"), "{}", hover.contents);
        assert!(hover.contents.contains("exists"), "{}", hover.contents);

        // Evaluating consumer doc reads package data directly from FileTree with zero missing_data!
        let eval = session
            .eval_document("docs/page.md")
            .expect("eval_document result");
        assert!(eval.missing_data.is_empty(), "missing_data: {:?}", eval.missing_data);
        let block = eval.value.expect("eval succeeded");
        assert!(
            block.plain_text().contains("Session Foo|Hello from FileTree"),
            "plain_text: {}",
            block.plain_text()
        );

        // Missing package file (`p"./missing.png"`) DOES produce a broken-path diagnostic!
        let broken_lib = "fn bad() -> Inline { image(p\"./missing.png\", \"bad\") }\n";
        session.set_file(&foo_mod_key, broken_lib);
        let broken_diags = session.check_file(&foo_mod_key, |_| false);
        assert!(
            broken_diags.iter().any(|d| {
                d.kind == WorkspaceDiagnosticKind::Path
                    && d.message.contains("missing.png")
            }),
            "expected broken-path diagnostic for missing package file, got: {broken_diags:?}"
        );
    }

    #[test]
    fn wikilink_nested_chinese_resolution_goto_def_backlinks_and_zero_warnings() {
        let mut session = WorkspaceSession::new();
        let draft_path = "scopes/学校/研究生毕设/history/2026-06 开题/Rua/毕设Draft.md";
        let draft_src = "# 毕设开题\n\n## 三个关键问题\n\n正文内容。\n";
        let index_src = "# 索引\n\n参考 [[毕设Draft#三个关键问题]] 以及 [[Rua/毕设Draft|开题草稿]] 和 [[毕设Draft]]。\n";
        session.set_file(draft_path, draft_src);
        session.set_file("notes/index.md", index_src);
        session.set_file("assets/arch.png", "png");

        // Zero broken-link warnings for valid nested Chinese WikiLinks!
        let warnings = session.file_link_warnings("notes/index.md", |_| false);
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");

        // Goto-definition on `[[毕设Draft#三个关键问题]]` jumps to exact heading span.
        let wl_pos = index_src.find("[[毕设Draft#三个关键问题]]").unwrap() as u32 + 4;
        let def = session
            .file_goto_definition("notes/index.md", wl_pos)
            .expect("goto wikilink heading");
        assert_eq!(def.module, draft_path);
        assert!(
            draft_src[def.span.start as usize..].starts_with("## 三个关键问题"),
            "unexpected target span: {:?}",
            &draft_src[def.span.start as usize..]
        );

        // References (backlinks) on `## 三个关键问题` include the incoming WikiLink!
        let heading_off = draft_src.find("## 三个关键问题").unwrap() as u32 + 4;
        let heading_refs = session.file_references(draft_path, heading_off, false);
        assert_eq!(heading_refs.len(), 1, "heading_refs: {heading_refs:?}");
        assert_eq!(heading_refs[0].module, "notes/index.md");
        assert_eq!(
            &index_src[heading_refs[0].span.start as usize..heading_refs[0].span.end as usize],
            "[[毕设Draft#三个关键问题]]"
        );

        // References on the document title heading `# 毕设开题` include whole-doc WikiLinks!
        let title_refs = session.file_references(draft_path, 2, false);
        assert_eq!(title_refs.len(), 2, "title_refs: {title_refs:?}");

        // Non-document asset requires explicit extension (`[[arch.png]]` OK, bare `[[arch]]` broken).
        session.set_file("notes/assets.md", "OK [[arch.png]], bad [[arch]].\n");
        let asset_warns = session.file_link_warnings("notes/assets.md", |_| false);
        assert_eq!(asset_warns.len(), 1, "asset_warns: {asset_warns:?}");
        assert!(asset_warns[0].message.contains("broken wikilink `arch`"));
    }

    #[test]
    fn wikilink_multi_folder_and_multi_frontend_ambiguity_diagnostics_and_quick_fixes() {
        // 1. Multi-folder collision: `a/README.md` vs `b/README.md`
        let mut session = WorkspaceSession::new();
        session.set_file("a/README.md", "# A\n");
        session.set_file("b/README.md", "# B\n");
        let doc_src = "Ambiguous [[README#a|Read]] and ok [[a/README]].\n";
        session.set_file("index.md", doc_src);

        let warns = session.file_link_warnings("index.md", |_| false);
        assert_eq!(warns.len(), 1, "warns: {warns:?}");
        assert!(warns[0].message.contains("ambiguous wikilink `README#a`"));
        assert!(warns[0].message.contains("a/README.md"));
        assert!(warns[0].message.contains("b/README.md"));

        let amb_start = doc_src.find("[[README#a|Read]]").unwrap() as u32;
        let actions = session.file_code_actions("index.md", Span::new(amb_start, amb_start + 5));
        let replacements: Vec<String> = actions
            .iter()
            .map(|a| {
                let edit = &a.edits[0];
                let mut patched = doc_src.to_owned();
                patched.replace_range(
                    edit.span.start as usize..edit.span.end as usize,
                    &edit.new_text,
                );
                patched
            })
            .collect();
        assert!(
            replacements
                .iter()
                .any(|s| s.starts_with("Ambiguous [[a/README#a|Read]]")),
            "expected `a/README` quick fix preserving #anchor and |label: {replacements:?}"
        );
        assert!(
            replacements
                .iter()
                .any(|s| s.starts_with("Ambiguous [[b/README#a|Read]]")),
            "expected `b/README` quick fix preserving #anchor and |label: {replacements:?}"
        );

        // 2. Multi-document-frontend extension collision (`&["md", "notmd"]`)
        let mut multi = WorkspaceSession::new();
        multi.set_file("foo.md", "# Foo MD\n");
        multi.set_file("foo.notmd", "# Foo NotMD\n");
        let multi_src = "Collision [[foo]] and relative [[./foo]] and explicit [[foo.md]] / [[foo.notmd]].\n";
        multi.set_file("index.md", multi_src);

        let exts = &["md", "notmd"];
        let multi_warns = multi.file_link_warnings_with_extensions("index.md", exts, |_| false);
        assert_eq!(multi_warns.len(), 2, "multi_warns: {multi_warns:?}");
        assert!(
            multi_warns
                .iter()
                .all(|w| w.message.contains("specify the file extension")),
            "expected extension-required ambiguity diagnostic: {multi_warns:?}"
        );

        let foo_start = multi_src.find("[[foo]]").unwrap() as u32;
        let foo_actions = multi.file_code_actions_with_extensions(
            "index.md",
            Span::new(foo_start, foo_start + 5),
            exts,
        );
        let new_texts: Vec<&str> = foo_actions
            .iter()
            .map(|a| a.edits[0].new_text.as_str())
            .collect();
        assert!(new_texts.contains(&"foo.md"), "new_texts: {new_texts:?}");
        assert!(new_texts.contains(&"foo.notmd"), "new_texts: {new_texts:?}");
    }

    #[test]
    fn wikilink_and_markdown_link_completions_assets_exclusions_and_negative_guards() {
        let mut session = WorkspaceSession::new();
        let pkg_id = PackageId::path("/ext/dep");
        let ext_mod_key = pkg_id.module_path("lib.not");
        let mut pkg_ctx = PackageImportContext::default();
        pkg_ctx.module_packages.insert(ext_mod_key.clone(), pkg_id);
        session.set_package_context(pkg_ctx);
        session.set_file(&ext_mod_key, "fn helper() -> Int { 1 }\n");

        let draft_path = "scopes/学校/研究生毕设/history/2026-06 开题/Rua/毕设Draft.md";
        session.set_file(draft_path, "# 毕设开题\n\n## 三个关键问题\n\n## System Overview\n");
        session.set_file("a/README.md", "# A\n");
        session.set_file("b/README.md", "# B\n");
        let extra = vec!["assets/arch.png".to_owned(), "docs/slides.pdf".to_owned()];

        // 1. Empty `[[` inside `[[]]` offers shortest unique forms and does NOT eat `]]`
        let src_empty = "See [[]]\n";
        session.set_file("notes/index.md", src_empty);
        let off_empty = src_empty.find("[[]]").unwrap() as u32 + 2;
        let items = session.file_completions_with_extra_paths("notes/index.md", off_empty, &extra);
        let labels: Vec<&str> = items.iter().map(|c| c.label.as_str()).collect();
        assert!(labels.contains(&"毕设Draft"), "labels: {labels:?}");
        assert!(labels.contains(&"a/README"), "labels: {labels:?}");
        assert!(labels.contains(&"b/README"), "labels: {labels:?}");
        assert!(labels.contains(&"arch.png"), "labels: {labels:?}");
        assert!(
            !items
                .iter()
                .any(|c| c.detail.as_deref() == Some(ext_mod_key.as_str())),
            "external package module must never leak into wikilink completions: {items:?}"
        );
        // Replace span must NOT eat the closing `]]`
        for item in &items {
            assert_eq!(item.replace_span, Span::new(off_empty, off_empty));
        }

        // 2. Chinese prefix `[[毕设` filters cleanly
        let src_zh = "See [[毕设]]\n";
        session.set_file("notes/index.md", src_zh);
        let off_zh = src_zh.find("]]").unwrap() as u32;
        let zh_items = session.file_completions_with_extra_paths("notes/index.md", off_zh, &extra);
        assert_eq!(zh_items.len(), 1, "zh_items: {zh_items:?}");
        assert_eq!(zh_items[0].label, "毕设Draft");
        assert_eq!(zh_items[0].detail.as_deref(), Some(draft_path));
        assert_eq!(
            zh_items[0].replace_span,
            Span::new(src_zh.find("毕设").unwrap() as u32, off_zh)
        );

        // 3. Anchor completion `[[毕设Draft#`
        let src_anchor = "See [[毕设Draft#]]\n";
        session.set_file("notes/index.md", src_anchor);
        let off_anchor = src_anchor.find("]]").unwrap() as u32;
        let anchor_items =
            session.file_completions_with_extra_paths("notes/index.md", off_anchor, &extra);
        let anchor_labels: Vec<&str> = anchor_items.iter().map(|c| c.label.as_str()).collect();
        assert!(anchor_labels.contains(&"三个关键问题"), "anchors: {anchor_labels:?}");
        assert!(anchor_labels.contains(&"system-overview"), "anchors: {anchor_labels:?}");
        for item in &anchor_items {
            assert_eq!(item.replace_span, Span::new(off_anchor, off_anchor));
        }

        // 4. Text after `|` in `[[毕设Draft|label` is display label -> no completion spam
        let src_pipe = "See [[毕设Draft|展示]]\n";
        session.set_file("notes/index.md", src_pipe);
        let off_pipe = src_pipe.find("]]").unwrap() as u32;
        assert!(
            session
                .file_completions_with_extra_paths("notes/index.md", off_pipe, &extra)
                .is_empty()
        );

        // 5. Markdown `](...)` includes workspace assets (`extra_paths`) and excludes external package modules
        let src_md = "![图]()\n";
        session.set_file("notes/index.md", src_md);
        let off_md = src_md.find(')').unwrap() as u32;
        let md_items = session.file_completions_with_extra_paths("notes/index.md", off_md, &extra);
        let md_labels: Vec<&str> = md_items.iter().map(|c| c.label.as_str()).collect();
        assert!(md_labels.contains(&"../assets/arch.png"), "md_labels: {md_labels:?}");
        assert!(md_labels.contains(&"../docs/slides.pdf"), "md_labels: {md_labels:?}");
        assert!(
            !md_items
                .iter()
                .any(|c| c.detail.as_deref() == Some(ext_mod_key.as_str())),
            "external package module must never leak into ](...) completions: {md_items:?}"
        );

        // 6. Negative guards: plain `[` and plain `(` in Markdown prose return EMPTY completions!
        for prose in ["Hello [link text", "Just [", "Normal prose (note", "Call foo("] {
            session.set_file("notes/index.md", prose);
            let off = prose.len() as u32;
            let got = session.file_completions_with_extra_paths("notes/index.md", off, &extra);
            assert!(
                got.is_empty(),
                "expected empty completions for Markdown prose `{prose}`, got: {got:?}"
            );
        }

        // 7. Non-char-boundary offsets inside multi-byte UTF-8 (`（`, CJK, emoji) must never panic.
        let utf8_doc = "参考（中文🦀）[[毕设Draft#三个]] 与 [图](../assets/arch.png) 与 p\"../assets/\"\n";
        session.set_file("notes/index.md", utf8_doc);
        for off in 0..=(utf8_doc.len() + 2) {
            let _ = is_inside_path_literal(utf8_doc, off);
            let _ = is_inside_path_or_link_completion(utf8_doc, off, false);
            let _ = is_inside_path_or_link_completion(utf8_doc, off, true);
            let _ = session.file_completions_with_extra_paths("notes/index.md", off as u32, &extra);
        }
    }
}
