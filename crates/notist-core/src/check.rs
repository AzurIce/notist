use crate::ast::{
    AttrExpr, BinaryOp, BlockPiece, Decl, Expr, ExprKind, Function, InlinePiece, Method, Module,
    Param, Program, Span, StructDecl, StructKind, StructLiteralField, TableAlign, Type,
    TypePattern, UnaryOp, WhereExpr, WhereExprKind,
};
use crate::builtin::{
    BuiltinFn, lookup_builtin_method, notist_builtins, notist_direct_builtin,
};
use crate::content::Attrs;
use crate::data::TypeId;
use crate::package::PackageImportContext;
use crate::path::ResourcePath;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ModuleId(pub(crate) usize);

impl ModuleId {
    /// Reserved built-in module identity for `notist.*` prelude/markup declarations.
    pub(crate) const NOTIST: Self = Self(usize::MAX);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct DeclId {
    pub(crate) module: ModuleId,
    pub(crate) index: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct StructId {
    pub(crate) module: ModuleId,
    pub(crate) index: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct InstanceKey {
    pub(crate) decl: DeclId,
    pub(crate) type_args: Vec<Type>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub(crate) struct FunctionId(pub(crate) usize);

#[derive(Debug)]
pub struct CheckedProgram {
    /// Top-level entry lookup, not a table of lexical bindings.
    pub(crate) function_names: HashMap<String, FunctionId>,
    pub(crate) functions: Vec<CheckedFunction>,
    pub(crate) module_paths: Vec<String>,
    pub(crate) struct_schemas: HashMap<TypeId, StructSigKind>,
    pub(crate) package_context: Option<Arc<PackageImportContext>>,
}

pub(crate) fn short_module_name(path: &str) -> Option<&str> {
    if path.is_empty() || path.starts_with('<') {
        return None;
    }
    fn extract(s: &str) -> Option<&str> {
        let trimmed = s
            .strip_suffix("/lib.not")
            .or_else(|| s.strip_suffix("/mod.not"))
            .or_else(|| s.strip_suffix(".not"))
            .or_else(|| s.strip_suffix(".md"))
            .unwrap_or(s)
            .trim_end_matches('/');
        let seg = trimmed.rsplit('/').next().unwrap_or(trimmed);
        let seg = seg.strip_prefix("path+").unwrap_or(seg);
        if seg.is_empty() || seg == "." || seg == ".." || seg == "lib" || seg == "mod" {
            None
        } else {
            Some(seg)
        }
    }
    if let Some((before_hash, after_hash)) = path.rsplit_once('#') {
        extract(after_hash).or_else(|| extract(before_hash))
    } else {
        extract(path)
    }
}

impl CheckedProgram {
    /// Inspect the document entry before evaluation. Each top-level block piece
    /// lowers to one expression, including dividers and empty fragments.
    #[cfg(feature = "serde")]
    pub fn document_parts(
        &self,
        range: std::ops::Range<usize>,
    ) -> Option<(impl serde::Serialize + '_, impl serde::Serialize + '_)> {
        let id = self.function_names.get(crate::DOC_ENTRY)?;
        let CheckedExpr::Document(body, attrs, _) = &self.functions[id.0].body else {
            return None;
        };
        let CheckedExpr::BlockFragment(items, _, _) = body.as_ref() else {
            return None;
        };
        Some((attrs, items.get(range)?))
    }

    /// Number of lowered functions/methods present in this executable program.
    pub fn function_count(&self) -> usize {
        self.functions.len()
    }

    /// Readable symbol names indexed by `FunctionId` (e.g. `"components::pipeline_demo"`).
    pub fn function_symbols(&self) -> Vec<String> {
        self.functions
            .iter()
            .map(|f| {
                let raw_mod = if f.module == ModuleId::NOTIST {
                    Some("notist")
                } else {
                    self.module_paths.get(f.module.0).map(String::as_str)
                };
                match raw_mod.and_then(short_module_name) {
                    Some(m) => format!("{m}::{}", f.name),
                    None => f.name.clone(),
                }
            })
            .collect()
    }
}

#[derive(Debug)]
pub(crate) struct CheckedFunction {
    pub(crate) name: String,
    pub(crate) module: ModuleId,
    pub(crate) constant: Option<String>,
    /// Concrete regular parameter types after specialization (excluding default slot).
    pub(crate) params: Vec<Type>,
    /// Concrete default content slot type after specialization, if declared.
    /// Occupies local slot `params.len()`.
    pub(crate) default_slot: Option<Type>,
    /// Concrete return type after specialization.
    pub(crate) returns: Type,
    /// Number of leading regular parameters that must be supplied at a call site.
    pub(crate) required: usize,
    /// Default expressions aligned with `params`. Entries for required parameters are `None`.
    pub(crate) defaults: Vec<Option<CheckedExpr>>,
    /// Default expression for `default_slot`, if the slot is optional.
    pub(crate) default_slot_default: Option<CheckedExpr>,
    pub(crate) body: CheckedExpr,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub(crate) enum CheckedExpr {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(Arc<str>),
    Path(ResourcePath),
    Local(usize),
    Function(FunctionId),
    Builtin(BuiltinFn, Span),
    InlineFragment(Vec<Self>, Attrs, Span),
    BlockFragment(Vec<Self>, Attrs, Span),
    Document(Box<Self>, Vec<Self>, Span),
    BlockTable {
        headers: Vec<Self>,
        alignments: Arc<[TableAlign]>,
        rows: Vec<Vec<Self>>,
        attrs: Vec<Self>,
        span: Span,
    },
    List(Vec<Self>),
    DataDict(Vec<(Arc<str>, Self)>),
    ToData(Box<Self>),
    StructUnit(TypeId),
    StructTuple(TypeId, Vec<Self>),
    StructNamed(TypeId, Vec<(Arc<str>, Self)>),
    FieldAccess(Box<Self>, usize, Type),
    TupleIndex(Box<Self>, usize, Type),
    TypedAttrs {
        receiver: Box<Self>,
        is_block: bool,
        type_id: TypeId,
    },
    TypedAttrOr {
        receiver: Box<Self>,
        is_block: bool,
        type_id: TypeId,
        default: Box<Self>,
    },
    HasTypedAttr {
        receiver: Box<Self>,
        is_block: bool,
        type_id: TypeId,
    },
    For(Box<Self>, Box<Self>),
    CustomNode {
        is_block: bool,
        module: Arc<str>,
        name: Arc<str>,
        props: Vec<(Arc<str>, Self, Type)>,
        default_slot: Option<(Box<Self>, Type)>,
        span: Span,
    },
    AttachAttrs(Box<Self>, Vec<Self>),
    Let(Box<Self>, Box<Self>),
    Seq(Box<Self>, Box<Self>),
    Unary(UnaryOp, Box<Self>),
    Binary(BinaryOp, Box<Self>, Box<Self>),
    If(Box<Self>, Box<Self>, Box<Self>),
    Call(Box<Self>, Vec<Self>, Option<Box<Self>>, Span),
}

/// Checked expression before specialization and entry-reachability lowering.
/// Uses module-qualified `InstanceKey` so per-module checking never depends on
/// a global flat function layout.
#[derive(Debug)]
pub(crate) enum ModuleExpr {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(Arc<str>),
    Path(ResourcePath),
    Local(usize),
    Function(InstanceKey, Span),
    Builtin(BuiltinFn, Span),
    InlineFragment(Vec<Self>, Attrs, Span),
    BlockFragment(Vec<Self>, Attrs, Span),
    Document(Box<Self>, Vec<Self>, Span),
    BlockTable {
        headers: Vec<Self>,
        alignments: Arc<[TableAlign]>,
        rows: Vec<Vec<Self>>,
        attrs: Vec<Self>,
        span: Span,
    },
    List(Vec<Self>),
    DataDict(Vec<(Arc<str>, Self)>),
    ToData(Box<Self>, Type, Span),
    StructUnit(TypeId),
    StructTuple {
        struct_id: StructId,
        type_id: TypeId,
        args: Vec<Self>,
        span: Span,
    },
    StructNamed {
        struct_id: StructId,
        type_id: TypeId,
        fields: Vec<(usize, Self)>,
        span: Span,
    },
    FieldAccess(Box<Self>, usize, Type),
    TupleIndex(Box<Self>, usize, Type),
    TypedAttrs {
        receiver: Box<Self>,
        is_block: bool,
        attr_ty: Type,
        span: Span,
    },
    TypedAttrOr {
        receiver: Box<Self>,
        is_block: bool,
        attr_ty: Type,
        default: Box<Self>,
        span: Span,
    },
    HasTypedAttr {
        receiver: Box<Self>,
        is_block: bool,
        attr_ty: Type,
        span: Span,
    },
    For(Box<Self>, Box<Self>),
    CustomNode {
        return_ty: Type,
        module: Arc<str>,
        name: Arc<str>,
        props: Vec<(Arc<str>, Type, Self)>,
        default_slot: Option<(Type, Box<Self>)>,
        span: Span,
    },
    AttachAttrs(Box<Self>, Vec<Self>),
    Let(Box<Self>, Box<Self>),
    Seq(Box<Self>, Box<Self>),
    Unary(UnaryOp, Box<Self>),
    Binary(BinaryOp, Box<Self>, Box<Self>),
    If(Box<Self>, Box<Self>, Box<Self>),
    TypeMatch {
        param_index: usize,
        arms: Vec<(Type, Self)>,
        wildcard: Box<Self>,
    },
    CompileError {
        message: String,
        span: Span,
    },
    Call(Box<Self>, Vec<Self>, Option<Box<Self>>, Span),
}

#[derive(Debug)]
pub(crate) struct CheckedStruct {
    pub(crate) name: String,
    pub(crate) span: Span,
    pub(crate) field_spans: Vec<Span>,
    pub(crate) kind: CheckedStructKind,
}

#[derive(Debug)]
pub(crate) enum CheckedStructKind {
    Unit,
    Tuple {
        defaults: Vec<Option<ModuleExpr>>,
    },
    Named {
        fields: Vec<(Arc<str>, Option<ModuleExpr>)>,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct StructSig {
    pub(crate) type_id: TypeId,
    pub(crate) kind: StructSigKind,
}

#[derive(Debug, Clone)]
pub(crate) enum StructSigKind {
    Unit,
    Tuple {
        fields: Vec<Type>,
        required: usize,
    },
    Named {
        fields: Vec<(String, Type, bool)>,
    },
}

#[derive(Debug)]
pub(crate) struct CheckedDecl {
    pub(crate) constant: bool,
    pub(crate) name: String,
    pub(crate) type_params: Vec<String>,
    pub(crate) params: Vec<Type>,
    pub(crate) default_slot: Option<Type>,
    pub(crate) returns: Type,
    pub(crate) where_clause: Option<WhereExpr>,
    pub(crate) required: usize,
    pub(crate) defaults: Vec<Option<ModuleExpr>>,
    pub(crate) default_slot_default: Option<ModuleExpr>,
    pub(crate) body: ModuleExpr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Binding {
    Constant(DeclId),
    Function(DeclId),
    Struct(StructId),
    Namespace(ModuleId),
}

#[derive(Debug, Clone)]
pub(crate) struct ConstantInfo {
    pub(crate) ty: Type,
    declarative: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct FunctionSig {
    // Constants share the specialization table with functions, but have value semantics.
    pub(crate) constant: Option<std::sync::OnceLock<ConstantInfo>>,
    pub(crate) name: String,
    pub(crate) type_params: Vec<String>,
    pub(crate) type_param_defaults: Vec<Option<Type>>,
    pub(crate) parameters: Vec<Type>,
    /// Number of leading regular parameters that must be supplied.
    pub(crate) required: usize,
    /// Optional trailing default content slot type (`[name: Inline | Block | T]`).
    pub(crate) default_slot: Option<Type>,
    /// Whether the default content slot must be supplied at a call site (no default value).
    pub(crate) default_slot_required: bool,
    pub(crate) returns: Type,
    pub(crate) where_clause: Option<WhereExpr>,
}

impl FunctionSig {
    /// Positional parameter types when referenced as a first-class function value
    /// (`parameters` followed by `default_slot`, if any).
    pub(crate) fn value_param_types(&self) -> Vec<Type> {
        let mut out = self.parameters.clone();
        if let Some(slot) = &self.default_slot {
            out.push(slot.clone());
        }
        out
    }
}

#[derive(Debug, Clone)]
pub(crate) struct MethodSig {
    pub(crate) id: DeclId,
    pub(crate) parameters: Vec<Type>,
    /// Number of leading parameters (excluding the receiver) that must be supplied.
    pub(crate) required: usize,
    pub(crate) returns: Type,
}

/// Body-independent lexical scope for checking a single module.
#[derive(Debug, Clone)]
pub(crate) struct ModuleScope {
    pub(crate) bindings: HashMap<String, Binding>,
    pub(crate) methods: HashMap<(Type, String), MethodSig>,
}

/// Project-wide signature & export view read by per-module body checking.
/// Contains no function bodies, keeping body checking isolated per module.
pub(crate) struct InterfaceView<'a> {
    pub(crate) module_paths: &'a [String],
    pub(crate) exports: &'a [HashMap<String, Binding>],
    pub(crate) signatures: &'a [Vec<FunctionSig>],
    pub(crate) extra_signatures: Option<&'a [FunctionSig]>,
    pub(crate) structs: &'a [Vec<StructSig>],
    pub(crate) extra_structs: Option<&'a [StructSig]>,
    pub(crate) import_context: Option<&'a PackageImportContext>,
}

impl InterfaceView<'_> {
    pub(crate) fn module_path(&self, id: ModuleId) -> &str {
        if id == ModuleId::NOTIST {
            "notist"
        } else {
            &self.module_paths[id.0]
        }
    }

    pub(crate) fn module_exports(&self, id: ModuleId) -> &HashMap<String, Binding> {
        if id == ModuleId::NOTIST {
            &notist_builtins().exports
        } else {
            &self.exports[id.0]
        }
    }

    pub(crate) fn signature(&self, id: DeclId) -> &FunctionSig {
        if id.module == ModuleId::NOTIST {
            &notist_builtins().signatures[id.index]
        } else if id.module.0 == self.signatures.len() {
            &self.extra_signatures.expect("extra module signatures")[id.index]
        } else {
            &self.signatures[id.module.0][id.index]
        }
    }

    pub(crate) fn struct_sig(&self, id: StructId) -> &StructSig {
        if id.module.0 == self.structs.len() {
            &self.extra_structs.expect("extra module structs")[id.index]
        } else {
            &self.structs[id.module.0][id.index]
        }
    }

    pub(crate) fn struct_by_type_id(&self, type_id: &TypeId) -> Option<(StructId, &StructSig)> {
        for (m_idx, mod_structs) in self.structs.iter().enumerate() {
            for (s_idx, sig) in mod_structs.iter().enumerate() {
                if sig.type_id == *type_id {
                    return Some((
                        StructId {
                            module: ModuleId(m_idx),
                            index: s_idx,
                        },
                        sig,
                    ));
                }
            }
        }
        if let Some(extra) = self.extra_structs {
            let m_idx = self.structs.len();
            for (s_idx, sig) in extra.iter().enumerate() {
                if sig.type_id == *type_id {
                    return Some((
                        StructId {
                            module: ModuleId(m_idx),
                            index: s_idx,
                        },
                        sig,
                    ));
                }
            }
        }
        None
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub declaration: String,
    pub span: Span,
    pub error: TypeError,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeError {
    ConstantCycle(String),
    DuplicateFunction,
    DuplicateStruct,
    DuplicateMethod,
    DuplicateBinding(String),
    DuplicateParameter(String),
    DuplicateTypeParam(String),
    ReservedTypeName(String),
    NonPodStructField {
        struct_name: String,
        field: String,
        ty: Type,
    },
    RecursiveStruct(String),
    CyclicStructDefault {
        cycle: Vec<String>,
    },
    NonPodType(Type),
    DuplicateStructField(String),
    UnknownStructField {
        struct_name: String,
        field: String,
    },
    MissingStructField {
        struct_name: String,
        field: String,
    },
    InvalidStructConstruction {
        struct_name: String,
        expected: &'static str,
    },
    InvalidTupleIndex {
        receiver: Type,
        index: usize,
    },
    NotStructType(Type),
    InvalidAnnotationType(Type),
    NonDeclarativeAnnotation,
    UnknownType(String),
    UnknownTypeParam(String),
    TypeArity { expected: usize, actual: usize },
    TypeArgsRequired { function: String, expected: usize },
    CannotInferTypeParam { function: String, param: String },
    WhereUnsatisfied { function: String },
    DuplicateMatchPattern(Type),
    DuplicateWildcardArm,
    MissingWildcardArm,
    CompileError(String),
    InvalidExternReturn(Type),
    InvalidExternParam(Type),
    InvalidDefaultSlot(Type),
    UnexpectedDefaultSlot { function: String },
    MissingDefaultSlot { function: String },
    MethodDefaultSlot { method: String },
    FunctionValueDefaultSlot,
    InvalidImportPath(String),
    InvalidPath {
        raw: String,
        message: String,
    },
    InvalidImportAlias(String),
    MissingModule(String),
    PackageResolve(String),
    ImportCycle(Vec<String>),
    UnknownExport { module: String, name: String },
    AmbiguousMethod { receiver: Type, method: String },
    NamespaceAsValue(String),
    NotNamespace(Type),
    UnknownName(String),
    UnknownMethod { receiver: Type, method: String },
    UnsupportedUnaryOp { op: UnaryOp, operand: Type },
    UnsupportedBinaryOp {
        op: BinaryOp,
        left: Type,
        right: Type,
    },
    NotCallable(Type),
    NotIterable(Type),
    CannotInferEmptyList,
    Arity { expected: usize, actual: usize },
    /// Arity failure for a function whose trailing parameters have defaults.
    ArityRange {
        required: usize,
        total: usize,
        actual: usize,
    },
    Mismatch { expected: Type, actual: Type },
}

/// Body-independent signature summary extracted from a single parsed module.
pub(crate) struct ModuleInterface {
    pub(crate) signatures: Vec<FunctionSig>,
    pub(crate) structs: Vec<StructSig>,
    pub(crate) methods: HashMap<(Type, String), MethodSig>,
    pub(crate) diagnostics: Vec<Diagnostic>,
}

/// Local declaration names collected in Pass 1a before import binding.
pub(crate) struct LocalDecls {
    pub(crate) bindings: HashMap<String, Binding>,
    pub(crate) struct_type_ids: Vec<TypeId>,
    pub(crate) diagnostics: Vec<Diagnostic>,
}

/// Collect all signatures first, then check every body (including unused and
/// generic definitions), independent of reachability.
/// Single-file convenience entry point; rejects `import` declarations.
pub fn check(program: &Program) -> Result<CheckedProgram, Vec<Diagnostic>> {
    let module_id = ModuleId(0);
    let paths = vec!["<root>".to_owned()];
    let local = collect_local_decls(module_id, "<root>", &program.root, false);
    let mut diagnostics = local.diagnostics;
    let empty_exports: Vec<HashMap<String, Binding>> = Vec::new();
    let empty_structs: Vec<Vec<StructSig>> = Vec::new();
    let interface = resolve_module_interface(
        module_id,
        "<root>",
        &program.root,
        &local.bindings,
        &local.struct_type_ids,
        &paths,
        &empty_exports,
        &empty_structs,
    );
    diagnostics.extend(interface.diagnostics);
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }

    let exports = vec![local.bindings.clone()];
    let signatures = vec![interface.signatures];
    let structs = vec![interface.structs];
    let scope = ModuleScope {
        bindings: local.bindings,
        methods: interface.methods,
    };
    let view = InterfaceView {
        module_paths: &paths,
        exports: &exports,
        signatures: &signatures,
        extra_signatures: None,
        structs: &structs,
        extra_structs: None,
        import_context: None,
    };

    infer_constants("<root>", &program.root, &scope, &view);
    let (checked_decls, checked_structs, body_diags) =
        check_module_bodies("<root>", &program.root, &scope, &view);
    diagnostics.extend(body_diags);
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }

    let all_decls = vec![checked_decls];
    let all_structs = vec![checked_structs];
    let default_cycle_diags = check_struct_default_cycles(&all_structs);
    if !default_cycle_diags.is_empty() {
        return Err(default_cycle_diags.into_iter().map(|(_, d)| d).collect());
    }
    let mut roots: Vec<(String, InstanceKey)> = Vec::new();
    for (name, binding) in &scope.bindings {
        if let Binding::Function(decl_id) = *binding
            && all_decls[0][decl_id.index].type_params.is_empty()
        {
            roots.push((
                name.clone(),
                InstanceKey {
                    decl: decl_id,
                    type_args: Vec::new(),
                },
            ));
        }
    }
    roots.sort_by(|(a, _), (b, _)| a.cmp(b));

    let mut prog = specialize_roots(&all_decls, &all_structs, &roots, &HashMap::new()).map_err(
        |errs| {
            errs.into_iter()
                .map(|(_, diag)| diag)
                .collect::<Vec<_>>()
        },
    )?;
    prog.module_paths = paths;
    prog.struct_schemas = collect_struct_schemas(&structs);
    Ok(prog)
}

pub(crate) fn collect_struct_schemas(
    structs: &[Vec<StructSig>],
) -> HashMap<TypeId, StructSigKind> {
    let mut map = HashMap::new();
    for mod_structs in structs {
        for sig in mod_structs {
            map.insert(sig.type_id.clone(), sig.kind.clone());
        }
    }
    map
}

/// Detect direct or indirect cycles in struct field default expressions
/// (e.g. `struct A { x: Int = A {}.x }` or `A.x -> B.y -> A.x`) before
/// specialization / lowering so default expansion can never overflow the stack.
pub(crate) fn check_struct_default_cycles(
    all_structs: &[Vec<CheckedStruct>],
) -> Vec<(ModuleId, Diagnostic)> {
    fn field_count(s: &CheckedStruct) -> usize {
        match &s.kind {
            CheckedStructKind::Unit => 0,
            CheckedStructKind::Tuple { defaults } => defaults.len(),
            CheckedStructKind::Named { fields } => fields.len(),
        }
    }

    fn field_label(s: &CheckedStruct, field_idx: usize) -> String {
        match &s.kind {
            CheckedStructKind::Named { fields } => {
                format!("{}.{}", s.name, fields[field_idx].0)
            }
            CheckedStructKind::Tuple { .. } => format!("{}.{field_idx}", s.name),
            CheckedStructKind::Unit => s.name.clone(),
        }
    }

    fn field_default(s: &CheckedStruct, field_idx: usize) -> Option<&ModuleExpr> {
        match &s.kind {
            CheckedStructKind::Unit => None,
            CheckedStructKind::Tuple { defaults } => {
                defaults.get(field_idx).and_then(|d| d.as_ref())
            }
            CheckedStructKind::Named { fields } => {
                fields.get(field_idx).and_then(|(_, d)| d.as_ref())
            }
        }
    }

    fn collect_omitted_deps(
        expr: &ModuleExpr,
        all_structs: &[Vec<CheckedStruct>],
        out: &mut Vec<(StructId, usize)>,
    ) {
        use ModuleExpr as M;
        match expr {
            M::Unit
            | M::Bool(_)
            | M::Int(_)
            | M::Float(_)
            | M::String(_)
            | M::Path(_)
            | M::Local(_)
            | M::Function(_, _)
            | M::Builtin(_, _)
            | M::StructUnit(_)
            | M::CompileError { .. } => {}
            M::InlineFragment(items, _, _) | M::BlockFragment(items, _, _) | M::List(items) => {
                for item in items {
                    collect_omitted_deps(item, all_structs, out);
                }
            }
            M::Document(body, attrs, _) => {
                collect_omitted_deps(body, all_structs, out);
                for a in attrs {
                    collect_omitted_deps(a, all_structs, out);
                }
            }
            M::BlockTable {
                headers,
                rows,
                attrs,
                ..
            } => {
                for c in headers {
                    collect_omitted_deps(c, all_structs, out);
                }
                for row in rows {
                    for c in row {
                        collect_omitted_deps(c, all_structs, out);
                    }
                }
                for a in attrs {
                    collect_omitted_deps(a, all_structs, out);
                }
            }
            M::DataDict(entries) => {
                for (_, v) in entries {
                    collect_omitted_deps(v, all_structs, out);
                }
            }
            M::ToData(inner, _, _)
            | M::FieldAccess(inner, _, _)
            | M::TupleIndex(inner, _, _)
            | M::TypedAttrs {
                receiver: inner, ..
            }
            | M::HasTypedAttr {
                receiver: inner, ..
            }
            | M::Unary(_, inner) => {
                collect_omitted_deps(inner, all_structs, out);
            }
            M::TypedAttrOr {
                receiver, default, ..
            }
            | M::For(receiver, default)
            | M::Let(receiver, default)
            | M::Seq(receiver, default)
            | M::Binary(_, receiver, default) => {
                collect_omitted_deps(receiver, all_structs, out);
                collect_omitted_deps(default, all_structs, out);
            }
            M::If(c, t, e) => {
                collect_omitted_deps(c, all_structs, out);
                collect_omitted_deps(t, all_structs, out);
                collect_omitted_deps(e, all_structs, out);
            }
            M::AttachAttrs(target, attrs) => {
                collect_omitted_deps(target, all_structs, out);
                for a in attrs {
                    collect_omitted_deps(a, all_structs, out);
                }
            }
            M::CustomNode {
                props,
                default_slot,
                ..
            } => {
                for (_, _, v) in props {
                    collect_omitted_deps(v, all_structs, out);
                }
                if let Some((_, v)) = default_slot {
                    collect_omitted_deps(v, all_structs, out);
                }
            }
            M::TypeMatch { arms, wildcard, .. } => {
                for (_, arm) in arms {
                    collect_omitted_deps(arm, all_structs, out);
                }
                collect_omitted_deps(wildcard, all_structs, out);
            }
            M::Call(callee, args, slot, _) => {
                collect_omitted_deps(callee, all_structs, out);
                for a in args {
                    collect_omitted_deps(a, all_structs, out);
                }
                if let Some(s) = slot {
                    collect_omitted_deps(s, all_structs, out);
                }
            }
            M::StructTuple {
                struct_id, args, ..
            } => {
                for a in args {
                    collect_omitted_deps(a, all_structs, out);
                }
                if let Some(target) = all_structs
                    .get(struct_id.module.0)
                    .and_then(|m| m.get(struct_id.index))
                {
                    let total = field_count(target);
                    for idx in args.len()..total {
                        out.push((*struct_id, idx));
                    }
                }
            }
            M::StructNamed {
                struct_id, fields, ..
            } => {
                for (_, v) in fields {
                    collect_omitted_deps(v, all_structs, out);
                }
                if let Some(target) = all_structs
                    .get(struct_id.module.0)
                    .and_then(|m| m.get(struct_id.index))
                {
                    let total = field_count(target);
                    for idx in 0..total {
                        if !fields.iter().any(|(supplied, _)| *supplied == idx) {
                            out.push((*struct_id, idx));
                        }
                    }
                }
            }
        }
    }

    let mut state: HashMap<(StructId, usize), u8> = HashMap::new();
    let mut stack: Vec<(StructId, usize, String)> = Vec::new();
    let mut diagnostics: Vec<(ModuleId, Diagnostic)> = Vec::new();

    fn dfs(
        node: (StructId, usize),
        all_structs: &[Vec<CheckedStruct>],
        state: &mut HashMap<(StructId, usize), u8>,
        stack: &mut Vec<(StructId, usize, String)>,
        diagnostics: &mut Vec<(ModuleId, Diagnostic)>,
    ) {
        let Some(s) = all_structs
            .get(node.0.module.0)
            .and_then(|m| m.get(node.0.index))
        else {
            return;
        };
        let Some(def_expr) = field_default(s, node.1) else {
            state.insert(node, 2);
            return;
        };
        state.insert(node, 1);
        stack.push((node.0, node.1, field_label(s, node.1)));

        let mut deps = Vec::new();
        collect_omitted_deps(def_expr, all_structs, &mut deps);
        for dep in deps {
            match state.get(&dep).copied().unwrap_or(0) {
                1 => {
                    let start = stack
                        .iter()
                        .position(|(sid, fidx, _)| (*sid, *fidx) == dep)
                        .unwrap_or(0);
                    let mut cycle: Vec<String> =
                        stack[start..].iter().map(|(_, _, lbl)| lbl.clone()).collect();
                    if let Some((_, _, first_lbl)) = stack.get(start) {
                        cycle.push(first_lbl.clone());
                    }
                    let span = s.field_spans.get(node.1).copied().unwrap_or(s.span);
                    diagnostics.push((
                        node.0.module,
                        Diagnostic {
                            declaration: s.name.clone(),
                            span,
                            error: TypeError::CyclicStructDefault { cycle },
                        },
                    ));
                }
                0 => dfs(dep, all_structs, state, stack, diagnostics),
                _ => {}
            }
        }

        stack.pop();
        state.insert(node, 2);
    }

    for (m_idx, mod_structs) in all_structs.iter().enumerate() {
        for (s_idx, s) in mod_structs.iter().enumerate() {
            let sid = StructId {
                module: ModuleId(m_idx),
                index: s_idx,
            };
            for f_idx in 0..field_count(s) {
                if state.get(&(sid, f_idx)).copied().unwrap_or(0) == 0 {
                    dfs((sid, f_idx), all_structs, &mut state, &mut stack, &mut diagnostics);
                }
            }
        }
    }

    diagnostics
}

#[derive(Debug)]
pub(crate) struct SharedLowered {
    pub(crate) mapping: HashMap<InstanceKey, FunctionId>,
    pub(crate) functions: Vec<CheckedFunction>,
}

#[derive(Debug)]
pub(crate) struct LoweredDocument {
    pub(crate) entry_body: CheckedExpr,
    pub(crate) extra_functions: Vec<CheckedFunction>,
}

#[derive(Clone, Copy)]
struct DeclStore<'a> {
    shared: &'a [Vec<CheckedDecl>],
    extra: Option<&'a [CheckedDecl]>,
    shared_structs: &'a [Vec<CheckedStruct>],
    extra_structs: Option<&'a [CheckedStruct]>,
}

impl<'a> DeclStore<'a> {
    fn get(self, id: DeclId) -> &'a CheckedDecl {
        if id.module == ModuleId::NOTIST {
            &notist_builtins().decls[id.index]
        } else if id.module.0 == self.shared.len() {
            &self.extra.expect("extra module decls")[id.index]
        } else {
            &self.shared[id.module.0][id.index]
        }
    }

    fn get_struct(self, id: StructId) -> &'a CheckedStruct {
        if id.module.0 == self.shared_structs.len() {
            &self.extra_structs.expect("extra module structs")[id.index]
        } else {
            &self.shared_structs[id.module.0][id.index]
        }
    }
}

struct LowerCtx<'a> {
    decls: DeclStore<'a>,
    replacements: &'a HashMap<DeclId, DeclId>,
    shared_mapping: Option<&'a HashMap<InstanceKey, FunctionId>>,
    id_offset: usize,
    mapping: HashMap<InstanceKey, FunctionId>,
    call_sites: HashMap<InstanceKey, (ModuleId, String, Span)>,
    order: Vec<InstanceKey>,
    queue: VecDeque<InstanceKey>,
    expanding_defaults: Vec<(StructId, usize, String)>,
    lowered_defaults: HashMap<(StructId, usize), CheckedExpr>,
}

impl<'a> LowerCtx<'a> {
    fn new(
        decls: DeclStore<'a>,
        replacements: &'a HashMap<DeclId, DeclId>,
        shared_mapping: Option<&'a HashMap<InstanceKey, FunctionId>>,
        id_offset: usize,
    ) -> Self {
        Self {
            decls,
            replacements,
            shared_mapping,
            id_offset,
            mapping: HashMap::new(),
            call_sites: HashMap::new(),
            order: Vec::new(),
            queue: VecDeque::new(),
            expanding_defaults: Vec::new(),
            lowered_defaults: HashMap::new(),
        }
    }

    fn resolve_decl(&self, decl: DeclId, current_owner: Option<DeclId>) -> DeclId {
        if let Some(&target) = self.replacements.get(&decl)
            && current_owner != Some(target)
        {
            target
        } else {
            decl
        }
    }

    fn intern(&mut self, key: InstanceKey) -> FunctionId {
        self.intern_at(key, None)
    }

    fn intern_at(
        &mut self,
        key: InstanceKey,
        caller: Option<(ModuleId, String, Span)>,
    ) -> FunctionId {
        if let Some(&id) = self.shared_mapping.and_then(|m| m.get(&key)) {
            return id;
        }
        match self.mapping.entry(key) {
            std::collections::hash_map::Entry::Occupied(e) => *e.get(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let next = FunctionId(self.id_offset + self.order.len());
                let key_clone = e.key().clone();
                e.insert(next);
                if let Some(site) = caller {
                    self.call_sites.insert(key_clone.clone(), site);
                }
                self.order.push(key_clone.clone());
                self.queue.push_back(key_clone);
                next
            }
        }
    }

    fn lower_struct_default(
        &mut self,
        struct_id: StructId,
        field_idx: usize,
        label: String,
        def_expr: &ModuleExpr,
        use_span: Span,
    ) -> Result<CheckedExpr, (Span, TypeError)> {
        if let Some(cached) = self.lowered_defaults.get(&(struct_id, field_idx)) {
            return Ok(cached.clone());
        }
        if let Some(pos) = self
            .expanding_defaults
            .iter()
            .position(|(sid, fidx, _)| *sid == struct_id && *fidx == field_idx)
        {
            let mut cycle: Vec<String> = self.expanding_defaults[pos..]
                .iter()
                .map(|(_, _, lbl)| lbl.clone())
                .collect();
            cycle.push(label);
            return Err((use_span, TypeError::CyclicStructDefault { cycle }));
        }
        self.expanding_defaults.push((struct_id, field_idx, label));
        let res = lower_specialized_expr(self, None, def_expr, &[], &[]);
        self.expanding_defaults.pop();
        let lowered = res?;
        self.lowered_defaults
            .insert((struct_id, field_idx), lowered.clone());
        Ok(lowered)
    }

    fn drain_queue(
        &mut self,
        errors: &mut Vec<(ModuleId, Diagnostic)>,
    ) -> Vec<CheckedFunction> {
        let mut lowered_bodies: Vec<Option<CheckedFunction>> = Vec::new();
        while let Some(instance) = self.queue.pop_front() {
            let fn_id = self.mapping[&instance];
            let local_idx = fn_id.0 - self.id_offset;
            let decl = self.decls.get(instance.decl);
            let lowered = (|| {
                let body = lower_specialized_expr(
                    self,
                    Some(instance.decl),
                    &decl.body,
                    &decl.type_params,
                    &instance.type_args,
                )?;
                let mut defaults = Vec::with_capacity(decl.defaults.len());
                for default in &decl.defaults {
                    defaults.push(match default {
                        Some(expr) => Some(lower_specialized_expr(
                            self,
                            Some(instance.decl),
                            expr,
                            &decl.type_params,
                            &instance.type_args,
                        )?),
                        None => None,
                    });
                }
                let default_slot_default = match &decl.default_slot_default {
                    Some(expr) => Some(lower_specialized_expr(
                        self,
                        Some(instance.decl),
                        expr,
                        &decl.type_params,
                        &instance.type_args,
                    )?),
                    None => None,
                };
                let params = decl
                    .params
                    .iter()
                    .map(|p| substitute_type(p, &decl.type_params, &instance.type_args))
                    .collect();
                let default_slot = decl
                    .default_slot
                    .as_ref()
                    .map(|s| substitute_type(s, &decl.type_params, &instance.type_args));
                if let Some(slot_ty) = &default_slot
                    && !matches!(slot_ty, Type::Inline | Type::Block)
                {
                    return Err((Span::DUMMY, TypeError::InvalidDefaultSlot(slot_ty.clone())));
                }
                let returns =
                    substitute_type(&decl.returns, &decl.type_params, &instance.type_args);
                Ok(CheckedFunction {
                    name: decl.name.clone(),
                    module: instance.decl.module,
                    constant: decl.constant.then(|| decl.name.clone()),
                    params,
                    default_slot,
                    returns,
                    required: decl.required,
                    defaults,
                    default_slot_default,
                    body,
                })
            })();
            match lowered {
                Ok(function) => {
                    if lowered_bodies.len() <= local_idx {
                        lowered_bodies.resize_with(local_idx + 1, || None);
                    }
                    lowered_bodies[local_idx] = Some(function);
                }
                Err((span, error)) => {
                    if (instance.decl.module == ModuleId::NOTIST || span.is_empty())
                        && let Some((caller_mod, caller_decl, caller_span)) =
                            self.call_sites.get(&instance).cloned()
                    {
                        errors.push((
                            caller_mod,
                            Diagnostic {
                                declaration: caller_decl,
                                span: caller_span,
                                error,
                            },
                        ));
                    } else {
                        errors.push((
                            instance.decl.module,
                            Diagnostic {
                                declaration: decl.name.clone(),
                                span,
                                error,
                            },
                        ));
                    }
                }
            }
        }
        if !errors.is_empty() {
            return Vec::new();
        }
        lowered_bodies
            .into_iter()
            .map(|slot| slot.expect("every queued instance was lowered"))
            .collect()
    }
}

/// Pre-lower all concrete monomorphic shared declarations (and everything they
/// transitively call) once into a `SharedLowered` table that standalone documents
/// can reference by `FunctionId` without duplicating shared functions.
pub(crate) fn specialize_shared_modules(
    decls: &[Vec<CheckedDecl>],
    structs: &[Vec<CheckedStruct>],
    roots: &[InstanceKey],
    replacements: &HashMap<DeclId, DeclId>,
) -> Result<SharedLowered, Vec<(ModuleId, Diagnostic)>> {
    let mut ctx = LowerCtx::new(
        DeclStore {
            shared: decls,
            extra: None,
            shared_structs: structs,
            extra_structs: None,
        },
        replacements,
        None,
        0,
    );
    for key in roots {
        let resolved = ctx.resolve_decl(key.decl, None);
        ctx.intern(InstanceKey {
            decl: resolved,
            type_args: key.type_args.clone(),
        });
    }
    let mut errors = Vec::new();
    let functions = ctx.drain_queue(&mut errors);
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(SharedLowered {
        mapping: ctx.mapping,
        functions,
    })
}

/// Specialize a set of concrete root instances and all transitively reachable
/// instances into a dense `CheckedProgram`, collapsing `TypeMatch` statically
/// and rejecting any reachable `compile_error(...)`.
pub(crate) fn specialize_roots(
    decls: &[Vec<CheckedDecl>],
    structs: &[Vec<CheckedStruct>],
    roots: &[(String, InstanceKey)],
    replacements: &HashMap<DeclId, DeclId>,
) -> Result<CheckedProgram, Vec<(ModuleId, Diagnostic)>> {
    let keys: Vec<InstanceKey> = roots.iter().map(|(_, key)| key.clone()).collect();
    let lowered = specialize_shared_modules(decls, structs, &keys, replacements)?;
    let mut function_names = HashMap::with_capacity(roots.len());
    for (entry_name, key) in roots {
        let resolved = replacements.get(&key.decl).copied().unwrap_or(key.decl);
        let mapped_key = InstanceKey {
            decl: resolved,
            type_args: key.type_args.clone(),
        };
        function_names.insert(entry_name.clone(), lowered.mapping[&mapped_key]);
    }
    Ok(CheckedProgram {
        function_names,
        functions: lowered.functions,
        module_paths: Vec::new(),
        struct_schemas: HashMap::new(),
        package_context: None,
    })
}

/// Specialize a standalone document entry against pre-lowered shared functions.
/// Any shared function already present in `shared_lowered.mapping` is referenced
/// directly by `FunctionId` without cloning; only document-local helpers or new
/// generic instantiations are lowered into the returned `extra_functions`.
pub(crate) fn specialize_document_against_shared(
    shared_decls: &[Vec<CheckedDecl>],
    shared_structs: &[Vec<CheckedStruct>],
    shared_lowered: &SharedLowered,
    doc_decls: &[CheckedDecl],
    doc_structs: &[CheckedStruct],
    root_key: InstanceKey,
    replacements: &HashMap<DeclId, DeclId>,
) -> Result<LoweredDocument, Vec<(ModuleId, Diagnostic)>> {
    let decls = DeclStore {
        shared: shared_decls,
        extra: Some(doc_decls),
        shared_structs,
        extra_structs: Some(doc_structs),
    };
    let mut ctx = LowerCtx::new(
        decls,
        replacements,
        Some(&shared_lowered.mapping),
        shared_lowered.functions.len(),
    );
    let root_decl = decls.get(root_key.decl);
    let entry_body = match lower_specialized_expr(
        &mut ctx,
        Some(root_key.decl),
        &root_decl.body,
        &root_decl.type_params,
        &root_key.type_args,
    ) {
        Ok(body) => body,
        Err((span, error)) => {
            return Err(vec![(
                root_key.decl.module,
                Diagnostic {
                    declaration: root_decl.name.clone(),
                    span,
                    error,
                },
            )]);
        }
    };
    let mut errors = Vec::new();
    let extra_functions = ctx.drain_queue(&mut errors);
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(LoweredDocument {
        entry_body,
        extra_functions,
    })
}

fn lower_specialized_expr(
    ctx: &mut LowerCtx<'_>,
    current_owner: Option<DeclId>,
    expr: &ModuleExpr,
    type_params: &[String],
    type_args: &[Type],
) -> Result<CheckedExpr, (Span, TypeError)> {
    use CheckedExpr as C;
    use ModuleExpr as M;
    Ok(match expr {
        M::Unit => C::Unit,
        M::Bool(b) => C::Bool(*b),
        M::Int(n) => C::Int(*n),
        M::Float(f) => C::Float(*f),
        M::String(s) => C::String(Arc::clone(s)),
        M::Path(p) => C::Path(p.clone()),
        M::Local(slot) => C::Local(*slot),
        M::Function(key, span) => {
            let concrete_args: Vec<Type> = key
                .type_args
                .iter()
                .map(|ty| substitute_type(ty, type_params, type_args))
                .collect();
            let resolved_decl = ctx.resolve_decl(key.decl, current_owner);
            if resolved_decl.module == ModuleId::NOTIST {
                let math_replaced = ctx.replacements.contains_key(&DeclId::NOTIST_MATH);
                if !(resolved_decl == DeclId::NOTIST_DISPLAY_MATH && math_replaced)
                    && let Some(builtin) = notist_direct_builtin(resolved_decl.index, &concrete_args)
                {
                    return Ok(C::Builtin(builtin, *span));
                }
            }
            let target_decl = ctx.decls.get(resolved_decl);
            if let Some(where_expr) = &target_decl.where_clause
                && eval_where(where_expr, &target_decl.type_params, &concrete_args) != Some(true)
            {
                return Err((
                    *span,
                    TypeError::WhereUnsatisfied {
                        function: target_decl.name.clone(),
                    },
                ));
            }
            if resolved_decl == DeclId::NOTIST_DATA
                && let Some(arg_ty) = concrete_args.first()
                && !is_pod_type(arg_ty)
            {
                return Err((*span, TypeError::NonPodType(arg_ty.clone())));
            }
            let caller = current_owner.map(|owner| {
                (
                    owner.module,
                    ctx.decls.get(owner).name.clone(),
                    *span,
                )
            });
            let id = ctx.intern_at(
                InstanceKey {
                    decl: resolved_decl,
                    type_args: concrete_args,
                },
                caller,
            );
            C::Function(id)
        }
        M::Builtin(builtin, span) => C::Builtin(*builtin, *span),
        M::InlineFragment(items, attrs, span) => {
            let mut lowered = Vec::with_capacity(items.len());
            for item in items {
                lowered.push(lower_specialized_expr(
                    ctx,
                    current_owner,
                    item,
                    type_params,
                    type_args,
                )?);
            }
            C::InlineFragment(lowered, attrs.clone(), *span)
        }
        M::BlockFragment(items, attrs, span) => {
            let mut lowered = Vec::with_capacity(items.len());
            for item in items {
                lowered.push(lower_specialized_expr(
                    ctx,
                    current_owner,
                    item,
                    type_params,
                    type_args,
                )?);
            }
            C::BlockFragment(lowered, attrs.clone(), *span)
        }
        M::Document(body, attrs, span) => {
            let lowered_body =
                lower_specialized_expr(ctx, current_owner, body, type_params, type_args)?;
            let mut lowered_attrs = Vec::with_capacity(attrs.len());
            for attr in attrs {
                lowered_attrs.push(lower_specialized_expr(
                    ctx,
                    current_owner,
                    attr,
                    type_params,
                    type_args,
                )?);
            }
            C::Document(Box::new(lowered_body), lowered_attrs, *span)
        }
        M::BlockTable {
            headers,
            alignments,
            rows,
            attrs,
            span,
        } => {
            let mut lowered_headers = Vec::with_capacity(headers.len());
            for cell in headers {
                lowered_headers.push(lower_specialized_expr(
                    ctx,
                    current_owner,
                    cell,
                    type_params,
                    type_args,
                )?);
            }
            let mut lowered_rows = Vec::with_capacity(rows.len());
            for row in rows {
                let mut lowered_row = Vec::with_capacity(row.len());
                for cell in row {
                    lowered_row.push(lower_specialized_expr(
                        ctx,
                        current_owner,
                        cell,
                        type_params,
                        type_args,
                    )?);
                }
                lowered_rows.push(lowered_row);
            }
            let mut lowered_attrs = Vec::with_capacity(attrs.len());
            for attr in attrs {
                lowered_attrs.push(lower_specialized_expr(
                    ctx,
                    current_owner,
                    attr,
                    type_params,
                    type_args,
                )?);
            }
            let resolved_table = ctx.resolve_decl(DeclId::NOTIST_TABLE, current_owner);
            if resolved_table != DeclId::NOTIST_TABLE {
                let id = ctx.intern(InstanceKey {
                    decl: resolved_table,
                    type_args: Vec::new(),
                });
                let row_lists = lowered_rows.into_iter().map(C::List).collect();
                let call = C::Call(
                    Box::new(C::Function(id)),
                    vec![C::List(lowered_headers), C::List(row_lists)],
                    None,
                    *span,
                );
                if lowered_attrs.is_empty() {
                    call
                } else {
                    C::AttachAttrs(Box::new(call), lowered_attrs)
                }
            } else {
                C::BlockTable {
                    headers: lowered_headers,
                    alignments: Arc::clone(alignments),
                    rows: lowered_rows,
                    attrs: lowered_attrs,
                    span: *span,
                }
            }
        }
        M::List(items) => {
            let mut lowered = Vec::with_capacity(items.len());
            for item in items {
                lowered.push(lower_specialized_expr(
                    ctx,
                    current_owner,
                    item,
                    type_params,
                    type_args,
                )?);
            }
            C::List(lowered)
        }
        M::DataDict(entries) => {
            let mut lowered = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                let lv = lower_specialized_expr(ctx, current_owner, v, type_params, type_args)?;
                lowered.push((Arc::clone(k), lv));
            }
            C::DataDict(lowered)
        }
        M::ToData(inner, ty, span) => {
            let concrete_ty = substitute_type(ty, type_params, type_args);
            if !is_pod_type(&concrete_ty) {
                return Err((*span, TypeError::NonPodType(concrete_ty)));
            }
            let lv = lower_specialized_expr(ctx, current_owner, inner, type_params, type_args)?;
            C::ToData(Box::new(lv))
        }
        M::StructUnit(type_id) => C::StructUnit(type_id.clone()),
        M::StructTuple {
            struct_id,
            type_id,
            args,
            span,
        } => {
            let checked_struct = ctx.decls.get_struct(*struct_id);
            let CheckedStructKind::Tuple { defaults } = &checked_struct.kind else {
                unreachable!("checked tuple struct")
            };
            let struct_name = checked_struct.name.clone();
            let mut lowered_args = Vec::with_capacity(defaults.len());
            for arg in args {
                lowered_args.push(lower_specialized_expr(
                    ctx,
                    current_owner,
                    arg,
                    type_params,
                    type_args,
                )?);
            }
            for (offset, default_opt) in defaults[args.len()..].iter().enumerate() {
                let field_idx = args.len() + offset;
                let Some(def_expr) = default_opt else {
                    unreachable!("checked tuple struct default")
                };
                let label = format!("{struct_name}.{field_idx}");
                lowered_args.push(ctx.lower_struct_default(
                    *struct_id,
                    field_idx,
                    label,
                    def_expr,
                    *span,
                )?);
            }
            C::StructTuple(type_id.clone(), lowered_args)
        }
        M::StructNamed {
            struct_id,
            type_id,
            fields,
            span,
        } => {
            let checked_struct = ctx.decls.get_struct(*struct_id);
            let CheckedStructKind::Named {
                fields: decl_fields,
            } = &checked_struct.kind
            else {
                unreachable!("checked named struct")
            };
            let struct_name = checked_struct.name.clone();
            let mut lowered_fields = Vec::with_capacity(decl_fields.len());
            for (idx, (name, default_opt)) in decl_fields.iter().enumerate() {
                let val_expr = if let Some((_, supplied)) = fields.iter().find(|(i, _)| *i == idx) {
                    lower_specialized_expr(ctx, current_owner, supplied, type_params, type_args)?
                } else {
                    let Some(def_expr) = default_opt else {
                        unreachable!("checked named struct default")
                    };
                    let label = format!("{struct_name}.{name}");
                    ctx.lower_struct_default(*struct_id, idx, label, def_expr, *span)?
                };
                lowered_fields.push((Arc::clone(name), val_expr));
            }
            C::StructNamed(type_id.clone(), lowered_fields)
        }
        M::FieldAccess(receiver, idx, field_ty) => {
            let recv =
                lower_specialized_expr(ctx, current_owner, receiver, type_params, type_args)?;
            let concrete_ty = substitute_type(field_ty, type_params, type_args);
            C::FieldAccess(Box::new(recv), *idx, concrete_ty)
        }
        M::TupleIndex(receiver, idx, field_ty) => {
            let recv =
                lower_specialized_expr(ctx, current_owner, receiver, type_params, type_args)?;
            let concrete_ty = substitute_type(field_ty, type_params, type_args);
            C::TupleIndex(Box::new(recv), *idx, concrete_ty)
        }
        M::TypedAttrs {
            receiver,
            is_block,
            attr_ty,
            span,
        } => {
            let concrete_ty = substitute_type(attr_ty, type_params, type_args);
            let Type::Struct(type_id) = concrete_ty else {
                return Err((*span, TypeError::NotStructType(concrete_ty)));
            };
            let recv =
                lower_specialized_expr(ctx, current_owner, receiver, type_params, type_args)?;
            C::TypedAttrs {
                receiver: Box::new(recv),
                is_block: *is_block,
                type_id,
            }
        }
        M::TypedAttrOr {
            receiver,
            is_block,
            attr_ty,
            default,
            span,
        } => {
            let concrete_ty = substitute_type(attr_ty, type_params, type_args);
            let Type::Struct(type_id) = concrete_ty else {
                return Err((*span, TypeError::NotStructType(concrete_ty)));
            };
            let recv =
                lower_specialized_expr(ctx, current_owner, receiver, type_params, type_args)?;
            let def = lower_specialized_expr(ctx, current_owner, default, type_params, type_args)?;
            C::TypedAttrOr {
                receiver: Box::new(recv),
                is_block: *is_block,
                type_id,
                default: Box::new(def),
            }
        }
        M::HasTypedAttr {
            receiver,
            is_block,
            attr_ty,
            span,
        } => {
            let concrete_ty = substitute_type(attr_ty, type_params, type_args);
            let Type::Struct(type_id) = concrete_ty else {
                return Err((*span, TypeError::NotStructType(concrete_ty)));
            };
            let recv =
                lower_specialized_expr(ctx, current_owner, receiver, type_params, type_args)?;
            C::HasTypedAttr {
                receiver: Box::new(recv),
                is_block: *is_block,
                type_id,
            }
        }
        M::For(iterable, body) => C::For(
            Box::new(lower_specialized_expr(
                ctx,
                current_owner,
                iterable,
                type_params,
                type_args,
            )?),
            Box::new(lower_specialized_expr(
                ctx,
                current_owner,
                body,
                type_params,
                type_args,
            )?),
        ),
        M::CustomNode {
            return_ty,
            module,
            name,
            props,
            default_slot,
            span,
        } => {
            let concrete_ret = substitute_type(return_ty, type_params, type_args);
            let is_block = match concrete_ret {
                Type::Inline => false,
                Type::Block => true,
                other => return Err((*span, TypeError::InvalidExternReturn(other))),
            };
            let mut lowered_props = Vec::with_capacity(props.len());
            for (k, prop_ty, v) in props {
                let concrete_prop_ty = substitute_type(prop_ty, type_params, type_args);
                if contains_function_type(&concrete_prop_ty) {
                    return Err((*span, TypeError::InvalidExternParam(concrete_prop_ty)));
                }
                let lv = lower_specialized_expr(ctx, current_owner, v, type_params, type_args)?;
                lowered_props.push((Arc::clone(k), lv, concrete_prop_ty));
            }
            let lowered_slot = match default_slot {
                Some((slot_ty, v)) => {
                    let concrete_slot_ty = substitute_type(slot_ty, type_params, type_args);
                    if !matches!(concrete_slot_ty, Type::Inline | Type::Block) {
                        return Err((*span, TypeError::InvalidDefaultSlot(concrete_slot_ty)));
                    }
                    let lv = lower_specialized_expr(ctx, current_owner, v, type_params, type_args)?;
                    Some((Box::new(lv), concrete_slot_ty))
                }
                None => None,
            };
            C::CustomNode {
                is_block,
                module: Arc::clone(module),
                name: Arc::clone(name),
                props: lowered_props,
                default_slot: lowered_slot,
                span: *span,
            }
        }
        M::AttachAttrs(target, attrs) => {
            let lowered_target =
                lower_specialized_expr(ctx, current_owner, target, type_params, type_args)?;
            let mut lowered_attrs = Vec::with_capacity(attrs.len());
            for attr in attrs {
                lowered_attrs.push(lower_specialized_expr(
                    ctx,
                    current_owner,
                    attr,
                    type_params,
                    type_args,
                )?);
            }
            C::AttachAttrs(Box::new(lowered_target), lowered_attrs)
        }
        M::Let(init, body) => C::Let(
            Box::new(lower_specialized_expr(
                ctx,
                current_owner,
                init,
                type_params,
                type_args,
            )?),
            Box::new(lower_specialized_expr(
                ctx,
                current_owner,
                body,
                type_params,
                type_args,
            )?),
        ),
        M::Seq(first, second) => C::Seq(
            Box::new(lower_specialized_expr(
                ctx,
                current_owner,
                first,
                type_params,
                type_args,
            )?),
            Box::new(lower_specialized_expr(
                ctx,
                current_owner,
                second,
                type_params,
                type_args,
            )?),
        ),
        M::Unary(op, operand) => C::Unary(
            *op,
            Box::new(lower_specialized_expr(
                ctx,
                current_owner,
                operand,
                type_params,
                type_args,
            )?),
        ),
        M::Binary(op, left, right) => C::Binary(
            *op,
            Box::new(lower_specialized_expr(
                ctx,
                current_owner,
                left,
                type_params,
                type_args,
            )?),
            Box::new(lower_specialized_expr(
                ctx,
                current_owner,
                right,
                type_params,
                type_args,
            )?),
        ),
        M::If(cond, yes, no) => C::If(
            Box::new(lower_specialized_expr(
                ctx,
                current_owner,
                cond,
                type_params,
                type_args,
            )?),
            Box::new(lower_specialized_expr(
                ctx,
                current_owner,
                yes,
                type_params,
                type_args,
            )?),
            Box::new(lower_specialized_expr(
                ctx,
                current_owner,
                no,
                type_params,
                type_args,
            )?),
        ),
        M::TypeMatch {
            param_index,
            arms,
            wildcard,
        } => {
            let concrete_ty = &type_args[*param_index];
            let selected = arms
                .iter()
                .find(|(pat_ty, _)| substitute_type(pat_ty, type_params, type_args) == *concrete_ty)
                .map(|(_, body)| body)
                .unwrap_or(wildcard.as_ref());
            lower_specialized_expr(ctx, current_owner, selected, type_params, type_args)?
        }
        M::CompileError { message, span } => {
            return Err((*span, TypeError::CompileError(message.clone())));
        }
        M::Call(callee, args, slot, span) => {
            let callee = lower_specialized_expr(ctx, current_owner, callee, type_params, type_args)?;
            let mut lowered_args = Vec::with_capacity(args.len());
            for arg in args {
                lowered_args.push(lower_specialized_expr(
                    ctx,
                    current_owner,
                    arg,
                    type_params,
                    type_args,
                )?);
            }
            let lowered_slot = match slot {
                Some(s) => Some(Box::new(lower_specialized_expr(
                    ctx,
                    current_owner,
                    s,
                    type_params,
                    type_args,
                )?)),
                None => None,
            };
            C::Call(Box::new(callee), lowered_args, lowered_slot, *span)
        }
    })
}

fn is_reserved_type_name(name: &str) -> bool {
    matches!(
        name,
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
    )
}

pub(crate) fn is_pod_type(ty: &Type) -> bool {
    match ty {
        Type::Unit
        | Type::Bool
        | Type::Int
        | Type::Float
        | Type::String
        | Type::Path
        | Type::Data
        | Type::Struct(_) => true,
        Type::List(elem) => is_pod_type(elem),
        Type::Inline
        | Type::Block
        | Type::Never
        | Type::Param(_)
        | Type::Named(_)
        | Type::Function(_, _) => false,
    }
}

/// Pass 1a: collect local declaration names and struct `TypeId`s
/// for a single module without resolving imported types yet.
pub(crate) fn collect_local_decls(
    module_id: ModuleId,
    module_path: &str,
    module: &Module,
    allow_imports: bool,
) -> LocalDecls {
    let mut bindings = HashMap::new();
    let mut struct_type_ids = Vec::new();
    let mut diagnostics = Vec::new();
    let mut fn_index = 0usize;

    for decl in &module.declarations {
        match decl {
            Decl::Import(import) => {
                if !allow_imports {
                    diagnostics.push(Diagnostic {
                        declaration: format!("import \"{}\"", import.path),
                        span: import.path_span,
                        error: TypeError::MissingModule(import.path.clone()),
                    });
                }
            }
            Decl::Constant(c) => {
                let id = DeclId {
                    module: module_id,
                    index: fn_index,
                };
                fn_index += 1;
                if is_reserved_type_name(&c.name)
                    || bindings
                        .insert(c.name.clone(), Binding::Constant(id))
                        .is_some()
                {
                    diagnostics.push(Diagnostic {
                        declaration: c.name.clone(),
                        span: c.name_span,
                        error: if is_reserved_type_name(&c.name) {
                            TypeError::ReservedTypeName(c.name.clone())
                        } else {
                            TypeError::DuplicateBinding(c.name.clone())
                        },
                    });
                }
            }
            Decl::Struct(s) => {
                let id = StructId {
                    module: module_id,
                    index: struct_type_ids.len(),
                };
                let type_id = TypeId::new(module_path, s.name.as_str());
                struct_type_ids.push(type_id);
                if is_reserved_type_name(&s.name) {
                    diagnostics.push(Diagnostic {
                        declaration: s.name.clone(),
                        span: s.name_span,
                        error: TypeError::ReservedTypeName(s.name.clone()),
                    });
                } else if bindings
                    .insert(s.name.clone(), Binding::Struct(id))
                    .is_some()
                {
                    diagnostics.push(Diagnostic {
                        declaration: s.name.clone(),
                        span: s.name_span,
                        error: TypeError::DuplicateStruct,
                    });
                }
            }
            Decl::Function(function) => {
                let id = DeclId {
                    module: module_id,
                    index: fn_index,
                };
                fn_index += 1;
                if is_reserved_type_name(&function.name) {
                    diagnostics.push(Diagnostic {
                        declaration: function.name.clone(),
                        span: function.name_span,
                        error: TypeError::ReservedTypeName(function.name.clone()),
                    });
                } else if bindings
                    .insert(function.name.clone(), Binding::Function(id))
                    .is_some()
                {
                    diagnostics.push(Diagnostic {
                        declaration: function.name.clone(),
                        span: function.name_span,
                        error: TypeError::DuplicateFunction,
                    });
                }
            }
            Decl::Method(_) => {
                fn_index += 1;
            }
        }
    }

    LocalDecls {
        bindings,
        struct_type_ids,
        diagnostics,
    }
}

fn resolve_ast_type_in_scope(
    ty: &Type,
    type_params: &[String],
    bindings: &HashMap<String, Binding>,
    local_module: ModuleId,
    local_struct_type_ids: &[TypeId],
    module_paths: &[String],
    exports: &[HashMap<String, Binding>],
    structs: &[Vec<StructSig>],
) -> Result<Type, String> {
    match ty {
        Type::Unit
        | Type::Bool
        | Type::Int
        | Type::Float
        | Type::String
        | Type::Path
        | Type::Inline
        | Type::Block
        | Type::Data
        | Type::Never
        | Type::Struct(_) => Ok(ty.clone()),
        Type::List(elem) => Ok(Type::List(Box::new(resolve_ast_type_in_scope(
            elem,
            type_params,
            bindings,
            local_module,
            local_struct_type_ids,
            module_paths,
            exports,
            structs,
        )?))),
        Type::Param(name) => {
            if type_params.iter().any(|p| p == name) {
                Ok(Type::Param(name.clone()))
            } else if let Some(&Binding::Struct(sid)) = bindings.get(name) {
                let type_id = if sid.module == local_module {
                    local_struct_type_ids[sid.index].clone()
                } else {
                    structs[sid.module.0][sid.index].type_id.clone()
                };
                Ok(Type::Struct(type_id))
            } else {
                Err(name.clone())
            }
        }
        Type::Named(segments) => {
            let Some((first, rest)) = segments.split_first() else {
                return Err(String::new());
            };
            let mut cur_mod = match bindings.get(first) {
                Some(&Binding::Namespace(mid)) => mid,
                _ => return Err(segments.join(".")),
            };
            for seg in &rest[..rest.len().saturating_sub(1)] {
                let map = if cur_mod == ModuleId::NOTIST {
                    &notist_builtins().exports
                } else {
                    &exports[cur_mod.0]
                };
                match map.get(seg) {
                    Some(&Binding::Namespace(next)) => cur_mod = next,
                    _ => return Err(segments.join(".")),
                }
            }
            let last = rest.last().expect("Named always has >= 2 segments");
            let map = if cur_mod == ModuleId::NOTIST {
                &notist_builtins().exports
            } else {
                &exports[cur_mod.0]
            };
            match map.get(last) {
                Some(&Binding::Struct(sid)) => {
                    let type_id = if sid.module == local_module {
                        local_struct_type_ids[sid.index].clone()
                    } else {
                        structs[sid.module.0][sid.index].type_id.clone()
                    };
                    Ok(Type::Struct(type_id))
                }
                _ => {
                    let _ = module_paths;
                    Err(segments.join("."))
                }
            }
        }
        Type::Function(params, ret) => {
            let mut resolved_params = Vec::with_capacity(params.len());
            for p in params {
                resolved_params.push(resolve_ast_type_in_scope(
                    p,
                    type_params,
                    bindings,
                    local_module,
                    local_struct_type_ids,
                    module_paths,
                    exports,
                    structs,
                )?);
            }
            let resolved_ret = resolve_ast_type_in_scope(
                ret,
                type_params,
                bindings,
                local_module,
                local_struct_type_ids,
                module_paths,
                exports,
                structs,
            )?;
            Ok(Type::Function(resolved_params, Box::new(resolved_ret)))
        }
    }
}

fn resolve_where_in_scope(
    expr: &WhereExpr,
    type_params: &[String],
    bindings: &HashMap<String, Binding>,
    local_module: ModuleId,
    local_struct_type_ids: &[TypeId],
    module_paths: &[String],
    exports: &[HashMap<String, Binding>],
    structs: &[Vec<StructSig>],
) -> Result<WhereExpr, String> {
    let kind = match &expr.kind {
        WhereExprKind::Bool(b) => WhereExprKind::Bool(*b),
        WhereExprKind::TypeEq(a, b) => WhereExprKind::TypeEq(
            resolve_ast_type_in_scope(
                a,
                type_params,
                bindings,
                local_module,
                local_struct_type_ids,
                module_paths,
                exports,
                structs,
            )?,
            resolve_ast_type_in_scope(
                b,
                type_params,
                bindings,
                local_module,
                local_struct_type_ids,
                module_paths,
                exports,
                structs,
            )?,
        ),
        WhereExprKind::TypeNe(a, b) => WhereExprKind::TypeNe(
            resolve_ast_type_in_scope(
                a,
                type_params,
                bindings,
                local_module,
                local_struct_type_ids,
                module_paths,
                exports,
                structs,
            )?,
            resolve_ast_type_in_scope(
                b,
                type_params,
                bindings,
                local_module,
                local_struct_type_ids,
                module_paths,
                exports,
                structs,
            )?,
        ),
        WhereExprKind::Not(inner) => WhereExprKind::Not(Box::new(resolve_where_in_scope(
            inner,
            type_params,
            bindings,
            local_module,
            local_struct_type_ids,
            module_paths,
            exports,
            structs,
        )?)),
        WhereExprKind::And(a, b) => WhereExprKind::And(
            Box::new(resolve_where_in_scope(
                a,
                type_params,
                bindings,
                local_module,
                local_struct_type_ids,
                module_paths,
                exports,
                structs,
            )?),
            Box::new(resolve_where_in_scope(
                b,
                type_params,
                bindings,
                local_module,
                local_struct_type_ids,
                module_paths,
                exports,
                structs,
            )?),
        ),
        WhereExprKind::Or(a, b) => WhereExprKind::Or(
            Box::new(resolve_where_in_scope(
                a,
                type_params,
                bindings,
                local_module,
                local_struct_type_ids,
                module_paths,
                exports,
                structs,
            )?),
            Box::new(resolve_where_in_scope(
                b,
                type_params,
                bindings,
                local_module,
                local_struct_type_ids,
                module_paths,
                exports,
                structs,
            )?),
        ),
    };
    Ok(WhereExpr::new(kind, expr.span))
}

fn check_direct_struct_cycles(
    local_structs: &[StructSig],
    struct_spans: &[Span],
    diagnostics: &mut Vec<Diagnostic>,
) {
    // Only direct (non-List) value dependencies can form impossible infinite cycles.
    let index_by_id: HashMap<&TypeId, usize> = local_structs
        .iter()
        .enumerate()
        .map(|(i, s)| (&s.type_id, i))
        .collect();

    fn direct_deps<'a>(sig: &'a StructSig, index_by_id: &HashMap<&TypeId, usize>) -> Vec<usize> {
        let mut out = Vec::new();
        match &sig.kind {
            StructSigKind::Unit => {}
            StructSigKind::Tuple { fields, .. } => {
                for ty in fields {
                    if let Type::Struct(tid) = ty
                        && let Some(&idx) = index_by_id.get(tid)
                    {
                        out.push(idx);
                    }
                }
            }
            StructSigKind::Named { fields } => {
                for (_, ty, _) in fields {
                    if let Type::Struct(tid) = ty
                        && let Some(&idx) = index_by_id.get(tid)
                    {
                        out.push(idx);
                    }
                }
            }
        }
        out
    }

    // Standard 3-color DFS (0 = unvisited, 1 = visiting, 2 = done).
    let mut state = vec![0u8; local_structs.len()];
    fn dfs(
        u: usize,
        local_structs: &[StructSig],
        struct_spans: &[Span],
        index_by_id: &HashMap<&TypeId, usize>,
        state: &mut [u8],
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        state[u] = 1;
        for v in direct_deps(&local_structs[u], index_by_id) {
            if state[v] == 1 {
                diagnostics.push(Diagnostic {
                    declaration: local_structs[u].type_id.name.to_string(),
                    span: struct_spans[u],
                    error: TypeError::RecursiveStruct(local_structs[u].type_id.name.to_string()),
                });
            } else if state[v] == 0 {
                dfs(v, local_structs, struct_spans, index_by_id, state, diagnostics);
            }
        }
        state[u] = 2;
    }

    for i in 0..local_structs.len() {
        if state[i] == 0 {
            dfs(
                i,
                local_structs,
                struct_spans,
                &index_by_id,
                &mut state,
                diagnostics,
            );
        }
    }
}

/// Pass 1b: resolve all struct, function, and method signatures of a single
/// module using its already-bound local+imported `bindings`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_module_interface(
    module_id: ModuleId,
    module_path: &str,
    module: &Module,
    bindings: &HashMap<String, Binding>,
    local_struct_type_ids: &[TypeId],
    module_paths: &[String],
    exports: &[HashMap<String, Binding>],
    other_structs: &[Vec<StructSig>],
) -> ModuleInterface {
    let mut signatures = Vec::new();
    let mut structs = Vec::new();
    let mut struct_spans = Vec::new();
    let mut methods = HashMap::new();
    let mut diagnostics = Vec::new();

    for decl in &module.declarations {
        match decl {
            Decl::Constant(c) => signatures.push(FunctionSig {
                constant: Some(Default::default()),
                name: c.name.clone(),
                type_params: vec![],
                type_param_defaults: vec![],
                parameters: vec![],
                required: 0,
                default_slot: None,
                default_slot_required: false,
                returns: Type::Unit,
                where_clause: None,
            }),
            Decl::Import(_) => {}
            Decl::Struct(s) => {
                let type_id = TypeId::new(module_path, s.name.as_str());
                struct_spans.push(s.name_span);
                let kind = match &s.kind {
                    StructKind::Unit => StructSigKind::Unit,
                    StructKind::Tuple(fields) => {
                        let mut resolved_fields = Vec::with_capacity(fields.len());
                        let required = fields
                            .iter()
                            .rposition(|f| f.default.is_none())
                            .map_or(0, |i| i + 1);
                        for (idx, field) in fields.iter().enumerate() {
                            match resolve_ast_type_in_scope(
                                &field.ty,
                                &[],
                                bindings,
                                module_id,
                                local_struct_type_ids,
                                module_paths,
                                exports,
                                other_structs,
                            ) {
                                Ok(rty) => {
                                    if !is_pod_type(&rty) {
                                        diagnostics.push(Diagnostic {
                                            declaration: s.name.clone(),
                                            span: field.span,
                                            error: TypeError::NonPodStructField {
                                                struct_name: s.name.clone(),
                                                field: idx.to_string(),
                                                ty: rty.clone(),
                                            },
                                        });
                                    }
                                    resolved_fields.push(rty);
                                }
                                Err(unknown) => {
                                    diagnostics.push(Diagnostic {
                                        declaration: s.name.clone(),
                                        span: field.span,
                                        error: TypeError::UnknownType(unknown),
                                    });
                                    resolved_fields.push(Type::Unit);
                                }
                            }
                        }
                        StructSigKind::Tuple {
                            fields: resolved_fields,
                            required,
                        }
                    }
                    StructKind::Named(fields) => {
                        let mut seen = HashSet::new();
                        let mut resolved_fields = Vec::with_capacity(fields.len());
                        for field in fields {
                            if !seen.insert(field.name.as_str()) {
                                diagnostics.push(Diagnostic {
                                    declaration: s.name.clone(),
                                    span: field.name_span,
                                    error: TypeError::DuplicateStructField(field.name.clone()),
                                });
                            }
                            match resolve_ast_type_in_scope(
                                &field.ty,
                                &[],
                                bindings,
                                module_id,
                                local_struct_type_ids,
                                module_paths,
                                exports,
                                other_structs,
                            ) {
                                Ok(rty) => {
                                    if !is_pod_type(&rty) {
                                        diagnostics.push(Diagnostic {
                                            declaration: s.name.clone(),
                                            span: field.span,
                                            error: TypeError::NonPodStructField {
                                                struct_name: s.name.clone(),
                                                field: field.name.clone(),
                                                ty: rty.clone(),
                                            },
                                        });
                                    }
                                    resolved_fields.push((
                                        field.name.clone(),
                                        rty,
                                        field.default.is_some(),
                                    ));
                                }
                                Err(unknown) => {
                                    diagnostics.push(Diagnostic {
                                        declaration: s.name.clone(),
                                        span: field.span,
                                        error: TypeError::UnknownType(unknown),
                                    });
                                    resolved_fields.push((
                                        field.name.clone(),
                                        Type::Unit,
                                        field.default.is_some(),
                                    ));
                                }
                            }
                        }
                        StructSigKind::Named {
                            fields: resolved_fields,
                        }
                    }
                };
                structs.push(StructSig { type_id, kind });
            }
            Decl::Function(function) => {
                let mut seen_tparams = HashSet::new();
                let mut type_params = Vec::with_capacity(function.type_params.len());
                let mut type_param_defaults = Vec::with_capacity(function.type_params.len());
                for tp in &function.type_params {
                    if !seen_tparams.insert(tp.name.as_str()) {
                        diagnostics.push(Diagnostic {
                            declaration: function.name.clone(),
                            span: tp.span,
                            error: TypeError::DuplicateTypeParam(tp.name.clone()),
                        });
                    }
                    let resolved_default = match &tp.default {
                        Some(default_ty) => match resolve_ast_type_in_scope(
                            default_ty,
                            &type_params,
                            bindings,
                            module_id,
                            local_struct_type_ids,
                            module_paths,
                            exports,
                            other_structs,
                        ) {
                            Ok(rty) => Some(rty),
                            Err(unknown) => {
                                diagnostics.push(Diagnostic {
                                    declaration: function.name.clone(),
                                    span: tp.span,
                                    error: TypeError::UnknownType(unknown),
                                });
                                None
                            }
                        },
                        None => None,
                    };
                    type_params.push(tp.name.clone());
                    type_param_defaults.push(resolved_default);
                }

                let mut resolved_params = Vec::with_capacity(function.parameters.len());
                for param in &function.parameters {
                    match resolve_ast_type_in_scope(
                        &param.ty,
                        &type_params,
                        bindings,
                        module_id,
                        local_struct_type_ids,
                        module_paths,
                        exports,
                        other_structs,
                    ) {
                        Ok(rty) => resolved_params.push(rty),
                        Err(unknown) => {
                            diagnostics.push(Diagnostic {
                                declaration: function.name.clone(),
                                span: param.span,
                                error: TypeError::UnknownType(unknown),
                            });
                            resolved_params.push(param.ty.clone());
                        }
                    }
                }
                let resolved_slot = match &function.default_slot {
                    Some(slot) => match resolve_ast_type_in_scope(
                        &slot.ty,
                        &type_params,
                        bindings,
                        module_id,
                        local_struct_type_ids,
                        module_paths,
                        exports,
                        other_structs,
                    ) {
                        Ok(rty) => {
                            if !matches!(rty, Type::Inline | Type::Block | Type::Param(_)) {
                                diagnostics.push(Diagnostic {
                                    declaration: function.name.clone(),
                                    span: slot.span,
                                    error: TypeError::InvalidDefaultSlot(rty.clone()),
                                });
                            }
                            Some(rty)
                        }
                        Err(unknown) => {
                            diagnostics.push(Diagnostic {
                                declaration: function.name.clone(),
                                span: slot.span,
                                error: TypeError::UnknownType(unknown),
                            });
                            Some(slot.ty.clone())
                        }
                    },
                    None => None,
                };
                let resolved_returns = match resolve_ast_type_in_scope(
                    &function.returns,
                    &type_params,
                    bindings,
                    module_id,
                    local_struct_type_ids,
                    module_paths,
                    exports,
                    other_structs,
                ) {
                    Ok(rty) => rty,
                    Err(unknown) => {
                        diagnostics.push(Diagnostic {
                            declaration: function.name.clone(),
                            span: function.name_span,
                            error: TypeError::UnknownType(unknown),
                        });
                        function.returns.clone()
                    }
                };
                let resolved_where = match &function.where_clause {
                    Some(where_expr) => match resolve_where_in_scope(
                        where_expr,
                        &type_params,
                        bindings,
                        module_id,
                        local_struct_type_ids,
                        module_paths,
                        exports,
                        other_structs,
                    ) {
                        Ok(w) => Some(w),
                        Err(unknown) => {
                            diagnostics.push(Diagnostic {
                                declaration: function.name.clone(),
                                span: where_expr.span,
                                error: TypeError::UnknownType(unknown),
                            });
                            None
                        }
                    },
                    None => None,
                };

                signatures.push(FunctionSig {
                    constant: None,
                    name: function.name.clone(),
                    type_params,
                    type_param_defaults,
                    parameters: resolved_params,
                    required: required_param_count(&function.parameters),
                    default_slot: resolved_slot,
                    default_slot_required: function
                        .default_slot
                        .as_ref()
                        .is_some_and(|s| s.default.is_none()),
                    returns: resolved_returns,
                    where_clause: resolved_where,
                });
            }
            Decl::Method(method) => {
                let id = DeclId {
                    module: module_id,
                    index: signatures.len(),
                };
                let decl_name = method_declaration_name(method);
                let resolved_receiver = match resolve_ast_type_in_scope(
                    &method.receiver_type,
                    &[],
                    bindings,
                    module_id,
                    local_struct_type_ids,
                    module_paths,
                    exports,
                    other_structs,
                ) {
                    Ok(rty) => rty,
                    Err(unknown) => {
                        diagnostics.push(Diagnostic {
                            declaration: decl_name.clone(),
                            span: method.name_span,
                            error: TypeError::UnknownType(unknown),
                        });
                        method.receiver_type.clone()
                    }
                };
                let mut resolved_params = Vec::with_capacity(method.parameters.len());
                for param in &method.parameters {
                    match resolve_ast_type_in_scope(
                        &param.ty,
                        &[],
                        bindings,
                        module_id,
                        local_struct_type_ids,
                        module_paths,
                        exports,
                        other_structs,
                    ) {
                        Ok(rty) => resolved_params.push(rty),
                        Err(unknown) => {
                            diagnostics.push(Diagnostic {
                                declaration: decl_name.clone(),
                                span: param.span,
                                error: TypeError::UnknownType(unknown),
                            });
                            resolved_params.push(param.ty.clone());
                        }
                    }
                }
                let resolved_returns = match resolve_ast_type_in_scope(
                    &method.returns,
                    &[],
                    bindings,
                    module_id,
                    local_struct_type_ids,
                    module_paths,
                    exports,
                    other_structs,
                ) {
                    Ok(rty) => rty,
                    Err(unknown) => {
                        diagnostics.push(Diagnostic {
                            declaration: decl_name.clone(),
                            span: method.name_span,
                            error: TypeError::UnknownType(unknown),
                        });
                        method.returns.clone()
                    }
                };

                let key = (resolved_receiver.clone(), method.name.clone());
                let required = required_param_count(&method.parameters);
                if methods
                    .insert(
                        key,
                        MethodSig {
                            id,
                            parameters: resolved_params.clone(),
                            required,
                            returns: resolved_returns.clone(),
                        },
                    )
                    .is_some()
                {
                    diagnostics.push(Diagnostic {
                        declaration: decl_name.clone(),
                        span: method.name_span,
                        error: TypeError::DuplicateMethod,
                    });
                }
                let mut full_params = Vec::with_capacity(1 + resolved_params.len());
                full_params.push(resolved_receiver);
                full_params.extend(resolved_params);
                signatures.push(FunctionSig {
                    constant: None,
                    name: decl_name,
                    type_params: Vec::new(),
                    type_param_defaults: Vec::new(),
                    parameters: full_params,
                    required: 1 + required,
                    default_slot: None,
                    default_slot_required: false,
                    returns: resolved_returns,
                    where_clause: None,
                });
            }
        }
    }

    check_direct_struct_cycles(&structs, &struct_spans, &mut diagnostics);

    ModuleInterface {
        signatures,
        structs,
        methods,
        diagnostics,
    }
}

fn required_param_count(params: &[Param]) -> usize {
    params
        .iter()
        .rposition(|p| p.default.is_none())
        .map_or(0, |index| index + 1)
}

fn arity_mismatch(
    required: usize,
    total: usize,
    actual: usize,
    span: Span,
) -> (Span, TypeError) {
    if required == total {
        (
            span,
            TypeError::Arity {
                expected: total,
                actual,
            },
        )
    } else {
        (
            span,
            TypeError::ArityRange {
                required,
                total,
                actual,
            },
        )
    }
}

/// Evaluate a `where` guard against substituted type arguments.
/// Returns `None` if an abstract (un-narrowed) type parameter prevents proving
/// the guard statically.
fn eval_where(expr: &WhereExpr, params: &[String], args: &[Type]) -> Option<bool> {
    match &expr.kind {
        WhereExprKind::Bool(b) => Some(*b),
        WhereExprKind::TypeEq(a, b) => {
            let a = substitute_type(a, params, args);
            let b = substitute_type(b, params, args);
            if a == b {
                Some(true)
            } else if contains_param(&a) || contains_param(&b) {
                None
            } else {
                Some(false)
            }
        }
        WhereExprKind::TypeNe(a, b) => {
            let a = substitute_type(a, params, args);
            let b = substitute_type(b, params, args);
            if a == b {
                Some(false)
            } else if contains_param(&a) || contains_param(&b) {
                None
            } else {
                Some(true)
            }
        }
        WhereExprKind::Not(inner) => eval_where(inner, params, args).map(|b| !b),
        WhereExprKind::And(a, b) => match (eval_where(a, params, args), eval_where(b, params, args))
        {
            (Some(false), _) | (_, Some(false)) => Some(false),
            (Some(true), Some(true)) => Some(true),
            _ => None,
        },
        WhereExprKind::Or(a, b) => match (eval_where(a, params, args), eval_where(b, params, args))
        {
            (Some(true), _) | (_, Some(true)) => Some(true),
            (Some(false), Some(false)) => Some(false),
            _ => None,
        },
    }
}

pub(crate) fn substitute_type(ty: &Type, params: &[String], args: &[Type]) -> Type {
    match ty {
        Type::Unit
        | Type::Bool
        | Type::Int
        | Type::Float
        | Type::String
        | Type::Path
        | Type::Inline
        | Type::Block
        | Type::Data
        | Type::Never
        | Type::Struct(_)
        | Type::Named(_) => ty.clone(),
        Type::List(elem) => Type::List(Box::new(substitute_type(elem, params, args))),
        Type::Param(name) => params
            .iter()
            .position(|p| p == name)
            .map_or_else(|| ty.clone(), |idx| args[idx].clone()),
        Type::Function(ps, ret) => Type::Function(
            ps.iter().map(|p| substitute_type(p, params, args)).collect(),
            Box::new(substitute_type(ret, params, args)),
        ),
    }
}

fn substitute_map(ty: &Type, subst: &HashMap<String, Type>) -> Type {
    if subst.is_empty() {
        return ty.clone();
    }
    match ty {
        Type::Unit
        | Type::Bool
        | Type::Int
        | Type::Float
        | Type::String
        | Type::Path
        | Type::Inline
        | Type::Block
        | Type::Data
        | Type::Never
        | Type::Struct(_)
        | Type::Named(_) => ty.clone(),
        Type::List(elem) => Type::List(Box::new(substitute_map(elem, subst))),
        Type::Param(name) => subst.get(name).cloned().unwrap_or_else(|| ty.clone()),
        Type::Function(ps, ret) => Type::Function(
            ps.iter().map(|p| substitute_map(p, subst)).collect(),
            Box::new(substitute_map(ret, subst)),
        ),
    }
}

fn contains_param(ty: &Type) -> bool {
    match ty {
        Type::Param(_) => true,
        Type::List(elem) => contains_param(elem),
        Type::Function(ps, ret) => ps.iter().any(contains_param) || contains_param(ret),
        _ => false,
    }
}

fn contains_function_type(ty: &Type) -> bool {
    match ty {
        Type::Function(_, _) => true,
        Type::List(elem) => contains_function_type(elem),
        _ => false,
    }
}

fn unify_type(
    pattern: &Type,
    actual: &Type,
    params: &[String],
    inferred: &mut [Option<Type>],
) {
    if *actual == Type::Never {
        return;
    }
    match pattern {
        Type::Param(name) => {
            if let Some(idx) = params.iter().position(|p| p == name)
                && inferred[idx].is_none()
            {
                inferred[idx] = Some(actual.clone());
            }
        }
        Type::List(pat_elem) => {
            if let Type::List(act_elem) = actual {
                unify_type(pat_elem, act_elem, params, inferred);
            }
        }
        Type::Function(pat_ps, pat_ret) => {
            if let Type::Function(act_ps, act_ret) = actual
                && pat_ps.len() == act_ps.len()
            {
                for (p, a) in pat_ps.iter().zip(act_ps) {
                    unify_type(p, a, params, inferred);
                }
                unify_type(pat_ret, act_ret, params, inferred);
            }
        }
        _ => {}
    }
}

/// Semantic side-table populated during a single `check_module_bodies_with_sink`
/// pass so IDE features (hover, go-to-definition, type-aware completions) share
/// the exact type checker rather than maintaining a parallel inferencer.
#[derive(Debug, Default)]
pub(crate) struct SemanticSink {
    pub(crate) expr_types: Vec<(Span, Type)>,
    pub(crate) local_scopes: Vec<(Span, String, Type)>,
    pub(crate) local_defs: Vec<(Span, String, Type, bool)>,
    pub(crate) local_refs: Vec<(Span, String, Type, Span)>,
    pub(crate) binding_refs: Vec<(Span, Binding)>,
    pub(crate) method_refs: Vec<(Span, DeclId)>,
    pub(crate) builtin_method_refs: Vec<(Span, Type, String, Vec<Type>, Type)>,
    pub(crate) doc_links: Vec<(Span, String, crate::ast::LinkKind)>,
    pub(crate) path_literals: Vec<(Span, ResourcePath)>,
}

/// Check a standalone expression against a module scope and interface view,
/// inferring its result type.
pub(crate) fn check_standalone_expr(
    module_path: &str,
    expr: &Expr,
    scope: &ModuleScope,
    view: &InterfaceView<'_>,
) -> Result<(ModuleExpr, Type), Diagnostic> {
    let mut checker = Checker {
        module_path,
        source: None,
        scope,
        view,
        type_params: &[],
        type_subst: HashMap::new(),
        locals: HashMap::new(),
        depth: 0,
        sink: None,
    };
    checker.expression(expr, None).map_err(|(span, error)| Diagnostic {
        declaration: "<expr>".into(),
        span,
        error,
    })
}

pub(crate) fn check_standalone_expr_expected(
    module_path: &str,
    expr: &Expr,
    expected: &Type,
    scope: &ModuleScope,
    view: &InterfaceView<'_>,
) -> Result<ModuleExpr, Diagnostic> {
    let mut checker = Checker {
        module_path,
        source: None,
        scope,
        view,
        type_params: &[],
        type_subst: HashMap::new(),
        locals: HashMap::new(),
        depth: 0,
        sink: None,
    };
    checker
        .expect_expr(expr, expected)
        .map_err(|(span, error)| Diagnostic {
            declaration: "<expr>".into(),
            span,
            error,
        })
}

/// Layer 2: check every struct default, function, and method body in a single
/// module using only its resolved `ModuleScope` and project `InterfaceView`
/// (never reading other modules' bodies).
pub(crate) fn check_module_bodies(
    module_path: &str,
    module: &Module,
    scope: &ModuleScope,
    view: &InterfaceView<'_>,
) -> (Vec<CheckedDecl>, Vec<CheckedStruct>, Vec<Diagnostic>) {
    check_module_bodies_inner(module_path, None, module, scope, view, None)
}

/// Layer 2 with IDE semantic recording: runs the exact same type checker while
/// populating `SemanticSink` in a single pass (continuing past sibling errors
/// inside bodies so partial/broken files retain semantic indexing).
pub(crate) fn check_module_bodies_with_sink(
    module_path: &str,
    source: &str,
    module: &Module,
    scope: &ModuleScope,
    view: &InterfaceView<'_>,
) -> (Vec<CheckedDecl>, Vec<CheckedStruct>, Vec<Diagnostic>, SemanticSink) {
    let mut sink = SemanticSink::default();
    let (checked, structs, diagnostics) = check_module_bodies_inner(
        module_path,
        Some(source),
        module,
        scope,
        view,
        Some(&mut sink),
    );
    (checked, structs, diagnostics, sink)
}

/// Resolve forward references without recursively entering other initializers.
/// Unresolved references after the fixed point are diagnosed during body checking.
pub(crate) fn infer_constants(
    module_path: &str,
    module: &Module,
    scope: &ModuleScope,
    view: &InterfaceView<'_>,
) {
    let mut pending: Vec<_> = module
        .declarations
        .iter()
        .filter_map(|decl| {
            let Decl::Constant(c) = decl else { return None };
            let Binding::Constant(id) = scope.bindings.get(&c.name)? else {
                return None;
            };
            Some((c, view.signature(*id).constant.as_ref()?))
        })
        .collect();
    loop {
        let before = pending.len();
        pending.retain(|(c, info)| {
            let mut checker = Checker {
                module_path,
                source: None,
                scope,
                view,
                type_params: &[],
                type_subst: HashMap::new(),
                locals: HashMap::new(),
                depth: 0,
                sink: None,
            };
            match checker.constant_initializer(c) {
                Ok((_, ty)) => {
                    let safe = checker.check_declarative_calls(&c.value, true).is_ok();
                    let _ = info.set(ConstantInfo {
                        ty,
                        declarative: safe,
                    });
                    false
                }
                Err((_, TypeError::ConstantCycle(_))) => true,
                Err(_) => {
                    let _ = info.set(ConstantInfo {
                        ty: Type::Unit,
                        declarative: false,
                    });
                    false
                }
            }
        });
        if pending.is_empty() || pending.len() == before {
            break;
        }
    }
}

fn check_module_bodies_inner(
    module_path: &str,
    source: Option<&str>,
    module: &Module,
    scope: &ModuleScope,
    view: &InterfaceView<'_>,
    mut sink: Option<&mut SemanticSink>,
) -> (Vec<CheckedDecl>, Vec<CheckedStruct>, Vec<Diagnostic>) {
    let mut checked = Vec::new();
    let mut checked_structs = Vec::new();
    let mut diagnostics = Vec::new();

    for decl in &module.declarations {
        match decl {
            Decl::Import(_) => continue,
            Decl::Constant(c) => {
                let mut checker = Checker {
                    module_path,
                    source,
                    scope,
                    view,
                    type_params: &[],
                    type_subst: HashMap::new(),
                    locals: HashMap::new(),
                    depth: 0,
                    sink: sink.as_deref_mut(),
                };
                match checker.constant_initializer(c) {
                    Ok((body, returns)) => checked.push(CheckedDecl {
                        constant: true,
                        name: c.name.clone(),
                        type_params: vec![],
                        params: vec![],
                        default_slot: None,
                        returns,
                        where_clause: None,
                        required: 0,
                        defaults: vec![],
                        default_slot_default: None,
                        body,
                    }),
                    Err((span, error)) => diagnostics.push(Diagnostic {
                        declaration: c.name.clone(),
                        span,
                        error,
                    }),
                }
            }
            Decl::Struct(struct_decl) => {
                let mut checker = Checker {
                    module_path,
                    source,
                    scope,
                    view,
                    type_params: &[],
                    type_subst: HashMap::new(),
                    locals: HashMap::new(),
                    depth: 0,
                    sink: sink.as_deref_mut(),
                };
                match checker.struct_decl(struct_decl) {
                    Ok(cs) => checked_structs.push(cs),
                    Err((span, error)) => diagnostics.push(Diagnostic {
                        declaration: struct_decl.name.clone(),
                        span,
                        error,
                    }),
                }
            }
            Decl::Function(function) => {
                let tparams: Vec<String> = function
                    .type_params
                    .iter()
                    .map(|tp| tp.name.clone())
                    .collect();
                let mut checker = Checker {
                    module_path,
                    source,
                    scope,
                    view,
                    type_params: &tparams,
                    type_subst: HashMap::new(),
                    locals: HashMap::new(),
                    depth: 0,
                    sink: sink.as_deref_mut(),
                };
                match checker.function(function) {
                    Ok(decl) => checked.push(decl),
                    Err((span, error)) => diagnostics.push(Diagnostic {
                        declaration: function.name.clone(),
                        span,
                        error,
                    }),
                }
            }
            Decl::Method(method) => {
                let mut checker = Checker {
                    module_path,
                    source,
                    scope,
                    view,
                    type_params: &[],
                    type_subst: HashMap::new(),
                    locals: HashMap::new(),
                    depth: 0,
                    sink: sink.as_deref_mut(),
                };
                match checker.method(method) {
                    Ok(decl) => checked.push(decl),
                    Err((span, error)) => diagnostics.push(Diagnostic {
                        declaration: method_declaration_name(method),
                        span,
                        error,
                    }),
                }
            }
        }
    }

    (checked, checked_structs, diagnostics)
}

pub(crate) fn method_declaration_name(method: &Method) -> String {
    format!("{}.{}", format_type(&method.receiver_type), method.name)
}

pub fn format_type(ty: &Type) -> String {
    match ty {
        Type::Unit => "Unit".into(),
        Type::Bool => "Bool".into(),
        Type::Int => "Int".into(),
        Type::Float => "Float".into(),
        Type::String => "String".into(),
        Type::Path => "Path".into(),
        Type::Inline => "Inline".into(),
        Type::Block => "Block".into(),
        Type::Data => "Data".into(),
        Type::List(elem) => format!("List<{}>", format_type(elem)),
        Type::Never => "Never".into(),
        Type::Param(name) => name.clone(),
        Type::Named(segments) => segments.join("."),
        Type::Struct(id) => id.name.to_string(),
        Type::Function(parameters, returns) => {
            let params = parameters
                .iter()
                .map(format_type)
                .collect::<Vec<_>>()
                .join(", ");
            format!("fn({params}) -> {}", format_type(returns))
        }
    }
}

pub fn format_type_error(error: &TypeError) -> String {
    match error {
        TypeError::ConstantCycle(name) => format!("cyclic constant dependency involving `{name}`"),
        TypeError::DuplicateFunction => "duplicate function declaration".into(),
        TypeError::DuplicateStruct => "duplicate struct declaration".into(),
        TypeError::DuplicateMethod => "duplicate method declaration for receiver type".into(),
        TypeError::DuplicateBinding(name) => format!("duplicate binding `{name}`"),
        TypeError::DuplicateParameter(name) => format!("duplicate parameter `{name}`"),
        TypeError::DuplicateTypeParam(name) => format!("duplicate type parameter `{name}`"),
        TypeError::ReservedTypeName(name) => format!("`{name}` is a reserved built-in type name"),
        TypeError::NonPodStructField {
            struct_name,
            field,
            ty,
        } => format!(
            "struct `{struct_name}` field `{field}` has non-POD type `{}`; struct fields must be POD types",
            format_type(ty)
        ),
        TypeError::RecursiveStruct(name) => {
            format!("recursive POD struct `{name}` has infinite size")
        }
        TypeError::CyclicStructDefault { cycle } => {
            format!(
                "cyclic struct field default expression: {}",
                cycle.join(" -> ")
            )
        }
        TypeError::NonPodType(ty) => format!(
            "type `{}` is not a POD type and cannot be converted to `Data`",
            format_type(ty)
        ),
        TypeError::DuplicateStructField(name) => format!("duplicate field `{name}`"),
        TypeError::UnknownStructField { struct_name, field } => {
            format!("struct `{struct_name}` has no field `{field}`")
        }
        TypeError::MissingStructField { struct_name, field } => {
            format!("missing required field `{field}` in `{struct_name}`")
        }
        TypeError::InvalidStructConstruction {
            struct_name,
            expected,
        } => format!("invalid construction of struct `{struct_name}`: expected {expected}"),
        TypeError::InvalidTupleIndex { receiver, index } => format!(
            "cannot access tuple index `.{index}` on type `{}`",
            format_type(receiver)
        ),
        TypeError::NotStructType(ty) => format!(
            "typed attribute query requires a struct type, found `{}`",
            format_type(ty)
        ),
        TypeError::InvalidAnnotationType(ty) => format!(
            "annotation must evaluate to a POD struct or `Data`, found `{}`",
            format_type(ty)
        ),
        TypeError::NonDeclarativeAnnotation => {
            "only literals, declarative constants and pure POD struct/Data constructors are allowed in Markdown annotations".into()
        }
        TypeError::UnknownType(name) => format!("unknown type `{name}`"),
        TypeError::UnknownTypeParam(name) => format!("unknown type parameter `{name}`"),
        TypeError::TypeArity { expected, actual } => {
            format!("expected {expected} type argument(s), found {actual}")
        }
        TypeError::TypeArgsRequired { function, expected } => format!(
            "generic function `{function}` requires {expected} type argument(s) when used as a value"
        ),
        TypeError::CannotInferTypeParam { function, param } => {
            format!("cannot infer type parameter `{param}` for `{function}`")
        }
        TypeError::WhereUnsatisfied { function } => {
            format!("`where` constraint on `{function}` is not satisfied")
        }
        TypeError::DuplicateMatchPattern(ty) => {
            format!("duplicate `match` arm for type `{}`", format_type(ty))
        }
        TypeError::DuplicateWildcardArm => "duplicate wildcard `_` arm in `match`".into(),
        TypeError::MissingWildcardArm => {
            "`match` on type parameter requires a `_` fallback arm".into()
        }
        TypeError::CompileError(msg) => format!("compile_error: {msg}"),
        TypeError::InvalidExternReturn(ty) => format!(
            "bodyless external content declaration must return `Inline` or `Block`, found `{}`",
            format_type(ty)
        ),
        TypeError::InvalidExternParam(ty) => format!(
            "external content declaration parameter cannot have function type `{}`",
            format_type(ty)
        ),
        TypeError::InvalidDefaultSlot(ty) => format!(
            "default content slot must have type `Inline` or `Block`, found `{}`",
            format_type(ty)
        ),
        TypeError::UnexpectedDefaultSlot { function } => format!(
            "function `{function}` does not declare a default content slot `[...]`"
        ),
        TypeError::MissingDefaultSlot { function } => format!(
            "function `{function}` requires a default content slot `[...]`"
        ),
        TypeError::MethodDefaultSlot { method } => format!(
            "method `{method}` does not accept a trailing default content slot `[...]`"
        ),
        TypeError::FunctionValueDefaultSlot => {
            "cannot pass a trailing default content slot `[...]` to a function value".into()
        }
        TypeError::InvalidImportPath(path) => format!("invalid relative import path `{path}`"),
        TypeError::InvalidPath { raw, message } => format!("invalid path `{raw}`: {message}"),
        TypeError::InvalidImportAlias(alias) => {
            format!("cannot derive valid module alias from `{alias}`")
        }
        TypeError::MissingModule(path) => format!("missing imported module `{path}`"),
        TypeError::PackageResolve(msg) => msg.clone(),
        TypeError::ImportCycle(cycle) => format!("import cycle: {}", cycle.join(" -> ")),
        TypeError::UnknownExport { module, name } => {
            format!("module `{module}` does not export `{name}`")
        }
        TypeError::AmbiguousMethod { receiver, method } => format!(
            "ambiguous imported method `{method}` on type `{}`",
            format_type(receiver)
        ),
        TypeError::NamespaceAsValue(name) => {
            format!("module namespace `{name}` cannot be used as a value")
        }
        TypeError::NotNamespace(ty) => format!(
            "cannot access member on non-namespace value of type `{}`",
            format_type(ty)
        ),
        TypeError::UnknownName(name) => format!("unknown name `{name}`"),
        TypeError::UnknownMethod { receiver, method } => {
            format!("no method `{method}` on type `{}`", format_type(receiver))
        }
        TypeError::UnsupportedUnaryOp { op, operand } => {
            format!(
                "operator `{op:?}` cannot be applied to `{}`",
                format_type(operand)
            )
        }
        TypeError::UnsupportedBinaryOp { op, left, right } => format!(
            "operator `{op:?}` cannot be applied to `{}` and `{}`",
            format_type(left),
            format_type(right)
        ),
        TypeError::NotCallable(ty) => format!("type `{}` is not callable", format_type(ty)),
        TypeError::NotIterable(ty) => format!(
            "expected `List<T>` in `for` expression, found `{}`",
            format_type(ty)
        ),
        TypeError::CannotInferEmptyList => {
            "cannot infer element type of empty list literal `()`".into()
        }
        TypeError::Arity { expected, actual } => {
            format!("expected {expected} argument(s), found {actual}")
        }
        TypeError::ArityRange {
            required,
            total,
            actual,
        } => format!("expected {required} to {total} argument(s), found {actual}"),
        TypeError::Mismatch { expected, actual } => format!(
            "type mismatch: expected `{}`, found `{}`",
            format_type(expected),
            format_type(actual)
        ),
    }
}

struct Checker<'a> {
    module_path: &'a str,
    source: Option<&'a str>,
    scope: &'a ModuleScope,
    view: &'a InterfaceView<'a>,
    type_params: &'a [String],
    type_subst: HashMap<String, Type>,
    locals: HashMap<&'a str, (usize, Type, Span)>,
    depth: usize,
    sink: Option<&'a mut SemanticSink>,
}

impl<'a> Checker<'a> {
    fn resolve_ty(&self, ty: &Type) -> Type {
        substitute_map(ty, &self.type_subst)
    }

    fn resolve_surface_ty(&self, ty: &Type) -> Result<Type, String> {
        let resolved = match ty {
            Type::Unit
            | Type::Bool
            | Type::Int
            | Type::Float
            | Type::String
            | Type::Path
            | Type::Inline
            | Type::Block
            | Type::Data
            | Type::Never
            | Type::Struct(_) => ty.clone(),
            Type::List(elem) => Type::List(Box::new(self.resolve_surface_ty(elem)?)),
            Type::Param(name) => {
                if self.type_params.iter().any(|p| p == name) {
                    Type::Param(name.clone())
                } else if let Some(&Binding::Struct(sid)) = self.scope.bindings.get(name) {
                    Type::Struct(self.view.struct_sig(sid).type_id.clone())
                } else {
                    return Err(name.clone());
                }
            }
            Type::Named(segments) => {
                let Some((first, rest)) = segments.split_first() else {
                    return Err(String::new());
                };
                let mut cur_mod = match self.scope.bindings.get(first) {
                    Some(&Binding::Namespace(mid)) => mid,
                    None if first == "notist" => ModuleId::NOTIST,
                    _ => return Err(segments.join(".")),
                };
                for seg in &rest[..rest.len().saturating_sub(1)] {
                    match self.view.module_exports(cur_mod).get(seg) {
                        Some(&Binding::Namespace(next)) => cur_mod = next,
                        _ => return Err(segments.join(".")),
                    }
                }
                let last = rest.last().expect("Named always has >= 2 segments");
                match self.view.module_exports(cur_mod).get(last) {
                    Some(&Binding::Struct(sid)) => {
                        Type::Struct(self.view.struct_sig(sid).type_id.clone())
                    }
                    _ => return Err(segments.join(".")),
                }
            }
            Type::Function(params, ret) => {
                let mut ps = Vec::with_capacity(params.len());
                for p in params {
                    ps.push(self.resolve_surface_ty(p)?);
                }
                Type::Function(ps, Box::new(self.resolve_surface_ty(ret)?))
            }
        };
        Ok(self.resolve_ty(&resolved))
    }

    fn is_recording(&self) -> bool {
        self.sink.is_some()
    }

    fn member_span(&self, after_offset: u32, member: &str, fallback: Span) -> Span {
        self.source
            .and_then(|src| find_member_span(src, after_offset, member))
            .unwrap_or(fallback)
    }

    fn let_name_span(&self, let_start: u32, name: &str, fallback: Span) -> Span {
        self.source
            .and_then(|src| find_let_name_span(src, let_start, name))
            .unwrap_or(fallback)
    }

    fn record_namespace_chain(&mut self, expr: &Expr) {
        if self.sink.is_none() {
            return;
        }
        match &expr.kind {
            ExprKind::Name(name) => {
                if self.locals.contains_key(name.as_str()) {
                    return;
                }
                let binding = match self.scope.bindings.get(name) {
                    Some(&b @ Binding::Namespace(_)) => Some(b),
                    None if name == "notist" => Some(Binding::Namespace(ModuleId::NOTIST)),
                    _ => None,
                };
                if let Some(binding) = binding
                    && let Some(sink) = self.sink.as_deref_mut()
                {
                    sink.binding_refs.push((expr.span, binding));
                }
            }
            ExprKind::Member(base, member) => {
                self.record_namespace_chain(base);
                if let Ok(Some(module_id)) = self.resolve_namespace(base)
                    && let Some(&binding) = self.view.module_exports(module_id).get(member)
                {
                    let span = self.member_span(base.span.end, member, expr.span);
                    if let Some(sink) = self.sink.as_deref_mut() {
                        sink.binding_refs.push((span, binding));
                    }
                }
            }
            _ => {}
        }
    }

    fn record_function_target_chain(&mut self, expr: &Expr, decl_id: DeclId) {
        if self.sink.is_none() {
            return;
        }
        match &expr.kind {
            ExprKind::Name(_) => {
                if let Some(sink) = self.sink.as_deref_mut() {
                    sink.binding_refs.push((expr.span, Binding::Function(decl_id)));
                }
            }
            ExprKind::Member(base, member) => {
                self.record_namespace_chain(base);
                let span = self.member_span(base.span.end, member, expr.span);
                if let Some(sink) = self.sink.as_deref_mut() {
                    sink.binding_refs.push((span, Binding::Function(decl_id)));
                }
            }
            _ => {}
        }
    }

    fn record_struct_target_chain(&mut self, expr: &Expr, struct_id: StructId) {
        if self.sink.is_none() {
            return;
        }
        match &expr.kind {
            ExprKind::Name(_) => {
                if let Some(sink) = self.sink.as_deref_mut() {
                    sink.binding_refs
                        .push((expr.span, Binding::Struct(struct_id)));
                }
            }
            ExprKind::Member(base, member) => {
                self.record_namespace_chain(base);
                let span = self.member_span(base.span.end, member, expr.span);
                if let Some(sink) = self.sink.as_deref_mut() {
                    sink.binding_refs.push((span, Binding::Struct(struct_id)));
                }
            }
            _ => {}
        }
    }

    fn struct_decl(&mut self, s: &'a StructDecl) -> Result<CheckedStruct, (Span, TypeError)> {
        let mut first_err: Option<(Span, TypeError)> = None;
        let mut field_spans = Vec::new();
        let kind = match &s.kind {
            StructKind::Unit => CheckedStructKind::Unit,
            StructKind::Tuple(fields) => {
                let mut defaults = Vec::with_capacity(fields.len());
                for field in fields {
                    field_spans.push(field.span);
                    let field_ty = match self.resolve_surface_ty(&field.ty) {
                        Ok(ty) => ty,
                        Err(unknown) => {
                            let err = (field.span, TypeError::UnknownType(unknown));
                            if !self.is_recording() {
                                return Err(err);
                            }
                            if first_err.is_none() {
                                first_err = Some(err);
                            }
                            Type::Unit
                        }
                    };
                    let def = match &field.default {
                        Some(expr) => match self.expect_expr(expr, &field_ty) {
                            Ok(checked) => Some(checked),
                            Err(err) => {
                                if !self.is_recording() {
                                    return Err(err);
                                }
                                if first_err.is_none() {
                                    first_err = Some(err);
                                }
                                None
                            }
                        },
                        None => None,
                    };
                    defaults.push(def);
                }
                CheckedStructKind::Tuple { defaults }
            }
            StructKind::Named(fields) => {
                let mut out_fields = Vec::with_capacity(fields.len());
                for field in fields {
                    field_spans.push(field.span);
                    let field_ty = match self.resolve_surface_ty(&field.ty) {
                        Ok(ty) => ty,
                        Err(unknown) => {
                            let err = (field.span, TypeError::UnknownType(unknown));
                            if !self.is_recording() {
                                return Err(err);
                            }
                            if first_err.is_none() {
                                first_err = Some(err);
                            }
                            Type::Unit
                        }
                    };
                    let def = match &field.default {
                        Some(expr) => match self.expect_expr(expr, &field_ty) {
                            Ok(checked) => Some(checked),
                            Err(err) => {
                                if !self.is_recording() {
                                    return Err(err);
                                }
                                if first_err.is_none() {
                                    first_err = Some(err);
                                }
                                None
                            }
                        },
                        None => None,
                    };
                    out_fields.push((Arc::from(field.name.as_str()), def));
                }
                CheckedStructKind::Named { fields: out_fields }
            }
        };
        if let Some(err) = first_err {
            return Err(err);
        }
        Ok(CheckedStruct {
            name: s.name.clone(),
            span: s.name_span,
            field_spans,
            kind,
        })
    }

    fn function(&mut self, function: &'a Function) -> Result<CheckedDecl, (Span, TypeError)> {
        let mut defaults = Vec::with_capacity(function.parameters.len());
        let mut resolved_param_tys = Vec::with_capacity(function.parameters.len());
        let mut first_err: Option<(Span, TypeError)> = None;
        for param in &function.parameters {
            let param_ty = match self.resolve_surface_ty(&param.ty) {
                Ok(ty) => ty,
                Err(unknown) => {
                    let err = (param.span, TypeError::UnknownType(unknown));
                    if !self.is_recording() {
                        return Err(err);
                    }
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                    param.ty.clone()
                }
            };
            resolved_param_tys.push(param_ty.clone());
            if self.locals.contains_key(param.name.as_str()) {
                if !self.is_recording() {
                    return Err((param.span, TypeError::DuplicateParameter(param.name.clone())));
                }
                if first_err.is_none() {
                    first_err = Some((param.span, TypeError::DuplicateParameter(param.name.clone())));
                }
                continue;
            }
            // Check the default before binding this parameter, so a default can
            // only refer to parameters declared before it.
            let default = match &param.default {
                Some(expr) => match self.expect_expr(expr, &param_ty) {
                    Ok(checked) => Some(checked),
                    Err(err) => {
                        if !self.is_recording() {
                            return Err(err);
                        }
                        if first_err.is_none() {
                            first_err = Some(err);
                        }
                        None
                    }
                },
                None => None,
            };
            defaults.push(default);
            if let Some(sink) = self.sink.as_deref_mut() {
                sink.local_scopes
                    .push((function.span, param.name.clone(), param_ty.clone()));
                sink.local_defs
                    .push((param.span, param.name.clone(), param_ty.clone(), false));
            }
            self.locals
                .insert(param.name.as_str(), (self.depth, param_ty, param.span));
            self.depth += 1;
        }
        let mut default_slot_default = None;
        let mut default_slot_local = None;
        let mut resolved_slot_ty = None;
        if let Some(slot) = &function.default_slot {
            let slot_ty = match self.resolve_surface_ty(&slot.ty) {
                Ok(ty) => ty,
                Err(unknown) => {
                    let err = (slot.span, TypeError::UnknownType(unknown));
                    if !self.is_recording() {
                        return Err(err);
                    }
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                    slot.ty.clone()
                }
            };
            resolved_slot_ty = Some(slot_ty.clone());
            if self.locals.contains_key(slot.name.as_str()) {
                if !self.is_recording() {
                    return Err((slot.span, TypeError::DuplicateParameter(slot.name.clone())));
                }
                if first_err.is_none() {
                    first_err = Some((slot.span, TypeError::DuplicateParameter(slot.name.clone())));
                }
            } else {
                // Default expression for the slot may reference any regular parameter.
                default_slot_default = match &slot.default {
                    Some(expr) => match self.expect_expr(expr, &slot_ty) {
                        Ok(checked) => Some(checked),
                        Err(err) => {
                            if !self.is_recording() {
                                return Err(err);
                            }
                            if first_err.is_none() {
                                first_err = Some(err);
                            }
                            None
                        }
                    },
                    None => None,
                };
                if let Some(sink) = self.sink.as_deref_mut() {
                    sink.local_scopes
                        .push((function.span, slot.name.clone(), slot_ty.clone()));
                    sink.local_defs
                        .push((slot.span, slot.name.clone(), slot_ty.clone(), false));
                }
                default_slot_local = Some((slot_ty.clone(), self.depth));
                self.locals
                    .insert(slot.name.as_str(), (self.depth, slot_ty, slot.span));
                self.depth += 1;
            }
        }
        let resolved_returns = match self.resolve_surface_ty(&function.returns) {
            Ok(ty) => ty,
            Err(unknown) => {
                let err = (function.name_span, TypeError::UnknownType(unknown));
                if !self.is_recording() {
                    return Err(err);
                }
                if first_err.is_none() {
                    first_err = Some(err);
                }
                function.returns.clone()
            }
        };
        let resolved_where = function.where_clause.as_ref().and_then(|w| {
            self.resolve_where_expr(w).ok()
        });
        let body = match &function.body {
            Some(expr) => match self.expect_expr(expr, &resolved_returns) {
                Ok(checked) => checked,
                Err(err) => return Err(first_err.unwrap_or(err)),
            },
            None => {
                if let Some(err) = first_err {
                    return Err(err);
                }
                if !matches!(resolved_returns, Type::Inline | Type::Block | Type::Param(_)) {
                    return Err((
                        function.name_span,
                        TypeError::InvalidExternReturn(resolved_returns),
                    ));
                }
                let mut props = Vec::with_capacity(function.parameters.len());
                for (slot, (param, param_ty)) in function
                    .parameters
                    .iter()
                    .zip(&resolved_param_tys)
                    .enumerate()
                {
                    if contains_function_type(param_ty) {
                        return Err((
                            param.span,
                            TypeError::InvalidExternParam(param_ty.clone()),
                        ));
                    }
                    props.push((
                        Arc::from(param.name.as_str()),
                        param_ty.clone(),
                        ModuleExpr::Local(slot),
                    ));
                }
                let custom_default_slot = default_slot_local
                    .map(|(ty, local)| (ty, Box::new(ModuleExpr::Local(local))));
                ModuleExpr::CustomNode {
                    return_ty: resolved_returns.clone(),
                    module: Arc::from(self.module_path),
                    name: Arc::from(function.name.as_str()),
                    props,
                    default_slot: custom_default_slot,
                    span: function.name_span,
                }
            }
        };
        if let Some(err) = first_err {
            return Err(err);
        }
        Ok(CheckedDecl {
            constant: false,
            name: function.name.clone(),
            type_params: self.type_params.to_vec(),
            params: resolved_param_tys,
            default_slot: resolved_slot_ty,
            returns: resolved_returns,
            where_clause: resolved_where,
            required: required_param_count(&function.parameters),
            defaults,
            default_slot_default,
            body,
        })
    }

    fn resolve_where_expr(&self, expr: &WhereExpr) -> Result<WhereExpr, String> {
        let kind = match &expr.kind {
            WhereExprKind::Bool(b) => WhereExprKind::Bool(*b),
            WhereExprKind::TypeEq(a, b) => {
                WhereExprKind::TypeEq(self.resolve_surface_ty(a)?, self.resolve_surface_ty(b)?)
            }
            WhereExprKind::TypeNe(a, b) => {
                WhereExprKind::TypeNe(self.resolve_surface_ty(a)?, self.resolve_surface_ty(b)?)
            }
            WhereExprKind::Not(inner) => {
                WhereExprKind::Not(Box::new(self.resolve_where_expr(inner)?))
            }
            WhereExprKind::And(a, b) => WhereExprKind::And(
                Box::new(self.resolve_where_expr(a)?),
                Box::new(self.resolve_where_expr(b)?),
            ),
            WhereExprKind::Or(a, b) => WhereExprKind::Or(
                Box::new(self.resolve_where_expr(a)?),
                Box::new(self.resolve_where_expr(b)?),
            ),
        };
        Ok(WhereExpr::new(kind, expr.span))
    }

    fn method(&mut self, method: &'a Method) -> Result<CheckedDecl, (Span, TypeError)> {
        let mut first_err: Option<(Span, TypeError)> = None;
        let receiver_ty = match self.resolve_surface_ty(&method.receiver_type) {
            Ok(ty) => ty,
            Err(unknown) => {
                let err = (method.name_span, TypeError::UnknownType(unknown));
                if !self.is_recording() {
                    return Err(err);
                }
                first_err = Some(err);
                method.receiver_type.clone()
            }
        };
        if let Some(sink) = self.sink.as_deref_mut() {
            sink.local_scopes.push((
                method.span,
                method.receiver_name.clone(),
                receiver_ty.clone(),
            ));
            sink.local_defs.push((
                method.receiver_span,
                method.receiver_name.clone(),
                receiver_ty.clone(),
                false,
            ));
        }
        self.locals.insert(
            method.receiver_name.as_str(),
            (self.depth, receiver_ty.clone(), method.receiver_span),
        );
        self.depth += 1;
        let mut defaults = Vec::with_capacity(1 + method.parameters.len());
        defaults.push(None);
        let mut resolved_param_tys = Vec::with_capacity(method.parameters.len());
        for param in &method.parameters {
            let param_ty = match self.resolve_surface_ty(&param.ty) {
                Ok(ty) => ty,
                Err(unknown) => {
                    let err = (param.span, TypeError::UnknownType(unknown));
                    if !self.is_recording() {
                        return Err(err);
                    }
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                    param.ty.clone()
                }
            };
            resolved_param_tys.push(param_ty.clone());
            if self.locals.contains_key(param.name.as_str()) {
                if !self.is_recording() {
                    return Err((param.span, TypeError::DuplicateParameter(param.name.clone())));
                }
                if first_err.is_none() {
                    first_err = Some((param.span, TypeError::DuplicateParameter(param.name.clone())));
                }
                continue;
            }
            let default = match &param.default {
                Some(expr) => match self.expect_expr(expr, &param_ty) {
                    Ok(checked) => Some(checked),
                    Err(err) => {
                        if !self.is_recording() {
                            return Err(err);
                        }
                        if first_err.is_none() {
                            first_err = Some(err);
                        }
                        None
                    }
                },
                None => None,
            };
            defaults.push(default);
            if let Some(sink) = self.sink.as_deref_mut() {
                sink.local_scopes
                    .push((method.span, param.name.clone(), param_ty.clone()));
                sink.local_defs
                    .push((param.span, param.name.clone(), param_ty.clone(), false));
            }
            self.locals
                .insert(param.name.as_str(), (self.depth, param_ty, param.span));
            self.depth += 1;
        }
        let resolved_returns = match self.resolve_surface_ty(&method.returns) {
            Ok(ty) => ty,
            Err(unknown) => {
                let err = (method.name_span, TypeError::UnknownType(unknown));
                if !self.is_recording() {
                    return Err(err);
                }
                if first_err.is_none() {
                    first_err = Some(err);
                }
                method.returns.clone()
            }
        };
        let body = match self.expect_expr(&method.body, &resolved_returns) {
            Ok(checked) => checked,
            Err(err) => return Err(first_err.unwrap_or(err)),
        };
        if let Some(err) = first_err {
            return Err(err);
        }
        let mut full_params = Vec::with_capacity(1 + resolved_param_tys.len());
        full_params.push(receiver_ty);
        full_params.extend(resolved_param_tys);
        Ok(CheckedDecl {
            constant: false,
            name: method_declaration_name(method),
            type_params: Vec::new(),
            params: full_params,
            default_slot: None,
            returns: resolved_returns,
            where_clause: None,
            required: 1 + required_param_count(&method.parameters),
            defaults,
            default_slot_default: None,
            body,
        })
    }

    /// Resolve an expression as a module namespace chain (e.g. `math` or `a.b`),
    /// returning `Ok(None)` when the expression refers to a runtime value or is
    /// shadowed by a local binding.
    fn resolve_namespace(&self, expr: &Expr) -> Result<Option<ModuleId>, (Span, TypeError)> {
        match &expr.kind {
            ExprKind::Name(name) => {
                if self.locals.contains_key(name.as_str()) {
                    return Ok(None);
                }
                match self.scope.bindings.get(name) {
                    Some(Binding::Namespace(module_id)) => Ok(Some(*module_id)),
                    Some(Binding::Constant(_) | Binding::Function(_) | Binding::Struct(_)) => {
                        Ok(None)
                    }
                    None if name == "notist" => Ok(Some(ModuleId::NOTIST)),
                    None => Ok(None),
                }
            }
            ExprKind::Member(base, member) => {
                let Some(module_id) = self.resolve_namespace(base)? else {
                    return Ok(None);
                };
                match self.view.module_exports(module_id).get(member) {
                    Some(Binding::Namespace(next)) => Ok(Some(*next)),
                    Some(Binding::Constant(_) | Binding::Function(_) | Binding::Struct(_)) => {
                        Ok(None)
                    }
                    None => Err((
                        expr.span,
                        TypeError::UnknownExport {
                            module: self.view.module_path(module_id).to_owned(),
                            name: member.clone(),
                        },
                    )),
                }
            }
            _ => Ok(None),
        }
    }

    /// Resolve a direct struct target (`Name` or namespace `Member`), returning
    /// `Ok(None)` if shadowed by a local or not a static struct target.
    fn resolve_struct_target(&self, expr: &Expr) -> Result<Option<StructId>, (Span, TypeError)> {
        match &expr.kind {
            ExprKind::Name(name) => {
                if self.locals.contains_key(name.as_str()) {
                    return Ok(None);
                }
                match self.scope.bindings.get(name) {
                    Some(Binding::Struct(id)) => Ok(Some(*id)),
                    _ => Ok(None),
                }
            }
            ExprKind::Member(base, member) => {
                let Some(module_id) = self.resolve_namespace(base)? else {
                    return Ok(None);
                };
                match self.view.module_exports(module_id).get(member) {
                    Some(Binding::Struct(id)) => Ok(Some(*id)),
                    _ => Ok(None),
                }
            }
            _ => Ok(None),
        }
    }

    /// Resolve a direct function target (`Name` or namespace `Member`), returning
    /// `Ok(None)` if shadowed by a local or not a static function target.
    fn resolve_function_target(&self, expr: &Expr) -> Result<Option<DeclId>, (Span, TypeError)> {
        match &expr.kind {
            ExprKind::Name(name) => {
                if self.locals.contains_key(name.as_str()) {
                    return Ok(None);
                }
                match self.scope.bindings.get(name) {
                    Some(Binding::Function(id)) => Ok(Some(*id)),
                    Some(Binding::Struct(_) | Binding::Constant(_)) => Ok(None),
                    Some(Binding::Namespace(_)) => {
                        Err((expr.span, TypeError::NamespaceAsValue(name.clone())))
                    }
                    None if name == "notist" => {
                        Err((expr.span, TypeError::NamespaceAsValue(name.clone())))
                    }
                    None => match notist_builtins().exports.get(name) {
                        Some(&Binding::Function(id)) => Ok(Some(id)),
                        _ => Ok(None),
                    },
                }
            }
            ExprKind::Member(base, member) => {
                let Some(module_id) = self.resolve_namespace(base)? else {
                    return Ok(None);
                };
                match self.view.module_exports(module_id).get(member) {
                    Some(Binding::Function(id)) => Ok(Some(*id)),
                    Some(Binding::Struct(_) | Binding::Constant(_)) => Ok(None),
                    Some(Binding::Namespace(_)) => {
                        Err((expr.span, TypeError::NamespaceAsValue(member.clone())))
                    }
                    None => Err((
                        expr.span,
                        TypeError::UnknownExport {
                            module: self.view.module_path(module_id).to_owned(),
                            name: member.clone(),
                        },
                    )),
                }
            }
            _ => Ok(None),
        }
    }

    fn resolve_type_args(
        &self,
        sig: &FunctionSig,
        raw_type_args: &[Type],
        span: Span,
    ) -> Result<Vec<Type>, (Span, TypeError)> {
        if raw_type_args.len() > sig.type_params.len() {
            return Err((
                span,
                TypeError::TypeArity {
                    expected: sig.type_params.len(),
                    actual: raw_type_args.len(),
                },
            ));
        }
        let mut type_args = Vec::with_capacity(sig.type_params.len());
        for ty in raw_type_args {
            match self.resolve_surface_ty(ty) {
                Ok(resolved) => type_args.push(resolved),
                Err(unknown) => return Err((span, TypeError::UnknownType(unknown))),
            }
        }
        for idx in raw_type_args.len()..sig.type_params.len() {
            if let Some(default_ty) = &sig.type_param_defaults[idx] {
                let resolved_default =
                    substitute_type(default_ty, &sig.type_params[..idx], &type_args[..idx]);
                type_args.push(resolved_default);
            } else {
                let min_expected = sig
                    .type_param_defaults
                    .iter()
                    .rposition(Option::is_none)
                    .map_or(0, |i| i + 1);
                return Err((
                    span,
                    TypeError::TypeArity {
                        expected: min_expected,
                        actual: raw_type_args.len(),
                    },
                ));
            }
        }
        if let Some(where_expr) = &sig.where_clause
            && eval_where(where_expr, &sig.type_params, &type_args) == Some(false)
        {
            return Err((
                span,
                TypeError::WhereUnsatisfied {
                    function: sig.name.clone(),
                },
            ));
        }
        Ok(type_args)
    }

    fn instantiate_function(
        &self,
        decl_id: DeclId,
        raw_type_args: &[Type],
        span: Span,
    ) -> Result<(ModuleExpr, Type), (Span, TypeError)> {
        let sig = self.view.signature(decl_id);
        let type_args = self.resolve_type_args(sig, raw_type_args, span)?;
        let concrete_params = sig
            .value_param_types()
            .iter()
            .map(|p| substitute_type(p, &sig.type_params, &type_args))
            .collect();
        let concrete_ret = substitute_type(&sig.returns, &sig.type_params, &type_args);
        Ok((
            ModuleExpr::Function(
                InstanceKey {
                    decl: decl_id,
                    type_args,
                },
                span,
            ),
            Type::Function(concrete_params, Box::new(concrete_ret)),
        ))
    }

    fn visit_args_for_sink(&mut self, arguments: &'a [Expr]) {
        if self.is_recording() {
            for arg in arguments {
                let _ = self.expression(arg, None);
            }
        }
    }

    fn visit_slot_for_sink(&mut self, slot: Option<&'a Expr>) {
        if self.is_recording()
            && let Some(slot_expr) = slot
        {
            let _ = self.expression(slot_expr, None);
        }
    }

    fn split_call_args_and_slot(
        &mut self,
        sig: &FunctionSig,
        arguments: &'a [Expr],
        slot: Option<&'a Expr>,
        call_span: Span,
    ) -> Result<(&'a [Expr], Option<&'a Expr>), (Span, TypeError)> {
        match slot {
            Some(slot_expr) => {
                if sig.default_slot.is_none() {
                    self.visit_args_for_sink(arguments);
                    self.visit_slot_for_sink(Some(slot_expr));
                    return Err((
                        slot_expr.span,
                        TypeError::UnexpectedDefaultSlot {
                            function: sig.name.clone(),
                        },
                    ));
                }
                if arguments.len() < sig.required || arguments.len() > sig.parameters.len() {
                    self.visit_args_for_sink(arguments);
                    self.visit_slot_for_sink(Some(slot_expr));
                    return Err(arity_mismatch(
                        sig.required,
                        sig.parameters.len(),
                        arguments.len(),
                        call_span,
                    ));
                }
                Ok((arguments, Some(slot_expr)))
            }
            None => {
                if sig.default_slot.is_some() && arguments.len() == sig.parameters.len() + 1 {
                    let n = sig.parameters.len();
                    Ok((&arguments[..n], Some(&arguments[n])))
                } else if arguments.len() < sig.required || arguments.len() > sig.parameters.len() {
                    self.visit_args_for_sink(arguments);
                    let max_positional =
                        sig.parameters.len() + usize::from(sig.default_slot.is_some());
                    let min_positional = if sig.default_slot_required
                        && sig.required == sig.parameters.len()
                    {
                        sig.parameters.len() + 1
                    } else {
                        sig.required
                    };
                    Err(arity_mismatch(
                        min_positional,
                        max_positional,
                        arguments.len(),
                        call_span,
                    ))
                } else if sig.default_slot_required {
                    self.visit_args_for_sink(arguments);
                    Err((
                        call_span,
                        TypeError::MissingDefaultSlot {
                            function: sig.name.clone(),
                        },
                    ))
                } else {
                    Ok((arguments, None))
                }
            }
        }
    }

    fn call_instantiated_function(
        &mut self,
        decl_id: DeclId,
        raw_type_args: &[Type],
        arguments: &'a [Expr],
        slot: Option<&'a Expr>,
        call_span: Span,
    ) -> Result<(ModuleExpr, Type), (Span, TypeError)> {
        let sig = self.view.signature(decl_id).clone();
        let type_args = match self.resolve_type_args(&sig, raw_type_args, call_span) {
            Ok(args) => args,
            Err(err) => {
                self.visit_args_for_sink(arguments);
                self.visit_slot_for_sink(slot);
                return Err(err);
            }
        };
        let (reg_args, slot_arg) =
            self.split_call_args_and_slot(&sig, arguments, slot, call_span)?;
        let mut checked_args = Vec::with_capacity(reg_args.len());
        let mut first_err: Option<(Span, TypeError)> = None;
        for (arg, param) in reg_args.iter().zip(&sig.parameters) {
            let expected = substitute_type(param, &sig.type_params, &type_args);
            match self.expect_expr(arg, &expected) {
                Ok(checked) => checked_args.push(checked),
                Err(err) => {
                    if !self.is_recording() {
                        return Err(err);
                    }
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
        let checked_slot = match (slot_arg, &sig.default_slot) {
            (Some(s_expr), Some(slot_ty)) => {
                let expected = substitute_type(slot_ty, &sig.type_params, &type_args);
                match self.expect_expr(s_expr, &expected) {
                    Ok(checked) => Some(Box::new(checked)),
                    Err(err) => {
                        if !self.is_recording() {
                            return Err(err);
                        }
                        if first_err.is_none() {
                            first_err = Some(err);
                        }
                        None
                    }
                }
            }
            _ => None,
        };
        if let Some(err) = first_err {
            return Err(err);
        }
        if decl_id == DeclId::NOTIST_DATA
            && let Some(arg_ty) = type_args.first()
            && !contains_param(arg_ty)
            && !is_pod_type(arg_ty)
        {
            return Err((call_span, TypeError::NonPodType(arg_ty.clone())));
        }
        let returns = substitute_type(&sig.returns, &sig.type_params, &type_args);
        Ok((
            ModuleExpr::Call(
                Box::new(ModuleExpr::Function(
                    InstanceKey {
                        decl: decl_id,
                        type_args,
                    },
                    call_span,
                )),
                checked_args,
                checked_slot,
                call_span,
            ),
            returns,
        ))
    }

    fn call_plain_function(
        &mut self,
        decl_id: DeclId,
        arguments: &'a [Expr],
        slot: Option<&'a Expr>,
        call_span: Span,
    ) -> Result<(ModuleExpr, Type), (Span, TypeError)> {
        let sig = self.view.signature(decl_id).clone();
        let (reg_args, slot_arg) =
            self.split_call_args_and_slot(&sig, arguments, slot, call_span)?;
        if let Some(where_expr) = &sig.where_clause
            && eval_where(where_expr, &[], &[]) == Some(false)
        {
            self.visit_args_for_sink(reg_args);
            self.visit_slot_for_sink(slot_arg);
            return Err((
                call_span,
                TypeError::WhereUnsatisfied {
                    function: sig.name,
                },
            ));
        }
        let mut checked_args = Vec::with_capacity(reg_args.len());
        let mut first_err: Option<(Span, TypeError)> = None;
        for (arg, ty) in reg_args.iter().zip(&sig.parameters) {
            match self.expect_expr(arg, ty) {
                Ok(checked) => checked_args.push(checked),
                Err(err) => {
                    if !self.is_recording() {
                        return Err(err);
                    }
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
        let checked_slot = match (slot_arg, &sig.default_slot) {
            (Some(s_expr), Some(slot_ty)) => match self.expect_expr(s_expr, slot_ty) {
                Ok(checked) => Some(Box::new(checked)),
                Err(err) => {
                    if !self.is_recording() {
                        return Err(err);
                    }
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                    None
                }
            },
            _ => None,
        };
        if let Some(err) = first_err {
            return Err(err);
        }
        Ok((
            ModuleExpr::Call(
                Box::new(ModuleExpr::Function(
                    InstanceKey {
                        decl: decl_id,
                        type_args: Vec::new(),
                    },
                    call_span,
                )),
                checked_args,
                checked_slot,
                call_span,
            ),
            sig.returns,
        ))
    }

    fn call_generic_function(
        &mut self,
        decl_id: DeclId,
        arguments: &'a [Expr],
        slot: Option<&'a Expr>,
        call_span: Span,
    ) -> Result<(ModuleExpr, Type), (Span, TypeError)> {
        let sig = self.view.signature(decl_id).clone();
        let (reg_args, slot_arg) =
            self.split_call_args_and_slot(&sig, arguments, slot, call_span)?;

        let mut checked_args = Vec::with_capacity(reg_args.len());
        let mut arg_types = Vec::with_capacity(reg_args.len());
        let mut first_err: Option<(Span, TypeError)> = None;
        for arg in reg_args {
            match self.expression(arg, None) {
                Ok((checked, ty)) => {
                    checked_args.push(checked);
                    arg_types.push(ty);
                }
                Err(err) => {
                    if !self.is_recording() {
                        return Err(err);
                    }
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
        let mut checked_slot = None;
        let mut slot_ty_actual = None;
        if let Some(s_expr) = slot_arg {
            match self.expression(s_expr, None) {
                Ok((checked, ty)) => {
                    checked_slot = Some(Box::new(checked));
                    slot_ty_actual = Some(ty);
                }
                Err(err) => {
                    if !self.is_recording() {
                        return Err(err);
                    }
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
        if let Some(err) = first_err {
            return Err(err);
        }

        let mut inferred: Vec<Option<Type>> = vec![None; sig.type_params.len()];
        for (pat, act) in sig.parameters.iter().zip(&arg_types) {
            unify_type(pat, act, &sig.type_params, &mut inferred);
        }
        if let (Some(slot_pat), Some(slot_act)) = (&sig.default_slot, &slot_ty_actual) {
            unify_type(slot_pat, slot_act, &sig.type_params, &mut inferred);
        }

        let mut type_args = Vec::with_capacity(sig.type_params.len());
        for (idx, maybe) in inferred.into_iter().enumerate() {
            match maybe {
                Some(ty) => type_args.push(ty),
                None => {
                    if let Some(default_ty) = &sig.type_param_defaults[idx] {
                        let resolved_default = substitute_type(
                            default_ty,
                            &sig.type_params[..idx],
                            &type_args[..idx],
                        );
                        type_args.push(resolved_default);
                    } else {
                        return Err((
                            call_span,
                            TypeError::CannotInferTypeParam {
                                function: sig.name,
                                param: sig.type_params[idx].clone(),
                            },
                        ));
                    }
                }
            }
        }

        for ((arg, actual_ty), param_pat) in reg_args
            .iter()
            .zip(arg_types)
            .zip(&sig.parameters)
        {
            let expected_ty = substitute_type(param_pat, &sig.type_params, &type_args);
            expect(&expected_ty, actual_ty, arg.span)?;
        }
        if let (Some(s_expr), Some(slot_act), Some(slot_pat)) =
            (slot_arg, slot_ty_actual, &sig.default_slot)
        {
            let expected_ty = substitute_type(slot_pat, &sig.type_params, &type_args);
            expect(&expected_ty, slot_act, s_expr.span)?;
        }

        if let Some(where_expr) = &sig.where_clause
            && eval_where(where_expr, &sig.type_params, &type_args) == Some(false)
        {
            return Err((
                call_span,
                TypeError::WhereUnsatisfied {
                    function: sig.name,
                },
            ));
        }

        if decl_id == DeclId::NOTIST_DATA
            && let Some(arg_ty) = type_args.first()
            && !contains_param(arg_ty)
            && !is_pod_type(arg_ty)
        {
            return Err((call_span, TypeError::NonPodType(arg_ty.clone())));
        }
        let returns = substitute_type(&sig.returns, &sig.type_params, &type_args);
        Ok((
            ModuleExpr::Call(
                Box::new(ModuleExpr::Function(
                    InstanceKey {
                        decl: decl_id,
                        type_args,
                    },
                    call_span,
                )),
                checked_args,
                checked_slot,
                call_span,
            ),
            returns,
        ))
    }

    #[inline(never)]
    fn check_tuple_struct_call(
        &mut self,
        struct_id: StructId,
        arguments: &'a [Expr],
        slot: Option<&'a Expr>,
        call_span: Span,
    ) -> Result<(ModuleExpr, Type), (Span, TypeError)> {
        let sig = self.view.struct_sig(struct_id).clone();
        if let Some(slot_expr) = slot {
            self.visit_args_for_sink(arguments);
            self.visit_slot_for_sink(Some(slot_expr));
            return Err((
                slot_expr.span,
                TypeError::UnexpectedDefaultSlot {
                    function: sig.type_id.name.to_string(),
                },
            ));
        }
        match sig.kind {
            StructSigKind::Unit => {
                self.visit_args_for_sink(arguments);
                Err((
                    call_span,
                    TypeError::InvalidStructConstruction {
                        struct_name: sig.type_id.name.to_string(),
                        expected: "unit struct name without `()`",
                    },
                ))
            }
            StructSigKind::Named { .. } => {
                self.visit_args_for_sink(arguments);
                Err((
                    call_span,
                    TypeError::InvalidStructConstruction {
                        struct_name: sig.type_id.name.to_string(),
                        expected: "struct literal `{ ... }`",
                    },
                ))
            }
            StructSigKind::Tuple { fields, required } => {
                if arguments.len() < required || arguments.len() > fields.len() {
                    self.visit_args_for_sink(arguments);
                    return Err(arity_mismatch(required, fields.len(), arguments.len(), call_span));
                }
                let mut checked_args = Vec::with_capacity(arguments.len());
                let mut first_err: Option<(Span, TypeError)> = None;
                for (arg, ty) in arguments.iter().zip(&fields) {
                    match self.expect_expr(arg, ty) {
                        Ok(c) => checked_args.push(c),
                        Err(err) => {
                            if !self.is_recording() {
                                return Err(err);
                            }
                            if first_err.is_none() {
                                first_err = Some(err);
                            }
                        }
                    }
                }
                if let Some(err) = first_err {
                    return Err(err);
                }
                let ty = Type::Struct(sig.type_id.clone());
                Ok((
                    ModuleExpr::StructTuple {
                        struct_id,
                        type_id: sig.type_id,
                        args: checked_args,
                        span: call_span,
                    },
                    ty,
                ))
            }
        }
    }

    #[inline(never)]
    fn check_struct_literal(
        &mut self,
        target: &'a Expr,
        fields: &'a [StructLiteralField],
        span: Span,
    ) -> Result<(ModuleExpr, Type), (Span, TypeError)> {
        // Anonymous `Data { k: v, ... }` dict literal (and `@{ k: v }` sugar).
        if let ExprKind::Name(name) = &target.kind
            && name == "Data"
            && !self.locals.contains_key("Data")
        {
            let mut seen = HashSet::new();
            let mut checked_entries = Vec::with_capacity(fields.len());
            let mut first_err: Option<(Span, TypeError)> = None;
            for field in fields {
                if !seen.insert(field.name.as_str()) {
                    let err = (
                        field.name_span,
                        TypeError::DuplicateStructField(field.name.clone()),
                    );
                    if !self.is_recording() {
                        return Err(err);
                    }
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
                match self.expression(&field.value, None) {
                    Ok((checked_val, val_ty)) => {
                        if !contains_param(&val_ty) && !is_pod_type(&val_ty) {
                            let err = (field.value.span, TypeError::NonPodType(val_ty));
                            if !self.is_recording() {
                                return Err(err);
                            }
                            if first_err.is_none() {
                                first_err = Some(err);
                            }
                        } else {
                            // Always lower through `ToData` with original type & span so
                            // generic instantiations re-check POD validity at specialization.
                            let wrapped = ModuleExpr::ToData(
                                Box::new(checked_val),
                                val_ty,
                                field.value.span,
                            );
                            checked_entries.push((Arc::from(field.name.as_str()), wrapped));
                        }
                    }
                    Err(err) => {
                        if !self.is_recording() {
                            return Err(err);
                        }
                        if first_err.is_none() {
                            first_err = Some(err);
                        }
                    }
                }
            }
            if let Some(err) = first_err {
                return Err(err);
            }
            return Ok((ModuleExpr::DataDict(checked_entries), Type::Data));
        }

        let Some(struct_id) = self.resolve_struct_target(target)? else {
            self.record_namespace_chain(target);
            for field in fields {
                if self.is_recording() {
                    let _ = self.expression(&field.value, None);
                }
            }
            let name = match &target.kind {
                ExprKind::Name(n) => n.clone(),
                ExprKind::Member(_, m) => m.clone(),
                _ => "<expr>".to_owned(),
            };
            return Err((target.span, TypeError::UnknownType(name)));
        };
        self.record_struct_target_chain(target, struct_id);
        let sig = self.view.struct_sig(struct_id).clone();
        let StructSigKind::Named {
            fields: decl_fields,
        } = sig.kind
        else {
            for field in fields {
                if self.is_recording() {
                    let _ = self.expression(&field.value, None);
                }
            }
            let expected = match sig.kind {
                StructSigKind::Unit => "unit struct name without `{}`",
                StructSigKind::Tuple { .. } => "tuple constructor `(...)`",
                StructSigKind::Named { .. } => unreachable!(),
            };
            return Err((
                span,
                TypeError::InvalidStructConstruction {
                    struct_name: sig.type_id.name.to_string(),
                    expected,
                },
            ));
        };

        let mut supplied = vec![false; decl_fields.len()];
        let mut checked_fields = Vec::with_capacity(fields.len());
        let mut first_err: Option<(Span, TypeError)> = None;
        for field in fields {
            let Some((idx, (_, expected_ty, _))) = decl_fields
                .iter()
                .enumerate()
                .find(|(_, (name, _, _))| name == &field.name)
            else {
                if self.is_recording() {
                    let _ = self.expression(&field.value, None);
                }
                let err = (
                    field.name_span,
                    TypeError::UnknownStructField {
                        struct_name: sig.type_id.name.to_string(),
                        field: field.name.clone(),
                    },
                );
                if !self.is_recording() {
                    return Err(err);
                }
                if first_err.is_none() {
                    first_err = Some(err);
                }
                continue;
            };
            if supplied[idx] {
                let err = (
                    field.name_span,
                    TypeError::DuplicateStructField(field.name.clone()),
                );
                if !self.is_recording() {
                    return Err(err);
                }
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
            supplied[idx] = true;
            match self.expect_expr(&field.value, expected_ty) {
                Ok(checked_val) => checked_fields.push((idx, checked_val)),
                Err(err) => {
                    if !self.is_recording() {
                        return Err(err);
                    }
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
        for (idx, (field_name, _, has_default)) in decl_fields.iter().enumerate() {
            if !supplied[idx] && !has_default {
                let err = (
                    span,
                    TypeError::MissingStructField {
                        struct_name: sig.type_id.name.to_string(),
                        field: field_name.clone(),
                    },
                );
                if !self.is_recording() {
                    return Err(err);
                }
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
        if let Some(err) = first_err {
            return Err(err);
        }
        let ty = Type::Struct(sig.type_id.clone());
        Ok((
            ModuleExpr::StructNamed {
                struct_id,
                type_id: sig.type_id,
                fields: checked_fields,
                span,
            },
            ty,
        ))
    }

    fn constant_initializer(
        &mut self,
        c: &'a crate::ast::Constant,
    ) -> Result<(ModuleExpr, Type), (Span, TypeError)> {
        if let Some(ty) = &c.ty {
            let ty = self
                .resolve_surface_ty(ty)
                .map_err(|name| (c.name_span, TypeError::UnknownType(name)))?;
            Ok((self.expect_expr(&c.value, &ty)?, ty))
        } else {
            self.expression(&c.value, None)
        }
    }

    fn constant_value(
        &self,
        id: DeclId,
        span: Span,
    ) -> Result<(ModuleExpr, Type), (Span, TypeError)> {
        let sig = self.view.signature(id);
        let Some(info) = sig.constant.as_ref().and_then(|info| info.get()) else {
            return Err((span, TypeError::ConstantCycle(sig.name.clone())));
        };
        let thunk = ModuleExpr::Function(
            InstanceKey {
                decl: id,
                type_args: vec![],
            },
            span,
        );
        Ok((
            ModuleExpr::Call(Box::new(thunk), vec![], None, span),
            info.ty.clone(),
        ))
    }

    fn check_declarative_binding(
        &self,
        binding: Option<&Binding>,
        span: Span,
    ) -> Result<(), (Span, TypeError)> {
        if let Some(Binding::Constant(id)) = binding
            && !self
                .view
                .signature(*id)
                .constant
                .as_ref()
                .and_then(|info| info.get())
                .is_some_and(|info| info.declarative)
        {
            return Err((span, TypeError::NonDeclarativeAnnotation));
        }
        // The normal expression checker diagnoses missing names and non-POD values.
        Ok(())
    }

    fn check_declarative_calls(&self, expr: &Expr, preset: bool) -> Result<(), (Span, TypeError)> {
        let resource = |id: DeclId| {
            preset && matches!(id, DeclId::NOTIST_READ_TEXT | DeclId::NOTIST_READ_JSON)
        };
        match &expr.kind {
            ExprKind::Name(name) => {
                self.check_declarative_binding(self.scope.bindings.get(name), expr.span)
            }
            ExprKind::Member(base, member) => {
                if let Some(id) = self.resolve_namespace(base)? {
                    self.check_declarative_binding(
                        self.view.module_exports(id).get(member),
                        expr.span,
                    )
                } else {
                    self.check_declarative_calls(base, preset)
                }
            }
            ExprKind::Call(callee, args, None) => {
                if self.resolve_struct_target(callee)?.is_none()
                    && !self.resolve_function_target(callee)?.is_some_and(resource)
                {
                    return Err((expr.span, TypeError::NonDeclarativeAnnotation));
                }
                for arg in args {
                    self.check_declarative_calls(arg, preset)?;
                }
                Ok(())
            }
            ExprKind::MethodCall(receiver, method_name, args, None) => {
                let binding = self
                    .resolve_namespace(receiver)?
                    .and_then(|id| self.view.module_exports(id).get(method_name));
                match binding {
                    Some(Binding::Struct(_)) => {}
                    Some(Binding::Function(id)) if resource(*id) => {}
                    _ => return Err((expr.span, TypeError::NonDeclarativeAnnotation)),
                }
                for arg in args {
                    self.check_declarative_calls(arg, preset)?;
                }
                Ok(())
            }
            ExprKind::StructLiteral { fields, .. } => {
                for field in fields {
                    self.check_declarative_calls(&field.value, preset)?;
                }
                Ok(())
            }
            ExprKind::ListLiteral(items) => {
                for item in items {
                    self.check_declarative_calls(item, preset)?;
                }
                Ok(())
            }
            ExprKind::Bool(_)
            | ExprKind::Unit
            | ExprKind::EmptyParen
            | ExprKind::Path(_)
            | ExprKind::String(_)
            | ExprKind::Float(_)
            | ExprKind::Int(_) => Ok(()),
            ExprKind::Unary(UnaryOp::Neg, operand) => self.check_declarative_calls(operand, preset),
            _ => Err((expr.span, TypeError::NonDeclarativeAnnotation)),
        }
    }

    fn check_attr_exprs(
        &mut self,
        attrs: &'a [AttrExpr],
    ) -> Result<Vec<ModuleExpr>, (Span, TypeError)> {
        let mut out = Vec::with_capacity(attrs.len());
        let mut first_err: Option<(Span, TypeError)> = None;
        for attr in attrs {
            if attr.declarative
                && let Err(err) = self.check_declarative_calls(&attr.expr, false)
            {
                if !self.is_recording() {
                    return Err(err);
                }
                if first_err.is_none() {
                    first_err = Some(err);
                }
                continue;
            }
            match self.expression(&attr.expr, None) {
                Ok((checked, ty)) => match ty {
                    Type::Data | Type::Struct(_) => out.push(checked),
                    other => {
                        let err = (attr.span, TypeError::InvalidAnnotationType(other));
                        if !self.is_recording() {
                            return Err(err);
                        }
                        if first_err.is_none() {
                            first_err = Some(err);
                        }
                    }
                },
                Err(err) => {
                    if !self.is_recording() {
                        return Err(err);
                    }
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
        if let Some(err) = first_err {
            return Err(err);
        }
        Ok(out)
    }

    #[inline(never)]
    fn check_typed_attr_method(
        &mut self,
        receiver: &'a Expr,
        method_name: &str,
        raw_type_args: &[Type],
        arguments: &'a [Expr],
        slot: Option<&'a Expr>,
        call_span: Span,
    ) -> Result<(ModuleExpr, Type), (Span, TypeError)> {
        if let Some(slot_expr) = slot {
            self.visit_args_for_sink(arguments);
            self.visit_slot_for_sink(Some(slot_expr));
            return Err((
                slot_expr.span,
                TypeError::MethodDefaultSlot {
                    method: method_name.to_owned(),
                },
            ));
        }
        let (recv_expr, recv_ty) = match self.expression(receiver, None) {
            Ok(res) => res,
            Err(err) => {
                self.visit_args_for_sink(arguments);
                return Err(err);
            }
        };
        let is_block = match recv_ty {
            Type::Block => true,
            Type::Inline => false,
            other => {
                self.visit_args_for_sink(arguments);
                return Err((
                    call_span,
                    TypeError::UnknownMethod {
                        receiver: other,
                        method: method_name.to_owned(),
                    },
                ));
            }
        };
        if raw_type_args.len() != 1 {
            self.visit_args_for_sink(arguments);
            return Err((
                call_span,
                TypeError::TypeArity {
                    expected: 1,
                    actual: raw_type_args.len(),
                },
            ));
        }
        let attr_ty = match self.resolve_surface_ty(&raw_type_args[0]) {
            Ok(ty) => ty,
            Err(unknown) => {
                self.visit_args_for_sink(arguments);
                return Err((call_span, TypeError::UnknownType(unknown)));
            }
        };
        if !matches!(attr_ty, Type::Struct(_) | Type::Param(_)) {
            self.visit_args_for_sink(arguments);
            return Err((call_span, TypeError::NotStructType(attr_ty)));
        }
        let method_span = self.member_span(receiver.span.end, method_name, call_span);
        match method_name {
            "attrs" => {
                if !arguments.is_empty() {
                    self.visit_args_for_sink(arguments);
                    return Err((
                        call_span,
                        TypeError::Arity {
                            expected: 0,
                            actual: arguments.len(),
                        },
                    ));
                }
                let ret_ty = Type::List(Box::new(attr_ty.clone()));
                if let Some(sink) = self.sink.as_deref_mut() {
                    sink.builtin_method_refs.push((
                        method_span,
                        recv_ty,
                        format!("attrs<{}>", format_type(&attr_ty)),
                        vec![],
                        ret_ty.clone(),
                    ));
                }
                Ok((
                    ModuleExpr::TypedAttrs {
                        receiver: Box::new(recv_expr),
                        is_block,
                        attr_ty,
                        span: call_span,
                    },
                    ret_ty,
                ))
            }
            "attr_or" => {
                if arguments.len() != 1 {
                    self.visit_args_for_sink(arguments);
                    return Err((
                        call_span,
                        TypeError::Arity {
                            expected: 1,
                            actual: arguments.len(),
                        },
                    ));
                }
                let checked_default = self.expect_expr(&arguments[0], &attr_ty)?;
                if let Some(sink) = self.sink.as_deref_mut() {
                    sink.builtin_method_refs.push((
                        method_span,
                        recv_ty,
                        format!("attr_or<{}>", format_type(&attr_ty)),
                        vec![attr_ty.clone()],
                        attr_ty.clone(),
                    ));
                }
                Ok((
                    ModuleExpr::TypedAttrOr {
                        receiver: Box::new(recv_expr),
                        is_block,
                        attr_ty: attr_ty.clone(),
                        default: Box::new(checked_default),
                        span: call_span,
                    },
                    attr_ty,
                ))
            }
            "has_attr" => {
                if !arguments.is_empty() {
                    self.visit_args_for_sink(arguments);
                    return Err((
                        call_span,
                        TypeError::Arity {
                            expected: 0,
                            actual: arguments.len(),
                        },
                    ));
                }
                if let Some(sink) = self.sink.as_deref_mut() {
                    sink.builtin_method_refs.push((
                        method_span,
                        recv_ty,
                        format!("has_attr<{}>", format_type(&attr_ty)),
                        vec![],
                        Type::Bool,
                    ));
                }
                Ok((
                    ModuleExpr::HasTypedAttr {
                        receiver: Box::new(recv_expr),
                        is_block,
                        attr_ty,
                        span: call_span,
                    },
                    Type::Bool,
                ))
            }
            _ => unreachable!(),
        }
    }

    fn expression(
        &mut self,
        expr: &'a Expr,
        expected: Option<&Type>,
    ) -> Result<(ModuleExpr, Type), (Span, TypeError)> {
        use ModuleExpr as M;
        let (checked, ty) = match &expr.kind {
            ExprKind::Unit => (M::Unit, Type::Unit),
            ExprKind::EmptyParen => {
                if let Some(ty) = expected
                    && let Type::List(elem) = self.resolve_ty(ty)
                {
                    (M::List(Vec::new()), Type::List(elem))
                } else {
                    (M::Unit, Type::Unit)
                }
            }
            ExprKind::Bool(b) => (M::Bool(*b), Type::Bool),
            ExprKind::Int(n) => (M::Int(*n), Type::Int),
            ExprKind::Float(f) => (M::Float(*f), Type::Float),
            ExprKind::String(s) => (M::String(Arc::from(s.as_str())), Type::String),
            ExprKind::Path(raw) => {
                if raw.is_empty() {
                    // Already diagnosed by the parser during path literal validation.
                    (
                        M::Path(ResourcePath::from_canonical("").expect("empty root is canonical")),
                        Type::Path,
                    )
                } else {
                    let resolved = match self.view.import_context {
                        Some(ctx) => ResourcePath::resolve_with_context(self.module_path, raw, ctx),
                        None => ResourcePath::resolve(self.module_path, raw),
                    };
                    match resolved {
                        Ok(resolved) => {
                            if let Some(sink) = self.sink.as_deref_mut() {
                                sink.path_literals.push((expr.span, resolved.clone()));
                            }
                            (M::Path(resolved), Type::Path)
                        }
                        Err(err) => {
                            return Err((
                                expr.span,
                                TypeError::InvalidPath {
                                    raw: raw.clone(),
                                    message: err.to_string(),
                                },
                            ));
                        }
                    }
                }
            }
            ExprKind::InlineLiteral(pieces) => {
                (self.check_inline_pieces(pieces, expr.span)?, Type::Inline)
            }
            ExprKind::BlockLiteral(pieces) => {
                (self.check_block_pieces(pieces, expr.span)?, Type::Block)
            }
            ExprKind::Document { attrs, body } => {
                let checked_attrs = match self.check_attr_exprs(attrs) {
                    Ok(a) => a,
                    Err(err) => {
                        if self.is_recording() {
                            let _ = self.expect_expr(body, &Type::Block);
                        }
                        return Err(err);
                    }
                };
                let checked_body = self.expect_expr(body, &Type::Block)?;
                (
                    M::Document(Box::new(checked_body), checked_attrs, expr.span),
                    Type::Block,
                )
            }
            ExprKind::StructLiteral { target, fields } => {
                self.check_struct_literal(target, fields, expr.span)?
            }
            ExprKind::ListLiteral(items) => {
                let expected_elem = expected.and_then(|ty| match self.resolve_ty(ty) {
                    Type::List(elem) => Some(*elem),
                    _ => None,
                });
                if let Some(elem_ty) = expected_elem {
                    let mut checked = Vec::with_capacity(items.len());
                    let mut first_err: Option<(Span, TypeError)> = None;
                    for item in items {
                        match self.expect_expr(item, &elem_ty) {
                            Ok(c) => checked.push(c),
                            Err(err) => {
                                if !self.is_recording() {
                                    return Err(err);
                                }
                                if first_err.is_none() {
                                    first_err = Some(err);
                                }
                            }
                        }
                    }
                    if let Some(err) = first_err {
                        return Err(err);
                    }
                    (M::List(checked), Type::List(Box::new(elem_ty)))
                } else {
                    let Some((first, rest)) = items.split_first() else {
                        return Err((expr.span, TypeError::CannotInferEmptyList));
                    };
                    let (checked_first, elem_ty) = match self.expression(first, None) {
                        Ok(res) => res,
                        Err(err) => {
                            self.visit_args_for_sink(rest);
                            return Err(err);
                        }
                    };
                    let mut checked = Vec::with_capacity(items.len());
                    checked.push(checked_first);
                    let mut first_err: Option<(Span, TypeError)> = None;
                    for item in rest {
                        match self.expect_expr(item, &elem_ty) {
                            Ok(c) => checked.push(c),
                            Err(err) => {
                                if !self.is_recording() {
                                    return Err(err);
                                }
                                if first_err.is_none() {
                                    first_err = Some(err);
                                }
                            }
                        }
                    }
                    if let Some(err) = first_err {
                        return Err(err);
                    }
                    (M::List(checked), Type::List(Box::new(elem_ty)))
                }
            }
            ExprKind::For {
                binding,
                binding_span,
                iterable,
                body,
            } => {
                let (checked_iter, iter_ty) = match self.expression(iterable, None) {
                    Ok(res) => res,
                    Err(err) => {
                        if self.is_recording() {
                            let _ = self.expression(body, None);
                        }
                        return Err(err);
                    }
                };
                let Type::List(elem_ty) = iter_ty else {
                    if self.is_recording() {
                        let _ = self.expression(body, None);
                    }
                    return Err((iterable.span, TypeError::NotIterable(iter_ty)));
                };
                let expected_body = expected.and_then(|ty| match self.resolve_ty(ty) {
                    Type::List(elem) => Some(*elem),
                    _ => None,
                });
                if let Some(sink) = self.sink.as_deref_mut() {
                    sink.local_scopes
                        .push((body.span, binding.clone(), (*elem_ty).clone()));
                    sink.local_defs
                        .push((*binding_span, binding.clone(), (*elem_ty).clone(), false));
                }
                let previous = self
                    .locals
                    .insert(binding.as_str(), (self.depth, *elem_ty, *binding_span));
                self.depth += 1;
                let result = self.expression(body, expected_body.as_ref());
                self.depth -= 1;
                if let Some(previous) = previous {
                    self.locals.insert(binding.as_str(), previous);
                } else {
                    self.locals.remove(binding.as_str());
                }
                let (checked_body, body_ty) = result?;
                (
                    M::For(Box::new(checked_iter), Box::new(checked_body)),
                    Type::List(Box::new(body_ty)),
                )
            }
            ExprKind::AttachAttrs(attrs, target) => {
                let checked_attrs = match self.check_attr_exprs(attrs) {
                    Ok(a) => a,
                    Err(err) => {
                        if self.is_recording() {
                            let _ = self.expression(target, expected);
                        }
                        return Err(err);
                    }
                };
                let (checked, ty) = self.expression(target, expected)?;
                if checked_attrs.is_empty() {
                    (checked, ty)
                } else {
                    (M::AttachAttrs(Box::new(checked), checked_attrs), ty)
                }
            }
            ExprKind::CompileError(message) => (
                M::CompileError {
                    message: message.clone(),
                    span: expr.span,
                },
                Type::Never,
            ),
            ExprKind::Name(name) => {
                if let Some(&(slot, ref ty, def_span)) = self.locals.get(name.as_str()) {
                    let resolved = self.resolve_ty(ty);
                    if let Some(sink) = self.sink.as_deref_mut() {
                        sink.local_refs
                            .push((expr.span, name.clone(), resolved.clone(), def_span));
                    }
                    (M::Local(slot), resolved)
                } else if let Some(binding) = self
                    .scope
                    .bindings
                    .get(name)
                    .copied()
                    .or_else(|| notist_builtins().exports.get(name).copied())
                {
                    if let Some(sink) = self.sink.as_deref_mut() {
                        sink.binding_refs.push((expr.span, binding));
                    }
                    match binding {
                        Binding::Constant(id) => self.constant_value(id, expr.span)?,
                        Binding::Function(id) => {
                            let sig = self.view.signature(id);
                            if !sig.type_params.is_empty() {
                                return Err((
                                    expr.span,
                                    TypeError::TypeArgsRequired {
                                        function: sig.name.clone(),
                                        expected: sig.type_params.len(),
                                    },
                                ));
                            }
                            (
                                M::Function(
                                    InstanceKey {
                                        decl: id,
                                        type_args: Vec::new(),
                                    },
                                    expr.span,
                                ),
                                Type::Function(
                                    sig.value_param_types(),
                                    Box::new(sig.returns.clone()),
                                ),
                            )
                        }
                        Binding::Struct(sid) => {
                            let sig = self.view.struct_sig(sid);
                            match &sig.kind {
                                StructSigKind::Unit => (
                                    M::StructUnit(sig.type_id.clone()),
                                    Type::Struct(sig.type_id.clone()),
                                ),
                                StructSigKind::Tuple { .. } => {
                                    return Err((
                                        expr.span,
                                        TypeError::InvalidStructConstruction {
                                            struct_name: sig.type_id.name.to_string(),
                                            expected: "tuple constructor `(...)`",
                                        },
                                    ));
                                }
                                StructSigKind::Named { .. } => {
                                    return Err((
                                        expr.span,
                                        TypeError::InvalidStructConstruction {
                                            struct_name: sig.type_id.name.to_string(),
                                            expected: "struct literal `{ ... }`",
                                        },
                                    ));
                                }
                            }
                        }
                        Binding::Namespace(_) => {
                            return Err((expr.span, TypeError::NamespaceAsValue(name.clone())));
                        }
                    }
                } else if name == "notist" {
                    if let Some(sink) = self.sink.as_deref_mut() {
                        sink.binding_refs
                            .push((expr.span, Binding::Namespace(ModuleId::NOTIST)));
                    }
                    return Err((expr.span, TypeError::NamespaceAsValue(name.clone())));
                } else {
                    return Err((expr.span, TypeError::UnknownName(name.clone())));
                }
            }
            ExprKind::Member(base, member) => self.check_member(base, member, expr.span)?,
            ExprKind::TupleIndex(base, index, _idx_span) => {
                let (base_expr, ty) = self.expression(base, None)?;
                if let Type::Struct(type_id) = &ty
                    && let Some((_, sig)) = self.view.struct_by_type_id(type_id)
                    && let StructSigKind::Tuple { fields, .. } = &sig.kind
                    && let Some(field_ty) = fields.get(*index)
                {
                    let field_ty = field_ty.clone();
                    (
                        M::TupleIndex(Box::new(base_expr), *index, field_ty.clone()),
                        field_ty,
                    )
                } else {
                    return Err((
                        expr.span,
                        TypeError::InvalidTupleIndex {
                            receiver: ty,
                            index: *index,
                        },
                    ));
                }
            }
            ExprKind::Instantiate(target, raw_type_args) => {
                let target_res = self.resolve_function_target(target);
                let Some(decl_id) = (match target_res {
                    Ok(opt) => opt,
                    Err(err) => {
                        self.record_namespace_chain(target);
                        return Err(err);
                    }
                }) else {
                    let (_, ty) = self.expression(target, None)?;
                    return Err((target.span, TypeError::NotCallable(ty)));
                };
                self.record_function_target_chain(target, decl_id);
                self.instantiate_function(decl_id, raw_type_args, expr.span)?
            }
            ExprKind::Let(name, initializer, body) => {
                let (initializer, ty) = match self.expression(initializer, None) {
                    Ok(res) => res,
                    Err(err) => {
                        if self.is_recording() {
                            let _ = self.expression(body, expected);
                        }
                        return Err(err);
                    }
                };
                let name_span = self.let_name_span(expr.span.start, name, expr.span);
                if let Some(sink) = self.sink.as_deref_mut() {
                    sink.local_defs
                        .push((name_span, name.clone(), ty.clone(), true));
                    sink.local_scopes
                        .push((body.span, name.clone(), ty.clone()));
                }
                let previous = self.locals.insert(name, (self.depth, ty, name_span));
                self.depth += 1;
                let result = self.expression(body, expected);
                self.depth -= 1;
                if let Some(previous) = previous {
                    self.locals.insert(name, previous);
                } else {
                    self.locals.remove(name.as_str());
                }
                let (body, ty) = result?;
                (M::Let(Box::new(initializer), Box::new(body)), ty)
            }
            ExprKind::Seq(first, second) => {
                let first_res = self.expression(first, None);
                match first_res {
                    Ok((first, _)) => {
                        let (second, ty) = self.expression(second, expected)?;
                        (M::Seq(Box::new(first), Box::new(second)), ty)
                    }
                    Err(err) => {
                        if self.is_recording() {
                            let _ = self.expression(second, expected);
                        }
                        return Err(err);
                    }
                }
            }
            ExprKind::Unary(op, operand) => match op {
                UnaryOp::Not => {
                    let operand = self.expect_expr(operand, &Type::Bool)?;
                    (M::Unary(*op, Box::new(operand)), Type::Bool)
                }
                UnaryOp::Neg => {
                    let (checked, ty) = self.expression(operand, None)?;
                    match ty {
                        Type::Int | Type::Float => (M::Unary(*op, Box::new(checked)), ty),
                        other => {
                            return Err((
                                expr.span,
                                TypeError::UnsupportedUnaryOp {
                                    op: *op,
                                    operand: other,
                                },
                            ));
                        }
                    }
                }
            },
            ExprKind::Binary(op, left, right) => {
                let (checked_left, checked_right, result_ty) =
                    self.check_binary(*op, left, right, expr.span)?;
                (
                    M::Binary(*op, Box::new(checked_left), Box::new(checked_right)),
                    result_ty,
                )
            }
            ExprKind::If(condition, yes, no) => {
                let cond_res = self.expect_expr(condition, &Type::Bool);
                let condition = match cond_res {
                    Ok(c) => c,
                    Err(err) => {
                        if self.is_recording() {
                            let _ = self.expression(yes, expected);
                            let _ = self.expression(no, expected);
                        }
                        return Err(err);
                    }
                };
                let yes_span = yes.span;
                let (yes, yes_ty) = match self.expression(yes, expected) {
                    Ok(res) => res,
                    Err(err) => {
                        if self.is_recording() {
                            let _ = self.expression(no, expected);
                        }
                        return Err(err);
                    }
                };
                let (no, ty) = if let Some(exp) = expected {
                    let resolved = self.resolve_ty(exp);
                    if let Err(err) = expect(&resolved, yes_ty, yes_span) {
                        if self.is_recording() {
                            let _ = self.expect_expr(no, &resolved);
                        }
                        return Err(err);
                    }
                    let no = self.expect_expr(no, &resolved)?;
                    (no, resolved)
                } else if yes_ty == Type::Never {
                    self.expression(no, None)?
                } else {
                    let no = self.expect_expr(no, &yes_ty)?;
                    (no, yes_ty)
                };
                (M::If(Box::new(condition), Box::new(yes), Box::new(no)), ty)
            }
            ExprKind::TypeMatch {
                param,
                param_span,
                arms,
            } => {
                let Some(param_index) = self.type_params.iter().position(|p| p == param) else {
                    return Err((*param_span, TypeError::UnknownTypeParam(param.clone())));
                };

                let mut seen_patterns: HashSet<Type> = HashSet::new();
                let mut checked_arms: Vec<(Type, ModuleExpr)> = Vec::new();
                let mut wildcard_body: Option<ModuleExpr> = None;
                let mut inferred_ty: Option<Type> = None;
                let mut first_err: Option<(Span, TypeError)> = None;

                for arm in arms {
                    match &arm.pattern {
                        TypePattern::Type(raw_pat_ty) => {
                            let pat_ty = match self.resolve_surface_ty(raw_pat_ty) {
                                Ok(ty) => ty,
                                Err(unknown) => {
                                    if !self.is_recording() {
                                        return Err((arm.span, TypeError::UnknownType(unknown)));
                                    }
                                    if first_err.is_none() {
                                        first_err =
                                            Some((arm.span, TypeError::UnknownType(unknown)));
                                    }
                                    continue;
                                }
                            };
                            if !seen_patterns.insert(pat_ty.clone()) {
                                if !self.is_recording() {
                                    return Err((arm.span, TypeError::DuplicateMatchPattern(pat_ty)));
                                }
                                if first_err.is_none() {
                                    first_err =
                                        Some((arm.span, TypeError::DuplicateMatchPattern(pat_ty.clone())));
                                }
                            }
                            let prev = self.type_subst.insert(param.clone(), pat_ty.clone());
                            let arm_result = if let Some(exp) = expected {
                                let resolved_exp = self.resolve_ty(exp);
                                self.expect_expr(&arm.body, &resolved_exp)
                                    .map(|e| (e, resolved_exp))
                            } else {
                                self.expression(&arm.body, None)
                            };
                            if let Some(prev) = prev {
                                self.type_subst.insert(param.clone(), prev);
                            } else {
                                self.type_subst.remove(param);
                            }
                            let (checked_body, arm_ty) = match arm_result {
                                Ok(res) => res,
                                Err(err) => {
                                    if !self.is_recording() {
                                        return Err(err);
                                    }
                                    if first_err.is_none() {
                                        first_err = Some(err);
                                    }
                                    continue;
                                }
                            };
                            if expected.is_none() && arm_ty != Type::Never {
                                if let Some(prev_ty) = &inferred_ty {
                                    if let Err(err) = expect(prev_ty, arm_ty, arm.body.span) {
                                        if !self.is_recording() {
                                            return Err(err);
                                        }
                                        if first_err.is_none() {
                                            first_err = Some(err);
                                        }
                                    }
                                } else {
                                    inferred_ty = Some(arm_ty);
                                }
                            }
                            checked_arms.push((pat_ty, checked_body));
                        }
                        TypePattern::Wildcard => {
                            if wildcard_body.is_some() {
                                if !self.is_recording() {
                                    return Err((arm.span, TypeError::DuplicateWildcardArm));
                                }
                                if first_err.is_none() {
                                    first_err = Some((arm.span, TypeError::DuplicateWildcardArm));
                                }
                            }
                            let arm_res = if let Some(exp) = expected {
                                let resolved_exp = self.resolve_ty(exp);
                                self.expect_expr(&arm.body, &resolved_exp)
                                    .map(|body| (body, resolved_exp))
                            } else {
                                self.expression(&arm.body, None)
                            };
                            let (checked_body, arm_ty) = match arm_res {
                                Ok(res) => res,
                                Err(err) => {
                                    if !self.is_recording() {
                                        return Err(err);
                                    }
                                    if first_err.is_none() {
                                        first_err = Some(err);
                                    }
                                    continue;
                                }
                            };
                            if expected.is_none() && arm_ty != Type::Never {
                                if let Some(prev_ty) = &inferred_ty {
                                    if let Err(err) = expect(prev_ty, arm_ty, arm.body.span) {
                                        if !self.is_recording() {
                                            return Err(err);
                                        }
                                        if first_err.is_none() {
                                            first_err = Some(err);
                                        }
                                    }
                                } else {
                                    inferred_ty = Some(arm_ty);
                                }
                            }
                            wildcard_body = Some(checked_body);
                        }
                    }
                }

                if let Some(err) = first_err {
                    return Err(err);
                }
                let Some(wildcard) = wildcard_body else {
                    return Err((expr.span, TypeError::MissingWildcardArm));
                };

                let result_ty = match expected {
                    Some(exp) => self.resolve_ty(exp),
                    None => inferred_ty.unwrap_or(Type::Never),
                };
                (
                    M::TypeMatch {
                        param_index,
                        arms: checked_arms,
                        wildcard: Box::new(wildcard),
                    },
                    result_ty,
                )
            }
            ExprKind::Call(callee, arguments, slot) => {
                self.check_call(callee, arguments, slot.as_deref(), expr.span)?
            }
            ExprKind::MethodCall(receiver, method_name, arguments, slot) => {
                self.check_method_call(receiver, method_name, arguments, slot.as_deref(), expr.span)?
            }
        };
        if let Some(sink) = self.sink.as_deref_mut() {
            sink.expr_types.push((expr.span, ty.clone()));
        }
        Ok((checked, ty))
    }

    #[inline(never)]
    fn check_member(
        &mut self,
        base: &'a Expr,
        member: &String,
        span: Span,
    ) -> Result<(ModuleExpr, Type), (Span, TypeError)> {
        use ModuleExpr as M;
        if let Some(module_id) = self.resolve_namespace(base)? {
            self.record_namespace_chain(base);
            let member_span = self.member_span(base.span.end, member, span);
            match self.view.module_exports(module_id).get(member).copied() {
                Some(binding @ Binding::Constant(id)) => {
                    if let Some(sink) = self.sink.as_deref_mut() {
                        sink.binding_refs.push((member_span, binding));
                    }
                    self.constant_value(id, span)
                }
                Some(binding @ Binding::Function(id)) => {
                    if let Some(sink) = self.sink.as_deref_mut() {
                        sink.binding_refs.push((member_span, binding));
                    }
                    let sig = self.view.signature(id);
                    if !sig.type_params.is_empty() {
                        return Err((
                            span,
                            TypeError::TypeArgsRequired {
                                function: sig.name.clone(),
                                expected: sig.type_params.len(),
                            },
                        ));
                    }
                    Ok((
                        M::Function(
                            InstanceKey {
                                decl: id,
                                type_args: Vec::new(),
                            },
                            span,
                        ),
                        Type::Function(
                            sig.value_param_types(),
                            Box::new(sig.returns.clone()),
                        ),
                    ))
                }
                Some(binding @ Binding::Struct(sid)) => {
                    if let Some(sink) = self.sink.as_deref_mut() {
                        sink.binding_refs.push((member_span, binding));
                    }
                    let sig = self.view.struct_sig(sid);
                    match &sig.kind {
                        StructSigKind::Unit => Ok((
                            M::StructUnit(sig.type_id.clone()),
                            Type::Struct(sig.type_id.clone()),
                        )),
                        StructSigKind::Tuple { .. } => Err((
                            span,
                            TypeError::InvalidStructConstruction {
                                struct_name: sig.type_id.name.to_string(),
                                expected: "tuple constructor `(...)`",
                            },
                        )),
                        StructSigKind::Named { .. } => Err((
                            span,
                            TypeError::InvalidStructConstruction {
                                struct_name: sig.type_id.name.to_string(),
                                expected: "struct literal `{ ... }`",
                            },
                        )),
                    }
                }
                Some(binding @ Binding::Namespace(_)) => {
                    if let Some(sink) = self.sink.as_deref_mut() {
                        sink.binding_refs.push((member_span, binding));
                    }
                    Err((span, TypeError::NamespaceAsValue(member.clone())))
                }
                None => Err((
                    span,
                    TypeError::UnknownExport {
                        module: self.view.module_path(module_id).to_owned(),
                        name: member.clone(),
                    },
                )),
            }
        } else {
            let (base_expr, ty) = self.expression(base, None)?;
            if let Type::Struct(type_id) = &ty
                && let Some((_, sig)) = self.view.struct_by_type_id(type_id)
            {
                if let StructSigKind::Named { fields } = &sig.kind
                    && let Some((idx, (_, field_ty, _))) = fields
                        .iter()
                        .enumerate()
                        .find(|(_, (name, _, _))| name == member)
                {
                    let field_ty = field_ty.clone();
                    Ok((
                        M::FieldAccess(Box::new(base_expr), idx, field_ty.clone()),
                        field_ty,
                    ))
                } else {
                    Err((
                        span,
                        TypeError::UnknownStructField {
                            struct_name: sig.type_id.name.to_string(),
                            field: member.clone(),
                        },
                    ))
                }
            } else {
                Err((span, TypeError::NotNamespace(ty)))
            }
        }
    }

    #[inline(never)]
    fn check_call(
        &mut self,
        callee: &'a Expr,
        arguments: &'a [Expr],
        slot_ref: Option<&'a Expr>,
        span: Span,
    ) -> Result<(ModuleExpr, Type), (Span, TypeError)> {
        use ModuleExpr as M;
        if let Ok(Some(struct_id)) = self.resolve_struct_target(callee) {
            self.record_struct_target_chain(callee, struct_id);
            return self.check_tuple_struct_call(struct_id, arguments, slot_ref, span);
        }
        let target_res = self.resolve_function_target(callee);
        match target_res {
            Ok(Some(decl_id)) => {
                self.record_function_target_chain(callee, decl_id);
                let has_tparams = !self.view.signature(decl_id).type_params.is_empty();
                if has_tparams {
                    self.call_generic_function(decl_id, arguments, slot_ref, span)
                } else {
                    self.call_plain_function(decl_id, arguments, slot_ref, span)
                }
            }
            Err(err) => {
                self.record_namespace_chain(callee);
                self.visit_args_for_sink(arguments);
                self.visit_slot_for_sink(slot_ref);
                Err(err)
            }
            Ok(None) => {
                if let ExprKind::Instantiate(target, raw_type_args) = &callee.kind {
                    match self.resolve_function_target(target) {
                        Ok(Some(decl_id)) => {
                            self.record_function_target_chain(target, decl_id);
                            self.call_instantiated_function(
                                decl_id,
                                raw_type_args,
                                arguments,
                                slot_ref,
                                span,
                            )
                        }
                        Err(err) => {
                            self.record_namespace_chain(target);
                            self.visit_args_for_sink(arguments);
                            self.visit_slot_for_sink(slot_ref);
                            Err(err)
                        }
                        Ok(None) => {
                            if let ExprKind::Member(receiver, method_name) = &target.kind
                                && matches!(
                                    method_name.as_str(),
                                    "attrs" | "attr_or" | "has_attr"
                                )
                            {
                                self.check_typed_attr_method(
                                    receiver,
                                    method_name,
                                    raw_type_args,
                                    arguments,
                                    slot_ref,
                                    span,
                                )
                            } else {
                                if let Some(slot_expr) = slot_ref {
                                    self.visit_args_for_sink(arguments);
                                    self.visit_slot_for_sink(Some(slot_expr));
                                    return Err((
                                        slot_expr.span,
                                        TypeError::FunctionValueDefaultSlot,
                                    ));
                                }
                                let (checked_callee, ty) = match self.expression(callee, None) {
                                    Ok(res) => res,
                                    Err(err) => {
                                        self.visit_args_for_sink(arguments);
                                        return Err(err);
                                    }
                                };
                                let Type::Function(parameters, returns) = ty else {
                                    self.visit_args_for_sink(arguments);
                                    return Err((callee.span, TypeError::NotCallable(ty)));
                                };
                                if parameters.len() != arguments.len() {
                                    self.visit_args_for_sink(arguments);
                                    return Err((
                                        span,
                                        TypeError::Arity {
                                            expected: parameters.len(),
                                            actual: arguments.len(),
                                        },
                                    ));
                                }
                                let arguments = arguments
                                    .iter()
                                    .zip(&parameters)
                                    .map(|(arg, ty)| self.expect_expr(arg, ty))
                                    .collect::<Result<_, _>>()?;
                                Ok((
                                    M::Call(Box::new(checked_callee), arguments, None, span),
                                    *returns,
                                ))
                            }
                        }
                    }
                } else {
                    if let Some(slot_expr) = slot_ref {
                        self.visit_args_for_sink(arguments);
                        self.visit_slot_for_sink(Some(slot_expr));
                        return Err((slot_expr.span, TypeError::FunctionValueDefaultSlot));
                    }
                    let (checked_callee, ty) = match self.expression(callee, None) {
                        Ok(res) => res,
                        Err(err) => {
                            self.visit_args_for_sink(arguments);
                            return Err(err);
                        }
                    };
                    self.call_value(checked_callee, ty, callee.span, arguments, span)
                }
            }
        }
    }

    fn call_value(
        &mut self,
        checked_callee: ModuleExpr,
        ty: Type,
        callee_span: Span,
        arguments: &'a [Expr],
        span: Span,
    ) -> Result<(ModuleExpr, Type), (Span, TypeError)> {
        use ModuleExpr as M;
        let Type::Function(parameters, returns) = ty else {
            self.visit_args_for_sink(arguments);
            return Err((callee_span, TypeError::NotCallable(ty)));
        };
        if parameters.len() != arguments.len() {
            self.visit_args_for_sink(arguments);
            return Err((
                span,
                TypeError::Arity {
                    expected: parameters.len(),
                    actual: arguments.len(),
                },
            ));
        }
        let mut checked_args = Vec::with_capacity(arguments.len());
        let mut first_err: Option<(Span, TypeError)> = None;
        for (arg, ty) in arguments.iter().zip(&parameters) {
            match self.expect_expr(arg, ty) {
                Ok(c) => checked_args.push(c),
                Err(err) => {
                    if !self.is_recording() {
                        return Err(err);
                    }
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
        if let Some(err) = first_err {
            return Err(err);
        }
        Ok((
            M::Call(Box::new(checked_callee), checked_args, None, span),
            *returns,
        ))
    }

    #[inline(never)]
    fn check_method_call(
        &mut self,
        receiver: &'a Expr,
        method_name: &String,
        arguments: &'a [Expr],
        slot_ref: Option<&'a Expr>,
        span: Span,
    ) -> Result<(ModuleExpr, Type), (Span, TypeError)> {
        use ModuleExpr as M;
        let method_span = self.member_span(receiver.span.end, method_name, span);
        let ns_res = self.resolve_namespace(receiver);
        match ns_res {
            Ok(Some(module_id)) => {
                self.record_namespace_chain(receiver);
                match self.view.module_exports(module_id).get(method_name).copied() {
                    Some(binding @ Binding::Constant(id)) => {
                        if let Some(sink) = self.sink.as_deref_mut() {
                            sink.binding_refs.push((method_span, binding));
                        }
                        let (callee, ty) = self.constant_value(id, span)?;
                        if let Some(slot) = slot_ref {
                            return Err((slot.span, TypeError::FunctionValueDefaultSlot));
                        }
                        self.call_value(callee, ty, method_span, arguments, span)
                    }
                    Some(binding @ Binding::Function(id)) => {
                        if let Some(sink) = self.sink.as_deref_mut() {
                            sink.binding_refs.push((method_span, binding));
                        }
                        let has_tparams = !self.view.signature(id).type_params.is_empty();
                        if has_tparams {
                            self.call_generic_function(id, arguments, slot_ref, span)
                        } else {
                            self.call_plain_function(id, arguments, slot_ref, span)
                        }
                    }
                    Some(binding @ Binding::Struct(sid)) => {
                        if let Some(sink) = self.sink.as_deref_mut() {
                            sink.binding_refs.push((method_span, binding));
                        }
                        self.check_tuple_struct_call(sid, arguments, slot_ref, span)
                    }
                    Some(binding @ Binding::Namespace(_)) => {
                        if let Some(sink) = self.sink.as_deref_mut() {
                            sink.binding_refs.push((method_span, binding));
                        }
                        self.visit_args_for_sink(arguments);
                        self.visit_slot_for_sink(slot_ref);
                        Err((span, TypeError::NamespaceAsValue(method_name.clone())))
                    }
                    None => {
                        self.visit_args_for_sink(arguments);
                        self.visit_slot_for_sink(slot_ref);
                        Err((
                            span,
                            TypeError::UnknownExport {
                                module: self.view.module_path(module_id).to_owned(),
                                name: method_name.clone(),
                            },
                        ))
                    }
                }
            }
            Err(err) => {
                self.record_namespace_chain(receiver);
                self.visit_args_for_sink(arguments);
                self.visit_slot_for_sink(slot_ref);
                Err(err)
            }
            Ok(None) => {
                if let Some(slot_expr) = slot_ref {
                    let _ = self.expression(receiver, None);
                    self.visit_args_for_sink(arguments);
                    self.visit_slot_for_sink(Some(slot_expr));
                    return Err((
                        slot_expr.span,
                        TypeError::MethodDefaultSlot {
                            method: method_name.clone(),
                        },
                    ));
                }
                let (receiver_expr, receiver_ty) = match self.expression(receiver, None) {
                    Ok(res) => res,
                    Err(err) => {
                        self.visit_args_for_sink(arguments);
                        return Err(err);
                    }
                };
                if let Some(entry) = self
                    .scope
                    .methods
                    .get(&(receiver_ty.clone(), method_name.clone()))
                    .cloned()
                {
                    if let Some(sink) = self.sink.as_deref_mut() {
                        sink.method_refs.push((method_span, entry.id));
                    }
                    if arguments.len() < entry.required || arguments.len() > entry.parameters.len()
                    {
                        self.visit_args_for_sink(arguments);
                        return Err(arity_mismatch(
                            entry.required,
                            entry.parameters.len(),
                            arguments.len(),
                            span,
                        ));
                    }
                    let mut call_args = Vec::with_capacity(1 + arguments.len());
                    call_args.push(receiver_expr);
                    let mut first_err: Option<(Span, TypeError)> = None;
                    for (arg, ty) in arguments.iter().zip(&entry.parameters) {
                        match self.expect_expr(arg, ty) {
                            Ok(c) => call_args.push(c),
                            Err(err) => {
                                if !self.is_recording() {
                                    return Err(err);
                                }
                                if first_err.is_none() {
                                    first_err = Some(err);
                                }
                            }
                        }
                    }
                    if let Some(err) = first_err {
                        return Err(err);
                    }
                    Ok((
                        M::Call(
                            Box::new(M::Function(
                                InstanceKey {
                                    decl: entry.id,
                                    type_args: Vec::new(),
                                },
                                span,
                            )),
                            call_args,
                            None,
                            span,
                        ),
                        entry.returns,
                    ))
                } else if let Some((builtin, params, returns)) =
                    lookup_builtin_method(&receiver_ty, method_name)
                {
                    if let Some(sink) = self.sink.as_deref_mut() {
                        sink.builtin_method_refs.push((
                            method_span,
                            receiver_ty.clone(),
                            method_name.clone(),
                            params.clone(),
                            returns.clone(),
                        ));
                    }
                    if params.len() != arguments.len() {
                        self.visit_args_for_sink(arguments);
                        return Err((
                            span,
                            TypeError::Arity {
                                expected: params.len(),
                                actual: arguments.len(),
                            },
                        ));
                    }
                    let mut call_args = Vec::with_capacity(1 + arguments.len());
                    call_args.push(receiver_expr);
                    let mut first_err: Option<(Span, TypeError)> = None;
                    for (arg, ty) in arguments.iter().zip(&params) {
                        match self.expect_expr(arg, ty) {
                            Ok(c) => call_args.push(c),
                            Err(err) => {
                                if !self.is_recording() {
                                    return Err(err);
                                }
                                if first_err.is_none() {
                                    first_err = Some(err);
                                }
                            }
                        }
                    }
                    if let Some(err) = first_err {
                        return Err(err);
                    }
                    Ok((
                        M::Call(
                            Box::new(M::Builtin(builtin, span)),
                            call_args,
                            None,
                            span,
                        ),
                        returns,
                    ))
                } else {
                    self.visit_args_for_sink(arguments);
                    Err((
                        span,
                        TypeError::UnknownMethod {
                            receiver: receiver_ty,
                            method: method_name.clone(),
                        },
                    ))
                }
            }
        }
    }

    fn call_notist(
        decl: DeclId,
        type_args: Vec<Type>,
        args: Vec<ModuleExpr>,
        span: Span,
    ) -> ModuleExpr {
        ModuleExpr::Call(
            Box::new(ModuleExpr::Function(InstanceKey { decl, type_args }, span)),
            args,
            None,
            span,
        )
    }

    fn call_notist_slot(
        decl: DeclId,
        type_args: Vec<Type>,
        args: Vec<ModuleExpr>,
        slot: ModuleExpr,
        span: Span,
    ) -> ModuleExpr {
        ModuleExpr::Call(
            Box::new(ModuleExpr::Function(InstanceKey { decl, type_args }, span)),
            args,
            Some(Box::new(slot)),
            span,
        )
    }

    fn check_inline_pieces(
        &mut self,
        pieces: &'a [InlinePiece],
        span: Span,
    ) -> Result<ModuleExpr, (Span, TypeError)> {
        let mut items = Vec::with_capacity(pieces.len());
        let mut first_err: Option<(Span, TypeError)> = None;
        for piece in pieces {
            match self.check_inline_piece(piece) {
                Ok(checked) => items.push(checked),
                Err(err) => {
                    if !self.is_recording() {
                        return Err(err);
                    }
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
        if let Some(err) = first_err {
            return Err(err);
        }
        Ok(ModuleExpr::InlineFragment(items, Attrs::empty(), span))
    }

    fn check_inline_piece(
        &mut self,
        piece: &'a InlinePiece,
    ) -> Result<ModuleExpr, (Span, TypeError)> {
        use ModuleExpr as M;
        match piece {
            InlinePiece::Attr { span, .. } => Ok(M::InlineFragment(Vec::new(), Attrs::empty(), *span)),
            InlinePiece::Text(text, span) => Ok(Self::call_notist(
                DeclId::NOTIST_TEXT,
                Vec::new(),
                vec![M::String(Arc::from(text.as_str()))],
                *span,
            )),
            InlinePiece::Strong(items, span) => {
                let inner = self.check_inline_pieces(items, *span)?;
                Ok(Self::call_notist_slot(
                    DeclId::NOTIST_STRONG,
                    Vec::new(),
                    Vec::new(),
                    inner,
                    *span,
                ))
            }
            InlinePiece::Emph(items, span) => {
                let inner = self.check_inline_pieces(items, *span)?;
                Ok(Self::call_notist_slot(
                    DeclId::NOTIST_EMPH,
                    Vec::new(),
                    Vec::new(),
                    inner,
                    *span,
                ))
            }
            InlinePiece::Strike(items, span) => {
                let inner = self.check_inline_pieces(items, *span)?;
                Ok(Self::call_notist_slot(
                    DeclId::NOTIST_STRIKE,
                    Vec::new(),
                    Vec::new(),
                    inner,
                    *span,
                ))
            }
            InlinePiece::Raw(text, span) => Ok(Self::call_notist(
                DeclId::NOTIST_RAW,
                Vec::new(),
                vec![M::String(Arc::from(text.as_str()))],
                *span,
            )),
            InlinePiece::Link {
                target,
                label,
                kind,
                span,
            } => {
                if let Some(sink) = self.sink.as_deref_mut() {
                    sink.doc_links.push((*span, target.clone(), *kind));
                }
                let checked_label = self.check_inline_pieces(label, *span)?;
                match kind {
                    crate::ast::LinkKind::Markdown => Ok(Self::call_notist_slot(
                        DeclId::NOTIST_LINK,
                        vec![Type::String],
                        vec![M::String(Arc::from(target.as_str()))],
                        checked_label,
                        *span,
                    )),
                    crate::ast::LinkKind::WikiLink => Ok(M::Call(
                        Box::new(M::Builtin(BuiltinFn::WikiLink, *span)),
                        vec![M::String(Arc::from(target.as_str())), checked_label],
                        None,
                        *span,
                    )),
                }
            }
            InlinePiece::Image { target, alt, span } => Ok(Self::call_notist(
                DeclId::NOTIST_IMAGE,
                vec![Type::String],
                vec![
                    M::String(Arc::from(target.as_str())),
                    M::String(Arc::from(alt.as_str())),
                ],
                *span,
            )),
            InlinePiece::Math(text, span) => Ok(Self::call_notist(
                DeclId::NOTIST_MATH,
                vec![Type::Inline],
                vec![M::String(Arc::from(text.as_str()))],
                *span,
            )),
            InlinePiece::Expr(expr, _) => self.expect_expr(expr, &Type::Inline),
            InlinePiece::Attributed { attrs, target, .. } => {
                let checked_attrs = self.check_attr_exprs(attrs)?;
                let inner = self.check_inline_piece(target)?;
                if checked_attrs.is_empty() {
                    Ok(inner)
                } else {
                    Ok(M::AttachAttrs(Box::new(inner), checked_attrs))
                }
            }
        }
    }

    fn check_block_pieces(
        &mut self,
        pieces: &'a [BlockPiece],
        span: Span,
    ) -> Result<ModuleExpr, (Span, TypeError)> {
        let mut items = Vec::with_capacity(pieces.len());
        let mut first_err: Option<(Span, TypeError)> = None;
        for piece in pieces {
            match self.check_block_piece(piece) {
                Ok(checked) => items.push(checked),
                Err(err) => {
                    if !self.is_recording() {
                        return Err(err);
                    }
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
        if let Some(err) = first_err {
            return Err(err);
        }
        Ok(ModuleExpr::BlockFragment(items, Attrs::empty(), span))
    }

    fn check_block_piece(
        &mut self,
        piece: &'a BlockPiece,
    ) -> Result<ModuleExpr, (Span, TypeError)> {
        use ModuleExpr as M;
        let (base, attrs) = match piece {
            BlockPiece::Attr { span, .. } => {
                return Ok(M::BlockFragment(Vec::new(), Attrs::empty(), *span));
            }
            BlockPiece::Paragraph {
                inlines,
                attrs,
                span,
            } => {
                let body = self.check_inline_pieces(inlines, *span)?;
                let para =
                    Self::call_notist_slot(DeclId::NOTIST_PARA, Vec::new(), Vec::new(), body, *span);
                (para, attrs)
            }
            BlockPiece::Heading {
                level,
                title,
                attrs,
                span,
            } => {
                let body = self.check_inline_pieces(title, *span)?;
                let heading = Self::call_notist_slot(
                    DeclId::NOTIST_HEADING,
                    Vec::new(),
                    vec![M::Int(i64::from(*level))],
                    body,
                    *span,
                );
                (heading, attrs)
            }
            BlockPiece::CodeBlock {
                lang,
                text,
                attrs,
                span,
            } => {
                let code = Self::call_notist(
                    DeclId::NOTIST_CODE_BLOCK,
                    Vec::new(),
                    vec![
                        M::String(Arc::from(lang.as_str())),
                        M::String(Arc::from(text.as_str())),
                    ],
                    *span,
                );
                (code, attrs)
            }
            BlockPiece::List {
                ordered,
                start,
                items,
                attrs,
                span,
            } => {
                let mut checked_items = Vec::with_capacity(items.len());
                for item in items {
                    let body = self.check_block_pieces(&item.blocks, item.span)?;
                    let list_item = Self::call_notist_slot(
                        DeclId::NOTIST_LIST_ITEM,
                        Vec::new(),
                        Vec::new(),
                        body,
                        item.span,
                    );
                    let checked_item_attrs = self.check_attr_exprs(&item.attrs)?;
                    let item_expr = if checked_item_attrs.is_empty() {
                        list_item
                    } else {
                        M::AttachAttrs(Box::new(list_item), checked_item_attrs)
                    };
                    checked_items.push(item_expr);
                }
                let list = Self::call_notist(
                    DeclId::NOTIST_LIST,
                    Vec::new(),
                    vec![
                        M::Bool(*ordered),
                        M::Int(*start as i64),
                        M::List(checked_items),
                    ],
                    *span,
                );
                (list, attrs)
            }
            BlockPiece::Quote { body, attrs, span } => {
                let inner = self.check_block_pieces(body, *span)?;
                let quote = Self::call_notist_slot(
                    DeclId::NOTIST_QUOTE,
                    Vec::new(),
                    Vec::new(),
                    inner,
                    *span,
                );
                (quote, attrs)
            }
            BlockPiece::Divider { attrs, span } => {
                let div = Self::call_notist(DeclId::NOTIST_DIVIDER, Vec::new(), vec![], *span);
                (div, attrs)
            }
            BlockPiece::Table {
                headers,
                alignments,
                rows,
                attrs,
                span,
            } => {
                let mut checked_headers = Vec::with_capacity(headers.len());
                for cell in headers {
                    checked_headers.push(self.check_inline_pieces(cell, *span)?);
                }
                let mut checked_rows = Vec::with_capacity(rows.len());
                for row in rows {
                    let mut checked_row = Vec::with_capacity(row.len());
                    for cell in row {
                        checked_row.push(self.check_inline_pieces(cell, *span)?);
                    }
                    checked_rows.push(checked_row);
                }
                let checked_attrs = self.check_attr_exprs(attrs)?;
                return Ok(M::BlockTable {
                    headers: checked_headers,
                    alignments: Arc::from(alignments.as_slice()),
                    rows: checked_rows,
                    attrs: checked_attrs,
                    span: *span,
                });
            }
            BlockPiece::Math { text, attrs, span } => {
                let math = Self::call_notist(
                    DeclId::NOTIST_MATH,
                    vec![Type::Block],
                    vec![M::String(Arc::from(text.as_str()))],
                    *span,
                );
                (math, attrs)
            }
            BlockPiece::Expr { expr, attrs, span } => {
                let (checked, ty) = self.expression(expr, None)?;
                let block_expr = match ty {
                    Type::Block | Type::Never => checked,
                    Type::Inline => Self::call_notist_slot(
                        DeclId::NOTIST_PARA,
                        Vec::new(),
                        Vec::new(),
                        checked,
                        *span,
                    ),
                    other => {
                        return Err((
                            expr.span,
                            TypeError::Mismatch {
                                expected: Type::Block,
                                actual: other,
                            },
                        ));
                    }
                };
                (block_expr, attrs)
            }
        };
        let checked_attrs = self.check_attr_exprs(attrs)?;
        if checked_attrs.is_empty() {
            Ok(base)
        } else {
            Ok(M::AttachAttrs(Box::new(base), checked_attrs))
        }
    }

    fn check_binary(
        &mut self,
        op: BinaryOp,
        left: &'a Expr,
        right: &'a Expr,
        span: Span,
    ) -> Result<(ModuleExpr, ModuleExpr, Type), (Span, TypeError)> {
        match op {
            BinaryOp::Or | BinaryOp::And => {
                let checked_left = self.expect_expr(left, &Type::Bool)?;
                let checked_right = self.expect_expr(right, &Type::Bool)?;
                Ok((checked_left, checked_right, Type::Bool))
            }
            BinaryOp::Eq | BinaryOp::Ne => {
                let (checked_left, left_ty) = self.expression(left, None)?;
                let (checked_right, right_ty) = self.expression(right, None)?;
                if !supports_equality(&left_ty) {
                    return Err((
                        span,
                        TypeError::UnsupportedBinaryOp {
                            op,
                            left: left_ty,
                            right: right_ty,
                        },
                    ));
                }
                expect(&left_ty, right_ty, right.span)?;
                Ok((checked_left, checked_right, Type::Bool))
            }
            BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                let (checked_left, left_ty) = self.expression(left, None)?;
                let (checked_right, right_ty) = self.expression(right, None)?;
                let supported = matches!(left_ty, Type::Int | Type::Float | Type::String);
                if !supported {
                    return Err((
                        span,
                        TypeError::UnsupportedBinaryOp {
                            op,
                            left: left_ty,
                            right: right_ty,
                        },
                    ));
                }
                expect(&left_ty, right_ty, right.span)?;
                Ok((checked_left, checked_right, Type::Bool))
            }
            BinaryOp::Add => {
                let (checked_left, left_ty) = self.expression(left, None)?;
                let (checked_right, right_ty) = self.expression(right, None)?;
                let supported = matches!(
                    left_ty,
                    Type::Int
                        | Type::Float
                        | Type::String
                        | Type::Inline
                        | Type::Block
                        | Type::List(_)
                );
                if !supported {
                    return Err((
                        span,
                        TypeError::UnsupportedBinaryOp {
                            op,
                            left: left_ty,
                            right: right_ty,
                        },
                    ));
                }
                expect(&left_ty, right_ty, right.span)?;
                Ok((checked_left, checked_right, left_ty))
            }
            BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => {
                let (checked_left, left_ty) = self.expression(left, None)?;
                let (checked_right, right_ty) = self.expression(right, None)?;
                let supported = matches!(left_ty, Type::Int | Type::Float);
                if !supported {
                    return Err((
                        span,
                        TypeError::UnsupportedBinaryOp {
                            op,
                            left: left_ty,
                            right: right_ty,
                        },
                    ));
                }
                expect(&left_ty, right_ty, right.span)?;
                Ok((checked_left, checked_right, left_ty))
            }
        }
    }

    fn expect_expr(
        &mut self,
        expr: &'a Expr,
        expected: &Type,
    ) -> Result<ModuleExpr, (Span, TypeError)> {
        let resolved = self.resolve_ty(expected);
        let (checked, actual) = self.expression(expr, Some(&resolved))?;
        expect(&resolved, actual, expr.span)?;
        Ok(checked)
    }
}

fn supports_equality(ty: &Type) -> bool {
    match ty {
        Type::Unit
        | Type::Bool
        | Type::Int
        | Type::Float
        | Type::String
        | Type::Path
        | Type::Inline
        | Type::Block
        | Type::Data
        | Type::Struct(_) => true,
        Type::List(elem) => supports_equality(elem),
        Type::Never | Type::Param(_) | Type::Named(_) | Type::Function(_, _) => false,
    }
}

fn expect(expected: &Type, actual: Type, span: Span) -> Result<(), (Span, TypeError)> {
    if actual == Type::Never || *expected == actual {
        Ok(())
    } else {
        Err((
            span,
            TypeError::Mismatch {
                expected: expected.clone(),
                actual,
            },
        ))
    }
}

pub(crate) enum SignatureMismatch {
    TypeArity { expected: usize, actual: usize },
    TypeParamDefault { param_index: usize },
    ValueDefaults { expected: usize, actual: usize },
    Signature { expected: String, actual: String },
    WhereClause,
}

fn format_sig_types(params: &[Type], default_slot: Option<&Type>, returns: &Type) -> String {
    let ps = params.iter().map(format_type).collect::<Vec<_>>().join(", ");
    match default_slot {
        Some(slot) => format!("fn({ps})[{}] -> {}", format_type(slot), format_type(returns)),
        None => format!("fn({ps}) -> {}", format_type(returns)),
    }
}

fn substitute_where(expr: &WhereExpr, params: &[String], args: &[Type]) -> WhereExpr {
    let kind = match &expr.kind {
        WhereExprKind::Bool(b) => WhereExprKind::Bool(*b),
        WhereExprKind::TypeEq(a, b) => WhereExprKind::TypeEq(
            substitute_type(a, params, args),
            substitute_type(b, params, args),
        ),
        WhereExprKind::TypeNe(a, b) => WhereExprKind::TypeNe(
            substitute_type(a, params, args),
            substitute_type(b, params, args),
        ),
        WhereExprKind::Not(inner) => {
            WhereExprKind::Not(Box::new(substitute_where(inner, params, args)))
        }
        WhereExprKind::And(a, b) => WhereExprKind::And(
            Box::new(substitute_where(a, params, args)),
            Box::new(substitute_where(b, params, args)),
        ),
        WhereExprKind::Or(a, b) => WhereExprKind::Or(
            Box::new(substitute_where(a, params, args)),
            Box::new(substitute_where(b, params, args)),
        ),
    };
    WhereExpr::new(kind, expr.span)
}

fn where_structurally_eq(a: &WhereExpr, b: &WhereExpr) -> bool {
    match (&a.kind, &b.kind) {
        (WhereExprKind::Bool(x), WhereExprKind::Bool(y)) => x == y,
        (WhereExprKind::TypeEq(a1, a2), WhereExprKind::TypeEq(b1, b2))
        | (WhereExprKind::TypeNe(a1, a2), WhereExprKind::TypeNe(b1, b2)) => {
            (a1 == b1 && a2 == b2) || (a1 == b2 && a2 == b1)
        }
        (WhereExprKind::Not(x), WhereExprKind::Not(y)) => where_structurally_eq(x, y),
        (WhereExprKind::And(a1, a2), WhereExprKind::And(b1, b2))
        | (WhereExprKind::Or(a1, a2), WhereExprKind::Or(b1, b2)) => {
            (where_structurally_eq(a1, b1) && where_structurally_eq(a2, b2))
                || (where_structurally_eq(a1, b2) && where_structurally_eq(a2, b1))
        }
        _ => false,
    }
}

fn collect_where_concrete_types(expr: &WhereExpr, out: &mut Vec<Type>) {
    let mut push_if_concrete = |ty: &Type| {
        if !contains_param(ty) && !out.contains(ty) {
            out.push(ty.clone());
        }
    };
    match &expr.kind {
        WhereExprKind::Bool(_) => {}
        WhereExprKind::TypeEq(a, b) | WhereExprKind::TypeNe(a, b) => {
            push_if_concrete(a);
            push_if_concrete(b);
        }
        WhereExprKind::Not(inner) => collect_where_concrete_types(inner, out),
        WhereExprKind::And(a, b) | WhereExprKind::Or(a, b) => {
            collect_where_concrete_types(a, out);
            collect_where_concrete_types(b, out);
        }
    }
}

fn where_implies(from_w: &WhereExpr, to_w: &WhereExpr, params: &[String]) -> bool {
    if where_structurally_eq(from_w, to_w) {
        return true;
    }
    if params.len() > 3 {
        return false;
    }
    let mut candidates = vec![
        Type::Inline,
        Type::Block,
        Type::Int,
        Type::Float,
        Type::Bool,
        Type::String,
        Type::Path,
        Type::Unit,
        Type::Data,
        Type::List(Box::new(Type::Never)),
    ];
    collect_where_concrete_types(from_w, &mut candidates);
    collect_where_concrete_types(to_w, &mut candidates);

    fn check_tuples(
        from_w: &WhereExpr,
        to_w: &WhereExpr,
        params: &[String],
        candidates: &[Type],
        current: &mut Vec<Type>,
    ) -> bool {
        if current.len() == params.len() {
            if eval_where(from_w, params, current) == Some(true) {
                return eval_where(to_w, params, current) == Some(true);
            }
            return true;
        }
        for c in candidates {
            current.push(c.clone());
            let ok = check_tuples(from_w, to_w, params, candidates, current);
            current.pop();
            if !ok {
                return false;
            }
        }
        true
    }

    let mut scratch = Vec::with_capacity(params.len());
    check_tuples(from_w, to_w, params, &candidates, &mut scratch)
}

pub(crate) fn validate_replacement_signatures(
    from_sig: &FunctionSig,
    to_sig: &FunctionSig,
) -> Result<(), SignatureMismatch> {
    if from_sig.type_params.len() != to_sig.type_params.len() {
        return Err(SignatureMismatch::TypeArity {
            expected: from_sig.type_params.len(),
            actual: to_sig.type_params.len(),
        });
    }
    let rename_args: Vec<Type> = from_sig
        .type_params
        .iter()
        .map(|name| Type::Param(name.clone()))
        .collect();

    for (idx, (from_def, to_def)) in from_sig
        .type_param_defaults
        .iter()
        .zip(&to_sig.type_param_defaults)
        .enumerate()
    {
        let mapped_to = to_def
            .as_ref()
            .map(|t| substitute_type(t, &to_sig.type_params, &rename_args));
        if *from_def != mapped_to {
            return Err(SignatureMismatch::TypeParamDefault { param_index: idx });
        }
    }

    if from_sig.required != to_sig.required
        || from_sig.default_slot_required != to_sig.default_slot_required
    {
        return Err(SignatureMismatch::ValueDefaults {
            expected: from_sig.required + usize::from(from_sig.default_slot_required),
            actual: to_sig.required + usize::from(to_sig.default_slot_required),
        });
    }

    let mapped_to_params: Vec<Type> = to_sig
        .parameters
        .iter()
        .map(|p| substitute_type(p, &to_sig.type_params, &rename_args))
        .collect();
    let mapped_to_slot = to_sig
        .default_slot
        .as_ref()
        .map(|s| substitute_type(s, &to_sig.type_params, &rename_args));
    let mapped_to_ret = substitute_type(&to_sig.returns, &to_sig.type_params, &rename_args);
    if from_sig.parameters != mapped_to_params
        || from_sig.default_slot != mapped_to_slot
        || from_sig.returns != mapped_to_ret
    {
        return Err(SignatureMismatch::Signature {
            expected: format_sig_types(
                &from_sig.parameters,
                from_sig.default_slot.as_ref(),
                &from_sig.returns,
            ),
            actual: format_sig_types(
                &mapped_to_params,
                mapped_to_slot.as_ref(),
                &mapped_to_ret,
            ),
        });
    }

    if let Some(to_w) = &to_sig.where_clause {
        let Some(from_w) = &from_sig.where_clause else {
            return Err(SignatureMismatch::WhereClause);
        };
        let mapped_to_w = substitute_where(to_w, &to_sig.type_params, &rename_args);
        if !where_implies(from_w, &mapped_to_w, &from_sig.type_params) {
            return Err(SignatureMismatch::WhereClause);
        }
    }

    Ok(())
}

fn find_member_span(source: &str, after_offset: u32, member: &str) -> Option<Span> {
    let start_search = after_offset as usize;
    let rest = source.get(start_search..)?;
    let dot_rel = rest.find('.')?;
    let after_dot = rest.get(dot_rel + 1..)?;
    let ws = after_dot
        .bytes()
        .take_while(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
        .count();
    if after_dot.get(ws..).is_some_and(|s| s.starts_with(member)) {
        let start = start_search + dot_rel + 1 + ws;
        let end = start + member.len();
        Some(Span::new(start as u32, end as u32))
    } else {
        None
    }
}

fn find_let_name_span(source: &str, let_start: u32, name: &str) -> Option<Span> {
    let start_search = let_start as usize;
    let rest = source.get(start_search..)?.strip_prefix("let")?;
    let ws = rest
        .bytes()
        .take_while(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
        .count();
    if rest.get(ws..).is_some_and(|s| s.starts_with(name)) {
        let start = start_search + 3 + ws;
        let end = start + name.len();
        Some(Span::new(start as u32, end as u32))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{Span, find_let_name_span, find_member_span, short_module_name};

    #[test]
    fn short_module_name_formats_package_and_relative_paths() {
        assert_eq!(short_module_name("__Notist/components/lib.not"), Some("components"));
        assert_eq!(short_module_name("path+__Notist/components#lib.not"), Some("components"));
        assert_eq!(short_module_name("path+packages/slides#lib.not"), Some("slides"));
        assert_eq!(
            short_module_name("git+https://github.com/AzurIce/notist#slides/lib.not"),
            Some("slides")
        );
        assert_eq!(short_module_name("slides.not"), Some("slides"));
        assert_eq!(short_module_name("pair.not"), Some("pair"));
        assert_eq!(short_module_name("<root>"), None);
    }

    #[test]
    fn find_member_and_let_name_span_never_panic_on_non_char_boundaries() {
        // Contains 3-byte full-width paren `（`, 3-byte CJK `汉`, and 4-byte emoji `🦀`.
        let member_src = "（中文🦀）#ui.label()";
        let paren_start = member_src.find('（').unwrap();
        let cjk_start = member_src.find('中').unwrap();
        let emoji_start = member_src.find('🦀').unwrap();

        // Interior bytes of multi-byte UTF-8 chars and out-of-bounds offsets must return None.
        assert_eq!(find_member_span(member_src, (paren_start + 1) as u32, "label"), None);
        assert_eq!(find_member_span(member_src, (paren_start + 2) as u32, "label"), None);
        assert_eq!(find_member_span(member_src, (cjk_start + 1) as u32, "label"), None);
        assert_eq!(find_member_span(member_src, (emoji_start + 1) as u32, "label"), None);
        assert_eq!(find_member_span(member_src, (emoji_start + 2) as u32, "label"), None);
        assert_eq!(find_member_span(member_src, (emoji_start + 3) as u32, "label"), None);
        assert_eq!(find_member_span(member_src, (member_src.len() + 10) as u32, "label"), None);

        // Exact char boundary right after `ui` finds `label`.
        let after_ui = (member_src.find("ui").unwrap() + 2) as u32;
        let label_start = member_src.find("label").unwrap() as u32;
        assert_eq!(
            find_member_span(member_src, after_ui, "label"),
            Some(Span::new(label_start, label_start + 5))
        );

        let let_src = "/* （注释🦀） */ let x = 1;";
        let lparen = let_src.find('（').unwrap();
        let lemoji = let_src.find('🦀').unwrap();
        assert_eq!(find_let_name_span(let_src, (lparen + 1) as u32, "x"), None);
        assert_eq!(find_let_name_span(let_src, (lemoji + 2) as u32, "x"), None);
        assert_eq!(find_let_name_span(let_src, (let_src.len() + 5) as u32, "x"), None);

        let let_start = let_src.find("let").unwrap() as u32;
        let x_start = let_src.find(" x").unwrap() as u32 + 1;
        assert_eq!(
            find_let_name_span(let_src, let_start, "x"),
            Some(Span::new(x_start, x_start + 1))
        );
    }
}
