use crate::ast::{BinaryOp, Span, Type, UnaryOp};
use crate::builtin::BuiltinFn;
use crate::check::{
    CheckedExpr, CheckedFunction, CheckedProgram, FunctionId, StructSigKind, format_type,
};
use crate::content::{Attrs, Block, BlockKind, CustomNode, CustomValue, Inline, InlineKind};
use crate::data::{Data, DataHost, NoDataHost, StructFields, StructValue, TypeId};
use crate::package::{PackageId, PackageImportContext};
use crate::path::{ResourcePath, ResourceRoot};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub enum Value {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(Arc<str>),
    Path(ResourcePath),
    Inline(Inline),
    Block(Block),
    Data(Data),
    Struct(Arc<StructValue>),
    List(Arc<[Value]>),
    Function(FunctionValue),
    Builtin(BuiltinFn, Span),
}

impl From<()> for Value {
    fn from(_: ()) -> Self {
        Self::Unit
    }
}

impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}

impl From<i64> for Value {
    fn from(v: i64) -> Self {
        Self::Int(v)
    }
}

impl From<i32> for Value {
    fn from(v: i32) -> Self {
        Self::Int(i64::from(v))
    }
}

impl From<f64> for Value {
    fn from(v: f64) -> Self {
        Self::Float(v)
    }
}

impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Self::String(Arc::from(v))
    }
}

impl From<String> for Value {
    fn from(v: String) -> Self {
        Self::String(Arc::from(v))
    }
}

impl From<Arc<str>> for Value {
    fn from(v: Arc<str>) -> Self {
        Self::String(v)
    }
}

impl From<ResourcePath> for Value {
    fn from(v: ResourcePath) -> Self {
        Self::Path(v)
    }
}

impl From<Inline> for Value {
    fn from(v: Inline) -> Self {
        Self::Inline(v)
    }
}

impl From<Block> for Value {
    fn from(v: Block) -> Self {
        Self::Block(v)
    }
}

impl From<Data> for Value {
    fn from(v: Data) -> Self {
        Self::Data(v)
    }
}

impl From<StructValue> for Value {
    fn from(v: StructValue) -> Self {
        Self::Struct(Arc::new(v))
    }
}

impl<T: Into<Value>> From<Vec<T>> for Value {
    fn from(items: Vec<T>) -> Self {
        Self::List(items.into_iter().map(Into::into).collect::<Vec<_>>().into())
    }
}

impl TryFrom<Value> for () {
    type Error = ExecutionError;
    fn try_from(value: Value) -> Result<Self, Self::Error> {
        match value {
            Value::Unit => Ok(()),
            other => Err(ExecutionError::InvalidReturnType {
                expected: "Unit".into(),
                actual: value_type_name(&other),
            }),
        }
    }
}

impl TryFrom<Value> for bool {
    type Error = ExecutionError;
    fn try_from(value: Value) -> Result<Self, Self::Error> {
        match value {
            Value::Bool(v) => Ok(v),
            other => Err(ExecutionError::InvalidReturnType {
                expected: "Bool".into(),
                actual: value_type_name(&other),
            }),
        }
    }
}

impl TryFrom<Value> for i64 {
    type Error = ExecutionError;
    fn try_from(value: Value) -> Result<Self, Self::Error> {
        match value {
            Value::Int(v) => Ok(v),
            other => Err(ExecutionError::InvalidReturnType {
                expected: "Int".into(),
                actual: value_type_name(&other),
            }),
        }
    }
}

impl TryFrom<Value> for f64 {
    type Error = ExecutionError;
    fn try_from(value: Value) -> Result<Self, Self::Error> {
        match value {
            Value::Float(v) => Ok(v),
            other => Err(ExecutionError::InvalidReturnType {
                expected: "Float".into(),
                actual: value_type_name(&other),
            }),
        }
    }
}

impl TryFrom<Value> for String {
    type Error = ExecutionError;
    fn try_from(value: Value) -> Result<Self, Self::Error> {
        match value {
            Value::String(v) => Ok(v.to_string()),
            other => Err(ExecutionError::InvalidReturnType {
                expected: "String".into(),
                actual: value_type_name(&other),
            }),
        }
    }
}

impl TryFrom<Value> for Arc<str> {
    type Error = ExecutionError;
    fn try_from(value: Value) -> Result<Self, Self::Error> {
        match value {
            Value::String(v) => Ok(v),
            other => Err(ExecutionError::InvalidReturnType {
                expected: "String".into(),
                actual: value_type_name(&other),
            }),
        }
    }
}

impl TryFrom<Value> for ResourcePath {
    type Error = ExecutionError;
    fn try_from(value: Value) -> Result<Self, Self::Error> {
        match value {
            Value::Path(v) => Ok(v),
            other => Err(ExecutionError::InvalidReturnType {
                expected: "Path".into(),
                actual: value_type_name(&other),
            }),
        }
    }
}

impl TryFrom<Value> for Inline {
    type Error = ExecutionError;
    fn try_from(value: Value) -> Result<Self, Self::Error> {
        match value {
            Value::Inline(v) => Ok(v),
            other => Err(ExecutionError::InvalidReturnType {
                expected: "Inline".into(),
                actual: value_type_name(&other),
            }),
        }
    }
}

impl TryFrom<Value> for Block {
    type Error = ExecutionError;
    fn try_from(value: Value) -> Result<Self, Self::Error> {
        match value {
            Value::Block(v) => Ok(v),
            other => Err(ExecutionError::InvalidReturnType {
                expected: "Block".into(),
                actual: value_type_name(&other),
            }),
        }
    }
}

impl TryFrom<Value> for Data {
    type Error = ExecutionError;
    fn try_from(value: Value) -> Result<Self, Self::Error> {
        match value {
            Value::Data(v) => Ok(v),
            other => Err(ExecutionError::InvalidReturnType {
                expected: "Data".into(),
                actual: value_type_name(&other),
            }),
        }
    }
}

impl TryFrom<Value> for StructValue {
    type Error = ExecutionError;
    fn try_from(value: Value) -> Result<Self, Self::Error> {
        match value {
            Value::Struct(v) => Ok((*v).clone()),
            other => Err(ExecutionError::InvalidReturnType {
                expected: "Struct".into(),
                actual: value_type_name(&other),
            }),
        }
    }
}

impl<T: TryFrom<Value, Error = ExecutionError>> TryFrom<Value> for Vec<T> {
    type Error = ExecutionError;
    fn try_from(value: Value) -> Result<Self, Self::Error> {
        match value {
            Value::List(items) => items.iter().cloned().map(T::try_from).collect(),
            other => Err(ExecutionError::InvalidReturnType {
                expected: "List<_>".into(),
                actual: value_type_name(&other),
            }),
        }
    }
}

/// Ergonomic argument conversion for calling Notist functions from Rust hosts.
/// Implemented for `()`, tuples up to 8 elements, `Vec<Value>`, and `&[Value]`.
pub trait IntoArgs {
    fn into_args(self) -> Vec<Value>;
}

impl IntoArgs for () {
    fn into_args(self) -> Vec<Value> {
        Vec::new()
    }
}

impl IntoArgs for Vec<Value> {
    fn into_args(self) -> Vec<Value> {
        self
    }
}

impl IntoArgs for &[Value] {
    fn into_args(self) -> Vec<Value> {
        self.to_vec()
    }
}

impl<const N: usize> IntoArgs for [Value; N] {
    fn into_args(self) -> Vec<Value> {
        self.into_iter().collect()
    }
}

macro_rules! impl_into_args_tuple {
    ($(($($name:ident : $idx:tt),+)),+ $(,)?) => {
        $(
            impl<$($name: Into<Value>),+> IntoArgs for ($($name,)+) {
                fn into_args(self) -> Vec<Value> {
                    vec![$(self.$idx.into()),+]
                }
            }
        )+
    };
}

impl_into_args_tuple!(
    (A: 0),
    (A: 0, B: 1),
    (A: 0, B: 1, C: 2),
    (A: 0, B: 1, C: 2, D: 3),
    (A: 0, B: 1, C: 2, D: 3, E: 4),
    (A: 0, B: 1, C: 2, D: 3, E: 4, F: 5),
    (A: 0, B: 1, C: 2, D: 3, E: 4, F: 5, G: 6),
    (A: 0, B: 1, C: 2, D: 3, E: 4, F: 5, G: 6, H: 7),
);

/// Configurable execution safety limits for sandboxed evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EvalLimits {
    pub max_call_depth: usize,
    pub max_steps: Option<usize>,
}

impl Default for EvalLimits {
    fn default() -> Self {
        Self {
            max_call_depth: 64,
            max_steps: None,
        }
    }
}

/// An opaque function reference local to the program that produced it.
#[derive(Debug, Clone, Copy)]
pub struct FunctionValue(FunctionId);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutionError {
    UnknownEntry(String),
    EntryRequiresArguments(usize),
    InvalidArgumentCount {
        required: usize,
        max: usize,
        actual: usize,
    },
    InvalidArgumentType {
        index: usize,
        expected: String,
        actual: String,
    },
    InvalidReturnType {
        expected: String,
        actual: String,
    },
    ConstantCycle(String),
    CallDepthExceeded,
    StepLimitExceeded,
    IntegerOverflow,
    DivisionByZero,
    InvalidPath {
        message: String,
        span: Span,
    },
    RuntimeTypeError(String),
    HostError(String),
    Panic(String),
}

impl fmt::Display for ExecutionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownEntry(name) => write!(f, "unknown entry `{name}`"),
            Self::EntryRequiresArguments(n) => {
                write!(f, "entry requires at least {n} argument(s)")
            }
            Self::InvalidArgumentCount {
                required,
                max,
                actual,
            } => {
                if required == max {
                    write!(f, "expected {max} argument(s), found {actual}")
                } else {
                    write!(f, "expected {required}..={max} argument(s), found {actual}")
                }
            }
            Self::InvalidArgumentType {
                index,
                expected,
                actual,
            } => write!(
                f,
                "argument #{index} type mismatch: expected `{expected}`, found `{actual}`"
            ),
            Self::InvalidReturnType { expected, actual } => write!(
                f,
                "return type mismatch: expected `{expected}`, found `{actual}`"
            ),
            Self::ConstantCycle(name) => write!(f, "cyclic constant dependency involving `{name}`"),
            Self::CallDepthExceeded => f.write_str("maximum call depth exceeded"),
            Self::StepLimitExceeded => f.write_str("maximum evaluation step limit exceeded"),
            Self::IntegerOverflow => f.write_str("integer arithmetic overflow"),
            Self::DivisionByZero => f.write_str("division by zero"),
            Self::InvalidPath { message, .. } => write!(f, "invalid path: {message}"),
            Self::RuntimeTypeError(msg) => write!(f, "runtime type error: {msg}"),
            Self::HostError(msg) => write!(f, "host error: {msg}"),
            Self::Panic(msg) => write!(f, "panic: {msg}"),
        }
    }
}

impl std::error::Error for ExecutionError {}

/// Typed conversion from a runtime [`Value`] returned by `call` / `eval_expr`.
/// Implemented for [`Value`] itself (pass-through) as well as concrete Rust
/// scalar, list, JSON, and Content types (`Inline`, `Block`).
pub trait FromValue: Sized {
    fn from_value(value: Value) -> Result<Self, ExecutionError>;
}

impl FromValue for Value {
    fn from_value(value: Value) -> Result<Self, ExecutionError> {
        Ok(value)
    }
}

macro_rules! impl_from_value_via_try_from {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl FromValue for $ty {
                fn from_value(value: Value) -> Result<Self, ExecutionError> {
                    Self::try_from(value)
                }
            }
        )+
    };
}

impl_from_value_via_try_from!(
    (),
    bool,
    i64,
    f64,
    String,
    Arc<str>,
    ResourcePath,
    Inline,
    Block,
    Data,
    StructValue
);

impl<T: FromValue> FromValue for Vec<T> {
    fn from_value(value: Value) -> Result<Self, ExecutionError> {
        match value {
            Value::List(items) => items.iter().cloned().map(T::from_value).collect(),
            other => Err(ExecutionError::InvalidReturnType {
                expected: "List<_>".into(),
                actual: value_type_name(&other),
            }),
        }
    }
}

struct EvalCtx<'a> {
    shared_functions: &'a [CheckedFunction],
    extra_functions: &'a [CheckedFunction],
    struct_schemas: &'a HashMap<TypeId, StructSigKind>,
    host: &'a dyn DataHost,
    package_context: Option<&'a PackageImportContext>,
    limits: EvalLimits,
    constants: RefCell<HashMap<usize, Option<Value>>>,
    steps: Cell<usize>,
}

fn read_package_text(
    package_context: Option<&PackageImportContext>,
    pkg_id: &PackageId,
    rel: &str,
) -> Result<Arc<str>, String> {
    let Some(ctx) = package_context else {
        return Err(format!(
            "cannot read `{pkg_id}/{rel}`: no package file tree available"
        ));
    };
    ctx.read_package_str(pkg_id, rel)
}

impl<'a> EvalCtx<'a> {
    #[inline]
    fn function(&self, id: FunctionId) -> &'a CheckedFunction {
        if id.0 < self.shared_functions.len() {
            &self.shared_functions[id.0]
        } else {
            &self.extra_functions[id.0 - self.shared_functions.len()]
        }
    }

    #[inline]
    fn tick(&self) -> Result<(), ExecutionError> {
        if let Some(max) = self.limits.max_steps {
            let next = self.steps.get() + 1;
            if next > max {
                return Err(ExecutionError::StepLimitExceeded);
            }
            self.steps.set(next);
        }
        Ok(())
    }
}

pub(crate) fn eval_expr_with_shared_limits(
    shared_functions: &[CheckedFunction],
    extra_functions: &[CheckedFunction],
    struct_schemas: &HashMap<TypeId, StructSigKind>,
    body: &CheckedExpr,
    _doc_path: &str,
    host: &dyn DataHost,
    package_context: Option<&PackageImportContext>,
    limits: EvalLimits,
) -> Result<Value, ExecutionError> {
    let ctx = EvalCtx {
        shared_functions,
        extra_functions,
        struct_schemas,
        host,
        package_context,
        limits,
        constants: Default::default(),
        steps: Cell::new(0),
    };
    evaluate(&ctx, body, &mut Vec::new(), 0, 1, Span::DUMMY)
}

impl CheckedProgram {
    /// Execute an entry with no required arguments in a fresh session without an external data host.
    pub fn run(&self, entry: &str) -> Result<Value, ExecutionError> {
        self.run_with_host(entry, "", &NoDataHost)
    }

    /// Execute an entry with no required arguments using a read-only external `DataHost`.
    pub fn run_with_host(
        &self,
        entry: &str,
        doc_path: &str,
        host: &dyn DataHost,
    ) -> Result<Value, ExecutionError> {
        let id = *self
            .function_names
            .get(entry)
            .ok_or_else(|| ExecutionError::UnknownEntry(entry.into()))?;
        let function = &self.functions[id.0];
        let slot_required =
            function.default_slot.is_some() && function.default_slot_default.is_none();
        let min_required = function.required + usize::from(slot_required);
        if min_required != 0 {
            return Err(ExecutionError::EntryRequiresArguments(min_required));
        }
        self.call_with_host(entry, &[], doc_path, host)
    }

    /// Invoke an entry with explicit runtime arguments in a fresh session without an external data host.
    pub fn call(&self, entry: &str, args: &[Value]) -> Result<Value, ExecutionError> {
        self.call_with_host(entry, args, "", &NoDataHost)
    }

    /// Invoke an entry with explicit runtime arguments and a read-only external `DataHost`.
    pub fn call_with_host(
        &self,
        entry: &str,
        args: &[Value],
        doc_path: &str,
        host: &dyn DataHost,
    ) -> Result<Value, ExecutionError> {
        self.call_with_options(entry, args, doc_path, host, EvalLimits::default())
    }

    /// Invoke an entry with explicit runtime arguments, `DataHost`, and sandbox [`EvalLimits`].
    ///
    /// Validates argument count (honoring default parameters) and checks every
    /// argument's runtime value against the function's statically checked parameter types.
    pub fn call_with_options(
        &self,
        entry: &str,
        args: &[Value],
        _doc_path: &str,
        host: &dyn DataHost,
        limits: EvalLimits,
    ) -> Result<Value, ExecutionError> {
        let id = *self
            .function_names
            .get(entry)
            .ok_or_else(|| ExecutionError::UnknownEntry(entry.into()))?;
        let function = &self.functions[id.0];
        let reg_len = function.params.len();
        let has_slot = function.default_slot.is_some();
        let slot_required = has_slot && function.default_slot_default.is_none();
        let max_args = reg_len + usize::from(has_slot);
        let min_args = if slot_required && function.required == reg_len {
            reg_len + 1
        } else {
            function.required
        };
        let (reg_args, slot_arg) = if has_slot && args.len() == reg_len + 1 {
            (&args[..reg_len], Some(&args[reg_len]))
        } else if args.len() < function.required || args.len() > reg_len || slot_required {
            return Err(ExecutionError::InvalidArgumentCount {
                required: min_args,
                max: max_args,
                actual: args.len(),
            });
        } else {
            (args, None)
        };
        let mut normalized_reg_args = Vec::with_capacity(reg_args.len());
        for (index, (arg, expected_ty)) in reg_args.iter().zip(&function.params).enumerate() {
            match validate_and_normalize_value(arg, expected_ty, &self.functions, &self.struct_schemas)
            {
                Ok(val) => normalized_reg_args.push(val),
                Err(reason) => {
                    return Err(ExecutionError::InvalidArgumentType {
                        index,
                        expected: format_type(expected_ty),
                        actual: reason,
                    });
                }
            }
        }
        let normalized_slot_arg = if let (Some(arg), Some(expected_ty)) =
            (slot_arg, &function.default_slot)
        {
            match validate_and_normalize_value(arg, expected_ty, &self.functions, &self.struct_schemas)
            {
                Ok(val) => Some(val),
                Err(reason) => {
                    return Err(ExecutionError::InvalidArgumentType {
                        index: reg_len,
                        expected: format_type(expected_ty),
                        actual: reason,
                    });
                }
            }
        } else {
            None
        };
        let ctx = EvalCtx {
            shared_functions: &self.functions,
            extra_functions: &[],
            struct_schemas: &self.struct_schemas,
            host,
            package_context: self.package_context.as_deref(),
            limits,
            constants: Default::default(),
            steps: Cell::new(0),
        };
        call_value(
            &ctx,
            Value::Function(FunctionValue(id)),
            normalized_reg_args,
            normalized_slot_arg,
            &mut Vec::new(),
            0,
            Span::DUMMY,
        )
    }
}

/// Validate a cross-boundary `StructValue` against its declared schema:
/// checks `TypeId`, struct kind (`Unit`/`Tuple`/`Named`), field count,
/// duplicate/unknown/missing fields, nested field types, and reorders `Named`
/// fields into canonical declaration order.
fn validate_and_normalize_struct(
    sv: &StructValue,
    expected_tid: Option<&TypeId>,
    struct_schemas: &HashMap<TypeId, StructSigKind>,
) -> Result<StructValue, String> {
    if let Some(tid) = expected_tid
        && &sv.type_id != tid
    {
        return Err(format!(
            "struct `{}` (expected `{}`)",
            sv.type_id, tid
        ));
    }
    let Some(schema) = struct_schemas.get(&sv.type_id) else {
        if expected_tid.is_some() {
            return Err(format!("unknown struct type `{}`", sv.type_id));
        }
        // Unknown struct inside dynamic `Data`: still recursively validate nested structs if known.
        let fields = match &sv.fields {
            StructFields::Unit => StructFields::Unit,
            StructFields::Tuple(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items.iter() {
                    out.push(validate_and_normalize_dynamic_data(item, struct_schemas)?);
                }
                StructFields::Tuple(Arc::from(out))
            }
            StructFields::Named(entries) => {
                let mut seen = HashSet::with_capacity(entries.len());
                let mut out = Vec::with_capacity(entries.len());
                for (k, v) in entries.iter() {
                    if !seen.insert(k.as_ref()) {
                        return Err(format!(
                            "duplicate field `{k}` in struct `{}`",
                            sv.type_id
                        ));
                    }
                    out.push((
                        Arc::clone(k),
                        validate_and_normalize_dynamic_data(v, struct_schemas)?,
                    ));
                }
                StructFields::Named(Arc::from(out))
            }
        };
        return Ok(StructValue {
            type_id: sv.type_id.clone(),
            fields,
        });
    };

    match (schema, &sv.fields) {
        (StructSigKind::Unit, StructFields::Unit) => Ok(StructValue::unit(sv.type_id.clone())),
        (StructSigKind::Unit, _) => Err(format!(
            "struct `{}` expects unit fields, found non-unit payload",
            sv.type_id
        )),
        (StructSigKind::Tuple { fields: expected_tys, .. }, StructFields::Tuple(items)) => {
            if items.len() != expected_tys.len() {
                return Err(format!(
                    "tuple struct `{}` expects {} field(s), found {}",
                    sv.type_id,
                    expected_tys.len(),
                    items.len()
                ));
            }
            let mut out = Vec::with_capacity(items.len());
            for (idx, (item, expected_ty)) in items.iter().zip(expected_tys).enumerate() {
                let normalized =
                    validate_and_normalize_data(item, expected_ty, struct_schemas).map_err(
                        |err| {
                            format!(
                                "tuple struct `{}` field `.{idx}` invalid: {err}",
                                sv.type_id
                            )
                        },
                    )?;
                out.push(normalized);
            }
            Ok(StructValue::tuple(sv.type_id.clone(), out))
        }
        (StructSigKind::Tuple { .. }, _) => Err(format!(
            "struct `{}` expects tuple fields, found different payload kind",
            sv.type_id
        )),
        (StructSigKind::Named { fields: expected_fields }, StructFields::Named(entries)) => {
            let mut by_name: HashMap<&str, &Data> = HashMap::with_capacity(entries.len());
            for (k, v) in entries.iter() {
                if by_name.insert(k.as_ref(), v).is_some() {
                    return Err(format!(
                        "duplicate field `{k}` in struct `{}`",
                        sv.type_id
                    ));
                }
            }
            for (k, _) in entries.iter() {
                if !expected_fields.iter().any(|(name, _, _)| name == k.as_ref()) {
                    return Err(format!(
                        "unknown field `{k}` in struct `{}`",
                        sv.type_id
                    ));
                }
            }
            let mut ordered = Vec::with_capacity(expected_fields.len());
            for (field_name, field_ty, _) in expected_fields {
                let Some(raw_val) = by_name.get(field_name.as_str()) else {
                    return Err(format!(
                        "missing field `{field_name}` in struct `{}`",
                        sv.type_id
                    ));
                };
                let normalized =
                    validate_and_normalize_data(raw_val, field_ty, struct_schemas).map_err(
                        |err| {
                            format!(
                                "struct `{}` field `{field_name}` invalid: {err}",
                                sv.type_id
                            )
                        },
                    )?;
                ordered.push((Arc::from(field_name.as_str()), normalized));
            }
            Ok(StructValue::named(sv.type_id.clone(), ordered))
        }
        (StructSigKind::Named { .. }, _) => Err(format!(
            "struct `{}` expects named fields, found different payload kind",
            sv.type_id
        )),
    }
}

fn validate_and_normalize_dynamic_data(
    data: &Data,
    struct_schemas: &HashMap<TypeId, StructSigKind>,
) -> Result<Data, String> {
    match data {
        Data::Unit
        | Data::Bool(_)
        | Data::Int(_)
        | Data::Float(_)
        | Data::String(_)
        | Data::Path(_) => Ok(data.clone()),
        Data::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items.iter() {
                out.push(validate_and_normalize_dynamic_data(item, struct_schemas)?);
            }
            Ok(Data::List(Arc::from(out)))
        }
        Data::Dict(entries) => {
            let mut out = Vec::with_capacity(entries.len());
            for (k, v) in entries.iter() {
                out.push((
                    Arc::clone(k),
                    validate_and_normalize_dynamic_data(v, struct_schemas)?,
                ));
            }
            Ok(Data::dict(out))
        }
        Data::Struct(tid, fields) => {
            let sv = StructValue {
                type_id: tid.clone(),
                fields: fields.clone(),
            };
            Ok(validate_and_normalize_struct(&sv, None, struct_schemas)?.to_data())
        }
    }
}

fn validate_and_normalize_data(
    data: &Data,
    expected: &Type,
    struct_schemas: &HashMap<TypeId, StructSigKind>,
) -> Result<Data, String> {
    match (expected, data) {
        (Type::Data, _) => validate_and_normalize_dynamic_data(data, struct_schemas),
        (Type::Unit, Data::Unit)
        | (Type::Bool, Data::Bool(_))
        | (Type::Int, Data::Int(_))
        | (Type::Float, Data::Float(_))
        | (Type::String, Data::String(_))
        | (Type::Path, Data::Path(_)) => Ok(data.clone()),
        (Type::List(elem), Data::List(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items.iter() {
                out.push(validate_and_normalize_data(item, elem, struct_schemas)?);
            }
            Ok(Data::List(Arc::from(out)))
        }
        (Type::Struct(tid), Data::Struct(actual_tid, fields)) => {
            let sv = StructValue {
                type_id: actual_tid.clone(),
                fields: fields.clone(),
            };
            Ok(validate_and_normalize_struct(&sv, Some(tid), struct_schemas)?.to_data())
        }
        _ => Err(format!(
            "expected `{}`, found `{}`",
            format_type(expected),
            data_type_name(data)
        )),
    }
}

fn data_type_name(data: &Data) -> String {
    match data {
        Data::Unit => "Unit".into(),
        Data::Bool(_) => "Bool".into(),
        Data::Int(_) => "Int".into(),
        Data::Float(_) => "Float".into(),
        Data::String(_) => "String".into(),
        Data::Path(_) => "Path".into(),
        Data::List(_) => "List<_>".into(),
        Data::Dict(_) => "Data".into(),
        Data::Struct(tid, _) => tid.to_string(),
    }
}

fn validate_and_normalize_value(
    value: &Value,
    expected: &Type,
    functions: &[CheckedFunction],
    struct_schemas: &HashMap<TypeId, StructSigKind>,
) -> Result<Value, String> {
    match (expected, value) {
        (Type::Unit, Value::Unit)
        | (Type::Bool, Value::Bool(_))
        | (Type::Int, Value::Int(_))
        | (Type::Float, Value::Float(_))
        | (Type::String, Value::String(_))
        | (Type::Path, Value::Path(_))
        | (Type::Inline, Value::Inline(_))
        | (Type::Block, Value::Block(_)) => Ok(value.clone()),
        (Type::Data, Value::Data(d)) => {
            Ok(Value::Data(validate_and_normalize_dynamic_data(d, struct_schemas)?))
        }
        (Type::Struct(tid), Value::Struct(sv)) => {
            let normalized = validate_and_normalize_struct(sv, Some(tid), struct_schemas)?;
            Ok(Value::Struct(Arc::new(normalized)))
        }
        (Type::List(elem), Value::List(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items.iter() {
                match validate_and_normalize_value(item, elem, functions, struct_schemas) {
                    Ok(v) => out.push(v),
                    Err(reason) => {
                        if matches!(elem.as_ref(), Type::Struct(_)) {
                            return Err(reason);
                        }
                        return Err(value_type_name(value));
                    }
                }
            }
            Ok(Value::List(Arc::from(out)))
        }
        (Type::Function(params, ret), Value::Function(FunctionValue(id))) => {
            if functions.get(id.0).is_some_and(|f| {
                let mut all_params = f.params.clone();
                if let Some(slot) = &f.default_slot {
                    all_params.push(slot.clone());
                }
                all_params == *params && f.returns == **ret
            }) {
                Ok(value.clone())
            } else {
                Err(value_type_name(value))
            }
        }
        _ => Err(value_type_name(value)),
    }
}

fn value_type_name(value: &Value) -> String {
    match value {
        Value::Unit => "Unit".into(),
        Value::Bool(_) => "Bool".into(),
        Value::Int(_) => "Int".into(),
        Value::Float(_) => "Float".into(),
        Value::String(_) => "String".into(),
        Value::Path(_) => "Path".into(),
        Value::Inline(_) => "Inline".into(),
        Value::Block(_) => "Block".into(),
        Value::Data(_) => "Data".into(),
        Value::Struct(sv) => sv.type_id.name.to_string(),
        Value::List(_) => "List<_>".into(),
        Value::Function(_) | Value::Builtin(_, _) => "Function".into(),
    }
}

fn value_to_data(val: Value) -> Result<Data, ExecutionError> {
    match val {
        Value::Unit => Ok(Data::Unit),
        Value::Bool(b) => Ok(Data::Bool(b)),
        Value::Int(n) => Ok(Data::Int(n)),
        Value::Float(f) => Ok(Data::Float(f)),
        Value::String(s) => Ok(Data::String(s)),
        Value::Path(p) => Ok(Data::Path(p)),
        Value::Data(d) => Ok(d),
        Value::Struct(sv) => Ok(sv.to_data()),
        Value::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items.iter().cloned() {
                out.push(value_to_data(item)?);
            }
            Ok(Data::List(Arc::from(out)))
        }
        Value::Inline(_) | Value::Block(_) | Value::Function(_) | Value::Builtin(_, _) => {
            Err(ExecutionError::RuntimeTypeError(format!(
                "non-POD value of type `{}` cannot be converted to `Data`",
                value_type_name(&val)
            )))
        }
    }
}

fn data_to_typed_value(
    data: &Data,
    ty: &Type,
    struct_schemas: &HashMap<TypeId, StructSigKind>,
) -> Result<Value, ExecutionError> {
    match ty {
        Type::Data => Ok(Value::Data(data.clone())),
        Type::Unit => match data {
            Data::Unit => Ok(Value::Unit),
            _ => Err(ExecutionError::RuntimeTypeError(format!(
                "expected `Unit`, found `{}`",
                data_type_name(data)
            ))),
        },
        Type::Bool => match data {
            Data::Bool(b) => Ok(Value::Bool(*b)),
            _ => Err(ExecutionError::RuntimeTypeError(format!(
                "expected `Bool`, found `{}`",
                data_type_name(data)
            ))),
        },
        Type::Int => match data {
            Data::Int(n) => Ok(Value::Int(*n)),
            _ => Err(ExecutionError::RuntimeTypeError(format!(
                "expected `Int`, found `{}`",
                data_type_name(data)
            ))),
        },
        Type::Float => match data {
            Data::Float(f) => Ok(Value::Float(*f)),
            _ => Err(ExecutionError::RuntimeTypeError(format!(
                "expected `Float`, found `{}`",
                data_type_name(data)
            ))),
        },
        Type::String => match data {
            Data::String(s) => Ok(Value::String(Arc::clone(s))),
            _ => Err(ExecutionError::RuntimeTypeError(format!(
                "expected `String`, found `{}`",
                data_type_name(data)
            ))),
        },
        Type::Path => match data {
            Data::Path(p) => Ok(Value::Path(p.clone())),
            _ => Err(ExecutionError::RuntimeTypeError(format!(
                "expected `Path`, found `{}`",
                data_type_name(data)
            ))),
        },
        Type::List(elem) => match data {
            Data::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items.iter() {
                    out.push(data_to_typed_value(item, elem, struct_schemas)?);
                }
                Ok(Value::List(Arc::from(out)))
            }
            _ => Err(ExecutionError::RuntimeTypeError(format!(
                "expected `{}`, found `{}`",
                format_type(ty),
                data_type_name(data)
            ))),
        },
        Type::Struct(expected_tid) => match data {
            Data::Struct(type_id, fields) => {
                let sv = StructValue {
                    type_id: type_id.clone(),
                    fields: fields.clone(),
                };
                let normalized =
                    validate_and_normalize_struct(&sv, Some(expected_tid), struct_schemas)
                        .map_err(ExecutionError::RuntimeTypeError)?;
                Ok(Value::Struct(Arc::new(normalized)))
            }
            _ => Err(ExecutionError::RuntimeTypeError(format!(
                "expected `{}`, found `{}`",
                format_type(ty),
                data_type_name(data)
            ))),
        },
        _ => Err(ExecutionError::RuntimeTypeError(format!(
            "unsupported POD field type `{}`",
            format_type(ty)
        ))),
    }
}

fn type_contains_content(ty: &Type) -> bool {
    match ty {
        Type::Inline | Type::Block => true,
        Type::List(elem) => type_contains_content(elem),
        _ => false,
    }
}

fn value_to_custom_value(val: Value, ty: &Type) -> Result<CustomValue, ExecutionError> {
    match val {
        Value::Unit => Ok(CustomValue::Unit),
        Value::Bool(b) => Ok(CustomValue::Bool(b)),
        Value::Int(n) => Ok(CustomValue::Int(n)),
        Value::Float(f) => Ok(CustomValue::Float(f)),
        Value::String(s) => Ok(CustomValue::String(s)),
        Value::Path(p) => Ok(CustomValue::Path(p)),
        Value::Inline(i) => Ok(CustomValue::Inline(i)),
        Value::Block(b) => Ok(CustomValue::Block(b)),
        Value::Data(d) => Ok(CustomValue::Data(d)),
        Value::Struct(sv) => Ok(CustomValue::Data(sv.to_data())),
        Value::List(items) => {
            let elem_ty = match ty {
                Type::List(elem) => elem.as_ref(),
                _ => &Type::Data,
            };
            let is_content = type_contains_content(elem_ty);
            let mut out = Vec::with_capacity(items.len());
            for item in items.iter().cloned() {
                out.push(value_to_custom_value(item, elem_ty)?);
            }
            if is_content {
                Ok(CustomValue::ContentList(Arc::from(out)))
            } else {
                Ok(CustomValue::DataList(Arc::from(out)))
            }
        }
        Value::Function(_) | Value::Builtin(_, _) => {
            Err(ExecutionError::RuntimeTypeError(
                "function values cannot be passed as custom component properties".into(),
            ))
        }
    }
}

fn eval_attr_list(
    ctx: &EvalCtx<'_>,
    attr_exprs: &[CheckedExpr],
    stack: &mut Vec<Value>,
    base: usize,
    depth: usize,
    call_span: Span,
) -> Result<Attrs, ExecutionError> {
    if attr_exprs.is_empty() {
        return Ok(Attrs::empty());
    }
    let mut items = Vec::with_capacity(attr_exprs.len());
    for attr_expr in attr_exprs {
        let val = evaluate(ctx, attr_expr, stack, base, depth, call_span)?;
        items.push(value_to_data(val)?);
    }
    Ok(Attrs::from_items(items))
}

fn evaluate(
    ctx: &EvalCtx<'_>,
    expr: &CheckedExpr,
    stack: &mut Vec<Value>,
    base: usize,
    depth: usize,
    call_span: Span,
) -> Result<Value, ExecutionError> {
    ctx.tick()?;
    use CheckedExpr as C;
    match expr {
        C::Unit => Ok(Value::Unit),
        C::Bool(b) => Ok(Value::Bool(*b)),
        C::Int(n) => Ok(Value::Int(*n)),
        C::Float(f) => Ok(Value::Float(*f)),
        C::String(s) => Ok(Value::String(Arc::clone(s))),
        C::Path(p) => Ok(Value::Path(p.clone())),
        C::Local(slot) => Ok(stack[base + slot].clone()),
        C::Function(id) => Ok(Value::Function(FunctionValue(*id))),
        C::Builtin(builtin, span) => Ok(Value::Builtin(*builtin, *span)),
        C::InlineFragment(items, attrs, span) => {
            let mut inlines = Vec::with_capacity(items.len());
            for item in items {
                let Value::Inline(inline) = evaluate(ctx, item, stack, base, depth, call_span)? else {
                    unreachable!("checked inline fragment item")
                };
                inlines.push(inline);
            }
            let node_span = if !call_span.is_empty() {
                call_span
            } else {
                *span
            };
            Ok(Value::Inline(Inline::fragment(
                inlines,
                attrs.clone(),
                node_span,
            )))
        }
        C::BlockFragment(items, attrs, span) => {
            let mut blocks = Vec::with_capacity(items.len());
            for item in items {
                let Value::Block(block) = evaluate(ctx, item, stack, base, depth, call_span)? else {
                    unreachable!("checked block fragment item")
                };
                blocks.push(block);
            }
            let node_span = if !call_span.is_empty() {
                call_span
            } else {
                *span
            };
            Ok(Value::Block(Block::fragment(
                blocks,
                attrs.clone(),
                node_span,
            )))
        }
        C::Document(body, attr_exprs, span) => {
            let attrs = eval_attr_list(ctx, attr_exprs, stack, base, depth, call_span)?;
            let Value::Block(body_block) = evaluate(ctx, body, stack, base, depth, call_span)?
            else {
                unreachable!("checked document body")
            };
            Ok(Value::Block(Block::document(body_block, attrs, *span)))
        }
        C::BlockTable {
            headers,
            alignments,
            rows,
            attrs,
            span,
        } => {
            let mut eval_headers = Vec::with_capacity(headers.len());
            for cell in headers {
                let Value::Inline(inl) = evaluate(ctx, cell, stack, base, depth, call_span)? else {
                    unreachable!("checked table header cell")
                };
                eval_headers.push(inl);
            }
            let mut eval_rows = Vec::with_capacity(rows.len());
            for row in rows {
                let mut eval_row = Vec::with_capacity(row.len());
                for cell in row {
                    let Value::Inline(inl) = evaluate(ctx, cell, stack, base, depth, call_span)?
                    else {
                        unreachable!("checked table cell")
                    };
                    eval_row.push(inl);
                }
                eval_rows.push(Arc::from(eval_row));
            }
            let node_span = if !call_span.is_empty() {
                call_span
            } else {
                *span
            };
            let eval_attrs = eval_attr_list(ctx, attrs, stack, base, depth, call_span)?;
            Ok(Value::Block(Block::new(
                BlockKind::Table {
                    headers: Arc::from(eval_headers),
                    alignments: Arc::clone(alignments),
                    rows: Arc::from(eval_rows),
                },
                eval_attrs,
                node_span,
            )))
        }
        C::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(evaluate(ctx, item, stack, base, depth, call_span)?);
            }
            Ok(Value::List(Arc::from(out)))
        }
        C::DataDict(entries) => {
            let mut out = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                let val = evaluate(ctx, v, stack, base, depth, call_span)?;
                out.push((Arc::clone(k), value_to_data(val)?));
            }
            Ok(Value::Data(Data::dict(out)))
        }
        C::ToData(inner) => {
            let val = evaluate(ctx, inner, stack, base, depth, call_span)?;
            Ok(Value::Data(value_to_data(val)?))
        }
        C::StructUnit(type_id) => Ok(Value::Struct(Arc::new(StructValue::unit(type_id.clone())))),
        C::StructTuple(type_id, args) => {
            let mut items = Vec::with_capacity(args.len());
            for arg in args {
                let val = evaluate(ctx, arg, stack, base, depth, call_span)?;
                items.push(value_to_data(val)?);
            }
            Ok(Value::Struct(Arc::new(StructValue::tuple(
                type_id.clone(),
                items,
            ))))
        }
        C::StructNamed(type_id, fields) => {
            let mut entries = Vec::with_capacity(fields.len());
            for (name, expr) in fields {
                let val = evaluate(ctx, expr, stack, base, depth, call_span)?;
                entries.push((Arc::clone(name), value_to_data(val)?));
            }
            Ok(Value::Struct(Arc::new(StructValue::named(
                type_id.clone(),
                entries,
            ))))
        }
        C::FieldAccess(receiver, idx, field_ty) => {
            let Value::Struct(sv) = evaluate(ctx, receiver, stack, base, depth, call_span)? else {
                return Err(ExecutionError::RuntimeTypeError(
                    "field access receiver is not a struct".into(),
                ));
            };
            let StructFields::Named(fields) = &sv.fields else {
                return Err(ExecutionError::RuntimeTypeError(format!(
                    "struct `{}` does not have named fields",
                    sv.type_id
                )));
            };
            let Some((_, field_val)) = fields.get(*idx) else {
                return Err(ExecutionError::RuntimeTypeError(format!(
                    "field index {idx} out of bounds for struct `{}`",
                    sv.type_id
                )));
            };
            data_to_typed_value(field_val, field_ty, ctx.struct_schemas)
        }
        C::TupleIndex(receiver, idx, field_ty) => {
            let Value::Struct(sv) = evaluate(ctx, receiver, stack, base, depth, call_span)? else {
                return Err(ExecutionError::RuntimeTypeError(
                    "tuple index receiver is not a struct".into(),
                ));
            };
            let StructFields::Tuple(items) = &sv.fields else {
                return Err(ExecutionError::RuntimeTypeError(format!(
                    "struct `{}` does not have tuple fields",
                    sv.type_id
                )));
            };
            let Some(item) = items.get(*idx) else {
                return Err(ExecutionError::RuntimeTypeError(format!(
                    "tuple index {idx} out of bounds for struct `{}`",
                    sv.type_id
                )));
            };
            data_to_typed_value(item, field_ty, ctx.struct_schemas)
        }
        C::TypedAttrs {
            receiver,
            is_block,
            type_id,
        } => {
            let recv = evaluate(ctx, receiver, stack, base, depth, call_span)?;
            let found = match (*is_block, recv) {
                (true, Value::Block(b)) => b.node().attrs.typed(type_id),
                (false, Value::Inline(i)) => i.node().attrs.typed(type_id),
                _ => {
                    return Err(ExecutionError::RuntimeTypeError(
                        "typed attrs receiver has unexpected type".into(),
                    ));
                }
            };
            let mut values = Vec::with_capacity(found.len());
            for sv in found {
                let normalized =
                    validate_and_normalize_struct(&sv, Some(type_id), ctx.struct_schemas)
                        .map_err(ExecutionError::RuntimeTypeError)?;
                values.push(Value::Struct(Arc::new(normalized)));
            }
            Ok(Value::List(Arc::from(values)))
        }
        C::TypedAttrOr {
            receiver,
            is_block,
            type_id,
            default,
        } => {
            let recv = evaluate(ctx, receiver, stack, base, depth, call_span)?;
            let def_val = evaluate(ctx, default, stack, base, depth, call_span)?;
            let found = match (*is_block, recv) {
                (true, Value::Block(b)) => b.node().attrs.last_typed(type_id),
                (false, Value::Inline(i)) => i.node().attrs.last_typed(type_id),
                _ => {
                    return Err(ExecutionError::RuntimeTypeError(
                        "typed attr_or receiver has unexpected type".into(),
                    ));
                }
            };
            match found {
                Some(sv) => {
                    let normalized =
                        validate_and_normalize_struct(&sv, Some(type_id), ctx.struct_schemas)
                            .map_err(ExecutionError::RuntimeTypeError)?;
                    Ok(Value::Struct(Arc::new(normalized)))
                }
                None => Ok(def_val),
            }
        }
        C::HasTypedAttr {
            receiver,
            is_block,
            type_id,
        } => {
            let recv = evaluate(ctx, receiver, stack, base, depth, call_span)?;
            let has = match (*is_block, recv) {
                (true, Value::Block(b)) => b.node().attrs.has_typed(type_id),
                (false, Value::Inline(i)) => i.node().attrs.has_typed(type_id),
                _ => {
                    return Err(ExecutionError::RuntimeTypeError(
                        "has_typed_attr receiver has unexpected type".into(),
                    ));
                }
            };
            Ok(Value::Bool(has))
        }
        C::For(iterable, body) => {
            let Value::List(items) = evaluate(ctx, iterable, stack, base, depth, call_span)? else {
                return Err(ExecutionError::RuntimeTypeError(
                    "`for` iterable is not a list".into(),
                ));
            };
            let mut out = Vec::with_capacity(items.len());
            for item in items.iter() {
                stack.push(item.clone());
                let val = evaluate(ctx, body, stack, base, depth, call_span);
                stack.pop();
                out.push(val?);
            }
            Ok(Value::List(Arc::from(out)))
        }
        C::CustomNode {
            is_block,
            module,
            name,
            props,
            default_slot,
            span,
        } => {
            let mut eval_props = Vec::with_capacity(props.len());
            for (k, expr, prop_ty) in props {
                let raw_val = evaluate(ctx, expr, stack, base, depth, call_span)?;
                let val = value_to_custom_value(raw_val, prop_ty)?;
                eval_props.push((Arc::clone(k), val));
            }
            let eval_slot = match default_slot {
                Some((expr, slot_ty)) => {
                    let raw_val = evaluate(ctx, expr, stack, base, depth, call_span)?;
                    Some(Box::new(value_to_custom_value(raw_val, slot_ty)?))
                }
                None => None,
            };
            let node_span = if !call_span.is_empty() {
                call_span
            } else {
                *span
            };
            let custom = CustomNode {
                module: Arc::clone(module),
                name: Arc::clone(name),
                props: Arc::from(eval_props),
                default_slot: eval_slot,
            };
            if *is_block {
                Ok(Value::Block(Block::new(
                    BlockKind::Custom(custom),
                    Attrs::empty(),
                    node_span,
                )))
            } else {
                Ok(Value::Inline(Inline::new(
                    InlineKind::Custom(custom),
                    Attrs::empty(),
                    node_span,
                )))
            }
        }
        C::AttachAttrs(inner, attr_exprs) => {
            let attrs = eval_attr_list(ctx, attr_exprs, stack, base, depth, call_span)?;
            match evaluate(ctx, inner, stack, base, depth, call_span)? {
                Value::Inline(inline) => Ok(Value::Inline(inline.with_attrs(attrs))),
                Value::Block(block) => Ok(Value::Block(block.with_attrs(attrs))),
                _ => unreachable!("checked attribute target"),
            }
        }
        C::Let(initializer, body) => {
            let value = evaluate(ctx, initializer, stack, base, depth, call_span)?;
            stack.push(value);
            let result = evaluate(ctx, body, stack, base, depth, call_span);
            stack.pop();
            result
        }
        C::Seq(first, second) => {
            let _ = evaluate(ctx, first, stack, base, depth, call_span)?;
            evaluate(ctx, second, stack, base, depth, call_span)
        }
        C::Unary(op, operand) => {
            let value = evaluate(ctx, operand, stack, base, depth, call_span)?;
            match (op, value) {
                (UnaryOp::Not, Value::Bool(b)) => Ok(Value::Bool(!b)),
                (UnaryOp::Neg, Value::Int(n)) => n
                    .checked_neg()
                    .map(Value::Int)
                    .ok_or(ExecutionError::IntegerOverflow),
                (UnaryOp::Neg, Value::Float(f)) => Ok(Value::Float(-f)),
                _ => unreachable!("checked unary operand"),
            }
        }
        C::Binary(BinaryOp::And, left, right) => {
            let Value::Bool(left) = evaluate(ctx, left, stack, base, depth, call_span)? else {
                unreachable!("checked boolean operand")
            };
            if !left {
                return Ok(Value::Bool(false));
            }
            evaluate(ctx, right, stack, base, depth, call_span)
        }
        C::Binary(BinaryOp::Or, left, right) => {
            let Value::Bool(left) = evaluate(ctx, left, stack, base, depth, call_span)? else {
                unreachable!("checked boolean operand")
            };
            if left {
                return Ok(Value::Bool(true));
            }
            evaluate(ctx, right, stack, base, depth, call_span)
        }
        C::Binary(op, left, right) => {
            let left = evaluate(ctx, left, stack, base, depth, call_span)?;
            let right = evaluate(ctx, right, stack, base, depth, call_span)?;
            eval_binary(*op, left, right)
        }
        C::If(condition, yes, no) => {
            let Value::Bool(condition) = evaluate(ctx, condition, stack, base, depth, call_span)? else {
                unreachable!("checked condition")
            };
            evaluate(
                ctx,
                if condition { yes } else { no },
                stack,
                base,
                depth,
                call_span,
            )
        }
        C::Call(callee, arguments, slot, span) => {
            let callee_value = evaluate(ctx, callee, stack, base, depth, call_span)?;
            let mut values = Vec::with_capacity(arguments.len());
            for argument in arguments {
                values.push(evaluate(ctx, argument, stack, base, depth, call_span)?);
            }
            let slot_value = match slot {
                Some(s) => Some(evaluate(ctx, s, stack, base, depth, call_span)?),
                None => None,
            };
            let effective_span = if !call_span.is_empty() { call_span } else { *span };
            call_value(
                ctx,
                callee_value,
                values,
                slot_value,
                stack,
                depth,
                effective_span,
            )
        }
    }
}

fn call_value(
    ctx: &EvalCtx<'_>,
    callee: Value,
    mut values: Vec<Value>,
    slot_value: Option<Value>,
    stack: &mut Vec<Value>,
    depth: usize,
    call_span: Span,
) -> Result<Value, ExecutionError> {
    if depth >= ctx.limits.max_call_depth {
        return Err(ExecutionError::CallDepthExceeded);
    }
    match callee {
        Value::Function(FunctionValue(id)) => {
            let function = ctx.function(id);
            if let Some(name) = &function.constant {
                // A pending entry detects recursion through functions and struct defaults.
                if let Some(value) = ctx.constants.borrow().get(&id.0) {
                    return value
                        .clone()
                        .ok_or_else(|| ExecutionError::ConstantCycle(name.clone()));
                }
                ctx.constants.borrow_mut().insert(id.0, None);
                let value = evaluate(
                    ctx,
                    &function.body,
                    stack,
                    stack.len(),
                    depth + 1,
                    call_span,
                )?;
                ctx.constants.borrow_mut().insert(id.0, Some(value.clone()));
                return Ok(value);
            }
            let frame = stack.len();
            let reg_len = function.params.len();
            if slot_value.is_none()
                && function.default_slot.is_some()
                && values.len() == reg_len + 1
            {
                // First-class function value call with all regular args + default slot positionally.
                stack.extend(values);
            } else {
                let supplied = values.len();
                stack.extend(values);
                for default in &function.defaults[supplied..] {
                    let Some(default) = default else {
                        unreachable!("checked call arity")
                    };
                    match evaluate(ctx, default, stack, frame, depth + 1, call_span) {
                        Ok(value) => stack.push(value),
                        Err(error) => {
                            stack.truncate(frame);
                            return Err(error);
                        }
                    }
                }
                if function.default_slot.is_some() {
                    match slot_value {
                        Some(val) => stack.push(val),
                        None => {
                            let Some(default) = &function.default_slot_default else {
                                unreachable!("checked default slot")
                            };
                            match evaluate(ctx, default, stack, frame, depth + 1, call_span) {
                                Ok(value) => stack.push(value),
                                Err(error) => {
                                    stack.truncate(frame);
                                    return Err(error);
                                }
                            }
                        }
                    }
                }
            }
            let result = evaluate(
                ctx,
                &function.body,
                stack,
                frame,
                depth + 1,
                call_span,
            );
            stack.truncate(frame);
            result
        }
        Value::Builtin(builtin, span) => {
            if let Some(val) = slot_value {
                values.push(val);
            }
            let effective_span = if !call_span.is_empty() {
                call_span
            } else {
                span
            };
            eval_builtin(ctx, builtin, effective_span, values, stack, depth)
        }
        _ => unreachable!("checked call target"),
    }
}

fn attr_to_arc_str(value: &Data) -> Arc<str> {
    match value {
        Data::String(s) => Arc::clone(s),
        Data::Bool(b) => Arc::from(b.to_string()),
        Data::Int(n) => Arc::from(n.to_string()),
        Data::Float(f) => Arc::from(f.to_string()),
        other => Arc::from(other.to_string()),
    }
}

fn eval_builtin(
    ctx: &EvalCtx<'_>,
    builtin: BuiltinFn,
    span: Span,
    values: Vec<Value>,
    stack: &mut Vec<Value>,
    depth: usize,
) -> Result<Value, ExecutionError> {
    let mut args = values.into_iter();
    let take_string = |args: &mut std::vec::IntoIter<Value>| -> Arc<str> {
        match args.next() {
            Some(Value::String(s)) => s,
            _ => unreachable!("checked string builtin argument"),
        }
    };
    let take_path = |args: &mut std::vec::IntoIter<Value>| -> ResourcePath {
        match args.next() {
            Some(Value::Path(p)) => p,
            _ => unreachable!("checked path builtin argument"),
        }
    };
    let take_int = |args: &mut std::vec::IntoIter<Value>| -> i64 {
        match args.next() {
            Some(Value::Int(n)) => n,
            _ => unreachable!("checked int builtin argument"),
        }
    };
    let take_float = |args: &mut std::vec::IntoIter<Value>| -> f64 {
        match args.next() {
            Some(Value::Float(f)) => f,
            _ => unreachable!("checked float builtin argument"),
        }
    };
    let take_bool = |args: &mut std::vec::IntoIter<Value>| -> bool {
        match args.next() {
            Some(Value::Bool(b)) => b,
            _ => unreachable!("checked bool builtin argument"),
        }
    };
    let take_inline = |args: &mut std::vec::IntoIter<Value>| -> Inline {
        match args.next() {
            Some(Value::Inline(inline)) => inline,
            _ => unreachable!("checked inline builtin argument"),
        }
    };
    let take_block = |args: &mut std::vec::IntoIter<Value>| -> Block {
        match args.next() {
            Some(Value::Block(block)) => block,
            _ => unreachable!("checked block builtin argument"),
        }
    };
    let take_list = |args: &mut std::vec::IntoIter<Value>| -> Arc<[Value]> {
        match args.next() {
            Some(Value::List(items)) => items,
            _ => unreachable!("checked list builtin argument"),
        }
    };
    let take_data = |args: &mut std::vec::IntoIter<Value>| -> Data {
        match args.next() {
            Some(Value::Data(d)) => d,
            _ => unreachable!("checked data builtin argument"),
        }
    };

    Ok(match builtin {
        BuiltinFn::Text => {
            let text = take_string(&mut args);
            Value::Inline(Inline::text(text, span))
        }
        BuiltinFn::Strong => {
            let inner = take_inline(&mut args);
            Value::Inline(Inline::new(InlineKind::Strong(inner), Attrs::empty(), span))
        }
        BuiltinFn::Emph => {
            let inner = take_inline(&mut args);
            Value::Inline(Inline::new(InlineKind::Emph(inner), Attrs::empty(), span))
        }
        BuiltinFn::Strike => {
            let inner = take_inline(&mut args);
            Value::Inline(Inline::new(InlineKind::Strike(inner), Attrs::empty(), span))
        }
        BuiltinFn::Underline => {
            let inner = take_inline(&mut args);
            Value::Inline(Inline::new(
                InlineKind::Underline(inner),
                Attrs::empty(),
                span,
            ))
        }
        BuiltinFn::Raw => {
            let code = take_string(&mut args);
            Value::Inline(Inline::new(InlineKind::Raw(code), Attrs::empty(), span))
        }
        BuiltinFn::Math => {
            let expr = take_string(&mut args);
            Value::Inline(Inline::new(InlineKind::Math(expr), Attrs::empty(), span))
        }
        BuiltinFn::Link => {
            let target = take_string(&mut args);
            let label = take_inline(&mut args);
            Value::Inline(Inline::new(
                InlineKind::Link { target, label },
                Attrs::empty(),
                span,
            ))
        }
        BuiltinFn::WikiLink => {
            let target = take_string(&mut args);
            let label = take_inline(&mut args);
            Value::Inline(Inline::new(
                InlineKind::WikiLink { target, label },
                Attrs::empty(),
                span,
            ))
        }
        BuiltinFn::LinkPath => {
            let target = take_path(&mut args);
            let label = take_inline(&mut args);
            Value::Inline(Inline::new(
                InlineKind::LinkPath { target, label },
                Attrs::empty(),
                span,
            ))
        }
        BuiltinFn::Image => {
            let target = take_string(&mut args);
            let alt = take_string(&mut args);
            Value::Inline(Inline::new(
                InlineKind::Image { target, alt },
                Attrs::empty(),
                span,
            ))
        }
        BuiltinFn::ImagePath => {
            let target = take_path(&mut args);
            let alt = take_string(&mut args);
            Value::Inline(Inline::new(
                InlineKind::ImagePath { target, alt },
                Attrs::empty(),
                span,
            ))
        }
        BuiltinFn::Inlines => {
            let list = take_list(&mut args);
            let items = list
                .iter()
                .map(|v| match v {
                    Value::Inline(i) => i.clone(),
                    _ => unreachable!("checked List<Inline>"),
                })
                .collect();
            Value::Inline(Inline::fragment(items, Attrs::empty(), span))
        }
        BuiltinFn::Para => {
            let inner = take_inline(&mut args);
            Value::Block(Block::new(BlockKind::Paragraph(inner), Attrs::empty(), span))
        }
        BuiltinFn::Heading => {
            let level = take_int(&mut args).clamp(1, 6) as u8;
            let title = take_inline(&mut args);
            Value::Block(Block::new(
                BlockKind::Heading { level, title },
                Attrs::empty(),
                span,
            ))
        }
        BuiltinFn::Callout => {
            let kind = take_string(&mut args);
            let body = take_block(&mut args);
            Value::Block(Block::new(
                BlockKind::Callout { kind, body },
                Attrs::empty(),
                span,
            ))
        }
        BuiltinFn::CodeBlock => {
            let lang = take_string(&mut args);
            let text = take_string(&mut args);
            Value::Block(Block::new(
                BlockKind::CodeBlock { lang, text },
                Attrs::empty(),
                span,
            ))
        }
        BuiltinFn::DisplayMath => {
            let expr = take_string(&mut args);
            Value::Block(Block::new(BlockKind::Math(expr), Attrs::empty(), span))
        }
        BuiltinFn::Quote => {
            let body = take_block(&mut args);
            Value::Block(Block::new(BlockKind::Quote(body), Attrs::empty(), span))
        }
        BuiltinFn::Divider => Value::Block(Block::new(BlockKind::Divider, Attrs::empty(), span)),
        BuiltinFn::List => {
            let ordered = take_bool(&mut args);
            let start = take_int(&mut args).max(0) as u64;
            let raw_items = take_list(&mut args);
            let items: Vec<Block> = raw_items
                .iter()
                .map(|v| match v {
                    Value::Block(b) => b.clone(),
                    _ => unreachable!("checked List<Block>"),
                })
                .collect();
            Value::Block(Block::new(
                BlockKind::List {
                    ordered,
                    start,
                    items: Arc::from(items),
                },
                Attrs::empty(),
                span,
            ))
        }
        BuiltinFn::ListItem => {
            let body = take_block(&mut args);
            Value::Block(Block::new(BlockKind::ListItem(body), Attrs::empty(), span))
        }
        BuiltinFn::Table => {
            let raw_headers = take_list(&mut args);
            let raw_rows = take_list(&mut args);
            let headers: Vec<Inline> = raw_headers
                .iter()
                .map(|v| match v {
                    Value::Inline(i) => i.clone(),
                    _ => unreachable!("checked List<Inline>"),
                })
                .collect();
            let rows: Vec<Arc<[Inline]>> = raw_rows
                .iter()
                .map(|row_val| match row_val {
                    Value::List(cells) => Arc::from(
                        cells
                            .iter()
                            .map(|c| match c {
                                Value::Inline(i) => i.clone(),
                                _ => unreachable!("checked List<List<Inline>>"),
                            })
                            .collect::<Vec<_>>(),
                    ),
                    _ => unreachable!("checked List<List<Inline>>"),
                })
                .collect();
            Value::Block(Block::new(
                BlockKind::Table {
                    headers: Arc::from(headers),
                    alignments: Arc::from([]),
                    rows: Arc::from(rows),
                },
                Attrs::empty(),
                span,
            ))
        }
        BuiltinFn::Div => {
            let body = take_block(&mut args);
            Value::Block(Block::new(BlockKind::Div(body), Attrs::empty(), span))
        }
        BuiltinFn::Section => {
            let body = take_block(&mut args);
            Value::Block(Block::new(
                BlockKind::SectionBox(body),
                Attrs::empty(),
                span,
            ))
        }
        BuiltinFn::Blocks => {
            let list = take_list(&mut args);
            let items = list
                .iter()
                .map(|v| match v {
                    Value::Block(b) => b.clone(),
                    _ => unreachable!("checked List<Block>"),
                })
                .collect();
            Value::Block(Block::fragment(items, Attrs::empty(), span))
        }
        BuiltinFn::ReadJson => {
            let path = take_path(&mut args);
            let data = match path.root() {
                ResourceRoot::Workspace => ctx
                    .host
                    .read_json(&path)
                    .map_err(ExecutionError::HostError)?,
                ResourceRoot::Package(pkg_id) => {
                    ctx.host.on_package_read(pkg_id, path.rel());
                    let text = match ctx
                        .host
                        .read_package_text(pkg_id, path.rel(), ctx.package_context)
                    {
                        Some(res) => res.map_err(ExecutionError::HostError)?,
                        None => read_package_text(ctx.package_context, pkg_id, path.rel())
                            .map_err(ExecutionError::HostError)?
                            .to_string(),
                    };
                    Data::parse(&text).map_err(|err| {
                        ExecutionError::HostError(format!("invalid JSON in `{path}`: {err}"))
                    })?
                }
            };
            Value::Data(data)
        }
        BuiltinFn::ReadText => {
            let path = take_path(&mut args);
            let text = match path.root() {
                ResourceRoot::Workspace => ctx
                    .host
                    .read_text(&path)
                    .map_err(ExecutionError::HostError)?,
                ResourceRoot::Package(pkg_id) => {
                    ctx.host.on_package_read(pkg_id, path.rel());
                    match ctx
                        .host
                        .read_package_text(pkg_id, path.rel(), ctx.package_context)
                    {
                        Some(res) => res.map_err(ExecutionError::HostError)?,
                        None => read_package_text(ctx.package_context, pkg_id, path.rel())
                            .map_err(ExecutionError::HostError)?
                            .to_string(),
                    }
                }
            };
            Value::String(Arc::from(text))
        }
        BuiltinFn::Panic => {
            let message = take_string(&mut args);
            return Err(ExecutionError::Panic(message.to_string()));
        }
        BuiltinFn::ToData => {
            let val = args.next().expect("checked data() argument");
            Value::Data(value_to_data(val)?)
        }
        BuiltinFn::IntToString => Value::String(Arc::from(take_int(&mut args).to_string())),
        BuiltinFn::FloatToString => Value::String(Arc::from(take_float(&mut args).to_string())),
        BuiltinFn::BoolToString => Value::String(Arc::from(take_bool(&mut args).to_string())),
        BuiltinFn::StringStartsWith => {
            let text = take_string(&mut args);
            let prefix = take_string(&mut args);
            Value::Bool(text.starts_with(&*prefix))
        }
        BuiltinFn::StringEndsWith => {
            let text = take_string(&mut args);
            let suffix = take_string(&mut args);
            Value::Bool(text.ends_with(&*suffix))
        }
        BuiltinFn::StringContains => {
            let text = take_string(&mut args);
            let needle = take_string(&mut args);
            Value::Bool(text.contains(&*needle))
        }
        BuiltinFn::StringReplace => {
            let text = take_string(&mut args);
            let from = take_string(&mut args);
            let to = take_string(&mut args);
            Value::String(Arc::from(text.replace(&*from, &*to)))
        }
        BuiltinFn::StringTrim => Value::String(Arc::from(take_string(&mut args).trim())),
        BuiltinFn::PathJoin => {
            let base = take_path(&mut args);
            let rel = take_string(&mut args);
            let joined = base
                .join(&rel)
                .map_err(|err| ExecutionError::InvalidPath {
                    message: err.to_string(),
                    span,
                })?;
            Value::Path(joined)
        }
        BuiltinFn::ListLen => Value::Int(take_list(&mut args).len() as i64),
        BuiltinFn::DataGet => {
            let data = take_data(&mut args);
            let key = take_string(&mut args);
            Value::Data(data.get(&key))
        }
        BuiltinFn::DataAt => {
            let data = take_data(&mut args);
            let index = take_int(&mut args);
            Value::Data(data.at(index))
        }
        BuiltinFn::DataAsString => {
            let data = take_data(&mut args);
            let default = take_string(&mut args);
            Value::String(data.as_string(&default))
        }
        BuiltinFn::DataAsInt => {
            let data = take_data(&mut args);
            let default = take_int(&mut args);
            Value::Int(data.as_int(default))
        }
        BuiltinFn::DataAsBool => {
            let data = take_data(&mut args);
            let default = take_bool(&mut args);
            Value::Bool(data.as_bool(default))
        }
        BuiltinFn::DataAsList => {
            let data = take_data(&mut args);
            let list = data.as_list();
            let values: Vec<Value> = list.iter().cloned().map(Value::Data).collect();
            Value::List(Arc::from(values))
        }
        BuiltinFn::DataLen => {
            let data = take_data(&mut args);
            Value::Int(data.len())
        }
        BuiltinFn::DataIsNull => {
            let data = take_data(&mut args);
            Value::Bool(data.is_null())
        }
        BuiltinFn::InlinePlainText => {
            let inline = take_inline(&mut args);
            Value::String(Arc::from(inline.plain_text()))
        }
        BuiltinFn::InlineWithAttr => {
            let inline = take_inline(&mut args);
            let key = take_string(&mut args);
            let value = take_string(&mut args);
            Value::Inline(inline.with_attr(key, Data::String(value)))
        }
        BuiltinFn::InlineAttrOr => {
            let inline = take_inline(&mut args);
            let key = take_string(&mut args);
            let fallback = take_string(&mut args);
            let found = inline
                .node()
                .attrs
                .get(&key)
                .map(attr_to_arc_str)
                .unwrap_or(fallback);
            Value::String(found)
        }
        BuiltinFn::InlineHasAttr => {
            let inline = take_inline(&mut args);
            let key = take_string(&mut args);
            Value::Bool(inline.node().attrs.get(&key).is_some())
        }
        BuiltinFn::InlineRewrite => {
            let inline = take_inline(&mut args);
            let func = args.next().expect("checked rewrite callback");
            let rewritten = inline.rewrite_bottom_up(&mut |node| {
                let s = node.node().span;
                match call_value(ctx, func.clone(), vec![Value::Inline(node)], None, stack, depth + 1, s)? {
                    Value::Inline(out) => Ok(out),
                    _ => unreachable!("checked inline rewrite return"),
                }
            })?;
            Value::Inline(rewritten)
        }
        BuiltinFn::BlockPlainText => {
            let block = take_block(&mut args);
            Value::String(Arc::from(block.plain_text()))
        }
        BuiltinFn::BlockSectionize => {
            let block = take_block(&mut args);
            Value::Block(block.sectionize())
        }
        BuiltinFn::BlockHeadingCount => {
            let block = take_block(&mut args);
            Value::Int(block.headings().len() as i64)
        }
        BuiltinFn::BlockHeadingsSummary => {
            let block = take_block(&mut args);
            let summary = block
                .headings()
                .into_iter()
                .map(|(level, title)| format!("h{level}: {title}"))
                .collect::<Vec<_>>()
                .join(" | ");
            Value::String(Arc::from(summary))
        }
        BuiltinFn::BlockWithAttr => {
            let block = take_block(&mut args);
            let key = take_string(&mut args);
            let value = take_string(&mut args);
            Value::Block(block.with_attr(key, Data::String(value)))
        }
        BuiltinFn::BlockAttrOr => {
            let block = take_block(&mut args);
            let key = take_string(&mut args);
            let fallback = take_string(&mut args);
            let found = block
                .node()
                .attrs
                .get(&key)
                .map(attr_to_arc_str)
                .unwrap_or(fallback);
            Value::String(found)
        }
        BuiltinFn::BlockHasAttr => {
            let block = take_block(&mut args);
            let key = take_string(&mut args);
            Value::Bool(block.node().attrs.get(&key).is_some())
        }
        BuiltinFn::BlockRewriteInlines => {
            let block = take_block(&mut args);
            let func = args.next().expect("checked rewrite callback");
            let rewritten = block.rewrite_inlines(&mut |node| {
                let s = node.node().span;
                match call_value(ctx, func.clone(), vec![Value::Inline(node)], None, stack, depth + 1, s)? {
                    Value::Inline(out) => Ok(out),
                    _ => unreachable!("checked inline rewrite return"),
                }
            })?;
            Value::Block(rewritten)
        }
        BuiltinFn::BlockRewriteBlocks => {
            let block = take_block(&mut args);
            let func = args.next().expect("checked rewrite callback");
            let rewritten = block.rewrite_blocks(&mut |node| {
                let s = node.node().span;
                match call_value(ctx, func.clone(), vec![Value::Block(node)], None, stack, depth + 1, s)? {
                    Value::Block(out) => Ok(out),
                    _ => unreachable!("checked block rewrite return"),
                }
            })?;
            Value::Block(rewritten)
        }
    })
}

fn value_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Unit, Value::Unit) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Float(x), Value::Float(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Path(x), Value::Path(y)) => x == y,
        (Value::Inline(x), Value::Inline(y)) => x == y,
        (Value::Block(x), Value::Block(y)) => x == y,
        (Value::Data(x), Value::Data(y)) => x == y,
        (Value::Struct(x), Value::Struct(y)) => x == y,
        (Value::List(xs), Value::List(ys)) => {
            xs.len() == ys.len() && xs.iter().zip(ys.iter()).all(|(x, y)| value_eq(x, y))
        }
        _ => false,
    }
}

fn eval_binary(op: BinaryOp, left: Value, right: Value) -> Result<Value, ExecutionError> {
    use BinaryOp as Op;
    match (op, left, right) {
        (Op::Add, Value::Int(a), Value::Int(b)) => a
            .checked_add(b)
            .map(Value::Int)
            .ok_or(ExecutionError::IntegerOverflow),
        (Op::Sub, Value::Int(a), Value::Int(b)) => a
            .checked_sub(b)
            .map(Value::Int)
            .ok_or(ExecutionError::IntegerOverflow),
        (Op::Mul, Value::Int(a), Value::Int(b)) => a
            .checked_mul(b)
            .map(Value::Int)
            .ok_or(ExecutionError::IntegerOverflow),
        (Op::Div, Value::Int(_), Value::Int(0)) => Err(ExecutionError::DivisionByZero),
        (Op::Div, Value::Int(a), Value::Int(b)) => a
            .checked_div(b)
            .map(Value::Int)
            .ok_or(ExecutionError::IntegerOverflow),
        (Op::Rem, Value::Int(_), Value::Int(0)) => Err(ExecutionError::DivisionByZero),
        (Op::Rem, Value::Int(a), Value::Int(b)) => a
            .checked_rem(b)
            .map(Value::Int)
            .ok_or(ExecutionError::IntegerOverflow),

        (Op::Add, Value::Float(a), Value::Float(b)) => Ok(Value::Float(a + b)),
        (Op::Sub, Value::Float(a), Value::Float(b)) => Ok(Value::Float(a - b)),
        (Op::Mul, Value::Float(a), Value::Float(b)) => Ok(Value::Float(a * b)),
        (Op::Div, Value::Float(a), Value::Float(b)) => Ok(Value::Float(a / b)),
        (Op::Rem, Value::Float(a), Value::Float(b)) => Ok(Value::Float(a % b)),

        (Op::Add, Value::String(a), Value::String(b)) => {
            if a.is_empty() {
                return Ok(Value::String(b));
            }
            if b.is_empty() {
                return Ok(Value::String(a));
            }
            let mut joined = String::with_capacity(a.len() + b.len());
            joined.push_str(&a);
            joined.push_str(&b);
            Ok(Value::String(Arc::from(joined)))
        }
        (Op::Add, Value::Inline(a), Value::Inline(b)) => {
            let span = a.node().span;
            Ok(Value::Inline(Inline::concat(a, b, span)))
        }
        (Op::Add, Value::Block(a), Value::Block(b)) => {
            let span = a.node().span;
            Ok(Value::Block(Block::concat(a, b, span)))
        }
        (Op::Add, Value::List(a), Value::List(b)) => {
            if a.is_empty() {
                return Ok(Value::List(b));
            }
            if b.is_empty() {
                return Ok(Value::List(a));
            }
            let mut joined = Vec::with_capacity(a.len() + b.len());
            joined.extend(a.iter().cloned());
            joined.extend(b.iter().cloned());
            Ok(Value::List(Arc::from(joined)))
        }

        (Op::Eq, a, b) => Ok(Value::Bool(value_eq(&a, &b))),
        (Op::Ne, a, b) => Ok(Value::Bool(!value_eq(&a, &b))),

        (Op::Lt, Value::Int(a), Value::Int(b)) => Ok(Value::Bool(a < b)),
        (Op::Le, Value::Int(a), Value::Int(b)) => Ok(Value::Bool(a <= b)),
        (Op::Gt, Value::Int(a), Value::Int(b)) => Ok(Value::Bool(a > b)),
        (Op::Ge, Value::Int(a), Value::Int(b)) => Ok(Value::Bool(a >= b)),

        (Op::Lt, Value::Float(a), Value::Float(b)) => Ok(Value::Bool(a < b)),
        (Op::Le, Value::Float(a), Value::Float(b)) => Ok(Value::Bool(a <= b)),
        (Op::Gt, Value::Float(a), Value::Float(b)) => Ok(Value::Bool(a > b)),
        (Op::Ge, Value::Float(a), Value::Float(b)) => Ok(Value::Bool(a >= b)),

        (Op::Lt, Value::String(a), Value::String(b)) => Ok(Value::Bool(a < b)),
        (Op::Le, Value::String(a), Value::String(b)) => Ok(Value::Bool(a <= b)),
        (Op::Gt, Value::String(a), Value::String(b)) => Ok(Value::Bool(a > b)),
        (Op::Ge, Value::String(a), Value::String(b)) => Ok(Value::Bool(a >= b)),

        _ => unreachable!("checked binary operands"),
    }
}
