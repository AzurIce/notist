//! Core Notist language engine, content IR, resource abstraction, and build
//! observation facade.
//!
//! External Rust and WASM consumers only need to depend on this crate:
//! - Default features (`fs`, `parallel`): full native engine with filesystem
//!   loading and parallel execution.
//! - `default-features = false`: pure in-memory / WASM-compatible engine.

pub use notist_observe as progress;
pub use notist_observe::timings;

pub mod discover;
pub mod engine;
pub mod execution;
pub mod inputs;
#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
pub mod manifest;
#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
pub mod packages;
#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
pub mod project;
pub mod publish;
pub mod query;
pub mod resources;
pub mod session;

#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
pub use discover::discover_workspace_sources;
pub use discover::{
    DiscoverOptions, discover_sources_with_resources, is_default_ignored_name,
    is_workspace_source_path,
};

#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
pub use engine::FsDataHost;
pub use engine::{
    Analysis, CompileError, Compiled, CompiledDoc, Diagnostic, Engine, Error, EvalError,
    LoadedSource, PreparedFn, ReplacementEndpoint, ReplacementRule, ResolvedReplacement,
    ResourcesDataHost,
};
pub use execution::Executor;
pub use inputs::{InputError, InputRead};
pub use notist_core::ide::{
    CompletionCandidate, CompletionKind, DefinitionTarget, DocumentSummary, DocumentSymbol,
    HoverInfo, LinkWarning, ParameterHelp, SEMANTIC_MOD_DECLARATION, SEMANTIC_MOD_DEFAULT_LIBRARY,
    SemanticToken, SemanticTokenKind, SharedIdeModules, SignatureHelpInfo, SingleDocAnalysis,
    StaticLink, StaticPath, SymbolKind, WorkspaceAnalysis, check_document_images,
    check_document_links, check_document_links_with_extensions,
    check_document_links_with_workspace, check_document_paths, check_document_paths_with_context,
    extract_document_summary, is_valid_anchor_id, is_valid_ident, relative_posix_path,
    resolve_local_link_target, summarize_source,
};
pub use session::{
    CodeActionSuggestion, DiagnosticSeverity, DocumentWidgets, EvaluatedDocument, EvaluatedWidget,
    InspectDiagnostic, InspectDiagnosticPhase, InspectOptions, InspectedDocument,
    PrepareRenameInfo, ReferenceLocation, TextReplacement, WorkspaceDiagnostic,
    WorkspaceDiagnosticKind, WorkspaceSession, WorkspaceSymbolItem, is_inside_path_literal,
    is_inside_path_or_link_completion,
};
pub use notist_core::wire;
pub use notist_core::{
    Attrs, Block, BlockKind, BlockNode, ComponentOverride, CoreDiagnostic, CustomNode, CustomValue,
    DOCUMENT_FRONTEND_EXTENSIONS, Data, DataHost, DiagnosticPhase, DocumentFrontend,
    EXP_AGENTS_REL_PATH, EXP_AGENTS_SOURCE, EditorDecor, EditorDecorKind, EditorDocument,
    EditorFrontend, EvalLimits, FileTree, FromValue, Inline, InlineKind, InlineNode, IntoArgs,
    LineIndex, LinkKind, LoadedPackageGraph, MemoryFileTree, ModuleOrigin, NoDataHost, Package,
    PackageId, PackageImportContext, PackageManifest, PackageResolver, PathError, ReplacementError,
    ReplacementSpec, ResolveError, ResolvedImport, ResourcePath, ResourceRoot, Span, StructFields,
    StructValue, TaskCheckbox, TypeId, Utf16OffsetMap, Utf16Position, Utf16Range, VIEW_LIB_REL_PATH,
    VIEW_LIB_SOURCE, Value, WidgetSlot, WidgetSlotKind, WidgetValue, WikiLinkResolution,
    core_notist_modules, exp_agents_human_type_id, exp_agents_note_type_id,
    exp_agents_readonly_type_id, format_wikilink_ambiguity_message, has_document_extension,
    has_document_extension_in, heading_slug, is_canonical_package_module, is_document_extension,
    is_document_extension_in, load_package_graph, load_package_graph_with_notist_modules,
    matches_segment_suffix, normalize_git_url, normalize_relative_path, notist_virtual_package,
    package_slug, resolve_document_anchor, resolve_package_subpath, resolve_wikilink_target,
    resolve_wikilink_target_with_extensions, shortest_unique_wikilink,
    shortest_unique_wikilink_with_extensions, split_wikilink_raw, strip_document_extension,
    strip_document_extension_with, validate_canonical_rel, validate_git_ref_name, validate_git_url,
    validate_path_literal, view_type_id,
};
pub use publish::{
    PublishOwner, PublishPlan, encode_url_path, js_string_literal, percent_decode_path,
    percent_encode_segment, relative_posix_specifier,
};
pub use resources::{
    FsResources, MAX_READ_BYTES, MemoryResources, OverlayResources, ResourceError, Resources,
};
#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
pub use project::{ProjectContext, ProjectKey};
#[cfg(all(feature = "fs", not(target_arch = "wasm32")))]
pub use resources::{RootedDir, RootedIoError};
