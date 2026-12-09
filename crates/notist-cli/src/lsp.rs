use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use notist::{
    Attrs, Block, BlockKind, CustomNode, DiagnosticPhase, EditorDocument, Engine, Inline,
    LineIndex, Span, Utf16OffsetMap, Utf16Position, Utf16Range, WidgetSlotKind, WidgetValue,
    WorkspaceSession,
};
use notist_core::ide::{
    CompletionKind, DocumentSymbol as NotcSymbol, SymbolKind as NotcSymbolKind, WorkspaceAnalysis,
};
use notist_html::{
    DefaultRenderHooks, RenderHooks, collect_custom_nodes, escape_attribute, escape_text,
    is_safe_url, render_block_to, render_inline_to, web_component_script_candidates,
    web_component_tag, write_common_attrs,
};
use serde::{Deserialize, Serialize};
use tower_lsp::jsonrpc::Result;
use tower_lsp::lsp_types::{
    CompletionItem, CompletionItemKind, CompletionOptions, CompletionParams, CompletionResponse,
    CompletionTextEdit, Diagnostic, DiagnosticSeverity, DidChangeTextDocumentParams,
    DidChangeWatchedFilesParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    DocumentSymbol, DocumentSymbolParams, DocumentSymbolResponse, GotoDefinitionParams,
    GotoDefinitionResponse, Hover, HoverContents, HoverParams, HoverProviderCapability,
    InitializeParams, InitializeResult, InitializedParams, Location, MarkupContent, MarkupKind,
    OneOf, Position, Range, ServerCapabilities, SymbolKind, TextDocumentContentChangeEvent,
    TextDocumentSyncCapability, TextDocumentSyncKind, TextEdit, Url,
};
use tower_lsp::{Client, LanguageServer, LspService, Server};

/// Run the language server over stdio backed by `notist::WorkspaceSession`.
pub async fn serve(_config: Option<PathBuf>) {
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();
    let (service, socket) = LspService::build(Backend::new)
        .custom_method("notist/editorDecor", Backend::editor_decor)
        .custom_method("notist/evalWidgets", Backend::eval_widgets)
        .finish();
    Server::new(stdin, stdout, socket).serve(service).await;
}

struct Backend {
    client: Client,
    workspace_root: tokio::sync::Mutex<Option<PathBuf>>,
    reported: tokio::sync::Mutex<HashSet<Url>>,
    documents: tokio::sync::Mutex<HashMap<Url, OpenDocument>>,
    session: tokio::sync::Mutex<WorkspaceSession>,
    data_files: tokio::sync::Mutex<HashMap<String, TrackedDiskFile>>,
    snapshot: tokio::sync::Mutex<Arc<WorkspaceSnapshot>>,
    // Serialize workspace graph/analysis updates so older batches never
    // overwrite newer snapshots or publish stale diagnostics.
    // Note: `notist/editorDecor` reads only `self.documents` and never waits on
    // this lock so live-preview hot-path edits stay sub-millisecond.
    updates: tokio::sync::Mutex<()>,
}

impl Backend {
    fn new(client: Client) -> Self {
        Self {
            client,
            workspace_root: tokio::sync::Mutex::new(None),
            reported: tokio::sync::Mutex::new(HashSet::new()),
            documents: tokio::sync::Mutex::new(HashMap::new()),
            session: tokio::sync::Mutex::new(WorkspaceSession::new()),
            data_files: tokio::sync::Mutex::new(HashMap::new()),
            snapshot: tokio::sync::Mutex::new(Arc::new(WorkspaceSnapshot::empty())),
            updates: tokio::sync::Mutex::new(()),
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

#[derive(Clone)]
struct LoadedFile {
    uri: Url,
    source: Arc<str>,
    lines: Arc<LineIndex>,
    refs: BTreeSet<String>,
}

struct WorkspaceSnapshot {
    vroot: PathBuf,
    analysis: Arc<WorkspaceAnalysis>,
    files: HashMap<String, LoadedFile>,
    uri_to_rel: HashMap<Url, String>,
}

impl WorkspaceSnapshot {
    fn empty() -> Self {
        Self {
            vroot: PathBuf::from("."),
            analysis: Arc::new(WorkspaceAnalysis::analyze(&[])),
            files: HashMap::new(),
            uri_to_rel: HashMap::new(),
        }
    }
}

enum RefreshMode {
    /// Fast path for `did_change`: updates only the edited file in memory when
    /// its import/link graph did not change, avoiding disk I/O.
    FastForUri(Url),
    /// Reload source graph from disk (respecting open overlays).
    FullDisk,
    /// Reload both disk sources and tracked data files.
    FullDiskAndData,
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
    /// Optional URL prefix for relative local assets (e.g. `"celestite-file://workspace/"`).
    #[serde(default)]
    asset_base_url: Option<String>,
    /// Math rendering strategy: `"raw"` (default, emits `<div/span class="notist-math"
    /// data-math-block="true|false">` for client-side KaTeX/MathJax) or `"html"`.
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

#[tower_lsp::async_trait]
impl LanguageServer for Backend {
    async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult> {
        #[allow(deprecated)]
        let root = params
            .workspace_folders
            .and_then(|mut folders| folders.drain(..).next())
            .and_then(|folder| folder.uri.to_file_path().ok())
            .or_else(|| params.root_uri.and_then(|uri| uri.to_file_path().ok()));
        *self.workspace_root.lock().await = root;

        Ok(InitializeResult {
            capabilities: ServerCapabilities {
                text_document_sync: Some(TextDocumentSyncCapability::Kind(
                    TextDocumentSyncKind::INCREMENTAL,
                )),
                document_symbol_provider: Some(OneOf::Left(true)),
                hover_provider: Some(HoverProviderCapability::Simple(true)),
                definition_provider: Some(OneOf::Left(true)),
                completion_provider: Some(CompletionOptions {
                    trigger_characters: Some(vec!["#".into(), ".".into()]),
                    ..Default::default()
                }),
                experimental: Some(serde_json::json!({
                    "notist": {
                        "protocolVersion": 1,
                        "editorDecor": true,
                        "evalWidgets": true,
                    }
                })),
                ..Default::default()
            },
            ..Default::default()
        })
    }

    async fn initialized(&self, _: InitializedParams) {}

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let uri = params.text_document.uri;
        let version = params.text_document.version;
        let source: Arc<str> = Arc::from(params.text_document.text);
        {
            let mut docs = self.documents.lock().await;
            docs.insert(
                uri,
                OpenDocument {
                    source,
                    version,
                    cached_decor: None,
                },
            );
        }
        let _update = self.updates.lock().await;
        self.refresh(RefreshMode::FullDisk).await;
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        let uri = params.text_document.uri;
        let version = params.text_document.version;
        let changes = params.content_changes;
        if changes.is_empty() {
            return;
        }
        let updated = {
            let mut docs = self.documents.lock().await;
            match docs.get_mut(&uri) {
                Some(doc) if doc.version >= version => false,
                Some(doc) => {
                    let mut text = doc.source.to_string();
                    apply_content_changes(&mut text, changes);
                    doc.source = Arc::from(text);
                    doc.version = version;
                    doc.cached_decor = None;
                    true
                }
                None => {
                    let mut text = String::new();
                    apply_content_changes(&mut text, changes);
                    docs.insert(
                        uri.clone(),
                        OpenDocument {
                            source: Arc::from(text),
                            version,
                            cached_decor: None,
                        },
                    );
                    true
                }
            }
        };
        if !updated {
            return;
        }
        let _update = self.updates.lock().await;
        self.refresh(RefreshMode::FastForUri(uri)).await;
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        {
            self.documents
                .lock()
                .await
                .remove(&params.text_document.uri);
        }
        let _update = self.updates.lock().await;
        self.refresh(RefreshMode::FullDisk).await;
        self.client
            .publish_diagnostics(params.text_document.uri, vec![], None)
            .await;
    }

    async fn did_change_watched_files(&self, _: DidChangeWatchedFilesParams) {
        let _update = self.updates.lock().await;
        self.refresh(RefreshMode::FullDiskAndData).await;
    }

    async fn document_symbol(
        &self,
        params: DocumentSymbolParams,
    ) -> Result<Option<DocumentSymbolResponse>> {
        let uri = params.text_document.uri;
        let snap = self.current_snapshot().await;
        let Some(rel) = snap.uri_to_rel.get(&uri) else {
            return Ok(None);
        };
        let Some(file) = snap.files.get(rel) else {
            return Ok(None);
        };
        let symbols = snap
            .analysis
            .document_symbols(rel)
            .iter()
            .map(|sym| to_lsp_symbol(sym, &file.source, &file.lines))
            .collect();
        Ok(Some(DocumentSymbolResponse::Nested(symbols)))
    }

    async fn hover(&self, params: HoverParams) -> Result<Option<Hover>> {
        let uri = &params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;
        let snap = self.current_snapshot().await;
        let Some(rel) = snap.uri_to_rel.get(uri) else {
            return Ok(None);
        };
        let Some(file) = snap.files.get(rel) else {
            return Ok(None);
        };
        let offset = file.lines.offset(&file.source, from_lsp_position(position)) as u32;
        let Some(hover) = snap.analysis.hover(rel, offset) else {
            return Ok(None);
        };
        Ok(Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: hover.contents.clone(),
            }),
            range: Some(to_lsp_range(&file.lines, &file.source, hover.span)),
        }))
    }

    async fn goto_definition(
        &self,
        params: GotoDefinitionParams,
    ) -> Result<Option<GotoDefinitionResponse>> {
        let uri = &params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;
        let snap = self.current_snapshot().await;
        let Some(rel) = snap.uri_to_rel.get(uri) else {
            return Ok(None);
        };
        let Some(file) = snap.files.get(rel) else {
            return Ok(None);
        };
        let offset = file.lines.offset(&file.source, from_lsp_position(position)) as u32;
        let Some(target) = snap.analysis.goto_definition(rel, offset) else {
            return Ok(None);
        };
        let Some(target_file) = snap.files.get(&target.module) else {
            return Ok(None);
        };
        Ok(Some(GotoDefinitionResponse::Scalar(Location {
            uri: target_file.uri.clone(),
            range: to_lsp_range(&target_file.lines, &target_file.source, target.span),
        })))
    }

    async fn completion(&self, params: CompletionParams) -> Result<Option<CompletionResponse>> {
        let position = params.text_document_position;
        let uri = &position.text_document.uri;
        let path = uri.path();
        if !path.ends_with(".not") && !path.ends_with(".md") && !path.ends_with(".markdown") {
            return Ok(None);
        }
        let snap = self.current_snapshot().await;
        let Some(rel) = snap.uri_to_rel.get(uri) else {
            return Ok(None);
        };
        let Some(file) = snap.files.get(rel) else {
            return Ok(None);
        };
        let offset = file
            .lines
            .offset(&file.source, from_lsp_position(position.position)) as u32;
        let items = snap
            .analysis
            .completions(rel, offset)
            .into_iter()
            .map(|c| {
                let range = to_lsp_range(&file.lines, &file.source, c.replace_span);
                CompletionItem {
                    label: c.label.clone(),
                    kind: Some(match c.kind {
                        CompletionKind::Function => CompletionItemKind::FUNCTION,
                        CompletionKind::Method => CompletionItemKind::METHOD,
                        CompletionKind::Variable => CompletionItemKind::VARIABLE,
                        CompletionKind::Module => CompletionItemKind::MODULE,
                        CompletionKind::Keyword => CompletionItemKind::KEYWORD,
                        CompletionKind::Type => CompletionItemKind::CLASS,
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
}

impl Backend {
    /// Custom LSP request `notist/editorDecor` (hot path).
    ///
    /// Reads directly from the in-memory open document table (or optional inline
    /// `text` payload) without waiting on `updates` / `WorkspaceAnalysis`.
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

        // Fallback for non-open files that exist on disk.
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

    /// Custom LSP request `notist/evalWidgets` (warm path).
    ///
    /// Evaluates each widget slot independently via `comemo`-memoized
    /// `WorkspaceSession::eval_widgets`, transparently loading referenced
    /// `read_json` / `read_text` data files from disk, and renders HTML with
    /// host-agnostic hooks.
    async fn eval_widgets(
        &self,
        params: EvalWidgetsParams,
    ) -> Result<Option<EvalWidgetsResponse>> {
        let _update = self.updates.lock().await;
        let snap = self.snapshot.lock().await.clone();
        let Some(rel) = snap.uri_to_rel.get(&params.uri).cloned() else {
            return Ok(None);
        };
        let vroot = snap.vroot.clone();
        let version = self
            .documents
            .lock()
            .await
            .get(&params.uri)
            .map(|doc| doc.version);

        let doc_widgets = {
            let mut session = self.session.lock().await;
            let mut data_files = self.data_files.lock().await;
            refresh_tracked_data_files(&mut session, &mut data_files);

            let Some(mut evaluated) = session.eval_widgets(&rel) else {
                return Ok(None);
            };
            for _ in 0..8 {
                if evaluated.missing_data.is_empty() {
                    break;
                }
                let mut loaded_any = false;
                for data_rel in &evaluated.missing_data {
                    if load_data_file_from_disk(&mut session, &mut data_files, &vroot, data_rel) {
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
            evaluated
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

        let mut tags: BTreeMap<(String, String), String> = BTreeMap::new();
        let mut components: Vec<RequiredComponent> = Vec::with_capacity(custom_nodes.len());
        for (module_path, name) in custom_nodes {
            let tag = web_component_tag(&module_path, &name);
            let script_candidates = web_component_script_candidates(&module_path, &name);
            let entry_path = script_candidates
                .iter()
                .find(|cand| is_safe_rel_path(cand) && vroot.join(cand).is_file())
                .cloned();
            tags.insert((module_path.clone(), name.clone()), tag.clone());
            components.push(RequiredComponent {
                tag,
                module_path,
                name,
                entry_path,
                script_candidates,
            });
        }

        let mut hooks = LspRenderHooks {
            doc_path: rel,
            tags,
            asset_base_url: params.render.asset_base_url,
            math_mode: params.render.math_mode,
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

    async fn current_snapshot(&self) -> Arc<WorkspaceSnapshot> {
        let _update = self.updates.lock().await;
        self.snapshot.lock().await.clone()
    }

    async fn refresh(&self, mode: RefreshMode) {
        let documents = self.documents.lock().await.clone();
        let workspace_root = self.workspace_root.lock().await.clone();

        let new_snapshot = {
            let mut session = self.session.lock().await;
            if matches!(mode, RefreshMode::FullDiskAndData) {
                let mut data_files = self.data_files.lock().await;
                refresh_tracked_data_files(&mut session, &mut data_files);
            }

            let fast_snapshot = match &mode {
                RefreshMode::FastForUri(uri) => {
                    let prev = self.snapshot.lock().await.clone();
                    try_fast_update_snapshot(&mut session, &prev, uri, &documents)
                }
                RefreshMode::FullDisk | RefreshMode::FullDiskAndData => None,
            };

            match fast_snapshot {
                Some(snap) => snap,
                None => build_snapshot(&mut session, workspace_root.as_deref(), &documents),
            }
        };

        let mut published: HashMap<Url, Vec<Diagnostic>> = documents
            .keys()
            .map(|uri| (uri.clone(), Vec::new()))
            .collect();
        for uri in self.reported.lock().await.iter() {
            published.entry(uri.clone()).or_default();
        }

        for diag in new_snapshot.analysis.diagnostics() {
            if let Some(file) = new_snapshot.files.get(&diag.module) {
                let phase = match diag.phase() {
                    DiagnosticPhase::Parse => "parse",
                    DiagnosticPhase::Type => "type",
                };
                published.entry(file.uri.clone()).or_default().push(Diagnostic {
                    range: to_lsp_range(&file.lines, &file.source, diag.span()),
                    severity: Some(DiagnosticSeverity::ERROR),
                    source: Some(format!("notc:{phase}")),
                    message: diag.message(),
                    ..Default::default()
                });
            }
        }

        *self.reported.lock().await = published
            .iter()
            .filter(|(_, diags)| !diags.is_empty())
            .map(|(uri, _)| uri.clone())
            .collect();
        *self.snapshot.lock().await = Arc::new(new_snapshot);

        for (uri, diagnostics) in published {
            let version = documents.get(&uri).map(|document| document.version);
            self.client
                .publish_diagnostics(uri, diagnostics, version)
                .await;
        }
    }
}

fn try_fast_update_snapshot(
    session: &mut WorkspaceSession,
    prev: &WorkspaceSnapshot,
    uri: &Url,
    documents: &HashMap<Url, OpenDocument>,
) -> Option<WorkspaceSnapshot> {
    let rel = prev.uri_to_rel.get(uri)?;
    let prev_file = prev.files.get(rel)?;
    let doc = documents.get(uri)?;

    // Check if the edited file's outgoing import / document-link graph changed,
    // or if a previously-missing target file has since appeared on disk.
    let new_refs = extract_file_refs(rel, &doc.source);
    if new_refs != prev_file.refs
        || new_refs
            .iter()
            .any(|r| !prev.files.contains_key(r) && prev.vroot.join(r).is_file())
    {
        return None;
    }

    // Ensure every other open document is also reflected in memory (handles
    // coalesced edits across multiple documents).
    let mut files = prev.files.clone();
    for (open_uri, open_doc) in documents {
        let open_rel = prev.uri_to_rel.get(open_uri)?;
        let entry = files.get_mut(open_rel)?;
        if entry.source.as_ref() != open_doc.source.as_ref() {
            let open_refs = if open_uri == uri {
                new_refs.clone()
            } else {
                extract_file_refs(open_rel, &open_doc.source)
            };
            if open_refs != entry.refs {
                return None;
            }
            session.set_file(open_rel, Arc::clone(&open_doc.source));
            entry.source = Arc::clone(&open_doc.source);
            entry.lines = session
                .line_index(open_rel)
                .unwrap_or_else(|| Arc::new(LineIndex::new(&open_doc.source)));
        }
    }

    let analysis = session.analyze_all();
    Some(WorkspaceSnapshot {
        vroot: prev.vroot.clone(),
        analysis,
        files,
        uri_to_rel: prev.uri_to_rel.clone(),
    })
}

fn build_snapshot(
    session: &mut WorkspaceSession,
    workspace_root: Option<&Path>,
    documents: &HashMap<Url, OpenDocument>,
) -> WorkspaceSnapshot {
    let mut overlays: Vec<(PathBuf, String)> = Vec::new();
    let mut extra_virtual: Vec<(String, String)> = Vec::new();
    let mut uri_by_fs: HashMap<PathBuf, Url> = HashMap::new();
    let mut uri_by_virtual: HashMap<String, Url> = HashMap::new();

    for (uri, doc) in documents {
        match uri.to_file_path() {
            Ok(path) => {
                uri_by_fs.insert(path.clone(), uri.clone());
                overlays.push((path, doc.source.to_string()));
            }
            Err(()) => {
                let rel = uri.path().trim_start_matches('/').to_owned();
                if !rel.is_empty() {
                    uri_by_virtual.insert(rel.clone(), uri.clone());
                    extra_virtual.push((rel, doc.source.to_string()));
                }
            }
        }
    }

    let mut engine = Engine::fs().with_overlays(overlays);
    for (rel, src) in extra_virtual {
        engine = engine.with_virtual_overlay(rel, src);
    }
    let (vroot, loaded) = engine.load_workspace_sources_with_root(workspace_root, true);

    session.sync_source_files(
        loaded
            .iter()
            .map(|item| (item.virtual_path.as_str(), Arc::clone(&item.source))),
    );
    let analysis = session.analyze_all();

    let mut files: HashMap<String, LoadedFile> = HashMap::with_capacity(loaded.len());
    let mut uri_to_rel: HashMap<Url, String> = HashMap::with_capacity(loaded.len());

    for item in loaded {
        let uri = uri_by_fs
            .get(&item.path)
            .cloned()
            .or_else(|| uri_by_virtual.get(&item.virtual_path).cloned())
            .or_else(|| Url::from_file_path(&item.path).ok());
        let Some(uri) = uri else {
            continue;
        };
        let refs = extract_file_refs(&item.virtual_path, &item.source);
        uri_to_rel.insert(uri.clone(), item.virtual_path.clone());
        let lines = session
            .line_index(&item.virtual_path)
            .unwrap_or_else(|| Arc::new(LineIndex::new(&item.source)));
        files.insert(
            item.virtual_path,
            LoadedFile {
                uri,
                source: item.source,
                lines,
                refs,
            },
        );
    }

    WorkspaceSnapshot {
        vroot,
        analysis,
        files,
        uri_to_rel,
    }
}

fn extract_file_refs(rel: &str, source: &str) -> BTreeSet<String> {
    notist::engine::extract_file_refs(rel, source, true)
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

struct LspRenderHooks {
    doc_path: String,
    tags: BTreeMap<(String, String), String>,
    asset_base_url: Option<String>,
    math_mode: MathRenderMode,
}

impl RenderHooks for LspRenderHooks {
    fn web_component_tag(&self, custom: &CustomNode) -> Option<&str> {
        self.tags
            .get(&(custom.module.to_string(), custom.name.to_string()))
            .map(String::as_str)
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
        match self.math_mode {
            MathRenderMode::Raw => {
                let tag = if is_block { "div" } else { "span" };
                let _ = write!(
                    out,
                    "<{tag} class=\"notist-math\" data-math-block=\"{}\"",
                    if is_block { "true" } else { "false" }
                );
                write_common_attrs(attrs, false, out);
                out.push('>');
                out.push_str(&escape_text(expr));
                let _ = write!(out, "</{tag}>");
            }
            MathRenderMode::Html => {
                DefaultRenderHooks.render_math(expr, is_block, attrs, out);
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

fn to_lsp_symbol(sym: &NotcSymbol, source: &str, lines: &LineIndex) -> DocumentSymbol {
    #[allow(deprecated)]
    DocumentSymbol {
        name: sym.name.clone(),
        detail: sym.detail.clone(),
        kind: match sym.kind {
            NotcSymbolKind::Function => SymbolKind::FUNCTION,
            NotcSymbolKind::Method => SymbolKind::METHOD,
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
