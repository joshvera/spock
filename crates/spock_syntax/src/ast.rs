//! The syntax tree of a `.spock` file, as written: names are unresolved and nothing is typed.
//! `spock_types` resolves and checks it, and lowers it to `spock_ir`.

use crate::Span;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ident {
    pub text: String,
    pub span: Span,
}

/// `a`, `State::init`, `Pc::Read`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Path {
    pub segments: Vec<Ident>,
    pub span: Span,
}

impl Path {
    pub fn last(&self) -> &Ident {
        self.segments.last().expect("a path has a segment")
    }

    /// The path as written: `Pc::Read`.
    pub fn text(&self) -> String {
        self.segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join("::")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Use(UseItem),
    Const(ConstItem),
    Type(TypeItem),
    Struct(StructItem),
    Impl(ImplItem),
    Fn(FnItem),
    Spec(SpecItem),
    Model(ModelItem),
}

impl Item {
    pub fn span(&self) -> Span {
        match self {
            Item::Use(i) => i.span,
            Item::Const(i) => i.span,
            Item::Type(i) => i.span,
            Item::Struct(i) => i.span,
            Item::Impl(i) => i.span,
            Item::Fn(i) => i.span,
            Item::Spec(i) => i.span,
            Item::Model(i) => i.span,
        }
    }
}

/// `use consensus { type Value = Value; }` or `use lib/paxos as small { const N = 1; }`: the
/// items of another file under the source root (RFD0020), named `consensus::X`, with the types
/// and constants it leaves to a model given in terms of this file's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UseItem {
    /// The used module's path from the root, without `.spock`.
    pub module: ModulePath,
    /// `as small`, if written.
    pub alias: Option<Ident>,
    pub givens: Vec<Given>,
    pub span: Span,
}

impl UseItem {
    /// The name the module's items are qualified with: the alias, or the module's file name
    /// (`a` for `use lib/a;`).
    pub fn name(&self) -> &Ident {
        self.alias.as_ref().unwrap_or(&self.module.file)
    }
}

/// `consensus` or `lib/paxos`: identifiers separated by `/`, naming `lib/paxos.spock` under
/// the source root. The grammar has no way to write `..` or a leading `/`, so a module path
/// never leaves the root lexically (RFD0020).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModulePath {
    /// The directories under the root, outermost first: `lib` of `lib/paxos`.
    pub dirs: Vec<Ident>,
    /// The file's name, without `.spock`: `paxos` of `lib/paxos`.
    pub file: Ident,
    pub span: Span,
}

impl ModulePath {
    /// The segments, outermost first, the file's name last.
    pub fn segments(&self) -> impl Iterator<Item = &Ident> {
        self.dirs.iter().chain(std::iter::once(&self.file))
    }

    /// The path as written: `lib/paxos`.
    pub fn text(&self) -> String {
        self.segments().map(|s| s.text.as_str()).collect::<Vec<_>>().join("/")
    }
}

/// What a `use` gives the used file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Given {
    /// `type Value = Value;`.
    Type { name: Ident, ty: TypeExpr, span: Span },
    /// `const N = N + 1;`.
    Const { name: Ident, value: Expr, span: Span },
}

/// `spec main { init = State::init; next = State::next; fairness = [..]; }`: behaviors that
/// a model can check, or refine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpecItem {
    pub name: Ident,
    /// [`ModelEntry::Set`]s of `init`, `next` and `fairness`.
    pub entries: Vec<ModelEntry>,
    pub span: Span,
}

/// `const N: Int;` or `const LAST: Int = N - 1;`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConstItem {
    pub name: Ident,
    pub ty: TypeExpr,
    pub value: Option<Expr>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeItem {
    pub name: Ident,
    pub def: TypeDef,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeDef {
    /// `type Proc;`: atoms the model gives.
    Atoms,
    /// `type Pc = | Read | Write { x: Int } | Done(Int)`.
    Variant(Vec<CtorDecl>),
    /// `type Node = 0..N;`.
    Alias(TypeExpr),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CtorDecl {
    pub name: Ident,
    pub payload: Payload,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Payload {
    None,
    /// `Some(Int)`.
    Positional(Vec<TypeExpr>),
    /// `Prepared { rm: RM }`.
    Named(Vec<FieldDecl>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructItem {
    pub name: Ident,
    pub fields: Vec<FieldDecl>,
    /// Derived fields, `name: T = value`, in order (F0012): each is a method `fn name(self) ->
    /// T { value }` of the struct, never stored, that a trace or a driver observes as a field.
    pub derived: Vec<FnItem>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldDecl {
    pub name: Ident,
    pub ty: TypeExpr,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImplItem {
    pub ty: Ident,
    pub items: Vec<FnItem>,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FnKind {
    Fn,
    Action,
}

/// `fn f(self, x: T) -> R { .. }` or `action a(self, x: T) -> State { .. }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FnItem {
    pub kind: FnKind,
    pub name: Ident,
    /// Where `self` is written, if it is.
    pub self_param: Option<Span>,
    pub params: Vec<Param>,
    pub ret: TypeExpr,
    pub body: Block,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    pub name: Ident,
    pub ty: TypeExpr,
    pub span: Span,
}

/// `model name { .. }` or `model name { ..base; .. }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelItem {
    pub name: Ident,
    pub base: Option<Ident>,
    pub entries: Vec<ModelEntry>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelEntry {
    /// `type Proc = {a, b};`.
    Atoms { ty: Ident, atoms: Vec<Ident>, span: Span },
    /// `const N = 3;`.
    Const { name: Ident, value: Expr, span: Span },
    /// `init = State::init;`, `invariants = [..];`, `deadlock = false;`.
    Set { key: Ident, value: Expr, span: Span },
    /// `spec = main;`: the spec's `init`, `next` and `fairness`.
    Spec { spec: Path, span: Span },
    /// `refines = [consensus::main via State::as_consensus];`.
    Refines { refinements: Vec<Refinement>, span: Span },
}

/// `consensus::main via State::as_consensus`: the model's behaviors, mapped by the function,
/// are behaviors of the spec.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refinement {
    pub spec: Path,
    pub map: Path,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeExpr {
    pub kind: TypeExprKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeExprKind {
    /// `Int`, `Proc`, `Set<T>`, `Map<K, V>`.
    Path(Path, Vec<TypeExpr>),
    /// `(A, B)`.
    Tuple(Vec<TypeExpr>),
    /// `lo..hi` or `lo..=hi`.
    Range { lo: Box<Expr>, hi: Box<Expr>, inclusive: bool },
}

/// `{ statements; tail }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail: Box<Expr>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stmt {
    /// `let pattern: T = value;`.
    Let { pattern: Pattern, ty: Option<TypeExpr>, value: Expr, span: Span },
    /// `require cond;`.
    Require { cond: Expr, span: Span },
    /// `require let pattern = value;`: a guard that `value` matches `pattern`, binding its
    /// names for the rest of the block.
    RequireLet { pattern: Pattern, value: Expr, span: Span },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExprKind {
    Bool(bool),
    Int(i64),
    BitVec(String),
    /// A name: a local, a constant, a function, a constructor, `State::init`.
    Path(Path),
    SelfValue,
    /// `_`: a value a trace doesn't know (RFD0008). A spec has no use for it.
    Hole,
    /// `(a, b)`.
    Tuple(Vec<Expr>),
    /// `{a, b}`, `{}`.
    Set(Vec<Expr>),
    /// `{ value for binders if filter }`.
    SetOf {
        value: Box<Expr>,
        binders: Vec<Binder>,
        filter: Option<Box<Expr>>,
    },
    /// `{k -> v, ..}`.
    Map(Vec<(Expr, Expr)>),
    /// `{ key -> value for binders }`.
    MapOf {
        key: Box<Expr>,
        value: Box<Expr>,
        binders: Vec<Binder>,
    },
    /// `[a, b]`.
    Seq(Vec<Expr>),
    /// `[ value for binders if filter ]`: a sequence, in the order the binders visit their
    /// domains, a sequence's elements in order (F0012).
    SeqOf {
        value: Box<Expr>,
        binders: Vec<Binder>,
        filter: Option<Box<Expr>>,
    },
    /// `S { f: e, g, ..base }`, a struct or a constructor with named fields. A field without a
    /// value is the local of the same name.
    Struct {
        path: Path,
        fields: Vec<(Ident, Option<Expr>)>,
        base: Option<Box<Expr>>,
    },
    /// `f(args)`, `Some(x)`, `weakly_fair(a, changes: v)`.
    Call {
        callee: Box<Expr>,
        args: Vec<Arg>,
    },
    /// `receiver.method(args)`.
    Method {
        receiver: Box<Expr>,
        method: Ident,
        args: Vec<Arg>,
    },
    Field {
        base: Box<Expr>,
        field: Ident,
    },
    /// `t.0`.
    Component {
        base: Box<Expr>,
        index: u32,
        index_span: Span,
    },
    Index {
        base: Box<Expr>,
        index: Box<Expr>,
    },
    Unary {
        op: UnaryOp,
        operand: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    /// `lo..hi`, `lo..=hi`.
    Range {
        lo: Box<Expr>,
        hi: Box<Expr>,
        inclusive: bool,
    },
    If {
        cond: Box<Expr>,
        then: Block,
        otherwise: Option<Box<Expr>>,
    },
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<Arm>,
    },
    Block(Block),
    /// `within(k) { formula }`: a temporal bound in changes of the user state.
    Within {
        changes: u32,
        body: Block,
    },
    /// `all binders { body }`, `exists binders { body }`, `choose binder { body }`, and
    /// `sum binders { body }` (F0012).
    Quant {
        quant: Quant,
        binders: Vec<Binder>,
        body: Block,
    },
    /// `any { a, b }`, `any x: X { a(x), b(x) }` or `any x: X { let y = f(x); step }`: a
    /// nondeterministic choice of steps, for every binding of the binders (none in the first
    /// form) and every arm, all from the same state.
    Any {
        binders: Vec<Binder>,
        body: AnyBody,
    },
    /// `random x in set { state }`: one draw with a pure outcome per element.
    Random {
        name: Ident,
        set: Box<Expr>,
        outcome: Block,
    },
    /// `|s: State, t: State| body`.
    Closure {
        params: Vec<Param>,
        body: Box<Expr>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arg {
    pub name: Option<Ident>,
    pub value: Expr,
}

/// What an `any` chooses between, inside its braces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnyBody {
    /// `a, b`: each arm is a step, or a block `{ ..; step }` of its own. An `any` without
    /// binders always has arms, at least one.
    Arms(Vec<Expr>),
    /// `let y = f(x); step`, or a single step: the braces are the block's. Only an `any` with
    /// binders has one.
    Block(Block),
}

/// A Boolean quantifier, `choose`, or `sum`. Nondeterministic choice is [`ExprKind::Any`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quant {
    All,
    Exists,
    Choose,
    /// `sum x in s { e }`: the sum of `e` over every binding, equal values each counted
    /// (F0012). `sum` is a keyword only before a binder, so `fn sum(..)` still parses.
    Sum,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binder {
    pub pattern: Pattern,
    pub domain: Domain,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Domain {
    /// `x in s`.
    In(Expr),
    /// `x: T`.
    Type(TypeExpr),
}

/// A change of a state in a trace, as `spock check` prints one: `pc[a] = Write` (RFD0008).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub path: Vec<PathStep>,
    pub value: Expr,
    pub span: Span,
}

/// A step of a path into a value: `procs[p].pc` is `[Field(procs), Index(p), Field(pc)]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathStep {
    Field(Ident),
    Component(u32, Span),
    Index(Expr),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arm {
    pub pattern: Pattern,
    pub body: Expr,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pattern {
    pub kind: PatternKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatternKind {
    Wild,
    /// A name: a binding, or a constructor or atom without a payload. The checker decides.
    Path(Path),
    Int(i64),
    BitVec(String),
    Bool(bool),
    /// `Some(p)`.
    Positional(Path, Vec<Pattern>),
    /// `Prepared { rm, bal: b, .. }`: a field without a pattern binds its name.
    Named {
        path: Path,
        fields: Vec<(Ident, Option<Pattern>)>,
        rest: bool,
    },
    Tuple(Vec<Pattern>),
    Or(Vec<Pattern>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    Not,
    Neg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryOp {
    Implies,
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    Union,
    Intersect,
    Xor,
    Shl,
    Shr,
    Add,
    Sub,
    Concat,
    Mul,
    Div,
    Rem,
}

impl BinaryOp {
    pub fn text(self) -> &'static str {
        match self {
            BinaryOp::Implies => "==>",
            BinaryOp::Or => "||",
            BinaryOp::And => "&&",
            BinaryOp::Eq => "==",
            BinaryOp::Ne => "!=",
            BinaryOp::Lt => "<",
            BinaryOp::Le => "<=",
            BinaryOp::Gt => ">",
            BinaryOp::Ge => ">=",
            BinaryOp::In => "in",
            BinaryOp::Union => "|",
            BinaryOp::Intersect => "&",
            BinaryOp::Xor => "^",
            BinaryOp::Shl => "<<",
            BinaryOp::Shr => ">>",
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Concat => "++",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::Rem => "%",
        }
    }
}

enum DropNode {
    Expr(ExprKind),
    Type(TypeExprKind),
    Pattern(PatternKind),
}

fn push_type(work: &mut Vec<DropNode>, mut t: TypeExpr) {
    work.push(DropNode::Type(std::mem::replace(&mut t.kind, TypeExprKind::Tuple(Vec::new()))));
}

fn push_pattern(work: &mut Vec<DropNode>, mut p: Pattern) {
    work.push(DropNode::Pattern(std::mem::replace(&mut p.kind, PatternKind::Wild)));
}

fn push_block(work: &mut Vec<DropNode>, mut block: Block) {
    for stmt in block.stmts.drain(..) {
        match stmt {
            Stmt::Let { pattern, ty, value, .. } => {
                push_pattern(work, pattern);
                if let Some(t) = ty {
                    push_type(work, t);
                }
                push_expr(work, value);
            }
            Stmt::Require { cond, .. } => push_expr(work, cond),
            Stmt::RequireLet { pattern, value, .. } => {
                push_pattern(work, pattern);
                push_expr(work, value);
            }
        }
    }
    push_expr(work, *block.tail);
}

fn push_binders(work: &mut Vec<DropNode>, binders: Vec<Binder>) {
    for b in binders {
        push_pattern(work, b.pattern);
        match b.domain {
            Domain::In(e) => push_expr(work, e),
            Domain::Type(t) => push_type(work, t),
        }
    }
}

fn push_expr(work: &mut Vec<DropNode>, mut e: Expr) {
    work.push(DropNode::Expr(std::mem::replace(&mut e.kind, ExprKind::SelfValue)));
}

fn push_exprs(work: &mut Vec<DropNode>, exprs: Vec<Expr>) {
    for e in exprs {
        push_expr(work, e);
    }
}

fn push_args(work: &mut Vec<DropNode>, args: Vec<Arg>) {
    for a in args {
        push_expr(work, a.value);
    }
}

fn push_opt_expr(work: &mut Vec<DropNode>, opt: Option<Box<Expr>>) {
    if let Some(e) = opt {
        push_expr(work, *e);
    }
}

fn drain_expr(work: &mut Vec<DropNode>, kind: ExprKind) {
    match kind {
        ExprKind::Bool(_)
        | ExprKind::Int(_)
        | ExprKind::BitVec(_)
        | ExprKind::Path(_)
        | ExprKind::SelfValue
        | ExprKind::Hole => {}
        ExprKind::Tuple(v) | ExprKind::Set(v) | ExprKind::Seq(v) => {
            push_exprs(work, v);
        }
        ExprKind::Any { binders, body } => {
            push_binders(work, binders);
            match body {
                AnyBody::Arms(arms) => push_exprs(work, arms),
                AnyBody::Block(block) => push_block(work, block),
            }
        }
        ExprKind::SetOf { value, binders, filter } | ExprKind::SeqOf { value, binders, filter } => {
            push_expr(work, *value);
            push_binders(work, binders);
            push_opt_expr(work, filter);
        }
        ExprKind::Map(pairs) => {
            for (k, v) in pairs {
                push_expr(work, k);
                push_expr(work, v);
            }
        }
        ExprKind::MapOf { key, value, binders } => {
            push_expr(work, *key);
            push_expr(work, *value);
            push_binders(work, binders);
        }
        ExprKind::Struct { fields, base, .. } => {
            for (_, v) in fields {
                if let Some(e) = v {
                    push_expr(work, e);
                }
            }
            push_opt_expr(work, base);
        }
        ExprKind::Call { callee: base, args } | ExprKind::Method { receiver: base, args, .. } => {
            push_expr(work, *base);
            push_args(work, args);
        }
        ExprKind::Field { base, .. }
        | ExprKind::Component { base, .. }
        | ExprKind::Unary { operand: base, .. } => push_expr(work, *base),
        ExprKind::Index { base: a, index: b }
        | ExprKind::Binary { lhs: a, rhs: b, .. }
        | ExprKind::Range { lo: a, hi: b, .. } => {
            push_expr(work, *a);
            push_expr(work, *b);
        }
        ExprKind::If { cond, then, otherwise } => {
            push_expr(work, *cond);
            push_block(work, then);
            push_opt_expr(work, otherwise);
        }
        ExprKind::Match { scrutinee, arms } => {
            push_expr(work, *scrutinee);
            for arm in arms {
                push_pattern(work, arm.pattern);
                push_expr(work, arm.body);
            }
        }
        ExprKind::Block(block) | ExprKind::Within { body: block, .. } => push_block(work, block),
        ExprKind::Random { set, outcome, .. } => {
            push_expr(work, *set);
            push_block(work, outcome);
        }
        ExprKind::Quant { binders, body, .. } => {
            push_binders(work, binders);
            push_block(work, body);
        }
        ExprKind::Closure { params, body } => {
            for p in params {
                push_type(work, p.ty);
            }
            push_expr(work, *body);
        }
    }
}

fn drop_iter(first: DropNode) {
    let mut work = vec![first];
    while let Some(node) = work.pop() {
        match node {
            DropNode::Expr(kind) => drain_expr(&mut work, kind),
            DropNode::Type(kind) => match kind {
                TypeExprKind::Path(_, args) | TypeExprKind::Tuple(args) => {
                    for t in args {
                        push_type(&mut work, t);
                    }
                }
                TypeExprKind::Range { lo, hi, .. } => {
                    push_expr(&mut work, *lo);
                    push_expr(&mut work, *hi);
                }
            },
            DropNode::Pattern(kind) => match kind {
                PatternKind::Wild
                | PatternKind::Path(_)
                | PatternKind::Int(_)
                | PatternKind::BitVec(_)
                | PatternKind::Bool(_) => {}
                PatternKind::Positional(_, pats)
                | PatternKind::Tuple(pats)
                | PatternKind::Or(pats) => {
                    for p in pats {
                        push_pattern(&mut work, p);
                    }
                }
                PatternKind::Named { fields, .. } => {
                    for (_, p) in fields {
                        if let Some(p) = p {
                            push_pattern(&mut work, p);
                        }
                    }
                }
            },
        }
    }
}

impl Drop for Expr {
    fn drop(&mut self) {
        if !matches!(
            self.kind,
            ExprKind::Bool(_)
                | ExprKind::Int(_)
                | ExprKind::BitVec(_)
                | ExprKind::Path(_)
                | ExprKind::SelfValue
                | ExprKind::Hole
        ) {
            drop_iter(DropNode::Expr(std::mem::replace(&mut self.kind, ExprKind::SelfValue)));
        }
    }
}

impl Drop for TypeExpr {
    fn drop(&mut self) {
        match &self.kind {
            TypeExprKind::Path(_, args) if args.is_empty() => {}
            TypeExprKind::Tuple(items) if items.is_empty() => {}
            _ => {
                drop_iter(DropNode::Type(std::mem::replace(
                    &mut self.kind,
                    TypeExprKind::Tuple(Vec::new()),
                )));
            }
        }
    }
}

impl Drop for Pattern {
    fn drop(&mut self) {
        if !matches!(
            self.kind,
            PatternKind::Wild
                | PatternKind::Path(_)
                | PatternKind::Int(_)
                | PatternKind::BitVec(_)
                | PatternKind::Bool(_)
        ) {
            drop_iter(DropNode::Pattern(std::mem::replace(&mut self.kind, PatternKind::Wild)));
        }
    }
}
