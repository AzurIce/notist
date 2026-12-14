use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use notist::{
    Attrs, Block, BlockKind, CustomNode, Data, DiagnosticSeverity as CoreSeverity,
    DiscoverOptions, EditorDocument, Inline, LineIndex, ReplacementSpec, ResourcePath,
    ResourceRoot, Span, Utf16OffsetMap, Utf16Position, Utf16Range, WidgetSlotKind, WidgetValue,
    WorkspaceSession, discover_workspace_sources, is_inside_path_literal,
};
use notist_core::ide::{
    CompletionKind, DocumentSymbol as NotcSymbol, SymbolKind as NotcSymbolKind,
    resolve_local_link_target,
};
use notist_html::{
    DefaultRenderHooks, RenderHooks, collect_custom_nodes, collect_document_headings,
    escape_attribute, escape_text, is_safe_url, render_block_to, render_inline_to,
    web_component_script_candidates, web_component_tag, write_common_attrs,
};
use serde::{Deserialize, Serialize};
use tower_lsp::jsonrpc::{Error as RpcError, Result};
use tower_lsp::lsp_types::{
    CodeAction, CodeActionKind, CodeActionOptions, CodeActionOrCommand, CodeActionParams,
    CodeActionProviderCapability, CodeActionResponse, CompletionItem, CompletionItemKind,
    CompletionOptions, CompletionParams, CompletionResponse, CompletionTextEdit, Diagnostic,
    DiagnosticRelatedInformation, DiagnosticSeverity, DidChangeTextDocumentParams,
    DidChangeWatchedFilesParams,
    DidCloseTextDocumentParams, DidOpenTextDocumentParams, DocumentSymbol, DocumentSymbolParams,
    DocumentSymbolResponse, GotoDefinitionParams, GotoDefinitionResponse, Hover, HoverContents,
    HoverParams, HoverProviderCapability, InitializeParams, InitializeResult, InitializedParams,
    Location, MarkupContent, MarkupKind, NumberOrString, OneOf, ParameterInformation,
    ParameterLabel, Position, PrepareRenameResponse, ProgressParams, ProgressParamsValue, Range,
    ReferenceParams, RenameOptions, RenameParams, SemanticToken as LspSemanticToken,
    SemanticTokenModifier, SemanticTokenType, SemanticTokens, SemanticTokensFullOptions,
    SemanticTokensLegend, SemanticTokensOptions, SemanticTokensParams, SemanticTokensResult,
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

use crate::config;

/// Run the language server over stdio backed by `notist::WorkspaceSession`.
pub async fn serve(config_path: Option<PathBuf>) {
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();
    let (service, socket) = LspService::build(move |client| Backend::new(client, config_path.clone()))
        .custom_method("notist/editorDecor", Backend::editor_decor)
        .custom_method("notist/evalWidgets", Backend::eval_widgets)
        .custom_method("notist/renderDocument", Backend::render_document)
        .finish();
    Server::new(stdin, stdout, socket).serve(service).await;
}

struct Backend {
    client: Client,
    config_path: Option<PathBuf>,
    workspace_root: tokio::sync::Mutex<Option<PathBuf>>,
    supports_progress: tokio::sync::Mutex<bool>,
    /// Lane 0: open document text + version + per-version EditorDecor cache.
    /// Never waits on `state` so `notist/editorDecor` stays sub-millisecond.
    documents: Arc<tokio::sync::Mutex<HashMap<Url, OpenDocument>>>,
    /// Lane 1 & Lane 2: incremental workspace session, vault file map,
    /// `DataHost` tracking, and diffed diagnostic publication state.
    state: Arc<tokio::sync::Mutex<LspState>>,
}

impl Backend {
    fn new(client: Client, config_path: Option<PathBuf>) -> Self {
        Self {
            client,
            config_path,
            workspace_root: tokio::sync::Mutex::new(None),
            supports_progress: tokio::sync::Mutex::new(false),
            documents: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            state: Arc::new(tokio::sync::Mutex::new(LspState::new())),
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
struct TrackedDiskFile {
    fs_path: PathBuf,
    modified: Option<SystemTime>,
    len: u64,
}

struct LspState {
    vroot: PathBuf,
    session: WorkspaceSession,
    files: HashMap<String, Url>,
    uri_to_rel: HashMap<Url, String>,
    data_files: HashMap<String, TrackedDiskFile>,
    package_env: Option<notist::packages::ResolvedPackageEnv>,
    manifest_uri: Option<Url>,
    manifest_error: Option<String>,
    published: HashMap<Url, Vec<Diagnostic>>,
}

impl LspState {
    fn new() -> Self {
        #[allow(unused_mut)]
        let mut session = WorkspaceSession::new();
        #[cfg(feature = "ssg")]
        session.mount_notist_modules(notist_ssg::virtual_modules());
        Self {
            vroot: PathBuf::from("."),
            session,
            files: HashMap::new(),
            uri_to_rel: HashMap::new(),
            data_files: HashMap::new(),
            package_env: None,
            manifest_uri: None,
            manifest_error: None,
            published: HashMap::new(),
        }
    }

    fn register_uri(&mut self, uri: &Url, fs_path: Option<PathBuf>) -> Option<String> {
        if let Some(existing) = self.uri_to_rel.get(uri) {
            return Some(existing.clone());
        }
        let rel = match &fs_path {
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
        Some(rel)
    }

    /// Ensure any missing `.not` imports or statically linked `.md` documents
    /// reachable from `rel` are loaded from disk if present.
    fn load_reachable_disk_deps(&mut self, rel: &str) {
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
                    if let Some(Ok((target_rel, _))) = resolve_local_link_target(&cur, &link.target)
                        && is_source_path(&target_rel)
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
                let fs_path = self.vroot.join(&target_rel);
                if !fs_path.is_file() {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&fs_path) else {
                    continue;
                };
                let Ok(uri) = Url::from_file_path(&fs_path) else {
                    continue;
                };
                self.session.set_file(&target_rel, text);
                self.uri_to_rel.insert(uri.clone(), target_rel.clone());
                self.files.insert(target_rel.clone(), uri);
                if target_rel.ends_with(".not") {
                    queue.push_back(target_rel);
                }
            }
        }
    }

    /// Load `Notist.toml` packages (`CacheOnly`, never hitting network git), dependencies,
    /// and replacement rules relative to `vroot`.
    fn sync_replacements(&mut self, search_root: &Path, config_path: Option<&Path>) -> bool {
        let mut loaded = match config::load_config_for(
            search_root,
            config_path,
            notist::packages::ResolveMode::CacheOnly,
            Some(&self.vroot),
        ) {
            Ok(loaded) => loaded,
            Err(err) => {
                self.manifest_error = Some(err);
                if let Ok(Some(path)) = config::locate_manifest(search_root, config_path) {
                    self.manifest_uri = Url::from_file_path(&path).ok();
                }
                self.package_env = None;
                let ctx_changed = self.session.set_package_context(Default::default());
                let rep_changed = self.session.set_replacements(Vec::new());
                return ctx_changed || rep_changed;
            }
        };
        self.manifest_uri = loaded
            .manifest_path
            .as_ref()
            .and_then(|p| Url::from_file_path(p).ok());

        let ctx_changed = if let Some(pkg_env) = &mut loaded.packages {
            pkg_env.bind_vroot(&self.vroot);
            for dep_mod in &pkg_env.dep_modules {
                self.session
                    .set_file(&dep_mod.module_key, Arc::clone(&dep_mod.source));
                if let Ok(uri) = Url::from_file_path(&dep_mod.fs_path) {
                    self.uri_to_rel
                        .insert(uri.clone(), dep_mod.module_key.clone());
                    self.files.insert(dep_mod.module_key.clone(), uri);
                }
            }
            if pkg_env.warnings.is_empty() {
                self.manifest_error = None;
            } else {
                self.manifest_error = Some(pkg_env.warnings.join("\n"));
            }
            self.session
                .set_package_context(pkg_env.import_context.clone())
        } else {
            self.manifest_error = None;
            self.session.set_package_context(Default::default())
        };
        self.package_env = loaded.packages;

        let mut specs = Vec::with_capacity(loaded.rules.len() + loaded.specs.len());
        let mut module_paths: Vec<PathBuf> = Vec::new();
        for rule in loaded.rules {
            let from_module = match &rule.from_module {
                Some(p) => {
                    module_paths.push(p.clone());
                    path_to_rel_under_vroot(&self.vroot, p)
                }
                None => "notist".into(),
            };
            let to_module = match &rule.to_module {
                Some(p) => {
                    module_paths.push(p.clone());
                    path_to_rel_under_vroot(&self.vroot, p)
                }
                None => "notist".into(),
            };
            specs.push(ReplacementSpec {
                from_module,
                from_name: rule.from_name,
                to_module,
                to_name: rule.to_name,
            });
        }
        specs.extend(loaded.specs);
        for fs_path in module_paths {
            let rel = path_to_rel_under_vroot(&self.vroot, &fs_path);
            if !self.session.has_file(&rel)
                && fs_path.is_file()
                && let Ok(text) = std::fs::read_to_string(&fs_path)
                && let Ok(uri) = Url::from_file_path(&fs_path)
            {
                self.session.set_file(&rel, text);
                self.uri_to_rel.insert(uri.clone(), rel.clone());
                self.files.insert(rel.clone(), uri);
                self.load_reachable_disk_deps(&rel);
            }
        }
        let rep_changed = self.session.set_replacements(specs);
        ctx_changed || rep_changed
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

        let mut out = Vec::new();
        for diag in self.session.check_file(rel, |target_rel| {
            is_safe_rel_path(target_rel) && vroot.join(target_rel).exists()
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
                let related = self
                    .files
                    .get(&diag.module)
                    .and_then(|target_uri| {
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

    /// Collect all files in `self.files` that transitively import `changed_not`.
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

    /// Collect all `.md` files whose static links reference `target_rel`.
    fn linkers_to_file(&self, target_rel: &str) -> Vec<String> {
        let mut out = Vec::new();
        for rel in self.files.keys() {
            if rel.ends_with(".not") || rel == target_rel {
                continue;
            }
            if let Some(summary) = self.session.document_summary(rel)
                && summary.links.iter().any(|link| {
                    matches!(
                        resolve_local_link_target(rel, &link.target),
                        Some(Ok((t, _))) if t == target_rel
                    )
                })
            {
                out.push(rel.clone());
            }
        }
        out
    }

    /// Recompute diagnostics for `targets`, returning only `(uri, diags, version)`
    /// tuples that actually need to be pushed (always pushing for `force_uri`).
    fn collect_diagnostic_updates(
        &mut self,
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
            let diags = self.compute_file_diagnostics(&rel);
            let is_forced = force_uri.is_some_and(|(u, _)| u == &uri);
            let prev = self.published.get(&uri);
            let changed = match prev {
                Some(old) => old != &diags,
                None => !diags.is_empty(),
            };
            if is_forced || changed {
                if diags.is_empty() {
                    self.published.remove(&uri);
                } else {
                    self.published.insert(uri.clone(), diags.clone());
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
            } else {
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
            let prev = self.published.get(&manifest_uri);
            let changed = match prev {
                Some(old) => old != &manifest_diags,
                None => !manifest_diags.is_empty(),
            };
            if changed {
                if manifest_diags.is_empty() {
                    self.published.remove(&manifest_uri);
                } else {
                    self.published
                        .insert(manifest_uri.clone(), manifest_diags.clone());
                }
                let version = open_versions.get(&manifest_uri).copied();
                updates.push((manifest_uri, manifest_diags, version));
            }
        }

        updates
    }
}

fn is_source_path(path: &str) -> bool {
    path.ends_with(".not")
        || path.ends_with(".md")
        || path.ends_with(".markdown")
        || path.ends_with(".nmd")
        || path.ends_with(".notmd")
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

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvalWidgetsParams {
    uri: Url,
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
#[serde(rename_all = "camelCase")]
struct PreviewWidgetItem {
    slot_id: u32,
    kind: WidgetSlotKind,
    is_block: bool,
    from: u32,
    to: u32,
    html: Option<String>,
    error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct RequiredComponent {
    tag: String,
    module_path: String,
    name: String,
    entry_path: Option<String>,
    script_candidates: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct EvalWidgetsResponse {
    version: Option<i32>,
    widgets: Vec<PreviewWidgetItem>,
    components: Vec<RequiredComponent>,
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
            state.vroot = root_path.clone();
            state.sync_replacements(&root_path, self.config_path.as_deref());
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
                    ]),
                    ..Default::default()
                }),
                experimental: Some(serde_json::json!({
                    "notist": {
                        "protocolVersion": 1,
                        "editorDecor": true,
                        "evalWidgets": true,
                        "renderDocument": true,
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
        let config_path = self.config_path.clone();

        tokio::spawn(async move {
            sync_vault_from_disk(
                &client,
                &state,
                &documents,
                &root,
                config_path.as_deref(),
                supports_progress,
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
        let open_doc = OpenDocument {
            source: Arc::clone(&source),
            version,
            cached_decor: None,
        };
        {
            self.documents.lock().await.insert(uri.clone(), open_doc);
        }

        let open_versions = self.open_versions().await;
        let updates = {
            let mut state = self.state.lock().await;
            let fs_path = uri.to_file_path().ok();
            if let Some(p) = &fs_path
                && state.vroot == Path::new(".")
                && let Some(parent) = p.parent()
            {
                state.vroot = parent.to_path_buf();
            }
            let Some(rel) = state.register_uri(&uri, fs_path.clone()) else {
                return;
            };
            let old_anchors = if !rel.ends_with(".not") {
                state
                    .session
                    .document_summary(&rel)
                    .map(|s| s.anchors.clone())
            } else {
                None
            };
            let was_present = state.session.has_file(&rel);
            state.session.set_file(&rel, Arc::clone(&source));
            state.load_reachable_disk_deps(&rel);
            if !notist::is_canonical_package_module(&rel)
                && let Some(p) = fs_path.as_deref()
            {
                state.sync_replacements(p, self.config_path.as_deref());
            }

            let mut targets = vec![rel.clone()];
            if rel.ends_with(".not") {
                targets.extend(state.dependents_of_not(&rel));
            } else {
                let new_anchors = state
                    .session
                    .document_summary(&rel)
                    .map(|s| s.anchors.clone());
                if !was_present || old_anchors != new_anchors {
                    targets.extend(state.linkers_to_file(&rel));
                }
            }

            state.collect_diagnostic_updates(targets, Some((&uri, Some(version))), &open_versions)
        };

        self.publish_updates(updates).await;
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        let uri = params.text_document.uri;
        let version = params.text_document.version;
        let changes = params.content_changes;
        if changes.is_empty() {
            return;
        }
        let updated_doc = {
            let mut docs = self.documents.lock().await;
            match docs.get_mut(&uri) {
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
            }
        };
        let Some(doc) = updated_doc else {
            return;
        };

        let open_versions = self.open_versions().await;
        let updates = {
            let mut state = self.state.lock().await;
            let fs_path = uri.to_file_path().ok();
            let Some(rel) = state.register_uri(&uri, fs_path) else {
                return;
            };
            let old_anchors = if !rel.ends_with(".not") {
                state
                    .session
                    .document_summary(&rel)
                    .map(|s| s.anchors.clone())
            } else {
                None
            };
            state.session.set_file(&rel, Arc::clone(&doc.source));
            state.load_reachable_disk_deps(&rel);

            let mut targets = vec![rel.clone()];
            if rel.ends_with(".not") {
                targets.extend(state.dependents_of_not(&rel));
            } else {
                let new_anchors = state
                    .session
                    .document_summary(&rel)
                    .map(|s| s.anchors.clone());
                if old_anchors != new_anchors {
                    targets.extend(state.linkers_to_file(&rel));
                }
            }

            state.collect_diagnostic_updates(
                targets,
                Some((&uri, Some(doc.version))),
                &open_versions,
            )
        };

        self.publish_updates(updates).await;
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        let uri = params.text_document.uri;
        {
            self.documents.lock().await.remove(&uri);
        }

        let open_versions = self.open_versions().await;
        let workspace_root = self.workspace_root.lock().await.clone();
        let updates = {
            let mut state = self.state.lock().await;
            let Some(rel) = state.uri_to_rel.get(&uri).cloned() else {
                return;
            };

            let disk_path = uri.to_file_path().ok();
            let keep_on_disk = disk_path.as_ref().is_some_and(|p| {
                p.is_file()
                    && workspace_root
                        .as_ref()
                        .is_none_or(|root| path_within_root(root, p))
            });

            if keep_on_disk
                && let Some(path) = disk_path
                && let Ok(disk_text) = std::fs::read_to_string(&path)
            {
                // Revert closed overlay back to its on-disk content and preserve
                // real disk diagnostics instead of clearing them.
                let old_anchors = if !rel.ends_with(".not") {
                    state
                        .session
                        .document_summary(&rel)
                        .map(|s| s.anchors.clone())
                } else {
                    None
                };
                state.session.set_file(&rel, disk_text);
                let mut targets = vec![rel.clone()];
                if rel.ends_with(".not") {
                    targets.extend(state.dependents_of_not(&rel));
                } else {
                    let new_anchors = state
                        .session
                        .document_summary(&rel)
                        .map(|s| s.anchors.clone());
                    if old_anchors != new_anchors {
                        targets.extend(state.linkers_to_file(&rel));
                    }
                }
                state.collect_diagnostic_updates(targets, Some((&uri, None)), &open_versions)
            } else {
                // File was deleted or is a virtual unsaved buffer -> remove and clear diagnostics.
                let affected = if rel.ends_with(".not") {
                    state.dependents_of_not(&rel)
                } else {
                    state.linkers_to_file(&rel)
                };
                state.session.remove_file(&rel);
                state.files.remove(&rel);
                state.uri_to_rel.remove(&uri);
                state.published.remove(&uri);

                let mut out = vec![(uri, Vec::new(), None)];
                out.extend(state.collect_diagnostic_updates(affected, None, &open_versions));
                out
            }
        };

        self.publish_updates(updates).await;
    }

    async fn did_change_watched_files(&self, _: DidChangeWatchedFilesParams) {
        let Some(root) = self.workspace_root.lock().await.clone() else {
            return;
        };
        sync_vault_from_disk(
            &self.client,
            &self.state,
            &self.documents,
            &root,
            self.config_path.as_deref(),
            false,
        )
        .await;
    }

    async fn document_symbol(
        &self,
        params: DocumentSymbolParams,
    ) -> Result<Option<DocumentSymbolResponse>> {
        let uri = params.text_document.uri;
        let state = self.state.lock().await;
        let Some(rel) = state.uri_to_rel.get(&uri) else {
            return Ok(None);
        };
        let Some(source) = state.session.get_file(rel) else {
            return Ok(None);
        };
        let lines = state
            .session
            .line_index(rel)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        let symbols = state
            .session
            .file_symbols(rel)
            .iter()
            .map(|sym| to_lsp_symbol(sym, &source, &lines))
            .collect();
        Ok(Some(DocumentSymbolResponse::Nested(symbols)))
    }

    async fn hover(&self, params: HoverParams) -> Result<Option<Hover>> {
        let uri = &params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;
        let state = self.state.lock().await;
        let Some(rel) = state.uri_to_rel.get(uri) else {
            return Ok(None);
        };
        let Some(source) = state.session.get_file(rel) else {
            return Ok(None);
        };
        let lines = state
            .session
            .line_index(rel)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        let offset = lines.offset(&source, from_lsp_position(position)) as u32;
        let vroot = &state.vroot;
        let Some(hover) = state.session.file_hover_with_exists(rel, offset, |target_rel| {
            is_safe_rel_path(target_rel) && vroot.join(target_rel).exists()
        }) else {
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
        let Some(rel) = state.uri_to_rel.get(uri) else {
            return Ok(None);
        };
        let Some(source) = state.session.get_file(rel) else {
            return Ok(None);
        };
        let lines = state
            .session
            .line_index(rel)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        let offset = lines.offset(&source, from_lsp_position(position)) as u32;
        let Some(target) = state.session.file_goto_definition(rel, offset) else {
            return Ok(None);
        };
        if let Some(builtin_src) = state.session.notist_module_source(&target.module) {
            let Ok(builtin_uri) = Url::parse(&format!("notist-builtin:///{}", target.module)) else {
                return Ok(None);
            };
            let target_lines = LineIndex::new(&builtin_src);
            return Ok(Some(GotoDefinitionResponse::Scalar(Location {
                uri: builtin_uri,
                range: to_lsp_range(&target_lines, &builtin_src, target.span),
            })));
        }
        if let Some(target_uri) = state.files.get(&target.module)
            && let Some(target_source) = state.session.get_file(&target.module)
        {
            let target_lines = state
                .session
                .line_index(&target.module)
                .unwrap_or_else(|| Arc::new(LineIndex::new(&target_source)));
            return Ok(Some(GotoDefinitionResponse::Scalar(Location {
                uri: target_uri.clone(),
                range: to_lsp_range(&target_lines, &target_source, target.span),
            })));
        }
        if let Some(pkg_env) = &state.package_env
            && let Some((pkg_id, pkg_rel)) = pkg_env
                .import_context
                .package_source_location(&target.module)
            && let Some(target_fs) = pkg_env.package_fs_path(pkg_id, pkg_rel)
            && target_fs.is_file()
            && let Ok(target_uri) = Url::from_file_path(&target_fs)
        {
            return Ok(Some(GotoDefinitionResponse::Scalar(Location {
                uri: target_uri,
                range: Range::new(Position::new(0, 0), Position::new(0, 0)),
            })));
        }
        if is_safe_rel_path(&target.module) {
            let target_fs = state.vroot.join(&target.module);
            if target_fs.is_file()
                && let Ok(target_uri) = Url::from_file_path(&target_fs)
            {
                return Ok(Some(GotoDefinitionResponse::Scalar(Location {
                    uri: target_uri,
                    range: Range::new(Position::new(0, 0), Position::new(0, 0)),
                })));
            }
        }
        Ok(None)
    }

    async fn completion(&self, params: CompletionParams) -> Result<Option<CompletionResponse>> {
        let position = params.text_document_position;
        let uri = &position.text_document.uri;
        let path = uri.path();
        if !path.ends_with(".not") && !path.ends_with(".md") && !path.ends_with(".markdown") {
            return Ok(None);
        }
        let state = self.state.lock().await;
        let Some(rel) = state.uri_to_rel.get(uri) else {
            return Ok(None);
        };
        let Some(source) = state.session.get_file(rel) else {
            return Ok(None);
        };
        let lines = state
            .session
            .line_index(rel)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        let offset = lines.offset(&source, from_lsp_position(position.position)) as u32;
        let extra_paths = if is_inside_path_literal(&source, offset as usize) {
            collect_workspace_asset_paths(&state.vroot)
        } else {
            Vec::new()
        };
        let items = state
            .session
            .file_completions_with_extra_paths(rel, offset, &extra_paths)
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
        let Some(rel) = state.uri_to_rel.get(uri) else {
            return Ok(None);
        };
        let Some(source) = state.session.get_file(rel) else {
            return Ok(None);
        };
        let lines = state
            .session
            .line_index(rel)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        let offset = lines.offset(&source, from_lsp_position(position)) as u32;
        let refs = state
            .session
            .file_references(rel, offset, include_declaration);
        let mut locations = Vec::with_capacity(refs.len());
        for r in refs {
            let Some(target_uri) = state.files.get(&r.module) else {
                continue;
            };
            let Some(target_source) = state.session.get_file(&r.module) else {
                continue;
            };
            let target_lines = state
                .session
                .line_index(&r.module)
                .unwrap_or_else(|| Arc::new(LineIndex::new(&target_source)));
            locations.push(Location {
                uri: target_uri.clone(),
                range: to_lsp_range(&target_lines, &target_source, r.span),
            });
        }
        Ok(Some(locations))
    }

    async fn symbol(
        &self,
        params: WorkspaceSymbolParams,
    ) -> Result<Option<Vec<SymbolInformation>>> {
        let state = self.state.lock().await;
        let items = state.session.workspace_symbols(&params.query, 200);
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let Some(uri) = state.files.get(&item.module) else {
                continue;
            };
            let Some(source) = state.session.get_file(&item.module) else {
                continue;
            };
            let lines = state
                .session
                .line_index(&item.module)
                .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
            #[allow(deprecated)]
            out.push(SymbolInformation {
                name: item.name,
                kind: match item.kind {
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
        Ok(Some(out))
    }

    async fn signature_help(&self, params: SignatureHelpParams) -> Result<Option<SignatureHelp>> {
        let uri = &params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;
        let state = self.state.lock().await;
        let Some(rel) = state.uri_to_rel.get(uri) else {
            return Ok(None);
        };
        let Some(source) = state.session.get_file(rel) else {
            return Ok(None);
        };
        let lines = state
            .session
            .line_index(rel)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        let offset = lines.offset(&source, from_lsp_position(position)) as u32;
        let Some(info) = state.session.file_signature_help(rel, offset) else {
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
        let Some(rel) = state.uri_to_rel.get(uri) else {
            return Ok(None);
        };
        let Some(source) = state.session.get_file(rel) else {
            return Ok(None);
        };
        let lines = state
            .session
            .line_index(rel)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        let raw_tokens = state.session.file_semantic_tokens(rel);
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
        let state = self.state.lock().await;
        let Some(rel) = state.uri_to_rel.get(uri) else {
            return Ok(None);
        };
        let Some(source) = state.session.get_file(rel) else {
            return Ok(None);
        };
        let lines = state
            .session
            .line_index(rel)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        let offset = lines.offset(&source, from_lsp_position(params.position)) as u32;
        let Some(info) = state.session.prepare_rename(rel, offset) else {
            return Ok(None);
        };
        Ok(Some(PrepareRenameResponse::RangeWithPlaceholder {
            range: to_lsp_range(&lines, &source, info.span),
            placeholder: info.placeholder,
        }))
    }

    async fn rename(&self, params: RenameParams) -> Result<Option<WorkspaceEdit>> {
        let uri = &params.text_document_position.text_document.uri;
        let position = params.text_document_position.position;
        let state = self.state.lock().await;
        let Some(rel) = state.uri_to_rel.get(uri) else {
            return Ok(None);
        };
        let Some(source) = state.session.get_file(rel) else {
            return Ok(None);
        };
        let lines = state
            .session
            .line_index(rel)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        let offset = lines.offset(&source, from_lsp_position(position)) as u32;
        let replacements = state
            .session
            .rename(rel, offset, &params.new_name)
            .map_err(RpcError::invalid_params)?;
        Ok(Some(replacements_to_workspace_edit(&state, replacements)))
    }

    async fn code_action(&self, params: CodeActionParams) -> Result<Option<CodeActionResponse>> {
        let uri = &params.text_document.uri;
        let state = self.state.lock().await;
        let Some(rel) = state.uri_to_rel.get(uri) else {
            return Ok(None);
        };
        let Some(source) = state.session.get_file(rel) else {
            return Ok(None);
        };
        let lines = state
            .session
            .line_index(rel)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        let start = lines.offset(&source, from_lsp_position(params.range.start)) as u32;
        let end = (lines.offset(&source, from_lsp_position(params.range.end)) as u32).max(start);
        let suggestions = state
            .session
            .file_code_actions(rel, Span::new(start, end));
        let actions: Vec<CodeActionOrCommand> = suggestions
            .into_iter()
            .map(|act| {
                let edit = replacements_to_workspace_edit(&state, act.edits);
                CodeActionOrCommand::CodeAction(CodeAction {
                    title: act.title,
                    kind: Some(CodeActionKind::QUICKFIX),
                    is_preferred: Some(act.is_preferred),
                    edit: Some(edit),
                    ..Default::default()
                })
            })
            .collect();
        Ok(Some(actions))
    }
}

impl Backend {
    async fn open_versions(&self) -> HashMap<Url, i32> {
        self.documents
            .lock()
            .await
            .iter()
            .map(|(u, d)| (u.clone(), d.version))
            .collect()
    }

    async fn publish_updates(&self, updates: Vec<(Url, Vec<Diagnostic>, Option<i32>)>) {
        for (uri, diagnostics, version) in updates {
            self.client
                .publish_diagnostics(uri, diagnostics, version)
                .await;
        }
    }

    /// Custom LSP request `notist/editorDecor` (Lane 0 hot path).
    ///
    /// Reads directly from the in-memory open document table (or optional inline
    /// `text` payload) without ever blocking on `state` / vault scanning.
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

    /// Custom LSP request `notist/evalWidgets` (Lane 1 warm path).
    async fn eval_widgets(
        &self,
        params: EvalWidgetsParams,
    ) -> Result<Option<EvalWidgetsResponse>> {
        let version = self
            .documents
            .lock()
            .await
            .get(&params.uri)
            .map(|doc| doc.version);

        let (rel, vroot, package_env, doc_widgets) = {
            let mut state = self.state.lock().await;
            let Some(rel) = state.uri_to_rel.get(&params.uri).cloned() else {
                return Ok(None);
            };
            let vroot = state.vroot.clone();
            let package_env = state.package_env.clone();
            let LspState {
                session,
                data_files,
                ..
            } = &mut *state;
            refresh_tracked_data_files(session, data_files);

            let Some(mut evaluated) = session.eval_widgets(&rel) else {
                return Ok(None);
            };
            for _ in 0..8 {
                if evaluated.missing_data.is_empty() {
                    break;
                }
                let mut loaded_any = false;
                for data_rel in &evaluated.missing_data {
                    if load_data_file_from_disk(session, data_files, &vroot, data_rel) {
                        loaded_any = true;
                    }
                }
                if !loaded_any {
                    break;
                }
                let Some(next) = session.eval_widgets(&rel) else {
                    return Ok(None);
                };
                evaluated = next;
            }
            (rel, vroot, package_env, evaluated)
        };

        let mut custom_nodes: BTreeSet<(String, String)> = BTreeSet::new();
        for w in &doc_widgets.widgets {
            if let Ok(val) = &w.value {
                match val {
                    WidgetValue::Block(b) => custom_nodes.extend(collect_custom_nodes(b)),
                    WidgetValue::Inline(i) => {
                        let tmp =
                            Block::new(BlockKind::Paragraph(i.clone()), Attrs::empty(), Span::DUMMY);
                        custom_nodes.extend(collect_custom_nodes(&tmp));
                    }
                }
            }
        }

        let (tags, components) =
            collect_required_components(custom_nodes, &vroot, package_env.as_ref());

        let mut hooks = LspRenderHooks {
            doc_path: rel,
            tags,
            package_env: package_env.as_ref(),
            asset_base_url: params.render.asset_base_url,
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
                        error: Some(error),
                    });
                }
            }
        }

        Ok(Some(EvalWidgetsResponse {
            version,
            widgets,
            components,
        }))
    }

    /// Custom LSP request `notist/renderDocument` (full-document preview rendering).
    async fn render_document(
        &self,
        params: RenderDocumentParams,
    ) -> Result<Option<RenderDocumentResponse>> {
        let open_version = self
            .documents
            .lock()
            .await
            .get(&params.uri)
            .map(|doc| doc.version);

        let (rel, vroot, package_env, evaluated, source_text, line_index, utf16_map) = {
            let mut state = self.state.lock().await;
            let fs_path = params.uri.to_file_path().ok();
            if let Some(p) = &fs_path
                && state.vroot == Path::new(".")
                && let Some(parent) = p.parent()
            {
                state.vroot = parent.to_path_buf();
            }
            let Some(rel) = state.register_uri(&params.uri, fs_path.clone()) else {
                return Ok(None);
            };
            if rel.ends_with(".not") {
                return Ok(None);
            }

            if let Some(inline_text) = params.text {
                state.session.set_file(&rel, inline_text);
                state.load_reachable_disk_deps(&rel);
                if state.manifest_uri.is_none()
                    && let Some(p) = fs_path.as_deref()
                {
                    state.sync_replacements(p, self.config_path.as_deref());
                }
            } else if !state.session.has_file(&rel) {
                let Some(path) = fs_path.as_deref() else {
                    return Ok(None);
                };
                let Ok(disk_text) = std::fs::read_to_string(path) else {
                    return Ok(None);
                };
                state.session.set_file(&rel, disk_text);
                state.load_reachable_disk_deps(&rel);
                if state.manifest_uri.is_none() {
                    state.sync_replacements(path, self.config_path.as_deref());
                }
            }

            let vroot = state.vroot.clone();
            let package_env = state.package_env.clone();
            let LspState {
                session,
                data_files,
                ..
            } = &mut *state;
            refresh_tracked_data_files(session, data_files);

            let Some(mut evaluated) = session.eval_document(&rel) else {
                return Ok(None);
            };
            for _ in 0..8 {
                if evaluated.missing_data.is_empty() {
                    break;
                }
                let mut loaded_any = false;
                for data_rel in &evaluated.missing_data {
                    if load_data_file_from_disk(session, data_files, &vroot, data_rel) {
                        loaded_any = true;
                    }
                }
                if !loaded_any {
                    break;
                }
                let Some(next) = session.eval_document(&rel) else {
                    return Ok(None);
                };
                evaluated = next;
            }

            let source_text = session.get_file(&rel);
            let line_index = session.line_index(&rel);
            let utf16_map = if params.source_map {
                session.utf16_map(&rel)
            } else {
                None
            };
            (
                rel,
                vroot,
                package_env,
                evaluated,
                source_text,
                line_index,
                utf16_map,
            )
        };

        let missing_imports = evaluated.missing_imports;
        let missing_data = evaluated.missing_data;
        let block = match evaluated.value {
            Ok(block) => block,
            Err(error) => {
                return Ok(Some(RenderDocumentResponse {
                    version: open_version,
                    html: None,
                    title: None,
                    headings: Vec::new(),
                    components: Vec::new(),
                    error: Some(error),
                    missing_imports,
                    missing_data,
                }));
            }
        };

        let explicit_title = match block.node().attrs.get("title") {
            Some(Data::String(t)) => Some(t.to_string()),
            _ => None,
        };
        let sectioned = block.sectionize();
        let doc_headings = collect_document_headings(&sectioned);
        let title = explicit_title.or_else(|| {
            doc_headings
                .iter()
                .find(|h| h.level == 1)
                .map(|h| h.text.clone())
        });
        let heading_ids: Vec<String> = doc_headings.iter().map(|h| h.id.clone()).collect();
        let headings: Vec<RenderedHeading> = doc_headings
            .into_iter()
            .map(|h| {
                let line = if !h.span.is_empty()
                    && let (Some(src), Some(idx)) = (source_text.as_deref(), line_index.as_deref())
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
        let (tags, components) =
            collect_required_components(custom_nodes, &vroot, package_env.as_ref());
        let source_map = if params.source_map
            && let (Some(source), Some(line_index), Some(utf16_map)) =
                (source_text, line_index, utf16_map)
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
            doc_path: rel,
            tags,
            package_env: package_env.as_ref(),
            asset_base_url: params.render.asset_base_url,
            math_mode: params.render.math_mode,
            heading_ids,
            heading_cursor: 0,
            source_map,
        };
        let mut html = String::new();
        render_block_to(&sectioned, &mut hooks, &mut html);

        Ok(Some(RenderDocumentResponse {
            version: open_version,
            html: Some(html),
            title,
            headings,
            components,
            error: None,
            missing_imports,
            missing_data,
        }))
    }
}

/// Lane 2: background / watched-file full-vault synchronization & incremental
/// diagnostic diff publication.
async fn sync_vault_from_disk(
    client: &Client,
    state_lock: &Arc<tokio::sync::Mutex<LspState>>,
    documents_lock: &Arc<tokio::sync::Mutex<HashMap<Url, OpenDocument>>>,
    root: &Path,
    config_path: Option<&Path>,
    report_progress: bool,
) {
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
            let Ok(text) = std::fs::read_to_string(&fs_path) else {
                continue;
            };
            let Ok(uri) = Url::from_file_path(&fs_path) else {
                continue;
            };
            loaded.push((fs_path, uri, text));
        }
        loaded
    })
    .await
    .unwrap_or_default();

    let total = discovered.len();
    if report_progress && total > 0 {
        client
            .send_notification::<Progress>(ProgressParams {
                token: token.clone(),
                value: ProgressParamsValue::WorkDone(WorkDoneProgress::Report(
                    WorkDoneProgressReport {
                        cancellable: Some(false),
                        message: Some(format!("Analyzing {total} files…")),
                        percentage: Some(50),
                    },
                )),
            })
            .await;
    }

    let open_docs = documents_lock.lock().await.clone();
    let open_versions: HashMap<Url, i32> = open_docs
        .iter()
        .map(|(u, d)| (u.clone(), d.version))
        .collect();

    let updates = {
        let mut state = state_lock.lock().await;
        state.vroot = root.to_path_buf();

        let mut live_rels: BTreeSet<String> = BTreeSet::new();
        let mut entries: Vec<(String, Arc<str>)> = Vec::with_capacity(total + open_docs.len());

        // 1. Apply open overlays first (always take precedence over disk).
        for (uri, doc) in &open_docs {
            let fs_path = uri.to_file_path().ok();
            if let Some(rel) = state.register_uri(uri, fs_path) {
                live_rels.insert(rel.clone());
                entries.push((rel, Arc::clone(&doc.source)));
            }
        }

        // 2. Apply discovered disk files (skipping URIs currently open as overlays).
        for (fs_path, uri, text) in discovered {
            if open_docs.contains_key(&uri) {
                continue;
            }
            let rel = path_to_rel_under_vroot(&state.vroot, &fs_path);
            if rel.is_empty() || !live_rels.insert(rel.clone()) {
                continue;
            }
            state.uri_to_rel.insert(uri.clone(), rel.clone());
            state.files.insert(rel.clone(), uri);
            entries.push((rel, Arc::from(text)));
        }

        // 3. Remove deleted files from maps and sync source files (preserving data files).
        let stale_rels: Vec<(String, Url)> = state
            .files
            .iter()
            .filter(|(rel, _)| !live_rels.contains(*rel))
            .map(|(rel, uri)| (rel.clone(), uri.clone()))
            .collect();
        let mut out = Vec::new();
        for (rel, uri) in stale_rels {
            state.files.remove(&rel);
            state.uri_to_rel.remove(&uri);
            if state.published.remove(&uri).is_some() {
                out.push((uri, Vec::new(), None));
            }
        }

        state
            .session
            .sync_source_files(entries.iter().map(|(p, s)| (p.as_str(), Arc::clone(s))));
        state.sync_replacements(root, config_path);
        // Remove any non-canonical workspace duplicate keys for files that belong to
        // a loaded dependency package (so path deps inside the workspace are checked
        // strictly under their canonical `<PackageId>/<rel>` keys).
        if let Some(pkg_env) = state.package_env.clone() {
            for dep_mod in &pkg_env.dep_modules {
                let raw_rel = path_to_rel_under_vroot(&state.vroot, &dep_mod.fs_path);
                if !raw_rel.is_empty() && raw_rel != dep_mod.module_key {
                    live_rels.remove(&raw_rel);
                    state.files.remove(&raw_rel);
                    state.session.remove_file(&raw_rel);
                }
            }
        }
        {
            let LspState {
                session,
                data_files,
                ..
            } = &mut *state;
            refresh_tracked_data_files(session, data_files);
        }

        let all_rels: Vec<String> = live_rels.into_iter().collect();
        out.extend(state.collect_diagnostic_updates(all_rels, None, &open_versions));
        state.session.evict(64);
        out
    };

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

fn load_data_file_from_disk(
    session: &mut WorkspaceSession,
    data_files: &mut HashMap<String, TrackedDiskFile>,
    vroot: &Path,
    data_rel: &str,
) -> bool {
    if !is_safe_rel_path(data_rel) {
        return false;
    }
    let fs_path = vroot.join(data_rel);
    let Ok(meta) = std::fs::metadata(&fs_path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let Ok(text) = std::fs::read_to_string(&fs_path) else {
        return false;
    };
    session.set_file(data_rel, text);
    data_files.insert(
        data_rel.to_owned(),
        TrackedDiskFile {
            fs_path,
            modified: meta.modified().ok(),
            len: meta.len(),
        },
    );
    true
}

fn refresh_tracked_data_files(
    session: &mut WorkspaceSession,
    data_files: &mut HashMap<String, TrackedDiskFile>,
) {
    let mut removed: Vec<String> = Vec::new();
    for (rel, tracked) in data_files.iter_mut() {
        match std::fs::metadata(&tracked.fs_path) {
            Ok(meta) if meta.is_file() => {
                let modified = meta.modified().ok();
                let len = meta.len();
                if modified != tracked.modified || len != tracked.len {
                    match std::fs::read_to_string(&tracked.fs_path) {
                        Ok(text) => {
                            session.set_file(rel, text);
                            tracked.modified = modified;
                            tracked.len = len;
                        }
                        Err(_) => {
                            session.remove_file(rel);
                            removed.push(rel.clone());
                        }
                    }
                }
            }
            _ => {
                session.remove_file(rel);
                removed.push(rel.clone());
            }
        }
    }
    for rel in removed {
        data_files.remove(&rel);
    }
}

fn collect_required_components(
    custom_nodes: BTreeSet<(String, String)>,
    vroot: &Path,
    package_env: Option<&notist::packages::ResolvedPackageEnv>,
) -> (BTreeMap<(String, String), String>, Vec<RequiredComponent>) {
    let mut tags: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut components: Vec<RequiredComponent> = Vec::with_capacity(custom_nodes.len());
    for (module_path, name) in custom_nodes {
        let (tag, entry_path, script_candidates) = if let Some((_, comp)) =
            package_env.and_then(|env| env.resolve_component(&module_path, &name))
        {
            (
                comp.tag.clone(),
                Some(comp.mount_entry_rel.clone()),
                vec![comp.mount_entry_rel.clone()],
            )
        } else {
            let tag = web_component_tag(&module_path, &name);
            let script_candidates = web_component_script_candidates(&module_path, &name);
            let entry_path = script_candidates
                .iter()
                .find(|cand| is_safe_rel_path(cand) && vroot.join(cand).is_file())
                .cloned();
            (tag, entry_path, script_candidates)
        };
        tags.insert((module_path.clone(), name.clone()), tag.clone());
        components.push(RequiredComponent {
            tag,
            module_path,
            name,
            entry_path,
            script_candidates,
        });
    }
    (tags, components)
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
        let start_line = self.line_index.position(&self.source, span.start as usize).line;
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

struct LspRenderHooks<'a> {
    doc_path: String,
    tags: BTreeMap<(String, String), String>,
    package_env: Option<&'a notist::packages::ResolvedPackageEnv>,
    asset_base_url: Option<String>,
    math_mode: MathRenderMode,
    heading_ids: Vec<String>,
    heading_cursor: usize,
    source_map: Option<LspSourceMap>,
}

impl RenderHooks for LspRenderHooks<'_> {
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
        if !is_safe_asset_base_url(base) {
            return None;
        }
        match path.root() {
            ResourceRoot::Workspace => {
                if path.is_root() {
                    return Some(format!("{}/", base.trim_end_matches('/')));
                }
                Some(join_asset_base_url(base, path.rel()))
            }
            ResourceRoot::Package(pkg_id) => {
                if path.is_root() {
                    return None;
                }
                let mount_rel = if let Some(env) = self.package_env {
                    env.package_mount_path(pkg_id, path.rel())?
                } else if pkg_id.is_builtin() {
                    let slug = notist::package_slug(pkg_id, "notist");
                    format!("_notist/pkgs/{slug}/{}", path.rel())
                } else {
                    return None;
                };
                Some(join_asset_base_url(base, &mount_rel))
            }
        }
    }

    fn is_safe_resolved_url(&self, url: &str) -> bool {
        if is_safe_url(url) {
            return true;
        }
        if let Some(base) = self.asset_base_url.as_deref()
            && is_safe_asset_base_url(base)
        {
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

    fn render_link(&mut self, target: &str, label: &Inline, attrs: &Attrs, out: &mut String)
    where
        Self: Sized,
    {
        if is_safe_url(target) {
            let _ = write!(
                out,
                "<a class=\"notist-link\" href=\"{0}\" data-notist-href=\"{0}\"",
                escape_attribute(target)
            );
            write_common_attrs(attrs, false, out);
            out.push('>');
            render_inline_to(label, self, out);
            out.push_str("</a>");
        } else {
            render_inline_to(label, self, out);
        }
    }

    fn render_link_path(
        &mut self,
        target: &ResourcePath,
        label: &Inline,
        attrs: &Attrs,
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
                "<a class=\"notist-link\" href=\"{0}\" data-notist-href=\"{0}\"",
                escape_attribute(&url)
            );
            write_common_attrs(attrs, false, out);
            out.push('>');
            render_inline_to(label, self, out);
            out.push_str("</a>");
        } else {
            render_inline_to(label, self, out);
        }
    }

    fn render_image(&mut self, target: &str, alt: &str, attrs: &Attrs, out: &mut String) {
        if !is_safe_url(target) {
            return;
        }
        let local_rel = if is_external_url(target) {
            None
        } else {
            Some(resolve_relative_asset(&self.doc_path, target))
        };
        let resolved_src = match (&local_rel, &self.asset_base_url) {
            (Some(rel), Some(base)) => join_asset_base_url(base, rel),
            _ => target.to_owned(),
        };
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
        write_common_attrs(attrs, false, out);
        out.push('>');
    }

    fn render_math(&mut self, expr: &str, is_block: bool, attrs: &Attrs, out: &mut String) {
        self.render_math_inner(expr, is_block, attrs, Span::DUMMY, out);
    }

    fn render_block_math(&mut self, expr: &str, attrs: &Attrs, span: Span, out: &mut String) {
        self.render_math_inner(expr, true, attrs, span, out);
    }
}

impl LspRenderHooks<'_> {
    fn render_math_inner(
        &mut self,
        expr: &str,
        is_block: bool,
        attrs: &Attrs,
        span: Span,
        out: &mut String,
    ) {
        match self.math_mode {
            MathRenderMode::Raw => {
                let tag = if is_block { "div" } else { "span" };
                let _ = write!(
                    out,
                    "<{tag} class=\"notist-math\" data-math-block=\"{}\"",
                    if is_block { "true" } else { "false" }
                );
                write_common_attrs(attrs, false, out);
                if is_block {
                    self.write_block_span_attrs(span, out);
                }
                out.push('>');
                out.push_str(&escape_text(expr));
                let _ = write!(out, "</{tag}>");
            }
            MathRenderMode::Html => {
                if is_block && self.source_map.is_some() && !span.is_empty() {
                    out.push_str("<div class=\"notist-math\"");
                    write_common_attrs(attrs, false, out);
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

fn join_asset_base_url(base: &str, rel_path: &str) -> String {
    let encoded: Vec<String> = rel_path.split('/').map(percent_encode_segment).collect();
    let trimmed = base.trim_end_matches('/');
    format!("{trimmed}/{}", encoded.join("/"))
}

fn is_safe_asset_base_url(base: &str) -> bool {
    if base.is_empty() || base.chars().any(char::is_control) {
        return false;
    }
    if is_safe_url(base) {
        return true;
    }
    let Some((scheme, _)) = base.split_once("://") else {
        return false;
    };
    let bytes = scheme.as_bytes();
    if bytes.is_empty()
        || !bytes[0].is_ascii_alphabetic()
        || !bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return false;
    }
    !matches!(
        scheme.to_ascii_lowercase().as_str(),
        "javascript" | "vbscript" | "data"
    )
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
            if name.starts_with('.') || matches!(name, "target" | "node_modules" | "public") {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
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

fn percent_encode_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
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

fn replacements_to_workspace_edit(
    state: &LspState,
    replacements: Vec<notist::TextReplacement>,
) -> WorkspaceEdit {
    let mut changes: HashMap<Url, Vec<TextEdit>> = HashMap::new();
    for rep in replacements {
        let Some(uri) = state.files.get(&rep.module) else {
            continue;
        };
        let Some(source) = state.session.get_file(&rep.module) else {
            continue;
        };
        let lines = state
            .session
            .line_index(&rep.module)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&source)));
        changes.entry(uri.clone()).or_default().push(TextEdit {
            range: to_lsp_range(&lines, &source, rep.span),
            new_text: rep.new_text,
        });
    }
    WorkspaceEdit {
        changes: Some(changes),
        ..Default::default()
    }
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
}
