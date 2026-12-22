//! Abstract syntax tree for Quint (`.qnt`) specifications.

/// A Quint source file containing one or more modules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QFile {
    pub modules: Vec<QModule>,
}

/// A Quint `module Name { ... }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QModule {
    pub name: String,
    pub decls: Vec<QDecl>,
}

/// A top-level or local declaration in Quint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QDecl {
    Const { name: String, ty: QType },
    Var { name: String, ty: QType },
    Assume { name: String, expr: QExpr },
    TypeAbstract { name: String },
    TypeAlias { name: String, type_vars: Vec<String>, ty: QType },
    TypeSum { name: String, type_vars: Vec<String>, variants: Vec<QVariant> },
    Oper(QOperDef),
    ValDestruct { is_pure: bool, pattern: QDestructPat, expr: QExpr },
    Import(QImport),
    Export(QExport),
    Instance(QInstance),
}

/// A variant of a Quint sum type (`| Label(Payload)` or `| Label`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QVariant {
    pub label: String,
    pub payload: Option<QType>,
}

/// Qualifier on a Quint operator/value definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QQualifier {
    Val,
    PureVal,
    Def,
    PureDef,
    Action,
    Run,
    Temporal,
    Nondet,
    Invariant,
    Observation,
}

impl QQualifier {
    pub fn is_pure(self) -> bool {
        matches!(self, QQualifier::PureVal | QQualifier::PureDef)
    }

    pub fn is_action(self) -> bool {
        matches!(self, QQualifier::Action)
    }
}

/// An operator / value / action / invariant / temporal / run definition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QOperDef {
    pub qualifier: QQualifier,
    pub name: String,
    pub params: Vec<(String, Option<QType>)>,
    pub ret_ty: Option<QType>,
    pub body: Option<QExpr>,
}

/// Destructuring pattern for `val (a, b) = e` or `val { f1, f2 } = e`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QDestructPat {
    Tuple(Vec<String>),
    Record(Vec<String>),
}

/// `import M.*`, `import M.foo`, `import M`, `import M as A` (with optional `from "..."`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QImport {
    pub module: String,
    pub kind: QImportKind,
    pub from: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QImportKind {
    /// `import M.*`
    Star,
    /// `import M.name`
    Item(String),
    /// `import M` or `import M as Alias`
    Qualified { alias: Option<String> },
}

/// `export M.*`, `export M.foo`, `export M`, `export M as A`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QExport {
    pub module: String,
    pub kind: QImportKind,
}

/// `import M(a = e1, b = e2).*` or `import M(a = e1) as Alias` (with optional `from "..."`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QInstance {
    pub module: String,
    pub overrides: Vec<(String, QExpr)>,
    /// `None` for `.*`, `Some(alias)` for `as Alias`.
    pub alias: Option<String>,
    pub from: Option<String>,
}

/// A Quint type expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QType {
    Int,
    Str,
    Bool,
    Unit,
    Set(Box<QType>),
    List(Box<QType>),
    /// Map type `K -> V`.
    Map(Box<QType>, Box<QType>),
    /// Operator/function type `(A, B) => R`.
    Oper(Vec<QType>, Box<QType>),
    Tuple(Vec<QType>),
    /// Record type `{ f1: T1, f2: T2 }` (with optional open row variable).
    Record {
        fields: Vec<(String, QType)>,
        row_var: Option<String>,
    },
    /// Named type or lowercase type variable (resolved later against declarations).
    Named(String),
    /// Parameterized type application `Name[T1, T2]`.
    App(String, Vec<QType>),
}

/// Unary operator in Quint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QUnaryOp {
    Neg,
}

/// Binary operator in Quint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QBinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    Implies,
    Iff,
    LeadsTo,
}

/// Record literal element: `field: expr` or `...spread`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QRecElem {
    Field(String, QExpr),
    Spread(QExpr),
}

/// Match arm in `match e { | Pat => expr }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QMatchArm {
    pub pattern: QMatchPat,
    pub body: QExpr,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QMatchPat {
    Wild,
    Variant {
        label: String,
        /// `None` for unit variant `B`, `Some("_")` for `C(_)`, `Some(name)` for `A(x)`.
        binding: Option<String>,
    },
}

/// Lambda parameter: `x`, `_`, or tuple-destructuring `(x, y)` from `((x, y)) => ...`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QLambdaParam {
    Ident(String),
    Tuple(Vec<String>),
}

/// A Quint expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QExpr {
    /// Integer literal stored as decimal or hex digits without `_`.
    Int(String),
    Bool(bool),
    Str(String),
    /// Identifier or `::`-qualified name (e.g., `x`, `E::x`, `ViewKeeper::GetBalance`).
    Ident(String),
    Unit,
    Tuple(Vec<QExpr>),
    List(Vec<QExpr>),
    Record(Vec<QRecElem>),
    /// Pair syntax `k -> v`.
    Pair(Box<QExpr>, Box<QExpr>),
    Unary(QUnaryOp, Box<QExpr>),
    Binary(QBinOp, Box<QExpr>, Box<QExpr>),
    AndBlock(Vec<QExpr>),
    OrBlock(Vec<QExpr>),
    AllBlock(Vec<QExpr>),
    AnyBlock(Vec<QExpr>),
    /// `x' = expr` (or `M::x' = expr`).
    Assign {
        var: String,
        value: Box<QExpr>,
    },
    /// Normal call `f(a, b)`.
    Call {
        callee: String,
        args: Vec<QExpr>,
    },
    /// Dot access or UFCS dot call: `recv.name` (`args: None`) or `recv.name(args)` (`args: Some`).
    DotCall {
        recv: Box<QExpr>,
        method: String,
        args: Option<Vec<QExpr>>,
    },
    /// List index `e[i]`.
    Index {
        target: Box<QExpr>,
        index: Box<QExpr>,
    },
    IfElse {
        cond: Box<QExpr>,
        then_br: Box<QExpr>,
        else_br: Box<QExpr>,
    },
    Match {
        scrutinee: Box<QExpr>,
        arms: Vec<QMatchArm>,
    },
    Lambda {
        params: Vec<QLambdaParam>,
        body: Box<QExpr>,
    },
    /// Local binding `val x = e1; e2`, `nondet x = e1; e2`, `def f(x) = e1; e2`, etc.
    LetIn {
        binding: Box<QDecl>,
        body: Box<QExpr>,
    },
}
