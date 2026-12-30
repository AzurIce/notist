//! Pure in-memory IDE / LSP semantic analysis layer for `.not` modules and
//! `.not` documents.
//!
//! Designed to be error-tolerant: even when files contain syntax errors,
//! missing imports, or partial expressions while typing, all valid symbols,
//! hovers, go-to-definition targets, and type-aware completions remain queryable.

use crate::ast::{
    AttrExpr, BinaryOp, BlockPiece, DOC_ENTRY, Decl, Expr, ExprKind, Function, Import, ImportKind,
    InlinePiece, LinkKind, Method, Module, Span, StructDecl, StructKind, Type, UnaryOp, WhereExpr,
    WhereExprKind,
};
use crate::builtin::{builtin_methods_for_type, notist_builtins};
use crate::check::{
    Binding, CheckedDecl, CheckedStruct, DeclId, FunctionSig, InstanceKey, InterfaceView,
    MethodSig, ModuleId, ModuleScope, SemanticSink, SharedLowered, StructId, StructSig,
    StructSigKind, TypeError, check_module_bodies_with_sink, format_type,
    specialize_document_against_shared, specialize_roots, substitute_type,
};
use crate::data::TypeId;
use crate::lexer::{TokenKind, lex_with_comments};
use crate::module::{
    ProjectDiagnostic, ProjectDiagnosticKind, analyze_shared_modules_with_context,
    bind_standalone_document, normalize_module_key, normalize_path, parse_mounted_notist_modules,
    resolve_import_path, resolve_module_graph,
};
use crate::package::PackageImportContext;
use crate::parser::parse_file_with_frontends;
use crate::path::ResourcePath;
use crate::text::heading_slug;
use crate::wikilink::{
    DOCUMENT_FRONTEND_EXTENSIONS, WikiLinkResolution, format_wikilink_ambiguity_message,
    has_document_extension_in, percent_decode_utf8, resolve_document_anchor,
    resolve_wikilink_target, resolve_wikilink_target_with_extensions, split_wikilink_raw,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

pub use crate::ast::LinkKind as StaticLinkKind;
pub use crate::module::DiagnosticPhase;
pub use crate::wikilink::{
    DOCUMENT_FRONTEND_EXTENSIONS as WIKILINK_DOCUMENT_EXTENSIONS,
    is_document_extension, is_document_extension_in, matches_segment_suffix,
    shortest_unique_wikilink, shortest_unique_wikilink_with_extensions, strip_document_extension,
    strip_document_extension_with,
};

/// Alias for the unified core diagnostic (`ProjectDiagnostic`).
pub type IdeDiagnostic = ProjectDiagnostic;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind {
    Constant,
    Function,
    Method,
    Struct,
    Heading,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentSymbol {
    pub name: String,
    pub detail: Option<String>,
    pub kind: SymbolKind,
    pub span: Span,
    pub selection_span: Span,
    pub children: Vec<DocumentSymbol>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoverInfo {
    pub span: Span,
    pub contents: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefinitionTarget {
    pub module: String,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionKind {
    Function,
    Method,
    Variable,
    Module,
    Keyword,
    Type,
    File,
    Anchor,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionCandidate {
    pub label: String,
    pub kind: CompletionKind,
    pub detail: Option<String>,
    pub replace_span: Span,
}

/// A static local or external link extracted from a document's AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticLink {
    pub target: String,
    pub span: Span,
    pub kind: LinkKind,
}

/// A static `p"..."` path literal extracted from a `.md` document or `.not` module AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticPath {
    pub raw: String,
    pub span: Span,
}

/// Lightweight per-file structural summary extracted directly from a parsed AST
/// without evaluating the document. Used for full-vault indexing, broken-link
/// checking, cross-document anchor resolution, and document outlines.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocumentSummary {
    /// Normalized resolved paths of `#import` / `import` declarations.
    pub imports: Vec<String>,
    /// Nested heading outline (`.md`) or function/method declarations (`.not`).
    pub outline: Vec<DocumentSymbol>,
    /// Static anchor IDs (explicit `@(id)` + auto-generated `heading_slug`s) mapped
    /// to their owning block/heading span.
    pub anchors: BTreeMap<String, Span>,
    /// Explicit `@(id: "...")` attribute entry spans (covering `id: "..."`) for
    /// exact anchor rename refactoring.
    pub explicit_anchor_spans: BTreeMap<String, Span>,
    /// Static links appearing in the document body (dynamic expressions skipped).
    pub links: Vec<StaticLink>,
    /// Static embedded images appearing in the document body (dynamic expressions skipped).
    pub images: Vec<StaticLink>,
    /// Static `p"..."` path literals appearing anywhere in the module/document.
    pub paths: Vec<StaticPath>,
}

/// Warning emitted for a broken local link or missing `#anchor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkWarning {
    pub span: Span,
    pub target: String,
    pub message: String,
}

/// Single parameter label inside a [`SignatureHelpInfo`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParameterHelp {
    pub label: String,
}

/// Active function/method call signature hint returned for `textDocument/signatureHelp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureHelpInfo {
    pub label: String,
    pub parameters: Vec<ParameterHelp>,
    pub active_parameter: u32,
}

/// Semantic token classification aligned with standard LSP semantic token types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum SemanticTokenKind {
    Keyword = 0,
    Type = 1,
    Function = 2,
    Method = 3,
    Namespace = 4,
    Parameter = 5,
    Variable = 6,
    String = 7,
    Number = 8,
    Comment = 9,
    Operator = 10,
    Path = 11,
}

pub const SEMANTIC_MOD_DECLARATION: u32 = 1 << 0;
pub const SEMANTIC_MOD_DEFAULT_LIBRARY: u32 = 1 << 1;

/// Byte-span semantic highlight token for a `.not` module or `.md` document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SemanticToken {
    pub span: Span,
    pub kind: SemanticTokenKind,
    pub modifiers: u32,
}

/// Extract a lightweight [`DocumentSummary`] from a single file's source text.
pub fn summarize_source(path: &str, source: &str) -> DocumentSummary {
    let norm = normalize_module_key(path).unwrap_or_else(|| path.to_owned());
    let parsed = parse_file_with_frontends(&norm, source, &[]);
    extract_document_summary(&norm, &parsed.program.root)
}

/// Extract a lightweight [`DocumentSummary`] from an already-parsed [`Module`].
pub fn extract_document_summary(norm_path: &str, module: &Module) -> DocumentSummary {
    extract_document_summary_with_context(norm_path, module, &PackageImportContext::default())
}

/// Extract a lightweight [`DocumentSummary`] from an already-parsed [`Module`]
/// using `import_context` for package-aware import target resolution.
pub fn extract_document_summary_with_context(
    norm_path: &str,
    module: &Module,
    import_context: &PackageImportContext,
) -> DocumentSummary {
    let is_doc = !norm_path.ends_with(".not");
    let mut imports = Vec::new();
    let mut outline = Vec::new();
    let mut anchors = BTreeMap::new();
    let mut explicit_anchor_spans = BTreeMap::new();
    let mut links = Vec::new();
    let mut images = Vec::new();
    let mut paths = Vec::new();

    for decl in &module.declarations {
        match decl {
            Decl::Import(import) => {
                if let Ok(target) = import_context.resolve_import(norm_path, &import.path) {
                    imports.push(target);
                }
            }
            Decl::Constant(c) => {
                collect_expr_paths(&c.value, &mut paths);
                outline.push(DocumentSymbol {
                    name: c.name.clone(),
                    detail: c.ty.as_ref().map(format_type),
                    kind: SymbolKind::Constant,
                    span: c.span,
                    selection_span: c.name_span,
                    children: vec![],
                });
            }
            Decl::Function(func) => {
                for param in &func.parameters {
                    if let Some(def) = &param.default {
                        collect_expr_paths(def, &mut paths);
                    }
                }
                if let Some(slot) = &func.default_slot
                    && let Some(def) = &slot.default
                {
                    collect_expr_paths(def, &mut paths);
                }
                if let Some(body) = &func.body {
                    collect_expr_paths(body, &mut paths);
                }
                if is_doc && func.name == DOC_ENTRY {
                    if let Some(body) = &func.body {
                        extract_document_outline_and_links(
                            body,
                            &mut outline,
                            &mut anchors,
                            &mut explicit_anchor_spans,
                            &mut links,
                            &mut images,
                        );
                    }
                } else {
                    outline.push(DocumentSymbol {
                        name: func.name.clone(),
                        detail: Some(format_function_signature(func)),
                        kind: SymbolKind::Function,
                        span: func.span,
                        selection_span: func.name_span,
                        children: Vec::new(),
                    });
                }
            }
            Decl::Method(method) => {
                for param in &method.parameters {
                    if let Some(def) = &param.default {
                        collect_expr_paths(def, &mut paths);
                    }
                }
                collect_expr_paths(&method.body, &mut paths);
                outline.push(DocumentSymbol {
                    name: format!("{}.{}", format_type(&method.receiver_type), method.name),
                    detail: Some(format_method_signature(method)),
                    kind: SymbolKind::Method,
                    span: method.span,
                    selection_span: method.name_span,
                    children: Vec::new(),
                });
            }
            Decl::Struct(st) => {
                match &st.kind {
                    StructKind::Unit => {}
                    StructKind::Tuple(fields) => {
                        for f in fields {
                            if let Some(def) = &f.default {
                                collect_expr_paths(def, &mut paths);
                            }
                        }
                    }
                    StructKind::Named(fields) => {
                        for f in fields {
                            if let Some(def) = &f.default {
                                collect_expr_paths(def, &mut paths);
                            }
                        }
                    }
                }
                outline.push(DocumentSymbol {
                    name: st.name.clone(),
                    detail: Some(format_struct_signature(st)),
                    kind: SymbolKind::Struct,
                    span: st.span,
                    selection_span: st.name_span,
                    children: Vec::new(),
                });
            }
        }
    }

    DocumentSummary {
        imports,
        outline,
        anchors,
        explicit_anchor_spans,
        links,
        images,
        paths,
    }
}

/// Resolve a static link target (relative path + optional `#anchor`) against
/// `from_path`, returning `Some((normalized_target_path, optional_decoded_anchor))`
/// for local targets or `None` for external URLs.
pub fn resolve_local_link_target(
    from_path: &str,
    target: &str,
) -> Option<Result<(String, Option<String>), String>> {
    resolve_local_target_with_kind(from_path, target, "link")
}

fn resolve_local_target_with_kind(
    from_path: &str,
    target: &str,
    kind: &str,
) -> Option<Result<(String, Option<String>), String>> {
    if target.starts_with("//")
        || target
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("")
            .contains(':')
    {
        return None;
    }
    let (before, raw_anchor) = target
        .split_once('#')
        .map_or((target, None), |(p, a)| (p, Some(a)));
    let (raw_path, _query) = before
        .split_once('?')
        .map_or((before, None), |(p, q)| (p, Some(q)));
    let decoded_path = match percent_decode_utf8(raw_path) {
        Ok(p) => p,
        Err(()) => return Some(Err(format!("invalid UTF-8 in {kind} path"))),
    };
    if decoded_path.contains(['\\', '\0']) {
        return Some(Err(format!("invalid local {kind} path")));
    }
    let target_rel = if decoded_path.is_empty() {
        normalize_path(from_path).unwrap_or_else(|| from_path.to_owned())
    } else if let Some(stripped) = decoded_path.strip_prefix('/') {
        match normalize_path(stripped) {
            Some(p) => p,
            None => {
                return Some(Err(format!(
                    "{kind} `{target}` escapes the workspace root"
                )));
            }
        }
    } else {
        match resolve_import_path(from_path, &decoded_path) {
            Ok(p) => p,
            Err(_) => {
                return Some(Err(format!(
                    "{kind} `{target}` escapes the workspace root"
                )));
            }
        }
    };
    let anchor = match raw_anchor.filter(|a| !a.is_empty()) {
        Some(a) => match percent_decode_utf8(a) {
            Ok(decoded) => Some(decoded),
            Err(()) => return Some(Err("invalid UTF-8 in anchor".into())),
        },
        None => None,
    };
    Some(Ok((target_rel, anchor)))
}

/// Validate all static links in `from_path` against known document anchors and
/// workspace file existence, emitting warnings for broken links, ambiguous
/// WikiLinks, or missing anchors.
pub fn check_document_links<'a>(
    from_path: &str,
    links: &[StaticLink],
    doc_anchors: impl Fn(&str) -> Option<&'a BTreeMap<String, Span>>,
    file_exists: impl Fn(&str) -> bool,
) -> Vec<LinkWarning> {
    check_document_links_with_extensions(
        from_path,
        links,
        &[],
        DOCUMENT_FRONTEND_EXTENSIONS,
        doc_anchors,
        file_exists,
    )
}

/// Workspace-aware version of [`check_document_links`] using `workspace_files`
/// for frontend-agnostic extensionless shortest-unique-suffix WikiLink resolution.
pub fn check_document_links_with_workspace<'a>(
    from_path: &str,
    links: &[StaticLink],
    workspace_files: &[String],
    doc_anchors: impl Fn(&str) -> Option<&'a BTreeMap<String, Span>>,
    file_exists: impl Fn(&str) -> bool,
) -> Vec<LinkWarning> {
    check_document_links_with_extensions(
        from_path,
        links,
        workspace_files,
        DOCUMENT_FRONTEND_EXTENSIONS,
        doc_anchors,
        file_exists,
    )
}

/// Parameterized version of [`check_document_links_with_workspace`] accepting
/// an explicit list of registered document frontend extensions.
pub fn check_document_links_with_extensions<'a>(
    from_path: &str,
    links: &[StaticLink],
    workspace_files: &[String],
    doc_extensions: &[&str],
    doc_anchors: impl Fn(&str) -> Option<&'a BTreeMap<String, Span>>,
    file_exists: impl Fn(&str) -> bool,
) -> Vec<LinkWarning> {
    let mut warnings = Vec::new();
    for link in links {
        match link.kind {
            LinkKind::WikiLink => {
                match resolve_wikilink_target_with_extensions(
                    from_path,
                    &link.target,
                    workspace_files,
                    doc_extensions,
                ) {
                    WikiLinkResolution::Resolved { target, anchor } => {
                        if let Some(anchors) = doc_anchors(&target) {
                            if let Some(anchor_name) = anchor
                                && resolve_document_anchor(anchors, &anchor_name).is_none()
                            {
                                warnings.push(LinkWarning {
                                    span: link.span,
                                    target: link.target.clone(),
                                    message: format!(
                                        "missing anchor `{anchor_name}` in `{target}`"
                                    ),
                                });
                            }
                        } else if !file_exists(&target) {
                            warnings.push(LinkWarning {
                                span: link.span,
                                target: link.target.clone(),
                                message: format!(
                                    "broken wikilink `{}`: `{target}` not found",
                                    link.target
                                ),
                            });
                        }
                    }
                    WikiLinkResolution::Ambiguous {
                        candidates,
                        extension_collision,
                        ..
                    } => {
                        warnings.push(LinkWarning {
                            span: link.span,
                            target: link.target.clone(),
                            message: format_wikilink_ambiguity_message(
                                &link.target,
                                &candidates,
                                extension_collision,
                            ),
                        });
                    }
                    WikiLinkResolution::NotFound { anchor } => {
                        match resolve_wikilink_with_exists_fallback(
                            from_path,
                            &link.target,
                            doc_extensions,
                            &file_exists,
                        ) {
                            WikiLinkExistsFallback::Resolved(target_rel) => {
                                if let Some(anchors) = doc_anchors(&target_rel)
                                    && let Some(anchor_name) = anchor
                                    && resolve_document_anchor(anchors, &anchor_name).is_none()
                                {
                                    warnings.push(LinkWarning {
                                        span: link.span,
                                        target: link.target.clone(),
                                        message: format!(
                                            "missing anchor `{anchor_name}` in `{target_rel}`"
                                        ),
                                    });
                                }
                            }
                            WikiLinkExistsFallback::Ambiguous(candidates) => {
                                warnings.push(LinkWarning {
                                    span: link.span,
                                    target: link.target.clone(),
                                    message: format_wikilink_ambiguity_message(
                                        &link.target,
                                        &candidates,
                                        true,
                                    ),
                                });
                            }
                            WikiLinkExistsFallback::NotFound => {
                                warnings.push(LinkWarning {
                                    span: link.span,
                                    target: link.target.clone(),
                                    message: format!(
                                        "broken wikilink `{}`: target not found",
                                        link.target
                                    ),
                                });
                            }
                        }
                    }
                    WikiLinkResolution::Invalid(message) => {
                        warnings.push(LinkWarning {
                            span: link.span,
                            target: link.target.clone(),
                            message,
                        });
                    }
                }
            }
            LinkKind::Markdown => {
                let Some(resolved) =
                    resolve_local_target_with_kind(from_path, &link.target, "link")
                else {
                    continue;
                };
                let (target_rel, anchor) = match resolved {
                    Ok(pair) => pair,
                    Err(message) => {
                        warnings.push(LinkWarning {
                            span: link.span,
                            target: link.target.clone(),
                            message,
                        });
                        continue;
                    }
                };
                if let Some(anchors) = doc_anchors(&target_rel) {
                    if let Some(anchor_name) = anchor
                        && resolve_document_anchor(anchors, &anchor_name).is_none()
                    {
                        warnings.push(LinkWarning {
                            span: link.span,
                            target: link.target.clone(),
                            message: format!("missing anchor `{anchor_name}` in `{target_rel}`"),
                        });
                    }
                } else if !file_exists(&target_rel) {
                    warnings.push(LinkWarning {
                        span: link.span,
                        target: link.target.clone(),
                        message: format!(
                            "broken link `{}`: `{target_rel}` not found",
                            link.target
                        ),
                    });
                }
            }
        }
    }
    warnings
}

enum WikiLinkExistsFallback {
    Resolved(String),
    Ambiguous(Vec<String>),
    NotFound,
}

fn resolve_wikilink_with_exists_fallback(
    from_path: &str,
    raw_target: &str,
    doc_extensions: &[&str],
    file_exists: &impl Fn(&str) -> bool,
) -> WikiLinkExistsFallback {
    let (raw_path, _) = split_wikilink_raw(raw_target);
    if raw_path.is_empty() || raw_path.ends_with('/') {
        return WikiLinkExistsFallback::NotFound;
    }
    let candidate_bases: Vec<String> = if let Some(stripped) = raw_path.strip_prefix('/') {
        normalize_path(stripped).into_iter().collect()
    } else if raw_path.starts_with("./") || raw_path.starts_with("../") {
        resolve_import_path(from_path, raw_path).into_iter().collect()
    } else {
        let mut bases = Vec::new();
        if let Ok(rel) = resolve_import_path(from_path, raw_path) {
            bases.push(rel);
        }
        if let Some(root_rel) = normalize_path(raw_path)
            && !bases.contains(&root_rel)
        {
            bases.push(root_rel);
        }
        bases
    };

    for base in &candidate_bases {
        if file_exists(base) {
            return WikiLinkExistsFallback::Resolved(base.clone());
        }
        if !has_document_extension_in(base, doc_extensions) {
            let mut ext_matches = Vec::new();
            for ext in doc_extensions {
                let with_ext = format!("{base}.{ext}");
                if file_exists(&with_ext) && !ext_matches.contains(&with_ext) {
                    ext_matches.push(with_ext);
                }
            }
            match ext_matches.len() {
                0 => {}
                1 => return WikiLinkExistsFallback::Resolved(ext_matches.remove(0)),
                _ => {
                    ext_matches.sort();
                    return WikiLinkExistsFallback::Ambiguous(ext_matches);
                }
            }
        }
    }
    WikiLinkExistsFallback::NotFound
}

/// Validate all static embedded images in `from_path` against workspace file
/// existence, emitting issues for missing or invalid local image targets.
pub fn check_document_images(
    from_path: &str,
    images: &[StaticLink],
    file_exists: impl Fn(&str) -> bool,
) -> Vec<LinkWarning> {
    let mut issues = Vec::new();
    for image in images {
        let Some(resolved) = resolve_local_target_with_kind(from_path, &image.target, "image")
        else {
            continue;
        };
        let raw_path = image.target.split(['?', '#']).next().unwrap_or("");
        if raw_path.trim().is_empty() {
            issues.push(LinkWarning {
                span: image.span,
                target: image.target.clone(),
                message: "missing image target path".into(),
            });
            continue;
        }
        let (target_rel, _) = match resolved {
            Ok(pair) => pair,
            Err(message) => {
                issues.push(LinkWarning {
                    span: image.span,
                    target: image.target.clone(),
                    message,
                });
                continue;
            }
        };
        if !file_exists(&target_rel) {
            issues.push(LinkWarning {
                span: image.span,
                target: image.target.clone(),
                message: format!("missing image `{}`: `{target_rel}` not found", image.target),
            });
        }
    }
    issues
}

/// Validate all static `p"..."` path literals in `from_path` against workspace
/// file/directory existence, emitting issues for missing targets.
///
/// Lexical errors and root-escape errors are already diagnosed during parsing
/// and type-checking, so this function skips them to avoid duplicate diagnostics.
pub fn check_document_paths(
    from_path: &str,
    paths: &[StaticPath],
    path_exists: impl Fn(&str) -> bool,
) -> Vec<LinkWarning> {
    check_document_paths_with_context(
        from_path,
        paths,
        &PackageImportContext::default(),
        |resolved| path_exists(resolved.as_str()),
    )
}

/// Package-aware version of [`check_document_paths`] resolving each static
/// `p"..."` literal with [`ResourcePath::resolve_with_context`] and validating
/// existence via `path_exists(&ResourcePath)`.
pub fn check_document_paths_with_context(
    from_path: &str,
    paths: &[StaticPath],
    import_context: &PackageImportContext,
    path_exists: impl Fn(&ResourcePath) -> bool,
) -> Vec<LinkWarning> {
    let mut issues = Vec::new();
    for item in paths {
        if item.raw.is_empty() {
            continue;
        }
        let Ok(resolved) = ResourcePath::resolve_with_context(from_path, &item.raw, import_context)
        else {
            continue;
        };
        if resolved.is_root() {
            continue;
        }
        if !path_exists(&resolved) {
            issues.push(LinkWarning {
                span: item.span,
                target: item.raw.clone(),
                message: format!("missing path `{}`: `{resolved}` not found", item.raw),
            });
        }
    }
    issues
}

#[derive(Debug, Clone)]
struct DeclLocation {
    module: String,
    name_span: Span,
    signature: String,
}

#[derive(Debug, Clone)]
struct DefinitionLink {
    origin_span: Span,
    target_module: String,
    target_span: Span,
}

#[derive(Debug, Clone)]
struct LocalScopeEntry {
    scope_span: Span,
    name: String,
    ty: Type,
}

#[derive(Debug, Clone)]
struct ModuleIndex {
    source: String,
    is_document: bool,
    symbols: Vec<DocumentSymbol>,
    decl_name_spans: Vec<Span>,
    hovers: Vec<HoverInfo>,
    definitions: Vec<DefinitionLink>,
    local_defs: Vec<Span>,
    local_refs: Vec<(Span, Span)>,
    local_scopes: Vec<LocalScopeEntry>,
    expr_types: Vec<(Span, Type)>,
    semantic_tokens: Vec<SemanticToken>,
    scope: ModuleScope,
}

#[derive(Debug)]
pub struct WorkspaceAnalysis {
    diagnostics: Vec<IdeDiagnostic>,
    module_indices: HashMap<String, usize>,
    module_paths: Vec<String>,
    modules: Vec<ModuleIndex>,
    exports: Vec<HashMap<String, Binding>>,
    signatures: Vec<Vec<FunctionSig>>,
    structs: Vec<Vec<StructSig>>,
    decl_locations: Vec<Vec<DeclLocation>>,
    struct_locations: Vec<Vec<DeclLocation>>,
}

impl WorkspaceAnalysis {
    /// Analyze an explicit in-memory set of `(path, source)` files (`.not` and `.md`/`.markdown`).
    pub fn analyze(files: &[(&str, &str)]) -> Self {
        Self::analyze_with_frontends(files, &[])
    }

    /// Analyze an explicit in-memory set of `(path, source)` files with pluggable
    /// [`DocumentFrontend`](crate::DocumentFrontend)s (e.g. Markdown).
    pub fn analyze_with_frontends(
        files: &[(&str, &str)],
        frontends: &[&dyn crate::frontend::DocumentFrontend],
    ) -> Self {
        Self::analyze_with_context(files, frontends, &PackageImportContext::default())
    }

    /// Analyze an explicit in-memory set of `(path, source)` files with pluggable
    /// [`DocumentFrontend`](crate::DocumentFrontend)s and [`PackageImportContext`].
    pub fn analyze_with_context(
        files: &[(&str, &str)],
        frontends: &[&dyn crate::frontend::DocumentFrontend],
        import_context: &PackageImportContext,
    ) -> Self {
        let mut diagnostics: Vec<IdeDiagnostic> = Vec::new();
        let mut module_paths: Vec<String> = Vec::with_capacity(files.len() + 2);
        let mut sources: Vec<String> = Vec::with_capacity(files.len() + 2);
        let mut parsed_modules: Vec<Module> = Vec::with_capacity(files.len() + 2);
        let mut module_indices: HashMap<String, usize> = HashMap::with_capacity(files.len() + 2);

        for &(raw_path, source) in files {
            let path = normalize_module_key(raw_path).unwrap_or_else(|| raw_path.to_owned());
            if module_indices.contains_key(&path) {
                diagnostics.push(ProjectDiagnostic {
                    module: path.clone(),
                    kind: ProjectDiagnosticKind::Type {
                        declaration: "<module>".into(),
                        span: Span::DUMMY,
                        error: TypeError::DuplicateBinding(path),
                    },
                });
                continue;
            }
            let idx = module_paths.len();
            module_indices.insert(path.clone(), idx);
            let parsed = parse_file_with_frontends(&path, source, frontends);
            for diag in parsed.diagnostics {
                diagnostics.push(ProjectDiagnostic {
                    module: path.clone(),
                    kind: ProjectDiagnosticKind::Parse(diag),
                });
            }
            module_paths.push(path);
            sources.push(source.to_owned());
            parsed_modules.push(parsed.program.root);
        }

        let (mounted_notist, mounted_diags) = parse_mounted_notist_modules(import_context);
        diagnostics.extend(mounted_diags);
        let mut module_refs: Vec<&Module> =
            Vec::with_capacity(files.len() + mounted_notist.len());
        module_refs.extend(parsed_modules.iter());
        for (path, source, module) in &mounted_notist {
            if module_indices.contains_key(path) {
                continue;
            }
            let idx = module_paths.len();
            module_indices.insert(path.clone(), idx);
            module_paths.push(path.clone());
            sources.push(source.to_string());
            module_refs.push(module);
        }

        let count = module_refs.len();

        // Layer 1 (shared with `module::check_parsed_modules`): interface extraction,
        // import resolution, resilient topological ordering, and scope construction.
        let module_ids: HashMap<String, ModuleId> = module_indices
            .iter()
            .map(|(path, &idx)| (path.clone(), ModuleId(idx)))
            .collect();
        let graph = resolve_module_graph(module_paths, module_ids, &module_refs, import_context);
        let module_paths = graph.module_paths;
        let exports = graph.exports;
        let signatures = graph.signatures;
        let structs = graph.structs;
        let resolved_imports = graph.resolved_imports;
        let mut scopes: Vec<Option<ModuleScope>> = graph.scopes.into_iter().map(Some).collect();
        diagnostics.extend(graph.diagnostics);

        // IDE-only pass: extract declaration locations, document outlines, and anchor IDs.
        let mut decl_locations: Vec<Vec<DeclLocation>> = Vec::with_capacity(count);
        let mut struct_locations: Vec<Vec<DeclLocation>> = Vec::with_capacity(count);
        let mut doc_ids: HashMap<String, BTreeMap<String, Span>> = HashMap::new();
        let mut module_symbols: Vec<Vec<DocumentSymbol>> = Vec::with_capacity(count);

        for idx in 0..count {
            let module = module_refs[idx];
            let path = &module_paths[idx];
            let is_doc = !path.ends_with(".not");

            let (locs, slocs) = extract_decl_locations(path, module, &signatures[idx]);
            let summary = extract_document_summary_with_context(path, module, import_context);
            if is_doc {
                doc_ids.insert(path.clone(), summary.anchors);
            }
            decl_locations.push(locs);
            struct_locations.push(slocs);
            module_symbols.push(summary.outline);
        }

        // Layer 2: single-pass body type checking + semantic sink recording.
        let view = InterfaceView {
            module_paths: &module_paths,
            exports: &exports,
            signatures: &signatures,
            extra_signatures: None,
            structs: &structs,
            extra_structs: None,
            import_context: Some(import_context),
        };
        let mut checked_decls = Vec::with_capacity(count);
        let mut checked_structs = Vec::with_capacity(count);
        let mut sinks = Vec::with_capacity(count);
        let mut all_bodies_clean = true;
        for idx in 0..count {
            let scope = scopes[idx].as_ref().expect("every module has a scope");
            let (decls, mod_structs, body_diags, sink) = check_module_bodies_with_sink(
                &module_paths[idx],
                &sources[idx],
                module_refs[idx],
                scope,
                &view,
            );
            if !body_diags.is_empty() {
                all_bodies_clean = false;
            }
            for diag in body_diags {
                diagnostics.push(ProjectDiagnostic {
                    module: module_paths[idx].clone(),
                    kind: ProjectDiagnosticKind::Type {
                        declaration: diag.declaration,
                        span: diag.span,
                        error: diag.error,
                    },
                });
            }
            checked_decls.push(decls);
            checked_structs.push(mod_structs);
            sinks.push(sink);
        }

        // Check specialization-time `compile_error` / deferred `where` when bodies are clean.
        if all_bodies_clean {
            let mut mono_roots = Vec::new();
            for (m_idx, mod_decls) in checked_decls.iter().enumerate() {
                for (d_idx, decl) in mod_decls.iter().enumerate() {
                    if decl.type_params.is_empty() {
                        mono_roots.push((
                            format!("{m_idx}:{d_idx}"),
                            InstanceKey {
                                decl: DeclId {
                                    module: ModuleId(m_idx),
                                    index: d_idx,
                                },
                                type_args: Vec::new(),
                            },
                        ));
                    }
                }
            }
            if let Err(spec_errors) =
                specialize_roots(&checked_decls, &checked_structs, &mono_roots, &HashMap::new())
            {
                for (module_id, diag) in spec_errors {
                    let module = if module_id == ModuleId::NOTIST {
                        "notist".to_owned()
                    } else {
                        module_paths[module_id.0].clone()
                    };
                    diagnostics.push(ProjectDiagnostic {
                        module,
                        kind: ProjectDiagnosticKind::Type {
                            declaration: diag.declaration,
                            span: diag.span,
                            error: diag.error,
                        },
                    });
                }
            }
        }

        // Materialize per-module IDE indices directly from the checker's `SemanticSink`.
        let ws_files: Vec<String> = module_paths
            .iter()
            .filter(|p| !import_context.is_external_or_builtin_module(p))
            .cloned()
            .collect();
        let resolve_link =
            |from_path: &str, raw_target: &str, kind: LinkKind| -> Option<(String, Span)> {
                let (target_rel, anchor) = match kind {
                    LinkKind::Markdown => resolve_local_link_target(from_path, raw_target)?.ok()?,
                    LinkKind::WikiLink => {
                        match resolve_wikilink_target(from_path, raw_target, &ws_files) {
                            WikiLinkResolution::Resolved { target, anchor } => (target, anchor),
                            _ => return None,
                        }
                    }
                };
                if !module_indices.contains_key(&target_rel) {
                    return None;
                }
                let span = anchor
                    .as_deref()
                    .and_then(|a| {
                        doc_ids
                            .get(&target_rel)
                            .and_then(|ids| resolve_document_anchor(ids, a).map(|(_, sp)| sp))
                    })
                    .unwrap_or(Span::new(0, 0));
                Some((target_rel, span))
            };
        let mut modules = Vec::with_capacity(count);
        for (idx, sink) in sinks.into_iter().enumerate() {
            let scope = scopes[idx].take().expect("scope present");
            let cur_path = &module_paths[idx];
            let resolve_for_module =
                |raw_target: &str, kind: LinkKind| resolve_link(cur_path, raw_target, kind);
            modules.push(build_module_semantic_index(
                cur_path,
                sources[idx].clone(),
                !cur_path.ends_with(".not"),
                module_refs[idx],
                &resolved_imports[idx],
                std::mem::take(&mut module_symbols[idx]),
                scope,
                sink,
                &view,
                &decl_locations,
                None,
                &struct_locations,
                None,
                &resolve_for_module,
            ));
        }

        Self {
            diagnostics,
            module_indices,
            module_paths,
            modules,
            exports,
            signatures,
            structs,
            decl_locations,
            struct_locations,
        }
    }

    pub fn diagnostics(&self) -> &[IdeDiagnostic] {
        &self.diagnostics
    }

    pub fn diagnostics_for(&self, path: &str) -> Vec<&IdeDiagnostic> {
        let key = normalize_module_key(path).unwrap_or_else(|| path.to_owned());
        self.diagnostics
            .iter()
            .filter(|d| d.module == key)
            .collect()
    }

    pub fn document_symbols(&self, path: &str) -> &[DocumentSymbol] {
        let Some(idx) = self.find_module(path) else {
            return &[];
        };
        &self.modules[idx].symbols
    }

    pub fn hover(&self, path: &str, offset: u32) -> Option<&HoverInfo> {
        let idx = self.find_module(path)?;
        hover_in_module(&self.modules[idx], offset)
    }

    pub fn goto_definition(&self, path: &str, offset: u32) -> Option<DefinitionTarget> {
        let idx = self.find_module(path)?;
        goto_definition_in_module(&self.modules[idx], offset)
    }

    pub fn completions(&self, path: &str, offset: u32) -> Vec<CompletionCandidate> {
        let Some(idx) = self.find_module(path) else {
            return Vec::new();
        };
        let lookup = IdeLookup {
            module_paths: &self.module_paths,
            exports: &self.exports,
            signatures: &self.signatures,
            structs: &self.structs,
            decl_locations: &self.decl_locations,
            struct_locations: &self.struct_locations,
            extra_signatures: None,
            extra_structs: None,
            extra_decl_locations: None,
            extra_struct_locations: None,
        };
        compute_completions(&self.modules[idx], offset, &lookup)
    }

    pub fn signature_help(&self, path: &str, offset: u32) -> Option<SignatureHelpInfo> {
        let idx = self.find_module(path)?;
        let lookup = IdeLookup {
            module_paths: &self.module_paths,
            exports: &self.exports,
            signatures: &self.signatures,
            structs: &self.structs,
            decl_locations: &self.decl_locations,
            struct_locations: &self.struct_locations,
            extra_signatures: None,
            extra_structs: None,
            extra_decl_locations: None,
            extra_struct_locations: None,
        };
        compute_signature_help(&self.modules[idx], offset, &lookup)
    }

    pub fn semantic_tokens(&self, path: &str) -> &[SemanticToken] {
        let Some(idx) = self.find_module(path) else {
            return &[];
        };
        &self.modules[idx].semantic_tokens
    }

    /// Resolve a reference target at `offset` in `path`, matching either a
    /// declaration header in `path` itself or a reference's `goto_definition` target.
    pub fn symbol_target_at(&self, path: &str, offset: u32) -> Option<DefinitionTarget> {
        let idx = self.find_module(path)?;
        let module_path = &self.module_paths[idx];
        decl_target_in_module(&self.modules[idx], module_path, offset)
            .or_else(|| goto_definition_in_module(&self.modules[idx], offset))
    }

    pub fn local_references_at(
        &self,
        path: &str,
        offset: u32,
        include_declaration: bool,
    ) -> Option<Vec<Span>> {
        let idx = self.find_module(path)?;
        local_references_in_module(&self.modules[idx], offset, include_declaration)
    }

    pub fn definitions_to(
        &self,
        path: &str,
        target_module: &str,
        target_span: Span,
    ) -> Vec<Span> {
        let Some(idx) = self.find_module(path) else {
            return Vec::new();
        };
        definitions_to_in_module(&self.modules[idx], target_module, target_span)
    }

    fn find_module(&self, path: &str) -> Option<usize> {
        let key = normalize_module_key(path).unwrap_or_else(|| path.to_owned());
        self.module_indices.get(&key).copied()
    }
}

/// Error-tolerant pre-analyzed shared `.not` module set, symmetric to strict
/// [`crate::CheckedProject`].
///
/// Built once for the workspace's `.not` modules via the shared
/// [`crate::module::analyze_shared_modules`] pipeline, then reused across any
/// number of independent [`SharedIdeModules::analyze_document`] calls so
/// editing one `.md` file never re-analyzes other `.md` files.
#[derive(Debug)]
pub struct SharedIdeModules {
    diagnostics: Vec<IdeDiagnostic>,
    module_indices: HashMap<String, usize>,
    module_ids: HashMap<String, ModuleId>,
    module_paths: Vec<String>,
    modules: Vec<ModuleIndex>,
    exports: Vec<HashMap<String, Binding>>,
    signatures: Vec<Vec<FunctionSig>>,
    structs: Vec<Vec<StructSig>>,
    local_methods: Vec<HashMap<(Type, String), MethodSig>>,
    decls: Vec<Vec<CheckedDecl>>,
    checked_structs: Vec<Vec<CheckedStruct>>,
    decl_locations: Vec<Vec<DeclLocation>>,
    struct_locations: Vec<Vec<DeclLocation>>,
    shared_lowered: Option<SharedLowered>,
    import_context: Arc<PackageImportContext>,
}

/// Per-document error-tolerant IDE analysis produced against a [`SharedIdeModules`].
#[derive(Debug)]
pub struct SingleDocAnalysis {
    diagnostics: Vec<IdeDiagnostic>,
    summary: DocumentSummary,
    module: ModuleIndex,
    extra_signatures: Vec<FunctionSig>,
    extra_structs: Vec<StructSig>,
    extra_decl_locations: Vec<DeclLocation>,
    extra_struct_locations: Vec<DeclLocation>,
}

impl SingleDocAnalysis {
    pub fn diagnostics(&self) -> &[IdeDiagnostic] {
        &self.diagnostics
    }

    pub fn symbols(&self) -> &[DocumentSymbol] {
        &self.module.symbols
    }

    pub fn summary(&self) -> &DocumentSummary {
        &self.summary
    }

    pub fn hover(&self, offset: u32) -> Option<&HoverInfo> {
        hover_in_module(&self.module, offset)
    }

    pub fn goto_definition(&self, offset: u32) -> Option<DefinitionTarget> {
        goto_definition_in_module(&self.module, offset)
    }

    pub fn completions(&self, shared: &SharedIdeModules, offset: u32) -> Vec<CompletionCandidate> {
        let lookup = IdeLookup {
            module_paths: &shared.module_paths,
            exports: &shared.exports,
            signatures: &shared.signatures,
            structs: &shared.structs,
            decl_locations: &shared.decl_locations,
            struct_locations: &shared.struct_locations,
            extra_signatures: Some(&self.extra_signatures),
            extra_structs: Some(&self.extra_structs),
            extra_decl_locations: Some(&self.extra_decl_locations),
            extra_struct_locations: Some(&self.extra_struct_locations),
        };
        compute_completions(&self.module, offset, &lookup)
    }

    pub fn signature_help(
        &self,
        shared: &SharedIdeModules,
        offset: u32,
    ) -> Option<SignatureHelpInfo> {
        let lookup = IdeLookup {
            module_paths: &shared.module_paths,
            exports: &shared.exports,
            signatures: &shared.signatures,
            structs: &shared.structs,
            decl_locations: &shared.decl_locations,
            struct_locations: &shared.struct_locations,
            extra_signatures: Some(&self.extra_signatures),
            extra_structs: Some(&self.extra_structs),
            extra_decl_locations: Some(&self.extra_decl_locations),
            extra_struct_locations: Some(&self.extra_struct_locations),
        };
        compute_signature_help(&self.module, offset, &lookup)
    }

    pub fn semantic_tokens(&self) -> &[SemanticToken] {
        &self.module.semantic_tokens
    }

    pub fn local_references_at(&self, offset: u32, include_declaration: bool) -> Option<Vec<Span>> {
        local_references_in_module(&self.module, offset, include_declaration)
    }

    pub fn definitions_to(&self, target_module: &str, target_span: Span) -> Vec<Span> {
        definitions_to_in_module(&self.module, target_module, target_span)
    }
}

impl SharedIdeModules {
    /// Analyze a set of shared `.not` modules tolerantly using the shared
    /// [`crate::module::analyze_shared_modules`] pipeline.
    pub fn analyze(files: &[(&str, &str)]) -> Self {
        Self::analyze_with_context(files, Arc::new(PackageImportContext::default()))
    }

    /// Same as [`Self::analyze`], resolving package imports via `import_context`.
    pub fn analyze_with_context(
        files: &[(&str, &str)],
        import_context: Arc<PackageImportContext>,
    ) -> Self {
        let mut diagnostics = Vec::new();
        let mut parsed_files: Vec<(String, &str, Module)> = Vec::with_capacity(files.len());

        for &(raw_path, source) in files {
            let path = normalize_module_key(raw_path).unwrap_or_else(|| raw_path.to_owned());
            let parsed = parse_file_with_frontends(&path, source, &[]);
            for diag in parsed.diagnostics {
                diagnostics.push(ProjectDiagnostic {
                    module: path.clone(),
                    kind: ProjectDiagnosticKind::Parse(diag),
                });
            }
            parsed_files.push((path, source, parsed.program.root));
        }

        let (mounted_notist, mounted_diags) = parse_mounted_notist_modules(&import_context);
        diagnostics.extend(mounted_diags);
        let mut seen: HashSet<&str> = parsed_files.iter().map(|(p, _, _)| p.as_str()).collect();
        let mut inputs: Vec<(&str, &str, &Module)> =
            Vec::with_capacity(parsed_files.len() + mounted_notist.len());
        for (p, s, m) in &parsed_files {
            inputs.push((p.as_str(), *s, m));
        }
        for (p, s, m) in &mounted_notist {
            if seen.insert(p.as_str()) {
                inputs.push((p.as_str(), s.as_ref(), m));
            }
        }
        let analyzed = analyze_shared_modules_with_context(&inputs, true, &import_context);
        diagnostics.extend(analyzed.diagnostics);

        let count = analyzed.module_paths.len();
        let mut decl_locations = Vec::with_capacity(count);
        let mut struct_locations = Vec::with_capacity(count);
        let mut module_symbols = Vec::with_capacity(count);
        let mut module_indices = HashMap::with_capacity(count);
        for (idx, &module) in analyzed.kept_modules.iter().enumerate() {
            let path = &analyzed.module_paths[idx];
            module_indices.insert(path.clone(), idx);
            let (locs, slocs) = extract_decl_locations(path, module, &analyzed.signatures[idx]);
            decl_locations.push(locs);
            struct_locations.push(slocs);
            module_symbols.push(
                extract_document_summary_with_context(path, module, &import_context).outline,
            );
        }

        let view = InterfaceView {
            module_paths: &analyzed.module_paths,
            exports: &analyzed.exports,
            signatures: &analyzed.signatures,
            extra_signatures: None,
            structs: &analyzed.structs,
            extra_structs: None,
            import_context: Some(&import_context),
        };
        let no_doc_link = |_: &str, _: LinkKind| None;
        let mut modules = Vec::with_capacity(count);
        for (idx, (sink, scope)) in analyzed
            .sinks
            .into_iter()
            .zip(analyzed.scopes.into_iter())
            .enumerate()
        {
            modules.push(build_module_semantic_index(
                &analyzed.module_paths[idx],
                analyzed.kept_sources[idx].to_owned(),
                false,
                analyzed.kept_modules[idx],
                &analyzed.resolved_imports[idx],
                std::mem::take(&mut module_symbols[idx]),
                scope,
                sink,
                &view,
                &decl_locations,
                None,
                &struct_locations,
                None,
                &no_doc_link,
            ));
        }

        Self {
            diagnostics,
            module_indices,
            module_ids: analyzed.module_ids,
            module_paths: analyzed.module_paths,
            modules,
            exports: analyzed.exports,
            signatures: analyzed.signatures,
            structs: analyzed.structs,
            local_methods: analyzed.local_methods,
            decls: analyzed.decls,
            checked_structs: analyzed.checked_structs,
            decl_locations,
            struct_locations,
            shared_lowered: analyzed.shared_lowered,
            import_context,
        }
    }

    pub fn diagnostics(&self) -> &[IdeDiagnostic] {
        &self.diagnostics
    }

    pub fn diagnostics_for(&self, path: &str) -> Vec<&IdeDiagnostic> {
        let key = normalize_module_key(path).unwrap_or_else(|| path.to_owned());
        self.diagnostics
            .iter()
            .filter(|d| d.module == key)
            .collect()
    }

    pub fn document_symbols(&self, path: &str) -> &[DocumentSymbol] {
        let Some(idx) = self.find_module(path) else {
            return &[];
        };
        &self.modules[idx].symbols
    }

    pub fn hover(&self, path: &str, offset: u32) -> Option<&HoverInfo> {
        let idx = self.find_module(path)?;
        hover_in_module(&self.modules[idx], offset)
    }

    pub fn goto_definition(&self, path: &str, offset: u32) -> Option<DefinitionTarget> {
        let idx = self.find_module(path)?;
        goto_definition_in_module(&self.modules[idx], offset)
    }

    pub fn completions(&self, path: &str, offset: u32) -> Vec<CompletionCandidate> {
        let Some(idx) = self.find_module(path) else {
            return Vec::new();
        };
        let lookup = IdeLookup {
            module_paths: &self.module_paths,
            exports: &self.exports,
            signatures: &self.signatures,
            structs: &self.structs,
            decl_locations: &self.decl_locations,
            struct_locations: &self.struct_locations,
            extra_signatures: None,
            extra_structs: None,
            extra_decl_locations: None,
            extra_struct_locations: None,
        };
        compute_completions(&self.modules[idx], offset, &lookup)
    }

    pub fn signature_help(&self, path: &str, offset: u32) -> Option<SignatureHelpInfo> {
        let idx = self.find_module(path)?;
        let lookup = IdeLookup {
            module_paths: &self.module_paths,
            exports: &self.exports,
            signatures: &self.signatures,
            structs: &self.structs,
            decl_locations: &self.decl_locations,
            struct_locations: &self.struct_locations,
            extra_signatures: None,
            extra_structs: None,
            extra_decl_locations: None,
            extra_struct_locations: None,
        };
        compute_signature_help(&self.modules[idx], offset, &lookup)
    }

    pub fn semantic_tokens(&self, path: &str) -> &[SemanticToken] {
        let Some(idx) = self.find_module(path) else {
            return &[];
        };
        &self.modules[idx].semantic_tokens
    }

    /// Resolve a reference target at `offset` in `path`, matching either a
    /// declaration header in `path` itself or a reference's `goto_definition` target.
    pub fn symbol_target_at(&self, path: &str, offset: u32) -> Option<DefinitionTarget> {
        let idx = self.find_module(path)?;
        let module_path = &self.module_paths[idx];
        decl_target_in_module(&self.modules[idx], module_path, offset)
            .or_else(|| goto_definition_in_module(&self.modules[idx], offset))
    }

    pub fn local_references_at(
        &self,
        path: &str,
        offset: u32,
        include_declaration: bool,
    ) -> Option<Vec<Span>> {
        let idx = self.find_module(path)?;
        local_references_in_module(&self.modules[idx], offset, include_declaration)
    }

    pub fn definitions_to(
        &self,
        path: &str,
        target_module: &str,
        target_span: Span,
    ) -> Vec<Span> {
        let Some(idx) = self.find_module(path) else {
            return Vec::new();
        };
        definitions_to_in_module(&self.modules[idx], target_module, target_span)
    }

    /// Analyze a single standalone document (`.md` / `.markdown`) against this
    /// pre-analyzed shared `.not` module set without touching any other document.
    ///
    /// `resolve_link_target` maps `(normalized_target_path, optional_anchor)` to
    /// `Some((target_module_path, target_span))` for cross-document `goto_definition`.
    pub fn analyze_document(
        &self,
        doc_path: &str,
        source: &str,
        resolve_link_target: impl Fn(&str, Option<&str>) -> Option<(String, Span)>,
    ) -> SingleDocAnalysis {
        let doc_path_norm = normalize_module_key(doc_path).unwrap_or_else(|| doc_path.to_owned());
        self.analyze_document_with_resolver(&doc_path_norm, source, |raw_target, _kind| {
            let (target_rel, anchor) = resolve_local_link_target(&doc_path_norm, raw_target)?.ok()?;
            resolve_link_target(&target_rel, anchor.as_deref())
        })
    }

    /// Analyze a single standalone document against this pre-analyzed shared
    /// `.not` module set, delegating both Markdown links and `[[...]]` WikiLinks
    /// to `resolve_link(raw_target, kind)`.
    pub fn analyze_document_with_resolver(
        &self,
        doc_path: &str,
        source: &str,
        resolve_link: impl Fn(&str, LinkKind) -> Option<(String, Span)>,
    ) -> SingleDocAnalysis {
        let doc_path_norm = normalize_module_key(doc_path).unwrap_or_else(|| doc_path.to_owned());
        let parsed = parse_file_with_frontends(&doc_path_norm, source, &[]);
        let mut diagnostics: Vec<IdeDiagnostic> = parsed
            .diagnostics
            .into_iter()
            .map(|diag| ProjectDiagnostic {
                module: doc_path_norm.clone(),
                kind: ProjectDiagnosticKind::Parse(diag),
            })
            .collect();

        let doc_module = &parsed.program.root;
        let summary =
            extract_document_summary_with_context(&doc_path_norm, doc_module, &self.import_context);

        let doc_id = ModuleId(self.module_paths.len());
        let bound = bind_standalone_document(
            &doc_path_norm,
            doc_id,
            doc_module,
            &self.module_paths,
            &self.module_ids,
            &self.exports,
            &self.structs,
            &self.local_methods,
            &self.import_context,
        );
        let bind_clean = bound.diagnostics.is_empty();
        diagnostics.extend(bound.diagnostics);

        let view = InterfaceView {
            module_paths: &self.module_paths,
            exports: &self.exports,
            signatures: &self.signatures,
            extra_signatures: Some(&bound.interface.signatures),
            structs: &self.structs,
            extra_structs: Some(&bound.interface.structs),
            import_context: Some(&self.import_context),
        };
        crate::check::infer_constants(&doc_path_norm, doc_module, &bound.scope, &view);
        let (extra_decl_locations, extra_struct_locations) =
            extract_decl_locations(&doc_path_norm, doc_module, &bound.interface.signatures);
        let (doc_decls, doc_structs, body_diags, sink) =
            check_module_bodies_with_sink(&doc_path_norm, source, doc_module, &bound.scope, &view);
        let body_clean = body_diags.is_empty();
        for diag in body_diags {
            diagnostics.push(ProjectDiagnostic {
                module: doc_path_norm.clone(),
                kind: ProjectDiagnosticKind::Type {
                    declaration: diag.declaration,
                    span: diag.span,
                    error: diag.error,
                },
            });
        }

        // Check specialization-time `compile_error` / deferred `where` constraints
        // against the pre-lowered shared `.not` table when this document's body is clean.
        if bind_clean
            && body_clean
            && let Some(shared_lowered) = &self.shared_lowered
            && let Some(&Binding::Function(root_id)) = bound.scope.bindings.get(DOC_ENTRY)
        {
            let root_key = InstanceKey {
                decl: root_id,
                type_args: Vec::new(),
            };
            if let Err(spec_errors) = specialize_document_against_shared(
                &self.decls,
                &self.checked_structs,
                shared_lowered,
                &doc_decls,
                &doc_structs,
                root_key,
                &HashMap::new(),
            ) {
                for (module_id, diag) in spec_errors {
                    let module = if module_id == doc_id {
                        doc_path_norm.clone()
                    } else if module_id == ModuleId::NOTIST {
                        "notist".to_owned()
                    } else {
                        self.module_paths
                            .get(module_id.0)
                            .cloned()
                            .unwrap_or_else(|| doc_path_norm.clone())
                    };
                    diagnostics.push(ProjectDiagnostic {
                        module,
                        kind: ProjectDiagnosticKind::Type {
                            declaration: diag.declaration,
                            span: diag.span,
                            error: diag.error,
                        },
                    });
                }
            }
        }

        let module = build_module_semantic_index(
            &doc_path_norm,
            source.to_owned(),
            !doc_path_norm.ends_with(".not"),
            doc_module,
            &bound.resolved_edges,
            summary.outline.clone(),
            bound.scope,
            sink,
            &view,
            &self.decl_locations,
            Some(&extra_decl_locations),
            &self.struct_locations,
            Some(&extra_struct_locations),
            &resolve_link,
        );

        SingleDocAnalysis {
            diagnostics,
            summary,
            module,
            extra_signatures: bound.interface.signatures,
            extra_structs: bound.interface.structs,
            extra_decl_locations,
            extra_struct_locations,
        }
    }

    fn find_module(&self, path: &str) -> Option<usize> {
        let key = normalize_module_key(path).unwrap_or_else(|| path.to_owned());
        self.module_indices.get(&key).copied()
    }
}

struct IdeLookup<'a> {
    module_paths: &'a [String],
    exports: &'a [HashMap<String, Binding>],
    signatures: &'a [Vec<FunctionSig>],
    structs: &'a [Vec<StructSig>],
    decl_locations: &'a [Vec<DeclLocation>],
    struct_locations: &'a [Vec<DeclLocation>],
    extra_signatures: Option<&'a [FunctionSig]>,
    extra_structs: Option<&'a [StructSig]>,
    extra_decl_locations: Option<&'a [DeclLocation]>,
    extra_struct_locations: Option<&'a [DeclLocation]>,
}

impl<'a> IdeLookup<'a> {
    fn exports_for(&self, module: ModuleId) -> &HashMap<String, Binding> {
        if module == ModuleId::NOTIST {
            &notist_builtins().exports
        } else {
            &self.exports[module.0]
        }
    }

    fn signature_for(&self, id: DeclId) -> &FunctionSig {
        if id.module == ModuleId::NOTIST {
            &notist_builtins().signatures[id.index]
        } else if id.module.0 == self.signatures.len()
            && let Some(extra) = self.extra_signatures
        {
            &extra[id.index]
        } else {
            &self.signatures[id.module.0][id.index]
        }
    }

    fn display_signature_for(&self, id: DeclId) -> &str {
        if id.module == ModuleId::NOTIST {
            &notist_builtins().display_signatures[id.index]
        } else if id.module.0 == self.decl_locations.len()
            && let Some(extra) = self.extra_decl_locations
        {
            &extra[id.index].signature
        } else {
            &self.decl_locations[id.module.0][id.index].signature
        }
    }

    fn struct_display_signature_for(&self, id: StructId) -> &str {
        if id.module.0 == self.struct_locations.len()
            && let Some(extra) = self.extra_struct_locations
        {
            &extra[id.index].signature
        } else {
            &self.struct_locations[id.module.0][id.index].signature
        }
    }

    fn struct_sig_by_type_id(&self, type_id: &TypeId) -> Option<&StructSig> {
        for mod_structs in self.structs {
            for sig in mod_structs {
                if sig.type_id == *type_id {
                    return Some(sig);
                }
            }
        }
        if let Some(extra) = self.extra_structs {
            for sig in extra {
                if sig.type_id == *type_id {
                    return Some(sig);
                }
            }
        }
        None
    }

    fn module_path_for(&self, module: ModuleId) -> &str {
        if module == ModuleId::NOTIST {
            "notist"
        } else {
            &self.module_paths[module.0]
        }
    }

    fn resolve_namespace_chain(&self, module: &ModuleIndex, chain: &str) -> Option<ModuleId> {
        let mut parts = chain.split('.');
        let first = parts.next()?.trim();
        let mut current = match module.scope.bindings.get(first) {
            Some(&Binding::Namespace(id)) => id,
            Some(_) => return None,
            None if first == "notist" => ModuleId::NOTIST,
            None => return None,
        };
        for seg in parts {
            let Binding::Namespace(next) = self.exports_for(current).get(seg.trim())? else {
                return None;
            };
            current = *next;
        }
        Some(current)
    }
}

fn hover_in_module(module: &ModuleIndex, offset: u32) -> Option<&HoverInfo> {
    module
        .hovers
        .iter()
        .filter(|h| !h.span.is_empty() && h.span.contains(offset))
        .min_by_key(|h| h.span.len())
        .or_else(|| {
            module
                .hovers
                .iter()
                .filter(|h| !h.span.is_empty() && h.span.contains_inclusive(offset))
                .min_by_key(|h| h.span.len())
        })
}

fn goto_definition_in_module(module: &ModuleIndex, offset: u32) -> Option<DefinitionTarget> {
    let link = module
        .definitions
        .iter()
        .filter(|d| !d.origin_span.is_empty() && d.origin_span.contains(offset))
        .min_by_key(|d| d.origin_span.len())
        .or_else(|| {
            module
                .definitions
                .iter()
                .filter(|d| !d.origin_span.is_empty() && d.origin_span.contains_inclusive(offset))
                .min_by_key(|d| d.origin_span.len())
        })?;
    Some(DefinitionTarget {
        module: link.target_module.clone(),
        span: link.target_span,
    })
}

fn decl_target_in_module(
    module: &ModuleIndex,
    module_path: &str,
    offset: u32,
) -> Option<DefinitionTarget> {
    let span = module
        .decl_name_spans
        .iter()
        .copied()
        .find(|s| !s.is_empty() && s.contains_inclusive(offset))?;
    Some(DefinitionTarget {
        module: module_path.to_owned(),
        span,
    })
}

fn local_references_in_module(
    module: &ModuleIndex,
    offset: u32,
    include_declaration: bool,
) -> Option<Vec<Span>> {
    let def_span = module
        .local_defs
        .iter()
        .copied()
        .find(|s| !s.is_empty() && s.contains_inclusive(offset))
        .or_else(|| {
            module
                .local_refs
                .iter()
                .find(|(origin, _)| !origin.is_empty() && origin.contains_inclusive(offset))
                .map(|(_, def)| *def)
        })?;
    let mut out = Vec::new();
    if include_declaration && !def_span.is_empty() {
        out.push(def_span);
    }
    for &(origin, def) in &module.local_refs {
        if def == def_span && !origin.is_empty() {
            out.push(origin);
        }
    }
    out.sort_by_key(|s| (s.start, s.end));
    out.dedup();
    Some(out)
}

fn definitions_to_in_module(
    module: &ModuleIndex,
    target_module: &str,
    target_span: Span,
) -> Vec<Span> {
    let mut out: Vec<Span> = module
        .definitions
        .iter()
        .filter(|d| d.target_module == target_module && d.target_span == target_span)
        .map(|d| d.origin_span)
        .collect();
    out.sort_by_key(|s| (s.start, s.end));
    out.dedup();
    out
}

struct ActiveCall {
    callee_text: String,
    lparen_offset: usize,
    active_param: u32,
}

/// Forward-scan `source[..offset]` to locate the innermost enclosing unclosed `(`
/// call expression, accurately skipping strings, comments (in `.not`), and
/// nested `()` / `[]` / `{}`.
fn find_active_call(source: &str, offset: usize, is_document: bool) -> Option<ActiveCall> {
    let bytes = source.as_bytes();
    let limit = source.floor_char_boundary(offset.min(bytes.len()));
    // Stack entries: (delimiter_byte, open_pos, comma_count)
    let mut stack: Vec<(u8, usize, u32)> = Vec::new();
    let mut i = 0usize;
    while i < limit {
        let b = bytes[i];
        // Skip line/block comments in `.not` files
        if !is_document && b == b'/' && i + 1 < limit {
            if bytes[i + 1] == b'/' {
                i += 2;
                while i < limit && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            } else if bytes[i + 1] == b'*' {
                i += 2;
                let mut depth = 1usize;
                while i < limit && depth > 0 {
                    if i + 1 < limit && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                        depth += 1;
                        i += 2;
                    } else if i + 1 < limit && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
        }
        // Skip double-quoted string literals inside code expressions
        if b == b'"' && (!is_document || !stack.is_empty()) {
            i += 1;
            while i < limit {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(limit);
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        match b {
            b'(' | b'[' | b'{' => {
                stack.push((b, i, 0));
                i += 1;
            }
            b')' => {
                if let Some(pos) = stack.iter().rposition(|(d, _, _)| *d == b'(') {
                    stack.truncate(pos);
                }
                i += 1;
            }
            b']' => {
                if let Some(pos) = stack.iter().rposition(|(d, _, _)| *d == b'[') {
                    stack.truncate(pos);
                }
                i += 1;
            }
            b'}' => {
                if let Some(pos) = stack.iter().rposition(|(d, _, _)| *d == b'{') {
                    stack.truncate(pos);
                }
                i += 1;
            }
            b',' => {
                if let Some(top) = stack.last_mut()
                    && top.0 == b'('
                {
                    top.2 += 1;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }

    // Find the innermost open `(` whose preceding token is a callable expression.
    for &(delim, open_pos, commas) in stack.iter().rev() {
        if delim != b'(' {
            continue;
        }
        let mut callee_end = open_pos;
        while callee_end > 0 && matches!(bytes[callee_end - 1], b' ' | b'\t') {
            callee_end -= 1;
        }
        // Skip optional generic type arguments `<...>` immediately before `(`.
        if callee_end > 0 && bytes[callee_end - 1] == b'>' {
            let mut depth = 0usize;
            let mut j = callee_end;
            while j > 0 {
                j -= 1;
                match bytes[j] {
                    b'>' => depth += 1,
                    b'<' => {
                        depth -= 1;
                        if depth == 0 {
                            callee_end = j;
                            break;
                        }
                    }
                    b'\n' => break,
                    _ => {}
                }
            }
        }
        let callee_start = scan_receiver_start(bytes, callee_end);
        let Some(callee_slice) = source.get(callee_start..callee_end) else {
            continue;
        };
        let callee_text = callee_slice.trim();
        if callee_text.is_empty() {
            continue;
        }
        // In Markdown documents, only trigger for `#call(...)` or calls inside `#(...)`.
        if is_document
            && !preceded_by_hash(bytes, callee_start)
            && !source
                .get(..callee_start)
                .is_some_and(inside_hash_parens)
        {
            continue;
        }
        return Some(ActiveCall {
            callee_text: callee_text.to_owned(),
            lparen_offset: open_pos,
            active_param: commas,
        });
    }
    None
}

fn compute_signature_help(
    module: &ModuleIndex,
    offset: u32,
    lookup: &IdeLookup<'_>,
) -> Option<SignatureHelpInfo> {
    let call = find_active_call(&module.source, offset as usize, module.is_document)?;
    let (label, is_method) = resolve_callee_display_signature(module, &call, offset, lookup)?;
    let mut params = extract_signature_params(&label);
    if is_method && params.first().is_some_and(|p| p.label.starts_with("self")) {
        params.remove(0);
    }
    let active_parameter = if params.is_empty() {
        0
    } else {
        call.active_param.min((params.len() - 1) as u32)
    };
    Some(SignatureHelpInfo {
        label,
        parameters: params,
        active_parameter,
    })
}

fn resolve_callee_display_signature(
    module: &ModuleIndex,
    call: &ActiveCall,
    cursor_offset: u32,
    lookup: &IdeLookup<'_>,
) -> Option<(String, bool)> {
    if let Some((receiver, member)) = call.callee_text.rsplit_once('.') {
        let member = member.trim();
        if let Some(target_mod) = lookup.resolve_namespace_chain(module, receiver) {
            match lookup.exports_for(target_mod).get(member) {
                Some(&Binding::Function(decl_id)) => {
                    return Some((lookup.display_signature_for(decl_id).to_owned(), false));
                }
                Some(&Binding::Struct(struct_id)) => {
                    return Some((
                        lookup.struct_display_signature_for(struct_id).to_owned(),
                        false,
                    ));
                }
                _ => {}
            }
        }

        let dot_offset = call
            .lparen_offset
            .saturating_sub(member.len() + 1) as u32;
        let recv_ty = infer_receiver_type(module, receiver, dot_offset, cursor_offset)?;
        if let Some(sig) = module.scope.methods.get(&(recv_ty.clone(), member.to_owned())) {
            return Some((lookup.display_signature_for(sig.id).to_owned(), true));
        }
        for (name, _, params, ret) in builtin_methods_for_type(&recv_ty) {
            if name == member {
                let params_str = params
                    .iter()
                    .map(format_type)
                    .collect::<Vec<_>>()
                    .join(", ");
                let label = format!(
                    "fn {}.{name}(self{}) -> {}",
                    format_type(&recv_ty),
                    if params_str.is_empty() {
                        String::new()
                    } else {
                        format!(", {params_str}")
                    },
                    format_type(&ret)
                );
                return Some((label, true));
            }
        }
        return None;
    }

    let name = call.callee_text.as_str();
    match module.scope.bindings.get(name) {
        Some(&Binding::Function(id)) => {
            return Some((lookup.display_signature_for(id).to_owned(), false));
        }
        Some(&Binding::Struct(id)) => {
            return Some((lookup.struct_display_signature_for(id).to_owned(), false));
        }
        Some(Binding::Constant(_) | Binding::Namespace(_)) => return None,
        None => match notist_builtins().exports.get(name) {
            Some(&Binding::Function(id)) => {
                return Some((lookup.display_signature_for(id).to_owned(), false));
            }
            _ => return None,
        },
    }
}

/// Extract top-level parameter segments (including an optional trailing
/// `[slot: Type]` default content slot, which Notist allows passing positionally)
/// from a formatted signature string such as
/// `fn foo<C: Type>(a: String, b: Int = 1)[body: Block] -> Block`.
fn extract_signature_params(signature: &str) -> Vec<ParameterHelp> {
    let bytes = signature.as_bytes();
    let mut angle_depth = 0usize;
    let mut open_paren = None;
    let mut open_bracket = None;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'<' => angle_depth += 1,
            b'>' => angle_depth = angle_depth.saturating_sub(1),
            b'(' if angle_depth == 0 && open_paren.is_none() => {
                open_paren = Some(i);
                // Jump past matching `)` so we can inspect a trailing `[slot: ...]`.
                let mut depth = 0usize;
                while i < bytes.len() {
                    match bytes[i] {
                        b'(' | b'[' | b'{' | b'<' => depth += 1,
                        b')' | b']' | b'}' | b'>' => {
                            depth = depth.saturating_sub(1);
                            if depth == 0 && bytes[i] == b')' {
                                break;
                            }
                        }
                        _ => {}
                    }
                    i += 1;
                }
            }
            b'[' if angle_depth == 0 => {
                open_bracket = Some(i);
                break;
            }
            b'-' if angle_depth == 0 && i + 1 < bytes.len() && bytes[i + 1] == b'>' => break,
            _ => {}
        }
        i += 1;
    }

    let mut params = Vec::new();
    if let Some(start) = open_paren {
        if let Some(end) = find_matching_delim(bytes, start, b'(', b')') {
            let inner = signature[start + 1..end].trim();
            if !inner.is_empty() {
                let mut seg_start = 0usize;
                let mut nested = 0usize;
                for (idx, &b) in inner.as_bytes().iter().enumerate() {
                    match b {
                        b'(' | b'[' | b'{' | b'<' => nested += 1,
                        b')' | b']' | b'}' | b'>' => nested = nested.saturating_sub(1),
                        b',' if nested == 0 => {
                            let seg = inner[seg_start..idx].trim();
                            if !seg.is_empty() {
                                params.push(ParameterHelp {
                                    label: seg.to_owned(),
                                });
                            }
                            seg_start = idx + 1;
                        }
                        _ => {}
                    }
                }
                let tail = inner[seg_start..].trim();
                if !tail.is_empty() {
                    params.push(ParameterHelp {
                        label: tail.to_owned(),
                    });
                }
            }
        }
    }
    if let Some(b_start) = open_bracket
        && let Some(b_end) = find_matching_delim(bytes, b_start, b'[', b']')
    {
        let slot = signature[b_start + 1..b_end].trim();
        if !slot.is_empty() {
            params.push(ParameterHelp {
                label: slot.to_owned(),
            });
        }
    }
    params
}

fn find_matching_delim(bytes: &[u8], start: usize, open: u8, close: u8) -> Option<usize> {
    let mut depth = 0usize;
    for (rel, &b) in bytes[start..].iter().enumerate() {
        match b {
            b'(' | b'[' | b'{' | b'<' => depth += 1,
            b')' | b']' | b'}' | b'>' => {
                depth = depth.saturating_sub(1);
                if depth == 0 && b == close && bytes[start] == open {
                    return Some(start + rel);
                }
            }
            _ => {}
        }
    }
    None
}

fn infer_receiver_type(
    module: &ModuleIndex,
    receiver_text: &str,
    dot_offset: u32,
    cursor_offset: u32,
) -> Option<Type> {
    // 1. Check expression type ending right at or just before `.`
    if let Some((_, ty)) = module
        .expr_types
        .iter()
        .filter(|(span, _)| span.end <= dot_offset && dot_offset - span.end <= 1)
        .min_by_key(|(span, _)| dot_offset - span.end)
    {
        return Some(ty.clone());
    }
    // 2. Check in-scope local variable matching `receiver_text`
    let trimmed = receiver_text.trim();
    if !trimmed.contains('.') {
        for entry in module.local_scopes.iter().rev() {
            if entry.name == trimmed && entry.scope_span.contains_inclusive(cursor_offset) {
                return Some(entry.ty.clone());
            }
        }
    }
    None
}

fn compute_completions(
    module: &ModuleIndex,
    offset: u32,
    lookup: &IdeLookup<'_>,
) -> Vec<CompletionCandidate> {
    let offset_usize = (offset as usize).min(module.source.len());

    let Some(ctx) = completion_context(&module.source, offset_usize, module.is_document) else {
        return Vec::new();
    };

    let mut items: Vec<CompletionCandidate> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    if let Some(receiver_expr_text) = ctx.dot_receiver {
        // 1. Try namespace path resolution (e.g. `math.`, `notist.`, or `a.b.`)
        if let Some(target_module) = lookup.resolve_namespace_chain(module, &receiver_expr_text) {
            let mut entries: Vec<(&String, &Binding)> = lookup
                .exports_for(target_module)
                .iter()
                .filter(|(name, _)| name.as_str() != DOC_ENTRY)
                .collect();
            entries.sort_by_key(|(k, _)| *k);
            for (name, binding) in entries {
                if !name.starts_with(&ctx.partial) || !seen.insert(name.clone()) {
                    continue;
                }
                let (kind, detail) = match binding {
                    Binding::Constant(id) => (
                        CompletionKind::Variable,
                        Some(lookup.display_signature_for(*id).to_owned()),
                    ),
                    Binding::Function(decl_id) => {
                        if ctx.after_at {
                            continue;
                        }
                        (
                            CompletionKind::Function,
                            Some(lookup.display_signature_for(*decl_id).to_owned()),
                        )
                    }
                    Binding::Struct(struct_id) => (
                        CompletionKind::Type,
                        Some(lookup.struct_display_signature_for(*struct_id).to_owned()),
                    ),
                    Binding::Namespace(m) => (
                        CompletionKind::Module,
                        Some(format!("module \"{}\"", lookup.module_path_for(*m))),
                    ),
                };
                items.push(CompletionCandidate {
                    label: name.clone(),
                    kind,
                    detail,
                    replace_span: ctx.replace_span,
                });
            }
            return items;
        }

        // 2. Try receiver type resolution (local variable or inferred expr ending before `.`)
        let receiver_ty =
            infer_receiver_type(module, &receiver_expr_text, ctx.dot_offset, offset).or_else(
                || {
                    // Fallback: if receiver text is a bare function call `foo()`, lookup its return type.
                    let callee = receiver_expr_text.trim();
                    let name = callee.strip_suffix("()")?;
                    let decl_id = match module.scope.bindings.get(name) {
                        Some(&Binding::Function(id)) => Some(id),
                        Some(_) => None,
                        None => match notist_builtins().exports.get(name) {
                            Some(&Binding::Function(id)) => Some(id),
                            _ => None,
                        },
                    }?;
                    let sig = lookup.signature_for(decl_id);
                    if sig.type_params.is_empty() {
                        Some(sig.returns.clone())
                    } else {
                        let defaults: Option<Vec<Type>> =
                            sig.type_param_defaults.iter().cloned().collect();
                        defaults.map(|args| substitute_type(&sig.returns, &sig.type_params, &args))
                    }
                },
            );

        if let Some(recv_ty) = receiver_ty {
            // Named struct fields on `Type::Struct(type_id)`
            if let Type::Struct(type_id) = &recv_ty
                && let Some(sig) = lookup.struct_sig_by_type_id(type_id)
                && let StructSigKind::Named { fields } = &sig.kind
            {
                for (field_name, field_ty, _) in fields {
                    if !field_name.starts_with(&ctx.partial) || !seen.insert(field_name.clone()) {
                        continue;
                    }
                    items.push(CompletionCandidate {
                        label: field_name.clone(),
                        kind: CompletionKind::Variable,
                        detail: Some(format_type(field_ty)),
                        replace_span: ctx.replace_span,
                    });
                }
            }

            // User-defined methods on `recv_ty`
            let mut user_methods: Vec<(&String, &MethodSig)> = module
                .scope
                .methods
                .iter()
                .filter(|((ty, _), _)| *ty == recv_ty)
                .map(|((_, name), sig)| (name, sig))
                .collect();
            user_methods.sort_by_key(|(name, _)| *name);
            for (name, sig) in user_methods {
                if !name.starts_with(&ctx.partial) || !seen.insert(name.clone()) {
                    continue;
                }
                items.push(CompletionCandidate {
                    label: name.clone(),
                    kind: CompletionKind::Method,
                    detail: Some(lookup.display_signature_for(sig.id).to_owned()),
                    replace_span: ctx.replace_span,
                });
            }

            // Built-in methods on `recv_ty`
            for (name, _, params, ret) in builtin_methods_for_type(&recv_ty) {
                if !name.starts_with(&ctx.partial) || !seen.insert(name.to_owned()) {
                    continue;
                }
                let params_str = params
                    .iter()
                    .map(format_type)
                    .collect::<Vec<_>>()
                    .join(", ");
                items.push(CompletionCandidate {
                    label: name.to_owned(),
                    kind: CompletionKind::Method,
                    detail: Some(format!(
                        "fn {}.{name}(self{}) -> {}",
                        format_type(&recv_ty),
                        if params_str.is_empty() {
                            String::new()
                        } else {
                            format!(", {params_str}")
                        },
                        format_type(&ret)
                    )),
                    replace_span: ctx.replace_span,
                });
            }
        }
        return items;
    }

    // Bare identifier / `#` / `@` completion
    if ctx.after_at {
        // After `@` or `@!`, offer struct types, namespaces, and `Data`.
        if "Data".starts_with(&ctx.partial) && seen.insert("Data".to_owned()) {
            items.push(CompletionCandidate {
                label: "Data".to_owned(),
                kind: CompletionKind::Type,
                detail: Some("built-in type".into()),
                replace_span: ctx.replace_span,
            });
        }
        let mut bindings: Vec<(&String, &Binding)> = module
            .scope
            .bindings
            .iter()
            .filter(|(name, _)| name.as_str() != DOC_ENTRY)
            .collect();
        bindings.sort_by_key(|(k, _)| *k);
        for (name, binding) in bindings {
            if !name.starts_with(&ctx.partial) || !seen.insert(name.clone()) {
                continue;
            }
            let (kind, detail) = match binding {
                Binding::Constant(id) => (
                    CompletionKind::Variable,
                    Some(lookup.display_signature_for(*id).to_owned()),
                ),
                Binding::Struct(struct_id) => (
                    CompletionKind::Type,
                    Some(lookup.struct_display_signature_for(*struct_id).to_owned()),
                ),
                Binding::Namespace(m) => (
                    CompletionKind::Module,
                    Some(format!("module \"{}\"", lookup.module_path_for(*m))),
                ),
                Binding::Function(_) => continue,
            };
            items.push(CompletionCandidate {
                label: name.clone(),
                kind,
                detail,
                replace_span: ctx.replace_span,
            });
        }
        return items;
    }

    // 1. In-scope local variables & parameters (innermost first)
    for entry in module.local_scopes.iter().rev() {
        if entry.scope_span.contains_inclusive(offset)
            && entry.name.starts_with(&ctx.partial)
            && seen.insert(entry.name.clone())
        {
            items.push(CompletionCandidate {
                label: entry.name.clone(),
                kind: CompletionKind::Variable,
                detail: Some(format_type(&entry.ty)),
                replace_span: ctx.replace_span,
            });
        }
    }

    // 2. Module scope bindings (local functions, structs, imported functions, namespaces)
    let mut bindings: Vec<(&String, &Binding)> = module
        .scope
        .bindings
        .iter()
        .filter(|(name, _)| name.as_str() != DOC_ENTRY)
        .collect();
    bindings.sort_by_key(|(k, _)| *k);
    for (name, binding) in bindings {
        if !name.starts_with(&ctx.partial) || !seen.insert(name.clone()) {
            continue;
        }
        let (kind, detail) = match binding {
            Binding::Constant(id) => (
                CompletionKind::Variable,
                Some(lookup.display_signature_for(*id).to_owned()),
            ),
            Binding::Function(decl_id) => (
                CompletionKind::Function,
                Some(lookup.display_signature_for(*decl_id).to_owned()),
            ),
            Binding::Struct(struct_id) => (
                CompletionKind::Type,
                Some(lookup.struct_display_signature_for(*struct_id).to_owned()),
            ),
            Binding::Namespace(m) => (
                CompletionKind::Module,
                Some(format!("module \"{}\"", lookup.module_path_for(*m))),
            ),
        };
        items.push(CompletionCandidate {
            label: name.clone(),
            kind,
            detail,
            replace_span: ctx.replace_span,
        });
    }

    // 3. Built-in `notist` namespace & prelude built-in functions
    if "notist".starts_with(&ctx.partial) && seen.insert("notist".to_owned()) {
        items.push(CompletionCandidate {
            label: "notist".to_owned(),
            kind: CompletionKind::Module,
            detail: Some("module \"notist\"".to_owned()),
            replace_span: ctx.replace_span,
        });
    }
    let builtins = notist_builtins();
    for (idx, &name) in builtins.names.iter().enumerate() {
        if !name.starts_with(&ctx.partial) || !seen.insert(name.to_owned()) {
            continue;
        }
        items.push(CompletionCandidate {
            label: name.to_owned(),
            kind: CompletionKind::Function,
            detail: Some(builtins.display_signatures[idx].clone()),
            replace_span: ctx.replace_span,
        });
    }

    // 4. Built-in types & keywords in `.not` code mode
    if !module.is_document && !ctx.after_hash {
        for ty_name in [
            "Unit", "Bool", "Int", "Float", "String", "Path", "Inline", "Block", "Data",
        ] {
            if ty_name.starts_with(&ctx.partial) && seen.insert(ty_name.to_owned()) {
                items.push(CompletionCandidate {
                    label: ty_name.to_owned(),
                    kind: CompletionKind::Type,
                    detail: Some("built-in type".into()),
                    replace_span: ctx.replace_span,
                });
            }
        }
        for kw in [
            "fn",
            "struct",
            "let",
            "for",
            "in",
            "if",
            "else",
            "match",
            "where",
            "import",
            "true",
            "false",
            "compile_error",
        ] {
            if kw.starts_with(&ctx.partial) && seen.insert(kw.to_owned()) {
                items.push(CompletionCandidate {
                    label: kw.to_owned(),
                    kind: CompletionKind::Keyword,
                    detail: None,
                    replace_span: ctx.replace_span,
                });
            }
        }
    }

    items
}

fn extract_decl_locations(
    path: &str,
    module: &Module,
    signatures: &[FunctionSig],
) -> (Vec<DeclLocation>, Vec<DeclLocation>) {
    let mut locs = Vec::new();
    let mut struct_locs = Vec::new();
    for decl in &module.declarations {
        match decl {
            Decl::Import(_) => {}
            Decl::Constant(c) => {
                let ty = signatures[locs.len()]
                    .constant
                    .as_ref()
                    .and_then(|info| info.get())
                    .map(|info| format_type(&info.ty))
                    .unwrap_or_else(|| "_".into());
                locs.push(DeclLocation {
                    module: path.to_owned(),
                    name_span: c.name_span,
                    signature: format!("let {}: {ty}", c.name),
                });
            }
            Decl::Function(func) => {
                locs.push(DeclLocation {
                    module: path.to_owned(),
                    name_span: func.name_span,
                    signature: format_function_signature(func),
                });
            }
            Decl::Method(method) => {
                locs.push(DeclLocation {
                    module: path.to_owned(),
                    name_span: method.name_span,
                    signature: format_method_signature(method),
                });
            }
            Decl::Struct(st) => {
                struct_locs.push(DeclLocation {
                    module: path.to_owned(),
                    name_span: st.name_span,
                    signature: format_struct_signature(st),
                });
            }
        }
    }
    (locs, struct_locs)
}

struct CompletionCtx {
    dot_receiver: Option<String>,
    dot_offset: u32,
    partial: String,
    replace_span: Span,
    after_hash: bool,
    after_at: bool,
}

fn completion_context(source: &str, offset: usize, is_document: bool) -> Option<CompletionCtx> {
    let bytes = source.as_bytes();
    let offset = source.floor_char_boundary(offset.min(bytes.len()));

    // Don't complete inside single-line comments in `.not` files.
    if !is_document {
        let line_start = source[..offset].rfind('\n').map_or(0, |i| i + 1);
        if source[line_start..offset].contains("//") {
            return None;
        }
    }

    // Walk backward across the current identifier fragment.
    let mut ident_start = offset;
    while ident_start > 0 && is_ident_byte(bytes[ident_start - 1]) {
        ident_start -= 1;
    }
    let mut ident_end = offset;
    while ident_end < bytes.len() && is_ident_byte(bytes[ident_end]) {
        ident_end += 1;
    }
    let partial = source[ident_start..offset].to_owned();
    let replace_span = Span::new(ident_start as u32, ident_end as u32);

    // An annotation argument can be a bare constant or a namespace member.
    let in_annotation = is_document && inside_annotation(&source[..ident_start]);

    // Check for preceding `.` (method or namespace member access).
    let mut before_ident = ident_start;
    while before_ident > 0 && matches!(bytes[before_ident - 1], b' ' | b'\t') {
        before_ident -= 1;
    }
    if before_ident > 0 && bytes[before_ident - 1] == b'.' {
        let dot_pos = before_ident - 1;
        let mut recv_end = dot_pos;
        while recv_end > 0 && matches!(bytes[recv_end - 1], b' ' | b'\t') {
            recv_end -= 1;
        }
        let recv_start = scan_receiver_start(bytes, recv_end);
        let receiver = source.get(recv_start..recv_end)?.to_owned();
        let after_hash = preceded_by_hash(bytes, recv_start);
        let after_at = preceded_by_at(bytes, recv_start);
        if is_document && !after_hash && !after_at && !in_annotation {
            return None;
        }
        return Some(CompletionCtx {
            dot_receiver: Some(receiver),
            dot_offset: dot_pos as u32,
            partial,
            replace_span,
            after_hash,
            after_at,
        });
    }

    let after_hash = ident_start > 0 && bytes[ident_start - 1] == b'#';
    let after_at = preceded_by_at(bytes, ident_start);
    if is_document && !after_hash && !after_at && !in_annotation {
        // In `.not` documents, only trigger code completion after `#`, `@`/`@!`, or inside `#(...)`.
        if !inside_hash_parens(&source[..offset]) {
            return None;
        }
    }

    Some(CompletionCtx {
        dot_receiver: None,
        dot_offset: 0,
        partial,
        replace_span,
        after_hash,
        after_at,
    })
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn scan_receiver_start(bytes: &[u8], end: usize) -> usize {
    let mut i = end;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    while i > 0 {
        let b = bytes[i - 1];
        match b {
            b')' => {
                paren += 1;
                i -= 1;
            }
            b'(' if paren > 0 => {
                paren -= 1;
                i -= 1;
            }
            b']' => {
                bracket += 1;
                i -= 1;
            }
            b'[' if bracket > 0 => {
                bracket -= 1;
                i -= 1;
            }
            _ if paren > 0 || bracket > 0 => i -= 1,
            b'.' => i -= 1,
            b if is_ident_byte(b) => i -= 1,
            _ => break,
        }
    }
    i
}

fn preceded_by_hash(bytes: &[u8], pos: usize) -> bool {
    pos > 0 && bytes[pos - 1] == b'#'
}

fn preceded_by_at(bytes: &[u8], pos: usize) -> bool {
    if pos > 0 && bytes[pos - 1] == b'@' {
        pos == 1 || !is_ident_byte(bytes[pos - 2])
    } else if pos > 1 && bytes[pos - 1] == b'!' && bytes[pos - 2] == b'@' {
        pos == 2 || !is_ident_byte(bytes[pos - 3])
    } else {
        false
    }
}

fn inside_annotation(prefix: &str) -> bool {
    let line = prefix
        .rsplit_once('\n')
        .map_or(prefix, |(_, line)| line)
        .trim_start();
    if !line.starts_with('@') {
        return false;
    }
    let mut depth = 0usize;
    let mut quoted = false;
    let mut bytes = line.bytes();
    while let Some(b) = bytes.next() {
        match b {
            b'\\' if quoted => {
                bytes.next();
            }
            b'"' => quoted = !quoted,
            b'{' | b'(' if !quoted => depth += 1,
            b'}' | b')' if !quoted => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    depth > 0 && !quoted
}

fn inside_hash_parens(prefix: &str) -> bool {
    let bytes = prefix.as_bytes();
    let mut depth = 0i32;
    let mut i = bytes.len();
    while i > 0 {
        i -= 1;
        match bytes[i] {
            b')' => depth += 1,
            b'(' => {
                if depth == 0 {
                    return i > 0 && bytes[i - 1] == b'#';
                }
                depth -= 1;
            }
            b'\n' => break,
            _ => {}
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn build_module_semantic_index(
    module_path: &str,
    source: String,
    is_document: bool,
    module: &Module,
    imports: &[(&Import, ModuleId)],
    symbols: Vec<DocumentSymbol>,
    scope: ModuleScope,
    sink: SemanticSink,
    view: &InterfaceView<'_>,
    decl_locations: &[Vec<DeclLocation>],
    extra_decl_locations: Option<&[DeclLocation]>,
    struct_locations: &[Vec<DeclLocation>],
    extra_struct_locations: Option<&[DeclLocation]>,
    resolve_doc_link: &dyn Fn(&str, LinkKind) -> Option<(String, Span)>,
) -> ModuleIndex {
    let mut hovers = Vec::new();
    let mut definitions = Vec::new();
    let mut decl_name_spans = Vec::new();
    let mut semantic_tokens = Vec::new();
    let mut import_alias_defs: Vec<(ModuleId, String, Span)> = Vec::new();
    let mut member_alias_defs: Vec<(Binding, String, Span)> = Vec::new();

    // 1. Imports
    for &(import, target_id) in imports {
        let target_path = &view.module_paths[target_id.0];
        definitions.push(DefinitionLink {
            origin_span: import.path_span,
            target_module: target_path.clone(),
            target_span: Span::new(0, 0),
        });
        hovers.push(HoverInfo {
            span: import.path_span,
            contents: format!("```not\nmodule \"{target_path}\"\n```"),
        });
        if !import.path_span.is_empty() {
            semantic_tokens.push(SemanticToken {
                span: import.path_span,
                kind: SemanticTokenKind::String,
                modifiers: 0,
            });
        }
        match &import.kind {
            ImportKind::Alias { alias, span } => {
                definitions.push(DefinitionLink {
                    origin_span: *span,
                    target_module: target_path.clone(),
                    target_span: Span::new(0, 0),
                });
                hovers.push(HoverInfo {
                    span: *span,
                    contents: format!("```not\nmodule {alias} = \"{target_path}\"\n```"),
                });
                if !span.is_empty() {
                    import_alias_defs.push((target_id, alias.clone(), *span));
                    semantic_tokens.push(SemanticToken {
                        span: *span,
                        kind: SemanticTokenKind::Namespace,
                        modifiers: SEMANTIC_MOD_DECLARATION,
                    });
                }
            }
            ImportKind::Members(members) => {
                let target_exports = &view.exports[target_id.0];
                for member in members {
                    if let Some(&binding) = target_exports.get(&member.name) {
                        push_binding_info(
                            member.name_span,
                            binding,
                            view,
                            decl_locations,
                            extra_decl_locations,
                            struct_locations,
                            extra_struct_locations,
                            &mut hovers,
                            &mut definitions,
                        );
                        push_binding_semantic_token(member.name_span, binding, 0, &mut semantic_tokens);
                        if member.alias_span != member.name_span {
                            if !member.alias_span.is_empty() {
                                member_alias_defs.push((
                                    binding,
                                    member.alias.clone(),
                                    member.alias_span,
                                ));
                            }
                            push_binding_info(
                                member.alias_span,
                                binding,
                                view,
                                decl_locations,
                                extra_decl_locations,
                                struct_locations,
                                extra_struct_locations,
                                &mut hovers,
                                &mut definitions,
                            );
                            push_binding_semantic_token(
                                member.alias_span,
                                binding,
                                SEMANTIC_MOD_DECLARATION,
                                &mut semantic_tokens,
                            );
                        }
                    }
                }
            }
            ImportKind::Default | ImportKind::Wildcard { .. } => {}
        }
    }

    // 2. Declaration headers
    let mut type_param_names: HashSet<&str> = HashSet::new();
    for decl in &module.declarations {
        match decl {
            Decl::Import(_) => {}
            Decl::Constant(c) => {
                if let Some(&Binding::Constant(id)) = scope.bindings.get(&c.name) {
                    let loc = lookup_decl_location(id, decl_locations, extra_decl_locations);
                    decl_name_spans.push(c.name_span);
                    hovers.push(HoverInfo {
                        span: c.name_span,
                        contents: format!("```not\n{}\n```", loc.signature),
                    });
                    push_binding_semantic_token(
                        c.name_span,
                        Binding::Constant(id),
                        SEMANTIC_MOD_DECLARATION,
                        &mut semantic_tokens,
                    );
                }
            }
            Decl::Function(func) => {
                for tp in &func.type_params {
                    type_param_names.insert(tp.name.as_str());
                }
                if !func.name_span.is_empty() {
                    decl_name_spans.push(func.name_span);
                    hovers.push(HoverInfo {
                        span: func.name_span,
                        contents: format!("```not\n{}\n```", format_function_signature(func)),
                    });
                    semantic_tokens.push(SemanticToken {
                        span: func.name_span,
                        kind: SemanticTokenKind::Function,
                        modifiers: SEMANTIC_MOD_DECLARATION,
                    });
                }
            }
            Decl::Method(method) => {
                if !method.name_span.is_empty() {
                    decl_name_spans.push(method.name_span);
                    hovers.push(HoverInfo {
                        span: method.name_span,
                        contents: format!("```not\n{}\n```", format_method_signature(method)),
                    });
                    semantic_tokens.push(SemanticToken {
                        span: method.name_span,
                        kind: SemanticTokenKind::Method,
                        modifiers: SEMANTIC_MOD_DECLARATION,
                    });
                }
            }
            Decl::Struct(st) => {
                if !st.name_span.is_empty() {
                    decl_name_spans.push(st.name_span);
                    hovers.push(HoverInfo {
                        span: st.name_span,
                        contents: format!("```not\n{}\n```", format_struct_signature(st)),
                    });
                    semantic_tokens.push(SemanticToken {
                        span: st.name_span,
                        kind: SemanticTokenKind::Type,
                        modifiers: SEMANTIC_MOD_DECLARATION,
                    });
                }
            }
        }
    }

    // 3. Semantic events recorded directly by `check::Checker`
    let mut local_defs = Vec::with_capacity(
        sink.local_defs.len() + import_alias_defs.len() + member_alias_defs.len(),
    );
    for &(_, _, alias_span) in &import_alias_defs {
        local_defs.push(alias_span);
    }
    for &(_, _, alias_span) in &member_alias_defs {
        local_defs.push(alias_span);
    }
    let mut param_def_spans: HashSet<Span> = HashSet::new();
    for (span, name, ty, is_let) in sink.local_defs {
        let prefix = if is_let { "let " } else { "" };
        hovers.push(HoverInfo {
            span,
            contents: format!("```not\n{prefix}{name}: {}\n```", format_type(&ty)),
        });
        if !span.is_empty() {
            local_defs.push(span);
            if !is_let {
                param_def_spans.insert(span);
            }
            semantic_tokens.push(SemanticToken {
                span,
                kind: if is_let {
                    SemanticTokenKind::Variable
                } else {
                    SemanticTokenKind::Parameter
                },
                modifiers: SEMANTIC_MOD_DECLARATION,
            });
        }
    }

    let mut local_refs = Vec::with_capacity(sink.local_refs.len());
    for (origin_span, name, ty, def_span) in sink.local_refs {
        definitions.push(DefinitionLink {
            origin_span,
            target_module: module_path.to_owned(),
            target_span: def_span,
        });
        hovers.push(HoverInfo {
            span: origin_span,
            contents: format!("```not\n{name}: {}\n```", format_type(&ty)),
        });
        if !origin_span.is_empty() {
            local_refs.push((origin_span, def_span));
            semantic_tokens.push(SemanticToken {
                span: origin_span,
                kind: if param_def_spans.contains(&def_span) {
                    SemanticTokenKind::Parameter
                } else {
                    SemanticTokenKind::Variable
                },
                modifiers: 0,
            });
        }
    }

    for (span, binding) in sink.binding_refs {
        if !span.is_empty()
            && let Some(slice) = source.get(span.start as usize..span.end as usize)
        {
            if let Binding::Namespace(mod_id) = binding {
                if let Some(&(_, _, def_span)) = import_alias_defs
                    .iter()
                    .find(|(m, alias, _)| *m == mod_id && alias == slice)
                {
                    local_refs.push((span, def_span));
                }
            } else if let Some(&(_, _, def_span)) = member_alias_defs
                .iter()
                .find(|(b, alias, _)| *b == binding && alias == slice)
            {
                local_refs.push((span, def_span));
            }
        }
        push_binding_info(
            span,
            binding,
            view,
            decl_locations,
            extra_decl_locations,
            struct_locations,
            extra_struct_locations,
            &mut hovers,
            &mut definitions,
        );
        push_binding_semantic_token(span, binding, 0, &mut semantic_tokens);
    }

    for (span, decl_id) in sink.method_refs {
        let loc = lookup_decl_location(decl_id, decl_locations, extra_decl_locations);
        definitions.push(DefinitionLink {
            origin_span: span,
            target_module: loc.module.clone(),
            target_span: loc.name_span,
        });
        hovers.push(HoverInfo {
            span,
            contents: format!("```not\n{}\n```", loc.signature),
        });
        if !span.is_empty() {
            semantic_tokens.push(SemanticToken {
                span,
                kind: SemanticTokenKind::Method,
                modifiers: 0,
            });
        }
    }

    for (span, recv_ty, method_name, params, ret) in sink.builtin_method_refs {
        let params_str = params
            .iter()
            .map(format_type)
            .collect::<Vec<_>>()
            .join(", ");
        hovers.push(HoverInfo {
            span,
            contents: format!(
                "```not\nfn {}.{method_name}(self{}) -> {}\n```",
                format_type(&recv_ty),
                if params_str.is_empty() {
                    String::new()
                } else {
                    format!(", {params_str}")
                },
                format_type(&ret)
            ),
        });
        if !span.is_empty() {
            semantic_tokens.push(SemanticToken {
                span,
                kind: SemanticTokenKind::Method,
                modifiers: SEMANTIC_MOD_DEFAULT_LIBRARY,
            });
        }
    }

    for (span, target, kind) in sink.doc_links {
        push_doc_link(&target, kind, span, resolve_doc_link, &mut definitions);
    }

    for (span, resolved) in sink.path_literals {
        semantic_tokens.push(SemanticToken {
            span,
            kind: SemanticTokenKind::Path,
            modifiers: 0,
        });
        hovers.push(HoverInfo {
            span,
            contents: format!("```not\nPath: {}\n```", resolved),
        });
        if !resolved.is_root() {
            definitions.push(DefinitionLink {
                origin_span: span,
                target_module: resolved.to_string(),
                target_span: Span::new(0, 0),
            });
        }
    }

    // 4. Lexical tokens for `.not` code modules (keywords, types, strings, numbers, comments)
    if !is_document {
        let covered: HashSet<Span> = semantic_tokens.iter().map(|t| t.span).collect();
        let (lex_tokens, comments) = lex_with_comments(&source);
        for comment_span in comments {
            if !comment_span.is_empty() {
                semantic_tokens.push(SemanticToken {
                    span: comment_span,
                    kind: SemanticTokenKind::Comment,
                    modifiers: 0,
                });
            }
        }
        for tok in lex_tokens {
            if tok.span.is_empty() || covered.contains(&tok.span) {
                continue;
            }
            match tok.kind {
                TokenKind::Import
                | TokenKind::As
                | TokenKind::Fn
                | TokenKind::Struct
                | TokenKind::Where
                | TokenKind::Match
                | TokenKind::Let
                | TokenKind::For
                | TokenKind::In
                | TokenKind::If
                | TokenKind::Else
                | TokenKind::True
                | TokenKind::False => semantic_tokens.push(SemanticToken {
                    span: tok.span,
                    kind: SemanticTokenKind::Keyword,
                    modifiers: 0,
                }),
                TokenKind::Int | TokenKind::Float => semantic_tokens.push(SemanticToken {
                    span: tok.span,
                    kind: SemanticTokenKind::Number,
                    modifiers: 0,
                }),
                TokenKind::String => semantic_tokens.push(SemanticToken {
                    span: tok.span,
                    kind: SemanticTokenKind::String,
                    modifiers: 0,
                }),
                TokenKind::Path => semantic_tokens.push(SemanticToken {
                    span: tok.span,
                    kind: SemanticTokenKind::Path,
                    modifiers: 0,
                }),
                TokenKind::Arrow
                | TokenKind::FatArrow
                | TokenKind::EqEq
                | TokenKind::BangEq
                | TokenKind::LtEq
                | TokenKind::GtEq
                | TokenKind::AndAnd
                | TokenKind::OrOr => semantic_tokens.push(SemanticToken {
                    span: tok.span,
                    kind: SemanticTokenKind::Operator,
                    modifiers: 0,
                }),
                TokenKind::Ident => {
                    let Some(text) = source.get(tok.span.start as usize..tok.span.end as usize)
                    else {
                        continue;
                    };
                    if matches!(
                        text,
                        "Unit"
                            | "Bool"
                            | "Int"
                            | "Float"
                            | "String"
                            | "Path"
                            | "Inline"
                            | "Block"
                            | "Data"
                            | "Json"
                            | "List"
                            | "Never"
                            | "Type"
                    ) {
                        semantic_tokens.push(SemanticToken {
                            span: tok.span,
                            kind: SemanticTokenKind::Type,
                            modifiers: SEMANTIC_MOD_DEFAULT_LIBRARY,
                        });
                    } else if text == "compile_error" {
                        semantic_tokens.push(SemanticToken {
                            span: tok.span,
                            kind: SemanticTokenKind::Keyword,
                            modifiers: 0,
                        });
                    } else if type_param_names.contains(text) {
                        semantic_tokens.push(SemanticToken {
                            span: tok.span,
                            kind: SemanticTokenKind::Type,
                            modifiers: 0,
                        });
                    } else if let Some(&Binding::Struct(sid)) = scope.bindings.get(text) {
                        push_binding_info(
                            tok.span,
                            Binding::Struct(sid),
                            view,
                            decl_locations,
                            extra_decl_locations,
                            struct_locations,
                            extra_struct_locations,
                            &mut hovers,
                            &mut definitions,
                        );
                        semantic_tokens.push(SemanticToken {
                            span: tok.span,
                            kind: SemanticTokenKind::Type,
                            modifiers: 0,
                        });
                    }
                }
                _ => {}
            }
        }
    }

    // Sort and eliminate overlapping semantic tokens (earlier/narrower semantic tokens win).
    semantic_tokens.sort_by_key(|t| (t.span.start, t.span.end));
    let mut normalized_tokens: Vec<SemanticToken> = Vec::with_capacity(semantic_tokens.len());
    for tok in semantic_tokens {
        if tok.span.is_empty() {
            continue;
        }
        if let Some(prev) = normalized_tokens.last()
            && tok.span.start < prev.span.end
        {
            continue;
        }
        normalized_tokens.push(tok);
    }

    let local_scopes = sink
        .local_scopes
        .into_iter()
        .map(|(scope_span, name, ty)| LocalScopeEntry {
            scope_span,
            name,
            ty,
        })
        .collect();

    ModuleIndex {
        source,
        is_document,
        symbols,
        decl_name_spans,
        hovers,
        definitions,
        local_defs,
        local_refs,
        local_scopes,
        expr_types: sink.expr_types,
        semantic_tokens: normalized_tokens,
        scope,
    }
}

fn push_binding_semantic_token(
    span: Span,
    binding: Binding,
    extra_modifiers: u32,
    out: &mut Vec<SemanticToken>,
) {
    if span.is_empty() {
        return;
    }
    match binding {
        Binding::Constant(_) => out.push(SemanticToken {
            span,
            kind: SemanticTokenKind::Variable,
            modifiers: extra_modifiers,
        }),
        Binding::Function(decl_id) => {
            let mut modifiers = extra_modifiers;
            if decl_id.module == ModuleId::NOTIST {
                modifiers |= SEMANTIC_MOD_DEFAULT_LIBRARY;
            }
            out.push(SemanticToken {
                span,
                kind: SemanticTokenKind::Function,
                modifiers,
            });
        }
        Binding::Struct(_) => {
            out.push(SemanticToken {
                span,
                kind: SemanticTokenKind::Type,
                modifiers: extra_modifiers,
            });
        }
        Binding::Namespace(module_id) => {
            let mut modifiers = extra_modifiers;
            if module_id == ModuleId::NOTIST {
                modifiers |= SEMANTIC_MOD_DEFAULT_LIBRARY;
            }
            out.push(SemanticToken {
                span,
                kind: SemanticTokenKind::Namespace,
                modifiers,
            });
        }
    }
}

fn lookup_decl_location<'a>(
    decl_id: DeclId,
    decl_locations: &'a [Vec<DeclLocation>],
    extra_decl_locations: Option<&'a [DeclLocation]>,
) -> &'a DeclLocation {
    if decl_id.module.0 == decl_locations.len()
        && let Some(extra) = extra_decl_locations
    {
        &extra[decl_id.index]
    } else {
        &decl_locations[decl_id.module.0][decl_id.index]
    }
}

fn lookup_struct_location<'a>(
    struct_id: StructId,
    struct_locations: &'a [Vec<DeclLocation>],
    extra_struct_locations: Option<&'a [DeclLocation]>,
) -> &'a DeclLocation {
    if struct_id.module.0 == struct_locations.len()
        && let Some(extra) = extra_struct_locations
    {
        &extra[struct_id.index]
    } else {
        &struct_locations[struct_id.module.0][struct_id.index]
    }
}

#[allow(clippy::too_many_arguments)]
fn push_binding_info(
    span: Span,
    binding: Binding,
    view: &InterfaceView<'_>,
    decl_locations: &[Vec<DeclLocation>],
    extra_decl_locations: Option<&[DeclLocation]>,
    struct_locations: &[Vec<DeclLocation>],
    extra_struct_locations: Option<&[DeclLocation]>,
    hovers: &mut Vec<HoverInfo>,
    definitions: &mut Vec<DefinitionLink>,
) {
    match binding {
        Binding::Constant(decl_id) | Binding::Function(decl_id) => {
            if decl_id.module == ModuleId::NOTIST {
                let sig = &notist_builtins().display_signatures[decl_id.index];
                hovers.push(HoverInfo {
                    span,
                    contents: format!("```not\n{sig}\n```"),
                });
            } else {
                let loc = lookup_decl_location(decl_id, decl_locations, extra_decl_locations);
                definitions.push(DefinitionLink {
                    origin_span: span,
                    target_module: loc.module.clone(),
                    target_span: loc.name_span,
                });
                hovers.push(HoverInfo {
                    span,
                    contents: format!("```not\n{}\n```", loc.signature),
                });
            }
        }
        Binding::Struct(struct_id) => {
            let loc = lookup_struct_location(struct_id, struct_locations, extra_struct_locations);
            definitions.push(DefinitionLink {
                origin_span: span,
                target_module: loc.module.clone(),
                target_span: loc.name_span,
            });
            hovers.push(HoverInfo {
                span,
                contents: format!("```not\n{}\n```", loc.signature),
            });
        }
        Binding::Namespace(module_id) => {
            if module_id == ModuleId::NOTIST {
                hovers.push(HoverInfo {
                    span,
                    contents: "```not\nmodule \"notist\"\n```".to_owned(),
                });
            } else {
                let target_path = view.module_path(module_id);
                definitions.push(DefinitionLink {
                    origin_span: span,
                    target_module: target_path.to_owned(),
                    target_span: Span::new(0, 0),
                });
                hovers.push(HoverInfo {
                    span,
                    contents: format!("```not\nmodule \"{target_path}\"\n```"),
                });
            }
        }
    }
}

fn push_doc_link(
    target: &str,
    kind: LinkKind,
    span: Span,
    resolve_doc_link: &dyn Fn(&str, LinkKind) -> Option<(String, Span)>,
    definitions: &mut Vec<DefinitionLink>,
) {
    let Some((target_module, target_span)) = resolve_doc_link(target, kind) else {
        return;
    };
    definitions.push(DefinitionLink {
        origin_span: span,
        target_module,
        target_span,
    });
}

fn format_function_signature(func: &Function) -> String {
    let mut out = format!("fn {}", func.name);
    if !func.type_params.is_empty() {
        out.push('<');
        for (i, tp) in func.type_params.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&tp.name);
            out.push_str(": Type");
            if let Some(default) = &tp.default {
                out.push_str(" = ");
                out.push_str(&format_type(default));
            }
        }
        out.push('>');
    }
    if !func.parameters.is_empty() || func.default_slot.is_none() {
        out.push('(');
        for (i, p) in func.parameters.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&p.name);
            out.push_str(": ");
            out.push_str(&format_type(&p.ty));
            if let Some(default) = &p.default {
                out.push_str(" = ");
                out.push_str(&format_expr(default));
            }
        }
        out.push(')');
    }
    if let Some(slot) = &func.default_slot {
        out.push('[');
        out.push_str(&slot.name);
        out.push_str(": ");
        out.push_str(&format_type(&slot.ty));
        if let Some(default) = &slot.default {
            out.push_str(" = ");
            out.push_str(&format_expr(default));
        }
        out.push(']');
    }
    out.push_str(" -> ");
    out.push_str(&format_type(&func.returns));
    if let Some(where_expr) = &func.where_clause {
        out.push_str(" where ");
        out.push_str(&format_where(where_expr));
    }
    out
}

fn format_struct_signature(st: &StructDecl) -> String {
    match &st.kind {
        StructKind::Unit => format!("struct {};", st.name),
        StructKind::Tuple(fields) => {
            let inner = fields
                .iter()
                .map(|f| {
                    let mut s = format_type(&f.ty);
                    if let Some(default) = &f.default {
                        s.push_str(" = ");
                        s.push_str(&format_expr(default));
                    }
                    s
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("struct {}({inner});", st.name)
        }
        StructKind::Named(fields) => {
            if fields.is_empty() {
                format!("struct {} {{}}", st.name)
            } else {
                let inner = fields
                    .iter()
                    .map(|f| {
                        let mut s = format!("{}: {}", f.name, format_type(&f.ty));
                        if let Some(default) = &f.default {
                            s.push_str(" = ");
                            s.push_str(&format_expr(default));
                        }
                        s
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("struct {} {{ {inner} }}", st.name)
            }
        }
    }
}

fn format_method_signature(method: &Method) -> String {
    let mut out = format!(
        "fn {}.{}({}",
        format_type(&method.receiver_type),
        method.name,
        method.receiver_name
    );
    for p in &method.parameters {
        out.push_str(", ");
        out.push_str(&p.name);
        out.push_str(": ");
        out.push_str(&format_type(&p.ty));
        if let Some(default) = &p.default {
            out.push_str(" = ");
            out.push_str(&format_expr(default));
        }
    }
    out.push_str(") -> ");
    out.push_str(&format_type(&method.returns));
    out
}

/// Compact expression display for hover signatures; complex defaults fall back
/// to `...` rather than duplicating the full formatter.
fn format_expr(expr: &Expr) -> String {
    match &expr.kind {
        ExprKind::Unit | ExprKind::EmptyParen => "()".into(),
        ExprKind::Bool(value) => value.to_string(),
        ExprKind::Int(value) => value.to_string(),
        ExprKind::Float(value) => value.to_string(),
        ExprKind::String(value) => format!("{value:?}"),
        ExprKind::Path(value) => format!("p{value:?}"),
        ExprKind::InlineLiteral(_) => "[...]".into(),
        ExprKind::BlockLiteral(_) => "[ ... ]".into(),
        ExprKind::ListLiteral(items) => {
            let items = items
                .iter()
                .map(format_expr)
                .collect::<Vec<_>>()
                .join(", ");
            if items.is_empty() {
                "()".into()
            } else {
                format!("({items},)")
            }
        }
        ExprKind::Name(name) => name.clone(),
        ExprKind::Member(base, member) => format!("{}.{member}", format_expr(base)),
        ExprKind::TupleIndex(base, idx, _) => format!("{}.{idx}", format_expr(base)),
        ExprKind::StructLiteral { target, fields } => {
            let target_s = format_expr(target);
            if fields.is_empty() {
                format!("{target_s} {{}}")
            } else {
                let fields_s = fields
                    .iter()
                    .map(|f| format!("{}: {}", f.name, format_expr(&f.value)))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{target_s} {{ {fields_s} }}")
            }
        }
        ExprKind::Unary(op, operand) => {
            let op = match op {
                UnaryOp::Not => "!",
                UnaryOp::Neg => "-",
            };
            format!("{op}{}", format_expr(operand))
        }
        ExprKind::Binary(op, left, right) => {
            let op = match op {
                BinaryOp::Or => "||",
                BinaryOp::And => "&&",
                BinaryOp::Eq => "==",
                BinaryOp::Ne => "!=",
                BinaryOp::Lt => "<",
                BinaryOp::Le => "<=",
                BinaryOp::Gt => ">",
                BinaryOp::Ge => ">=",
                BinaryOp::Add => "+",
                BinaryOp::Sub => "-",
                BinaryOp::Mul => "*",
                BinaryOp::Div => "/",
                BinaryOp::Rem => "%",
            };
            format!("{} {op} {}", format_expr(left), format_expr(right))
        }
        ExprKind::Call(callee, args, slot) => {
            let mut out = format_expr(callee);
            if !args.is_empty() || slot.is_none() {
                let args = args.iter().map(format_expr).collect::<Vec<_>>().join(", ");
                out.push('(');
                out.push_str(&args);
                out.push(')');
            }
            if let Some(s) = slot {
                out.push_str(&format_expr(s));
            }
            out
        }
        ExprKind::MethodCall(receiver, name, args, slot) => {
            let mut out = format!("{}.{name}", format_expr(receiver));
            if !args.is_empty() || slot.is_none() {
                let args = args.iter().map(format_expr).collect::<Vec<_>>().join(", ");
                out.push('(');
                out.push_str(&args);
                out.push(')');
            }
            if let Some(s) = slot {
                out.push_str(&format_expr(s));
            }
            out
        }
        _ => "...".into(),
    }
}

fn format_where(expr: &WhereExpr) -> String {
    match &expr.kind {
        WhereExprKind::Bool(b) => b.to_string(),
        WhereExprKind::TypeEq(a, b) => format!("{} == {}", format_type(a), format_type(b)),
        WhereExprKind::TypeNe(a, b) => format!("{} != {}", format_type(a), format_type(b)),
        WhereExprKind::Not(inner) => format!("!({})", format_where(inner)),
        WhereExprKind::And(a, b) => format!("{} && {}", format_where(a), format_where(b)),
        WhereExprKind::Or(a, b) => format!("{} || {}", format_where(a), format_where(b)),
    }
}

fn extract_document_outline_and_links(
    body: &Expr,
    symbols: &mut Vec<DocumentSymbol>,
    anchors: &mut BTreeMap<String, Span>,
    explicit_anchor_spans: &mut BTreeMap<String, Span>,
    links: &mut Vec<StaticLink>,
    images: &mut Vec<StaticLink>,
) {
    let blocks = match &body.kind {
        ExprKind::BlockLiteral(blocks) => blocks,
        ExprKind::Document { body: inner, .. } | ExprKind::AttachAttrs(_, inner) => {
            match &inner.kind {
                ExprKind::BlockLiteral(blocks) => blocks,
                _ => return,
            }
        }
        _ => return,
    };

    // Pass 1: record all explicit `@(id: "...")` anchors first so auto-generated
    // heading slugs never collide with explicit IDs later in the document
    // (matching `notist-ssg::document::Document::from_block`).
    for block in blocks {
        collect_explicit_ids(block, anchors, explicit_anchor_spans);
    }

    // Pass 2: collect headings (with auto `heading_slug` dedup) and static links/images.
    let mut flat_headings: Vec<(u8, DocumentSymbol)> = Vec::new();
    for block in blocks {
        collect_block_outline_and_links(block, &mut flat_headings, anchors, links, images);
    }

    // Nest heading symbols by level.
    let mut stack: Vec<(u8, DocumentSymbol)> = Vec::new();
    let flush_top = |stack: &mut Vec<(u8, DocumentSymbol)>, out: &mut Vec<DocumentSymbol>| {
        let (_, sym) = stack.pop().expect("non-empty heading stack");
        if let Some((_, parent)) = stack.last_mut() {
            parent.children.push(sym);
        } else {
            out.push(sym);
        }
    };
    for (level, sym) in flat_headings {
        while stack.last().is_some_and(|(top_lvl, _)| *top_lvl >= level) {
            flush_top(&mut stack, symbols);
        }
        stack.push((level, sym));
    }
    while !stack.is_empty() {
        flush_top(&mut stack, symbols);
    }
}

fn collect_explicit_ids(
    block: &BlockPiece,
    anchors: &mut BTreeMap<String, Span>,
    explicit_anchor_spans: &mut BTreeMap<String, Span>,
) {
    match block {
        // Transparent nodes (`Attr`, `CodeBlock`, `Divider`) do not emit a DOM
        // element carrying `id` in `notist-html`, so they must not claim anchor
        // slugs or hide broken `#fragment` links.
        BlockPiece::Attr { .. } | BlockPiece::CodeBlock { .. } | BlockPiece::Divider { .. } => {}
        BlockPiece::Paragraph { attrs, span, .. }
        | BlockPiece::Heading { attrs, span, .. }
        | BlockPiece::Table { attrs, span, .. }
        | BlockPiece::Math { attrs, span, .. }
        | BlockPiece::Expr { attrs, span, .. } => {
            record_attr_id(attrs, *span, anchors, explicit_anchor_spans);
        }
        BlockPiece::List { items, attrs, span, .. } => {
            record_attr_id(attrs, *span, anchors, explicit_anchor_spans);
            for item in items {
                record_attr_id(&item.attrs, item.span, anchors, explicit_anchor_spans);
                // Compact single-paragraph list items unwrap `<p>` in `notist-html`,
                // so a `Paragraph`'s `id` is not emitted onto a DOM element.
                if item.blocks.len() == 1 && matches!(item.blocks[0], BlockPiece::Paragraph { .. }) {
                    continue;
                }
                for child in &item.blocks {
                    collect_explicit_ids(child, anchors, explicit_anchor_spans);
                }
            }
        }
        BlockPiece::Quote { body, attrs, span } => {
            record_attr_id(attrs, *span, anchors, explicit_anchor_spans);
            for child in body {
                collect_explicit_ids(child, anchors, explicit_anchor_spans);
            }
        }
    }
}

fn collect_block_outline_and_links(
    block: &BlockPiece,
    headings: &mut Vec<(u8, DocumentSymbol)>,
    anchors: &mut BTreeMap<String, Span>,
    links: &mut Vec<StaticLink>,
    images: &mut Vec<StaticLink>,
) {
    match block {
        BlockPiece::Attr { .. }
        | BlockPiece::CodeBlock { .. }
        | BlockPiece::Math { .. }
        | BlockPiece::Divider { .. }
        | BlockPiece::Expr { .. } => {}
        BlockPiece::Paragraph { inlines, .. } => {
            collect_inline_links(inlines, links, images);
        }
        BlockPiece::List { items, .. } => {
            for item in items {
                for child in &item.blocks {
                    collect_block_outline_and_links(child, headings, anchors, links, images);
                }
            }
        }
        BlockPiece::Quote { body, .. } => {
            for child in body {
                collect_block_outline_and_links(child, headings, anchors, links, images);
            }
        }
        BlockPiece::Table { headers, rows, .. } => {
            for cell in headers {
                collect_inline_links(cell, links, images);
            }
            for row in rows {
                for cell in row {
                    collect_inline_links(cell, links, images);
                }
            }
        }
        BlockPiece::Heading {
            level,
            title,
            attrs,
            span,
        } => {
            collect_inline_links(title, links, images);
            let title_text = inline_pieces_plain_text(title);
            let has_explicit_id = attrs_have_explicit_id(attrs);
            if !has_explicit_id && !inline_pieces_has_expr(title) {
                let base = heading_slug(&title_text);
                let mut candidate = base.clone();
                let mut n = 2usize;
                while anchors.contains_key(&candidate) {
                    candidate = format!("{base}-{n}");
                    n += 1;
                }
                anchors.insert(candidate, *span);
            }
            headings.push((
                *level,
                DocumentSymbol {
                    name: title_text,
                    detail: Some(format!("h{level}")),
                    kind: SymbolKind::Heading,
                    span: *span,
                    selection_span: *span,
                    children: Vec::new(),
                },
            ));
        }
    }
}

fn collect_inline_links(
    pieces: &[InlinePiece],
    links: &mut Vec<StaticLink>,
    images: &mut Vec<StaticLink>,
) {
    for piece in pieces {
        match piece {
            InlinePiece::Link {
                target,
                label,
                kind,
                span,
            } => {
                links.push(StaticLink {
                    target: target.clone(),
                    span: *span,
                    kind: *kind,
                });
                collect_inline_links(label, links, images);
            }
            InlinePiece::Image { target, span, .. } => {
                images.push(StaticLink {
                    target: target.clone(),
                    span: *span,
                    kind: LinkKind::Markdown,
                });
            }
            InlinePiece::Strong(xs, _) | InlinePiece::Emph(xs, _) | InlinePiece::Strike(xs, _) => {
                collect_inline_links(xs, links, images);
            }
            InlinePiece::Attributed { target, .. } => {
                collect_inline_links(std::slice::from_ref(target), links, images);
            }
            InlinePiece::Text(_, _)
            | InlinePiece::Raw(_, _)
            | InlinePiece::Math(_, _)
            | InlinePiece::Expr(_, _)
            | InlinePiece::Attr { .. } => {}
        }
    }
}

fn inline_pieces_has_expr(pieces: &[InlinePiece]) -> bool {
    pieces.iter().any(|p| match p {
        InlinePiece::Expr(_, _) => true,
        InlinePiece::Strong(xs, _)
        | InlinePiece::Emph(xs, _)
        | InlinePiece::Strike(xs, _)
        | InlinePiece::Link { label: xs, .. } => inline_pieces_has_expr(xs),
        InlinePiece::Attributed { target, .. } => {
            inline_pieces_has_expr(std::slice::from_ref(target))
        }
        _ => false,
    })
}

fn collect_expr_paths(expr: &Expr, out: &mut Vec<StaticPath>) {
    match &expr.kind {
        ExprKind::Path(raw) => {
            out.push(StaticPath {
                raw: raw.clone(),
                span: expr.span,
            });
        }
        ExprKind::InlineLiteral(pieces) => collect_inline_paths(pieces, out),
        ExprKind::BlockLiteral(pieces) => collect_block_paths(pieces, out),
        ExprKind::Document { attrs, body } => {
            for attr in attrs {
                collect_expr_paths(&attr.expr, out);
            }
            collect_expr_paths(body, out);
        }
        ExprKind::ListLiteral(items) => {
            for item in items {
                collect_expr_paths(item, out);
            }
        }
        ExprKind::StructLiteral { target, fields } => {
            collect_expr_paths(target, out);
            for field in fields {
                collect_expr_paths(&field.value, out);
            }
        }
        ExprKind::For { iterable, body, .. } => {
            collect_expr_paths(iterable, out);
            collect_expr_paths(body, out);
        }
        ExprKind::AttachAttrs(attrs, inner) => {
            for attr in attrs {
                collect_expr_paths(&attr.expr, out);
            }
            collect_expr_paths(inner, out);
        }
        ExprKind::Member(base, _)
        | ExprKind::TupleIndex(base, _, _)
        | ExprKind::Instantiate(base, _)
        | ExprKind::Unary(_, base) => collect_expr_paths(base, out),
        ExprKind::Let(_, value, body) | ExprKind::Seq(value, body) => {
            collect_expr_paths(value, out);
            collect_expr_paths(body, out);
        }
        ExprKind::Binary(_, left, right) => {
            collect_expr_paths(left, out);
            collect_expr_paths(right, out);
        }
        ExprKind::If(cond, then_b, else_b) => {
            collect_expr_paths(cond, out);
            collect_expr_paths(then_b, out);
            collect_expr_paths(else_b, out);
        }
        ExprKind::TypeMatch { arms, .. } => {
            for arm in arms {
                collect_expr_paths(&arm.body, out);
            }
        }
        ExprKind::Call(callee, args, slot) | ExprKind::MethodCall(callee, _, args, slot) => {
            collect_expr_paths(callee, out);
            for arg in args {
                collect_expr_paths(arg, out);
            }
            if let Some(s) = slot {
                collect_expr_paths(s, out);
            }
        }
        ExprKind::Unit
        | ExprKind::EmptyParen
        | ExprKind::Bool(_)
        | ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::String(_)
        | ExprKind::Name(_)
        | ExprKind::CompileError(_) => {}
    }
}

fn collect_inline_paths(pieces: &[InlinePiece], out: &mut Vec<StaticPath>) {
    for piece in pieces {
        match piece {
            InlinePiece::Attr { attrs, .. } => {
                for attr in attrs {
                    collect_expr_paths(&attr.expr, out);
                }
            }
            InlinePiece::Strong(xs, _)
            | InlinePiece::Emph(xs, _)
            | InlinePiece::Strike(xs, _)
            | InlinePiece::Link { label: xs, .. } => collect_inline_paths(xs, out),
            InlinePiece::Expr(expr, _) => collect_expr_paths(expr, out),
            InlinePiece::Attributed { attrs, target, .. } => {
                for attr in attrs {
                    collect_expr_paths(&attr.expr, out);
                }
                collect_inline_paths(std::slice::from_ref(target), out);
            }
            InlinePiece::Text(_, _)
            | InlinePiece::Raw(_, _)
            | InlinePiece::Image { .. }
            | InlinePiece::Math(_, _) => {}
        }
    }
}

fn collect_block_paths(pieces: &[BlockPiece], out: &mut Vec<StaticPath>) {
    for piece in pieces {
        match piece {
            BlockPiece::Attr { attrs, .. }
            | BlockPiece::CodeBlock { attrs, .. }
            | BlockPiece::Divider { attrs, .. }
            | BlockPiece::Math { attrs, .. } => {
                for attr in attrs {
                    collect_expr_paths(&attr.expr, out);
                }
            }
            BlockPiece::Paragraph { inlines, attrs, .. }
            | BlockPiece::Heading {
                title: inlines,
                attrs,
                ..
            } => {
                for attr in attrs {
                    collect_expr_paths(&attr.expr, out);
                }
                collect_inline_paths(inlines, out);
            }
            BlockPiece::List { items, attrs, .. } => {
                for attr in attrs {
                    collect_expr_paths(&attr.expr, out);
                }
                for item in items {
                    for attr in &item.attrs {
                        collect_expr_paths(&attr.expr, out);
                    }
                    collect_block_paths(&item.blocks, out);
                }
            }
            BlockPiece::Quote { body, attrs, .. } => {
                for attr in attrs {
                    collect_expr_paths(&attr.expr, out);
                }
                collect_block_paths(body, out);
            }
            BlockPiece::Table {
                headers,
                rows,
                attrs,
                ..
            } => {
                for attr in attrs {
                    collect_expr_paths(&attr.expr, out);
                }
                for cell in headers {
                    collect_inline_paths(cell, out);
                }
                for row in rows {
                    for cell in row {
                        collect_inline_paths(cell, out);
                    }
                }
            }
            BlockPiece::Expr { expr, attrs, .. } => {
                for attr in attrs {
                    collect_expr_paths(&attr.expr, out);
                }
                collect_expr_paths(expr, out);
            }
        }
    }
}

fn attrs_have_explicit_id(attrs: &[AttrExpr]) -> bool {
    attrs.iter().any(|attr| {
        if let ExprKind::StructLiteral { target, fields } = &attr.expr.kind
            && matches!(&target.kind, ExprKind::Name(n) if n == "Data")
        {
            fields
                .iter()
                .any(|f| f.name == "id" && matches!(&f.value.kind, ExprKind::String(_)))
        } else {
            false
        }
    })
}

fn record_attr_id(
    attrs: &[AttrExpr],
    span: Span,
    ids: &mut BTreeMap<String, Span>,
    explicit_anchor_spans: &mut BTreeMap<String, Span>,
) {
    for attr in attrs {
        if let ExprKind::StructLiteral { target, fields } = &attr.expr.kind
            && matches!(&target.kind, ExprKind::Name(n) if n == "Data")
        {
            for field in fields {
                if field.name == "id"
                    && let ExprKind::String(id) = &field.value.kind
                {
                    ids.entry(id.clone()).or_insert(span);
                    explicit_anchor_spans
                        .entry(id.clone())
                        .or_insert(field.span);
                }
            }
        }
    }
}

/// Compute a clean relative POSIX path (`./...` or `../...`) from `from_file`
/// to `to_file` (both normalized workspace-relative POSIX paths).
pub fn relative_posix_path(from_file: &str, to_file: &str) -> String {
    let from_dir = from_file.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let from_segs: Vec<&str> = from_dir.split('/').filter(|s| !s.is_empty()).collect();
    let to_segs: Vec<&str> = to_file.split('/').filter(|s| !s.is_empty()).collect();
    let common = from_segs
        .iter()
        .zip(to_segs.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let ups = from_segs.len() - common;
    let tail = to_segs[common..].join("/");
    if ups == 0 {
        format!("./{tail}")
    } else {
        format!("{}{tail}", "../".repeat(ups))
    }
}

/// Returns `true` if `name` is a valid non-keyword Notist identifier.
pub fn is_valid_ident(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    if !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return false;
    }
    !matches!(
        name,
        "fn" | "struct"
            | "let"
            | "if"
            | "else"
            | "match"
            | "where"
            | "import"
            | "as"
            | "for"
            | "in"
            | "true"
            | "false"
            | "compile_error"
    )
}

/// Returns `true` if `name` is a valid explicit `@(id: "...")` anchor identifier.
pub fn is_valid_anchor_id(name: &str) -> bool {
    !name.is_empty()
        && !name
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '#' | '"' | '\\' | '?' | '/'))
}

fn inline_pieces_plain_text(pieces: &[InlinePiece]) -> String {
    let mut out = String::new();
    for piece in pieces {
        match piece {
            InlinePiece::Text(s, _) | InlinePiece::Raw(s, _) | InlinePiece::Math(s, _) => {
                out.push_str(s)
            }
            InlinePiece::Strong(xs, _)
            | InlinePiece::Emph(xs, _)
            | InlinePiece::Strike(xs, _)
            | InlinePiece::Link { label: xs, .. } => {
                out.push_str(&inline_pieces_plain_text(xs));
            }
            InlinePiece::Image { alt, .. } => out.push_str(alt),
            InlinePiece::Attributed { target, .. } => {
                out.push_str(&inline_pieces_plain_text(std::slice::from_ref(target)));
            }
            InlinePiece::Expr(_, _) | InlinePiece::Attr { .. } => {}
        }
    }
    out
}
