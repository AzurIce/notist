//! Standalone implementation of the Notist `.not` language and frontend-agnostic content IR.
//!
//! Programs can be parsed from `.not` code modules and `.md` documents (or any
//! custom [`DocumentFrontend`]), checked as a single module or an explicit
//! in-memory multi-file module graph, and lowered by entry reachability before
//! evaluation; no document host or filesystem IO is required.

pub mod ast;
mod attrs;
mod builtin;
mod check;
pub mod content;
pub mod data;
pub mod editor;
mod eval;
pub mod frontend;
pub mod ide;
mod lexer;
mod markdown;
mod module;
pub mod package;
mod parser;
pub mod path;
pub mod text;
pub mod wikilink;
#[cfg(feature = "serde")]
pub mod wire;

pub use ast::{
    AttrExpr, BinaryOp, BlockPiece, Constant, DOC_ENTRY, Decl, Expr, ExprKind, Function, Import,
    ImportKind, ImportMember, InlinePiece, LinkKind, ListItemPiece, Method, Module, NamedField,
    Param, Program, Span, StructDecl, StructKind, StructLiteralField, TableAlign, TupleField, Type,
    TypeMatchArm, TypeParam, TypePattern, UnaryOp, WhereExpr, WhereExprKind,
};
pub use builtin::BuiltinFn;
pub use check::{
    CheckedProgram, Diagnostic, TypeError, check, format_type, format_type_error,
};
pub use content::{
    Attrs, Block, BlockKind, BlockNode, CustomNode, CustomValue, Inline, InlineKind, InlineNode,
};
pub use data::{Data, DataHost, NoDataHost, StructFields, StructValue, TypeId};
pub use editor::{
    EditorDecor, EditorDecorKind, EditorDocument, EditorFrontend, TaskCheckbox, WidgetSlot,
    WidgetSlotKind,
};
pub use eval::{EvalLimits, ExecutionError, FromValue, FunctionValue, IntoArgs, Value};
pub use frontend::{
    DocumentFrontend, MarkdownFrontend, build_document_module, embedded, parse_markdown_document,
};
pub use lexer::ParseDiagnostic;
pub use markdown::parse_markdown_editor_decor;
pub use module::{
    CheckedDocument, CheckedProject, CoreDiagnostic, DiagnosticPhase, DocumentError,
    ProjectDiagnostic, ProjectDiagnosticKind, ReplacementError, ReplacementErrorKind,
    ReplacementSpec, WidgetValue, check_parsed_modules, check_parsed_modules_with_context,
    check_project, check_project_with_context, eval_expr, format_replacement_error,
    normalize_module_key, normalize_path, resolve_import_path,
};
pub use package::{
    ComponentOverride, EXP_AGENTS_REL_PATH, EXP_AGENTS_SOURCE, FileTree, LoadedPackageGraph,
    MemoryFileTree, ModuleOrigin, Package, PackageId, PackageImportContext, PackageManifest,
    PackageResolver, ResolveError, ResolvedImport, VIEW_LIB_REL_PATH, VIEW_LIB_SOURCE,
    core_notist_modules, exp_agents_human_type_id, exp_agents_note_type_id,
    exp_agents_readonly_type_id, fnv1a_64, is_canonical_package_module, load_package_graph,
    load_package_graph_with_notist_modules, normalize_git_url, notist_virtual_package,
    package_slug, resolve_package_subpath, sanitize_slug_part, validate_git_ref_name,
    validate_git_url, view_type_id,
};
pub use parser::{
    ParseResult, parse, parse_document, parse_expr, parse_file, parse_file_with_frontends,
};
pub use path::{
    PathError, ResourcePath, ResourceRoot, normalize_relative_path, validate_canonical_rel,
    validate_path_literal,
};
pub use text::{LineIndex, Utf16OffsetMap, Utf16Position, Utf16Range, heading_slug};
pub use wikilink::{
    DOCUMENT_FRONTEND_EXTENSIONS, WikiLinkResolution, format_wikilink_ambiguity_message,
    has_document_extension, has_document_extension_in, is_document_extension,
    is_document_extension_in, matches_segment_suffix, resolve_document_anchor,
    resolve_wikilink_target, resolve_wikilink_target_with_extensions, shortest_unique_wikilink,
    shortest_unique_wikilink_with_extensions, split_wikilink_raw, strip_document_extension,
    strip_document_extension_with,
};
