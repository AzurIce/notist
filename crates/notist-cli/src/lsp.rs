use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use notist::{
    Attrs, Block, BlockKind, CustomNode, CustomValue, DOCUMENT_FRONTEND_EXTENSIONS,
    DiagnosticSeverity as CoreSeverity, DiscoverOptions, EditorDocument, EvaluatedDocument,
    FileTree, Inline,
    InlineKind, InspectDiagnostic, InspectOptions, LineIndex, LinkKind, MAX_READ_BYTES, PackageId,
    ProjectContext, ProjectKey, PublishOwner, PublishPlan, ResourcePath, ResourceRoot, RootedDir,
    Span, Utf16OffsetMap, Utf16Position, Utf16Range, WidgetSlotKind, WidgetValue,
    WikiLinkResolution, WorkspaceSession, discover_workspace_sources, encode_url_path,
    heading_slug, is_document_extension, is_inside_path_or_link_completion,
    is_workspace_source_path, package_slug, percent_decode_path, relative_posix_path,
    resolve_document_anchor, resolve_wikilink_target, split_wikilink_raw,
};
use notist::manifest::ManifestCache;
use notist::packages::{
    DiskFileTree, PackageComponents, ResolveMode, ResolvedPackageComponent, ResolvedPackageEnv,
    default_git_cache_root,
};
use notist_core::ide::{
    CompletionKind, DocumentSymbol as NotcSymbol, SymbolKind as NotcSymbolKind,
    resolve_local_link_target,
};
use notist_html::{
    DefaultRenderHooks, RenderHooks, collect_custom_nodes, collect_document_headings,
    collect_resource_paths, escape_attribute, escape_text, is_safe_url, render_block_to,
    render_inline_to, web_component_script_candidates, web_component_tag,
};
use serde::{Deserialize, Serialize};
use tower_lsp::jsonrpc::{Error as RpcError, Result};
use tower_lsp::lsp_types::{
    CodeAction, CodeActionKind, CodeActionOptions, CodeActionOrCommand, CodeActionParams,
    CodeActionProviderCapability, CodeActionResponse, CompletionItem, CompletionItemKind,
    CompletionOptions, CompletionParams, CompletionResponse, CompletionTextEdit, Diagnostic,
    DiagnosticRelatedInformation, DiagnosticSeverity, DidChangeTextDocumentParams,
    DidChangeWatchedFilesParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    DidSaveTextDocumentParams, DocumentSymbol, DocumentSymbolParams, DocumentSymbolResponse,
    FileChangeType, FileEvent, GotoDefinitionParams, GotoDefinitionResponse, Hover, HoverContents,
    HoverParams,
    HoverProviderCapability, InitializeParams, InitializeResult, InitializedParams, Location,
    MarkupContent, MarkupKind, NumberOrString, OneOf, ParameterInformation, ParameterLabel,
    Position, PrepareRenameResponse, ProgressParams, ProgressParamsValue, Range, ReferenceParams,
    RenameOptions, RenameParams, SemanticToken as LspSemanticToken, SemanticTokenModifier,
    SemanticTokenType, SemanticTokens, SemanticTokensFullOptions, SemanticTokensLegend,
    SemanticTokensOptions, SemanticTokensParams, SemanticTokensResult,
    SemanticTokensServerCapabilities, ServerCapabilities, SignatureHelp, SignatureHelpOptions,
    SignatureHelpParams, SignatureInformation, SymbolInformation, SymbolKind,
    TextDocumentContentChangeEvent, TextDocumentPositionParams, TextDocumentSyncCapability,
    TextDocumentSyncKind, TextEdit, Url, WorkDoneProgress, WorkDoneProgressBegin,
    WorkDoneProgressCreateParams, WorkDoneProgressEnd, WorkDoneProgressReport, WorkspaceEdit,
    WorkspaceSymbolParams,
    notification::Progress,
    request::WorkDoneProgressCreate,
};
use tower_lsp::{Client, LanguageServer, LspService, Server};

/// Run the language server over stdio backed by per-project [`WorkspaceSession`]s.
pub async fn serve(config_path: Option<PathBuf>) {
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();
    let (service, socket) =
        LspService::build(move |client| Backend::new(client, config_path.clone()))
            .custom_method("notist/editorDecor", Backend::editor_decor)
            .custom_method("notist/evalWidgets", Backend::eval_widgets)
            .custom_method("notist/evaluateDocument", Backend::evaluate_document)
            .custom_method("notist/renderDocument", Backend::render_document)
            .custom_method("notist/inspectDocument", Backend::inspect_document)
            .custom_method("notist/readPackageAsset", Backend::read_package_asset)
            .custom_method("notist/readVirtualDocument", Backend::read_virtual_document)
            .finish();
    Server::new(stdin, stdout, socket).serve(service).await;
}

struct Backend {
    client: Client,
    config_path: Option<PathBuf>,
    workspace_root: tokio::sync::Mutex<Option<PathBuf>>,
    supports_progress: tokio::sync::Mutex<bool>,
    /// Lane 0: open editor overlays (Layer 2) + version + per-version EditorDecor cache.
    /// Never waits on `state` so `notist/editorDecor` stays sub-millisecond.
    documents: Arc<tokio::sync::Mutex<HashMap<Url, OpenDocument>>>,
    /// Lane 1 & Lane 2: per-project isolated sessions, disk snapshots (Layer 1),
    /// tracked data files, authorized preview asset allowlists, and diffed diagnostics.
    state: Arc<tokio::sync::Mutex<LspState>>,
    /// Synchronization barrier ensuring watched-file disk updates commit into
    /// `state` before subsequent `evalWidgets` / `renderDocument` requests run.
    watched_sync: Arc<WatchedSyncBarrier>,
}

impl Backend {
    fn new(client: Client, config_path: Option<PathBuf>) -> Self {
        Self {
            client,
            config_path: config_path.clone(),
            workspace_root: tokio::sync::Mutex::new(None),
            supports_progress: tokio::sync::Mutex::new(false),
            documents: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            state: Arc::new(tokio::sync::Mutex::new(LspState::new(config_path))),
            watched_sync: WatchedSyncBarrier::new(),
        }
    }
}

struct WatchedSyncState {
    next_ticket: u64,
    pending: BTreeSet<u64>,
    completed_watermark: u64,
}

struct WatchedSyncBarrier {
    /// Serializes watched-file disk syncs so overlapping notifications never
    /// race or overwrite newer disk snapshots with older ones.
    sync_lock: tokio::sync::Mutex<()>,
    inner: std::sync::Mutex<WatchedSyncState>,
    completed_tx: tokio::sync::watch::Sender<u64>,
    completed_rx: tokio::sync::watch::Receiver<u64>,
}

struct WatchedSyncGuard {
    barrier: Arc<WatchedSyncBarrier>,
    ticket: u64,
}

impl WatchedSyncBarrier {
    fn new() -> Arc<Self> {
        let (completed_tx, completed_rx) = tokio::sync::watch::channel(0);
        Arc::new(Self {
            sync_lock: tokio::sync::Mutex::new(()),
            inner: std::sync::Mutex::new(WatchedSyncState {
                next_ticket: 0,
                pending: BTreeSet::new(),
                completed_watermark: 0,
            }),
            completed_tx,
            completed_rx,
        })
    }

    fn current_ticket(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .next_ticket
    }

    /// Synchronously register a pending disk sync BEFORE any `.await`.
    fn begin(self: &Arc<Self>) -> WatchedSyncGuard {
        let ticket = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.next_ticket += 1;
            let ticket = inner.next_ticket;
            inner.pending.insert(ticket);
            ticket
        };
        WatchedSyncGuard {
            barrier: Arc::clone(self),
            ticket,
        }
    }

    async fn lock_sync(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.sync_lock.lock().await
    }

    /// Wait until all disk syncs registered before this call have committed
    /// their updates into `LspState`.
    async fn wait_for_pending(&self) {
        let target = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.pending.is_empty() {
                return;
            }
            inner.next_ticket
        };
        let mut rx = self.completed_rx.clone();
        let _ = rx.wait_for(|&done| done >= target).await;
    }
}

impl Drop for WatchedSyncGuard {
    fn drop(&mut self) {
        let mut inner = self
            .barrier
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        inner.pending.remove(&self.ticket);
        let watermark = inner
            .pending
            .first()
            .map(|&min_pending| min_pending - 1)
            .unwrap_or(inner.next_ticket);
        if watermark > inner.completed_watermark {
            inner.completed_watermark = watermark;
            let _ = self.barrier.completed_tx.send(watermark);
        }
    }
}

#[derive(Clone)]
struct OpenDocument {
    source: Arc<str>,
    version: i32,
    cached_decor: Option<Arc<EditorDocument<Utf16Range>>>,
}

#[derive(Clone)]
struct TrackedDataEntry {
    content_hash: u64,
    len: usize,
}

#[derive(Clone)]
struct AuthorizedPackageAsset {
    rel: String,
    files: Arc<dyn FileTree>,
}

#[derive(Clone)]
enum VirtualDocTarget {
    Builtin,
    Git {
        rel: String,
        files: Arc<dyn FileTree>,
    },
}

/// Isolated LSP state for a single logical project (`ProjectKey`), enforcing
/// strict 3-layer source precedence (`disk/package` < `open overlays` < `transient`)
/// and per-project dependency/replacement/session isolation (`L1`–`L5`).
struct ProjectLspState {
    key: ProjectKey,
    vroot: PathBuf,
    context: Option<ProjectContext>,
    session: WorkspaceSession,
    /// Layer 1: disk & package snapshots (`module_key -> source`).
    disk_sources: HashMap<String, Arc<str>>,
    /// Canonical `module_key -> LSP URI` (editable `file://` for workspace & `path+`
    /// deps; read-only `notist-git://` for git deps; `notist-builtin:///` for builtins).
    files: HashMap<String, Url>,
    uri_to_rel: HashMap<Url, String>,
    /// Writable filesystem paths mapped into this project (`canon_fs_path -> module keys`).
    fs_to_rels: HashMap<PathBuf, BTreeSet<String>>,
    /// Read-only virtual documents registered by this project (`notist-git://`, `notist-builtin://`).
    virtual_docs: HashMap<Url, VirtualDocTarget>,
    /// Tracked workspace data files (`rel -> fingerprint`).
    data_files: HashMap<String, TrackedDataEntry>,
    /// Tracked `path+` package data files (`(PackageId, rel) -> fingerprint`).
    package_data_files: HashMap<(PackageId, String), TrackedDataEntry>,
    /// Manifest / package / extension diagnostics for this project.
    manifest_uri: Option<Url>,
    manifest_error: Option<String>,
    extension_errors: Vec<String>,
    /// Authorized `PublishPlan` package asset allowlists per rendered document URI (`L4`).
    doc_authorized_assets: HashMap<Url, HashMap<String, AuthorizedPackageAsset>>,
    /// Tracks whether `sync_context` has been executed at least once.
    context_initialized: bool,
}

impl ProjectLspState {
    fn new(key: ProjectKey) -> Self {
        #[allow(unused_mut)]
        let mut session = WorkspaceSession::new();
        #[cfg(feature = "ssg")]
        session.mount_notist_modules(notist_ssg::virtual_modules());

        let vroot = key.logical_root().to_path_buf();
        let manifest_uri = key
            .manifest_path()
            .and_then(|p| Url::from_file_path(p).ok());

        let mut project = Self {
            key,
            vroot,
            context: None,
            session,
            disk_sources: HashMap::new(),
            files: HashMap::new(),
            uri_to_rel: HashMap::new(),
            fs_to_rels: HashMap::new(),
            virtual_docs: HashMap::new(),
            data_files: HashMap::new(),
            package_data_files: HashMap::new(),
            manifest_uri,
            manifest_error: None,
            extension_errors: Vec::new(),
            doc_authorized_assets: HashMap::new(),
            context_initialized: false,
        };
        project.register_builtin_virtual_docs();
        project
    }

    fn package_env(&self) -> Option<&Arc<ResolvedPackageEnv>> {
        self.context.as_ref().and_then(|c| c.packages.as_ref())
    }

    fn register_builtin_virtual_docs(&mut self) {
        let keys: Vec<String> = self
            .session
            .package_context()
            .notist_modules
            .keys()
            .map(|rel| format!("notist/{rel}"))
            .collect();
        for module_key in keys {
            if let Some(uri) = builtin_virtual_uri(&module_key) {
                self.virtual_docs.insert(uri, VirtualDocTarget::Builtin);
            }
        }
    }

    fn register_uri(&mut self, uri: &Url, fs_path: Option<&Path>) -> Option<String> {
        if let Some(existing) = self.uri_to_rel.get(uri) {
            return Some(existing.clone());
        }
        if let Some(path) = fs_path {
            let canon = canonical_or_norm(path);
            if let Some(rels) = self.fs_to_rels.get(&canon)
                && let Some(first) = rels.iter().next()
            {
                self.uri_to_rel.insert(uri.clone(), first.clone());
                return Some(first.clone());
            }
        }
        let rel = match fs_path {
            Some(path) => path_to_rel_under_vroot(&self.vroot, path),
            None => {
                let raw = uri.path().trim_start_matches('/');
                if raw.is_empty() {
                    return None;
                }
                normalize_rel(raw)
            }
        };
        if rel.is_empty() {
            return None;
        }
        self.uri_to_rel.insert(uri.clone(), rel.clone());
        self.files.insert(rel.clone(), uri.clone());
        if let Some(path) = fs_path {
            self.fs_to_rels
                .entry(canonical_or_norm(path))
                .or_default()
                .insert(rel.clone());
        }
        Some(rel)
    }

    /// Resolve effective Layer 2 > Layer 1 source for `rel`, ensuring an active
    /// open editor overlay ALWAYS takes precedence over disk/package snapshots (`L2`).
    fn apply_effective_source(
        &mut self,
        rel: &str,
        open_docs: &HashMap<Url, OpenDocument>,
    ) -> bool {
        if let Some(uri) = self.files.get(rel)
            && let Some(open) = open_docs.get(uri)
        {
            return self.session.set_file(rel, Arc::clone(&open.source));
        }
        if let Some(disk) = self.disk_sources.get(rel) {
            return self.session.set_file(rel, Arc::clone(disk));
        }
        false
    }

    /// Ensure any missing `.not` imports or statically linked documents
    /// reachable from `rel` are loaded from disk (Layer 1) without overwriting
    /// any active open overlays (Layer 2).
    fn load_reachable_disk_deps(
        &mut self,
        rel: &str,
        open_docs: &HashMap<Url, OpenDocument>,
    ) {
        let mut queue: VecDeque<String> = VecDeque::new();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        seen.insert(rel.to_owned());
        queue.push_back(rel.to_owned());

        while let Some(cur) = queue.pop_front() {
            let Some(summary) = self.session.document_summary(&cur) else {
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
                if self.session.has_file(&target_rel) {
                    if target_rel.ends_with(".not") {
                        queue.push_back(target_rel);
                    }
                    continue;
                }
                if self.session.notist_module_source(&target_rel).is_some() {
                    continue;
                }
                if !is_safe_rel_path(&target_rel) {
                    continue;
                }
                let Ok(rooted) = RootedDir::open(&self.vroot) else {
                    continue;
                };
                let Ok(bytes) = rooted.read_bounded(&target_rel, MAX_READ_BYTES) else {
                    continue;
                };
                let Ok(text) = String::from_utf8(bytes) else {
                    continue;
                };
                let fs_path = canonical_or_norm(&self.vroot.join(&target_rel));
                let Ok(uri) = Url::from_file_path(&fs_path) else {
                    continue;
                };
                let disk_arc: Arc<str> = Arc::from(text);
                self.disk_sources
                    .insert(target_rel.clone(), Arc::clone(&disk_arc));
                self.uri_to_rel.insert(uri.clone(), target_rel.clone());
                self.files.insert(target_rel.clone(), uri.clone());
                self.fs_to_rels
                    .entry(fs_path)
                    .or_default()
                    .insert(target_rel.clone());
                let effective = open_docs
                    .get(&uri)
                    .map(|d| Arc::clone(&d.source))
                    .unwrap_or(disk_arc);
                self.session.set_file(&target_rel, effective);
                if target_rel.ends_with(".not") {
                    queue.push_back(target_rel);
                }
            }
        }
    }

    /// Resolve/refresh this project's [`ProjectContext`] in `CacheOnly` mode
    /// (never invoking network `git`), updating package modules, virtual read-only
    /// URIs, and replacement rules while strictly preserving active Layer 2 editor
    /// overlays (`L1`, `L2`, `D7.4`).
    ///
    /// Returns `(changed, stale_uris_to_clear)`.
    fn sync_context(
        &mut self,
        open_docs: &HashMap<Url, OpenDocument>,
        manifest_cache: &mut ManifestCache,
    ) -> (bool, Vec<Url>) {
        self.context_initialized = true;
        let old_dep_keys: BTreeSet<String> = self
            .context
            .as_ref()
            .and_then(|c| c.packages.as_ref())
            .map(|env| env.dep_modules.iter().map(|m| m.module_key.clone()).collect())
            .unwrap_or_default();

        let ctx = match ProjectContext::resolve_key(
            &self.key,
            ResolveMode::CacheOnly,
            None,
            manifest_cache,
        ) {
            Ok(ctx) => ctx,
            Err(err) => {
                self.manifest_error = Some(err);
                self.extension_errors.clear();
                self.context = None;
                let mut cleared_uris = Vec::new();
                for old_key in old_dep_keys {
                    if let Some(uri) = self.files.get(&old_key).cloned()
                        && !open_docs.contains_key(&uri)
                    {
                        self.remove_module_entry(&old_key, &uri);
                        cleared_uris.push(uri);
                    }
                }
                let ctx_changed = self.session.set_package_context(Default::default());
                let rep_changed = self.session.set_replacements(Vec::new());
                return (ctx_changed || rep_changed || !cleared_uris.is_empty(), cleared_uris);
            }
        };

        self.vroot = ctx.logical_root.clone();
        self.manifest_uri = ctx
            .manifest_path
            .as_ref()
            .and_then(|p| Url::from_file_path(p).ok());
        self.extension_errors = ctx.extension_errors.clone();

        let mut new_dep_keys: BTreeSet<String> = BTreeSet::new();
        let mut dep_source_changed = false;
        self.virtual_docs.clear();
        self.register_builtin_virtual_docs();

        let ctx_changed = if let Some(pkg_env) = &ctx.packages {
            let mut env_for_ctx = (**pkg_env).clone();
            env_for_ctx.bind_vroot(&self.vroot);

            for dep_mod in &env_for_ctx.dep_modules {
                new_dep_keys.insert(dep_mod.module_key.clone());
                self.disk_sources
                    .insert(dep_mod.module_key.clone(), Arc::clone(&dep_mod.source));

                let uri = if dep_mod.pkg_id.as_str().starts_with("git+") {
                    // Git snapshots ALWAYS get read-only virtual URIs (`L2`) so editors
                    // never open shared `~/.cache/notist/git/...` as writable files.
                    let pkg_slug_str = env_for_ctx
                        .package_components
                        .get(&dep_mod.pkg_id)
                        .map(|c| c.pkg_slug.clone())
                        .unwrap_or_else(|| package_slug(&dep_mod.pkg_id, dep_mod.pkg_id.as_str()));
                    let commit_opt = env_for_ctx
                        .package_commits
                        .get(&dep_mod.pkg_id)
                        .map(String::as_str);
                    let pkg_rel = env_for_ctx
                        .import_context
                        .package_source_location(&dep_mod.module_key)
                        .map(|(_, rel)| rel.to_owned())
                        .unwrap_or_else(|| dep_mod.module_key.clone());
                    let vuri = git_virtual_uri(&pkg_slug_str, commit_opt, &pkg_rel);
                    if let Some(tree) = env_for_ctx
                        .import_context
                        .package_trees
                        .get(&dep_mod.pkg_id)
                        .cloned()
                    {
                        self.virtual_docs.insert(
                            vuri.clone(),
                            VirtualDocTarget::Git {
                                rel: pkg_rel,
                                files: tree,
                            },
                        );
                    }
                    vuri
                } else {
                    // Local `path+` dependency stays an editable `file://` URI (`L2`).
                    let canon_fs = canonical_or_norm(&dep_mod.fs_path);
                    self.fs_to_rels
                        .entry(canon_fs.clone())
                        .or_default()
                        .insert(dep_mod.module_key.clone());
                    Url::from_file_path(&canon_fs)
                        .unwrap_or_else(|_| git_virtual_uri("path", None, &dep_mod.module_key))
                };

                self.files.insert(dep_mod.module_key.clone(), uri.clone());
                self.uri_to_rel
                    .insert(uri.clone(), dep_mod.module_key.clone());

                // Strict Layer 2 > Layer 1 precedence: NEVER overwrite an active
                // unsaved editor overlay with the disk/package snapshot (`L2`)!
                let effective = open_docs
                    .get(&uri)
                    .map(|d| Arc::clone(&d.source))
                    .unwrap_or_else(|| Arc::clone(&dep_mod.source));
                if self.session.set_file(&dep_mod.module_key, effective) {
                    dep_source_changed = true;
                }
            }

            if env_for_ctx.warnings.is_empty() {
                self.manifest_error = None;
            } else {
                self.manifest_error = Some(env_for_ctx.warnings.join("\n"));
            }
            self.session
                .set_package_context(env_for_ctx.import_context)
        } else {
            self.manifest_error = None;
            self.session.set_package_context(Default::default())
        };

        // Remove stale dependency modules no longer in the resolved graph (`L1`).
        let mut stale_uris = Vec::new();
        for old_key in old_dep_keys.difference(&new_dep_keys) {
            if let Some(uri) = self.files.get(old_key).cloned()
                && !open_docs.contains_key(&uri)
            {
                self.remove_module_entry(old_key, &uri);
                stale_uris.push(uri);
            }
        }

        // Seed all local replacement endpoint files (`R5`), preserving open overlays.
        let mut fs_to_vkey: HashMap<PathBuf, String> = HashMap::new();
        for (fs_path, rels) in &self.fs_to_rels {
            if let Some(rel) = rels.iter().next() {
                fs_to_vkey.insert(fs_path.clone(), rel.clone());
            }
        }
        for fs_path in ctx.local_replacement_seeds() {
            let rel = path_to_rel_under_vroot(&self.vroot, &fs_path);
            if !rel.is_empty() {
                fs_to_vkey.insert(fs_path.clone(), rel.clone());
                if !self.session.has_file(&rel)
                    && fs_path.is_file()
                    && let Ok(text) = std::fs::read_to_string(&fs_path)
                    && let Ok(uri) = Url::from_file_path(&fs_path)
                {
                    let disk_arc: Arc<str> = Arc::from(text);
                    self.disk_sources.insert(rel.clone(), Arc::clone(&disk_arc));
                    self.uri_to_rel.insert(uri.clone(), rel.clone());
                    self.files.insert(rel.clone(), uri.clone());
                    self.fs_to_rels
                        .entry(fs_path.clone())
                        .or_default()
                        .insert(rel.clone());
                    let effective = open_docs
                        .get(&uri)
                        .map(|d| Arc::clone(&d.source))
                        .unwrap_or(disk_arc);
                    self.session.set_file(&rel, effective);
                    self.load_reachable_disk_deps(&rel, open_docs);
                }
            }
        }

        let specs = ctx.replacement_specs(&fs_to_vkey);
        let rep_changed = self.session.set_replacements(specs);
        self.context = Some(ctx);

        (
            ctx_changed || rep_changed || dep_source_changed || !stale_uris.is_empty(),
            stale_uris,
        )
    }

    fn remove_module_entry(&mut self, rel: &str, uri: &Url) {
        self.session.remove_file(rel);
        self.disk_sources.remove(rel);
        self.files.remove(rel);
        if self.uri_to_rel.get(uri).is_some_and(|r| r == rel) {
            self.uri_to_rel.remove(uri);
        }
        if let Ok(fs_path) = uri.to_file_path() {
            let canon = canonical_or_norm(&fs_path);
            if let Some(rels) = self.fs_to_rels.get_mut(&canon) {
                rels.remove(rel);
                if rels.is_empty() {
                    self.fs_to_rels.remove(&canon);
                }
            }
        }
        self.doc_authorized_assets.remove(uri);
    }

    /// Revalidate all tracked workspace data files AND tracked `path+` package
    /// data files via `RootedDir` / `FileTree` (`D6`).
    fn refresh_tracked_data(&mut self) {
        // 1. Workspace data files
        let mut removed_ws = Vec::new();
        let rooted = RootedDir::open(&self.vroot).ok();
        for (rel, tracked) in self.data_files.iter_mut() {
            let read_res = rooted
                .as_ref()
                .and_then(|dir| dir.read_bounded(rel, MAX_READ_BYTES).ok())
                .and_then(|bytes| String::from_utf8(bytes).ok());
            match read_res {
                Some(text) => {
                    let hash = notist_core::fnv1a_64(text.as_bytes());
                    let len = text.len();
                    if hash != tracked.content_hash || len != tracked.len {
                        self.session.set_file(rel, text);
                        tracked.content_hash = hash;
                        tracked.len = len;
                    }
                }
                None => {
                    self.session.remove_file(rel);
                    removed_ws.push(rel.clone());
                }
            }
        }
        for rel in removed_ws {
            self.data_files.remove(&rel);
        }

        // 2. Tracked `path+` package data files (`D6`)
        let pkg_trees: BTreeMap<PackageId, Arc<dyn FileTree>> = self
            .session
            .package_context()
            .package_trees
            .clone();
        let mut removed_pkg = Vec::new();
        for ((pkg_id, rel), tracked) in self.package_data_files.iter_mut() {
            if !pkg_id.as_str().starts_with("path+") {
                continue;
            }
            let read_res = pkg_trees
                .get(pkg_id)
                .and_then(|tree| tree.read_str(rel).ok());
            match read_res {
                Some(text) => {
                    let hash = notist_core::fnv1a_64(text.as_bytes());
                    let len = text.len();
                    if hash != tracked.content_hash || len != tracked.len {
                        self.session.set_package_data(pkg_id, rel, text);
                        tracked.content_hash = hash;
                        tracked.len = len;
                    }
                }
                None => {
                    self.session.remove_package_data(pkg_id, rel);
                    removed_pkg.push((pkg_id.clone(), rel.clone()));
                }
            }
        }
        for key in removed_pkg {
            self.package_data_files.remove(&key);
        }
    }

    /// Record newly observed workspace & `path+` package data reads for future
    /// incremental revalidation (`D6`).
    fn track_observed_reads(
        &mut self,
        ws_reads: &[String],
        pkg_reads: &[(PackageId, String)],
    ) {
        for rel in ws_reads {
            if !self.data_files.contains_key(rel)
                && let Some(text) = self.session.get_file(rel)
            {
                self.data_files.insert(
                    rel.clone(),
                    TrackedDataEntry {
                        content_hash: notist_core::fnv1a_64(text.as_bytes()),
                        len: text.len(),
                    },
                );
            }
        }
        let pkg_trees = self.session.package_context().package_trees.clone();
        for (pkg_id, rel) in pkg_reads {
            if !pkg_id.as_str().starts_with("path+") {
                continue;
            }
            let key = (pkg_id.clone(), rel.clone());
            if !self.package_data_files.contains_key(&key)
                && let Some(tree) = pkg_trees.get(pkg_id)
                && let Ok(text) = tree.read_str(rel)
            {
                self.package_data_files.insert(
                    key,
                    TrackedDataEntry {
                        content_hash: notist_core::fnv1a_64(text.as_bytes()),
                        len: text.len(),
                    },
                );
            }
        }
    }

    /// Build a bounded, no-follow on-demand data loader (`D7.2`) reading
    /// workspace files via `RootedDir` and package files via `FileTree`.
    fn make_on_demand_loader(
        &self,
    ) -> impl Fn(&ResourcePath) -> std::result::Result<Option<String>, String> + Sync + use<> {
        let vroot = self.vroot.clone();
        let pkg_trees = self.session.package_context().package_trees.clone();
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

    /// Compute LSP diagnostics for `rel` via the unified [`WorkspaceSession::check_file`]
    /// pipeline shared with `notist check`.
    fn compute_file_diagnostics(&self, rel: &str) -> Vec<Diagnostic> {
        let Some(source) = self.session.get_file(rel) else {
            return Vec::new();
        };
        let lines = self
            .session
            .line_index(rel)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        let vroot = &self.vroot;

        let extra_paths = if !rel.ends_with(".not")
            && self
                .session
                .document_summary(rel)
                .is_some_and(|summary| {
                    summary.links.iter().any(|link| {
                        link.kind == LinkKind::WikiLink
                            && self.session.resolve_static_link_target(rel, link).is_none()
                    })
                })
        {
            collect_workspace_asset_paths(&self.vroot)
        } else {
            Vec::new()
        };

        let mut out = Vec::new();
        for diag in self.session.check_file_with_extra_paths(rel, &extra_paths, |target_rel| {
            RootedDir::open(vroot).is_ok_and(|dir| {
                dir.exists_regular_file(target_rel) || dir.exists_dir(target_rel)
            })
        }) {
            let severity = match diag.severity {
                CoreSeverity::Error => DiagnosticSeverity::ERROR,
                CoreSeverity::Warning => DiagnosticSeverity::WARNING,
            };
            let source_label = Some(diag.kind.lsp_source().to_owned());
            if diag.module == rel {
                out.push(Diagnostic {
                    range: to_lsp_range(&lines, &source, diag.span),
                    severity: Some(severity),
                    source: source_label,
                    message: diag.message,
                    ..Default::default()
                });
            } else {
                let related = self.files.get(&diag.module).and_then(|target_uri| {
                    let target_src = self.session.get_file(&diag.module)?;
                    let target_lines = self
                        .session
                        .line_index(&diag.module)
                        .unwrap_or_else(|| Arc::new(LineIndex::new(&target_src)));
                    Some(vec![DiagnosticRelatedInformation {
                        location: Location {
                            uri: target_uri.clone(),
                            range: to_lsp_range(&target_lines, &target_src, diag.span),
                        },
                        message: diag.message.clone(),
                    }])
                });
                out.push(Diagnostic {
                    range: Range::default(),
                    severity: Some(severity),
                    source: source_label,
                    message: format!("in `{}`: {}", diag.module, diag.message),
                    related_information: related,
                    ..Default::default()
                });
            }
        }
        out
    }

    fn dependents_of_not(&self, changed_not: &str) -> Vec<String> {
        let mut reverse: HashMap<String, Vec<String>> = HashMap::new();
        for rel in self.files.keys() {
            if let Some(summary) = self.session.document_summary(rel) {
                for imp in &summary.imports {
                    reverse.entry(imp.clone()).or_default().push(rel.clone());
                }
            }
        }
        let mut visited: BTreeSet<String> = BTreeSet::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        visited.insert(changed_not.to_owned());
        queue.push_back(changed_not.to_owned());

        let mut affected = Vec::new();
        while let Some(cur) = queue.pop_front() {
            if let Some(parents) = reverse.get(&cur) {
                for parent in parents {
                    if visited.insert(parent.clone()) {
                        affected.push(parent.clone());
                        if parent.ends_with(".not") {
                            queue.push_back(parent.clone());
                        }
                    }
                }
            }
        }
        affected
    }

    fn linkers_to_file(&self, target_rel: &str) -> Vec<String> {
        let mut out = Vec::new();
        for rel in self.files.keys() {
            if rel.ends_with(".not") || rel == target_rel {
                continue;
            }
            if let Some(summary) = self.session.document_summary(rel)
                && summary.links.iter().any(|link| {
                    matches!(
                        self.session.resolve_static_link_target(rel, link),
                        Some((t, _)) if t == target_rel
                    )
                })
            {
                out.push(rel.clone());
            }
        }
        out
    }

    fn collect_file_diagnostic_updates(
        &self,
        published: &mut HashMap<Url, Vec<Diagnostic>>,
        targets: impl IntoIterator<Item = String>,
        force_uri: Option<(&Url, Option<i32>)>,
        open_versions: &HashMap<Url, i32>,
    ) -> Vec<(Url, Vec<Diagnostic>, Option<i32>)> {
        let mut updates = Vec::new();
        let mut visited = BTreeSet::new();
        for rel in targets {
            if !visited.insert(rel.clone()) {
                continue;
            }
            let Some(uri) = self.files.get(&rel).cloned() else {
                continue;
            };
            // Never publish diagnostics against read-only virtual URIs.
            if uri.scheme() != "file" && force_uri.is_none_or(|(u, _)| u != &uri) {
                continue;
            }
            let diags = self.compute_file_diagnostics(&rel);
            let is_forced = force_uri.is_some_and(|(u, _)| u == &uri);
            let prev = published.get(&uri);
            let changed = match prev {
                Some(old) => old != &diags,
                None => !diags.is_empty(),
            };
            if is_forced || changed {
                if diags.is_empty() {
                    published.remove(&uri);
                } else {
                    published.insert(uri.clone(), diags.clone());
                }
                let version = if let Some((u, v)) = force_uri
                    && u == &uri
                {
                    v
                } else {
                    open_versions.get(&uri).copied()
                };
                updates.push((uri, diags, version));
            }
        }
        updates
    }

    fn collect_manifest_diagnostic_updates(
        &self,
        published: &mut HashMap<Url, Vec<Diagnostic>>,
        open_versions: &HashMap<Url, i32>,
    ) -> Vec<(Url, Vec<Diagnostic>, Option<i32>)> {
        let mut updates = Vec::new();
        if let Some(manifest_uri) = self.manifest_uri.clone() {
            let mut manifest_diags = Vec::new();
            if let Some(err) = &self.manifest_error {
                manifest_diags.push(Diagnostic {
                    range: Range::default(),
                    severity: Some(DiagnosticSeverity::ERROR),
                    source: Some("notist:replacement".into()),
                    message: err.clone(),
                    ..Default::default()
                });
            }
            for err in &self.extension_errors {
                manifest_diags.push(Diagnostic {
                    range: Range::default(),
                    severity: Some(DiagnosticSeverity::ERROR),
                    source: Some("notist:replacement".into()),
                    message: err.clone(),
                    ..Default::default()
                });
            }
            if self.manifest_error.is_none() {
                for diag in self.session.replacement_diagnostics() {
                    if diag.module == "Notist.toml" || !self.files.contains_key(&diag.module) {
                        manifest_diags.push(Diagnostic {
                            range: Range::default(),
                            severity: Some(DiagnosticSeverity::ERROR),
                            source: Some(diag.kind.lsp_source().to_owned()),
                            message: diag.message,
                            ..Default::default()
                        });
                    }
                }
            }
            let prev = published.get(&manifest_uri);
            let changed = match prev {
                Some(old) => old != &manifest_diags,
                None => !manifest_diags.is_empty(),
            };
            if changed {
                if manifest_diags.is_empty() {
                    published.remove(&manifest_uri);
                } else {
                    published.insert(manifest_uri.clone(), manifest_diags.clone());
                }
                let version = open_versions.get(&manifest_uri).copied();
                updates.push((manifest_uri, manifest_diags, version));
            }
        }
        updates
    }

    fn collect_diagnostic_updates(
        &self,
        published: &mut HashMap<Url, Vec<Diagnostic>>,
        targets: impl IntoIterator<Item = String>,
        force_uri: Option<(&Url, Option<i32>)>,
        open_versions: &HashMap<Url, i32>,
    ) -> Vec<(Url, Vec<Diagnostic>, Option<i32>)> {
        let mut updates =
            self.collect_file_diagnostic_updates(published, targets, force_uri, open_versions);
        updates.extend(self.collect_manifest_diagnostic_updates(published, open_versions));
        updates
    }

    /// Central outgoing `WorkspaceEdit` permission validator (`L5`):
    /// verifies EVERY edit targets a writable `file://` URI outside any Git
    /// cache or read-only virtual origin.
    fn build_validated_workspace_edit(
        &self,
        replacements: Vec<notist::TextReplacement>,
    ) -> std::result::Result<WorkspaceEdit, String> {
        let git_cache_root = canonical_or_norm(&default_git_cache_root());
        let git_pkg_roots: Vec<PathBuf> = self
            .package_env()
            .map(|env| {
                env.package_components
                    .iter()
                    .filter(|(id, _)| id.as_str().starts_with("git+"))
                    .filter_map(|(_, comps)| comps.fs_root.as_ref().map(|r| canonical_or_norm(r)))
                    .collect()
            })
            .unwrap_or_default();

        let mut changes: HashMap<Url, Vec<TextEdit>> = HashMap::new();
        for rep in replacements {
            if !self.session.is_module_writable(&rep.module) {
                return Err(format!(
                    "refusing edit targeting read-only module `{}`",
                    rep.module
                ));
            }
            let Some(uri) = self.files.get(&rep.module) else {
                return Err(format!(
                    "refusing edit for module `{}` with no writable target URI",
                    rep.module
                ));
            };
            if uri.scheme() != "file" {
                return Err(format!(
                    "refusing edit targeting read-only virtual URI `{uri}`"
                ));
            }
            let Ok(fs_path) = uri.to_file_path() else {
                return Err(format!("refusing edit targeting non-filesystem URI `{uri}`"));
            };
            let canon = canonical_or_norm(&fs_path);
            if canon.starts_with(&git_cache_root)
                || git_pkg_roots.iter().any(|root| canon.starts_with(root))
            {
                return Err(format!(
                    "refusing edit targeting shared Git cache path `{}`",
                    canon.display()
                ));
            }
            let Some(source) = self.session.get_file(&rep.module) else {
                continue;
            };
            let lines = self
                .session
                .line_index(&rep.module)
                .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
            changes.entry(uri.clone()).or_default().push(TextEdit {
                range: to_lsp_range(&lines, &source, rep.span),
                new_text: rep.new_text,
            });
        }
        Ok(WorkspaceEdit {
            changes: Some(changes),
            ..Default::default()
        })
    }

    fn target_location_for(&self, module_key: &str, span: Span) -> Option<Location> {
        if let Some(builtin_src) = self.session.notist_module_source(module_key) {
            let builtin_uri = builtin_virtual_uri(module_key)?;
            let target_lines = LineIndex::new(&builtin_src);
            return Some(Location {
                uri: builtin_uri,
                range: to_lsp_range(&target_lines, &builtin_src, span),
            });
        }
        if let Some(target_uri) = self.files.get(module_key)
            && let Some(target_source) = self.session.get_file(module_key)
        {
            let target_lines = self
                .session
                .line_index(module_key)
                .unwrap_or_else(|| Arc::new(LineIndex::new(&target_source)));
            return Some(Location {
                uri: target_uri.clone(),
                range: to_lsp_range(&target_lines, &target_source, span),
            });
        }
        if let Some(pkg_env) = self.package_env()
            && let Some((pkg_id, pkg_rel)) = pkg_env
                .import_context
                .package_source_location(module_key)
        {
            if pkg_id.as_str().starts_with("git+") {
                let pkg_slug_str = pkg_env
                    .package_components
                    .get(pkg_id)
                    .map(|c| c.pkg_slug.clone())
                    .unwrap_or_else(|| package_slug(pkg_id, pkg_id.as_str()));
                let commit_opt = pkg_env.package_commits.get(pkg_id).map(String::as_str);
                let uri = git_virtual_uri(&pkg_slug_str, commit_opt, pkg_rel);
                return Some(Location {
                    uri,
                    range: Range::new(Position::new(0, 0), Position::new(0, 0)),
                });
            }
            if let Some(target_fs) = pkg_env.package_fs_path(pkg_id, pkg_rel)
                && target_fs.is_file()
                && let Ok(target_uri) = Url::from_file_path(&target_fs)
            {
                return Some(Location {
                    uri: target_uri,
                    range: Range::new(Position::new(0, 0), Position::new(0, 0)),
                });
            }
        }
        if is_safe_rel_path(module_key) {
            let target_fs = self.vroot.join(module_key);
            if target_fs.is_file()
                && let Ok(target_uri) = Url::from_file_path(&target_fs)
            {
                return Some(Location {
                    uri: target_uri,
                    range: Range::new(Position::new(0, 0), Position::new(0, 0)),
                });
            }
        }
        None
    }
}

/// Multi-project LSP server state keyed by canonical [`ProjectKey`] (`L1`).
struct LspState {
    workspace_root: Option<PathBuf>,
    config_path: Option<PathBuf>,
    projects: BTreeMap<ProjectKey, ProjectLspState>,
    uri_primary_project: HashMap<Url, ProjectKey>,
    published: HashMap<Url, Vec<Diagnostic>>,
    /// Highest watched-file sync ticket that updated a given canonical disk path.
    watched_file_gen: HashMap<PathBuf, u64>,
    /// Highest watched-file sync ticket that completed a full vault sync.
    full_sync_gen: u64,
}

impl LspState {
    fn new(config_path: Option<PathBuf>) -> Self {
        Self {
            workspace_root: None,
            config_path,
            projects: BTreeMap::new(),
            uri_primary_project: HashMap::new(),
            published: HashMap::new(),
            watched_file_gen: HashMap::new(),
            full_sync_gen: 0,
        }
    }

    fn resolve_project_key_for_uri(
        &self,
        uri: &Url,
        manifest_cache: &mut ManifestCache,
    ) -> ProjectKey {
        if let Some(existing) = self.uri_primary_project.get(uri) {
            return existing.clone();
        }
        if let Ok(fs_path) = uri.to_file_path() {
            let canon = canonical_or_norm(&fs_path);
            if let Ok(key) = ProjectContext::resolve_key_for_path(
                &canon,
                self.config_path.as_deref(),
                manifest_cache,
            ) {
                match key {
                    ProjectKey::Manifest(m) => return ProjectKey::Manifest(m),
                    ProjectKey::Standalone(dir) => {
                        if let Some(ws_root) = &self.workspace_root {
                            let canon_ws = canonical_or_norm(ws_root);
                            if canon.starts_with(&canon_ws) {
                                return ProjectKey::Standalone(canon_ws);
                            }
                        }
                        return ProjectKey::Standalone(dir);
                    }
                }
            }
        }
        if let Some(ws_root) = &self.workspace_root {
            let canon_ws = canonical_or_norm(ws_root);
            if let Ok(key) = ProjectContext::resolve_key_for_path(
                &canon_ws,
                self.config_path.as_deref(),
                manifest_cache,
            ) {
                return key;
            }
            return ProjectKey::Standalone(canon_ws);
        }
        ProjectKey::Standalone(PathBuf::from("."))
    }

    fn ensure_project_for_uri(
        &mut self,
        uri: &Url,
        open_docs: &HashMap<Url, OpenDocument>,
    ) -> (ProjectKey, Vec<Url>) {
        let mut manifest_cache = ManifestCache::new();
        let key = self.resolve_project_key_for_uri(uri, &mut manifest_cache);
        self.uri_primary_project.insert(uri.clone(), key.clone());
        let project = self
            .projects
            .entry(key.clone())
            .or_insert_with(|| ProjectLspState::new(key.clone()));
        let mut stale = Vec::new();
        if !project.context_initialized {
            let (_, cleared) = project.sync_context(open_docs, &mut manifest_cache);
            stale.extend(cleared);
        }
        (key, stale)
    }

    fn project_for_uri(&self, uri: &Url) -> Option<(&ProjectLspState, String)> {
        if let Some(key) = self.uri_primary_project.get(uri)
            && let Some(project) = self.projects.get(key)
            && let Some(rel) = project.uri_to_rel.get(uri)
        {
            return Some((project, rel.clone()));
        }
        for project in self.projects.values() {
            if let Some(rel) = project.uri_to_rel.get(uri) {
                return Some((project, rel.clone()));
            }
        }
        None
    }

    fn clear_stale_diagnostics(
        &mut self,
        stale_uris: Vec<Url>,
    ) -> Vec<(Url, Vec<Diagnostic>, Option<i32>)> {
        let mut out = Vec::new();
        for uri in stale_uris {
            if self.published.remove(&uri).is_some() {
                out.push((uri, Vec::new(), None));
            }
        }
        out
    }
}

fn canonical_or_norm(path: &Path) -> PathBuf {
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

fn builtin_virtual_uri(module_key: &str) -> Option<Url> {
    let encoded = encode_url_path(module_key.trim_start_matches('/'));
    Url::parse(&format!("notist-builtin:///{encoded}")).ok()
}

fn git_virtual_uri(pkg_slug: &str, commit: Option<&str>, rel_path: &str) -> Url {
    let encoded_rel = encode_url_path(rel_path.trim_start_matches('/'));
    let raw = if let Some(sha) = commit {
        let short = &sha[..sha.len().min(12)];
        format!("notist-git:///{pkg_slug}/{short}/{encoded_rel}")
    } else {
        format!("notist-git:///{pkg_slug}/{encoded_rel}")
    };
    Url::parse(&raw).expect("valid notist-git virtual URI")
}

fn is_manifest_or_lock_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == "Notist.toml" || n == "Notist.lock")
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EditorDecorParams {
    uri: Url,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct EditorDecorResponse {
    version: Option<i32>,
    #[serde(flatten)]
    document: EditorDocument<Utf16Range>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
enum EvalWidgetsFormat {
    #[default]
    Html,
    Ir,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvalWidgetsParams {
    uri: Url,
    #[serde(default)]
    format: EvalWidgetsFormat,
    #[serde(default)]
    render: WidgetRenderOptions,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WidgetRenderOptions {
    #[serde(default)]
    asset_base_url: Option<String>,
    #[serde(default)]
    math_mode: MathRenderMode,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
enum MathRenderMode {
    #[default]
    Raw,
    Html,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "level", rename_all = "camelCase")]
enum WidgetIrPayload {
    Block { value: notist::wire::BlockWire },
    Inline { value: notist::wire::InlineWire },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PreviewWidgetItem {
    slot_id: u32,
    kind: WidgetSlotKind,
    is_block: bool,
    from: u32,
    to: u32,
    html: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ir: Option<WidgetIrPayload>,
    error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct PackageMountEntry {
    package_id: String,
    rel: String,
    mount_rel: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct RenderManifest {
    components: Vec<RequiredComponent>,
    component_tags: BTreeMap<String, String>,
    package_assets: Vec<String>,
    verified_package_mounts: Vec<PackageMountEntry>,
    wikilink_hrefs: BTreeMap<String, String>,
    vroot_prefix: Option<String>,
    dependencies: BTreeMap<String, String>,
    layout_module_key: Option<String>,
    missing_assets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct RequiredComponent {
    tag: String,
    module_path: String,
    name: String,
    entry_path: Option<String>,
    script_candidates: Vec<String>,
    #[serde(rename = "assetHash", skip_serializing_if = "Option::is_none")]
    asset_hash: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct EvalWidgetsResponse {
    version: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ir_version: Option<u32>,
    widgets: Vec<PreviewWidgetItem>,
    components: Vec<RequiredComponent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    manifest: Option<RenderManifest>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvaluateDocumentParams {
    uri: Url,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct EvaluateDocumentResponse {
    version: Option<i32>,
    ir_version: u32,
    ir: Option<notist::wire::BlockWire>,
    title: Option<String>,
    manifest: RenderManifest,
    error: Option<String>,
    missing_imports: Vec<String>,
    missing_data: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenderDocumentParams {
    uri: Url,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    render: WidgetRenderOptions,
    #[serde(default)]
    source_map: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct RenderedHeading {
    level: u8,
    id: String,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct RenderDocumentResponse {
    version: Option<i32>,
    html: Option<String>,
    title: Option<String>,
    headings: Vec<RenderedHeading>,
    components: Vec<RequiredComponent>,
    error: Option<String>,
    missing_imports: Vec<String>,
    missing_data: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    missing_assets: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    package_assets: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadPackageAssetParams {
    #[serde(default)]
    uri: Option<Url>,
    asset_path: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReadPackageAssetResponse {
    asset_path: String,
    mime_type: String,
    encoding: &'static str,
    content: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadVirtualDocumentParams {
    uri: Url,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReadVirtualDocumentResponse {
    uri: Url,
    text: String,
    read_only: bool,
}

const DEFAULT_INSPECT_MAX_NODES: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
enum InspectStage {
    Ast,
    Lowered,
    Evaluated,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InspectLineRange {
    #[serde(default)]
    start_line: Option<u32>,
    #[serde(default)]
    end_line: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InspectDocumentParams {
    uri: Url,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    stages: Option<Vec<InspectStage>>,
    #[serde(default)]
    line_range: Option<InspectLineRange>,
    #[serde(default)]
    selector: Option<String>,
    #[serde(default)]
    max_nodes: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct InspectStages {
    #[serde(skip_serializing_if = "Option::is_none")]
    ast: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lowered: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    evaluated: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct InspectPackageAsset {
    package_id: String,
    rel_path: String,
    asset_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    asset_hash: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct InspectDocumentResponse {
    version: Option<i32>,
    project_root: String,
    stages: InspectStages,
    diagnostics: Vec<Diagnostic>,
    truncated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    missing_imports: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    missing_data: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    dependencies: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    package_assets: Vec<InspectPackageAsset>,
}

#[tower_lsp::async_trait]
impl LanguageServer for Backend {
    async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult> {
        #[allow(deprecated)]
        let root = params
            .workspace_folders
            .and_then(|mut folders| folders.drain(..).next())
            .and_then(|folder| folder.uri.to_file_path().ok())
            .or_else(|| params.root_uri.and_then(|uri| uri.to_file_path().ok()));
        let supports_progress = params
            .capabilities
            .window
            .as_ref()
            .and_then(|w| w.work_done_progress)
            .unwrap_or(false);

        *self.workspace_root.lock().await = root.clone();
        *self.supports_progress.lock().await = supports_progress;
        if let Some(root_path) = root {
            let mut state = self.state.lock().await;
            state.workspace_root = Some(root_path.clone());
            // Pre-initialize the root project if `root_path` itself owns a `[package]`
            // manifest or explicit `--config`; virtual workspace roots lazily initialize
            // each member project on first touch or during background vault sync.
            let mut cache = ManifestCache::new();
            if let Ok(key @ ProjectKey::Manifest(_)) = ProjectContext::resolve_key_for_path(
                &root_path,
                state.config_path.as_deref(),
                &mut cache,
            ) {
                let empty_open = HashMap::new();
                let proj = state
                    .projects
                    .entry(key.clone())
                    .or_insert_with(|| ProjectLspState::new(key));
                proj.sync_context(&empty_open, &mut cache);
            }
        }

        Ok(InitializeResult {
            capabilities: ServerCapabilities {
                text_document_sync: Some(TextDocumentSyncCapability::Kind(
                    TextDocumentSyncKind::INCREMENTAL,
                )),
                document_symbol_provider: Some(OneOf::Left(true)),
                workspace_symbol_provider: Some(OneOf::Left(true)),
                hover_provider: Some(HoverProviderCapability::Simple(true)),
                definition_provider: Some(OneOf::Left(true)),
                references_provider: Some(OneOf::Left(true)),
                rename_provider: Some(OneOf::Right(RenameOptions {
                    prepare_provider: Some(true),
                    work_done_progress_options: Default::default(),
                })),
                code_action_provider: Some(CodeActionProviderCapability::Options(
                    CodeActionOptions {
                        code_action_kinds: Some(vec![CodeActionKind::QUICKFIX]),
                        ..Default::default()
                    },
                )),
                signature_help_provider: Some(SignatureHelpOptions {
                    trigger_characters: Some(vec!["(".into(), ",".into()]),
                    retrigger_characters: Some(vec![",".into()]),
                    ..Default::default()
                }),
                semantic_tokens_provider: Some(
                    SemanticTokensServerCapabilities::SemanticTokensOptions(
                        SemanticTokensOptions {
                            legend: semantic_tokens_legend(),
                            full: Some(SemanticTokensFullOptions::Bool(true)),
                            ..Default::default()
                        },
                    ),
                ),
                completion_provider: Some(CompletionOptions {
                    trigger_characters: Some(vec![
                        "#".into(),
                        "@".into(),
                        ".".into(),
                        "/".into(),
                        "\"".into(),
                        "(".into(),
                        "[".into(),
                    ]),
                    ..Default::default()
                }),
                experimental: Some(serde_json::json!({
                    "notist": {
                        "protocolVersion": 1,
                        "editorDecor": true,
                        "evalWidgets": true,
                        "evalWidgetsIr": true,
                        "evaluateDocument": true,
                        "renderDocument": true,
                        "inspectDocument": true,
                        "readPackageAsset": true,
                        "readVirtualDocument": true,
                    }
                })),
                ..Default::default()
            },
            ..Default::default()
        })
    }

    async fn initialized(&self, _: InitializedParams) {
        let Some(root) = self.workspace_root.lock().await.clone() else {
            return;
        };
        let supports_progress = *self.supports_progress.lock().await;
        let client = self.client.clone();
        let state = Arc::clone(&self.state);
        let documents = Arc::clone(&self.documents);
        let watched_sync = Arc::clone(&self.watched_sync);
        let config_path = self.config_path.clone();

        tokio::spawn(async move {
            sync_vault_from_disk(
                &client,
                &state,
                &documents,
                &watched_sync,
                &root,
                config_path.as_deref(),
                supports_progress,
                None,
            )
            .await;
        });
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let uri = params.text_document.uri;
        let version = params.text_document.version;
        let source: Arc<str> = Arc::from(params.text_document.text);
        // Ignore edits/opens on read-only virtual URIs (never mutate session from them).
        if uri.scheme() == "notist-git" || uri.scheme() == "notist-builtin" {
            return;
        }
        let open_doc = OpenDocument {
            source: Arc::clone(&source),
            version,
            cached_decor: None,
        };
        let open_docs = {
            let mut docs = self.documents.lock().await;
            docs.insert(uri.clone(), open_doc);
            docs.clone()
        };
        let open_versions: HashMap<Url, i32> = open_docs
            .iter()
            .map(|(u, d)| (u.clone(), d.version))
            .collect();

        let updates = {
            let mut state = self.state.lock().await;
            let fs_path = uri.to_file_path().ok();
            let canon_fs = fs_path.as_deref().map(canonical_or_norm);
            let (primary_key, stale_uris) = state.ensure_project_for_uri(&uri, &open_docs);
            let mut all_updates = state.clear_stale_diagnostics(stale_uris);

            // Update the primary owning project.
            let mut primary_targets = Vec::new();
            {
                let LspState {
                    projects,
                    published,
                    ..
                } = &mut *state;
                if let Some(project) = projects.get_mut(&primary_key)
                    && let Some(rel) = project.register_uri(&uri, fs_path.as_deref())
                {
                    let old_anchors = if !rel.ends_with(".not") {
                        project
                            .session
                            .document_summary(&rel)
                            .map(|s| s.anchors.clone())
                    } else {
                        None
                    };
                    let was_present = project.session.has_file(&rel);
                    project.session.set_file(&rel, Arc::clone(&source));
                    project.load_reachable_disk_deps(&rel, &open_docs);

                    primary_targets.push(rel.clone());
                    if rel.ends_with(".not") {
                        primary_targets.extend(project.dependents_of_not(&rel));
                    } else {
                        let new_anchors = project
                            .session
                            .document_summary(&rel)
                            .map(|s| s.anchors.clone());
                        if !was_present || old_anchors != new_anchors {
                            primary_targets.extend(project.linkers_to_file(&rel));
                        }
                    }
                    all_updates.extend(project.collect_diagnostic_updates(
                        published,
                        primary_targets,
                        Some((&uri, Some(version))),
                        &open_versions,
                    ));
                }
            }

            // Propagate Layer 2 overlay to any OTHER loaded project that imports
            // this physical file (e.g. a `path` dependency `pkg/lib.not`, `L2`)!
            if let Some(canon) = canon_fs {
                let other_keys: Vec<ProjectKey> = state
                    .projects
                    .iter()
                    .filter(|(k, p)| **k != primary_key && p.fs_to_rels.contains_key(&canon))
                    .map(|(k, _)| k.clone())
                    .collect();
                for other_key in other_keys {
                    let LspState {
                        projects,
                        published,
                        ..
                    } = &mut *state;
                    if let Some(project) = projects.get_mut(&other_key)
                        && let Some(rels) = project.fs_to_rels.get(&canon).cloned()
                    {
                        let mut targets = Vec::new();
                        for rel in rels {
                            project.session.set_file(&rel, Arc::clone(&source));
                            if rel.ends_with(".not") {
                                targets.extend(project.dependents_of_not(&rel));
                            }
                        }
                        all_updates.extend(project.collect_diagnostic_updates(
                            published,
                            targets,
                            None,
                            &open_versions,
                        ));
                    }
                }
            }

            all_updates
        };

        self.publish_updates(updates).await;
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        let uri = params.text_document.uri;
        let version = params.text_document.version;
        let changes = params.content_changes;
        if changes.is_empty() || uri.scheme() == "notist-git" || uri.scheme() == "notist-builtin" {
            return;
        }
        let (updated_doc, open_docs) = {
            let mut docs = self.documents.lock().await;
            let updated = match docs.get_mut(&uri) {
                Some(doc) if doc.version >= version => None,
                Some(doc) => {
                    let mut text = doc.source.to_string();
                    apply_content_changes(&mut text, changes);
                    doc.source = Arc::from(text);
                    doc.version = version;
                    doc.cached_decor = None;
                    Some(doc.clone())
                }
                None => {
                    let mut text = String::new();
                    apply_content_changes(&mut text, changes);
                    let doc = OpenDocument {
                        source: Arc::from(text),
                        version,
                        cached_decor: None,
                    };
                    docs.insert(uri.clone(), doc.clone());
                    Some(doc)
                }
            };
            (updated, docs.clone())
        };
        let Some(doc) = updated_doc else {
            return;
        };
        let open_versions: HashMap<Url, i32> = open_docs
            .iter()
            .map(|(u, d)| (u.clone(), d.version))
            .collect();

        let updates = {
            let mut state = self.state.lock().await;
            let fs_path = uri.to_file_path().ok();
            let canon_fs = fs_path.as_deref().map(canonical_or_norm);
            let (primary_key, stale_uris) = state.ensure_project_for_uri(&uri, &open_docs);
            let mut all_updates = state.clear_stale_diagnostics(stale_uris);

            {
                let LspState {
                    projects,
                    published,
                    ..
                } = &mut *state;
                if let Some(project) = projects.get_mut(&primary_key)
                    && let Some(rel) = project.register_uri(&uri, fs_path.as_deref())
                {
                    let old_anchors = if !rel.ends_with(".not") {
                        project
                            .session
                            .document_summary(&rel)
                            .map(|s| s.anchors.clone())
                    } else {
                        None
                    };
                    project.session.set_file(&rel, Arc::clone(&doc.source));
                    project.load_reachable_disk_deps(&rel, &open_docs);

                    let mut targets = vec![rel.clone()];
                    if rel.ends_with(".not") {
                        targets.extend(project.dependents_of_not(&rel));
                    } else {
                        let new_anchors = project
                            .session
                            .document_summary(&rel)
                            .map(|s| s.anchors.clone());
                        if old_anchors != new_anchors {
                            targets.extend(project.linkers_to_file(&rel));
                        }
                    }
                    all_updates.extend(project.collect_diagnostic_updates(
                        published,
                        targets,
                        Some((&uri, Some(doc.version))),
                        &open_versions,
                    ));
                }
            }

            // Propagate Layer 2 overlay edit to every consumer project mapping this file (`L2`).
            if let Some(canon) = canon_fs {
                let other_keys: Vec<ProjectKey> = state
                    .projects
                    .iter()
                    .filter(|(k, p)| **k != primary_key && p.fs_to_rels.contains_key(&canon))
                    .map(|(k, _)| k.clone())
                    .collect();
                for other_key in other_keys {
                    let LspState {
                        projects,
                        published,
                        ..
                    } = &mut *state;
                    if let Some(project) = projects.get_mut(&other_key)
                        && let Some(rels) = project.fs_to_rels.get(&canon).cloned()
                    {
                        let mut targets = Vec::new();
                        for rel in rels {
                            project.session.set_file(&rel, Arc::clone(&doc.source));
                            if rel.ends_with(".not") {
                                targets.extend(project.dependents_of_not(&rel));
                            }
                        }
                        all_updates.extend(project.collect_diagnostic_updates(
                            published,
                            targets,
                            None,
                            &open_versions,
                        ));
                    }
                }
            }

            all_updates
        };

        self.publish_updates(updates).await;
    }

    async fn did_save(&self, params: DidSaveTextDocumentParams) {
        let uri = params.text_document.uri;
        let Ok(fs_path) = uri.to_file_path() else {
            return;
        };
        if !is_manifest_or_lock_path(&fs_path) {
            return;
        }
        let sync_guard = self.watched_sync.begin();
        let _serial = self.watched_sync.lock_sync().await;
        let open_docs = self.documents.lock().await.clone();
        let open_versions: HashMap<Url, i32> = open_docs
            .iter()
            .map(|(u, d)| (u.clone(), d.version))
            .collect();
        let updates = {
            let mut state = self.state.lock().await;
            let mut cache = ManifestCache::new();
            let keys: Vec<ProjectKey> = state.projects.keys().cloned().collect();
            let mut all_updates = Vec::new();
            for key in keys {
                let (changed, stale_uris) = {
                    let Some(project) = state.projects.get_mut(&key) else {
                        continue;
                    };
                    project.sync_context(&open_docs, &mut cache)
                };
                all_updates.extend(state.clear_stale_diagnostics(stale_uris));
                if changed {
                    let LspState {
                        projects,
                        published,
                        ..
                    } = &mut *state;
                    if let Some(project) = projects.get(&key) {
                        let all_rels: Vec<String> = project.files.keys().cloned().collect();
                        all_updates.extend(project.collect_diagnostic_updates(
                            published,
                            all_rels,
                            None,
                            &open_versions,
                        ));
                    }
                }
            }
            all_updates
        };
        drop(sync_guard);
        drop(_serial);
        self.publish_updates(updates).await;
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        let uri = params.text_document.uri;
        if uri.scheme() == "notist-git" || uri.scheme() == "notist-builtin" {
            return;
        }
        let open_docs = {
            let mut docs = self.documents.lock().await;
            docs.remove(&uri);
            docs.clone()
        };
        let open_versions: HashMap<Url, i32> = open_docs
            .iter()
            .map(|(u, d)| (u.clone(), d.version))
            .collect();
        let workspace_root = self.workspace_root.lock().await.clone();

        let updates = {
            let mut state = self.state.lock().await;
            let disk_path = uri.to_file_path().ok();
            let canon_fs = disk_path.as_deref().map(canonical_or_norm);
            let disk_text: Option<Arc<str>> = disk_path
                .as_ref()
                .filter(|p| {
                    p.is_file()
                        && workspace_root
                            .as_ref()
                            .is_none_or(|root| path_within_root(root, p))
                })
                .and_then(|p| std::fs::read_to_string(p).ok())
                .map(Arc::from);

            let affected_keys: Vec<ProjectKey> = state
                .projects
                .iter()
                .filter(|(_, p)| {
                    p.uri_to_rel.contains_key(&uri)
                        || canon_fs
                            .as_ref()
                            .is_some_and(|c| p.fs_to_rels.contains_key(c))
                })
                .map(|(k, _)| k.clone())
                .collect();

            let mut all_updates = Vec::new();
            for key in affected_keys {
                let LspState {
                    projects,
                    published,
                    ..
                } = &mut *state;
                let Some(project) = projects.get_mut(&key) else {
                    continue;
                };
                let mut rels: BTreeSet<String> = BTreeSet::new();
                if let Some(rel) = project.uri_to_rel.get(&uri) {
                    rels.insert(rel.clone());
                }
                if let Some(canon) = &canon_fs
                    && let Some(mapped) = project.fs_to_rels.get(canon)
                {
                    rels.extend(mapped.iter().cloned());
                }

                if let Some(ref text) = disk_text {
                    // Explicitly restore Layer 1 disk snapshot on `didClose` (`L2`)!
                    let mut targets = Vec::new();
                    for rel in rels {
                        let old_anchors = if !rel.ends_with(".not") {
                            project
                                .session
                                .document_summary(&rel)
                                .map(|s| s.anchors.clone())
                        } else {
                            None
                        };
                        project.disk_sources.insert(rel.clone(), Arc::clone(text));
                        project.session.set_file(&rel, Arc::clone(text));
                        targets.push(rel.clone());
                        if rel.ends_with(".not") {
                            targets.extend(project.dependents_of_not(&rel));
                        } else {
                            let new_anchors = project
                                .session
                                .document_summary(&rel)
                                .map(|s| s.anchors.clone());
                            if old_anchors != new_anchors {
                                targets.extend(project.linkers_to_file(&rel));
                            }
                        }
                    }
                    all_updates.extend(project.collect_diagnostic_updates(
                        published,
                        targets,
                        Some((&uri, None)),
                        &open_versions,
                    ));
                } else {
                    // Deleted or virtual unsaved buffer -> remove and clear diagnostics.
                    let mut affected = Vec::new();
                    for rel in &rels {
                        if rel.ends_with(".not") {
                            affected.extend(project.dependents_of_not(rel));
                        } else {
                            affected.extend(project.linkers_to_file(rel));
                        }
                    }
                    for rel in rels {
                        project.remove_module_entry(&rel, &uri);
                    }
                    if published.remove(&uri).is_some() {
                        all_updates.push((uri.clone(), Vec::new(), None));
                    }
                    all_updates.extend(project.collect_diagnostic_updates(
                        published,
                        affected,
                        None,
                        &open_versions,
                    ));
                }
            }

            if disk_text.is_none() {
                state.uri_primary_project.remove(&uri);
            }
            all_updates
        };

        self.publish_updates(updates).await;
    }

    async fn did_change_watched_files(&self, params: DidChangeWatchedFilesParams) {
        // Register synchronously BEFORE any `.await` so subsequent `evalWidgets` /
        // `renderDocument` requests wait for this sync to commit into `LspState`.
        let sync_guard = self.watched_sync.begin();
        let _serial = self.watched_sync.lock_sync().await;

        let Some(root) = self.workspace_root.lock().await.clone() else {
            return;
        };

        if params.changes.is_empty() || changes_require_full_vault_sync(&params.changes) {
            sync_vault_from_disk(
                &self.client,
                &self.state,
                &self.documents,
                &self.watched_sync,
                &root,
                self.config_path.as_deref(),
                false,
                Some(sync_guard),
            )
            .await;
            return;
        }

        let ticket = sync_guard.ticket;
        match self
            .apply_watched_file_changes(&root, params.changes, ticket)
            .await
        {
            Some(updates) => {
                drop(sync_guard);
                drop(_serial);
                self.publish_updates(updates).await;
            }
            None => {
                sync_vault_from_disk(
                    &self.client,
                    &self.state,
                    &self.documents,
                    &self.watched_sync,
                    &root,
                    self.config_path.as_deref(),
                    false,
                    Some(sync_guard),
                )
                .await;
            }
        }
    }

    async fn document_symbol(
        &self,
        params: DocumentSymbolParams,
    ) -> Result<Option<DocumentSymbolResponse>> {
        let uri = params.text_document.uri;
        let state = self.state.lock().await;
        let Some((project, rel)) = state.project_for_uri(&uri) else {
            return Ok(None);
        };
        let Some(source) = project.session.get_file(&rel) else {
            return Ok(None);
        };
        let lines = project
            .session
            .line_index(&rel)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        let symbols = project
            .session
            .file_symbols(&rel)
            .iter()
            .map(|sym| to_lsp_symbol(sym, &source, &lines))
            .collect();
        Ok(Some(DocumentSymbolResponse::Nested(symbols)))
    }

    async fn hover(&self, params: HoverParams) -> Result<Option<Hover>> {
        let uri = &params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;
        let state = self.state.lock().await;
        let Some((project, rel)) = state.project_for_uri(uri) else {
            return Ok(None);
        };
        let Some(source) = project.session.get_file(&rel) else {
            return Ok(None);
        };
        let lines = project
            .session
            .line_index(&rel)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        let offset = lines.offset(&source, from_lsp_position(position)) as u32;
        let vroot = &project.vroot;
        let Some(hover) = project
            .session
            .file_hover_with_exists(&rel, offset, |target_rel| {
                RootedDir::open(vroot).is_ok_and(|dir| {
                    dir.exists_regular_file(target_rel) || dir.exists_dir(target_rel)
                })
            })
        else {
            return Ok(None);
        };
        Ok(Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: hover.contents,
            }),
            range: Some(to_lsp_range(&lines, &source, hover.span)),
        }))
    }

    async fn goto_definition(
        &self,
        params: GotoDefinitionParams,
    ) -> Result<Option<GotoDefinitionResponse>> {
        let uri = &params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;
        let state = self.state.lock().await;
        let Some((project, rel)) = state.project_for_uri(uri) else {
            return Ok(None);
        };
        let Some(source) = project.session.get_file(&rel) else {
            return Ok(None);
        };
        let lines = project
            .session
            .line_index(&rel)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        let offset = lines.offset(&source, from_lsp_position(position)) as u32;
        let Some(target) = project.session.file_goto_definition(&rel, offset) else {
            return Ok(None);
        };
        Ok(project
            .target_location_for(&target.module, target.span)
            .map(GotoDefinitionResponse::Scalar))
    }

    async fn completion(&self, params: CompletionParams) -> Result<Option<CompletionResponse>> {
        let position = params.text_document_position;
        let uri = &position.text_document.uri;
        let path = uri.path();
        if !is_workspace_source_path(path) {
            return Ok(None);
        }
        let state = self.state.lock().await;
        let Some((project, rel)) = state.project_for_uri(uri) else {
            return Ok(None);
        };
        let Some(source) = project.session.get_file(&rel) else {
            return Ok(None);
        };
        let lines = project
            .session
            .line_index(&rel)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        let offset = lines.offset(&source, from_lsp_position(position.position)) as u32;
        // Inside a package module (`path`, Git, or builtin), `WorkspaceSession`
        // lists candidates strictly from THAT package's `FileTree` (`D7.1`) —
        // never walk or mix in consumer workspace files!
        let in_external_pkg = project
            .session
            .package_context()
            .package_source_location(&rel)
            .is_some();
        let extra_paths = if !in_external_pkg
            && is_inside_path_or_link_completion(&source, offset as usize, rel.ends_with(".not"))
        {
            collect_workspace_asset_paths(&project.vroot)
        } else {
            Vec::new()
        };
        let items = project
            .session
            .file_completions_with_extra_paths(&rel, offset, &extra_paths)
            .into_iter()
            .map(|c| {
                let range = to_lsp_range(&lines, &source, c.replace_span);
                CompletionItem {
                    label: c.label.clone(),
                    kind: Some(match c.kind {
                        CompletionKind::Function => CompletionItemKind::FUNCTION,
                        CompletionKind::Method => CompletionItemKind::METHOD,
                        CompletionKind::Variable => CompletionItemKind::VARIABLE,
                        CompletionKind::Module => CompletionItemKind::MODULE,
                        CompletionKind::Keyword => CompletionItemKind::KEYWORD,
                        CompletionKind::Type => CompletionItemKind::CLASS,
                        CompletionKind::File => CompletionItemKind::FILE,
                        CompletionKind::Anchor => CompletionItemKind::REFERENCE,
                    }),
                    detail: c.detail,
                    text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                        range,
                        new_text: c.label,
                    })),
                    ..Default::default()
                }
            })
            .collect();
        Ok(Some(CompletionResponse::Array(items)))
    }

    async fn references(&self, params: ReferenceParams) -> Result<Option<Vec<Location>>> {
        let uri = &params.text_document_position.text_document.uri;
        let position = params.text_document_position.position;
        let include_declaration = params.context.include_declaration;
        let state = self.state.lock().await;
        let Some((project, rel)) = state.project_for_uri(uri) else {
            return Ok(None);
        };
        let Some(source) = project.session.get_file(&rel) else {
            return Ok(None);
        };
        let lines = project
            .session
            .line_index(&rel)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        let offset = lines.offset(&source, from_lsp_position(position)) as u32;
        let refs = project
            .session
            .file_references(&rel, offset, include_declaration);
        let mut locations = Vec::with_capacity(refs.len());
        for r in refs {
            if let Some(loc) = project.target_location_for(&r.module, r.span) {
                locations.push(loc);
            }
        }
        Ok(Some(locations))
    }

    async fn symbol(
        &self,
        params: WorkspaceSymbolParams,
    ) -> Result<Option<Vec<SymbolInformation>>> {
        let state = self.state.lock().await;
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for project in state.projects.values() {
            if out.len() >= 200 {
                break;
            }
            let items = project
                .session
                .workspace_symbols(&params.query, 200 - out.len());
            for item in items {
                let Some(uri) = project.files.get(&item.module) else {
                    continue;
                };
                if uri.scheme() != "file" {
                    continue;
                }
                let Some(source) = project.session.get_file(&item.module) else {
                    continue;
                };
                let lines = project
                    .session
                    .line_index(&item.module)
                    .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
                if !seen.insert((uri.clone(), item.name.clone(), item.span.start, item.span.end)) {
                    continue;
                }
                #[allow(deprecated)]
                out.push(SymbolInformation {
                    name: item.name,
                    kind: match item.kind {
                        NotcSymbolKind::Constant => SymbolKind::CONSTANT,
                        NotcSymbolKind::Function => SymbolKind::FUNCTION,
                        NotcSymbolKind::Method => SymbolKind::METHOD,
                        NotcSymbolKind::Struct => SymbolKind::STRUCT,
                        NotcSymbolKind::Heading => SymbolKind::STRING,
                    },
                    tags: None,
                    deprecated: None,
                    location: Location {
                        uri: uri.clone(),
                        range: to_lsp_range(&lines, &source, item.span),
                    },
                    container_name: item.container_name,
                });
            }
        }
        Ok(Some(out))
    }

    async fn signature_help(&self, params: SignatureHelpParams) -> Result<Option<SignatureHelp>> {
        let uri = &params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;
        let state = self.state.lock().await;
        let Some((project, rel)) = state.project_for_uri(uri) else {
            return Ok(None);
        };
        let Some(source) = project.session.get_file(&rel) else {
            return Ok(None);
        };
        let lines = project
            .session
            .line_index(&rel)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        let offset = lines.offset(&source, from_lsp_position(position)) as u32;
        let Some(info) = project.session.file_signature_help(&rel, offset) else {
            return Ok(None);
        };
        let parameters = info
            .parameters
            .into_iter()
            .map(|p| ParameterInformation {
                label: ParameterLabel::Simple(p.label),
                documentation: None,
            })
            .collect();
        Ok(Some(SignatureHelp {
            signatures: vec![SignatureInformation {
                label: info.label,
                documentation: None,
                parameters: Some(parameters),
                active_parameter: Some(info.active_parameter),
            }],
            active_signature: Some(0),
            active_parameter: Some(info.active_parameter),
        }))
    }

    async fn semantic_tokens_full(
        &self,
        params: SemanticTokensParams,
    ) -> Result<Option<SemanticTokensResult>> {
        let uri = &params.text_document.uri;
        let state = self.state.lock().await;
        let Some((project, rel)) = state.project_for_uri(uri) else {
            return Ok(None);
        };
        let Some(source) = project.session.get_file(&rel) else {
            return Ok(None);
        };
        let lines = project
            .session
            .line_index(&rel)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        let raw_tokens = project.session.file_semantic_tokens(&rel);
        let data = encode_semantic_tokens(&source, &lines, &raw_tokens);
        Ok(Some(SemanticTokensResult::Tokens(SemanticTokens {
            result_id: None,
            data,
        })))
    }

    async fn prepare_rename(
        &self,
        params: TextDocumentPositionParams,
    ) -> Result<Option<PrepareRenameResponse>> {
        let uri = &params.text_document.uri;
        if uri.scheme() != "file" {
            return Ok(None);
        }
        let state = self.state.lock().await;
        let Some((project, rel)) = state.project_for_uri(uri) else {
            return Ok(None);
        };
        if !project.session.is_module_writable(&rel) {
            return Ok(None);
        }
        let Some(source) = project.session.get_file(&rel) else {
            return Ok(None);
        };
        let lines = project
            .session
            .line_index(&rel)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        let offset = lines.offset(&source, from_lsp_position(params.position)) as u32;
        let Some(info) = project.session.prepare_rename(&rel, offset) else {
            return Ok(None);
        };
        Ok(Some(PrepareRenameResponse::RangeWithPlaceholder {
            range: to_lsp_range(&lines, &source, info.span),
            placeholder: info.placeholder,
        }))
    }

    async fn rename(&self, params: RenameParams) -> Result<Option<WorkspaceEdit>> {
        let uri = &params.text_document_position.text_document.uri;
        if uri.scheme() != "file" {
            return Err(RpcError::invalid_params(
                "cannot rename inside read-only virtual document",
            ));
        }
        let position = params.text_document_position.position;
        let state = self.state.lock().await;
        let Some((project, rel)) = state.project_for_uri(uri) else {
            return Ok(None);
        };
        if !project.session.is_module_writable(&rel) {
            return Err(RpcError::invalid_params(format!(
                "cannot rename inside read-only module `{rel}`"
            )));
        }
        let Some(source) = project.session.get_file(&rel) else {
            return Ok(None);
        };
        let lines = project
            .session
            .line_index(&rel)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        let offset = lines.offset(&source, from_lsp_position(position)) as u32;
        let replacements = project
            .session
            .rename(&rel, offset, &params.new_name)
            .map_err(RpcError::invalid_params)?;
        let edit = project
            .build_validated_workspace_edit(replacements)
            .map_err(RpcError::invalid_params)?;
        Ok(Some(edit))
    }

    async fn code_action(&self, params: CodeActionParams) -> Result<Option<CodeActionResponse>> {
        let uri = &params.text_document.uri;
        if uri.scheme() != "file" {
            return Ok(Some(Vec::new()));
        }
        let state = self.state.lock().await;
        let Some((project, rel)) = state.project_for_uri(uri) else {
            return Ok(None);
        };
        if !project.session.is_module_writable(&rel) {
            return Ok(Some(Vec::new()));
        }
        let Some(source) = project.session.get_file(&rel) else {
            return Ok(None);
        };
        let lines = project
            .session
            .line_index(&rel)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        let start = lines.offset(&source, from_lsp_position(params.range.start)) as u32;
        let end = (lines.offset(&source, from_lsp_position(params.range.end)) as u32).max(start);
        let suggestions = project
            .session
            .file_code_actions(&rel, Span::new(start, end));
        let mut actions: Vec<CodeActionOrCommand> = Vec::with_capacity(suggestions.len());
        for act in suggestions {
            if let Ok(edit) = project.build_validated_workspace_edit(act.edits) {
                actions.push(CodeActionOrCommand::CodeAction(CodeAction {
                    title: act.title,
                    kind: Some(CodeActionKind::QUICKFIX),
                    is_preferred: Some(act.is_preferred),
                    edit: Some(edit),
                    ..Default::default()
                }));
            }
        }
        Ok(Some(actions))
    }
}

impl Backend {
    async fn publish_updates(&self, updates: Vec<(Url, Vec<Diagnostic>, Option<i32>)>) {
        for (uri, diagnostics, version) in updates {
            self.client
                .publish_diagnostics(uri, diagnostics, version)
                .await;
        }
    }

    /// Custom LSP request `notist/editorDecor` (Lane 0 hot path).
    async fn editor_decor(
        &self,
        params: EditorDecorParams,
    ) -> Result<Option<EditorDecorResponse>> {
        if let Some(text) = params.text {
            let document = compute_editor_decor(params.uri.path(), &text);
            return Ok(Some(EditorDecorResponse {
                version: None,
                document,
            }));
        }

        let open = {
            let docs = self.documents.lock().await;
            docs.get(&params.uri).map(|doc| {
                (
                    Arc::clone(&doc.source),
                    doc.version,
                    doc.cached_decor.clone(),
                )
            })
        };

        if let Some((source, version, cached)) = open {
            if let Some(decor) = cached {
                return Ok(Some(EditorDecorResponse {
                    version: Some(version),
                    document: (*decor).clone(),
                }));
            }
            let decor = Arc::new(compute_editor_decor(params.uri.path(), &source));
            {
                let mut docs = self.documents.lock().await;
                if let Some(doc) = docs.get_mut(&params.uri)
                    && doc.version == version
                {
                    doc.cached_decor = Some(Arc::clone(&decor));
                }
            }
            return Ok(Some(EditorDecorResponse {
                version: Some(version),
                document: (*decor).clone(),
            }));
        }

        let Ok(fs_path) = params.uri.to_file_path() else {
            return Ok(None);
        };
        let Ok(text) = std::fs::read_to_string(&fs_path) else {
            return Ok(None);
        };
        let document = compute_editor_decor(params.uri.path(), &text);
        Ok(Some(EditorDecorResponse {
            version: None,
            document,
        }))
    }

    /// Shared evaluation core for `notist/evaluateDocument` and `notist/renderDocument`
    /// with Layer 1/2/3 precedence and tracked data refresh.
    async fn evaluate_document_core(
        &self,
        uri: &Url,
        text: Option<String>,
        need_source_map: bool,
    ) -> Option<EvaluatedDocCore> {
        self.watched_sync.wait_for_pending().await;

        let open_docs = self.documents.lock().await.clone();
        let open_doc = open_docs.get(uri).cloned();

        // Layer 3 (`L3`): transient `text` MUST NEVER mutate the shared project
        // session and MUST NOT falsely claim `open_version` when differing from
        // the open buffer!
        let (response_version, is_transient) = match (&text, &open_doc) {
            (None, Some(doc)) => (Some(doc.version), false),
            (None, None) => (None, false),
            (Some(inline), Some(doc)) if doc.source.as_ref() == inline.as_str() => {
                (Some(doc.version), false)
            }
            (Some(_), _) => (None, true),
        };

        let mut state = self.state.lock().await;
        let workspace_root = state.workspace_root.clone();
        let fs_path = uri.to_file_path().ok();
        let (key, _) = state.ensure_project_for_uri(uri, &open_docs);
        let project = state.projects.get_mut(&key)?;
        let rel = if is_transient {
            // Compute logical relative key WITHOUT registering/mutating `project.session`!
            if let Some(existing) = project.uri_to_rel.get(uri) {
                existing.clone()
            } else {
                match fs_path.as_deref() {
                    Some(p) => path_to_rel_under_vroot(&project.vroot, p),
                    None => normalize_rel(uri.path().trim_start_matches('/')),
                }
            }
        } else {
            project.register_uri(uri, fs_path.as_deref())?
        };
        if rel.is_empty() || rel.ends_with(".not") {
            return None;
        }

        project.refresh_tracked_data();
        let vroot_prefix = vroot_prefix_under_workspace(workspace_root.as_deref(), &project.vroot);

        if let Some(inline_text) = text {
            // Isolated transient evaluation (`L3`): never mutates `project.session`!
            let inline_arc: Arc<str> = Arc::from(inline_text);
            load_transient_disk_not_deps(project, &rel, &inline_arc, &open_docs);
            let loader = project.make_on_demand_loader();
            let evaluated = project
                .session
                .eval_transient_document_with_loader(&rel, &inline_arc, &loader);
            let line_index = Some(Arc::new(LineIndex::new(&inline_arc)));
            let utf16_map = if need_source_map {
                Some(Arc::new(Utf16OffsetMap::new(&inline_arc)))
            } else {
                None
            };
            Some(EvaluatedDocCore {
                response_version,
                project_key: key,
                rel,
                vroot: project.vroot.clone(),
                vroot_prefix,
                package_env: project.package_env().cloned(),
                evaluated,
                source_text: Some(inline_arc),
                line_index,
                utf16_map,
            })
        } else {
            if !project.session.has_file(&rel) {
                let path = fs_path.as_deref()?;
                let disk_text = std::fs::read_to_string(path).ok()?;
                let disk_arc: Arc<str> = Arc::from(disk_text);
                project
                    .disk_sources
                    .insert(rel.clone(), Arc::clone(&disk_arc));
                project.session.set_file(&rel, disk_arc);
                project.load_reachable_disk_deps(&rel, &open_docs);
            }
            let loader = project.make_on_demand_loader();
            let evaluated = project.session.eval_document_with_loader(&rel, &loader)?;
            project.track_observed_reads(
                &evaluated.observed_workspace_reads,
                &evaluated.observed_package_reads,
            );
            let source_text = project.session.get_file(&rel);
            let line_index = project.session.line_index(&rel);
            let utf16_map = if need_source_map {
                project.session.utf16_map(&rel)
            } else {
                None
            };
            Some(EvaluatedDocCore {
                response_version,
                project_key: key,
                rel,
                vroot: project.vroot.clone(),
                vroot_prefix,
                package_env: project.package_env().cloned(),
                evaluated,
                source_text,
                line_index,
                utf16_map,
            })
        }
    }

    /// Build a [`RenderManifest`], authorize referenced package assets in the
    /// document's `PublishPlan` allowlist (`L4`), and pre-resolve WikiLink hrefs
    /// (including cross-document anchor targets).
    #[allow(clippy::too_many_arguments)]
    async fn build_render_manifest(
        &self,
        uri: &Url,
        project_key: &ProjectKey,
        rel: &str,
        vroot: &Path,
        vroot_prefix: Option<String>,
        package_env: Option<&ResolvedPackageEnv>,
        custom_nodes: BTreeSet<(String, String)>,
        resource_paths: &[ResourcePath],
        wikilink_targets: Vec<String>,
    ) -> BuiltRenderManifest {
        let planned = plan_preview_assets(
            custom_nodes,
            resource_paths,
            vroot,
            vroot_prefix.as_deref(),
            package_env,
        );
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

        let (workspace_files, wikilink_hrefs_map) = {
            let mut state = self.state.lock().await;
            if let Some(project) = state.projects.get_mut(project_key) {
                project
                    .doc_authorized_assets
                    .insert(uri.clone(), planned.authorized_assets);
                let ws_files = project.session.workspace_files();
                let mut resolved_map = HashMap::new();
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
                            let canonical = project
                                .session
                                .document_summary(&target)
                                .and_then(|s| {
                                    resolve_document_anchor(&s.anchors, &a)
                                        .map(|(k, _)| k.to_owned())
                                })
                                .unwrap_or_else(|| heading_slug(&a));
                            href.push('#');
                            href.push_str(&canonical);
                        }
                        resolved_map.insert(raw, href);
                    }
                }
                (ws_files, resolved_map)
            } else {
                (Vec::new(), HashMap::new())
            }
        };

        let wikilink_hrefs: BTreeMap<String, String> = wikilink_hrefs_map
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let dependencies = package_env
            .map(ResolvedPackageEnv::dependency_entries)
            .unwrap_or_default();
        let layout_module_key = package_env.and_then(|e| e.dependency_entry("layout"));

        let manifest = RenderManifest {
            components: planned.components,
            component_tags,
            package_assets,
            verified_package_mounts,
            wikilink_hrefs,
            vroot_prefix,
            dependencies,
            layout_module_key,
            missing_assets: planned.missing_assets,
        };

        BuiltRenderManifest {
            manifest,
            tags: planned.tags,
            verified_pkg_mounts: planned.verified_pkg_mounts,
            workspace_files,
            wikilink_hrefs_map,
        }
    }

    /// Custom LSP request `notist/evalWidgets` (Lane 1 warm path).
    async fn eval_widgets(
        &self,
        params: EvalWidgetsParams,
    ) -> Result<Option<EvalWidgetsResponse>> {
        // Validate `assetBaseUrl` once at request entry (`D4.5`).
        let asset_base_url = validate_asset_base_url_opt(params.render.asset_base_url)
            .map_err(RpcError::invalid_params)?;

        self.watched_sync.wait_for_pending().await;

        let open_docs = self.documents.lock().await.clone();
        let version = open_docs.get(&params.uri).map(|doc| doc.version);

        let (project_key, rel, vroot, vroot_prefix, package_env, doc_widgets) = {
            let mut state = self.state.lock().await;
            let workspace_root = state.workspace_root.clone();
            let (key, _) = state.ensure_project_for_uri(&params.uri, &open_docs);
            let Some(project) = state.projects.get_mut(&key) else {
                return Ok(None);
            };
            let Some(rel) = project.uri_to_rel.get(&params.uri).cloned() else {
                return Ok(None);
            };
            project.refresh_tracked_data();
            let loader = project.make_on_demand_loader();
            let Some(evaluated) = project.session.eval_widgets_with_loader(&rel, &loader) else {
                return Ok(None);
            };
            project.track_observed_reads(
                &evaluated.observed_workspace_reads,
                &evaluated.observed_package_reads,
            );
            let vroot = project.vroot.clone();
            let vroot_prefix = vroot_prefix_under_workspace(workspace_root.as_deref(), &vroot);
            let package_env = project.package_env().cloned();
            (key, rel, vroot, vroot_prefix, package_env, evaluated)
        };

        let mut custom_nodes: BTreeSet<(String, String)> = BTreeSet::new();
        let mut resource_paths: Vec<ResourcePath> = Vec::new();
        let mut wikilink_targets: Vec<String> = Vec::new();
        for w in &doc_widgets.widgets {
            if let Ok(val) = &w.value {
                match val {
                    WidgetValue::Block(b) => {
                        custom_nodes.extend(collect_custom_nodes(b));
                        resource_paths.extend(collect_resource_paths(b));
                        if params.format == EvalWidgetsFormat::Ir {
                            collect_block_wikilink_targets(b, &mut wikilink_targets);
                        }
                    }
                    WidgetValue::Inline(i) => {
                        let tmp =
                            Block::new(BlockKind::Paragraph(i.clone()), Attrs::empty(), Span::DUMMY);
                        custom_nodes.extend(collect_custom_nodes(&tmp));
                        resource_paths.extend(collect_resource_paths(&tmp));
                        if params.format == EvalWidgetsFormat::Ir {
                            collect_block_wikilink_targets(&tmp, &mut wikilink_targets);
                        }
                    }
                }
            }
        }

        let built = self
            .build_render_manifest(
                &params.uri,
                &project_key,
                &rel,
                &vroot,
                vroot_prefix,
                package_env.as_deref(),
                custom_nodes,
                &resource_paths,
                wikilink_targets,
            )
            .await;

        if params.format == EvalWidgetsFormat::Ir {
            let mut widgets = Vec::with_capacity(doc_widgets.widgets.len());
            for w in doc_widgets.widgets {
                match w.value {
                    Ok(WidgetValue::Block(block)) => {
                        widgets.push(PreviewWidgetItem {
                            slot_id: w.slot_id,
                            kind: w.kind,
                            is_block: w.is_block,
                            from: w.range.from,
                            to: w.range.to,
                            html: None,
                            ir: Some(WidgetIrPayload::Block {
                                value: block.to_wire(),
                            }),
                            error: None,
                        });
                    }
                    Ok(WidgetValue::Inline(inline)) => {
                        widgets.push(PreviewWidgetItem {
                            slot_id: w.slot_id,
                            kind: w.kind,
                            is_block: w.is_block,
                            from: w.range.from,
                            to: w.range.to,
                            html: None,
                            ir: Some(WidgetIrPayload::Inline {
                                value: inline.to_wire(),
                            }),
                            error: None,
                        });
                    }
                    Err(error) => {
                        widgets.push(PreviewWidgetItem {
                            slot_id: w.slot_id,
                            kind: w.kind,
                            is_block: w.is_block,
                            from: w.range.from,
                            to: w.range.to,
                            html: None,
                            ir: None,
                            error: Some(error),
                        });
                    }
                }
            }
            let components = built.manifest.components.clone();
            return Ok(Some(EvalWidgetsResponse {
                version,
                ir_version: Some(notist::wire::WIRE_IR_VERSION),
                widgets,
                components,
                manifest: Some(built.manifest),
            }));
        }

        let mut hooks = LspRenderHooks {
            annotations: notist_html::Annotations::layout(built.manifest.layout_module_key),
            doc_path: rel,
            vroot_prefix: built.manifest.vroot_prefix,
            workspace_files: built.workspace_files,
            wikilink_hrefs: HashMap::new(),
            tags: built.tags,
            verified_pkg_mounts: built.verified_pkg_mounts,
            asset_base_url,
            math_mode: params.render.math_mode,
            heading_ids: Vec::new(),
            heading_cursor: 0,
            source_map: None,
        };

        let mut widgets = Vec::with_capacity(doc_widgets.widgets.len());
        for w in doc_widgets.widgets {
            match w.value {
                Ok(WidgetValue::Block(block)) => {
                    let mut html = String::new();
                    render_block_to(&block, &mut hooks, &mut html);
                    widgets.push(PreviewWidgetItem {
                        slot_id: w.slot_id,
                        kind: w.kind,
                        is_block: w.is_block,
                        from: w.range.from,
                        to: w.range.to,
                        html: Some(html),
                        ir: None,
                        error: None,
                    });
                }
                Ok(WidgetValue::Inline(inline)) => {
                    let mut html = String::new();
                    render_inline_to(&inline, &mut hooks, &mut html);
                    widgets.push(PreviewWidgetItem {
                        slot_id: w.slot_id,
                        kind: w.kind,
                        is_block: w.is_block,
                        from: w.range.from,
                        to: w.range.to,
                        html: Some(html),
                        ir: None,
                        error: None,
                    });
                }
                Err(error) => {
                    widgets.push(PreviewWidgetItem {
                        slot_id: w.slot_id,
                        kind: w.kind,
                        is_block: w.is_block,
                        from: w.range.from,
                        to: w.range.to,
                        html: None,
                        ir: None,
                        error: Some(error),
                    });
                }
            }
        }

        Ok(Some(EvalWidgetsResponse {
            version,
            ir_version: None,
            widgets,
            components: built.manifest.components,
            manifest: None,
        }))
    }

    /// Custom LSP request `notist/evaluateDocument` (lossless wire IR + workspace
    /// render manifest for consumer-side WASM rendering).
    async fn evaluate_document(
        &self,
        params: EvaluateDocumentParams,
    ) -> Result<Option<EvaluateDocumentResponse>> {
        let Some(core) = self
            .evaluate_document_core(&params.uri, params.text, false)
            .await
        else {
            return Ok(None);
        };

        let missing_imports = core.evaluated.missing_imports;
        let missing_data = core.evaluated.missing_data;
        let block = match core.evaluated.value {
            Ok(block) => block,
            Err(error) => {
                let dependencies = core
                    .package_env
                    .as_deref()
                    .map(ResolvedPackageEnv::dependency_entries)
                    .unwrap_or_default();
                let layout_module_key = core
                    .package_env
                    .as_deref()
                    .and_then(|e| e.dependency_entry("layout"));
                return Ok(Some(EvaluateDocumentResponse {
                    version: core.response_version,
                    ir_version: notist::wire::WIRE_IR_VERSION,
                    ir: None,
                    title: None,
                    manifest: RenderManifest {
                        vroot_prefix: core.vroot_prefix,
                        dependencies,
                        layout_module_key,
                        ..RenderManifest::default()
                    },
                    error: Some(error),
                    missing_imports,
                    missing_data,
                }));
            }
        };

        #[cfg(feature = "ssg")]
        let explicit_title = notist_ssg::extract_page_metadata(&block).title;
        #[cfg(not(feature = "ssg"))]
        let explicit_title: Option<String> = None;

        let title = explicit_title.or_else(|| {
            collect_document_headings(&block)
                .into_iter()
                .next()
                .map(|h| h.text)
        });

        let custom_nodes = collect_custom_nodes(&block);
        let resource_paths: Vec<ResourcePath> =
            collect_resource_paths(&block).into_iter().collect();
        let mut wikilink_targets = Vec::new();
        collect_block_wikilink_targets(&block, &mut wikilink_targets);

        let built = self
            .build_render_manifest(
                &params.uri,
                &core.project_key,
                &core.rel,
                &core.vroot,
                core.vroot_prefix,
                core.package_env.as_deref(),
                custom_nodes,
                &resource_paths,
                wikilink_targets,
            )
            .await;

        Ok(Some(EvaluateDocumentResponse {
            version: core.response_version,
            ir_version: notist::wire::WIRE_IR_VERSION,
            ir: Some(block.to_wire()),
            title,
            manifest: built.manifest,
            error: None,
            missing_imports,
            missing_data,
        }))
    }

    /// Custom LSP request `notist/renderDocument` (full-document preview rendering).
    async fn render_document(
        &self,
        params: RenderDocumentParams,
    ) -> Result<Option<RenderDocumentResponse>> {
        // Validate `assetBaseUrl` once at request entry (`D4.5`).
        let asset_base_url = validate_asset_base_url_opt(params.render.asset_base_url)
            .map_err(RpcError::invalid_params)?;

        let Some(core) = self
            .evaluate_document_core(&params.uri, params.text, params.source_map)
            .await
        else {
            return Ok(None);
        };

        let missing_imports = core.evaluated.missing_imports;
        let missing_data = core.evaluated.missing_data;
        let block = match core.evaluated.value {
            Ok(block) => block,
            Err(error) => {
                return Ok(Some(RenderDocumentResponse {
                    version: core.response_version,
                    html: None,
                    title: None,
                    headings: Vec::new(),
                    components: Vec::new(),
                    error: Some(error),
                    missing_imports,
                    missing_data,
                    missing_assets: Vec::new(),
                    package_assets: Vec::new(),
                }));
            }
        };

        let sectioned = block.sectionize();
        let doc_headings = collect_document_headings(&sectioned);

        // Preview title (`D5`): match SSG's pure typed `@!Page.title` -> first heading
        // precedence (ignoring legacy anonymous `@!{ title }`).
        #[cfg(feature = "ssg")]
        let explicit_title = notist_ssg::extract_page_metadata(&sectioned).title;
        #[cfg(not(feature = "ssg"))]
        let explicit_title: Option<String> = None;

        let title = explicit_title.or_else(|| doc_headings.first().map(|h| h.text.clone()));

        let heading_ids: Vec<String> = doc_headings.iter().map(|h| h.id.clone()).collect();
        let headings: Vec<RenderedHeading> = doc_headings
            .into_iter()
            .map(|h| {
                let line = if !h.span.is_empty()
                    && let (Some(src), Some(idx)) =
                        (core.source_text.as_deref(), core.line_index.as_deref())
                {
                    Some(idx.position(src, h.span.start as usize).line)
                } else {
                    None
                };
                RenderedHeading {
                    level: h.level,
                    id: h.id,
                    text: h.text,
                    line,
                }
            })
            .collect();

        let custom_nodes = collect_custom_nodes(&sectioned);
        let resource_paths: Vec<ResourcePath> =
            collect_resource_paths(&sectioned).into_iter().collect();
        let mut wikilink_targets = Vec::new();
        collect_block_wikilink_targets(&sectioned, &mut wikilink_targets);

        let built = self
            .build_render_manifest(
                &params.uri,
                &core.project_key,
                &core.rel,
                &core.vroot,
                core.vroot_prefix,
                core.package_env.as_deref(),
                custom_nodes,
                &resource_paths,
                wikilink_targets,
            )
            .await;

        let source_map = if params.source_map
            && let (Some(source), Some(line_index), Some(utf16_map)) =
                (core.source_text, core.line_index, core.utf16_map)
        {
            Some(LspSourceMap {
                source,
                line_index,
                utf16_map,
            })
        } else {
            None
        };

        let mut hooks = LspRenderHooks {
            annotations: notist_html::Annotations::layout(built.manifest.layout_module_key),
            doc_path: core.rel,
            vroot_prefix: built.manifest.vroot_prefix,
            workspace_files: built.workspace_files,
            wikilink_hrefs: built.wikilink_hrefs_map,
            tags: built.tags,
            verified_pkg_mounts: built.verified_pkg_mounts,
            asset_base_url,
            math_mode: params.render.math_mode,
            heading_ids,
            heading_cursor: 0,
            source_map,
        };
        let mut html = String::new();
        render_block_to(&sectioned, &mut hooks, &mut html);

        Ok(Some(RenderDocumentResponse {
            version: core.response_version,
            html: Some(html),
            title,
            headings,
            components: built.manifest.components,
            error: None,
            missing_imports,
            missing_data,
            missing_assets: built.manifest.missing_assets,
            package_assets: built.manifest.package_assets,
        }))
    }

    /// Custom LSP request `notist/inspectDocument` (on-demand AST, lowered IR,
    /// and evaluated Content IR inspection with Layer 2/3 precedence, `lineRange`
    /// trimming, `notist::query` selector filtering, and `maxNodes` capping).
    async fn inspect_document(
        &self,
        params: InspectDocumentParams,
    ) -> Result<Option<InspectDocumentResponse>> {
        let line_bounds = match params.line_range {
            Some(range) => {
                if range.start_line == Some(0) || range.end_line == Some(0) {
                    return Err(RpcError::invalid_params(
                        "lineRange uses 1-based inclusive line numbers (must be >= 1)",
                    ));
                }
                let start = range.start_line.unwrap_or(1);
                let end = range.end_line.unwrap_or(u32::MAX);
                if start > end {
                    return Err(RpcError::invalid_params(format!(
                        "invalid lineRange: startLine ({start}) > endLine ({end})"
                    )));
                }
                if range.start_line.is_none() && range.end_line.is_none() {
                    None
                } else {
                    Some((start, end))
                }
            }
            None => None,
        };

        let selector = match params.selector {
            Some(ref s) => {
                validate_inspect_selector(s).map_err(RpcError::invalid_params)?;
                Some(s.as_str())
            }
            None => None,
        };

        let stages = params.stages.unwrap_or_else(|| vec![InspectStage::Evaluated]);
        let want_ast = stages.contains(&InspectStage::Ast);
        let want_lowered = stages.contains(&InspectStage::Lowered);
        let want_evaluated = stages.contains(&InspectStage::Evaluated);
        let max_nodes = match params.max_nodes {
            Some(0) => None,
            Some(limit) => Some(limit),
            None => Some(DEFAULT_INSPECT_MAX_NODES),
        };

        self.watched_sync.wait_for_pending().await;

        let open_docs = self.documents.lock().await.clone();
        let open_doc = open_docs.get(&params.uri).cloned();

        // Layer 3 (`L3`): transient `text` MUST NEVER mutate the shared project
        // session and MUST NOT falsely claim `open_version` when differing from
        // the open buffer.
        let (response_version, is_transient) = match (&params.text, &open_doc) {
            (None, Some(doc)) => (Some(doc.version), false),
            (None, None) => (None, false),
            (Some(inline), Some(doc)) if doc.source.as_ref() == inline.as_str() => {
                (Some(doc.version), false)
            }
            (Some(_), _) => (None, true),
        };

        let opts = InspectOptions {
            include_lowered: want_lowered,
            include_evaluated: want_evaluated,
        };

        let (project_key, vroot, package_env, inspected, lsp_diagnostics, line_index) = {
            let mut state = self.state.lock().await;
            let fs_path = params.uri.to_file_path().ok();
            let (key, _) = state.ensure_project_for_uri(&params.uri, &open_docs);
            let Some(project) = state.projects.get_mut(&key) else {
                return Ok(None);
            };
            let rel = if is_transient {
                if let Some(existing) = project.uri_to_rel.get(&params.uri) {
                    existing.clone()
                } else {
                    match fs_path.as_deref() {
                        Some(p) => path_to_rel_under_vroot(&project.vroot, p),
                        None => normalize_rel(params.uri.path().trim_start_matches('/')),
                    }
                }
            } else {
                let Some(r) = project.register_uri(&params.uri, fs_path.as_deref()) else {
                    return Ok(None);
                };
                r
            };
            if rel.is_empty() {
                return Ok(None);
            }

            project.refresh_tracked_data();

            let (inspected, line_index) = if let Some(inline_text) = params.text {
                let inline_arc: Arc<str> = Arc::from(inline_text);
                if !rel.ends_with(".not") {
                    load_transient_disk_not_deps(project, &rel, &inline_arc, &open_docs);
                }
                let loader = project.make_on_demand_loader();
                let inspected = project.session.inspect_transient_document_with_loader(
                    &rel,
                    Arc::clone(&inline_arc),
                    opts,
                    &loader,
                );
                let line_index = Arc::new(LineIndex::new(&inline_arc));
                (inspected, line_index)
            } else {
                if !project.session.has_file(&rel) {
                    if let Some(open) = &open_doc {
                        project.session.set_file(&rel, Arc::clone(&open.source));
                        project.load_reachable_disk_deps(&rel, &open_docs);
                    } else {
                        let Some(path) = fs_path.as_deref() else {
                            return Ok(None);
                        };
                        let Ok(disk_text) = std::fs::read_to_string(path) else {
                            return Ok(None);
                        };
                        let disk_arc: Arc<str> = Arc::from(disk_text);
                        project
                            .disk_sources
                            .insert(rel.clone(), Arc::clone(&disk_arc));
                        project.session.set_file(&rel, disk_arc);
                        project.load_reachable_disk_deps(&rel, &open_docs);
                    }
                }
                let loader = project.make_on_demand_loader();
                let Some(inspected) = project
                    .session
                    .inspect_document_with_loader(&rel, opts, &loader)
                else {
                    return Ok(None);
                };
                project.track_observed_reads(
                    &inspected.observed_workspace_reads,
                    &inspected.observed_package_reads,
                );
                let line_index = project
                    .session
                    .line_index(&rel)
                    .unwrap_or_else(|| Arc::new(LineIndex::new(&inspected.source)));
                (inspected, line_index)
            };

            let lsp_diagnostics =
                inspect_diagnostics_to_lsp(project, &rel, &inspected.source, &line_index, &inspected.diagnostics);

            (
                key,
                project.vroot.clone(),
                project.package_env().cloned(),
                inspected,
                lsp_diagnostics,
                line_index,
            )
        };

        let dependencies = package_env
            .as_deref()
            .map(ResolvedPackageEnv::dependency_entries)
            .unwrap_or_default();

        let source = inspected.source.as_ref();
        let doc_parts = extract_ast_document_parts(&inspected.module);

        // Compute top-level index filters once when `lineRange` is provided so
        // `ast` and `lowered` stay 1-to-1 aligned.
        let selected_attr_indices: Option<Vec<usize>> = match (doc_parts, line_bounds) {
            (Some((attrs, _)), Some((start_line, end_line))) => Some(
                attrs
                    .iter()
                    .enumerate()
                    .filter(|(_, a)| {
                        span_overlaps_line_range(source, &line_index, a.span, start_line, end_line)
                    })
                    .map(|(i, _)| i)
                    .collect(),
            ),
            _ => None,
        };
        let selected_block_indices: Option<Vec<usize>> = match (doc_parts, line_bounds) {
            (Some((_, pieces)), Some((start_line, end_line))) => Some(
                pieces
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| {
                        span_overlaps_line_range(
                            source,
                            &line_index,
                            block_piece_span(p),
                            start_line,
                            end_line,
                        )
                    })
                    .map(|(i, _)| i)
                    .collect(),
            ),
            _ => None,
        };

        let mut truncated = false;
        let mut stage_out = InspectStages::default();

        if want_ast {
            let ast_json = if let Some((attrs, pieces)) = doc_parts {
                let mut decl_vals: Vec<serde_json::Value> = inspected
                    .module
                    .declarations
                    .iter()
                    .filter(|d| !matches!(d, notist_core::Decl::Function(f) if f.name == notist_core::DOC_ENTRY))
                    .filter(|d| match line_bounds {
                        Some((s, e)) => {
                            span_overlaps_line_range(source, &line_index, decl_span(d), s, e)
                        }
                        None => true,
                    })
                    .filter_map(|d| serde_json::to_value(d).ok())
                    .collect();
                let mut attr_vals: Vec<serde_json::Value> = match &selected_attr_indices {
                    Some(idxs) => idxs
                        .iter()
                        .filter_map(|&i| attrs.get(i))
                        .filter_map(|a| serde_json::to_value(a).ok())
                        .collect(),
                    None => attrs
                        .iter()
                        .filter_map(|a| serde_json::to_value(a).ok())
                        .collect(),
                };
                let mut block_vals: Vec<serde_json::Value> = match &selected_block_indices {
                    Some(idxs) => idxs
                        .iter()
                        .filter_map(|&i| pieces.get(i))
                        .filter_map(|p| serde_json::to_value(p).ok())
                        .collect(),
                    None => pieces
                        .iter()
                        .filter_map(|p| serde_json::to_value(p).ok())
                        .collect(),
                };
                if let Some(mut budget) = max_nodes {
                    trim_ir_list(&mut decl_vals, &mut budget, &mut truncated);
                    trim_ir_list(&mut attr_vals, &mut budget, &mut truncated);
                    trim_ir_list(&mut block_vals, &mut budget, &mut truncated);
                }
                serde_json::json!({
                    "attrs": attr_vals,
                    "declarations": decl_vals,
                    "blocks": block_vals,
                })
            } else {
                let mut decl_vals: Vec<serde_json::Value> = inspected
                    .module
                    .declarations
                    .iter()
                    .filter(|d| match line_bounds {
                        Some((s, e)) => {
                            span_overlaps_line_range(source, &line_index, decl_span(d), s, e)
                        }
                        None => true,
                    })
                    .filter_map(|d| serde_json::to_value(d).ok())
                    .collect();
                if let Some(mut budget) = max_nodes {
                    trim_ir_list(&mut decl_vals, &mut budget, &mut truncated);
                }
                serde_json::json!({
                    "declarations": decl_vals,
                })
            };
            stage_out.ast = Some(ast_json);
        }

        if want_lowered
            && let (Some(project), Some(checked_doc)) =
                (&inspected.checked_project, &inspected.checked_document)
            && let Some((lowered_attrs, lowered_blocks)) = checked_doc.document_parts(
                selected_attr_indices.as_deref(),
                selected_block_indices.as_deref(),
            )
        {
            let mut attr_vals = serde_json::to_value(&lowered_attrs)
                .ok()
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            let mut block_vals = serde_json::to_value(&lowered_blocks)
                .ok()
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            if let Some(mut budget) = max_nodes {
                trim_ir_list(&mut attr_vals, &mut budget, &mut truncated);
                trim_ir_list(&mut block_vals, &mut budget, &mut truncated);
            }

            let mut referenced_ids = BTreeSet::new();
            for v in &attr_vals {
                collect_function_ids(v, &mut referenced_ids);
            }
            for v in &block_vals {
                collect_function_ids(v, &mut referenced_ids);
            }
            let all_symbols = project.function_symbols_for(checked_doc);
            let mut symbols = BTreeMap::new();
            for id in referenced_ids {
                if let Some(name) = all_symbols.get(id) {
                    symbols.insert(id.to_string(), name.clone());
                }
            }
            stage_out.lowered = Some(serde_json::json!({
                "attrs": attr_vals,
                "blocks": block_vals,
                "symbols": symbols,
            }));
        }

        let mut package_assets = Vec::new();

        if want_evaluated && let Some(doc) = &inspected.evaluated {
            let custom_nodes = collect_custom_nodes(doc);
            let resource_paths: Vec<ResourcePath> =
                collect_resource_paths(doc).into_iter().collect();
            let planned = plan_preview_assets(
                custom_nodes,
                &resource_paths,
                &vroot,
                None,
                package_env.as_deref(),
            );
            package_assets = planned
                .verified_pkg_mounts
                .iter()
                .filter_map(|(res_path, asset_path)| {
                    let ResourceRoot::Package(pkg_id) = res_path.root() else {
                        return None;
                    };
                    let asset_hash = planned
                        .authorized_assets
                        .get(asset_path)
                        .and_then(|asset| compute_package_asset_hash(&asset.rel, asset.files.as_ref()));
                    Some(InspectPackageAsset {
                        package_id: pkg_id.as_str().to_owned(),
                        rel_path: res_path.rel().to_owned(),
                        asset_path: asset_path.clone(),
                        asset_hash,
                    })
                })
                .collect();
            {
                let mut state = self.state.lock().await;
                if let Some(project) = state.projects.get_mut(&project_key) {
                    project
                        .doc_authorized_assets
                        .insert(params.uri.clone(), planned.authorized_assets);
                }
            }

            let body = doc.doc_body();
            let top_blocks: &[Block] = body
                .ungrouped_children()
                .unwrap_or(std::slice::from_ref(body));

            let evaluated_json = if let Some(sel) = selector {
                let mut matches = if let Some((start_line, end_line)) = line_bounds {
                    let mut acc = Vec::new();
                    for blk in top_blocks {
                        if span_overlaps_line_range(
                            source,
                            &line_index,
                            blk.node().span,
                            start_line,
                            end_line,
                        ) {
                            acc.extend(notist::query::select_values(blk, sel, source));
                        }
                    }
                    acc
                } else {
                    notist::query::select_values(doc, sel, source)
                };
                if let Some(mut budget) = max_nodes {
                    trim_evaluated_list(&mut matches, &mut budget, &mut truncated);
                }
                serde_json::json!({
                    "selector": sel,
                    "matches": matches,
                })
            } else {
                let mut blocks: Vec<serde_json::Value> = top_blocks
                    .iter()
                    .filter(|blk| match line_bounds {
                        Some((start_line, end_line)) => span_overlaps_line_range(
                            source,
                            &line_index,
                            blk.node().span,
                            start_line,
                            end_line,
                        ),
                        None => true,
                    })
                    .map(|blk| notist::query::serialize_block(blk, source))
                    .collect();
                if let Some(mut budget) = max_nodes {
                    trim_evaluated_list(&mut blocks, &mut budget, &mut truncated);
                }
                let empty_attrs = Attrs::empty();
                let doc_attrs = doc.doc_attrs().unwrap_or(&empty_attrs);
                let mut obj = serde_json::Map::new();
                obj.insert("attrs".into(), notist::query::attrs_json(doc_attrs));
                if let Some(annotations) = notist::query::typed_annotations_json(doc_attrs) {
                    obj.insert("annotations".into(), annotations);
                }
                obj.insert("blocks".into(), serde_json::Value::Array(blocks));
                serde_json::Value::Object(obj)
            };
            stage_out.evaluated = Some(evaluated_json);
        }

        Ok(Some(InspectDocumentResponse {
            version: response_version,
            project_root: vroot.to_string_lossy().into_owned(),
            stages: stage_out,
            diagnostics: lsp_diagnostics,
            truncated,
            missing_imports: inspected.missing_imports,
            missing_data: inspected.missing_data,
            dependencies,
            package_assets,
        }))
    }

    /// Restricted read-only LSP request `notist/readPackageAsset` (`L4`).
    ///
    /// Serves raw bytes (base64 + MIME type) STRICTLY for package assets in the
    /// `PublishPlan`-authorized allowlist of a rendered document, reading via
    /// `FileTree::read` (`RootedDir` 64 MiB cap, no-follow symlinks).
    async fn read_package_asset(
        &self,
        params: ReadPackageAssetParams,
    ) -> Result<ReadPackageAssetResponse> {
        let raw = params.asset_path.trim();
        if raw.is_empty() || raw.contains('?') || raw.contains('#') {
            return Err(RpcError::invalid_params(format!(
                "invalid package asset path `{}`",
                params.asset_path
            )));
        }
        let stripped = raw.trim_start_matches('/');
        let decoded = percent_decode_path(stripped).map_err(RpcError::invalid_params)?;
        let norm_path =
            PublishPlan::normalize_rel(Path::new(&decoded)).map_err(RpcError::invalid_params)?;
        let norm_key = norm_path.to_string_lossy().replace('\\', "/");
        if !norm_key.starts_with("_notist/pkgs/") {
            return Err(RpcError::invalid_params(format!(
                "asset path `{}` must be under `_notist/pkgs/`",
                params.asset_path
            )));
        }

        let asset = {
            let state = self.state.lock().await;
            let found = if let Some(doc_uri) = &params.uri {
                state
                    .project_for_uri(doc_uri)
                    .and_then(|(proj, _)| proj.doc_authorized_assets.get(doc_uri))
                    .and_then(|allow| allow.get(&norm_key))
                    .cloned()
                    .or_else(|| {
                        // Also check by `uri_primary_project` in case the doc was rendered transiently.
                        state
                            .uri_primary_project
                            .get(doc_uri)
                            .and_then(|k| state.projects.get(k))
                            .and_then(|proj| proj.doc_authorized_assets.get(doc_uri))
                            .and_then(|allow| allow.get(&norm_key))
                            .cloned()
                    })
            } else {
                state.projects.values().find_map(|proj| {
                    proj.doc_authorized_assets
                        .values()
                        .find_map(|allow| allow.get(&norm_key))
                        .cloned()
                })
            };
            found.ok_or_else(|| {
                RpcError::invalid_params(format!(
                    "package asset `{norm_key}` is not authorized by any rendered document's PublishPlan"
                ))
            })?
        };

        let bytes = asset
            .files
            .read(&asset.rel)
            .map_err(|err| RpcError::invalid_params(format!("failed to read package asset: {err}")))?;
        let mime_type = mime_type_for_path(&asset.rel).to_owned();
        let content = base64_encode(&bytes);
        Ok(ReadPackageAssetResponse {
            asset_path: norm_key,
            mime_type,
            encoding: "base64",
            content,
        })
    }

    /// Read-only LSP request `notist/readVirtualDocument` (`L2`).
    ///
    /// Serves exact source text for `notist-builtin:///` and `notist-git:///`
    /// virtual URIs returned by goto-definition / references.
    async fn read_virtual_document(
        &self,
        params: ReadVirtualDocumentParams,
    ) -> Result<ReadVirtualDocumentResponse> {
        let uri = params.uri;
        match uri.scheme() {
            "notist-builtin" => {
                let raw_key = percent_decode_path(uri.path().trim_start_matches('/'))
                    .map_err(RpcError::invalid_params)?;
                let state = self.state.lock().await;
                let found = state
                    .projects
                    .values()
                    .find_map(|p| p.session.notist_module_source(&raw_key))
                    .or_else(|| {
                        let rel = raw_key.strip_prefix("notist/")?;
                        notist_core::core_notist_modules()
                            .into_iter()
                            .find(|(r, _)| *r == rel)
                            .map(|(_, src)| Arc::from(src))
                    });
                #[cfg(feature = "ssg")]
                let found = found.or_else(|| {
                    let rel = raw_key.strip_prefix("notist/")?;
                    notist_ssg::virtual_modules()
                        .into_iter()
                        .find(|(r, _)| *r == rel)
                        .map(|(_, src)| Arc::from(src))
                });
                let text = found
                    .ok_or_else(|| {
                        RpcError::invalid_params(format!(
                            "unknown built-in virtual document `{uri}`"
                        ))
                    })?
                    .to_string();
                Ok(ReadVirtualDocumentResponse {
                    uri,
                    text,
                    read_only: true,
                })
            }
            "notist-git" => {
                let target = {
                    let state = self.state.lock().await;
                    state
                        .projects
                        .values()
                        .find_map(|p| p.virtual_docs.get(&uri).cloned())
                        .ok_or_else(|| {
                            RpcError::invalid_params(format!(
                                "unknown git virtual document `{uri}`"
                            ))
                        })?
                };
                match target {
                    VirtualDocTarget::Git { rel, files } => {
                        let text = files
                            .read_str(&rel)
                            .map_err(|err| {
                                RpcError::invalid_params(format!(
                                    "failed to read git virtual document `{uri}`: {err}"
                                ))
                            })?
                            .to_string();
                        Ok(ReadVirtualDocumentResponse {
                            uri,
                            text,
                            read_only: true,
                        })
                    }
                    VirtualDocTarget::Builtin => Err(RpcError::invalid_params(format!(
                        "invalid virtual document target `{uri}`"
                    ))),
                }
            }
            other => Err(RpcError::invalid_params(format!(
                "unsupported virtual document URI scheme `{other}` (expected `notist-builtin` or `notist-git`)"
            ))),
        }
    }
}

struct WatchedFileSnapshot {
    canon_fs: PathBuf,
    uri: Url,
    typ: FileChangeType,
    is_dir: bool,
    exists: bool,
    is_source: bool,
    text: Option<Arc<str>>,
}

fn changes_require_full_vault_sync(changes: &[FileEvent]) -> bool {
    changes.iter().any(|ev| {
        ev.uri
            .to_file_path()
            .ok()
            .is_some_and(|p| is_manifest_or_lock_path(&p) || p.is_dir())
    })
}

fn is_component_entry_candidate(pkg_root: &Path, fs_path: &Path) -> bool {
    let Ok(rel) = fs_path.strip_prefix(pkg_root) else {
        return false;
    };
    let rel_str = rel.to_string_lossy().replace('\\', "/");
    let Some(after) = rel_str.strip_prefix("components/") else {
        return false;
    };
    if let Some(stem) = after.strip_suffix(".js") {
        !stem.is_empty() && !stem.contains('/')
    } else if let Some(dir_name) = after.strip_suffix("/index.js") {
        !dir_name.is_empty() && !dir_name.contains('/')
    } else {
        false
    }
}

impl Backend {
    /// Incrementally apply specific watched-file events into `LspState`.
    /// Returns `None` if a directory change requires falling back to a full vault sync.
    async fn apply_watched_file_changes(
        &self,
        root: &Path,
        changes: Vec<FileEvent>,
        ticket: u64,
    ) -> Option<Vec<(Url, Vec<Diagnostic>, Option<i32>)>> {
        let mut deduped: Vec<(PathBuf, Url, FileChangeType)> = Vec::new();
        let mut by_path: HashMap<PathBuf, usize> = HashMap::new();
        for ev in changes {
            let Ok(fs_path) = ev.uri.to_file_path() else {
                continue;
            };
            let canon = canonical_or_norm(&fs_path);
            if let Some(&idx) = by_path.get(&canon) {
                if ev.typ != FileChangeType::CHANGED {
                    deduped[idx].2 = ev.typ;
                }
            } else {
                let idx = deduped.len();
                by_path.insert(canon.clone(), idx);
                deduped.push((canon, ev.uri, ev.typ));
            }
        }
        if deduped.is_empty() {
            return Some(Vec::new());
        }

        let snapshots: Vec<WatchedFileSnapshot> = tokio::task::spawn_blocking(move || {
            deduped
                .into_iter()
                .map(|(canon_fs, uri, typ)| {
                    let is_dir = canon_fs.is_dir();
                    let exists = canon_fs.is_file();
                    let is_source = is_workspace_source_path(&canon_fs);
                    let text = if exists && is_source {
                        std::fs::read_to_string(&canon_fs).ok().map(Arc::<str>::from)
                    } else {
                        None
                    };
                    WatchedFileSnapshot {
                        canon_fs,
                        uri,
                        typ,
                        is_dir,
                        exists,
                        is_source,
                        text,
                    }
                })
                .collect()
        })
        .await
        .unwrap_or_default();

        if snapshots.iter().any(|s| s.is_dir) {
            return None;
        }

        let open_docs = self.documents.lock().await.clone();
        let open_versions: HashMap<Url, i32> = open_docs
            .iter()
            .map(|(u, d)| (u.clone(), d.version))
            .collect();
        let canon_root = canonical_or_norm(root);

        let mut state = self.state.lock().await;

        // If a deleted path was a directory containing tracked files or packages,
        // fall back to a full vault sync so every child entry is cleaned up.
        for snap in &snapshots {
            if !snap.exists {
                let is_tracked_dir = state.projects.values().any(|proj| {
                    proj.fs_to_rels
                        .keys()
                        .any(|p| p != &snap.canon_fs && p.starts_with(&snap.canon_fs))
                        || proj.package_env().is_some_and(|env| {
                            env.package_components.values().any(|comps| {
                                comps.fs_root.as_deref().is_some_and(|r| {
                                    let cr = canonical_or_norm(r);
                                    cr == snap.canon_fs || cr.starts_with(&snap.canon_fs)
                                })
                            })
                        })
                });
                if is_tracked_dir {
                    return None;
                }
            }
        }

        let mut projects_needing_context_sync: BTreeSet<ProjectKey> = BTreeSet::new();
        let mut projects_needing_data_refresh: BTreeSet<ProjectKey> = BTreeSet::new();
        let mut project_diag_targets: BTreeMap<ProjectKey, Vec<String>> = BTreeMap::new();
        let mut all_updates: Vec<(Url, Vec<Diagnostic>, Option<i32>)> = Vec::new();

        for snap in snapshots {
            state
                .watched_file_gen
                .insert(snap.canon_fs.clone(), ticket);

            // 1. Check whether this change affects any loaded project's disk-backed
            //    packages (e.g. new/removed `.not` modules or component entries).
            for (proj_key, project) in &state.projects {
                let Some(pkg_env) = project.package_env() else {
                    continue;
                };
                for (pkg_id, comps) in &pkg_env.package_components {
                    if pkg_id.as_str().starts_with("git+") {
                        continue;
                    }
                    let Some(pkg_root) = comps.fs_root.as_deref() else {
                        continue;
                    };
                    let canon_pkg_root = canonical_or_norm(pkg_root);
                    if !snap.canon_fs.starts_with(&canon_pkg_root) {
                        continue;
                    }
                    let is_not = snap.canon_fs.extension().is_some_and(|e| e == "not");
                    let is_js_like = snap
                        .canon_fs
                        .extension()
                        .is_some_and(|e| e == "js" || e == "mjs");
                    let matches_existing_entry = comps.by_name.values().any(|c| {
                        c.fs_entry_path
                            .as_deref()
                            .is_some_and(|p| canonical_or_norm(p) == snap.canon_fs)
                    });
                    let needs_ctx = (is_not
                        && (!snap.exists || !project.fs_to_rels.contains_key(&snap.canon_fs)))
                        || (!snap.exists && matches_existing_entry)
                        || (snap.exists
                            && is_component_entry_candidate(&canon_pkg_root, &snap.canon_fs)
                            && !matches_existing_entry)
                        || (snap.typ != FileChangeType::CHANGED && is_js_like);
                    if needs_ctx {
                        projects_needing_context_sync.insert(proj_key.clone());
                    } else if !snap.is_source {
                        projects_needing_data_refresh.insert(proj_key.clone());
                    }
                }
            }

            // 2. Apply workspace / `path+` dependency source file changes.
            if snap.is_source {
                let mut affected_keys: BTreeSet<ProjectKey> = state
                    .projects
                    .iter()
                    .filter(|(_, p)| {
                        p.fs_to_rels.contains_key(&snap.canon_fs)
                            || p.uri_to_rel.contains_key(&snap.uri)
                    })
                    .map(|(k, _)| k.clone())
                    .collect();

                let mut primary_key: Option<ProjectKey> = None;
                if snap.exists && snap.canon_fs.starts_with(&canon_root) {
                    let (pk, stale) = state.ensure_project_for_uri(&snap.uri, &open_docs);
                    all_updates.extend(state.clear_stale_diagnostics(stale));
                    affected_keys.insert(pk.clone());
                    primary_key = Some(pk);
                }

                for proj_key in affected_keys {
                    let LspState {
                        projects,
                        published,
                        ..
                    } = &mut *state;
                    let Some(project) = projects.get_mut(&proj_key) else {
                        continue;
                    };

                    if snap.exists
                        && let Some(ref text) = snap.text
                    {
                        if primary_key.as_ref() == Some(&proj_key)
                            && !project.fs_to_rels.contains_key(&snap.canon_fs)
                        {
                            project.register_uri(&snap.uri, Some(&snap.canon_fs));
                        }
                        let mut rels: BTreeSet<String> = project
                            .fs_to_rels
                            .get(&snap.canon_fs)
                            .cloned()
                            .unwrap_or_default();
                        if rels.is_empty()
                            && let Some(rel) = project.uri_to_rel.get(&snap.uri)
                        {
                            rels.insert(rel.clone());
                        }
                        let targets = project_diag_targets.entry(proj_key).or_default();
                        for rel in rels {
                            let old_anchors = if !rel.ends_with(".not") {
                                project
                                    .session
                                    .document_summary(&rel)
                                    .map(|s| s.anchors.clone())
                            } else {
                                None
                            };
                            let was_present = project.session.has_file(&rel);
                            project.disk_sources.insert(rel.clone(), Arc::clone(text));
                            project.apply_effective_source(&rel, &open_docs);
                            project.load_reachable_disk_deps(&rel, &open_docs);

                            targets.push(rel.clone());
                            if rel.ends_with(".not") {
                                targets.extend(project.dependents_of_not(&rel));
                            } else {
                                let new_anchors = project
                                    .session
                                    .document_summary(&rel)
                                    .map(|s| s.anchors.clone());
                                if !was_present || old_anchors != new_anchors {
                                    targets.extend(project.linkers_to_file(&rel));
                                }
                            }
                        }
                    } else if !open_docs.contains_key(&snap.uri) {
                        let mut rels: BTreeSet<String> = project
                            .fs_to_rels
                            .get(&snap.canon_fs)
                            .cloned()
                            .unwrap_or_default();
                        if let Some(rel) = project.uri_to_rel.get(&snap.uri) {
                            rels.insert(rel.clone());
                        }
                        let targets = project_diag_targets.entry(proj_key).or_default();
                        for rel in &rels {
                            if rel.ends_with(".not") {
                                targets.extend(project.dependents_of_not(rel));
                            } else {
                                targets.extend(project.linkers_to_file(rel));
                            }
                        }
                        for rel in rels {
                            project.remove_module_entry(&rel, &snap.uri);
                        }
                        if published.remove(&snap.uri).is_some() {
                            all_updates.push((snap.uri.clone(), Vec::new(), None));
                        }
                    }
                }

                if !snap.exists && !open_docs.contains_key(&snap.uri) {
                    state.uri_primary_project.remove(&snap.uri);
                }
            } else {
                for (proj_key, project) in &state.projects {
                    if snap.canon_fs.starts_with(canonical_or_norm(&project.vroot)) {
                        projects_needing_data_refresh.insert(proj_key.clone());
                    }
                }
            }
        }

        // 3. Re-sync `ProjectContext` only for projects whose package graph or
        //    component entries changed.
        if !projects_needing_context_sync.is_empty() {
            let mut cache = ManifestCache::new();
            for proj_key in projects_needing_context_sync {
                let (changed, stale_uris) = {
                    let Some(project) = state.projects.get_mut(&proj_key) else {
                        continue;
                    };
                    project.sync_context(&open_docs, &mut cache)
                };
                all_updates.extend(state.clear_stale_diagnostics(stale_uris));
                if changed
                    && let Some(project) = state.projects.get(&proj_key)
                {
                    project_diag_targets
                        .entry(proj_key)
                        .or_default()
                        .extend(project.files.keys().cloned());
                }
            }
        }

        // 4. Refresh tracked data files for projects touched by non-source changes.
        for proj_key in projects_needing_data_refresh {
            if let Some(project) = state.projects.get_mut(&proj_key) {
                project.refresh_tracked_data();
            }
        }

        // 5. Collect diffed diagnostic updates for affected files.
        for (proj_key, targets) in project_diag_targets {
            let LspState {
                projects,
                published,
                ..
            } = &mut *state;
            if let Some(project) = projects.get(&proj_key) {
                all_updates.extend(project.collect_diagnostic_updates(
                    published,
                    targets,
                    None,
                    &open_versions,
                ));
            }
        }

        Some(all_updates)
    }
}

fn validate_inspect_selector(selector: &str) -> std::result::Result<(), String> {
    let Some((kind, needle)) = selector.split_once(':') else {
        return Err(format!(
            "invalid selector `{selector}`: expected `<id|tag|ctor|function|level>:<value>`"
        ));
    };
    if !matches!(kind, "id" | "tag" | "ctor" | "function" | "level") || needle.is_empty() {
        return Err(format!(
            "invalid selector `{selector}`: expected `<id|tag|ctor|function|level>:<value>`"
        ));
    }
    Ok(())
}

fn inspect_diagnostics_to_lsp(
    project: &ProjectLspState,
    rel: &str,
    source: &str,
    line_index: &LineIndex,
    diagnostics: &[InspectDiagnostic],
) -> Vec<Diagnostic> {
    let mut out = Vec::with_capacity(diagnostics.len());
    for diag in diagnostics {
        let severity = match diag.severity {
            CoreSeverity::Error => DiagnosticSeverity::ERROR,
            CoreSeverity::Warning => DiagnosticSeverity::WARNING,
        };
        let source_label = Some(diag.phase.lsp_source().to_owned());
        if diag.module == rel {
            out.push(Diagnostic {
                range: to_lsp_range(line_index, source, diag.span),
                severity: Some(severity),
                source: source_label,
                message: diag.message.clone(),
                ..Default::default()
            });
        } else {
            let related = project.files.get(&diag.module).and_then(|target_uri| {
                let target_src = project.session.get_file(&diag.module)?;
                let target_lines = project
                    .session
                    .line_index(&diag.module)
                    .unwrap_or_else(|| Arc::new(LineIndex::new(&target_src)));
                Some(vec![DiagnosticRelatedInformation {
                    location: Location {
                        uri: target_uri.clone(),
                        range: to_lsp_range(&target_lines, &target_src, diag.span),
                    },
                    message: diag.message.clone(),
                }])
            });
            out.push(Diagnostic {
                range: Range::default(),
                severity: Some(severity),
                source: source_label,
                message: format!("in `{}`: {}", diag.module, diag.message),
                related_information: related,
                ..Default::default()
            });
        }
    }
    out
}

fn extract_ast_document_parts(
    module: &notist_core::Module,
) -> Option<(&[notist_core::AttrExpr], &[notist_core::BlockPiece])> {
    module.declarations.iter().find_map(|decl| {
        if let notist_core::Decl::Function(func) = decl
            && func.name == notist_core::DOC_ENTRY
            && let Some(body) = &func.body
            && let notist_core::ExprKind::Document { attrs, body } = &body.kind
            && let notist_core::ExprKind::BlockLiteral(pieces) = &body.kind
        {
            Some((attrs.as_slice(), pieces.as_slice()))
        } else {
            None
        }
    })
}

fn decl_span(decl: &notist_core::Decl) -> Span {
    match decl {
        notist_core::Decl::Constant(c) => c.span,
        notist_core::Decl::Import(i) => i.span,
        notist_core::Decl::Struct(s) => s.span,
        notist_core::Decl::Function(f) => f.span,
        notist_core::Decl::Method(m) => m.span,
    }
}

fn merge_non_empty_span(a: Span, b: Span) -> Span {
    if a.is_empty() {
        b
    } else if b.is_empty() {
        a
    } else {
        a.merge(b)
    }
}

fn block_piece_span(piece: &notist_core::BlockPiece) -> Span {
    let (attrs, span, first_item_attrs) = match piece {
        notist_core::BlockPiece::Attr { attrs, span } => (attrs.as_slice(), *span, &[][..]),
        notist_core::BlockPiece::List {
            items, attrs, span, ..
        } => (
            attrs.as_slice(),
            *span,
            items.first().map_or(&[][..], |it| it.attrs.as_slice()),
        ),
        notist_core::BlockPiece::Paragraph { attrs, span, .. }
        | notist_core::BlockPiece::Heading { attrs, span, .. }
        | notist_core::BlockPiece::CodeBlock { attrs, span, .. }
        | notist_core::BlockPiece::Quote { attrs, span, .. }
        | notist_core::BlockPiece::Divider { attrs, span }
        | notist_core::BlockPiece::Table { attrs, span, .. }
        | notist_core::BlockPiece::Math { attrs, span, .. }
        | notist_core::BlockPiece::Expr { attrs, span, .. } => (attrs.as_slice(), *span, &[][..]),
    };
    attrs
        .iter()
        .chain(first_item_attrs.iter())
        .fold(span, |acc, attr| merge_non_empty_span(acc, attr.span))
}

/// Check whether `span` overlaps the 1-based inclusive line interval `[start_line, end_line]`.
fn span_overlaps_line_range(
    src: &str,
    lines: &LineIndex,
    span: Span,
    start_line: u32,
    end_line: u32,
) -> bool {
    let first_line = lines.position(src, span.start as usize).line + 1;
    let last_line = if span.end <= span.start {
        first_line
    } else {
        let mut end_offset = (span.end as usize).min(src.len());
        while end_offset > span.start as usize
            && matches!(src.as_bytes().get(end_offset - 1), Some(b'\n' | b'\r'))
        {
            end_offset -= 1;
        }
        let last_byte = if end_offset > span.start as usize {
            end_offset - 1
        } else {
            span.start as usize
        };
        lines.position(src, last_byte).line + 1
    };
    first_line <= end_line && last_line >= start_line
}

fn is_evaluated_content_node(val: &serde_json::Value) -> bool {
    val.as_object()
        .is_some_and(|m| m.contains_key("ctor") && m.contains_key("level"))
}

fn trim_evaluated_list(
    items: &mut Vec<serde_json::Value>,
    budget: &mut usize,
    truncated: &mut bool,
) {
    let mut kept = Vec::with_capacity(items.len());
    for mut item in items.drain(..) {
        if trim_evaluated_node(&mut item, budget, truncated) {
            kept.push(item);
        }
    }
    *items = kept;
}

fn trim_evaluated_node(
    val: &mut serde_json::Value,
    budget: &mut usize,
    truncated: &mut bool,
) -> bool {
    if !is_evaluated_content_node(val) {
        return true;
    }
    if *budget == 0 {
        *truncated = true;
        return false;
    }
    *budget -= 1;
    if let Some(obj) = val.as_object_mut() {
        if let Some(serde_json::Value::Array(children)) = obj.get_mut("children") {
            trim_evaluated_list(children, budget, truncated);
        }
        if let Some(heading) = obj.get_mut("heading")
            && !trim_evaluated_node(heading, budget, truncated)
        {
            obj.remove("heading");
        }
        if let Some(serde_json::Value::Array(headers)) = obj.get_mut("headers") {
            trim_evaluated_list(headers, budget, truncated);
        }
        if let Some(serde_json::Value::Array(rows)) = obj.get_mut("rows") {
            let mut kept_rows = Vec::with_capacity(rows.len());
            for mut row in rows.drain(..) {
                if *budget == 0 {
                    *truncated = true;
                    continue;
                }
                if let serde_json::Value::Array(ref mut cells) = row {
                    trim_evaluated_list(cells, budget, truncated);
                }
                kept_rows.push(row);
            }
            *rows = kept_rows;
        }
        if let Some(slot) = obj.get_mut("default_slot")
            && !trim_evaluated_custom_value(slot, budget, truncated)
        {
            obj.remove("default_slot");
        }
        if let Some(serde_json::Value::Object(props)) = obj.get_mut("props") {
            let mut dropped_keys = Vec::new();
            for (k, v) in props.iter_mut() {
                if !trim_evaluated_custom_value(v, budget, truncated) {
                    dropped_keys.push(k.clone());
                }
            }
            for k in dropped_keys {
                props.remove(&k);
            }
        }
    }
    true
}

fn trim_evaluated_custom_value(
    val: &mut serde_json::Value,
    budget: &mut usize,
    truncated: &mut bool,
) -> bool {
    if is_evaluated_content_node(val) {
        return trim_evaluated_node(val, budget, truncated);
    }
    if let serde_json::Value::Array(items) = val {
        let mut kept = Vec::with_capacity(items.len());
        for mut item in items.drain(..) {
            if trim_evaluated_custom_value(&mut item, budget, truncated) {
                kept.push(item);
            }
        }
        *items = kept;
    }
    true
}

fn is_span_object(map: &serde_json::Map<String, serde_json::Value>) -> bool {
    map.len() == 2
        && map.get("start").is_some_and(serde_json::Value::is_u64)
        && map.get("end").is_some_and(serde_json::Value::is_u64)
}

fn is_empty_attrs_object(map: &serde_json::Map<String, serde_json::Value>) -> bool {
    map.len() == 1
        && map
            .get("items")
            .and_then(serde_json::Value::as_array)
            .is_some_and(Vec::is_empty)
}

fn trim_ir_list(
    items: &mut Vec<serde_json::Value>,
    budget: &mut usize,
    truncated: &mut bool,
) {
    let mut kept = Vec::with_capacity(items.len());
    for mut item in items.drain(..) {
        match &mut item {
            serde_json::Value::Array(sub) => {
                if *budget == 0 {
                    *truncated = true;
                    continue;
                }
                if sub.first().is_some_and(serde_json::Value::is_string) {
                    // Key-value tuple entry (e.g. `DataDict`, `StructNamed`, `CustomNode.props`).
                    *budget -= 1;
                    for elem in sub.iter_mut().skip(1) {
                        trim_ir_required_child(elem, budget, truncated);
                    }
                } else {
                    trim_ir_list(sub, budget, truncated);
                }
                kept.push(item);
            }
            _ => {
                if trim_ir_node(&mut item, budget, truncated) {
                    kept.push(item);
                }
            }
        }
    }
    *items = kept;
}

fn trim_ir_required_child(
    val: &mut serde_json::Value,
    budget: &mut usize,
    truncated: &mut bool,
) {
    if !trim_ir_node(val, budget, truncated) {
        *val = serde_json::json!({ "$truncated": true });
    }
}

fn trim_ir_enum_inner(
    key: &str,
    inner: &mut serde_json::Value,
    budget: &mut usize,
    truncated: &mut bool,
) {
    match inner {
        serde_json::Value::Object(fields) => {
            trim_ir_struct_fields(fields, budget, truncated);
        }
        serde_json::Value::Array(elems) => {
            if matches!(
                key,
                "List"
                    | "DataDict"
                    | "ListLiteral"
                    | "InlineLiteral"
                    | "BlockLiteral"
                    | "Members"
            ) {
                trim_ir_list(elems, budget, truncated);
            } else {
                for elem in elems.iter_mut() {
                    if let serde_json::Value::Array(sub) = elem {
                        trim_ir_list(sub, budget, truncated);
                    } else {
                        trim_ir_required_child(elem, budget, truncated);
                    }
                }
            }
        }
        _ => {}
    }
}

fn trim_ir_struct_fields(
    map: &mut serde_json::Map<String, serde_json::Value>,
    budget: &mut usize,
    truncated: &mut bool,
) {
    for (k, v) in map.iter_mut() {
        if k == "span" || k.ends_with("_span") {
            continue;
        }
        if k == "kind"
            && let serde_json::Value::Object(kind_map) = v
            && kind_map.len() == 1
            && let Some((variant, inner)) = kind_map.iter_mut().next()
        {
            let variant_name = variant.clone();
            trim_ir_enum_inner(&variant_name, inner, budget, truncated);
            continue;
        }
        match v {
            serde_json::Value::Array(items) => trim_ir_list(items, budget, truncated),
            serde_json::Value::Object(_) => trim_ir_required_child(v, budget, truncated),
            _ => {}
        }
    }
}

fn trim_ir_node(
    val: &mut serde_json::Value,
    budget: &mut usize,
    truncated: &mut bool,
) -> bool {
    match val {
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::String(_) => true,
        serde_json::Value::Array(items) => {
            trim_ir_list(items, budget, truncated);
            true
        }
        serde_json::Value::Object(map) => {
            if map.is_empty() || is_span_object(map) || is_empty_attrs_object(map) {
                return true;
            }
            if *budget == 0 {
                *truncated = true;
                return false;
            }
            *budget -= 1;
            if map.len() == 1
                && let Some((key, inner)) = map.iter_mut().next()
            {
                let key_name = key.clone();
                trim_ir_enum_inner(&key_name, inner, budget, truncated);
            } else {
                trim_ir_struct_fields(map, budget, truncated);
            }
            true
        }
    }
}

fn collect_function_ids(val: &serde_json::Value, ids: &mut BTreeSet<usize>) {
    match val {
        serde_json::Value::Object(map) => {
            if map.len() == 1
                && let Some(id) = map.get("Function").and_then(serde_json::Value::as_u64)
            {
                ids.insert(id as usize);
                return;
            }
            for v in map.values() {
                collect_function_ids(v, ids);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_function_ids(item, ids);
            }
        }
        _ => {}
    }
}

/// Load any missing on-disk `.not` files imported by a transient `renderDocument`
/// payload into Layer 1 without mutating the target document itself (`L3`).
fn load_transient_disk_not_deps(
    project: &mut ProjectLspState,
    doc_rel: &str,
    transient_text: &str,
    open_docs: &HashMap<Url, OpenDocument>,
) {
    let parsed = notist_core::parse_document(transient_text);
    let pkg_ctx = project.session.package_context().clone();
    let mut queue: VecDeque<String> = VecDeque::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for decl in &parsed.program.root.declarations {
        if let notist_core::Decl::Import(imp) = decl
            && let Ok(target) = pkg_ctx.resolve_import(doc_rel, &imp.path)
            && seen.insert(target.clone())
        {
            queue.push_back(target);
        }
    }
    while let Some(target_rel) = queue.pop_front() {
        if project.session.has_file(&target_rel)
            || project.session.notist_module_source(&target_rel).is_some()
            || !is_safe_rel_path(&target_rel)
        {
            continue;
        }
        let Ok(rooted) = RootedDir::open(&project.vroot) else {
            continue;
        };
        let Ok(bytes) = rooted.read_bounded(&target_rel, MAX_READ_BYTES) else {
            continue;
        };
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let fs_path = canonical_or_norm(&project.vroot.join(&target_rel));
        let Ok(uri) = Url::from_file_path(&fs_path) else {
            continue;
        };
        let disk_arc: Arc<str> = Arc::from(text);
        project
            .disk_sources
            .insert(target_rel.clone(), Arc::clone(&disk_arc));
        project.uri_to_rel.insert(uri.clone(), target_rel.clone());
        project.files.insert(target_rel.clone(), uri.clone());
        project
            .fs_to_rels
            .entry(fs_path)
            .or_default()
            .insert(target_rel.clone());
        let effective = open_docs
            .get(&uri)
            .map(|d| Arc::clone(&d.source))
            .unwrap_or(disk_arc);
        project.session.set_file(&target_rel, effective);
        project.load_reachable_disk_deps(&target_rel, open_docs);
    }
}

async fn send_progress_report(
    client: &Client,
    token: &NumberOrString,
    message: String,
    percentage: u32,
) {
    client
        .send_notification::<Progress>(ProgressParams {
            token: token.clone(),
            value: ProgressParamsValue::WorkDone(WorkDoneProgress::Report(
                WorkDoneProgressReport {
                    cancellable: Some(false),
                    message: Some(message),
                    percentage: Some(percentage.min(100)),
                },
            )),
        })
        .await;
}

fn project_progress_label(key: &ProjectKey, canon_ws: &Path) -> String {
    let logical_root = key.logical_root();
    if let Ok(rel) = logical_root.strip_prefix(canon_ws) {
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let trimmed = rel_str.trim_matches('/');
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
        return "workspace".to_owned();
    }
    logical_root
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("workspace")
        .to_owned()
}

fn progress_pct_for_work(done: usize, total: usize) -> u32 {
    if total == 0 {
        return 90;
    }
    let scaled = (done.min(total) as u64 * 75) / (total as u64);
    15 + (scaled as u32)
}

/// Lane 2: background / watched-file multi-project workspace synchronization
/// & incremental diagnostic diff publication (`L1`, `L2`).
#[allow(clippy::too_many_arguments)]
async fn sync_vault_from_disk(
    client: &Client,
    state_lock: &Arc<tokio::sync::Mutex<LspState>>,
    documents_lock: &Arc<tokio::sync::Mutex<HashMap<Url, OpenDocument>>>,
    watched_sync: &Arc<WatchedSyncBarrier>,
    root: &Path,
    config_path: Option<&Path>,
    report_progress: bool,
    sync_guard: Option<WatchedSyncGuard>,
) {
    const MAX_UNTHROTTLED_PROJECT_REPORTS: usize = 50;
    const FILE_PROGRESS_MIN_CHUNK: usize = 16;

    let sync_ticket = sync_guard.as_ref().map(|g| g.ticket);
    let scan_gen = sync_ticket.unwrap_or_else(|| watched_sync.current_ticket());

    let token = NumberOrString::String("notist/vault-index".into());
    if report_progress {
        let _ = client
            .send_request::<WorkDoneProgressCreate>(WorkDoneProgressCreateParams {
                token: token.clone(),
            })
            .await;
        client
            .send_notification::<Progress>(ProgressParams {
                token: token.clone(),
                value: ProgressParamsValue::WorkDone(WorkDoneProgress::Begin(
                    WorkDoneProgressBegin {
                        title: "Indexing Notist workspace".into(),
                        cancellable: Some(false),
                        message: Some("Discovering files…".into()),
                        percentage: Some(0),
                    },
                )),
            })
            .await;
    }

    let root_owned = root.to_path_buf();
    let discovered: Vec<(PathBuf, Url, String)> = tokio::task::spawn_blocking(move || {
        let paths = discover_workspace_sources(&root_owned, &DiscoverOptions::default());
        let mut loaded = Vec::with_capacity(paths.len());
        for fs_path in paths {
            let canon = canonical_or_norm(&fs_path);
            let Ok(text) = std::fs::read_to_string(&canon) else {
                continue;
            };
            let Ok(uri) = Url::from_file_path(&canon) else {
                continue;
            };
            loaded.push((canon, uri, text));
        }
        loaded
    })
    .await
    .unwrap_or_default();

    let total = discovered.len();
    if report_progress && total > 0 {
        send_progress_report(
            client,
            &token,
            format!("Discovered {total} files; resolving projects…"),
            10,
        )
        .await;
    }

    let initial_open_docs = documents_lock.lock().await.clone();
    let canon_ws = canonical_or_norm(root);
    let config_owned = config_path.map(Path::to_path_buf);

    // Group discovered disk files by their owning `ProjectKey` (`L1`) off the
    // async executor and without holding `state_lock`.
    let (mut grouped_disk, mut manifest_cache) = tokio::task::spawn_blocking({
        let canon_ws = canon_ws.clone();
        move || {
            let mut manifest_cache = ManifestCache::new();
            let mut grouped_disk: BTreeMap<ProjectKey, Vec<(PathBuf, Url, Arc<str>)>> =
                BTreeMap::new();
            for (fs_path, uri, text) in discovered {
                let key = match ProjectContext::resolve_key_for_path(
                    &fs_path,
                    config_owned.as_deref(),
                    &mut manifest_cache,
                ) {
                    Ok(ProjectKey::Manifest(m)) => ProjectKey::Manifest(m),
                    Ok(ProjectKey::Standalone(_)) => ProjectKey::Standalone(canon_ws.clone()),
                    Err(_) => ProjectKey::Standalone(canon_ws.clone()),
                };
                grouped_disk
                    .entry(key)
                    .or_default()
                    .push((fs_path, uri, Arc::from(text)));
            }
            (grouped_disk, manifest_cache)
        }
    })
    .await
    .unwrap_or_default();

    let all_keys: Vec<ProjectKey> = {
        let mut state = state_lock.lock().await;
        state.workspace_root = Some(root.to_path_buf());
        for (key, files) in &grouped_disk {
            for (_, uri, _) in files {
                state.uri_primary_project.insert(uri.clone(), key.clone());
            }
        }
        let mut keys: BTreeSet<ProjectKey> = grouped_disk.keys().cloned().collect();
        keys.extend(state.projects.keys().cloned());
        for uri in initial_open_docs.keys() {
            let key = state.resolve_project_key_for_uri(uri, &mut manifest_cache);
            state.uri_primary_project.insert(uri.clone(), key.clone());
            keys.insert(key);
        }
        keys.into_iter().collect()
    };

    let project_count = all_keys.len();
    let project_weights: Vec<usize> = all_keys
        .iter()
        .map(|k| grouped_disk.get(k).map_or(0, Vec::len).max(1))
        .collect();
    let total_weight: usize = project_weights.iter().sum::<usize>().max(1);
    let project_report_stride = project_count.div_ceil(MAX_UNTHROTTLED_PROJECT_REPORTS).max(1);
    let file_chunk_size = total.div_ceil(25).max(FILE_PROGRESS_MIN_CHUNK);
    let mut completed_weight: usize = 0;
    let mut last_pct: u32 = 10;
    let mut updates: Vec<(Url, Vec<Diagnostic>, Option<i32>)> = Vec::new();

    for (proj_idx, key) in all_keys.into_iter().enumerate() {
        let idx = proj_idx + 1;
        let weight = project_weights[proj_idx];
        let project_label = project_progress_label(&key, &canon_ws);

        if report_progress && total > 0 {
            let should_report = project_count <= MAX_UNTHROTTLED_PROJECT_REPORTS
                || idx == 1
                || idx == project_count
                || proj_idx % project_report_stride == 0;
            let pct = progress_pct_for_work(completed_weight, total_weight)
                .max(last_pct)
                .min(90);
            if should_report || pct >= last_pct + 2 {
                last_pct = pct;
                send_progress_report(
                    client,
                    &token,
                    format!("Analyzing {project_label} ({idx}/{project_count})…"),
                    pct,
                )
                .await;
            }
        }

        let disk_list = grouped_disk.remove(&key).unwrap_or_default();
        let open_docs = documents_lock.lock().await.clone();
        let open_versions: HashMap<Url, i32> = open_docs
            .iter()
            .map(|(u, d)| (u.clone(), d.version))
            .collect();

        let deferred_rels_for_chunks: Option<Vec<String>> = {
            let mut state = state_lock.lock().await;
            let superseded_by_full_sync =
                sync_ticket.is_none() && state.full_sync_gen > scan_gen;
            let (stale_from_ctx, all_rels_for_proj) = {
                let LspState {
                    projects,
                    uri_primary_project,
                    watched_file_gen,
                    ..
                } = &mut *state;
                let project = projects
                    .entry(key.clone())
                    .or_insert_with(|| ProjectLspState::new(key.clone()));

                if superseded_by_full_sync {
                    (Vec::new(), project.files.keys().cloned().collect())
                } else {
                    // 1. Sync `ProjectContext` FIRST (loads `dep_modules` under canonical
                    //    package keys while preserving active Layer 2 open overlays!).
                    let (_, stale_ctx_uris) = project.sync_context(&open_docs, &mut manifest_cache);

                    let dep_fs_set: BTreeSet<PathBuf> = project
                        .context
                        .as_ref()
                        .map(|c| c.dep_fs_to_module_key().into_keys().collect())
                        .unwrap_or_default();

                    let mut live_rels: BTreeSet<String> = BTreeSet::new();
                    let mut entries: Vec<(String, Arc<str>)> = Vec::new();

                    // Preserve canonical dependency module keys (always Layer 2 > Layer 1).
                    if let Some(env) = project.package_env().cloned() {
                        for dep_mod in &env.dep_modules {
                            live_rels.insert(dep_mod.module_key.clone());
                            let effective = project
                                .files
                                .get(&dep_mod.module_key)
                                .and_then(|u| open_docs.get(u))
                                .map(|d| Arc::clone(&d.source))
                                .unwrap_or_else(|| Arc::clone(&dep_mod.source));
                            entries.push((dep_mod.module_key.clone(), effective));
                        }
                    }

                    // 2. Apply open editor overlays belonging to this project (Layer 2).
                    for (uri, doc) in &open_docs {
                        if uri_primary_project.get(uri) != Some(&key) {
                            continue;
                        }
                        let fs_path = uri.to_file_path().ok();
                        if let Some(rel) = project.register_uri(uri, fs_path.as_deref())
                            && live_rels.insert(rel.clone())
                        {
                            entries.push((rel, Arc::clone(&doc.source)));
                        }
                    }

                    // 3. Apply discovered disk files owned by this project (Layer 1, skipping
                    //    open overlays, embedded dependency modules, and any file already
                    //    updated by a newer watched-file sync!).
                    for (fs_path, uri, text) in disk_list {
                        if dep_fs_set.contains(&fs_path) {
                            continue;
                        }
                        let rel = path_to_rel_under_vroot(&project.vroot, &fs_path);
                        if rel.is_empty() {
                            continue;
                        }
                        if watched_file_gen.get(&fs_path).copied().unwrap_or(0) > scan_gen {
                            if let Some(existing) = project.disk_sources.get(&rel)
                                && !open_docs.contains_key(&uri)
                                && live_rels.insert(rel.clone())
                            {
                                entries.push((rel, Arc::clone(existing)));
                            }
                            continue;
                        }
                        project.disk_sources.insert(rel.clone(), Arc::clone(&text));
                        project.uri_to_rel.insert(uri.clone(), rel.clone());
                        project.files.insert(rel.clone(), uri.clone());
                        project
                            .fs_to_rels
                            .entry(fs_path)
                            .or_default()
                            .insert(rel.clone());
                        if open_docs.contains_key(&uri) {
                            continue;
                        }
                        if live_rels.insert(rel.clone()) {
                            entries.push((rel, text));
                        }
                    }

                    // 4. Remove stale files deleted from disk and collect URIs to clear diagnostics,
                    //    preserving files created by a newer watched-file sync.
                    let mut stale_uris = stale_ctx_uris;
                    let mut stale_rels: Vec<(String, Url)> = Vec::new();
                    for (rel, uri) in &project.files {
                        if live_rels.contains(rel) {
                            continue;
                        }
                        let newer_watched = uri
                            .to_file_path()
                            .ok()
                            .map(|p| canonical_or_norm(&p))
                            .is_some_and(|canon| {
                                watched_file_gen.get(&canon).copied().unwrap_or(0) > scan_gen
                            });
                        if newer_watched {
                            if let Some(existing) = project.disk_sources.get(rel)
                                && live_rels.insert(rel.clone())
                            {
                                entries.push((rel.clone(), Arc::clone(existing)));
                            }
                            continue;
                        }
                        stale_rels.push((rel.clone(), uri.clone()));
                    }
                    for (rel, uri) in stale_rels {
                        project.remove_module_entry(&rel, &uri);
                        stale_uris.push(uri);
                    }

                    project.session.sync_source_files(
                        entries.iter().map(|(p, s)| (p.as_str(), Arc::clone(s))),
                    );
                    // Re-assert Layer 2 overlays across all mapped files in this project.
                    let mapped_rels: Vec<String> = project.files.keys().cloned().collect();
                    for rel in mapped_rels {
                        project.apply_effective_source(&rel, &open_docs);
                    }
                    project.refresh_tracked_data();
                    project.session.evict(64);
                    (stale_uris, live_rels.into_iter().collect::<Vec<_>>())
                }
            };

            updates.extend(state.clear_stale_diagnostics(stale_from_ctx));
            if report_progress && total > 0 && all_rels_for_proj.len() > file_chunk_size {
                Some(all_rels_for_proj)
            } else {
                let LspState {
                    projects,
                    published,
                    ..
                } = &mut *state;
                if let Some(project) = projects.get(&key) {
                    updates.extend(project.collect_diagnostic_updates(
                        published,
                        all_rels_for_proj,
                        None,
                        &open_versions,
                    ));
                }
                None
            }
        };

        if let Some(all_rels_for_proj) = deferred_rels_for_chunks {
            let rel_total = all_rels_for_proj.len();
            let mut processed_rels = 0usize;
            for chunk in all_rels_for_proj.chunks(file_chunk_size) {
                let fresh_versions: HashMap<Url, i32> = documents_lock
                    .lock()
                    .await
                    .iter()
                    .map(|(u, d)| (u.clone(), d.version))
                    .collect();
                {
                    let mut state = state_lock.lock().await;
                    let LspState {
                        projects,
                        published,
                        ..
                    } = &mut *state;
                    if let Some(project) = projects.get(&key) {
                        updates.extend(project.collect_file_diagnostic_updates(
                            published,
                            chunk.iter().cloned(),
                            None,
                            &fresh_versions,
                        ));
                    }
                }

                processed_rels += chunk.len();
                if processed_rels < rel_total {
                    let partial_weight =
                        completed_weight + (weight * processed_rels) / rel_total.max(1);
                    let pct = progress_pct_for_work(partial_weight, total_weight)
                        .max(last_pct)
                        .min(90);
                    if pct > last_pct {
                        last_pct = pct;
                        send_progress_report(
                            client,
                            &token,
                            format!(
                                "Analyzing {project_label} ({idx}/{project_count}, {processed_rels}/{rel_total} files)…"
                            ),
                            pct,
                        )
                        .await;
                    }
                }
            }

            let fresh_versions: HashMap<Url, i32> = documents_lock
                .lock()
                .await
                .iter()
                .map(|(u, d)| (u.clone(), d.version))
                .collect();
            let mut state = state_lock.lock().await;
            let LspState {
                projects,
                published,
                ..
            } = &mut *state;
            if let Some(project) = projects.get(&key) {
                updates.extend(
                    project.collect_manifest_diagnostic_updates(published, &fresh_versions),
                );
            }
        }

        completed_weight += weight;
    }

    if let Some(ticket) = sync_ticket {
        let mut state = state_lock.lock().await;
        state.full_sync_gen = state.full_sync_gen.max(ticket);
    }
    // All project state updates are committed; unblock waiting preview requests
    // before flushing diagnostic notifications.
    drop(sync_guard);

    if report_progress && total > 0 {
        send_progress_report(client, &token, "Publishing diagnostics…".into(), 95).await;
    }

    for (uri, diagnostics, version) in updates {
        client
            .publish_diagnostics(uri, diagnostics, version)
            .await;
    }

    if report_progress {
        client
            .send_notification::<Progress>(ProgressParams {
                token,
                value: ProgressParamsValue::WorkDone(WorkDoneProgress::End(WorkDoneProgressEnd {
                    message: Some(format!("Indexed {total} files")),
                })),
            })
            .await;
    }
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

fn compute_package_asset_hash(rel: &str, files: &dyn FileTree) -> Option<String> {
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

struct EvaluatedDocCore {
    response_version: Option<i32>,
    project_key: ProjectKey,
    rel: String,
    vroot: PathBuf,
    vroot_prefix: Option<String>,
    package_env: Option<Arc<ResolvedPackageEnv>>,
    evaluated: EvaluatedDocument,
    source_text: Option<Arc<str>>,
    line_index: Option<Arc<LineIndex>>,
    utf16_map: Option<Arc<Utf16OffsetMap>>,
}

struct BuiltRenderManifest {
    manifest: RenderManifest,
    tags: BTreeMap<(String, String), String>,
    verified_pkg_mounts: BTreeMap<ResourcePath, String>,
    workspace_files: Vec<String>,
    wikilink_hrefs_map: HashMap<String, String>,
}

struct PlannedPreviewAssets {
    tags: BTreeMap<(String, String), String>,
    components: Vec<RequiredComponent>,
    verified_pkg_mounts: BTreeMap<ResourcePath, String>,
    authorized_assets: HashMap<String, AuthorizedPackageAsset>,
    missing_assets: Vec<String>,
}

/// Reuse Wave 1's [`PublishPlan`] to compute the exact authorized set of package
/// assets (used component closures + verified referenced `ResourceRoot::Package`
/// assets) and align missing-JS component fallback with HTML/SSG (`L4`).
fn plan_preview_assets(
    custom_nodes: BTreeSet<(String, String)>,
    resource_paths: &[ResourcePath],
    vroot: &Path,
    vroot_prefix: Option<&str>,
    package_env: Option<&ResolvedPackageEnv>,
) -> PlannedPreviewAssets {
    let mut publish_plan = PublishPlan::new();
    let mut tags: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut components: Vec<RequiredComponent> = Vec::with_capacity(custom_nodes.len());
    let mut authorized_assets: HashMap<String, AuthorizedPackageAsset> = HashMap::new();
    let mut missing_assets: Vec<String> = Vec::new();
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

    PlannedPreviewAssets {
        tags,
        components,
        verified_pkg_mounts,
        authorized_assets,
        missing_assets,
    }
}

fn collect_block_wikilink_targets(block: &Block, out: &mut Vec<String>) {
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

fn path_to_rel_under_vroot(vroot: &Path, path: &Path) -> String {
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

/// Compute the POSIX relative prefix from the LSP `workspace_root` to a
/// project's logical root `vroot` (e.g. `"book"` when LSP opened `/repo`
/// and the document belongs to member `/repo/book`).
///
/// Returns `None` when `workspace_root` is unset, equals `vroot` (single-package
/// or standalone root), or `vroot` is outside `workspace_root`.
fn vroot_prefix_under_workspace(workspace_root: Option<&Path>, vroot: &Path) -> Option<String> {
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
/// LSP `workspace_root`.
fn prefix_workspace_rel(vroot_prefix: Option<&str>, vroot_rel: &str) -> String {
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

fn path_within_root(root: &Path, path: &Path) -> bool {
    if path.starts_with(root) {
        return true;
    }
    if let (Ok(canon_root), Ok(canon_path)) =
        (std::fs::canonicalize(root), std::fs::canonicalize(path))
    {
        return canon_path.starts_with(&canon_root);
    }
    false
}

fn compute_editor_decor(path: &str, text: &str) -> EditorDocument<Utf16Range> {
    if path.ends_with(".not") {
        return EditorDocument::default();
    }
    let byte_doc = notist_core::parse_markdown_editor_decor(text);
    let utf16_map = Utf16OffsetMap::new(text);
    byte_doc.to_utf16(&utf16_map)
}

fn is_safe_rel_path(rel: &str) -> bool {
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

struct LspSourceMap {
    source: Arc<str>,
    line_index: Arc<LineIndex>,
    utf16_map: Arc<Utf16OffsetMap>,
}

impl LspSourceMap {
    fn write_attrs(&self, span: Span, out: &mut String) {
        if span.is_empty() {
            return;
        }
        let start_line = self
            .line_index
            .position(&self.source, span.start as usize)
            .line;
        let end_byte = span.end.saturating_sub(1).max(span.start) as usize;
        let end_line = self.line_index.position(&self.source, end_byte).line;
        let utf16_start = self.utf16_map.byte_to_utf16(span.start);
        let utf16_end = self.utf16_map.byte_to_utf16(span.end);
        let _ = write!(
            out,
            " data-notist-line=\"{start_line}\" data-notist-line-end=\"{end_line}\" data-notist-start=\"{utf16_start}\" data-notist-end=\"{utf16_end}\""
        );
    }
}

struct LspRenderHooks {
    annotations: notist_html::Annotations,
    doc_path: String,
    vroot_prefix: Option<String>,
    workspace_files: Vec<String>,
    wikilink_hrefs: HashMap<String, String>,
    tags: BTreeMap<(String, String), String>,
    verified_pkg_mounts: BTreeMap<ResourcePath, String>,
    asset_base_url: Option<String>,
    math_mode: MathRenderMode,
    heading_ids: Vec<String>,
    heading_cursor: usize,
    source_map: Option<LspSourceMap>,
}

impl RenderHooks for LspRenderHooks {
    fn annotations(&self) -> Option<&notist_html::Annotations> {
        Some(&self.annotations)
    }
    fn next_heading_id(&mut self) -> Option<&str> {
        let id = self.heading_ids.get(self.heading_cursor).map(String::as_str);
        self.heading_cursor += 1;
        id
    }

    fn web_component_tag(&self, custom: &CustomNode) -> Option<&str> {
        self.tags
            .get(&(custom.module.to_string(), custom.name.to_string()))
            .map(String::as_str)
    }

    fn resolve_path(&mut self, path: &ResourcePath) -> Option<String> {
        let base = self.asset_base_url.as_deref()?;
        match path.root() {
            ResourceRoot::Workspace => {
                if path.is_root() {
                    return match self.vroot_prefix.as_deref() {
                        Some(prefix) if !prefix.is_empty() => {
                            Some(format!("{}/", join_asset_base_url(base, prefix)))
                        }
                        _ => Some(format!("{}/", base.trim_end_matches('/'))),
                    };
                }
                let ws_rel = prefix_workspace_rel(self.vroot_prefix.as_deref(), path.rel());
                Some(join_asset_base_url(base, &ws_rel))
            }
            ResourceRoot::Package(_) => {
                if path.is_root() {
                    return None;
                }
                // Only emit URLs for verified, `PublishPlan`-authorized package assets (`L4`).
                let mount_rel = self.verified_pkg_mounts.get(path)?;
                Some(join_asset_base_url(base, mount_rel))
            }
        }
    }

    fn is_safe_resolved_url(&self, url: &str) -> bool {
        if is_safe_url(url) {
            return true;
        }
        if let Some(base) = self.asset_base_url.as_deref() {
            let trimmed = base.trim_end_matches('/');
            return url == trimmed
                || url
                    .strip_prefix(trimmed)
                    .is_some_and(|rest| rest.starts_with('/'));
        }
        false
    }

    fn write_block_span_attrs(&self, span: Span, out: &mut String) {
        if let Some(map) = &self.source_map {
            map.write_attrs(span, out);
        }
    }

    fn render_link(
        &mut self,
        target: &str,
        label: &Inline,
        attrs: &notist_html::HtmlAttrBuilder,
        out: &mut String,
    ) where
        Self: Sized,
    {
        if is_safe_url(target) {
            let _ = write!(
                out,
                "<a href=\"{0}\" data-notist-href=\"{0}\"",
                escape_attribute(target)
            );
            let mut attrs = attrs.clone();
            attrs.push_class("notist-link");
            attrs.write_to(out);
            out.push('>');
            render_inline_to(label, self, out);
            out.push_str("</a>");
        } else {
            render_inline_to(label, self, out);
        }
    }

    fn render_wikilink(
        &mut self,
        target: &str,
        label: &Inline,
        attrs: &notist_html::HtmlAttrBuilder,
        out: &mut String,
    ) where
        Self: Sized,
    {
        let resolved = self.wikilink_hrefs.get(target).cloned().or_else(|| {
            match resolve_wikilink_target(&self.doc_path, target, &self.workspace_files) {
                WikiLinkResolution::Resolved {
                    target: resolved_rel,
                    anchor,
                } => {
                    let mut href = if resolved_rel == self.doc_path && anchor.is_some() {
                        String::new()
                    } else {
                        relative_posix_path(&self.doc_path, &resolved_rel)
                    };
                    if let Some(a) = anchor {
                        href.push('#');
                        href.push_str(&heading_slug(&a));
                    }
                    Some(href)
                }
                _ => None,
            }
        });
        let effective = resolved.as_deref().unwrap_or(target);
        self.render_link(effective, label, attrs, out);
    }

    fn render_link_path(
        &mut self,
        target: &ResourcePath,
        label: &Inline,
        attrs: &notist_html::HtmlAttrBuilder,
        out: &mut String,
    ) where
        Self: Sized,
    {
        if let Some(url) = self
            .resolve_path(target)
            .filter(|u| self.is_safe_resolved_url(u))
        {
            let _ = write!(
                out,
                "<a href=\"{0}\" data-notist-href=\"{0}\"",
                escape_attribute(&url)
            );
            let mut attrs = attrs.clone();
            attrs.push_class("notist-link");
            attrs.write_to(out);
            out.push('>');
            render_inline_to(label, self, out);
            out.push_str("</a>");
        } else {
            render_inline_to(label, self, out);
        }
    }

    fn render_image(
        &mut self,
        target: &str,
        alt: &str,
        attrs: &notist_html::HtmlAttrBuilder,
        out: &mut String,
    ) {
        if !is_safe_url(target) {
            return;
        }
        let local_rel = if is_external_url(target) {
            None
        } else {
            let vroot_rel = resolve_relative_asset(&self.doc_path, target);
            Some(prefix_workspace_rel(
                self.vroot_prefix.as_deref(),
                &vroot_rel,
            ))
        };
        let resolved_src = match (&local_rel, &self.asset_base_url) {
            (Some(rel), Some(base)) => join_asset_base_url(base, rel),
            _ => target.to_owned(),
        };
        if notist_html::is_video_url(target) {
            let _ = write!(
                out,
                "<video controls preload=\"metadata\" playsinline src=\"{}\" data-notist-src=\"{}\"",
                escape_attribute(&resolved_src),
                escape_attribute(target)
            );
            if let Some(rel) = &local_rel {
                let _ = write!(out, " data-notist-asset=\"{}\"", escape_attribute(rel));
            }
            if !alt.is_empty() && !attrs.has_attr("aria-label") {
                let _ = write!(out, " aria-label=\"{}\"", escape_attribute(alt));
            }
            attrs.write_to(out);
            out.push_str("></video>");
            return;
        }
        if notist_html::is_audio_url(target) {
            let _ = write!(
                out,
                "<audio controls preload=\"metadata\" src=\"{}\" data-notist-src=\"{}\"",
                escape_attribute(&resolved_src),
                escape_attribute(target)
            );
            if let Some(rel) = &local_rel {
                let _ = write!(out, " data-notist-asset=\"{}\"", escape_attribute(rel));
            }
            if !alt.is_empty() && !attrs.has_attr("aria-label") {
                let _ = write!(out, " aria-label=\"{}\"", escape_attribute(alt));
            }
            attrs.write_to(out);
            out.push_str("></audio>");
            return;
        }
        let _ = write!(
            out,
            "<img src=\"{}\" alt=\"{}\" data-notist-src=\"{}\"",
            escape_attribute(&resolved_src),
            escape_attribute(alt),
            escape_attribute(target)
        );
        if let Some(rel) = &local_rel {
            let _ = write!(out, " data-notist-asset=\"{}\"", escape_attribute(rel));
        }
        out.push_str(" loading=\"lazy\" decoding=\"async\"");
        attrs.write_to(out);
        out.push('>');
    }

    fn render_math(
        &mut self,
        expr: &str,
        is_block: bool,
        attrs: &notist_html::HtmlAttrBuilder,
        out: &mut String,
    ) {
        self.render_math_inner(expr, is_block, attrs, Span::DUMMY, out);
    }

    fn render_block_math(
        &mut self,
        expr: &str,
        attrs: &notist_html::HtmlAttrBuilder,
        span: Span,
        out: &mut String,
    ) {
        self.render_math_inner(expr, true, attrs, span, out);
    }
}

impl LspRenderHooks {
    fn render_math_inner(
        &mut self,
        expr: &str,
        is_block: bool,
        attrs: &notist_html::HtmlAttrBuilder,
        span: Span,
        out: &mut String,
    ) {
        match self.math_mode {
            MathRenderMode::Raw => {
                let tag = if is_block { "div" } else { "span" };
                let _ = write!(out, "<{tag}");
                let mut attrs = attrs.clone();
                attrs.push_class("notist-math");
                attrs.data("math-block", if is_block { "true" } else { "false" });
                attrs.write_to(out);
                if is_block {
                    self.write_block_span_attrs(span, out);
                }
                out.push('>');
                out.push_str(&escape_text(expr));
                let _ = write!(out, "</{tag}>");
            }
            MathRenderMode::Html => {
                if is_block && self.source_map.is_some() && !span.is_empty() {
                    out.push_str("<div");
                    let mut attrs = attrs.clone();
                    attrs.push_class("notist-math");
                    attrs.write_to(out);
                    self.write_block_span_attrs(span, out);
                    out.push('>');
                    out.push_str(&escape_text(expr));
                    out.push_str("</div>");
                } else {
                    DefaultRenderHooks.render_math(expr, is_block, attrs, out);
                }
            }
        }
    }
}

fn normalize_rel(path: &str) -> String {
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

fn is_external_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("data:")
        || lower.contains("://")
}

fn resolve_relative_asset(doc_path: &str, rel_target: &str) -> String {
    let clean_target = rel_target.split(['?', '#']).next().unwrap_or(rel_target);
    if let Some(stripped) = clean_target.strip_prefix('/') {
        return normalize_rel(stripped);
    }
    let norm_doc = normalize_rel(doc_path);
    let base_dir = norm_doc.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    if base_dir.is_empty() {
        normalize_rel(clean_target)
    } else {
        normalize_rel(&format!("{base_dir}/{clean_target}"))
    }
}

/// Unified URL joining and segment percent-encoding across BOTH `Path` and
/// legacy image/link branches (`D4.5`).
fn join_asset_base_url(base: &str, rel_path: &str) -> String {
    let encoded = encode_url_path(rel_path);
    let trimmed = base.trim_end_matches('/');
    format!("{trimmed}/{encoded}")
}

/// Validate `assetBaseUrl` once at request entry against an explicit safe
/// scheme allowlist (`D4.5`), rejecting `javascript:`, `data:`, `vbscript:`,
/// `file:`, arbitrary unknown schemes, control chars, and whitespace.
fn validate_asset_base_url_opt(
    base: Option<String>,
) -> std::result::Result<Option<String>, String> {
    match base {
        None => Ok(None),
        Some(raw) => {
            if is_safe_asset_base_url(&raw) {
                Ok(Some(raw))
            } else {
                Err(format!(
                    "unsafe or unsupported assetBaseUrl `{raw}` (allowed schemes: http, https, celestite-file, celestite, vscode-webview-resource, vscode-resource, tauri, asset, notist-asset, or root-relative `/...`)"
                ))
            }
        }
    }
}

fn is_safe_asset_base_url(base: &str) -> bool {
    if base.is_empty()
        || base.chars().any(|c| c.is_control() || c.is_whitespace())
        || base.contains(['?', '#'])
    {
        return false;
    }
    // Root-relative path (`/assets` or `/`), rejecting protocol-relative `//...`
    // and parent traversals `..`.
    if let Some(rest) = base.strip_prefix('/') {
        if rest.starts_with('/') {
            return false;
        }
        return !rest.split('/').any(|seg| seg == ".." || seg.contains(':'));
    }
    let Some((scheme, rest)) = base.split_once("://") else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    const ALLOWED_SCHEMES: &[&str] = &[
        "http",
        "https",
        "celestite-file",
        "celestite",
        "vscode-webview-resource",
        "vscode-resource",
        "tauri",
        "asset",
        "notist-asset",
    ];
    let lower = scheme.to_ascii_lowercase();
    ALLOWED_SCHEMES.contains(&lower.as_str())
}

fn mime_type_for_path(rel: &str) -> &'static str {
    if let Some(mime) = notist_html::video_mime_type(rel)
        .or_else(|| notist_html::audio_mime_type(rel))
    {
        return mime;
    }
    let ext = Path::new(rel)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("pdf") => "application/pdf",
        Some("txt" | "not") => "text/plain; charset=utf-8",
        Some(ext) if is_document_extension(ext) => "text/plain; charset=utf-8",
        Some("html" | "htm") => "text/html; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Zero-dependency RFC 4648 standard Base64 encoder for `notist/readPackageAsset`.
fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let n = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn collect_workspace_asset_paths(vroot: &Path) -> Vec<String> {
    if !vroot.is_dir() {
        return Vec::new();
    }
    const MAX_FILES: usize = 4096;
    let mut out = Vec::new();
    let mut stack = vec![vroot.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with('.')
                || matches!(name, "target" | "node_modules" | "public" | "notist-output")
            {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                // Skip nested Notist packages (they have their own logical root).
                if path.join("Notist.toml").is_file() {
                    continue;
                }
                stack.push(path);
            } else if ft.is_file() {
                let rel = path_to_rel_under_vroot(vroot, &path);
                if !rel.is_empty() {
                    out.push(rel);
                    if out.len() >= MAX_FILES {
                        return out;
                    }
                }
            }
        }
    }
    out
}

fn apply_content_changes(source: &mut String, changes: Vec<TextDocumentContentChangeEvent>) {
    for change in changes {
        match change.range {
            None => *source = change.text,
            Some(range) => {
                let start = utf16_position_to_byte(source, range.start);
                let end = utf16_position_to_byte(source, range.end).max(start);
                source.replace_range(start..end, &change.text);
            }
        }
    }
}

fn utf16_position_to_byte(src: &str, pos: Position) -> usize {
    let mut line_start = 0usize;
    let mut cur_line = 0u32;
    let bytes = src.as_bytes();
    while cur_line < pos.line {
        match bytes[line_start..].iter().position(|&b| b == b'\n') {
            Some(rel_nl) => {
                line_start += rel_nl + 1;
                cur_line += 1;
            }
            None => return src.len(),
        }
    }
    let mut line_end = match bytes[line_start..].iter().position(|&b| b == b'\n') {
        Some(rel_nl) => line_start + rel_nl,
        None => src.len(),
    };
    if line_end > line_start && bytes[line_end - 1] == b'\r' {
        line_end -= 1;
    }
    let mut col = 0u32;
    for (i, ch) in src[line_start..line_end].char_indices() {
        if col >= pos.character {
            return line_start + i;
        }
        col += ch.len_utf16() as u32;
    }
    line_end
}

fn from_lsp_position(position: Position) -> Utf16Position {
    Utf16Position::new(position.line, position.character)
}

fn to_lsp_position(position: Utf16Position) -> Position {
    Position::new(position.line, position.character)
}

fn to_lsp_range(lines: &LineIndex, source: &str, span: Span) -> Range {
    let (start, end) = lines.range(source, span);
    Range::new(to_lsp_position(start), to_lsp_position(end))
}

fn semantic_tokens_legend() -> SemanticTokensLegend {
    SemanticTokensLegend {
        token_types: vec![
            SemanticTokenType::KEYWORD,
            SemanticTokenType::TYPE,
            SemanticTokenType::FUNCTION,
            SemanticTokenType::METHOD,
            SemanticTokenType::NAMESPACE,
            SemanticTokenType::PARAMETER,
            SemanticTokenType::VARIABLE,
            SemanticTokenType::STRING,
            SemanticTokenType::NUMBER,
            SemanticTokenType::COMMENT,
            SemanticTokenType::OPERATOR,
            SemanticTokenType::new("path"),
        ],
        token_modifiers: vec![
            SemanticTokenModifier::DECLARATION,
            SemanticTokenModifier::DEFAULT_LIBRARY,
        ],
    }
}

fn encode_semantic_tokens(
    source: &str,
    lines: &LineIndex,
    tokens: &[notist::SemanticToken],
) -> Vec<LspSemanticToken> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut prev_line = 0u32;
    let mut prev_start = 0u32;

    for tok in tokens {
        let start = (tok.span.start as usize).min(source.len());
        let end = (tok.span.end as usize).min(source.len());
        if end <= start || !source.is_char_boundary(start) || !source.is_char_boundary(end) {
            continue;
        }
        // LSP semantic tokens cannot span multiple lines: split on `\n`.
        let mut seg_start = start;
        while seg_start < end {
            let nl = source[seg_start..end]
                .find('\n')
                .map(|rel| seg_start + rel)
                .unwrap_or(end);
            let mut seg_end = nl;
            if seg_end > seg_start && source.as_bytes()[seg_end - 1] == b'\r' {
                seg_end -= 1;
            }
            if seg_end > seg_start {
                let start_pos = lines.position(source, seg_start);
                let end_pos = lines.position(source, seg_end);
                let length = end_pos.character.saturating_sub(start_pos.character);
                if length > 0 {
                    let delta_line = start_pos.line.saturating_sub(prev_line);
                    let delta_start = if delta_line == 0 {
                        start_pos.character.saturating_sub(prev_start)
                    } else {
                        start_pos.character
                    };
                    out.push(LspSemanticToken {
                        delta_line,
                        delta_start,
                        length,
                        token_type: tok.kind as u32,
                        token_modifiers_bitset: tok.modifiers,
                    });
                    prev_line = start_pos.line;
                    prev_start = start_pos.character;
                }
            }
            seg_start = if nl < end { nl + 1 } else { end };
        }
    }
    out
}

fn to_lsp_symbol(sym: &NotcSymbol, source: &str, lines: &LineIndex) -> DocumentSymbol {
    #[allow(deprecated)]
    DocumentSymbol {
        name: sym.name.clone(),
        detail: sym.detail.clone(),
        kind: match sym.kind {
            NotcSymbolKind::Constant => SymbolKind::CONSTANT,
            NotcSymbolKind::Function => SymbolKind::FUNCTION,
            NotcSymbolKind::Method => SymbolKind::METHOD,
            NotcSymbolKind::Struct => SymbolKind::STRUCT,
            NotcSymbolKind::Heading => SymbolKind::STRING,
        },
        tags: None,
        deprecated: None,
        range: to_lsp_range(lines, source, sym.span),
        selection_range: to_lsp_range(lines, source, sym.selection_span),
        children: if sym.children.is_empty() {
            None
        } else {
            Some(
                sym.children
                    .iter()
                    .map(|child| to_lsp_symbol(child, source, lines))
                    .collect(),
            )
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_line_index_handles_multibyte_and_surrogate_pairs() {
        let src = "a\n😀中b";
        let lines = LineIndex::new(src);
        let pos_zhong = to_lsp_position(lines.position(src, 2 + 4));
        assert_eq!(pos_zhong, Position::new(1, 2));
        assert_eq!(lines.offset(src, from_lsp_position(pos_zhong)), 6);
        let pos_b = to_lsp_position(lines.position(src, 2 + 4 + 3));
        assert_eq!(pos_b, Position::new(1, 3));
        assert_eq!(lines.offset(src, from_lsp_position(pos_b)), 9);
    }

    #[test]
    fn incremental_content_changes_handle_unicode_crlf_and_batches() {
        let mut doc = String::from("hello\r\n😀中b\nworld");
        apply_content_changes(
            &mut doc,
            vec![
                // Replace "中" (line 1, UTF-16 cols 2..3) with "文!"
                TextDocumentContentChangeEvent {
                    range: Some(Range::new(Position::new(1, 2), Position::new(1, 3))),
                    range_length: None,
                    text: "文!".into(),
                },
                // Delete CRLF between line 0 and line 1
                TextDocumentContentChangeEvent {
                    range: Some(Range::new(Position::new(0, 5), Position::new(1, 0))),
                    range_length: None,
                    text: " ".into(),
                },
            ],
        );
        assert_eq!(doc, "hello 😀文!b\nworld");

        // Full document replacement still works when range is None
        apply_content_changes(
            &mut doc,
            vec![TextDocumentContentChangeEvent {
                range: None,
                range_length: None,
                text: "fresh".into(),
            }],
        );
        assert_eq!(doc, "fresh");
    }

    #[test]
    fn base64_encoder_matches_rfc4648() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode(&[0x00, 0x61, 0x73, 0x6d]), "AGFzbQ==");
    }

    #[test]
    fn asset_base_url_allowlist_rejects_unsafe_and_unknown_schemes() {
        assert!(is_safe_asset_base_url("https://webview.local/root"));
        assert!(is_safe_asset_base_url("http://127.0.0.1:8080/preview"));
        assert!(is_safe_asset_base_url("celestite-file://workspace/"));
        assert!(is_safe_asset_base_url("vscode-webview-resource://authority/root"));
        assert!(is_safe_asset_base_url("/preview"));
        assert!(!is_safe_asset_base_url("javascript:alert(1)"));
        assert!(!is_safe_asset_base_url("javascript://evil/"));
        assert!(!is_safe_asset_base_url("data:text/html,hi"));
        assert!(!is_safe_asset_base_url("vbscript://foo"));
        assert!(!is_safe_asset_base_url("file:///etc/passwd"));
        assert!(!is_safe_asset_base_url("custom-unknown://foo/bar"));
        assert!(!is_safe_asset_base_url("//evil.example/root"));
    }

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
        assert_eq!(
            vroot_prefix_under_workspace(Some(ws), outside.path()),
            None
        );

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
