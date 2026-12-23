//! Multi-file module graph, static import binding, per-module checking, and
//! entry-reachability specialization/lowering. Pure in-memory inputs; no filesystem IO.
//!
//! Architecture deliberately separates three layers so future tooling queries
//! and body-level incremental reuse plug in without redesign:
//! 1. Per-file parsing (`parse`) and body-independent interface extraction;
//! 2. Topological import resolution and per-module body checking (`check_module_bodies`);
//! 3. Reachability-driven specialization & lowering to a dense executable `CheckedProgram`.

use crate::ast::{BlockPiece, DOC_ENTRY, Decl, Expr, ExprKind, Import, ImportKind, InlinePiece, Module, Span, Type};
use crate::builtin::notist_builtins;
use crate::check::{
    Binding, CheckedDecl, CheckedExpr, CheckedFunction, CheckedProgram, CheckedStruct, DeclId,
    FunctionSig, InstanceKey, InterfaceView, MethodSig, ModuleId, ModuleInterface, ModuleScope,
    SemanticSink, SharedLowered, SignatureMismatch, StructSig, StructSigKind, TypeError,
    check_module_bodies, check_module_bodies_with_sink, check_standalone_expr,
    check_standalone_expr_expected, check_struct_default_cycles, collect_local_decls,
    collect_struct_schemas, format_type_error, resolve_module_interface,
    specialize_document_against_shared, specialize_roots, specialize_shared_modules,
    validate_replacement_signatures,
};
use crate::content::{Block, Inline};
use crate::data::TypeId;
use crate::editor::WidgetSlotKind;
use crate::eval::{EvalLimits, ExecutionError, Value, eval_expr_with_shared_limits};
use crate::frontend::{embedded, parse_markdown_document};
use crate::lexer::ParseDiagnostic;
use crate::package::{PackageId, PackageImportContext, is_canonical_package_module};
use crate::parser::{parse_expr, parse_file};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticPhase {
    Parse,
    Type,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentError {
    Diagnostics(Vec<ProjectDiagnostic>),
    Execution(ExecutionError),
}

/// Evaluated Content IR payload produced for an isolated live-preview widget slot.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum WidgetValue {
    Block(Block),
    Inline(Inline),
}

/// Unified core diagnostic used across both strict compilation and IDE analysis.
pub type CoreDiagnostic = ProjectDiagnostic;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectDiagnostic {
    pub module: String,
    pub kind: ProjectDiagnosticKind,
}

impl ProjectDiagnostic {
    pub fn span(&self) -> Span {
        match &self.kind {
            ProjectDiagnosticKind::Parse(p) => p.span,
            ProjectDiagnosticKind::Type { span, .. } => *span,
        }
    }

    pub fn phase(&self) -> DiagnosticPhase {
        match &self.kind {
            ProjectDiagnosticKind::Parse(_) => DiagnosticPhase::Parse,
            ProjectDiagnosticKind::Type { .. } => DiagnosticPhase::Type,
        }
    }

    pub fn is_parse(&self) -> bool {
        matches!(self.kind, ProjectDiagnosticKind::Parse(_))
    }

    pub fn message(&self) -> String {
        match &self.kind {
            ProjectDiagnosticKind::Parse(p) => p.message.clone(),
            ProjectDiagnosticKind::Type { error, .. } => format_type_error(error),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectDiagnosticKind {
    Parse(ParseDiagnostic),
    Type {
        declaration: String,
        span: Span,
        error: TypeError,
    },
}

/// A statically checked and specialized standalone document (`.not` or `.md`)
/// that borrows pre-lowered shared functions from its parent `CheckedProject`
/// without duplicating them. Safe to produce in parallel and evaluate later.
#[derive(Debug)]
pub struct CheckedDocument {
    doc_path: String,
    entry_body: CheckedExpr,
    extra_functions: Vec<CheckedFunction>,
}

impl CheckedDocument {
    /// Normalized virtual path of this checked document.
    pub fn path(&self) -> &str {
        &self.doc_path
    }

    /// Number of document-local or newly instantiated generic functions owned
    /// exclusively by this document (0 when only pre-lowered shared functions
    /// are called).
    pub fn extra_function_count(&self) -> usize {
        self.extra_functions.len()
    }

    /// Inspect the document entry before evaluation, returning `(attrs, blocks)`.
    /// Each top-level AST [`BlockPiece`] lowers to one entry in `blocks` at the
    /// same index, and each document-level AST [`AttrExpr`] lowers to one entry
    /// in `attrs` at the same index.
    #[cfg(feature = "serde")]
    pub fn document_parts(
        &self,
        attr_indices: Option<&[usize]>,
        block_indices: Option<&[usize]>,
    ) -> Option<(impl serde::Serialize + '_, impl serde::Serialize + '_)> {
        let CheckedExpr::Document(body, attrs, _) = &self.entry_body else {
            return None;
        };
        let CheckedExpr::BlockFragment(items, _, _) = body.as_ref() else {
            return None;
        };
        let selected_attrs: Vec<&CheckedExpr> = match attr_indices {
            Some(idxs) => idxs.iter().filter_map(|&i| attrs.get(i)).collect(),
            None => attrs.iter().collect(),
        };
        let selected_blocks: Vec<&CheckedExpr> = match block_indices {
            Some(idxs) => idxs.iter().filter_map(|&i| items.get(i)).collect(),
            None => items.iter().collect(),
        };
        Some((selected_attrs, selected_blocks))
    }
}

/// Specification for rebinding calls from `(from_module, from_name)` to
/// `(to_module, to_name)` during specialization.
///
/// Pass `"notist"` for `from_module` or `to_module` to refer to the built-in
/// `notist` module (e.g. `notist.math`, `notist.heading`, `notist.table`), or
/// a virtual module path (e.g. `"modules/katex/lib.not"`) to refer to a `.not`
/// module in the `CheckedProject`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacementSpec {
    pub from_module: String,
    pub from_name: String,
    pub to_module: String,
    pub to_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacementError {
    pub index: usize,
    pub kind: ReplacementErrorKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplacementErrorKind {
    UnknownModule {
        module: String,
    },
    UnknownExport {
        module: String,
        name: String,
    },
    NotFunction {
        module: String,
        name: String,
    },
    TypeArityMismatch {
        from: String,
        to: String,
        expected: usize,
        actual: usize,
    },
    TypeParamDefaultMismatch {
        from: String,
        to: String,
        param_index: usize,
    },
    ValueDefaultsMismatch {
        from: String,
        to: String,
        expected: usize,
        actual: usize,
    },
    SignatureMismatch {
        from: String,
        to: String,
        expected: String,
        actual: String,
    },
    WhereClauseMismatch {
        from: String,
        to: String,
    },
    SpecializationDiagnostic(ProjectDiagnostic),
}

pub fn format_replacement_error(error: &ReplacementError) -> String {
    let idx = error.index;
    match &error.kind {
        ReplacementErrorKind::UnknownModule { module } => {
            format!("replacement #{idx}: unknown module `{module}`")
        }
        ReplacementErrorKind::UnknownExport { module, name } => {
            format!("replacement #{idx}: module `{module}` has no export `{name}`")
        }
        ReplacementErrorKind::NotFunction { module, name } => {
            format!("replacement #{idx}: `{module}.{name}` is not a function")
        }
        ReplacementErrorKind::TypeArityMismatch {
            from,
            to,
            expected,
            actual,
        } => format!(
            "replacement #{idx}: `{to}` has {actual} type parameter(s), expected {expected} to match `{from}`"
        ),
        ReplacementErrorKind::TypeParamDefaultMismatch {
            from,
            to,
            param_index,
        } => format!(
            "replacement #{idx}: `{to}` has a different default on type parameter #{param_index} than `{from}`"
        ),
        ReplacementErrorKind::ValueDefaultsMismatch {
            from,
            to,
            expected,
            actual,
        } => format!(
            "replacement #{idx}: `{to}` requires {actual} parameter(s), expected {expected} to match `{from}`"
        ),
        ReplacementErrorKind::SignatureMismatch {
            from,
            to,
            expected,
            actual,
        } => format!(
            "replacement #{idx}: `{to}` has signature `{actual}`, expected `{expected}` to match `{from}`"
        ),
        ReplacementErrorKind::WhereClauseMismatch { from, to } => format!(
            "replacement #{idx}: `where` clause on `{to}` is stricter than `{from}`"
        ),
        ReplacementErrorKind::SpecializationDiagnostic(diag) => match &diag.kind {
            ProjectDiagnosticKind::Parse(p) => {
                format!("replacement #{idx}: {}: {}", diag.module, p.message)
            }
            ProjectDiagnosticKind::Type {
                declaration, error, ..
            } => format!(
                "replacement #{idx}: {} ({declaration}): {}",
                diag.module,
                format_type_error(error)
            ),
        },
    }
}

#[derive(Debug)]
struct CheckedProjectInner {
    module_paths: Vec<String>,
    module_ids: HashMap<String, ModuleId>,
    exports: Vec<HashMap<String, Binding>>,
    signatures: Vec<Vec<FunctionSig>>,
    structs: Vec<Vec<StructSig>>,
    struct_schemas: HashMap<TypeId, StructSigKind>,
    local_methods: Vec<HashMap<(Type, String), MethodSig>>,
    scopes: Vec<ModuleScope>,
    decls: Vec<Vec<CheckedDecl>>,
    checked_structs: Vec<Vec<CheckedStruct>>,
    import_context: Arc<PackageImportContext>,
}

/// Checked multi-module semantic result. All modules and declarations have been
/// statically checked, and monomorphic shared declarations have been pre-lowered
/// once so standalone documents can reference them by `FunctionId` without
/// duplication.
///
/// Immutable and `Sync`, so any number of standalone `.not`/`.md` documents can
/// be checked and evaluated against it in parallel without cloning shared modules.
#[derive(Debug)]
pub struct CheckedProject {
    inner: Arc<CheckedProjectInner>,
    replacements: HashMap<DeclId, DeclId>,
    shared_lowered: SharedLowered,
}

fn module_label(module_paths: &[String], id: ModuleId) -> String {
    if id == ModuleId::NOTIST {
        "notist".to_owned()
    } else {
        module_paths[id.0].clone()
    }
}

fn build_shared_roots(
    decls: &[Vec<CheckedDecl>],
    replacements: &HashMap<DeclId, DeclId>,
) -> Vec<InstanceKey> {
    let mut roots = Vec::new();
    for (m_idx, mod_decls) in decls.iter().enumerate() {
        for (d_idx, decl) in mod_decls.iter().enumerate() {
            if decl.type_params.is_empty() {
                roots.push(InstanceKey {
                    decl: DeclId {
                        module: ModuleId(m_idx),
                        index: d_idx,
                    },
                    type_args: Vec::new(),
                });
            }
        }
    }
    for &from_id in replacements.keys() {
        if from_id == DeclId::NOTIST_MATH {
            roots.push(InstanceKey {
                decl: DeclId::NOTIST_MATH,
                type_args: vec![Type::Inline],
            });
            roots.push(InstanceKey {
                decl: DeclId::NOTIST_MATH,
                type_args: vec![Type::Block],
            });
            roots.push(InstanceKey {
                decl: DeclId::NOTIST_DISPLAY_MATH,
                type_args: Vec::new(),
            });
        } else if from_id == DeclId::NOTIST_LINK || from_id == DeclId::NOTIST_IMAGE {
            roots.push(InstanceKey {
                decl: from_id,
                type_args: vec![Type::String],
            });
            roots.push(InstanceKey {
                decl: from_id,
                type_args: vec![Type::Path],
            });
        } else if from_id.module == ModuleId::NOTIST
            && notist_builtins().decls[from_id.index].type_params.is_empty()
        {
            roots.push(InstanceKey {
                decl: from_id,
                type_args: Vec::new(),
            });
        }
    }
    roots
}

fn resolve_replacement_endpoint<'a>(
    inner: &'a CheckedProjectInner,
    raw_module: &str,
    name: &str,
) -> Result<(DeclId, &'a FunctionSig, String), ReplacementErrorKind> {
    if raw_module == "notist" {
        let builtins = notist_builtins();
        return match builtins.exports.get(name) {
            Some(&Binding::Function(id)) => Ok((
                id,
                &builtins.signatures[id.index],
                format!("notist.{name}"),
            )),
            Some(Binding::Constant(_) | Binding::Namespace(_) | Binding::Struct(_)) => {
                Err(ReplacementErrorKind::NotFunction {
                    module: "notist".into(),
                    name: name.to_owned(),
                })
            }
            None => Err(ReplacementErrorKind::UnknownExport {
                module: "notist".into(),
                name: name.to_owned(),
            }),
        };
    }

    let mod_path = normalize_module_key(raw_module).unwrap_or_else(|| raw_module.to_owned());
    let Some(&mod_id) = inner.module_ids.get(&mod_path) else {
        return Err(ReplacementErrorKind::UnknownModule { module: mod_path });
    };
    match inner.exports[mod_id.0].get(name) {
        Some(&Binding::Function(id)) => {
            let sig = if id.module == ModuleId::NOTIST {
                &notist_builtins().signatures[id.index]
            } else {
                &inner.signatures[id.module.0][id.index]
            };
            Ok((id, sig, format!("{mod_path}::{name}")))
        }
        Some(Binding::Constant(_) | Binding::Namespace(_) | Binding::Struct(_)) => {
            Err(ReplacementErrorKind::NotFunction {
                module: mod_path,
                name: name.to_owned(),
            })
        }
        None => Err(ReplacementErrorKind::UnknownExport {
            module: mod_path,
            name: name.to_owned(),
        }),
    }
}

impl CheckedProject {
    /// Produce a derived `CheckedProject` sharing the same checked module ASTs
    /// (`Arc`) while rebinding calls according to `specs` during specialization.
    ///
    /// Rules are validated against static signatures/contracts and folded
    /// sequentially in slice order without fixed-point looping (`A -> B` then
    /// `B -> C` yields `A -> C`, whereas `B -> C` then `A -> B` yields `A -> B`
    /// and `B -> C`). Calls to `from` inside `to`'s own body remain bound to the
    /// original `from` so wrapper functions do not recurse infinitely.
    pub fn with_replacements(
        &self,
        specs: &[ReplacementSpec],
    ) -> Result<CheckedProject, Vec<ReplacementError>> {
        let inner = &self.inner;
        let mut errors = Vec::new();
        let mut effective = self.replacements.clone();

        for (index, spec) in specs.iter().enumerate() {
            let (from_id, from_sig, from_label) =
                match resolve_replacement_endpoint(inner, &spec.from_module, &spec.from_name) {
                    Ok(v) => v,
                    Err(kind) => {
                        errors.push(ReplacementError { index, kind });
                        continue;
                    }
                };
            let (to_id, to_sig, to_label) =
                match resolve_replacement_endpoint(inner, &spec.to_module, &spec.to_name) {
                    Ok(v) => v,
                    Err(kind) => {
                        errors.push(ReplacementError { index, kind });
                        continue;
                    }
                };

            if let Err(mismatch) = validate_replacement_signatures(from_sig, to_sig) {
                let kind = match mismatch {
                    SignatureMismatch::TypeArity { expected, actual } => {
                        ReplacementErrorKind::TypeArityMismatch {
                            from: from_label,
                            to: to_label,
                            expected,
                            actual,
                        }
                    }
                    SignatureMismatch::TypeParamDefault { param_index } => {
                        ReplacementErrorKind::TypeParamDefaultMismatch {
                            from: from_label,
                            to: to_label,
                            param_index,
                        }
                    }
                    SignatureMismatch::ValueDefaults { expected, actual } => {
                        ReplacementErrorKind::ValueDefaultsMismatch {
                            from: from_label,
                            to: to_label,
                            expected,
                            actual,
                        }
                    }
                    SignatureMismatch::Signature { expected, actual } => {
                        ReplacementErrorKind::SignatureMismatch {
                            from: from_label,
                            to: to_label,
                            expected,
                            actual,
                        }
                    }
                    SignatureMismatch::WhereClause => ReplacementErrorKind::WhereClauseMismatch {
                        from: from_label,
                        to: to_label,
                    },
                };
                errors.push(ReplacementError { index, kind });
                continue;
            }

            for val in effective.values_mut() {
                if *val == from_id {
                    *val = to_id;
                }
            }
            if from_id == to_id {
                effective.remove(&from_id);
            } else {
                effective.insert(from_id, to_id);
            }
            effective.retain(|k, v| k != v);
        }

        if !errors.is_empty() {
            return Err(errors);
        }

        let roots = build_shared_roots(&inner.decls, &effective);
        let shared_lowered = specialize_shared_modules(
            &inner.decls,
            &inner.checked_structs,
            &roots,
            &effective,
        )
        .map_err(|spec_errs| {
                let last_index = specs.len().saturating_sub(1);
                spec_errs
                    .into_iter()
                    .map(|(module_id, diag)| ReplacementError {
                        index: last_index,
                        kind: ReplacementErrorKind::SpecializationDiagnostic(ProjectDiagnostic {
                            module: module_label(&inner.module_paths, module_id),
                            kind: ProjectDiagnosticKind::Type {
                                declaration: diag.declaration,
                                span: diag.span,
                                error: diag.error,
                            },
                        }),
                    })
                    .collect::<Vec<_>>()
            })?;

        Ok(CheckedProject {
            inner: Arc::clone(&self.inner),
            replacements: effective,
            shared_lowered,
        })
    }

    /// Specialize and lower only functions and methods reachable from
    /// `(module_path, entry)` into a compact executable `CheckedProgram`.
    pub fn lower_entry(
        &self,
        module_path: &str,
        entry: &str,
    ) -> Result<CheckedProgram, ExecutionError> {
        let inner = &self.inner;
        let normalized = normalize_module_key(module_path)
            .ok_or_else(|| ExecutionError::UnknownEntry(format!("{module_path}::{entry}")))?;
        let Some(&module_id) = inner.module_ids.get(&normalized) else {
            return Err(ExecutionError::UnknownEntry(format!(
                "{module_path}::{entry}"
            )));
        };
        let Some(&Binding::Function(root_id)) = inner.exports[module_id.0].get(entry) else {
            return Err(ExecutionError::UnknownEntry(entry.into()));
        };
        let type_params_empty = if root_id.module == ModuleId::NOTIST {
            notist_builtins().decls[root_id.index].type_params.is_empty()
        } else {
            inner.decls[root_id.module.0][root_id.index]
                .type_params
                .is_empty()
        };
        if !type_params_empty {
            return Err(ExecutionError::UnknownEntry(entry.into()));
        }

        let roots = [(
            entry.to_owned(),
            InstanceKey {
                decl: root_id,
                type_args: Vec::new(),
            },
        )];
        let mut program = specialize_roots(
            &inner.decls,
            &inner.checked_structs,
            &roots,
            &self.replacements,
        )
        .map_err(|_| ExecutionError::UnknownEntry(entry.into()))?;
        program.module_paths = inner.module_paths.clone();
        program.struct_schemas = collect_struct_schemas(&inner.structs);
        program.package_context = Some(Arc::clone(&inner.import_context));
        Ok(program)
    }

    /// Lower the reachable subgraph for `(module_path, entry)` and execute it.
    pub fn run(&self, module_path: &str, entry: &str) -> Result<Value, ExecutionError> {
        self.lower_entry(module_path, entry)?.run(entry)
    }

    /// Lower and execute `(module_path, entry)` with a read-only external `DataHost`.
    pub fn run_with_host(
        &self,
        module_path: &str,
        entry: &str,
        host: &dyn crate::data::DataHost,
    ) -> Result<Value, ExecutionError> {
        let normalized = normalize_module_key(module_path)
            .ok_or_else(|| ExecutionError::UnknownEntry(format!("{module_path}::{entry}")))?;
        self.lower_entry(module_path, entry)?
            .run_with_host(entry, &normalized, host)
    }

    /// Lower the reachable subgraph for `(module_path, entry)` and invoke it with explicit arguments.
    pub fn call(
        &self,
        module_path: &str,
        entry: &str,
        args: &[Value],
    ) -> Result<Value, ExecutionError> {
        self.lower_entry(module_path, entry)?.call(entry, args)
    }

    /// Lower and invoke `(module_path, entry)` with explicit arguments and a read-only external `DataHost`.
    pub fn call_with_host(
        &self,
        module_path: &str,
        entry: &str,
        args: &[Value],
        host: &dyn crate::data::DataHost,
    ) -> Result<Value, ExecutionError> {
        self.call_with_options(module_path, entry, args, host, EvalLimits::default())
    }

    /// Lower and invoke `(module_path, entry)` with explicit arguments, `DataHost`, and [`EvalLimits`].
    pub fn call_with_options(
        &self,
        module_path: &str,
        entry: &str,
        args: &[Value],
        host: &dyn crate::data::DataHost,
        limits: EvalLimits,
    ) -> Result<Value, ExecutionError> {
        let normalized = normalize_module_key(module_path)
            .ok_or_else(|| ExecutionError::UnknownEntry(format!("{module_path}::{entry}")))?;
        self.lower_entry(module_path, entry)?
            .call_with_options(entry, args, &normalized, host, limits)
    }

    /// Evaluate a `.not` document entry in this checked project and return its root `Block`.
    pub fn eval_document(&self, document_path: &str) -> Result<Block, ExecutionError> {
        match self.run(document_path, DOC_ENTRY)? {
            Value::Block(block) => Ok(block),
            _ => Err(ExecutionError::UnknownEntry(format!(
                "{document_path}::{DOC_ENTRY}"
            ))),
        }
    }

    /// Evaluate a `.not` document entry with a read-only external `DataHost`.
    pub fn eval_document_with_host(
        &self,
        document_path: &str,
        host: &dyn crate::data::DataHost,
    ) -> Result<Block, ExecutionError> {
        self.eval_document_with_options(document_path, host, EvalLimits::default())
    }

    /// Evaluate a `.not` document entry with a read-only external `DataHost` and [`EvalLimits`].
    pub fn eval_document_with_options(
        &self,
        document_path: &str,
        host: &dyn crate::data::DataHost,
        limits: EvalLimits,
    ) -> Result<Block, ExecutionError> {
        match self.call_with_options(document_path, DOC_ENTRY, &[], host, limits)? {
            Value::Block(block) => Ok(block),
            _ => Err(ExecutionError::UnknownEntry(format!(
                "{document_path}::{DOC_ENTRY}"
            ))),
        }
    }

    /// Statically check and specialize a standalone `.not` or `.md` document
    /// against this immutable pre-checked shared `.not` project without
    /// evaluating it or performing any `DataHost` IO.
    ///
    /// Safe to call concurrently from many threads. Pre-lowered shared functions
    /// are referenced by `FunctionId` without cloning.
    pub fn check_standalone_document(
        &self,
        doc_path: &str,
        doc_module: &Module,
    ) -> Result<CheckedDocument, Vec<ProjectDiagnostic>> {
        let inner = &self.inner;
        let doc_path_norm = normalize_module_key(doc_path).unwrap_or_else(|| doc_path.to_owned());
        let doc_id = ModuleId(inner.module_paths.len());
        let bound = bind_standalone_document(
            &doc_path_norm,
            doc_id,
            doc_module,
            &inner.module_paths,
            &inner.module_ids,
            &inner.exports,
            &inner.structs,
            &inner.local_methods,
            &inner.import_context,
        );
        let mut diagnostics = bound.diagnostics;
        let interface = bound.interface;
        let scope = bound.scope;

        if !diagnostics.is_empty() {
            return Err(diagnostics);
        }
        let view = InterfaceView {
            module_paths: &inner.module_paths,
            exports: &inner.exports,
            signatures: &inner.signatures,
            extra_signatures: Some(&interface.signatures),
            structs: &inner.structs,
            extra_structs: Some(&interface.structs),
            import_context: Some(&inner.import_context),
        };
        crate::check::infer_constants(&doc_path_norm, doc_module, &scope, &view);
        let (doc_decls, doc_structs, body_diags) =
            check_module_bodies(&doc_path_norm, doc_module, &scope, &view);
        if !body_diags.is_empty() {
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
            return Err(diagnostics);
        }

        let Some(&Binding::Function(root_id)) = scope.bindings.get(DOC_ENTRY) else {
            diagnostics.push(ProjectDiagnostic {
                module: doc_path_norm,
                kind: ProjectDiagnosticKind::Type {
                    declaration: DOC_ENTRY.to_owned(),
                    span: Span::DUMMY,
                    error: TypeError::UnknownName(DOC_ENTRY.to_owned()),
                },
            });
            return Err(diagnostics);
        };
        let root_key = InstanceKey {
            decl: root_id,
            type_args: Vec::new(),
        };
        let lowered = specialize_document_against_shared(
            &inner.decls,
            &inner.checked_structs,
            &self.shared_lowered,
            &doc_decls,
            &doc_structs,
            root_key,
            &self.replacements,
        )
        .map_err(|errs| {
            errs.into_iter()
                .map(|(module_id, diag)| {
                    let module = if module_id == doc_id {
                        doc_path_norm.clone()
                    } else {
                        module_label(&inner.module_paths, module_id)
                    };
                    ProjectDiagnostic {
                        module,
                        kind: ProjectDiagnosticKind::Type {
                            declaration: diag.declaration,
                            span: diag.span,
                            error: diag.error,
                        },
                    }
                })
                .collect::<Vec<_>>()
        })?;

        Ok(CheckedDocument {
            doc_path: doc_path_norm,
            entry_body: lowered.entry_body,
            extra_functions: lowered.extra_functions,
        })
    }

    /// Readable symbol names indexed by `FunctionId` across both shared
    /// pre-lowered functions and `doc`'s document-local extra functions.
    pub fn function_symbols_for(&self, doc: &CheckedDocument) -> Vec<String> {
        let module_paths = &self.inner.module_paths;
        let doc_mod_idx = module_paths.len();
        let format_fn = |f: &CheckedFunction| {
            let raw_mod = if f.module == ModuleId::NOTIST {
                Some("notist")
            } else if f.module.0 == doc_mod_idx {
                Some(doc.doc_path.as_str())
            } else {
                module_paths.get(f.module.0).map(String::as_str)
            };
            match raw_mod.and_then(crate::check::short_module_name) {
                Some(m) => format!("{m}::{}", f.name),
                None => f.name.clone(),
            }
        };
        self.shared_lowered
            .functions
            .iter()
            .chain(doc.extra_functions.iter())
            .map(format_fn)
            .collect()
    }

    /// Evaluate a previously checked standalone document against this project's
    /// pre-lowered shared functions and a read-only external `DataHost`.
    /// Safe to call concurrently from many threads.
    pub fn eval_checked_document(
        &self,
        doc: &CheckedDocument,
        host: &dyn crate::data::DataHost,
    ) -> Result<Block, ExecutionError> {
        self.eval_checked_document_with_limits(doc, host, EvalLimits::default())
    }

    /// Evaluate a previously checked standalone document with configurable [`EvalLimits`].
    pub fn eval_checked_document_with_limits(
        &self,
        doc: &CheckedDocument,
        host: &dyn crate::data::DataHost,
        limits: EvalLimits,
    ) -> Result<Block, ExecutionError> {
        match eval_expr_with_shared_limits(
            &self.shared_lowered.functions,
            &doc.extra_functions,
            &self.inner.struct_schemas,
            &doc.entry_body,
            &doc.doc_path,
            host,
            Some(&self.inner.import_context),
            limits,
        )? {
            Value::Block(block) => Ok(block),
            _ => Err(ExecutionError::UnknownEntry(format!(
                "{}::{DOC_ENTRY}",
                doc.doc_path
            ))),
        }
    }

    /// Parse, statically check, specialize, and evaluate a standalone `.not`
    /// expression in either the built-in `notist` prelude (`in_module: None`)
    /// or the full scope of a compiled module in this project (`in_module: Some(path)`).
    pub fn eval_expr_with_options(
        &self,
        expr_source: &str,
        in_module: Option<&str>,
        host: &dyn crate::data::DataHost,
        limits: EvalLimits,
    ) -> Result<Value, DocumentError> {
        let expr_label = in_module.unwrap_or("<expr>");
        let parsed_expr = parse_expr(expr_source).map_err(|diags| {
            DocumentError::Diagnostics(
                diags
                    .into_iter()
                    .map(|diag| ProjectDiagnostic {
                        module: expr_label.to_owned(),
                        kind: ProjectDiagnosticKind::Parse(diag),
                    })
                    .collect(),
            )
        })?;

        let inner = &self.inner;
        let empty_scope = ModuleScope {
            bindings: HashMap::new(),
            methods: HashMap::new(),
        };
        let (scope, doc_path) = match in_module {
            Some(path) => {
                let norm = normalize_module_key(path).unwrap_or_else(|| path.to_owned());
                let Some(&id) = inner.module_ids.get(&norm) else {
                    return Err(DocumentError::Execution(ExecutionError::UnknownEntry(norm)));
                };
                (&inner.scopes[id.0], norm)
            }
            None => (&empty_scope, "<expr>".to_owned()),
        };

        let view = InterfaceView {
            module_paths: &inner.module_paths,
            exports: &inner.exports,
            signatures: &inner.signatures,
            extra_signatures: None,
            structs: &inner.structs,
            extra_structs: None,
            import_context: Some(&inner.import_context),
        };
        let (checked_expr, ret_ty) =
            check_standalone_expr(&doc_path, &parsed_expr, scope, &view).map_err(|diag| {
                DocumentError::Diagnostics(vec![ProjectDiagnostic {
                    module: doc_path.clone(),
                    kind: ProjectDiagnosticKind::Type {
                        declaration: diag.declaration,
                        span: diag.span,
                        error: diag.error,
                    },
                }])
            })?;

        let synth_decl = CheckedDecl {
            constant: false,
            name: "<expr>".into(),
            type_params: Vec::new(),
            params: Vec::new(),
            default_slot: None,
            returns: ret_ty,
            where_clause: None,
            required: 0,
            defaults: Vec::new(),
            default_slot_default: None,
            body: checked_expr,
        };
        let doc_id = ModuleId(inner.module_paths.len());
        let doc_decls = [synth_decl];
        let lowered = specialize_document_against_shared(
            &inner.decls,
            &inner.checked_structs,
            &self.shared_lowered,
            &doc_decls,
            &[],
            InstanceKey {
                decl: DeclId {
                    module: doc_id,
                    index: 0,
                },
                type_args: Vec::new(),
            },
            &self.replacements,
        )
        .map_err(|spec_errors| {
            DocumentError::Diagnostics(
                spec_errors
                    .into_iter()
                    .map(|(module_id, diag)| {
                        let module = if module_id == doc_id {
                            doc_path.clone()
                        } else {
                            module_label(&inner.module_paths, module_id)
                        };
                        ProjectDiagnostic {
                            module,
                            kind: ProjectDiagnosticKind::Type {
                                declaration: diag.declaration,
                                span: diag.span,
                                error: diag.error,
                            },
                        }
                    })
                    .collect(),
            )
        })?;

        eval_expr_with_shared_limits(
            &self.shared_lowered.functions,
            &lowered.extra_functions,
            &self.inner.struct_schemas,
            &lowered.entry_body,
            &doc_path,
            host,
            Some(&self.inner.import_context),
            limits,
        )
        .map_err(DocumentError::Execution)
    }

    /// Convenience helper combining `check_standalone_document` and
    /// `eval_checked_document`.
    pub fn check_and_eval_standalone_document(
        &self,
        doc_path: &str,
        doc_module: &Module,
        host: &dyn crate::data::DataHost,
    ) -> Result<Block, DocumentError> {
        let checked = self
            .check_standalone_document(doc_path, doc_module)
            .map_err(DocumentError::Diagnostics)?;
        self.eval_checked_document(&checked, host)
            .map_err(DocumentError::Execution)
    }

    /// Evaluate a single isolated widget source snippet (e.g. a `#call(...)`,
    /// `$$...$$`, `$x^2$`, GFM table, or image) in the tolerant import scope of
    /// `doc_path` + `doc_imports`, without requiring the rest of the document
    /// or unrelated imports to be error-free.
    pub fn eval_widget_snippet(
        &self,
        doc_path: &str,
        doc_imports: &[Import],
        snippet: &str,
        kind: WidgetSlotKind,
        host: &dyn crate::data::DataHost,
        limits: EvalLimits,
    ) -> Result<WidgetValue, DocumentError> {
        let doc_path_norm = normalize_module_key(doc_path).unwrap_or_else(|| doc_path.to_owned());
        let is_block = matches!(
            kind,
            WidgetSlotKind::NotistBlockExpr | WidgetSlotKind::MathBlock | WidgetSlotKind::Table
        );

        let attributed = snippet.trim_start().starts_with('@');
        let expr = match (kind, attributed) {
            (WidgetSlotKind::NotistInlineExpr, _) | (WidgetSlotKind::NotistBlockExpr, false) => {
                let trimmed = snippet.trim();
                let body = trimmed.strip_prefix('#').unwrap_or(trimmed);
                let mut diags = Vec::new();
                let parsed = if body.starts_with('(') {
                    embedded::parse_expr(body, 0, &mut diags).map(|(e, _)| e)
                } else {
                    embedded::parse_postfix(body, 0, &mut diags).map(|(e, _)| e)
                };
                if !diags.is_empty() {
                    return Err(DocumentError::Diagnostics(
                        diags
                            .into_iter()
                            .map(|d| ProjectDiagnostic {
                                module: doc_path_norm.clone(),
                                kind: ProjectDiagnosticKind::Parse(d),
                            })
                            .collect(),
                    ));
                }
                parsed.ok_or_else(|| {
                    DocumentError::Diagnostics(vec![ProjectDiagnostic {
                        module: doc_path_norm.clone(),
                        kind: ProjectDiagnosticKind::Parse(ParseDiagnostic {
                            span: Span::new(0, snippet.len() as u32),
                            message: "incomplete Notist expression".into(),
                        }),
                    }])
                })?
            }
            (WidgetSlotKind::NotistBlockExpr, true)
            | (WidgetSlotKind::MathBlock | WidgetSlotKind::Table, _) => {
                let parsed = parse_markdown_document(snippet);
                if !parsed.diagnostics.is_empty() {
                    return Err(DocumentError::Diagnostics(
                        parsed
                            .diagnostics
                            .into_iter()
                            .map(|d| ProjectDiagnostic {
                                module: doc_path_norm.clone(),
                                kind: ProjectDiagnosticKind::Parse(d),
                            })
                            .collect(),
                    ));
                }
                extract_doc_body_expr(parsed.program.root).ok_or_else(|| {
                    DocumentError::Diagnostics(vec![ProjectDiagnostic {
                        module: doc_path_norm.clone(),
                        kind: ProjectDiagnosticKind::Parse(ParseDiagnostic {
                            span: Span::new(0, snippet.len() as u32),
                            message: "empty block widget snippet".into(),
                        }),
                    }])
                })?
            }
            (WidgetSlotKind::MathInline | WidgetSlotKind::Image, _) => {
                const PREFIX: &str = "x ";
                const SUFFIX: &str = " x";
                let wrapped = format!("{PREFIX}{snippet}{SUFFIX}");
                let parsed = parse_markdown_document(&wrapped);
                if !parsed.diagnostics.is_empty() {
                    return Err(DocumentError::Diagnostics(
                        parsed
                            .diagnostics
                            .into_iter()
                            .map(|d| ProjectDiagnostic {
                                module: doc_path_norm.clone(),
                                kind: ProjectDiagnosticKind::Parse(d),
                            })
                            .collect(),
                    ));
                }
                let inlines = extract_wrapped_inline_pieces(parsed.program.root, PREFIX, SUFFIX);
                Expr::new(ExprKind::InlineLiteral(inlines), Span::new(0, snippet.len() as u32))
            }
        };

        self.eval_widget_expr(&doc_path_norm, doc_imports, &expr, is_block, host, limits)
    }

    /// Type-check, specialize, and evaluate a single isolated [`Expr`] in the
    /// tolerant import scope of `doc_path` + `doc_imports`, reusing pre-lowered
    /// shared functions from this [`CheckedProject`].
    pub fn eval_widget_expr(
        &self,
        doc_path: &str,
        doc_imports: &[Import],
        expr: &Expr,
        is_block: bool,
        host: &dyn crate::data::DataHost,
        limits: EvalLimits,
    ) -> Result<WidgetValue, DocumentError> {
        let inner = &self.inner;
        let doc_path_norm = normalize_module_key(doc_path).unwrap_or_else(|| doc_path.to_owned());

        let mut resolved_edges: Vec<(&Import, ModuleId)> = Vec::new();
        for import in doc_imports {
            if let Ok(target_path) = inner.import_context.resolve_import(&doc_path_norm, &import.path)
                && let Some(&id) = inner.module_ids.get(&target_path)
            {
                resolved_edges.push((import, id));
            }
        }
        let mut ignored_import_diags = Vec::new();
        let empty_methods = HashMap::new();
        let scope = bind_module_imports(
            &doc_path_norm,
            HashMap::new(),
            &empty_methods,
            &resolved_edges,
            &inner.module_paths,
            &inner.exports,
            &inner.local_methods,
            &mut ignored_import_diags,
        );

        let expected = if is_block { Type::Block } else { Type::Inline };
        let view = InterfaceView {
            module_paths: &inner.module_paths,
            exports: &inner.exports,
            signatures: &inner.signatures,
            extra_signatures: None,
            structs: &inner.structs,
            extra_structs: None,
            import_context: Some(&inner.import_context),
        };
        let checked_expr =
            check_standalone_expr_expected(&doc_path_norm, expr, &expected, &scope, &view)
                .map_err(|diag| {
                    DocumentError::Diagnostics(vec![ProjectDiagnostic {
                        module: doc_path_norm.clone(),
                        kind: ProjectDiagnosticKind::Type {
                            declaration: diag.declaration,
                            span: diag.span,
                            error: diag.error,
                        },
                    }])
                })?;

        let synth_decl = CheckedDecl {
            constant: false,
            name: "<widget>".into(),
            type_params: Vec::new(),
            params: Vec::new(),
            default_slot: None,
            returns: expected,
            where_clause: None,
            required: 0,
            defaults: Vec::new(),
            default_slot_default: None,
            body: checked_expr,
        };
        let doc_id = ModuleId(inner.module_paths.len());
        let doc_decls = [synth_decl];
        let lowered = specialize_document_against_shared(
            &inner.decls,
            &inner.checked_structs,
            &self.shared_lowered,
            &doc_decls,
            &[],
            InstanceKey {
                decl: DeclId {
                    module: doc_id,
                    index: 0,
                },
                type_args: Vec::new(),
            },
            &self.replacements,
        )
        .map_err(|spec_errors| {
            DocumentError::Diagnostics(
                spec_errors
                    .into_iter()
                    .map(|(module_id, diag)| {
                        let module = if module_id == doc_id {
                            doc_path_norm.clone()
                        } else {
                            module_label(&inner.module_paths, module_id)
                        };
                        ProjectDiagnostic {
                            module,
                            kind: ProjectDiagnosticKind::Type {
                                declaration: diag.declaration,
                                span: diag.span,
                                error: diag.error,
                            },
                        }
                    })
                    .collect(),
            )
        })?;

        let value = eval_expr_with_shared_limits(
            &self.shared_lowered.functions,
            &lowered.extra_functions,
            &self.inner.struct_schemas,
            &lowered.entry_body,
            &doc_path_norm,
            host,
            Some(&self.inner.import_context),
            limits,
        )
        .map_err(DocumentError::Execution)?;

        match value {
            Value::Block(b) => Ok(WidgetValue::Block(b)),
            Value::Inline(i) => Ok(WidgetValue::Inline(i)),
            _ => Err(DocumentError::Execution(ExecutionError::UnknownEntry(
                format!("{doc_path_norm}::<widget>"),
            ))),
        }
    }
}

fn extract_doc_body_expr(module: Module) -> Option<Expr> {
    for decl in module.declarations {
        if let Decl::Function(f) = decl
            && f.name == DOC_ENTRY
        {
            return f.body.map(|expr| match expr.kind {
                ExprKind::Document { body, .. } => *body,
                _ => expr,
            });
        }
    }
    None
}

fn extract_wrapped_inline_pieces(module: Module, prefix: &str, suffix: &str) -> Vec<InlinePiece> {
    let Some(body) = extract_doc_body_expr(module) else {
        return Vec::new();
    };
    let blocks = match body.kind {
        ExprKind::BlockLiteral(b) => b,
        ExprKind::Document { body: inner, .. } | ExprKind::AttachAttrs(_, inner) => match inner.kind
        {
            ExprKind::BlockLiteral(b) => b,
            _ => return Vec::new(),
        },
        _ => return Vec::new(),
    };
    let mut inlines = Vec::new();
    for block in blocks {
        if let BlockPiece::Paragraph {
            inlines: para_inlines,
            ..
        } = block
        {
            inlines.extend(para_inlines);
        }
    }
    if let Some(InlinePiece::Text(text, _)) = inlines.first_mut()
        && let Some(stripped) = text.strip_prefix(prefix)
    {
        if stripped.is_empty() {
            inlines.remove(0);
        } else {
            *text = stripped.to_owned();
        }
    }
    if let Some(InlinePiece::Text(text, _)) = inlines.last_mut()
        && let Some(stripped) = text.strip_suffix(suffix)
    {
        if stripped.is_empty() {
            inlines.pop();
        } else {
            *text = stripped.to_owned();
        }
    }
    inlines
}

/// Parse, statically check, and evaluate a standalone `.not` expression against
/// the built-in `notist` prelude with no external `DataHost`.
pub fn eval_expr(source: &str) -> Result<Value, DocumentError> {
    let empty = check_parsed_modules(&[]).expect("empty module set always checks");
    empty.eval_expr_with_options(source, None, &crate::data::NoDataHost, EvalLimits::default())
}

/// Parse and statically check an explicit in-memory set of `(path, source)`
/// files (`.not` modules and Markdown documents). Relative `import` paths are
/// resolved lexically against each file's normalized path.
pub fn check_project(files: &[(&str, &str)]) -> Result<CheckedProject, Vec<ProjectDiagnostic>> {
    check_project_with_context(files, Arc::new(PackageImportContext::default()))
}

/// Same as [`check_project`], resolving imports according to `import_context`.
pub fn check_project_with_context(
    files: &[(&str, &str)],
    import_context: Arc<PackageImportContext>,
) -> Result<CheckedProject, Vec<ProjectDiagnostic>> {
    let mut parsed_modules = Vec::with_capacity(files.len());
    let mut diagnostics = Vec::new();

    for &(raw_path, source) in files {
        let path = normalize_module_key(raw_path).unwrap_or_else(|| raw_path.to_owned());
        let parsed = parse_file(raw_path, source);
        for diag in parsed.diagnostics {
            diagnostics.push(ProjectDiagnostic {
                module: path.clone(),
                kind: ProjectDiagnosticKind::Parse(diag),
            });
        }
        parsed_modules.push((path, parsed.program.root));
    }

    let borrowed: Vec<(&str, &Module)> = parsed_modules
        .iter()
        .map(|(path, module)| (path.as_str(), module))
        .collect();
    match check_parsed_modules_with_context(&borrowed, import_context) {
        Ok(project) if diagnostics.is_empty() => Ok(project),
        Ok(_) => Err(diagnostics),
        Err(type_diags) => {
            diagnostics.extend(type_diags);
            Err(diagnostics)
        }
    }
}

/// Shared Layer-1 result of resilient module interface extraction, import
/// resolution, topological ordering, and scope construction.
/// Used by both `check_parsed_modules` (strict) and `ide::WorkspaceAnalysis` (error-tolerant).
pub(crate) struct ResolvedModuleGraph<'a> {
    pub(crate) module_paths: Vec<String>,
    pub(crate) module_ids: HashMap<String, ModuleId>,
    pub(crate) exports: Vec<HashMap<String, Binding>>,
    pub(crate) signatures: Vec<Vec<FunctionSig>>,
    pub(crate) structs: Vec<Vec<StructSig>>,
    pub(crate) local_methods: Vec<HashMap<(Type, String), MethodSig>>,
    pub(crate) scopes: Vec<ModuleScope>,
    pub(crate) resolved_imports: Vec<Vec<(&'a Import, ModuleId)>>,
    pub(crate) diagnostics: Vec<ProjectDiagnostic>,
}

/// Resilient Layer-1 pass over a deduplicated slice of `(normalized_path, module)` pairs.
/// Never aborts early on missing imports, cycles, or ambiguous methods.
pub(crate) fn resolve_module_graph<'a>(
    module_paths: Vec<String>,
    module_ids: HashMap<String, ModuleId>,
    modules: &[&'a Module],
    import_context: &PackageImportContext,
) -> ResolvedModuleGraph<'a> {
    let count = modules.len();
    let mut diagnostics = Vec::new();
    let mut local_bindings: Vec<HashMap<String, Binding>> = Vec::with_capacity(count);
    let mut local_struct_type_ids: Vec<Vec<crate::data::TypeId>> = Vec::with_capacity(count);
    let mut resolved_imports: Vec<Vec<(&'a Import, ModuleId)>> = Vec::with_capacity(count);

    // Pass 1a: collect local struct/fn names and resolve import graph edges.
    for (index, &module) in modules.iter().enumerate() {
        let module_id = ModuleId(index);
        let local = collect_local_decls(module_id, &module_paths[index], module, true);
        for diag in local.diagnostics {
            diagnostics.push(ProjectDiagnostic {
                module: module_paths[index].clone(),
                kind: ProjectDiagnosticKind::Type {
                    declaration: diag.declaration,
                    span: diag.span,
                    error: diag.error,
                },
            });
        }
        local_bindings.push(local.bindings);
        local_struct_type_ids.push(local.struct_type_ids);

        let mut edges = Vec::new();
        for decl in &module.declarations {
            if let Decl::Import(import) = decl {
                match import_context.resolve_import(&module_paths[index], &import.path) {
                    Ok(target_path) => match module_ids.get(&target_path) {
                        Some(&target_id) => edges.push((import, target_id)),
                        None => diagnostics.push(ProjectDiagnostic {
                            module: module_paths[index].clone(),
                            kind: ProjectDiagnosticKind::Type {
                                declaration: format!("import \"{}\"", import.path),
                                span: import.path_span,
                                error: TypeError::MissingModule(target_path),
                            },
                        }),
                    },
                    Err(error) => diagnostics.push(ProjectDiagnostic {
                        module: module_paths[index].clone(),
                        kind: ProjectDiagnosticKind::Type {
                            declaration: format!("import \"{}\"", import.path),
                            span: import.path_span,
                            error,
                        },
                    }),
                }
            }
        }
        resolved_imports.push(edges);
    }

    let topo_order =
        resilient_topological_order(&module_paths, &resolved_imports, &mut diagnostics);

    let mut exports: Vec<HashMap<String, Binding>> = vec![HashMap::new(); count];
    let mut signatures: Vec<Vec<FunctionSig>> = vec![Vec::new(); count];
    let mut structs: Vec<Vec<StructSig>> = vec![Vec::new(); count];
    let mut local_methods: Vec<HashMap<(Type, String), MethodSig>> = vec![HashMap::new(); count];
    let mut scopes: Vec<Option<ModuleScope>> = (0..count).map(|_| None).collect();

    // Pass 1b (topological order): bind imported bindings first, then resolve
    // all struct fields / fn signatures / method signatures (with canonical
    // `Type::Struct(TypeId)`), then merge imported methods.
    for module_id in topo_order {
        let idx = module_id.0;
        let bindings = bind_import_bindings(
            &module_paths[idx],
            std::mem::take(&mut local_bindings[idx]),
            &resolved_imports[idx],
            &module_paths,
            &exports,
            &mut diagnostics,
        );
        let interface = resolve_module_interface(
            module_id,
            &module_paths[idx],
            modules[idx],
            &bindings,
            &local_struct_type_ids[idx],
            &module_paths,
            &exports,
            &structs,
        );
        for diag in interface.diagnostics {
            diagnostics.push(ProjectDiagnostic {
                module: module_paths[idx].clone(),
                kind: ProjectDiagnosticKind::Type {
                    declaration: diag.declaration,
                    span: diag.span,
                    error: diag.error,
                },
            });
        }
        let methods = bind_import_methods(
            &module_paths[idx],
            &interface.methods,
            &resolved_imports[idx],
            &local_methods,
            &mut diagnostics,
        );
        exports[idx] = bindings.clone();
        signatures[idx] = interface.signatures;
        structs[idx] = interface.structs;
        local_methods[idx] = interface.methods;
        let scope = ModuleScope { bindings, methods };
        crate::check::infer_constants(
            &module_paths[idx],
            modules[idx],
            &scope,
            &InterfaceView {
                module_paths: &module_paths,
                exports: &exports,
                signatures: &signatures,
                extra_signatures: None,
                structs: &structs,
                extra_structs: None,
                import_context: Some(import_context),
            },
        );
        scopes[idx] = Some(scope);
    }

    let scopes = scopes
        .into_iter()
        .map(|s| s.expect("topological pass initialized every module scope"))
        .collect();

    ResolvedModuleGraph {
        module_paths,
        module_ids,
        exports,
        signatures,
        structs,
        local_methods,
        scopes,
        resolved_imports,
        diagnostics,
    }
}

/// Result of binding a single standalone document (`.md` / `.not`) against a
/// pre-resolved shared module set. Shared by strict `CheckedProject::check_standalone_document`
/// and tolerant `ide::SharedIdeModules::analyze_document`.
pub(crate) struct StandaloneBinding<'a> {
    pub(crate) interface: ModuleInterface,
    pub(crate) resolved_edges: Vec<(&'a Import, ModuleId)>,
    pub(crate) scope: ModuleScope,
    pub(crate) diagnostics: Vec<ProjectDiagnostic>,
}

/// Collect a standalone document's interface, resolve its `#import` edges against
/// `shared_ids`, and construct its [`ModuleScope`] without aborting on errors.
#[allow(clippy::too_many_arguments)]
pub(crate) fn bind_standalone_document<'a>(
    doc_path_norm: &str,
    doc_id: ModuleId,
    doc_module: &'a Module,
    shared_paths: &[String],
    shared_ids: &HashMap<String, ModuleId>,
    shared_exports: &[HashMap<String, Binding>],
    shared_structs: &[Vec<StructSig>],
    shared_local_methods: &[HashMap<(Type, String), MethodSig>],
    import_context: &PackageImportContext,
) -> StandaloneBinding<'a> {
    let mut diagnostics = Vec::new();
    let local = collect_local_decls(doc_id, doc_path_norm, doc_module, true);
    for diag in local.diagnostics {
        diagnostics.push(ProjectDiagnostic {
            module: doc_path_norm.to_owned(),
            kind: ProjectDiagnosticKind::Type {
                declaration: diag.declaration,
                span: diag.span,
                error: diag.error,
            },
        });
    }

    let mut resolved_edges: Vec<(&'a Import, ModuleId)> = Vec::new();
    for decl in &doc_module.declarations {
        let Decl::Import(import) = decl else {
            continue;
        };
        match import_context.resolve_import(doc_path_norm, &import.path) {
            Ok(target_path) => match shared_ids.get(&target_path) {
                Some(&id) => resolved_edges.push((import, id)),
                None => diagnostics.push(ProjectDiagnostic {
                    module: doc_path_norm.to_owned(),
                    kind: ProjectDiagnosticKind::Type {
                        declaration: format!("import \"{}\"", import.path),
                        span: import.path_span,
                        error: TypeError::MissingModule(target_path),
                    },
                }),
            },
            Err(error) => diagnostics.push(ProjectDiagnostic {
                module: doc_path_norm.to_owned(),
                kind: ProjectDiagnosticKind::Type {
                    declaration: format!("import \"{}\"", import.path),
                    span: import.path_span,
                    error,
                },
            }),
        }
    }

    let bindings = bind_import_bindings(
        doc_path_norm,
        local.bindings,
        &resolved_edges,
        shared_paths,
        shared_exports,
        &mut diagnostics,
    );
    let mut interface = resolve_module_interface(
        doc_id,
        doc_path_norm,
        doc_module,
        &bindings,
        &local.struct_type_ids,
        shared_paths,
        shared_exports,
        shared_structs,
    );
    for diag in std::mem::take(&mut interface.diagnostics) {
        diagnostics.push(ProjectDiagnostic {
            module: doc_path_norm.to_owned(),
            kind: ProjectDiagnosticKind::Type {
                declaration: diag.declaration,
                span: diag.span,
                error: diag.error,
            },
        });
    }
    let methods = bind_import_methods(
        doc_path_norm,
        &interface.methods,
        &resolved_edges,
        shared_local_methods,
        &mut diagnostics,
    );

    StandaloneBinding {
        interface,
        resolved_edges,
        scope: ModuleScope { bindings, methods },
        diagnostics,
    }
}

/// Result of running the shared Layer-1 + Layer-2 + optional shared lowering
/// pipeline over a set of shared modules without aborting on diagnostics.
///
/// Consumed by both strict [`check_parsed_modules`] (which returns `Err` when
/// `diagnostics` is non-empty) and tolerant [`crate::ide::SharedIdeModules`]
/// (which keeps partial interfaces, scopes, decls, and semantic sinks).
pub(crate) struct AnalyzedShared<'a> {
    pub(crate) module_paths: Vec<String>,
    pub(crate) module_ids: HashMap<String, ModuleId>,
    pub(crate) exports: Vec<HashMap<String, Binding>>,
    pub(crate) signatures: Vec<Vec<FunctionSig>>,
    pub(crate) structs: Vec<Vec<StructSig>>,
    pub(crate) local_methods: Vec<HashMap<(Type, String), MethodSig>>,
    pub(crate) scopes: Vec<ModuleScope>,
    pub(crate) resolved_imports: Vec<Vec<(&'a Import, ModuleId)>>,
    pub(crate) decls: Vec<Vec<CheckedDecl>>,
    pub(crate) checked_structs: Vec<Vec<CheckedStruct>>,
    pub(crate) sinks: Vec<SemanticSink>,
    pub(crate) diagnostics: Vec<ProjectDiagnostic>,
    pub(crate) shared_lowered: Option<SharedLowered>,
    pub(crate) kept_sources: Vec<&'a str>,
    pub(crate) kept_modules: Vec<&'a Module>,
}

/// Run resilient Layer-1 graph resolution, Layer-2 body checking (with optional
/// [`SemanticSink`] capture), and conditional shared monomorphization.
pub(crate) fn analyze_shared_modules_with_context<'a>(
    modules: &[(&str, &'a str, &'a Module)],
    collect_sinks: bool,
    import_context: &PackageImportContext,
) -> AnalyzedShared<'a> {
    let mut module_paths = Vec::with_capacity(modules.len());
    let mut module_ids = HashMap::with_capacity(modules.len());
    let mut diagnostics = Vec::new();
    let mut module_refs: Vec<&'a Module> = Vec::with_capacity(modules.len());
    let mut kept_sources: Vec<&'a str> = Vec::with_capacity(modules.len());

    for &(raw_path, source, module) in modules {
        let path = normalize_module_key(raw_path).unwrap_or_else(|| raw_path.to_owned());
        if module_ids.contains_key(&path) {
            diagnostics.push(ProjectDiagnostic {
                module: path.clone(),
                kind: ProjectDiagnosticKind::Type {
                    declaration: path.clone(),
                    span: Span::DUMMY,
                    error: TypeError::DuplicateBinding(path),
                },
            });
            continue;
        }
        let idx = module_paths.len();
        module_ids.insert(path.clone(), ModuleId(idx));
        module_paths.push(path);
        module_refs.push(module);
        kept_sources.push(source);
    }

    let dup_clean = diagnostics.is_empty();
    let graph = resolve_module_graph(module_paths, module_ids, &module_refs, import_context);
    let graph_clean = graph.diagnostics.is_empty();
    diagnostics.extend(graph.diagnostics);

    // Layer 2: check every module's struct defaults, function, and method bodies independently.
    let view = InterfaceView {
        module_paths: &graph.module_paths,
        exports: &graph.exports,
        signatures: &graph.signatures,
        extra_signatures: None,
        structs: &graph.structs,
        extra_structs: None,
        import_context: Some(import_context),
    };
    let mut decls = Vec::with_capacity(module_refs.len());
    let mut checked_structs = Vec::with_capacity(module_refs.len());
    let mut sinks = Vec::with_capacity(if collect_sinks { module_refs.len() } else { 0 });
    let mut all_bodies_clean = true;

    for (index, &module) in module_refs.iter().enumerate() {
        let (checked_decls, mod_structs, body_diags) = if collect_sinks {
            let (d, s, diags, sink) = check_module_bodies_with_sink(
                &graph.module_paths[index],
                kept_sources[index],
                module,
                &graph.scopes[index],
                &view,
            );
            sinks.push(sink);
            (d, s, diags)
        } else {
            check_module_bodies(
                &graph.module_paths[index],
                module,
                &graph.scopes[index],
                &view,
            )
        };
        if !body_diags.is_empty() {
            all_bodies_clean = false;
        }
        for diag in body_diags {
            diagnostics.push(ProjectDiagnostic {
                module: graph.module_paths[index].clone(),
                kind: ProjectDiagnosticKind::Type {
                    declaration: diag.declaration,
                    span: diag.span,
                    error: diag.error,
                },
            });
        }
        decls.push(checked_decls);
        checked_structs.push(mod_structs);
    }

    let default_cycle_diags = check_struct_default_cycles(&checked_structs);
    if !default_cycle_diags.is_empty() {
        all_bodies_clean = false;
        for (module_id, diag) in default_cycle_diags {
            diagnostics.push(ProjectDiagnostic {
                module: module_label(&graph.module_paths, module_id),
                kind: ProjectDiagnosticKind::Type {
                    declaration: diag.declaration,
                    span: diag.span,
                    error: diag.error,
                },
            });
        }
    }

    // Pre-lower concrete monomorphic shared declarations once when the shared
    // graph and bodies are clean, validating `compile_error` / deferred `where`.
    let shared_lowered = if dup_clean && graph_clean && all_bodies_clean {
        let empty_replacements = HashMap::new();
        let mono_roots = build_shared_roots(&decls, &empty_replacements);
        match specialize_shared_modules(&decls, &checked_structs, &mono_roots, &empty_replacements) {
            Ok(lowered) => Some(lowered),
            Err(spec_errors) => {
                for (module_id, diag) in spec_errors {
                    diagnostics.push(ProjectDiagnostic {
                        module: module_label(&graph.module_paths, module_id),
                        kind: ProjectDiagnosticKind::Type {
                            declaration: diag.declaration,
                            span: diag.span,
                            error: diag.error,
                        },
                    });
                }
                None
            }
        }
    } else {
        None
    };

    AnalyzedShared {
        module_paths: graph.module_paths,
        module_ids: graph.module_ids,
        exports: graph.exports,
        signatures: graph.signatures,
        structs: graph.structs,
        local_methods: graph.local_methods,
        scopes: graph.scopes,
        resolved_imports: graph.resolved_imports,
        decls,
        checked_structs,
        sinks,
        diagnostics,
        shared_lowered,
        kept_sources,
        kept_modules: module_refs,
    }
}

/// Statically check a set of already-parsed modules (entry point designed for
/// future per-file parse caching).
pub fn check_parsed_modules(
    modules: &[(&str, &Module)],
) -> Result<CheckedProject, Vec<ProjectDiagnostic>> {
    check_parsed_modules_with_context(modules, Arc::new(PackageImportContext::default()))
}

/// Same as [`check_parsed_modules`], resolving package imports via `import_context`.
pub fn check_parsed_modules_with_context(
    modules: &[(&str, &Module)],
    import_context: Arc<PackageImportContext>,
) -> Result<CheckedProject, Vec<ProjectDiagnostic>> {
    let (mounted_notist, mut parse_diags) = parse_mounted_notist_modules(&import_context);
    let mut seen: std::collections::HashSet<String> = modules
        .iter()
        .map(|&(p, _)| normalize_module_key(p).unwrap_or_else(|| p.to_owned()))
        .collect();
    let mut inputs: Vec<(&str, &str, &Module)> =
        Vec::with_capacity(modules.len() + mounted_notist.len());
    for &(p, m) in modules {
        inputs.push((p, "", m));
    }
    for (path, src, module) in &mounted_notist {
        if seen.insert(path.clone()) {
            inputs.push((path.as_str(), src.as_ref(), module));
        }
    }
    let analyzed = analyze_shared_modules_with_context(&inputs, false, &import_context);
    if !parse_diags.is_empty() || !analyzed.diagnostics.is_empty() {
        parse_diags.extend(analyzed.diagnostics);
        return Err(parse_diags);
    }
    let shared_lowered = analyzed
        .shared_lowered
        .expect("clean shared modules always produce SharedLowered");

    let struct_schemas = collect_struct_schemas(&analyzed.structs);
    Ok(CheckedProject {
        inner: Arc::new(CheckedProjectInner {
            module_paths: analyzed.module_paths,
            module_ids: analyzed.module_ids,
            exports: analyzed.exports,
            signatures: analyzed.signatures,
            structs: analyzed.structs,
            struct_schemas,
            local_methods: analyzed.local_methods,
            scopes: analyzed.scopes,
            decls: analyzed.decls,
            checked_structs: analyzed.checked_structs,
            import_context,
        }),
        replacements: HashMap::new(),
        shared_lowered,
    })
}

fn bind_import_bindings(
    module_path: &str,
    mut bindings: HashMap<String, Binding>,
    resolved_imports: &[(&Import, ModuleId)],
    all_module_paths: &[String],
    all_exports: &[HashMap<String, Binding>],
    diagnostics: &mut Vec<ProjectDiagnostic>,
) -> HashMap<String, Binding> {
    for &(import, target_id) in resolved_imports {
        let target_exports = &all_exports[target_id.0];
        match &import.kind {
            ImportKind::Default => match default_import_alias(&import.path) {
                Ok(alias) => insert_binding(
                    &mut bindings,
                    alias,
                    Binding::Namespace(target_id),
                    import.path_span,
                    module_path,
                    import,
                    diagnostics,
                ),
                Err(error) => diagnostics.push(ProjectDiagnostic {
                    module: module_path.to_owned(),
                    kind: ProjectDiagnosticKind::Type {
                        declaration: format!("import \"{}\"", import.path),
                        span: import.path_span,
                        error,
                    },
                }),
            },
            ImportKind::Alias { alias, span } => insert_binding(
                &mut bindings,
                alias.clone(),
                Binding::Namespace(target_id),
                *span,
                module_path,
                import,
                diagnostics,
            ),
            ImportKind::Members(members) => {
                for member in members {
                    match target_exports.get(&member.name) {
                        Some(&binding) => insert_binding(
                            &mut bindings,
                            member.alias.clone(),
                            binding,
                            member.alias_span,
                            module_path,
                            import,
                            diagnostics,
                        ),
                        None => diagnostics.push(ProjectDiagnostic {
                            module: module_path.to_owned(),
                            kind: ProjectDiagnosticKind::Type {
                                declaration: format!("import \"{}\"", import.path),
                                span: member.name_span,
                                error: TypeError::UnknownExport {
                                    module: all_module_paths[target_id.0].clone(),
                                    name: member.name.clone(),
                                },
                            },
                        }),
                    }
                }
            }
            ImportKind::Wildcard { span } => {
                let mut entries: Vec<(&String, &Binding)> = target_exports
                    .iter()
                    .filter(|(name, _)| name.as_str() != DOC_ENTRY)
                    .collect();
                entries.sort_by_key(|(a, _)| *a);
                for (name, &binding) in entries {
                    insert_binding(
                        &mut bindings,
                        name.clone(),
                        binding,
                        *span,
                        module_path,
                        import,
                        diagnostics,
                    );
                }
            }
        }
    }
    bindings
}

fn bind_import_methods(
    module_path: &str,
    local_methods: &HashMap<(Type, String), MethodSig>,
    resolved_imports: &[(&Import, ModuleId)],
    all_local_methods: &[HashMap<(Type, String), MethodSig>],
    diagnostics: &mut Vec<ProjectDiagnostic>,
) -> HashMap<(Type, String), MethodSig> {
    let mut methods = local_methods.clone();
    let mut imported_method_sources: HashMap<(Type, String), ModuleId> = HashMap::new();

    for &(import, target_id) in resolved_imports {
        let mut target_methods: Vec<(&(Type, String), &MethodSig)> =
            all_local_methods[target_id.0].iter().collect();
        target_methods.sort_by(|((_, a), _), ((_, b), _)| a.cmp(b));
        for (key, sig) in target_methods {
            if local_methods.contains_key(key) {
                continue;
            }
            if let Some(&prev_module) = imported_method_sources.get(key) {
                if prev_module != target_id {
                    diagnostics.push(ProjectDiagnostic {
                        module: module_path.to_owned(),
                        kind: ProjectDiagnosticKind::Type {
                            declaration: format!("import \"{}\"", import.path),
                            span: import.span,
                            error: TypeError::AmbiguousMethod {
                                receiver: key.0.clone(),
                                method: key.1.clone(),
                            },
                        },
                    });
                }
                continue;
            }
            imported_method_sources.insert(key.clone(), target_id);
            methods.insert(key.clone(), sig.clone());
        }
    }

    methods
}

#[allow(clippy::too_many_arguments)]
fn bind_module_imports(
    module_path: &str,
    bindings: HashMap<String, Binding>,
    local_methods: &HashMap<(Type, String), MethodSig>,
    resolved_imports: &[(&Import, ModuleId)],
    all_module_paths: &[String],
    all_exports: &[HashMap<String, Binding>],
    all_local_methods: &[HashMap<(Type, String), MethodSig>],
    diagnostics: &mut Vec<ProjectDiagnostic>,
) -> ModuleScope {
    let bindings = bind_import_bindings(
        module_path,
        bindings,
        resolved_imports,
        all_module_paths,
        all_exports,
        diagnostics,
    );
    let methods = bind_import_methods(
        module_path,
        local_methods,
        resolved_imports,
        all_local_methods,
        diagnostics,
    );
    ModuleScope { bindings, methods }
}

fn insert_binding(
    bindings: &mut HashMap<String, Binding>,
    name: String,
    binding: Binding,
    span: Span,
    module_path: &str,
    import: &Import,
    diagnostics: &mut Vec<ProjectDiagnostic>,
) {
    match bindings.entry(name) {
        std::collections::hash_map::Entry::Occupied(entry) => {
            diagnostics.push(ProjectDiagnostic {
                module: module_path.to_owned(),
                kind: ProjectDiagnosticKind::Type {
                    declaration: format!("import \"{}\"", import.path),
                    span,
                    error: TypeError::DuplicateBinding(entry.key().clone()),
                },
            });
        }
        std::collections::hash_map::Entry::Vacant(entry) => {
            entry.insert(binding);
        }
    }
}

fn resilient_topological_order(
    module_paths: &[String],
    edges: &[Vec<(&Import, ModuleId)>],
    diagnostics: &mut Vec<ProjectDiagnostic>,
) -> Vec<ModuleId> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum State {
        Unvisited,
        Visiting,
        Done,
    }

    let mut state = vec![State::Unvisited; module_paths.len()];
    let mut stack: Vec<ModuleId> = Vec::new();
    let mut order = Vec::with_capacity(module_paths.len());

    #[allow(clippy::too_many_arguments)]
    fn visit(
        id: ModuleId,
        module_paths: &[String],
        edges: &[Vec<(&Import, ModuleId)>],
        state: &mut [State],
        stack: &mut Vec<ModuleId>,
        order: &mut Vec<ModuleId>,
        diagnostics: &mut Vec<ProjectDiagnostic>,
    ) {
        state[id.0] = State::Visiting;
        stack.push(id);

        for &(import, target) in &edges[id.0] {
            match state[target.0] {
                State::Unvisited => visit(
                    target,
                    module_paths,
                    edges,
                    state,
                    stack,
                    order,
                    diagnostics,
                ),
                State::Visiting => {
                    let start = stack
                        .iter()
                        .position(|&m| m == target)
                        .expect("visiting node is on DFS stack");
                    let mut cycle: Vec<String> = stack[start..]
                        .iter()
                        .map(|m| module_paths[m.0].clone())
                        .collect();
                    cycle.push(module_paths[target.0].clone());
                    diagnostics.push(ProjectDiagnostic {
                        module: module_paths[id.0].clone(),
                        kind: ProjectDiagnosticKind::Type {
                            declaration: format!("import \"{}\"", import.path),
                            span: import.path_span,
                            error: TypeError::ImportCycle(cycle),
                        },
                    });
                }
                State::Done => {}
            }
        }

        stack.pop();
        state[id.0] = State::Done;
        order.push(id);
    }

    for i in 0..module_paths.len() {
        if state[i] == State::Unvisited {
            visit(
                ModuleId(i),
                module_paths,
                edges,
                &mut state,
                &mut stack,
                &mut order,
                diagnostics,
            );
        }
    }

    order
}

pub(crate) fn parse_mounted_notist_modules(
    import_context: &PackageImportContext,
) -> (Vec<(String, Arc<str>, Module)>, Vec<ProjectDiagnostic>) {
    let notist_id = PackageId::notist();
    let mut parsed_modules = Vec::with_capacity(import_context.notist_modules.len());
    let mut diagnostics = Vec::new();
    for (rel_path, source) in &import_context.notist_modules {
        let mod_path = notist_id.module_path(rel_path);
        let parsed = parse_file(&mod_path, source);
        for diag in parsed.diagnostics {
            diagnostics.push(ProjectDiagnostic {
                module: mod_path.clone(),
                kind: ProjectDiagnosticKind::Parse(diag),
            });
        }
        parsed_modules.push((mod_path, Arc::clone(source), parsed.program.root));
    }
    (parsed_modules, diagnostics)
}

pub fn normalize_module_key(path: &str) -> Option<String> {
    if is_canonical_package_module(path) {
        Some(path.to_owned())
    } else {
        normalize_path(path)
    }
}

/// Normalize a relative POSIX-style virtual module path (collapsing `.` and `..`).
/// Routes through the single canonical relative-path validator so leading `/`,
/// backslashes, control chars, escapes above root, and post-normalization URL
/// schemes or Windows drive prefixes are all rejected uniformly.
pub fn normalize_path(path: &str) -> Option<String> {
    crate::path::normalize_relative_path(path).ok()
}

/// Resolve a relative import path against a normalized importing module path.
pub fn resolve_import_path(from_module: &str, import_path: &str) -> Result<String, TypeError> {
    if import_path.is_empty() || import_path.starts_with('/') || import_path.contains('\\') {
        return Err(TypeError::InvalidImportPath(import_path.to_owned()));
    }
    let base_dir = match from_module.rfind('/') {
        Some(pos) => &from_module[..pos],
        None => "",
    };
    let joined = if base_dir.is_empty() {
        import_path.to_owned()
    } else {
        format!("{base_dir}/{import_path}")
    };
    normalize_path(&joined).ok_or_else(|| TypeError::InvalidImportPath(import_path.to_owned()))
}

pub(crate) fn default_import_alias(import_path: &str) -> Result<String, TypeError> {
    let filename = import_path.rsplit('/').next().unwrap_or(import_path);
    let stem = filename
        .strip_suffix(".not")
        .or_else(|| filename.rsplit_once('.').map(|(s, _)| s))
        .unwrap_or(filename);
    if is_valid_binding_ident(stem) {
        Ok(stem.to_owned())
    } else {
        Err(TypeError::InvalidImportAlias(stem.to_owned()))
    }
}

fn is_valid_binding_ident(name: &str) -> bool {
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
        "import"
            | "as"
            | "struct"
            | "fn"
            | "where"
            | "match"
            | "let"
            | "for"
            | "in"
            | "if"
            | "else"
            | "true"
            | "false"
    )
}
