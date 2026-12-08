//! Pure in-memory IDE / LSP semantic analysis layer for `.not` modules and
//! `.not` documents.
//!
//! Designed to be error-tolerant: even when files contain syntax errors,
//! missing imports, or partial expressions while typing, all valid symbols,
//! hovers, go-to-definition targets, and type-aware completions remain queryable.

use crate::ast::{
    AttrLiteral, BinaryOp, BlockPiece, DOC_ENTRY, Decl, Expr, ExprKind, Function, Import, ImportKind,
    InlinePiece, Method, Module, Span, Type, UnaryOp, WhereExpr, WhereExprKind,
};
use crate::builtin::{builtin_methods_for_type, notist_builtins};
use crate::check::{
    Binding, DeclId, FunctionSig, InstanceKey, InterfaceView, MethodSig, ModuleId, ModuleScope,
    SemanticSink, TypeError, check_module_bodies_with_sink, format_type, specialize_roots,
    substitute_type,
};
use crate::module::{
    ProjectDiagnostic, ProjectDiagnosticKind, normalize_path, resolve_import_path,
    resolve_module_graph,
};
use crate::parser::parse_file_with_frontends;
use std::collections::{HashMap, HashSet};

pub use crate::module::DiagnosticPhase;

/// Alias for the unified core diagnostic (`ProjectDiagnostic`).
pub type IdeDiagnostic = ProjectDiagnostic;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind {
    Function,
    Method,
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionCandidate {
    pub label: String,
    pub kind: CompletionKind,
    pub detail: Option<String>,
    pub replace_span: Span,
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
    hovers: Vec<HoverInfo>,
    definitions: Vec<DefinitionLink>,
    local_scopes: Vec<LocalScopeEntry>,
    expr_types: Vec<(Span, Type)>,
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
    decl_locations: Vec<Vec<DeclLocation>>,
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
        let mut diagnostics: Vec<IdeDiagnostic> = Vec::new();
        let mut module_paths: Vec<String> = Vec::with_capacity(files.len());
        let mut sources: Vec<String> = Vec::with_capacity(files.len());
        let mut parsed_modules: Vec<Module> = Vec::with_capacity(files.len());
        let mut module_indices: HashMap<String, usize> = HashMap::with_capacity(files.len());

        for &(raw_path, source) in files {
            let path = normalize_path(raw_path).unwrap_or_else(|| raw_path.to_owned());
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

        let count = parsed_modules.len();

        // Layer 1 (shared with `module::check_parsed_modules`): interface extraction,
        // import resolution, resilient topological ordering, and scope construction.
        let module_ids: HashMap<String, ModuleId> = module_indices
            .iter()
            .map(|(path, &idx)| (path.clone(), ModuleId(idx)))
            .collect();
        let module_refs: Vec<&Module> = parsed_modules.iter().collect();
        let graph = resolve_module_graph(module_paths, module_ids, &module_refs);
        let module_paths = graph.module_paths;
        let exports = graph.exports;
        let signatures = graph.signatures;
        let resolved_imports = graph.resolved_imports;
        let mut scopes: Vec<Option<ModuleScope>> = graph.scopes.into_iter().map(Some).collect();
        diagnostics.extend(graph.diagnostics);

        // IDE-only pass: extract declaration locations, document outlines, and anchor IDs.
        let mut decl_locations: Vec<Vec<DeclLocation>> = Vec::with_capacity(count);
        let mut doc_ids: HashMap<String, HashMap<String, Span>> = HashMap::new();
        let mut module_symbols: Vec<Vec<DocumentSymbol>> = Vec::with_capacity(count);

        for idx in 0..count {
            let module = &parsed_modules[idx];
            let path = &module_paths[idx];
            let is_doc = !path.ends_with(".not");

            let mut locs = Vec::new();
            let mut syms = Vec::new();
            let mut ids_for_doc = HashMap::new();

            for decl in &module.declarations {
                match decl {
                    Decl::Import(_) => {}
                    Decl::Function(func) => {
                        let sig = format_function_signature(func);
                        locs.push(DeclLocation {
                            module: path.clone(),
                            name_span: func.name_span,
                            signature: sig.clone(),
                        });
                        if is_doc && func.name == DOC_ENTRY {
                            if let Some(body) = &func.body {
                                extract_document_outline(body, &mut syms, &mut ids_for_doc);
                            }
                        } else {
                            syms.push(DocumentSymbol {
                                name: func.name.clone(),
                                detail: Some(sig),
                                kind: SymbolKind::Function,
                                span: func.span,
                                selection_span: func.name_span,
                                children: Vec::new(),
                            });
                        }
                    }
                    Decl::Method(method) => {
                        let sig = format_method_signature(method);
                        locs.push(DeclLocation {
                            module: path.clone(),
                            name_span: method.name_span,
                            signature: sig.clone(),
                        });
                        syms.push(DocumentSymbol {
                            name: format!("{}.{}", format_type(&method.receiver_type), method.name),
                            detail: Some(sig),
                            kind: SymbolKind::Method,
                            span: method.span,
                            selection_span: method.name_span,
                            children: Vec::new(),
                        });
                    }
                }
            }

            if is_doc {
                doc_ids.insert(path.clone(), ids_for_doc);
            }
            decl_locations.push(locs);
            module_symbols.push(syms);
        }

        // Layer 2: single-pass body type checking + semantic sink recording.
        let view = InterfaceView {
            module_paths: &module_paths,
            exports: &exports,
            signatures: &signatures,
            extra_signatures: None,
        };
        let mut checked_decls = Vec::with_capacity(count);
        let mut sinks = Vec::with_capacity(count);
        let mut all_bodies_clean = true;
        for idx in 0..count {
            let scope = scopes[idx].as_ref().expect("every module has a scope");
            let (decls, body_diags, sink) = check_module_bodies_with_sink(
                &module_paths[idx],
                &sources[idx],
                &parsed_modules[idx],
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
                specialize_roots(&checked_decls, &mono_roots, &HashMap::new())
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
        let mut modules = Vec::with_capacity(count);
        for (idx, sink) in sinks.into_iter().enumerate() {
            let scope = scopes[idx].take().expect("scope present");
            let (hovers, definitions, local_scopes, expr_types) = build_module_semantic_index(
                &module_paths[idx],
                &parsed_modules[idx],
                &resolved_imports[idx],
                sink,
                &view,
                &decl_locations,
                &doc_ids,
                &module_indices,
            );

            modules.push(ModuleIndex {
                source: sources[idx].clone(),
                is_document: !module_paths[idx].ends_with(".not"),
                symbols: std::mem::take(&mut module_symbols[idx]),
                hovers,
                definitions,
                local_scopes,
                expr_types,
                scope,
            });
        }

        Self {
            diagnostics,
            module_indices,
            module_paths,
            modules,
            exports,
            signatures,
            decl_locations,
        }
    }

    pub fn diagnostics(&self) -> &[IdeDiagnostic] {
        &self.diagnostics
    }

    pub fn diagnostics_for(&self, path: &str) -> Vec<&IdeDiagnostic> {
        let key = normalize_path(path).unwrap_or_else(|| path.to_owned());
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
        self.modules[idx]
            .hovers
            .iter()
            .filter(|h| !h.span.is_empty() && h.span.contains(offset))
            .min_by_key(|h| h.span.len())
            .or_else(|| {
                // Also match when cursor sits right at the end of an identifier.
                self.modules[idx]
                    .hovers
                    .iter()
                    .filter(|h| !h.span.is_empty() && h.span.contains_inclusive(offset))
                    .min_by_key(|h| h.span.len())
            })
    }

    pub fn goto_definition(&self, path: &str, offset: u32) -> Option<DefinitionTarget> {
        let idx = self.find_module(path)?;
        let link = self.modules[idx]
            .definitions
            .iter()
            .filter(|d| !d.origin_span.is_empty() && d.origin_span.contains(offset))
            .min_by_key(|d| d.origin_span.len())
            .or_else(|| {
                self.modules[idx]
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

    pub fn completions(&self, path: &str, offset: u32) -> Vec<CompletionCandidate> {
        let Some(idx) = self.find_module(path) else {
            return Vec::new();
        };
        let module = &self.modules[idx];
        let offset_usize = (offset as usize).min(module.source.len());

        let Some(ctx) = completion_context(&module.source, offset_usize, module.is_document) else {
            return Vec::new();
        };

        let mut items: Vec<CompletionCandidate> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        if let Some(receiver_expr_text) = ctx.dot_receiver {
            // 1. Try namespace path resolution (e.g. `math.`, `notist.`, or `a.b.`)
            if let Some(target_module) = self.resolve_namespace_chain(idx, &receiver_expr_text) {
                let mut entries: Vec<(&String, &Binding)> = self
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
                        Binding::Function(decl_id) => (
                            CompletionKind::Function,
                            Some(self.display_signature_for(*decl_id).to_owned()),
                        ),
                        Binding::Namespace(m) => (
                            CompletionKind::Module,
                            Some(format!("module \"{}\"", self.module_path_for(*m))),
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
            let receiver_ty = self
                .infer_receiver_type(module, &receiver_expr_text, ctx.dot_offset, offset)
                .or_else(|| {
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
                    let sig = self.signature_for(decl_id);
                    if sig.type_params.is_empty() {
                        Some(sig.returns.clone())
                    } else {
                        let defaults: Option<Vec<Type>> = sig
                            .type_param_defaults
                            .iter()
                            .cloned()
                            .collect();
                        defaults.map(|args| substitute_type(&sig.returns, &sig.type_params, &args))
                    }
                });

            if let Some(recv_ty) = receiver_ty {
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
                        detail: Some(
                            self.decl_locations[sig.id.module.0][sig.id.index]
                                .signature
                                .clone(),
                        ),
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

        // Bare identifier / `#` completion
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

        // 2. Module scope bindings (local functions, imported functions, namespaces)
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
                Binding::Function(decl_id) => (
                    CompletionKind::Function,
                    Some(self.display_signature_for(*decl_id).to_owned()),
                ),
                Binding::Namespace(m) => (
                    CompletionKind::Module,
                    Some(format!("module \"{}\"", self.module_path_for(*m))),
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
            for ty_name in ["Unit", "Bool", "Int", "Float", "String", "Inline", "Block"] {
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
                "let",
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

    fn find_module(&self, path: &str) -> Option<usize> {
        let key = normalize_path(path).unwrap_or_else(|| path.to_owned());
        self.module_indices.get(&key).copied()
    }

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
        } else {
            &self.signatures[id.module.0][id.index]
        }
    }

    fn display_signature_for(&self, id: DeclId) -> &str {
        if id.module == ModuleId::NOTIST {
            &notist_builtins().display_signatures[id.index]
        } else {
            &self.decl_locations[id.module.0][id.index].signature
        }
    }

    fn module_path_for(&self, module: ModuleId) -> &str {
        if module == ModuleId::NOTIST {
            "notist"
        } else {
            &self.module_paths[module.0]
        }
    }

    fn resolve_namespace_chain(&self, module_idx: usize, chain: &str) -> Option<ModuleId> {
        let mut parts = chain.split('.');
        let first = parts.next()?.trim();
        let mut current = match self.modules[module_idx].scope.bindings.get(first) {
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

    fn infer_receiver_type(
        &self,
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
}

struct CompletionCtx {
    dot_receiver: Option<String>,
    dot_offset: u32,
    partial: String,
    replace_span: Span,
    after_hash: bool,
}

fn completion_context(source: &str, offset: usize, is_document: bool) -> Option<CompletionCtx> {
    let bytes = source.as_bytes();
    let offset = offset.min(bytes.len());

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
        let receiver = source[recv_start..recv_end].to_owned();
        if is_document && !preceded_by_hash(bytes, recv_start) {
            return None;
        }
        return Some(CompletionCtx {
            dot_receiver: Some(receiver),
            dot_offset: dot_pos as u32,
            partial,
            replace_span,
            after_hash: preceded_by_hash(bytes, recv_start),
        });
    }

    let after_hash = ident_start > 0 && bytes[ident_start - 1] == b'#';
    if is_document && !after_hash {
        // In `.not` documents, only trigger code completion after `#` (or inside `#(...)`).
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
    module: &Module,
    imports: &[(&Import, ModuleId)],
    sink: SemanticSink,
    view: &InterfaceView<'_>,
    decl_locations: &[Vec<DeclLocation>],
    doc_ids: &HashMap<String, HashMap<String, Span>>,
    module_indices: &HashMap<String, usize>,
) -> (
    Vec<HoverInfo>,
    Vec<DefinitionLink>,
    Vec<LocalScopeEntry>,
    Vec<(Span, Type)>,
) {
    let mut hovers = Vec::new();
    let mut definitions = Vec::new();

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
                            &mut hovers,
                            &mut definitions,
                        );
                        if member.alias_span != member.name_span {
                            push_binding_info(
                                member.alias_span,
                                binding,
                                view,
                                decl_locations,
                                &mut hovers,
                                &mut definitions,
                            );
                        }
                    }
                }
            }
            ImportKind::Default | ImportKind::Wildcard { .. } => {}
        }
    }

    // 2. Declaration header hovers
    for decl in &module.declarations {
        match decl {
            Decl::Import(_) => {}
            Decl::Function(func) => {
                if !func.name_span.is_empty() {
                    hovers.push(HoverInfo {
                        span: func.name_span,
                        contents: format!("```not\n{}\n```", format_function_signature(func)),
                    });
                }
            }
            Decl::Method(method) => {
                hovers.push(HoverInfo {
                    span: method.name_span,
                    contents: format!("```not\n{}\n```", format_method_signature(method)),
                });
            }
        }
    }

    // 3. Semantic events recorded directly by `check::Checker`
    for (span, name, ty, is_let) in sink.local_defs {
        let prefix = if is_let { "let " } else { "" };
        hovers.push(HoverInfo {
            span,
            contents: format!("```not\n{prefix}{name}: {}\n```", format_type(&ty)),
        });
    }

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
    }

    for (span, binding) in sink.binding_refs {
        push_binding_info(
            span,
            binding,
            view,
            decl_locations,
            &mut hovers,
            &mut definitions,
        );
    }

    for (span, decl_id) in sink.method_refs {
        let loc = &decl_locations[decl_id.module.0][decl_id.index];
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
    }

    for (span, target) in sink.doc_links {
        push_doc_link(
            module_path,
            &target,
            span,
            doc_ids,
            module_indices,
            &mut definitions,
        );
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

    (hovers, definitions, local_scopes, sink.expr_types)
}

fn push_binding_info(
    span: Span,
    binding: Binding,
    view: &InterfaceView<'_>,
    decl_locations: &[Vec<DeclLocation>],
    hovers: &mut Vec<HoverInfo>,
    definitions: &mut Vec<DefinitionLink>,
) {
    match binding {
        Binding::Function(decl_id) => {
            if decl_id.module == ModuleId::NOTIST {
                let sig = &notist_builtins().display_signatures[decl_id.index];
                hovers.push(HoverInfo {
                    span,
                    contents: format!("```not\n{sig}\n```"),
                });
            } else {
                let loc = &decl_locations[decl_id.module.0][decl_id.index];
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
    module_path: &str,
    target: &str,
    span: Span,
    doc_ids: &HashMap<String, HashMap<String, Span>>,
    module_indices: &HashMap<String, usize>,
    definitions: &mut Vec<DefinitionLink>,
) {
    if target.starts_with("http://") || target.starts_with("https://") {
        return;
    }
    let (path_part, anchor) = match target.split_once('#') {
        Some((p, a)) => (p, Some(a)),
        None => (target, None),
    };
    let target_module = if path_part.is_empty() {
        module_path.to_owned()
    } else {
        match resolve_import_path(module_path, path_part) {
            Ok(resolved) if module_indices.contains_key(&resolved) => resolved,
            _ => return,
        }
    };
    let target_span = if let Some(anchor) = anchor.filter(|a| !a.is_empty()) {
        doc_ids
            .get(&target_module)
            .and_then(|ids| ids.get(anchor))
            .copied()
            .unwrap_or(Span::new(0, 0))
    } else {
        Span::new(0, 0)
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

fn extract_document_outline(
    body: &Expr,
    symbols: &mut Vec<DocumentSymbol>,
    ids: &mut HashMap<String, Span>,
) {
    let blocks = match &body.kind {
        ExprKind::BlockLiteral(blocks) => blocks,
        ExprKind::AttachAttrs(_, inner) => match &inner.kind {
            ExprKind::BlockLiteral(blocks) => blocks,
            _ => return,
        },
        _ => return,
    };

    let mut flat_headings: Vec<(u8, DocumentSymbol)> = Vec::new();
    for block in blocks {
        collect_block_outline(block, &mut flat_headings, ids);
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

fn collect_block_outline(
    block: &BlockPiece,
    headings: &mut Vec<(u8, DocumentSymbol)>,
    ids: &mut HashMap<String, Span>,
) {
    let attrs = match block {
        BlockPiece::Attr { .. } => None,
        BlockPiece::Paragraph { attrs, span, .. }
        | BlockPiece::CodeBlock { attrs, span, .. }
        | BlockPiece::List { attrs, span, .. }
        | BlockPiece::Quote { attrs, span, .. }
        | BlockPiece::Table { attrs, span, .. }
        | BlockPiece::Math { attrs, span, .. }
        | BlockPiece::Divider { attrs, span }
        | BlockPiece::Expr { attrs, span, .. } => {
            record_attr_id(attrs, *span, ids);
            None
        }
        BlockPiece::Heading {
            level,
            title,
            attrs,
            span,
        } => {
            record_attr_id(attrs, *span, ids);
            let title_text = inline_pieces_plain_text(title);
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
            Some(())
        }
    };
    let _ = attrs;
}

fn record_attr_id(attrs: &[crate::ast::AttrEntry], span: Span, ids: &mut HashMap<String, Span>) {
    for entry in attrs {
        if entry.key == "id"
            && let AttrLiteral::String(id) = &entry.value
        {
            ids.entry(id.clone()).or_insert(span);
        }
    }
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
