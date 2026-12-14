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
pub mod json;
mod lexer;
mod markdown;
mod module;
mod parser;
pub mod path;
pub mod text;

pub use ast::{
    AttrExpr, BinaryOp, BlockPiece, DOC_ENTRY, Decl, Expr, ExprKind, Function, Import, ImportKind,
    ImportMember, InlinePiece, Method, Module, NamedField, Param, Program, Span, StructDecl,
    StructKind, StructLiteralField, TableAlign, TupleField, Type, TypeMatchArm, TypeParam,
    TypePattern, UnaryOp, WhereExpr, WhereExprKind,
};
pub use builtin::BuiltinFn;
pub use check::{
    CheckedProgram, Diagnostic, TypeError, check, format_type, format_type_error,
};
pub use content::{
    Attrs, Block, BlockKind, BlockNode, CustomNode, CustomValue, Inline, InlineKind, InlineNode,
};
pub use data::{Data, DataHost, JsonValue, NoDataHost, StructFields, StructValue, TypeId};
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
    ReplacementSpec, WidgetValue, check_parsed_modules, check_project, eval_expr,
    format_replacement_error, normalize_path, resolve_import_path,
};
pub use parser::{
    ParseResult, parse, parse_document, parse_expr, parse_file, parse_file_with_frontends,
};
pub use path::{PathError, ResourcePath, validate_path_literal};
pub use text::{LineIndex, Utf16OffsetMap, Utf16Position, Utf16Range, heading_slug};
