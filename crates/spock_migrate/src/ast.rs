//! Clean TLA+ AST lowered from `tree-sitter-tlaplus`.

/// Canonical `ModuleRef` prefix marking a verified `INSTANCE TLC` operator call so
/// `infer` and `emit` dispatch directly to TLC's builtin without consulting local/user definitions.
pub const TLC_BUILTIN_PREFIX: &str = "$tlc";

/// Returns `true` for standard `TLC` module operators recognized under `INSTANCE TLC`.
pub fn is_tlc_builtin_op(name: &str) -> bool {
    matches!(
        name,
        "PrintT" | "Print" | "Assert" | "ToString" | "TLCGet" | "TLCSet" | "RandomElement"
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub line: usize,
    pub col: usize,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug)]
pub struct TlaModule {
    pub name: String,
    pub extends: Vec<String>,
    pub constants: Vec<ConstDecl>,
    pub variables: Vec<String>,
    pub assumes: Vec<AssumeDecl>,
    pub defs: Vec<OpDef>,
    pub instances: Vec<InstanceDef>,
    /// Higher-order definitions dropped by `inline_higher_order_ops` whose calls must never
    /// fall through to a same-named builtin (e.g. a user's recursive `FoldSet` or `FoldFunction`).
    pub dropped_ho_defs: std::collections::HashSet<String>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct ConstDecl {
    pub name: String,
    pub arity: usize,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct AssumeDecl {
    pub name: Option<String>,
    pub expr: Expr,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct OpParam {
    pub name: String,
    pub arity: usize,
}

#[derive(Clone, Debug)]
pub struct OpDef {
    pub name: String,
    pub params: Vec<OpParam>,
    pub body: Expr,
    pub is_local: bool,
    pub is_recursive: bool,
    /// Named theorem, only checkable as a property relative to its specification.
    pub is_theorem: bool,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct InstanceDef {
    pub alias: Option<String>,
    pub params: Vec<OpParam>,
    pub module: String,
    pub substitutions: Vec<(String, Expr)>,
    pub is_local: bool,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

impl Expr {
    pub fn new(kind: ExprKind, span: Span) -> Self {
        Self { kind, span }
    }
}

#[derive(Clone, Debug)]
pub enum BoundPat {
    Ident(String),
    Tuple(Vec<String>),
}

impl BoundPat {
    pub fn names(&self) -> Vec<&str> {
        match self {
            BoundPat::Ident(s) => vec![s.as_str()],
            BoundPat::Tuple(vs) => vs.iter().map(String::as_str).collect(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct QuantBound {
    pub pats: Vec<BoundPat>,
    pub domain: Expr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuantKind {
    Forall,
    Exists,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrefixOp {
    Not,
    Neg,
    Domain,
    Powerset,
    Union,
    Unchanged,
    Enabled,
    Always,
    Eventually,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostfixOp {
    Prime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InfixOp {
    And,
    Or,
    Implies,
    Iff,
    Eq,
    Neq,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    NotIn,
    SubsetEq,
    Cup,
    Cap,
    SetMinus,
    Range,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    Concat,
    CartProd,
    LeadsTo,
    Guarantees,   // -+->
    MapTo,        // :>
    FuncOverride, // @@
    Compose,      // \cdot
    Other(String),
}

#[derive(Clone, Debug)]
pub enum ExceptStep {
    Index(Vec<Expr>),
    Field(String),
}

#[derive(Clone, Debug)]
pub struct ExceptUpdate {
    pub path: Vec<ExceptStep>,
    pub value: Expr,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Bool(bool),
    Int(i64),
    Str(String),
    NatSet,
    IntSet,
    BoolSet,
    StrSet,
    Ident(String),
    Apply {
        callee: Box<Expr>,
        args: Vec<Expr>,
    },
    /// `M!Op` or `M!Op(a, b)` or `Inv!2` (subexpression ref).
    ModuleRef {
        prefix: Vec<String>,
        op: Box<Expr>,
    },
    Prefix(PrefixOp, Box<Expr>),
    Postfix(PostfixOp, Box<Expr>),
    Infix(InfixOp, Box<Expr>, Box<Expr>),
    ConjList(Vec<Expr>),
    DisjList(Vec<Expr>),
    Quant {
        kind: QuantKind,
        bounds: Vec<QuantBound>,
        body: Box<Expr>,
    },
    UnboundedQuant {
        kind: QuantKind,
        vars: Vec<String>,
        body: Box<Expr>,
    },
    /// Behavioral temporal quantifier (`\EE x : F` or `\AA x : F`).
    TemporalQuant {
        kind: QuantKind,
        vars: Vec<String>,
        body: Box<Expr>,
    },
    Choose {
        pat: BoundPat,
        domain: Option<Box<Expr>>,
        body: Box<Expr>,
    },
    If {
        cond: Box<Expr>,
        then_br: Box<Expr>,
        else_br: Box<Expr>,
    },
    Case {
        arms: Vec<(Expr, Expr)>,
        other: Option<Box<Expr>>,
    },
    Let {
        defs: Vec<OpDef>,
        body: Box<Expr>,
    },
    SetLit(Vec<Expr>),
    SetFilter {
        bound: Box<QuantBound>,
        filter: Box<Expr>,
    },
    SetMap {
        expr: Box<Expr>,
        bounds: Vec<QuantBound>,
    },
    FuncLit {
        bounds: Vec<QuantBound>,
        body: Box<Expr>,
    },
    FuncSet {
        domain: Box<Expr>,
        codomain: Box<Expr>,
    },
    FuncApply {
        base: Box<Expr>,
        args: Vec<Expr>,
    },
    RecordLit(Vec<(String, Expr)>),
    RecordSet(Vec<(String, Expr)>),
    FieldAccess(Box<Expr>, String),
    TupleLit(Vec<Expr>),
    Except {
        base: Box<Expr>,
        updates: Vec<ExceptUpdate>,
    },
    PrevFuncVal,
    Fairness {
        strong: bool,
        vars: Box<Expr>,
        action: Box<Expr>,
        /// What the variables of the module this is written in stand for, once that module is
        /// instanced. Empty where it isn't. TLA+ takes `ENABLED` over the variables of the module
        /// it is written in, so two of them are independent there even if their values aren't.
        instance: Vec<Expr>,
    },
    Stutter {
        no_stutter: bool,
        action: Box<Expr>,
        vars: Box<Expr>,
    },
    Lambda {
        params: Vec<String>,
        body: Box<Expr>,
    },
    Unsupported(String),
}
