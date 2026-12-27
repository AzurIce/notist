//! Source-level declarations and expressions, before name or type resolution.

use crate::data::TypeId;

/// Synthetic entry function name generated for `.not` document files.
pub const DOC_ENTRY: &str = "__doc__";

/// Byte range `[start, end)` within a single source string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub const DUMMY: Self = Self { start: 0, end: 0 };

    pub const fn new(start: u32, end: u32) -> Self {
        Self { start, end }
    }

    pub const fn len(self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    pub const fn is_empty(self) -> bool {
        self.start >= self.end
    }

    pub const fn contains(self, offset: u32) -> bool {
        self.start <= offset && offset < self.end
    }

    pub const fn contains_inclusive(self, offset: u32) -> bool {
        self.start <= offset && offset <= self.end
    }

    pub fn merge(self, other: Self) -> Self {
        Self {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Program {
    /// The only module when compiling a standalone single-file program.
    pub root: Module,
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Module {
    pub declarations: Vec<Decl>,
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum Decl {
    Constant(Constant),
    Import(Import),
    Struct(StructDecl),
    Function(Function),
    Method(Method),
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Constant {
    pub name: String,
    pub name_span: Span,
    pub ty: Option<Type>,
    pub value: Expr,
    pub span: Span,
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct StructDecl {
    pub name: String,
    pub name_span: Span,
    pub kind: StructKind,
    pub span: Span,
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum StructKind {
    Unit,
    Tuple(Vec<TupleField>),
    Named(Vec<NamedField>),
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct TupleField {
    pub ty: Type,
    pub default: Option<Expr>,
    pub span: Span,
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct NamedField {
    pub name: String,
    pub name_span: Span,
    pub ty: Type,
    pub default: Option<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Import {
    pub path: String,
    pub path_span: Span,
    pub kind: ImportKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum ImportKind {
    /// `import "./math.not";` — alias derived from file stem.
    Default,
    /// `import "./math.not" as m;`
    Alias { alias: String, span: Span },
    /// `import "./math.not": inc, add as sum;`
    Members(Vec<ImportMember>),
    /// `import "./math.not": *;`
    Wildcard { span: Span },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ImportMember {
    pub name: String,
    pub name_span: Span,
    pub alias: String,
    pub alias_span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum Type {
    Unit,
    Bool,
    Int,
    Float,
    String,
    Path,
    Inline,
    Block,
    Data,
    List(Box<Type>),
    Never,
    Param(String),
    /// Unresolved qualified type path from parser (e.g. `meta.Agent`).
    Named(Vec<String>),
    /// Resolved nominal POD struct type.
    Struct(TypeId),
    Function(Vec<Type>, Box<Type>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct TypeParam {
    pub name: String,
    pub default: Option<Type>,
    pub span: Span,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct WhereExpr {
    pub kind: WhereExprKind,
    pub span: Span,
}

impl WhereExpr {
    pub const fn new(kind: WhereExprKind, span: Span) -> Self {
        Self { kind, span }
    }
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum WhereExprKind {
    Bool(bool),
    TypeEq(Type, Type),
    TypeNe(Type, Type),
    Not(Box<WhereExpr>),
    And(Box<WhereExpr>, Box<WhereExpr>),
    Or(Box<WhereExpr>, Box<WhereExpr>),
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Param {
    pub name: String,
    pub ty: Type,
    /// Optional value used when the argument is omitted at a call site.
    /// Defaults are trailing-only and are evaluated in the callee frame, so
    /// they may refer to parameters declared before this one.
    pub default: Option<Expr>,
    pub span: Span,
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Function {
    pub name: String,
    pub name_span: Span,
    pub type_params: Vec<TypeParam>,
    pub parameters: Vec<Param>,
    /// Optional trailing default content slot declared via `[name: Type]` or
    /// `[name: Type = default]` after `(...)` (or directly after the name when
    /// there are no regular parameters).
    pub default_slot: Option<Param>,
    pub returns: Type,
    pub where_clause: Option<WhereExpr>,
    /// `None` for bodyless external content declarations (`fn badge(s: String) -> Inline;`).
    pub body: Option<Expr>,
    pub span: Span,
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Method {
    pub receiver_type: Type,
    pub name: String,
    pub name_span: Span,
    pub receiver_name: String,
    pub receiver_span: Span,
    pub parameters: Vec<Param>,
    pub returns: Type,
    pub body: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum UnaryOp {
    Not,
    Neg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum BinaryOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct TypeMatchArm {
    pub pattern: TypePattern,
    pub body: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum TypePattern {
    Type(Type),
    Wildcard,
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

impl Expr {
    pub const fn new(kind: ExprKind, span: Span) -> Self {
        Self { kind, span }
    }
}

/// A single `@...` or `@!...` annotation expression (`@Wide`, `@Tag("rust")`,
/// `@Agent { human: true }`, `@Data { k: v }`, `@{ k: v }`).
#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct AttrExpr {
    pub expr: Expr,
    pub span: Span,
    /// `true` when parsed from a declarative `.md` document (restricts calls
    /// to pure POD struct/Data constructors rather than arbitrary functions).
    pub declarative: bool,
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct StructLiteralField {
    pub name: String,
    pub name_span: Span,
    pub value: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TableAlign {
    #[default]
    None,
    Left,
    Center,
    Right,
}

/// Distinguishes standard Markdown links (`[label](target)`) from `[[target]]` WikiLinks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum LinkKind {
    #[default]
    Markdown,
    WikiLink,
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum InlinePiece {
    /// Unattached inline attribute annotation waiting for the unified
    /// AST-level attribute attachment pass.
    Attr {
        attrs: Vec<AttrExpr>,
        span: Span,
    },
    Text(String, Span),
    Strong(Vec<InlinePiece>, Span),
    Emph(Vec<InlinePiece>, Span),
    Strike(Vec<InlinePiece>, Span),
    Raw(String, Span),
    Link {
        target: String,
        label: Vec<InlinePiece>,
        kind: LinkKind,
        span: Span,
    },
    Image {
        target: String,
        alt: String,
        span: Span,
    },
    Math(String, Span),
    Expr(Box<Expr>, Span),
    Attributed {
        attrs: Vec<AttrExpr>,
        target: Box<InlinePiece>,
        span: Span,
    },
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ListItemPiece {
    pub attrs: Vec<AttrExpr>,
    pub blocks: Vec<BlockPiece>,
    pub span: Span,
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum BlockPiece {
    /// Unattached block-level attribute annotation waiting for the
    /// unified AST-level attribute attachment pass.
    Attr {
        attrs: Vec<AttrExpr>,
        span: Span,
    },
    Paragraph {
        inlines: Vec<InlinePiece>,
        attrs: Vec<AttrExpr>,
        span: Span,
    },
    Heading {
        level: u8,
        title: Vec<InlinePiece>,
        attrs: Vec<AttrExpr>,
        span: Span,
    },
    CodeBlock {
        lang: String,
        text: String,
        attrs: Vec<AttrExpr>,
        span: Span,
    },
    List {
        ordered: bool,
        start: u64,
        items: Vec<ListItemPiece>,
        attrs: Vec<AttrExpr>,
        span: Span,
    },
    Quote {
        body: Vec<BlockPiece>,
        attrs: Vec<AttrExpr>,
        span: Span,
    },
    Divider {
        attrs: Vec<AttrExpr>,
        span: Span,
    },
    Table {
        headers: Vec<Vec<InlinePiece>>,
        alignments: Vec<TableAlign>,
        rows: Vec<Vec<Vec<InlinePiece>>>,
        attrs: Vec<AttrExpr>,
        span: Span,
    },
    Math {
        text: String,
        attrs: Vec<AttrExpr>,
        span: Span,
    },
    Expr {
        expr: Box<Expr>,
        attrs: Vec<AttrExpr>,
        span: Span,
    },
}

#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum ExprKind {
    Unit,
    /// Typst-style `()`: empty `List<T>` when `List<T>` is expected, or `Unit` otherwise.
    EmptyParen,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Path(String),
    InlineLiteral(Vec<InlinePiece>),
    BlockLiteral(Vec<BlockPiece>),
    /// Non-unwrapping document root wrapping top-level document annotations and body.
    Document {
        attrs: Vec<AttrExpr>,
        body: Box<Expr>,
    },
    ListLiteral(Vec<Expr>),
    /// Named struct or anonymous `Data` dictionary construction:
    /// `Agent { human: true }`, `meta.Agent {}`, `Data { k: v }`, `@{ k: v }`.
    StructLiteral {
        target: Box<Expr>,
        fields: Vec<StructLiteralField>,
    },
    For {
        binding: String,
        binding_span: Span,
        iterable: Box<Expr>,
        body: Box<Expr>,
    },
    AttachAttrs(Vec<AttrExpr>, Box<Expr>),
    Name(String),
    Member(Box<Expr>, String),
    TupleIndex(Box<Expr>, usize, Span),
    Instantiate(Box<Expr>, Vec<Type>),
    Let(String, Box<Expr>, Box<Expr>),
    Seq(Box<Expr>, Box<Expr>),
    Unary(UnaryOp, Box<Expr>),
    Binary(BinaryOp, Box<Expr>, Box<Expr>),
    If(Box<Expr>, Box<Expr>, Box<Expr>),
    TypeMatch {
        param: String,
        param_span: Span,
        arms: Vec<TypeMatchArm>,
    },
    CompileError(String),
    Call(Box<Expr>, Vec<Expr>, Option<Box<Expr>>),
    MethodCall(Box<Expr>, String, Vec<Expr>, Option<Box<Expr>>),
}
