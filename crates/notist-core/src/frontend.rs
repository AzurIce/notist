//! Pluggable document frontend boundary and fine-grained one-way embedded code API.
//!
//! `notist-core`'s AST IR (`BlockPiece` / `InlinePiece` / `Module`) and content model
//! (`Block` / `Inline`) are strictly frontend-agnostic. Markdown (`.md` / `.markdown`)
//! is shipped as the built-in default [`DocumentFrontend`] ([`MarkdownFrontend`]),
//! and any other markup language can plug in by implementing [`DocumentFrontend`]
//! and lowering its AST into a standard [`Module`] exporting synthetic `fn __doc__() -> Block`.

use crate::ast::{
    AttrExpr, BlockPiece, DOC_ENTRY, Decl, Expr, ExprKind, Function, Import, Module, Span, Type,
};
use crate::attrs::attach_block_attrs;
use crate::lexer::ParseDiagnostic;
use crate::parser::{
    ParseResult, parse_embedded_attr_expr, parse_embedded_expr, parse_embedded_import,
    parse_embedded_postfix,
};

pub use crate::markdown::{MarkdownFrontend, parse_markdown_document};

/// A pluggable document-level markup frontend that parses source text into a
/// standard `notist_core::Module` AST (with any `Decl::Import`s plus `fn __doc__() -> Block`).
pub trait DocumentFrontend: Send + Sync {
    /// File extensions (without leading dot, e.g. `["md", "markdown"]`) handled by this frontend.
    fn extensions(&self) -> &[&str];

    /// Parse a document into a `notist_core::Module` AST with exact source spans.
    fn parse_document(&self, source: &str) -> ParseResult;
}

/// Package a frontend's parsed imports, optional document-level attributes, and
/// top-level block pieces into a standard `notist_core::Module` exporting `fn __doc__() -> Block`.
///
/// Wraps the root body in `ExprKind::Document` so document-level `@!` metadata
/// is always isolated from single-block root `@` attributes (even when empty).
/// Runs the unified AST-level attribute attachment pass so `@...` annotations
/// attach identically across all [`DocumentFrontend`] implementations.
pub fn build_document_module(
    mut declarations: Vec<Decl>,
    doc_attrs: Vec<AttrExpr>,
    blocks: Vec<BlockPiece>,
    body_span: Span,
    full_len: u32,
    diagnostics: &mut Vec<ParseDiagnostic>,
) -> Module {
    let blocks = attach_block_attrs(blocks, diagnostics);
    let inner_body = Expr::new(ExprKind::BlockLiteral(blocks), body_span);
    let body_expr = Expr::new(
        ExprKind::Document {
            attrs: doc_attrs,
            body: Box::new(inner_body),
        },
        Span::new(0, full_len),
    );
    declarations.push(Decl::Function(Function {
        name: DOC_ENTRY.to_owned(),
        name_span: Span::new(0, 0),
        type_params: Vec::new(),
        parameters: Vec::new(),
        default_slot: None,
        returns: Type::Block,
        where_clause: None,
        body: Some(body_expr),
        span: Span::new(0, full_len),
    }));
    Module { declarations }
}

/// Fine-grained one-way parsing hooks exposed to [`DocumentFrontend`]
/// implementations so they can embed `#import`, `#call(...)`, `#(...)`, and
/// `@...` / `@!...` annotations without any circular dependency.
pub mod embedded {
    use super::*;

    /// Parse an `import ...` directive (without leading `#`; trailing `;` optional).
    pub fn parse_import(
        slice: &str,
        base_offset: usize,
        diagnostics: &mut Vec<ParseDiagnostic>,
    ) -> Option<Import> {
        parse_embedded_import(slice, base_offset, diagnostics)
    }

    /// Parse a postfix expression (`ident`, `ns.fn(...)`, `fn[body]`, etc., without leading `#`).
    /// Returns `(expr, bytes_consumed)`.
    pub fn parse_postfix(
        slice: &str,
        base_offset: usize,
        diagnostics: &mut Vec<ParseDiagnostic>,
    ) -> Option<(Expr, usize)> {
        parse_embedded_postfix(slice, base_offset, 0, diagnostics)
    }

    /// Parse a parenthesized expression `(...)` (without leading `#`).
    /// Returns `(expr, bytes_consumed)`.
    pub fn parse_expr(
        slice: &str,
        base_offset: usize,
        diagnostics: &mut Vec<ParseDiagnostic>,
    ) -> Option<(Expr, usize)> {
        parse_embedded_expr(slice, base_offset, 0, diagnostics)
    }

    /// Parse an element annotation (`@{ ... }`, `@Data { ... }`, `@Agent { ... }`,
    /// `@Tag(...)`, `@Wide`, `@meta.Wide`) starting at `at_pos` (`@`) inside `text`.
    pub fn parse_attr_expr(
        text: &str,
        at_pos: usize,
        base_offset: usize,
        declarative: bool,
        depth: usize,
        diagnostics: &mut Vec<ParseDiagnostic>,
    ) -> Option<AttrExpr> {
        let bytes = text.as_bytes();
        if at_pos >= bytes.len() || bytes[at_pos] != b'@' {
            return None;
        }
        let body = &text[at_pos + 1..];
        let at_span = Span::new((base_offset + at_pos) as u32, (base_offset + at_pos + 1) as u32);
        parse_embedded_attr_expr(
            body,
            base_offset + at_pos + 1,
            at_span,
            declarative,
            depth,
            diagnostics,
        )
    }

    /// Parse a document annotation (`@!{ ... }`, `@!Data { ... }`, `@!Agent { ... }`,
    /// `@!Tag(...)`, `@!Wide`, `@!meta.Wide`) starting at `at_pos` (`@!`) inside `text`.
    pub fn parse_doc_attr_expr(
        text: &str,
        at_pos: usize,
        base_offset: usize,
        declarative: bool,
        depth: usize,
        diagnostics: &mut Vec<ParseDiagnostic>,
    ) -> Option<AttrExpr> {
        let bytes = text.as_bytes();
        if at_pos + 1 >= bytes.len() || bytes[at_pos] != b'@' || bytes[at_pos + 1] != b'!' {
            return None;
        }
        let body = &text[at_pos + 2..];
        let at_span = Span::new((base_offset + at_pos) as u32, (base_offset + at_pos + 2) as u32);
        parse_embedded_attr_expr(
            body,
            base_offset + at_pos + 2,
            at_span,
            declarative,
            depth,
            diagnostics,
        )
    }
}
