//! A checked model, ready to compile (RFD0001).
//!
//! `spock_ir` is the contract between spock's front end and its engine. The front end parses a
//! `.spock` module, checks its types, picks one model, and lowers both into a [`Program`]: every
//! name is resolved to an id, every expression carries its type, abstract types are the atoms
//! the model gave them, and every constant is bound. The engine compiles a [`Program`] and
//! checks it. Nothing in here is evaluated: constants are expressions the engine evaluates when
//! it compiles.
//!
//! The IR has no syntax sugar. A `require c;` is an [`Step::If`] whose `else` is
//! [`Step::Stop`], `any x in S { .. }` and `let x = one_of(S);` are both [`Step::OneOf`], an
//! `Option<T>` is a [`TypeDef`] of two constructors, and a closure is a [`Function`].
//!
//! Ids index the tables of the [`Program`]: a [`TypeId`] indexes [`Program::types`], a [`Ty`]
//! [`Program::tys`], and so on. A [`LocalId`] indexes the `locals` of the body it appears in.
//! [`Program::validate`] checks that every id is in range and that the model's functions have
//! the shapes it needs.
//!
//! Besides the program, the contract holds what passes between the two sides around a check:
//! a [`Value`], as the engine reports one and spock writes it, and a [`Trace`] of a system's
//! run, which the front end reads and the engine checks against the model (RFD0008).

use std::fmt;

use serde::{Deserialize, Serialize};

pub mod bitvec;
mod branching;
pub mod coi;
pub mod float;
mod past;
mod probability;
pub mod rational;
pub mod sroa;
mod trace;
mod validate;
mod value;

pub use branching::{BranchFormula, BranchOp};
pub use past::PastFormula;
pub use probability::ProbabilityOp;
pub use rational::Rational;
pub use trace::{Edge, Event, Log, LogProbe, Logs, Order, Place, Seen, Trace};
pub use validate::Invalid;
pub use value::{Value, abstract_atom, positional};

/// How a trait method takes its `self` receiver.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SelfMode {
    /// `&self`: read-only borrow; cannot mutate the linear trait handle.
    Borrow,
    /// `self`: linear move; consumes the old handle and returns a new one.
    Move,
}

/// Metadata for one concrete trait binding (`any Trait` bound to `impl_type`) in this model.
///
/// Populated by `spock_types` when lowering trait-using models so backends can exploit static
/// opacity, linearity, and disjointness without altering IR expression or step semantics.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct TraitMeta {
    pub name: String,
    pub impl_type: TypeId,
    /// Action methods of the trait bound to `impl_type`, with their receiver linearity mode.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<(ActionId, SelfMode)>,
    /// Action-callable pure methods (`fn`) of the trait.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fns: Vec<FnId>,
    /// Invariant/property-only methods (`spec fn`) of the trait.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spec_fns: Vec<FnId>,
}

/// A model and everything it uses, closed over: no free names, no unbound constants.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Program {
    /// The source files, for [`Span::file`].
    pub files: Vec<String>,
    /// Every type an expression or a declaration has, each once: equal types have equal [`Ty`].
    pub tys: Vec<Type>,
    /// Structs, variants and atom types.
    pub types: Vec<TypeDef>,
    pub consts: Vec<Const>,
    pub fns: Vec<Function>,
    pub actions: Vec<Action>,
    /// The struct every state is a value of.
    pub state: TypeId,
    pub model: Model,
    /// The structs' derived fields and how a trace observes them (F0012), when any struct
    /// the state holds has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived: Option<Derived>,
    /// Concrete trait bindings active in this model.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub traits: Vec<TraitMeta>,
    /// `(state_field_index, trait_index)` for each linear opaque `any Trait` field on `State`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub opaque_fields: Vec<(u32, u32)>,
    /// Actions statically proved total (cannot yield zero successors on any path).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub total_actions: Vec<ActionId>,
}

/// Derived fields (F0012): `name: T = value` in a struct is a function of the struct, never
/// stored, that a system's trace or a driver observes like a field.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Derived {
    /// Every derived field, by struct, in the order each struct declares them.
    pub fields: Vec<DerivedField>,
    /// `fn(self: State) -> O`: the derived fields of a state, at the places the state holds
    /// them. `O` is the state's observed type.
    pub observe: FnId,
    /// Each type that holds a derived field, and its observed type: a struct with derived fields,
    /// or with fields that hold one, is observed as a struct of its own (named `S'`) with those
    /// fields, the stored ones by their observed type, in declared order, then the derived
    /// ones; a map or a sequence of those, as a map or a sequence of their observed type.
    pub observed: Vec<(Ty, Ty)>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DerivedField {
    pub owner: TypeId,
    pub name: String,
    pub ty: Ty,
    /// `fn(self: owner) -> ty`.
    pub fun: FnId,
    pub span: Span,
}

impl Derived {
    /// The observed type of `ty`, if it holds a derived field.
    pub fn observed(&self, ty: Ty) -> Option<Ty> {
        self.observed.iter().find(|(t, _)| *t == ty).map(|(_, o)| *o)
    }

    /// The derived fields of the struct `owner`, in declared order.
    pub fn of(&self, owner: TypeId) -> impl Iterator<Item = &DerivedField> {
        self.fields.iter().filter(move |f| f.owner == owner)
    }
}

macro_rules! id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub u32);

        impl $name {
            pub fn index(self) -> usize {
                self.0 as usize
            }
        }
    };
}

id!(
    /// An index into [`Program::tys`].
    Ty
);
id!(
    /// An index into [`Program::types`].
    TypeId
);
id!(
    /// An index into [`Program::consts`].
    ConstId
);
id!(
    /// An index into [`Program::fns`].
    FnId
);
id!(
    /// An index into [`Program::actions`].
    ActionId
);
id!(
    /// An index into the `locals` of the [`Function`], [`Action`], [`Const`], [`Property`] or
    /// [`Fairness`] the expression is in.
    LocalId
);

/// Where something is in the source: byte offsets into [`Program::files`]`[file]`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Span {
    pub file: u32,
    pub lo: u32,
    pub hi: u32,
}

/// A type. Every type but [`Type::Int`], [`Type::Nat`] and [`Type::Seq`] has finitely many
/// values once the constants are known, and a [`Type::Set`] or [`Type::Map`] of finite types is
/// finite too.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    Bool,
    /// A 64-bit signed integer. Overflow is an error.
    Int,
    /// The integers `lo..=hi`, both ends included and both constants. A range is an `Int` with
    /// a bound: arithmetic on it gives `Int`, and the bound is checked where RFD0001 says types
    /// are checked (every reached state).
    Range {
        lo: ConstId,
        hi: ConstId,
    },
    /// A natural number: an integer `>= 0`, with no upper bound in the language (RFD0018). Its
    /// values are [`Value::Int`]s, and a `Nat` is an `Int` wherever an `Int` is expected.
    ///
    /// In a program from the front end no value of this type is negative: an `Int` becomes a
    /// `Nat` only through [`Builtin::ToNat`], which fails on a negative integer, or as a literal
    /// the front end saw is `>= 0`, or as `+`, `*`, `/` or `%` of two `Nat`s. A backend may rely
    /// on it. `spock check` holds a `Nat` in 64 bits, as an `Int`, so one above `i64::MAX` is an
    /// overflow error there; `spock prove` and `--symbolic` reason about every natural number.
    Nat,
    /// A struct, a variant or an atom type of [`Program::types`].
    Def(TypeId),
    Set(Ty),
    /// A finite map: a function from a finite set of keys of the first type to values of the
    /// second. Its keys are any subset of the key type, so a map can grow and shrink.
    Map(Ty, Ty),
    /// A finite sequence, indexed from 0.
    Seq(Ty),
    Tuple(Vec<Ty>),
    /// A nominal machine integer, distinct even from an Int or a range with the same bounds.
    BitVec(bitvec::BitVecType),
    /// A sized floating-point scalar (`f8`, `f16`, `f32`, `f64`).
    Float(float::FloatType),
    /// An exact `gcd`-normalized rational number (`p / q`, `q > 0`).
    Rational,
    /// A Unicode scalar value (`'a'`, `'🖖'`).
    Char,
    /// A valid UTF-8 string (`"hello 🖖"`).
    String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TypeDef {
    pub name: String,
    pub kind: TypeDefKind,
    pub span: Span,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum TypeDefKind {
    /// Fields in the order they are declared.
    Struct(Vec<Field>),
    /// Constructors in the order they are declared. A constructor's index is its position.
    Variant(Vec<Ctor>),
    /// An abstract type (`type Proc;`) and the atoms the model gave it (`type Proc = {a, b};`),
    /// in the model's order. An atom's index is its position.
    Atoms(Vec<String>),
    /// An unbound abstract type (`type RM;`) for symbolic checking or inductive proofs
    /// (`spock prove` / `spock check --symbolic`, RFD0009).
    Abstract,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub ty: Ty,
    pub span: Span,
}

impl Field {
    /// Returns `true` if this is a `#field` ghost field.
    pub fn is_ghost(&self) -> bool {
        self.name.starts_with('#')
    }
}

/// A constructor of a variant. Its payload is its fields, in order. A positional payload
/// (`Some(T)`) has fields named `0`, `1`, and so on; a constructor without a payload has none.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Ctor {
    pub name: String,
    pub fields: Vec<Field>,
    pub span: Span,
}

/// A constant: a module's `const N: Int;` with the value the model gave it (or `None` when left
/// unbound for `spock prove` / `spock check --symbolic`), or a constant the front end made, such
/// as the bounds of a range. Its value may use earlier constants but no state.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Const {
    pub name: String,
    pub ty: Ty,
    pub locals: Vec<Local>,
    pub value: Option<Expr>,
    pub span: Span,
}

/// A variable of a body: a parameter, a `let`, or a binder of a quantifier, a `choose`, a
/// comprehension, a pattern or a step.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Local {
    pub name: String,
    pub ty: Ty,
    pub span: Span,
}

/// A pure function: `fn f(params) -> T { body }`, or a lifted closure. It may be recursive.
/// A method's first parameter is `self`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Function {
    pub name: String,
    /// The parameters are `locals[0..params]`.
    pub params: u32,
    pub locals: Vec<Local>,
    pub ret: Ty,
    pub body: Expr,
    /// Whether the function can call itself, directly or through other functions. Actions
    /// can't: the front end rejects an action that binds itself.
    pub recursive: bool,
    pub span: Span,
}

/// An action: `action f(params) -> State { body }`. Its successors are the states its body
/// yields, none or many. An `init` action has no `self`; any other has `self: State` first.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub name: String,
    /// The parameters are `locals[0..params]`.
    pub params: u32,
    pub locals: Vec<Local>,
    pub body: Step,
    pub span: Span,
}

/// The body of an action: a tree of choices whose leaves yield states or stop.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Yield one successor. The model's `init` and `next`, and the actions they bind, yield
    /// values of the state type. An action of another struct, such as the one a refinement
    /// checks `enabled` of, yields values of its `self`'s type.
    Yield(Expr),
    /// Yield nothing: the action is not enabled on this path.
    Stop,
    Let {
        local: LocalId,
        value: Expr,
        then: Box<Step>,
    },
    /// One branch for each element of `domain`, with `local` bound to it. An empty domain has
    /// no branches.
    OneOf {
        local: LocalId,
        domain: Domain,
        then: Box<Step>,
    },
    /// Every branch: the successors are all of theirs.
    Any(Vec<Step>),
    If {
        cond: Expr,
        then: Box<Step>,
        otherwise: Box<Step>,
    },
    /// The first arm whose pattern matches. The front end checks that the arms cover every
    /// value; in a program that isn't from it, no arm matching is an error at the scrutinee.
    Match {
        scrutinee: Expr,
        arms: Vec<(Pattern, Step)>,
    },
    /// One branch for each successor of `action(args)`, with `local` bound to it.
    /// `self.a(x)` in tail position is a bind whose `then` yields `local`.
    Bind {
        local: LocalId,
        action: ActionId,
        args: Vec<Expr>,
        then: Box<Step>,
    },
    /// One choice with a positive-probability outcome for each element of the set.
    /// An empty set disables the choice. The result is a state, not a continuation
    /// that can discard outcomes or introduce another scheduler decision.
    Random {
        local: LocalId,
        domain: Domain,
        outcome: Expr,
    },
}

/// What a quantifier, `choose`, comprehension or [`Step::OneOf`] ranges over.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Domain {
    /// The elements of a set.
    Set(Expr),
    /// Every value of a finite type: `all p: Proc { .. }`.
    Type(Ty),
    /// The elements of a sequence, in order, an element that occurs twice twice: `sum x in s`
    /// and `[v for x in s]` (F0012). Only those two take one.
    Seq(Expr),
}

impl Domain {
    /// The set or the sequence a binder ranges over, for a domain that is a value.
    pub fn expr(&self) -> Option<&Expr> {
        match self {
            Domain::Set(e) | Domain::Seq(e) => Some(e),
            Domain::Type(_) => None,
        }
    }

    pub fn expr_mut(&mut self) -> Option<&mut Expr> {
        match self {
            Domain::Set(e) | Domain::Seq(e) => Some(e),
            Domain::Type(_) => None,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct Expr {
    pub kind: ExprKind,
    pub ty: Ty,
    pub span: Span,
}

impl Clone for Expr {
    fn clone(&self) -> Self {
        clone_expr_iter(self)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum ExprKind {
    Bool(bool),
    Int(i64),
    /// An atom of an atom type, by index.
    Atom(TypeId, u32),
    Const(ConstId),
    Local(LocalId),
    /// A struct's field, by index.
    Field(Box<Expr>, u32),
    /// A tuple's component, by index.
    Component(Box<Expr>, u32),
    /// `map[key]`, an error if `key` isn't a key, or `seq[i]`, an error if `i` is out of range.
    Index(Box<Expr>, Box<Expr>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Builtin(Builtin, Vec<Expr>),
    Call(FnId, Vec<Expr>),
    If {
        cond: Box<Expr>,
        then: Box<Expr>,
        otherwise: Box<Expr>,
    },
    /// The first arm whose pattern matches. The front end checks that the arms cover every
    /// value; in a program that isn't from it, no arm matching is an error at the scrutinee.
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<(Pattern, Expr)>,
    },
    Let {
        local: LocalId,
        value: Box<Expr>,
        body: Box<Expr>,
    },
    /// A struct with every field, in the declared order.
    Struct(TypeId, Vec<Expr>),
    /// A variant's constructor, by index, with its payload in order.
    Ctor(TypeId, u32, Vec<Expr>),
    Tuple(Vec<Expr>),
    Set(Vec<Expr>),
    Seq(Vec<Expr>),
    /// A map from its keys to its values. A key given twice is an error.
    Map(Vec<(Expr, Expr)>),
    /// `base` with each path replaced, in order: `S { ..base, f: v }`, `m.update(k, v)` or
    /// `s.update(i, v)`, with an update of a part of what they replace as a longer path,
    /// `[k].f`. A map key that isn't there is added.
    Update {
        base: Box<Expr>,
        updates: Vec<(Vec<PathStep>, Expr)>,
    },
    /// `all` (`exists == false`) or `any` (`exists == true`) over every combination of the
    /// binders' domains. A later domain may use earlier binders.
    Quant {
        exists: bool,
        binders: Vec<(LocalId, Domain)>,
        body: Box<Expr>,
    },
    /// The least element of `domain`, in spock's value order, for which `body` holds; an error
    /// if there is none.
    Choose {
        local: LocalId,
        domain: Box<Domain>,
        body: Box<Expr>,
    },
    /// `{ value for binders if filter }`: the set of `value` for every combination for which
    /// `filter` holds.
    SetOf {
        binders: Vec<(LocalId, Domain)>,
        filter: Option<Box<Expr>>,
        value: Box<Expr>,
    },
    /// `[ value for binders if filter ]`: `value` for every combination for which `filter`
    /// holds, in the order the binders visit them, the first binder outermost (F0012). A set
    /// domain is visited in spock's value order.
    SeqOf {
        binders: Vec<(LocalId, Domain)>,
        filter: Option<Box<Expr>>,
        value: Box<Expr>,
    },
    /// `sum binders { value }`: the sum of `value`, an `Int` or a `Nat`, over every combination
    /// of the binders; 0 when there is none (F0012). Equal values each count, unlike a sum over
    /// a set comprehension. Overflow is an error, as with `+`; under a symmetry, when the
    /// positive or the negative values add up past an `Int`, whatever their order (RFD0007).
    SumOf {
        binders: Vec<(LocalId, Domain)>,
        value: Box<Expr>,
    },
    /// `{ local -> value for local in domain }`: the map from each element to its value.
    MapOf {
        local: LocalId,
        domain: Box<Domain>,
        value: Box<Expr>,
    },
    /// Whether `action(args)` has a successor.
    Enabled(ActionId, Vec<Expr>),
    /// A checked literal including its signedness and width, with all 64 bits intact.
    BitVec(bitvec::BitVec),
    /// A sized floating-point literal with canonical bits.
    Float(float::FloatVal),
    /// An exact canonical rational literal.
    Rational(rational::Rational),
    /// A Unicode scalar literal (`'a'`, `'🖖'`).
    Char(char),
    /// A UTF-8 string literal (`"hello"`).
    Str(String),
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum PathStep {
    Field(u32),
    Component(u32),
    /// A map key or a sequence index.
    Index(Expr),
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnOp {
    Not,
    Neg,
}

/// `And`, `Or` and `Implies` evaluate their right side only when they need it. Arithmetic is
/// on `Int`; overflow and division by zero are errors. `Div` rounds toward zero and `Rem` has
/// the sign of the dividend, as in Rust.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BinOp {
    And,
    Or,
    Implies,
    /// Any two values of the same type.
    Eq,
    Ne,
    /// Integers only.
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    /// Sets: `|`, `&` and `-`.
    Union,
    Intersect,
    Diff,
    /// `x in s`.
    In,
    /// `s <= t` on sets: every element of `s` is in `t`.
    Subset,
    /// `a ++ b` on sequences.
    Concat,
}

/// The callable whose entry or return is checked by a contract.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ContractOwner {
    Function(FnId),
    Action(ActionId),
}

impl ContractOwner {
    pub fn name(self, program: &Program) -> &str {
        match self {
            Self::Function(id) => &program.fns[id.index()].name,
            Self::Action(id) => &program.actions[id.index()].name,
        }
    }
}

/// The built-in functions. Each lists its arguments.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Builtin {
    /// Strict assertion returning true on success. The first argument is the
    /// predicate, followed by the original parameters and (for an ensures
    /// clause) the result local. A false predicate is a violation, never a guard.
    Contract {
        owner: ContractOwner,
        post: bool,
    },
    /// `(set | seq | map) -> Int`: the number of elements or keys.
    Len,
    /// `map -> Set<K>`.
    Keys,
    /// `(map, key) -> Bool`.
    HasKey,
    /// `(map, key) -> map`: without that key.
    Remove,
    /// `(lo: Int, hi: Int) -> Set<Int>`: `lo..=hi`.
    RangeSet,
    /// `(lo: Int, hi: Int) -> Set<Int>`: `lo..hi` (empty when `lo >= hi`, including `hi == i64::MIN`).
    RangeSetExcl,
    /// `Set<Set<T>> -> Set<T>`.
    UnionAll,
    /// `Set<T> -> Set<Set<T>>`.
    Subsets,
    /// `(Set<K>, Set<V>) -> Set<Map<K, V>>`: every map whose keys are exactly the first set.
    Maps,
    /// `(seq, T) -> seq`: `x` appended.
    Push,
    /// `Seq<T> -> T`, an error if it is empty.
    Head,
    /// `Seq<T> -> Seq<T>`, an error if it is empty.
    Tail,
    /// `(seq, from: Int, to: Int) -> seq`: the elements `from..to`.
    Slice,
    /// `Seq<T> -> Set<T>`.
    Elements,
    /// `Set<Int> -> Int`, an error if empty. Of a `Set<Nat>`, a `Nat`.
    Min,
    Max,
    /// `Int -> Nat`: the same integer, an evaluation error if it is negative. The only way the
    /// front end turns an `Int` it can't see is natural into a `Nat` (RFD0018).
    ToNat,
    /// Arithmetic, order, bits or an explicit checked conversion on machine integers.
    BitVec(bitvec::BvOp),
    /// `Bool -> Bool`: the argument, or `false` where evaluating it is undefined (RFD0001's
    /// errors on values, such as a missing map key or an empty `choose`). A limit, such as a
    /// recursion too deep, is still an error. No spec writes it: `--cover` wraps each goal in
    /// it, so a goal undefined in a state is not met there and the search goes on.
    Defined,
    /// Sized IEEE 754 / OCP FP8 floating-point operations.
    Float(float::FloatOp),
    /// Exact rational arithmetic and conversion operations.
    Rational(RationalOp),
    /// Unicode character and UTF-8 string operations.
    Text(TextOp),
}

/// Operations on exact [`Type::Rational`] values.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RationalOp {
    New,
    FromInt,
    Num,
    Den,
    Add,
    Sub,
    Mul,
    Div,
    Neg,
    Abs,
    Lt,
    Le,
    Gt,
    Ge,
    Floor,
    Ceil,
    Trunc,
    Round,
    IsInt,
}

/// Operations on Unicode [`Type::Char`] and UTF-8 [`Type::String`].
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextOp {
    /// `Char -> Int` (Unicode scalar codepoint `0..=0x10FFFF`).
    CharCode,
    /// `Int -> Option<Char>` (`Some(c)` for valid Unicode scalars, `None` otherwise).
    CharFromCode,
    /// `Char -> Int` (UTF-8 encoded length in bytes, `1..=4`).
    CharLenUtf8,
    /// `Char -> Bool`.
    CharIsAscii,
    /// `Char -> String`.
    CharToString,
    /// `String -> Int` (Unicode scalar count).
    StrLen,
    /// `String -> Int` (UTF-8 byte length).
    StrByteLen,
    /// `(String, String) -> String`.
    StrConcat,
    /// `(String, Int) -> Char` (0-indexed Unicode scalar access).
    StrIndex,
    /// `(String, Int, Int) -> String` (`[lo, hi)` Unicode scalar slice).
    StrSlice,
    /// `String -> Seq<Char>` (Unicode scalar values).
    StrChars,
    /// `String -> Seq<u8>` (UTF-8 bytes).
    StrBytes,
    /// `Seq<Char> -> String`.
    StrFromChars,
    /// `(String, String) -> Bool`.
    StrContains,
    /// `(String, String) -> Bool`.
    StrStartsWith,
    /// `(String, String) -> Bool`.
    StrEndsWith,
    /// `(Char, Char) -> Bool` or `(String, String) -> Bool`.
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Pattern {
    Wild,
    Bind(LocalId),
    Bool(bool),
    Int(i64),
    Atom(TypeId, u32),
    /// A constructor and patterns for its payload, in order.
    Ctor(TypeId, u32, Vec<Pattern>),
    /// A struct pattern: `State { a, b: p, .. }`, fields in declaration order.
    Struct(TypeId, Vec<Pattern>),
    Tuple(Vec<Pattern>),
    /// Alternatives, which bind the same locals.
    Or(Vec<Pattern>),
    BitVec(bitvec::BitVec),
    Float(float::FloatVal),
    Rational(rational::Rational),
    Char(char),
    Str(String),
}

/// What a model checks. The functions it names have these shapes, which
/// [`Program::validate`] checks:
/// - `init`: an action without parameters.
/// - `next`: an action whose only parameter is `self: State`.
/// - assumptions: `fn() -> Bool`.
/// - invariants and constraints: `fn(self: State) -> Bool`.
/// - step properties and step constraints: `fn(self: State, next: State) -> Bool`.
/// - `view`: `fn(self: State) -> T`.
/// - `terminal`: `fn(self: State) -> Bool`, only when `deadlock` is true.
/// - `hidden`: actions with `self: State`, but `init` and `next`.
/// - `inputs`: actions with `self: State` that aren't hidden; `environment`: hidden actions.
/// - `log`: an action with `self: State` and one more parameter, the line.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Model {
    pub name: String,
    pub init: ActionId,
    pub next: ActionId,
    /// The actions of `next` a system doesn't log, as a lost message: when the engine checks
    /// a trace, any number of their steps may come between two lines (RFD0008). Checking the
    /// model ignores them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden: Vec<ActionId>,
    /// The actions a test of a system gives it, its inputs (F0010, F0011): every other action
    /// that isn't hidden is the system's own, a step it takes by itself that a test waits
    /// for. `None` when the model doesn't say, and then every action a line names is an input
    /// and the system owes nothing (no quiescence check). Read it through [`Model::role`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs: Option<Vec<ActionId>>,
    /// The hidden actions that are the environment's, as a lossy network's losses (F0010);
    /// those not listed are the system's own internal steps. Only with `inputs`. `None` when
    /// the model doesn't say, and then every hidden action is the environment's. Read it
    /// through [`Model::role`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<Vec<ActionId>>,
    /// The action that maps a line of the system's own log to the steps it stands for
    /// (RFD0008 Slice 2): `fn(self: State, line: L) -> State`. A trace event that names it,
    /// with the line as its one argument, is matched by its successors that are steps of
    /// `next` from the same state, or the state itself (a stutter).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log: Option<ActionId>,
    /// TLA+'s `ASSUME`: functions of the constants alone, each true, checked in this order
    /// before the initial states. A model whose `init` yields nothing checks only these.
    pub assumptions: Vec<FnId>,
    /// Must hold in every state found, in this order.
    pub invariants: Vec<FnId>,
    /// Inductive invariant conjuncts proved by `spock prove` (RFD0009): `Init => Ind`,
    /// `Ind /\ Next => Ind'`, and `Ind => invariants`. When empty, `spock prove` uses
    /// `invariants` directly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inductive: Vec<FnId>,
    /// Must hold for every step `(s, t)` found, to a new state or not: TLA+'s `[][P]_vars`.
    pub step_properties: Vec<FnId>,
    /// A state that fails one, initial or a successor, is checked but not counted or
    /// explored, as with TLC's `CONSTRAINT`. A state whose successors all fail is not a
    /// deadlock.
    pub constraints: Vec<FnId>,
    /// The successor of a step that fails one is checked, and the step's step properties,
    /// but the successor isn't counted or explored, as with TLC's `ACTION_CONSTRAINT`.
    pub step_constraints: Vec<FnId>,
    pub properties: Vec<Property>,
    pub fairness: Vec<Fairness>,
    /// Atom types whose atoms can be permuted without changing any answer.
    pub symmetry: Vec<TypeId>,
    /// States with equal views are the same state.
    pub view: Option<FnId>,
    /// Whether a state where `next` has no successor, before constraints, is an error.
    pub deadlock: bool,
    /// When `deadlock` is true, a state with no successor where this `fn(self: State) -> Bool`
    /// holds is a valid terminal state, not a deadlock (and stutters for liveness).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<FnId>,
    pub span: Span,
}

/// Who makes a step happen (F0011).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Giver {
    /// A test's input: a driver gives it.
    Test,
    /// The implementation's own step: a test waits for it, and the model's fairness of it is
    /// what the implementation owes.
    System,
    /// What the implementation doesn't control, as a network losing a message.
    Environment,
}

/// Whether the implementation's log shows a step (RFD0008's `hidden`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    Logged,
    Hidden,
}

/// The one per-action declaration every reader of ownership derives from (F0011): who gives
/// a step, and whether the log shows it. A test gives only logged steps, and the environment
/// takes only hidden ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Role {
    pub giver: Giver,
    pub seen: Visibility,
}

impl Role {
    /// A step a driver gives: the test's.
    pub fn input(self) -> bool {
        self.giver == Giver::Test
    }

    /// A step of the system's that its log shows: a test waits for it (F0010).
    pub fn own(self) -> bool {
        self == Role { giver: Giver::System, seen: Visibility::Logged }
    }

    pub fn hidden(self) -> bool {
        self.seen == Visibility::Hidden
    }
}

impl Model {
    /// `action`'s role, from `hidden`, `inputs` and `environment`. A model without `inputs`
    /// makes every logged action an input and every hidden one the environment's, as before
    /// F0010.
    pub fn role(&self, action: ActionId) -> Role {
        if self.hidden.contains(&action) {
            let environment = self.environment.as_ref().is_none_or(|e| e.contains(&action));
            let giver = if environment { Giver::Environment } else { Giver::System };
            Role { giver, seen: Visibility::Hidden }
        } else {
            let input = self.inputs.as_ref().is_none_or(|i| i.contains(&action));
            let giver = if input { Giver::Test } else { Giver::System };
            Role { giver, seen: Visibility::Logged }
        }
    }
}

/// A temporal property: `always(..)`, `eventually(..)`, `leads_to(..)`, `guarantees(..)`,
/// `exists_var`, and `forall_var` of state and step predicates, which must hold on every behavior
/// that satisfies the model's fairness. A step predicate has `always`, `eventually` or `leads_to`
/// around it, through any `!`, `&&`, `||`, `==>` and quantifiers: it is TLA+'s `[A]_state` under
/// `always` and `<<A>>_state` under `eventually`, as the nearest one says once negations are
/// pushed to the predicates.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Property {
    pub name: String,
    /// The binders of [`Temporal::All`], [`Temporal::Any`], [`Temporal::ExistsVar`], and
    /// [`Temporal::ForallVar`].
    pub locals: Vec<Local>,
    pub formula: Temporal,
    pub span: Span,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Temporal {
    /// `pred(state, args)`: a `fn(self: State, ..) -> Bool` of the current state. The args are
    /// expressions over the property's locals.
    State(FnId, Vec<Expr>),
    /// `pred(state, next, args)`: a `fn(self: State, next: State, ..) -> Bool` of a step.
    Step(FnId, Vec<Expr>),
    Not(Box<Temporal>),
    And(Vec<Temporal>),
    Or(Vec<Temporal>),
    Implies(Box<Temporal>, Box<Temporal>),
    Always(Box<Temporal>),
    Eventually(Box<Temporal>),
    /// `leads_to(p, q)`: TLA+'s `p ~> q`.
    LeadsTo(Box<Temporal>, Box<Temporal>),
    /// Abadi–Lamport while-plus `F -+-> G`: `rhs` holds at least one step longer than
    /// `lhs` along every finite prefix.
    Guarantees(Box<Temporal>, Box<Temporal>),
    /// For every element of a constant domain.
    All(LocalId, Domain, Box<Temporal>),
    Any(LocalId, Domain, Box<Temporal>),
    /// TLA+ `\EE x : T . F` (stuttering-closed behavioral existential).
    /// `pre` holds `x` at the current state; `post` holds `x'` at the next state
    /// (permitted only inside `Temporal::Step` arguments).
    ExistsVar {
        pre: LocalId,
        post: LocalId,
        domain: Domain,
        body: Box<Temporal>,
    },
    /// TLA+ `\AA x : T . F` (stuttering-closed behavioral universal).
    ForallVar {
        pre: LocalId,
        post: LocalId,
        domain: Domain,
        body: Box<Temporal>,
    },
    /// A state formula of branching time, checked at every initial state. Only at the root:
    /// its path quantifiers do not range over the enclosing path of an LTL formula.
    Branch(Box<BranchFormula>),
    /// A closed history predicate. Currently supported only directly under a whole-property
    /// `Always`. It is not a state predicate: the same state can have different histories.
    Past(Box<PastFormula>),
    /// A whole-property question about reaching a closed state predicate on the MDP.
    Probability(ProbabilityOp, FnId),
}

/// `weakly_fair(..)` or `strongly_fair(..)` of an action, for every combination of the binders'
/// constant domains: TLA+'s `\A p \in P: WF_vars(A(p))`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Fairness {
    pub strong: bool,
    pub locals: Vec<Local>,
    pub binders: Vec<(LocalId, Domain)>,
    /// The action, applied to the state and to `args`, which are expressions over the binders.
    pub action: ActionId,
    pub args: Vec<Expr>,
    /// What a step of the action must change to count: a `fn(self: State) -> T`. Without one,
    /// any step that changes the state counts.
    pub changes: Option<FnId>,
    pub span: Span,
}

impl Step {
    /// Preorder, without recursing even on long chains of action statements.
    pub fn nodes(&self) -> impl Iterator<Item = &Step> {
        let mut todo = vec![self];
        std::iter::from_fn(move || {
            let step = todo.pop()?;
            match step {
                Step::Let { then, .. } | Step::OneOf { then, .. } | Step::Bind { then, .. } => {
                    todo.push(then);
                }
                Step::Any(arms) => todo.extend(arms.iter().rev()),
                Step::Match { arms, .. } => todo.extend(arms.iter().rev().map(|(_, arm)| arm)),
                Step::If { then, otherwise, .. } => {
                    todo.push(otherwise);
                    todo.push(then);
                }
                Step::Random { .. } | Step::Stop | Step::Yield(_) => {}
            }
            Some(step)
        })
    }

    /// Calls `expr` on every expression in the step, as [`Expr::visit`] does, and `bind` on the
    /// action of every [`Step::Bind`].
    pub fn visit(&self, expr: &mut dyn FnMut(&Expr), bind: &mut dyn FnMut(ActionId)) {
        for step in self.nodes() {
            match step {
                Step::Yield(e) => e.visit(expr),
                Step::Stop | Step::Any(_) => {}
                Step::Let { value, .. } => value.visit(expr),
                Step::OneOf { domain, .. } | Step::Random { domain, .. } => {
                    if let Domain::Set(set) | Domain::Seq(set) = domain {
                        set.visit(expr);
                    }
                    if let Step::Random { outcome, .. } = step {
                        outcome.visit(expr);
                    }
                }
                Step::If { cond, .. } => cond.visit(expr),
                Step::Match { scrutinee, .. } => scrutinee.visit(expr),
                Step::Bind { action, args, .. } => {
                    bind(*action);
                    args.iter().for_each(|a| a.visit(expr));
                }
            }
        }
    }
}

impl Expr {
    /// Calls `f` on this expression and every expression inside it, outside in.
    pub fn visit(&self, f: &mut dyn FnMut(&Expr)) {
        // Explicit stack with children pushed in reverse so visit order matches recursion
        // without consuming machine stack on long expression chains.
        let mut todo = vec![self];
        while let Some(e) = todo.pop() {
            f(e);
            let at = todo.len();
            e.children(&mut |c| todo.push(c));
            todo[at..].reverse();
        }
    }

    /// Calls `f` on each expression directly inside this one, in order.
    fn children<'a>(&'a self, f: &mut dyn FnMut(&'a Expr)) {
        fn domain<'a>(d: &'a Domain, f: &mut dyn FnMut(&'a Expr)) {
            if let Some(e) = d.expr() {
                f(e);
            }
        }
        match &self.kind {
            ExprKind::Bool(_)
            | ExprKind::Int(_)
            | ExprKind::BitVec(_)
            | ExprKind::Float(_)
            | ExprKind::Rational(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::Atom(..)
            | ExprKind::Const(_)
            | ExprKind::Local(_) => {}
            ExprKind::Field(a, _) | ExprKind::Component(a, _) | ExprKind::Unary(_, a) => f(a),
            ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => {
                f(a);
                f(b);
            }
            ExprKind::Builtin(_, args)
            | ExprKind::Call(_, args)
            | ExprKind::Struct(_, args)
            | ExprKind::Ctor(_, _, args)
            | ExprKind::Tuple(args)
            | ExprKind::Set(args)
            | ExprKind::Seq(args)
            | ExprKind::Enabled(_, args) => args.iter().for_each(f),
            ExprKind::If { cond, then, otherwise } => {
                f(cond);
                f(then);
                f(otherwise);
            }
            ExprKind::Match { scrutinee, arms } => {
                f(scrutinee);
                arms.iter().for_each(|(_, arm)| f(arm));
            }
            ExprKind::Let { value, body, .. } => {
                f(value);
                f(body);
            }
            ExprKind::Map(pairs) => pairs.iter().for_each(|(k, v)| {
                f(k);
                f(v);
            }),
            ExprKind::Update { base, updates } => {
                f(base);
                for (path, value) in updates {
                    for step in path {
                        if let PathStep::Index(key) = step {
                            f(key);
                        }
                    }
                    f(value);
                }
            }
            ExprKind::Quant { binders, body, .. } => {
                binders.iter().for_each(|(_, d)| domain(d, f));
                f(body);
            }
            ExprKind::SetOf { binders, filter, value }
            | ExprKind::SeqOf { binders, filter, value } => {
                binders.iter().for_each(|(_, d)| domain(d, f));
                if let Some(filter) = filter {
                    f(filter);
                }
                f(value);
            }
            ExprKind::SumOf { binders, value } => {
                binders.iter().for_each(|(_, d)| domain(d, f));
                f(value);
            }
            ExprKind::Choose { domain: d, body: value, .. }
            | ExprKind::MapOf { domain: d, value, .. } => {
                domain(d, f);
                f(value);
            }
        }
    }

    /// Calls `f` on every constant this expression uses.
    pub fn consts(&self, f: &mut impl FnMut(ConstId)) {
        self.visit(&mut |e| {
            if let ExprKind::Const(id) = e.kind {
                f(id);
            }
        });
    }
}

impl Program {
    /// Whether some expression is a sequence comprehension or a `sum` (F0012), which the
    /// SMT and GPU backends decline.
    pub fn uses_folds(&self) -> bool {
        let is_fold = |e: &Expr| matches!(e.kind, ExprKind::SeqOf { .. } | ExprKind::SumOf { .. });
        let fold = |e: &Expr| {
            let mut found = false;
            e.visit(&mut |e| found |= is_fold(e));
            found
        };
        self.consts.iter().filter_map(|c| c.value.as_ref()).any(fold)
            || self.fns.iter().any(|f| fold(&f.body))
            || self.actions.iter().any(|a| {
                let mut found = false;
                a.body.visit(&mut |e| found |= is_fold(e), &mut |_| {});
                found
            })
    }

    /// Used to exclude rewrites and backends that cannot preserve failing calls.
    pub fn has_contracts(&self) -> bool {
        let mut found = false;
        let mut visit = |e: &Expr| {
            found |= matches!(e.kind, ExprKind::Builtin(Builtin::Contract { .. }, _));
        };
        for f in &self.fns {
            f.body.visit(&mut visit);
        }
        for a in &self.actions {
            a.body.visit(&mut visit, &mut |_| {});
        }
        found
    }

    pub fn ty(&self, ty: Ty) -> &Type {
        &self.tys[ty.index()]
    }

    pub fn def(&self, id: TypeId) -> &TypeDef {
        &self.types[id.index()]
    }

    /// The fields of the state struct.
    pub fn state_fields(&self) -> &[Field] {
        match &self.def(self.state).kind {
            TypeDefKind::Struct(fields) => fields,
            _ => &[],
        }
    }

    /// Whether `action` is statically certified total (cannot yield zero successors).
    pub fn is_total_action(&self, action: ActionId) -> bool {
        self.total_actions.contains(&action)
    }

    /// Returns the index into [`Program::traits`] if `state_field` is a linear opaque `any Trait`
    /// field on `State`.
    pub fn opaque_field_trait(&self, state_field: u32) -> Option<usize> {
        self.opaque_fields.iter().find_map(|&(f, t)| (f == state_field).then_some(t as usize))
    }

    /// Returns `(trait_index, SelfMode)` if `action` is a concrete trait action method.
    pub fn trait_action_info(&self, action: ActionId) -> Option<(usize, SelfMode)> {
        for (ti, tr) in self.traits.iter().enumerate() {
            if let Some(&(_, mode)) = tr.actions.iter().find(|&&(a, _)| a == action) {
                return Some((ti, mode));
            }
        }
        None
    }

    /// Whether `step` is guaranteed to yield at least one successor (cannot hit `Stop`, an
    /// empty `Any`, an empty `OneOf`/`Random` domain, or a potentially-stopping action).
    pub fn step_is_total(&self, step: &Step) -> bool {
        match step {
            Step::Yield(_) => true,
            Step::Stop => false,
            Step::Let { then, .. } => self.step_is_total(then),
            Step::OneOf { domain, then, .. } => {
                self.domain_always_nonempty(domain) && self.step_is_total(then)
            }
            Step::Random { domain, .. } => self.domain_always_nonempty(domain),
            Step::Any(branches) => {
                !branches.is_empty() && branches.iter().any(|b| self.step_is_total(b))
            }
            Step::If { then, otherwise, .. } => {
                self.step_is_total(then) && self.step_is_total(otherwise)
            }
            Step::Match { arms, .. } => {
                !arms.is_empty() && arms.iter().all(|(_, arm)| self.step_is_total(arm))
            }
            Step::Bind { action, then, .. } => {
                self.is_total_action(*action) && self.step_is_total(then)
            }
        }
    }

    /// Whether `step` is both total and deterministic: yields exactly one expression (no `Stop`,
    /// `OneOf`, `Random`, `Any` with != 1 arm, or `Bind`). Ideal for folding post-commit
    /// `match`/`if` continuations into conditional writes or SMT `ite` terms.
    pub fn step_is_det_total(&self, step: &Step) -> bool {
        match step {
            Step::Yield(_) => true,
            Step::Let { then, .. } => self.step_is_det_total(then),
            Step::If { then, otherwise, .. } => {
                self.step_is_det_total(then) && self.step_is_det_total(otherwise)
            }
            Step::Match { arms, .. } => {
                !arms.is_empty() && arms.iter().all(|(_, arm)| self.step_is_det_total(arm))
            }
            Step::Any(branches) if branches.len() == 1 => self.step_is_det_total(&branches[0]),
            Step::Stop
            | Step::OneOf { .. }
            | Step::Random { .. }
            | Step::Any(_)
            | Step::Bind { .. } => false,
        }
    }

    /// Conservative check that `domain` is guaranteed non-empty for every valuation.
    pub fn domain_always_nonempty(&self, domain: &Domain) -> bool {
        match domain {
            Domain::Set(_) | Domain::Seq(_) => false,
            Domain::Type(ty) => match self.ty(*ty) {
                Type::Bool => true,
                Type::Def(id) => match &self.def(*id).kind {
                    TypeDefKind::Atoms(atoms) => !atoms.is_empty(),
                    TypeDefKind::Variant(ctors) => ctors.iter().any(|c| c.fields.is_empty()),
                    _ => false,
                },
                _ => false,
            },
        }
    }

    /// Computes all actions in `self` that are guaranteed to yield at least one successor
    /// (conservative bottom-up fixpoint over `actions`).
    pub fn compute_total_actions(&self) -> Vec<ActionId> {
        let n = self.actions.len();
        let mut total = vec![false; n];
        loop {
            let mut changed = false;
            for i in 0..n {
                if total[i] {
                    continue;
                }
                if self.step_is_total_with(&self.actions[i].body, &total) {
                    total[i] = true;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        total
            .into_iter()
            .enumerate()
            .filter_map(|(i, ok)| ok.then_some(ActionId(i as u32)))
            .collect()
    }

    fn step_is_total_with(&self, step: &Step, total: &[bool]) -> bool {
        match step {
            Step::Yield(_) => true,
            Step::Stop => false,
            Step::Let { then, .. } => self.step_is_total_with(then, total),
            Step::OneOf { domain, then, .. } => {
                self.domain_always_nonempty(domain) && self.step_is_total_with(then, total)
            }
            Step::Random { domain, .. } => self.domain_always_nonempty(domain),
            Step::Any(branches) => {
                !branches.is_empty() && branches.iter().any(|b| self.step_is_total_with(b, total))
            }
            Step::If { then, otherwise, .. } => {
                self.step_is_total_with(then, total) && self.step_is_total_with(otherwise, total)
            }
            Step::Match { arms, .. } => {
                !arms.is_empty() && arms.iter().all(|(_, arm)| self.step_is_total_with(arm, total))
            }
            Step::Bind { action, then, .. } => {
                total.get(action.index()).copied().unwrap_or(false)
                    && self.step_is_total_with(then, total)
            }
        }
    }

    /// Whether the values of `ty` can be listed, as a [`Domain::Type`] needs: it has no `Int`,
    /// `Nat` or `Seq`, also inside sets, maps, tuples and named types, and no named type in it
    /// contains itself. Full bit-vector type enumeration is not implemented; use an explicit set.
    pub fn finite(&self, ty: Ty) -> bool {
        fn finite(p: &Program, ty: Ty, open: &mut Vec<TypeId>) -> bool {
            match p.ty(ty) {
                Type::Bool | Type::Range { .. } => true,
                Type::Int
                | Type::Nat
                | Type::Seq(_)
                | Type::BitVec(_)
                | Type::Float(_)
                | Type::Rational
                | Type::Char
                | Type::String => false,
                Type::Set(t) => finite(p, *t, open),
                Type::Map(k, v) => finite(p, *k, open) && finite(p, *v, open),
                Type::Tuple(items) => items.iter().all(|t| finite(p, *t, open)),
                Type::Def(id) => {
                    if open.contains(id) {
                        return false;
                    }
                    open.push(*id);
                    let fields: Vec<Ty> = match &p.def(*id).kind {
                        TypeDefKind::Atoms(_) | TypeDefKind::Abstract => Vec::new(),
                        TypeDefKind::Struct(fields) => fields.iter().map(|f| f.ty).collect(),
                        TypeDefKind::Variant(ctors) => {
                            ctors.iter().flat_map(|c| &c.fields).map(|f| f.ty).collect()
                        }
                    };
                    let all = fields.into_iter().all(|t| finite(p, t, open));
                    open.pop();
                    all
                }
            }
        }
        finite(self, ty, &mut Vec::new())
    }

    /// Calls `f` on every constant the values of `ty` depend on: the bounds of its ranges,
    /// also inside sets, maps, sequences, tuples and named types. Listing the values of a type
    /// needs these constants first.
    pub fn ty_consts(&self, ty: Ty, f: &mut impl FnMut(ConstId)) {
        fn walk(p: &Program, ty: Ty, f: &mut impl FnMut(ConstId), seen: &mut Vec<TypeId>) {
            match p.ty(ty) {
                Type::Bool
                | Type::Int
                | Type::Nat
                | Type::BitVec(_)
                | Type::Float(_)
                | Type::Rational
                | Type::Char
                | Type::String => {}
                Type::Range { lo, hi } => {
                    f(*lo);
                    f(*hi);
                }
                Type::Set(t) | Type::Seq(t) => walk(p, *t, f, seen),
                Type::Map(k, v) => {
                    walk(p, *k, f, seen);
                    walk(p, *v, f, seen);
                }
                Type::Tuple(items) => items.iter().for_each(|t| walk(p, *t, f, seen)),
                Type::Def(id) => {
                    if seen.contains(id) {
                        return;
                    }
                    seen.push(*id);
                    match &p.def(*id).kind {
                        TypeDefKind::Atoms(_) | TypeDefKind::Abstract => {}
                        TypeDefKind::Struct(fields) => {
                            fields.iter().for_each(|field| walk(p, field.ty, f, seen))
                        }
                        TypeDefKind::Variant(ctors) => ctors
                            .iter()
                            .flat_map(|c| &c.fields)
                            .for_each(|field| walk(p, field.ty, f, seen)),
                    }
                }
            }
        }
        walk(self, ty, f, &mut Vec::new())
    }

    /// An action that reaches itself through the actions it takes steps of ([`Step::Bind`]) or
    /// asks about ([`ExprKind::Enabled`]), directly or through the functions it calls. The
    /// engine inlines actions, so a valid program has none; functions may recurse.
    pub fn recursive_action(&self) -> Option<ActionId> {
        // Actions are nodes 0..A, and functions A.. after them.
        let actions = self.actions.len();
        let mut edges = vec![Vec::new(); actions + self.fns.len()];
        let refs = |e: &Expr, out: &mut Vec<usize>| match &e.kind {
            ExprKind::Call(f, _) => out.push(actions + f.index()),
            ExprKind::Enabled(a, _) => out.push(a.index()),
            _ => {}
        };
        for (i, action) in self.actions.iter().enumerate() {
            let (mut used, mut stepped) = (Vec::new(), Vec::new());
            action.body.visit(&mut |e| refs(e, &mut used), &mut |a| stepped.push(a.index()));
            edges[i] = used.into_iter().chain(stepped).collect();
        }
        for (i, f) in self.fns.iter().enumerate() {
            let out = &mut edges[actions + i];
            f.body.visit(&mut |e| refs(e, out));
        }
        (0..actions)
            .find(|&start| {
                let mut seen = vec![false; edges.len()];
                let mut todo = edges[start].clone();
                while let Some(node) = todo.pop() {
                    if node == start {
                        return true;
                    }
                    if node < seen.len() && !std::mem::replace(&mut seen[node], true) {
                        todo.extend(&edges[node]);
                    }
                }
                false
            })
            .map(|i| ActionId(i as u32))
    }

    /// Whether a backend must support [`Type::Nat`]. Every `Nat` value, and every
    /// [`Builtin::ToNat`], has the type, so the type table says.
    pub fn uses_nat(&self) -> bool {
        self.tys.contains(&Type::Nat)
    }

    /// The [`Ty`] of `ty`, added if it is new.
    pub fn intern(&mut self, ty: Type) -> Ty {
        match self.tys.iter().position(|t| *t == ty) {
            Some(i) => Ty(i as u32),
            None => {
                self.tys.push(ty);
                Ty(self.tys.len() as u32 - 1)
            }
        }
    }

    /// `ty` as spock writes it: `Map<Proc, Set<Int>>`.
    pub fn show(&self, ty: Ty) -> String {
        struct Show<'p>(&'p Program, Ty);
        impl fmt::Display for Show<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                let Show(program, ty) = *self;
                match program.ty(ty) {
                    Type::Bool => write!(f, "Bool"),
                    Type::Int => write!(f, "Int"),
                    Type::Nat => write!(f, "Nat"),
                    Type::BitVec(ty) => write!(f, "{ty}"),
                    Type::Float(ty) => write!(f, "{ty}"),
                    Type::Rational => write!(f, "Rational"),
                    Type::Char => write!(f, "Char"),
                    Type::String => write!(f, "String"),
                    Type::Range { lo, hi } => write!(
                        f,
                        "{}..={}",
                        program.consts[lo.index()].name,
                        program.consts[hi.index()].name
                    ),
                    Type::Def(id) => write!(f, "{}", program.def(*id).name),
                    Type::Set(t) => write!(f, "Set<{}>", Show(program, *t)),
                    Type::Map(k, v) => {
                        write!(f, "Map<{}, {}>", Show(program, *k), Show(program, *v))
                    }
                    Type::Seq(t) => write!(f, "Seq<{}>", Show(program, *t)),
                    Type::Tuple(items) => {
                        write!(f, "(")?;
                        for (i, t) in items.iter().enumerate() {
                            if i > 0 {
                                write!(f, ", ")?;
                            }
                            write!(f, "{}", Show(program, *t))?;
                        }
                        write!(f, ")")
                    }
                }
            }
        }
        Show(self, ty).to_string()
    }
}

enum DropItem {
    Temporal(Temporal),
    Branch(BranchFormula),
    Past(PastFormula),
    Expr(Expr),
    Step(Step),
    Pattern(Pattern),
}

fn push_domain(work: &mut Vec<DropItem>, domain: Domain) {
    match domain {
        Domain::Set(e) | Domain::Seq(e) => work.push(DropItem::Expr(e)),
        Domain::Type(_) => {}
    }
}

fn drain_ir_expr(work: &mut Vec<DropItem>, kind: ExprKind) {
    match kind {
        ExprKind::Bool(_)
        | ExprKind::Int(_)
        | ExprKind::BitVec(_)
        | ExprKind::Float(_)
        | ExprKind::Rational(_)
        | ExprKind::Char(_)
        | ExprKind::Str(_)
        | ExprKind::Atom(..)
        | ExprKind::Const(_)
        | ExprKind::Local(_) => {}
        ExprKind::Field(a, _) | ExprKind::Component(a, _) | ExprKind::Unary(_, a) => {
            work.push(DropItem::Expr(*a));
        }
        ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => {
            work.push(DropItem::Expr(*a));
            work.push(DropItem::Expr(*b));
        }
        ExprKind::Builtin(_, args)
        | ExprKind::Call(_, args)
        | ExprKind::Struct(_, args)
        | ExprKind::Ctor(_, _, args)
        | ExprKind::Tuple(args)
        | ExprKind::Set(args)
        | ExprKind::Seq(args)
        | ExprKind::Enabled(_, args) => {
            work.extend(args.into_iter().map(DropItem::Expr));
        }
        ExprKind::If { cond, then, otherwise } => {
            work.push(DropItem::Expr(*cond));
            work.push(DropItem::Expr(*then));
            work.push(DropItem::Expr(*otherwise));
        }
        ExprKind::Match { scrutinee, arms } => {
            work.push(DropItem::Expr(*scrutinee));
            for (pat, arm) in arms {
                work.push(DropItem::Pattern(pat));
                work.push(DropItem::Expr(arm));
            }
        }
        ExprKind::Let { value, body, .. } => {
            work.push(DropItem::Expr(*value));
            work.push(DropItem::Expr(*body));
        }
        ExprKind::Map(pairs) => {
            for (k, v) in pairs {
                work.push(DropItem::Expr(k));
                work.push(DropItem::Expr(v));
            }
        }
        ExprKind::Update { base, updates } => {
            work.push(DropItem::Expr(*base));
            for (path, value) in updates {
                for step in path {
                    if let PathStep::Index(key) = step {
                        work.push(DropItem::Expr(key));
                    }
                }
                work.push(DropItem::Expr(value));
            }
        }
        ExprKind::Quant { binders, body, .. } => {
            for (_, d) in binders {
                push_domain(work, d);
            }
            work.push(DropItem::Expr(*body));
        }
        ExprKind::SetOf { binders, filter, value } | ExprKind::SeqOf { binders, filter, value } => {
            for (_, d) in binders {
                push_domain(work, d);
            }
            if let Some(filter) = filter {
                work.push(DropItem::Expr(*filter));
            }
            work.push(DropItem::Expr(*value));
        }
        ExprKind::SumOf { binders, value } => {
            for (_, d) in binders {
                push_domain(work, d);
            }
            work.push(DropItem::Expr(*value));
        }
        ExprKind::Choose { domain, body, .. } | ExprKind::MapOf { domain, value: body, .. } => {
            push_domain(work, *domain);
            work.push(DropItem::Expr(*body));
        }
    }
}

fn drain_ir_step(work: &mut Vec<DropItem>, step: Step) {
    match step {
        Step::Yield(e) => work.push(DropItem::Expr(e)),
        Step::Random { domain, outcome, .. } => {
            push_domain(work, domain);
            work.push(DropItem::Expr(outcome));
        }
        Step::Stop => {}
        Step::Let { value, then, .. } => {
            work.push(DropItem::Expr(value));
            work.push(DropItem::Step(*then));
        }
        Step::OneOf { domain, then, .. } => {
            push_domain(work, domain);
            work.push(DropItem::Step(*then));
        }
        Step::Any(branches) => work.extend(branches.into_iter().map(DropItem::Step)),
        Step::If { cond, then, otherwise } => {
            work.push(DropItem::Expr(cond));
            work.push(DropItem::Step(*then));
            work.push(DropItem::Step(*otherwise));
        }
        Step::Match { scrutinee, arms } => {
            work.push(DropItem::Expr(scrutinee));
            for (pat, arm) in arms {
                work.push(DropItem::Pattern(pat));
                work.push(DropItem::Step(arm));
            }
        }
        Step::Bind { args, then, .. } => {
            work.extend(args.into_iter().map(DropItem::Expr));
            work.push(DropItem::Step(*then));
        }
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        // Dismantle deep `Expr`, `Step` and `Pattern` trees iteratively so dropping a `Program`
        // uses O(1) call stack on both native threads and WebKit Workers.
        let mut work = Vec::new();
        for c in self.consts.drain(..) {
            if let Some(e) = c.value {
                work.push(DropItem::Expr(e));
            }
        }
        for f in self.fns.drain(..) {
            work.push(DropItem::Expr(f.body));
        }
        for a in self.actions.drain(..) {
            work.push(DropItem::Step(a.body));
        }
        for prop in self.model.properties.drain(..) {
            work.push(DropItem::Temporal(prop.formula));
        }
        drain(work);
    }
}

/// Drops `step` in a loop, as a `Program` drops its trees: a tree's drop glue takes a frame of
/// the call stack for each level, and its lets, `require`s and `else if`s nest as deep as the
/// spec writes them. For a step that lives outside a `Program`, as the engine's copy of an
/// action's body.
pub fn drop_step(step: Step) {
    drain(vec![DropItem::Step(step)]);
}

/// Drops `expr` in a loop without call-stack recursion.
pub fn drop_expr(expr: Expr) {
    drain(vec![DropItem::Expr(expr)]);
}

/// Clones an [`Expr`] iteratively without call-stack recursion (issue #9).
///
/// Deeply nested expression trees (e.g. 10,000+ chained binary ops or `let`s) would overflow
/// a thread stack or WebKit Worker stack under a derived recursive `Clone`.
fn clone_expr_iter(root: &Expr) -> Expr {
    enum DomainShape {
        Type(Ty),
        Set,
        Seq,
    }
    enum PathStepShape {
        Field(u32),
        Component(u32),
        Index,
    }
    enum Build<'a> {
        Field(u32),
        Component(u32),
        Index,
        Unary(UnOp),
        Binary(BinOp),
        Builtin(Builtin, usize),
        Call(FnId, usize),
        If,
        Match { patterns: Vec<&'a Pattern> },
        Let(LocalId),
        Struct(TypeId, usize),
        Ctor(TypeId, u32, usize),
        Tuple(usize),
        Set(usize),
        Seq(usize),
        Map(usize),
        Update { step_shapes: Vec<Vec<PathStepShape>> },
        Quant { exists: bool, binders: Vec<(LocalId, DomainShape)> },
        Choose { local: LocalId, domain: DomainShape },
        SetOf { binders: Vec<(LocalId, DomainShape)>, has_filter: bool },
        SeqOf { binders: Vec<(LocalId, DomainShape)>, has_filter: bool },
        SumOf { binders: Vec<(LocalId, DomainShape)> },
        MapOf { local: LocalId, domain: DomainShape },
        Enabled(ActionId, usize),
    }
    enum Task<'a> {
        Visit(&'a Expr),
        Assemble { build: Build<'a>, ty: Ty, span: Span },
    }

    fn push_domain<'a>(tasks: &mut Vec<Task<'a>>, domain: &'a Domain) -> DomainShape {
        match domain {
            Domain::Type(ty) => DomainShape::Type(*ty),
            Domain::Set(e) => {
                tasks.push(Task::Visit(e));
                DomainShape::Set
            }
            Domain::Seq(e) => {
                tasks.push(Task::Visit(e));
                DomainShape::Seq
            }
        }
    }

    let mut tasks: Vec<Task<'_>> = vec![Task::Visit(root)];
    let mut out: Vec<Expr> = Vec::new();

    while let Some(task) = tasks.pop() {
        match task {
            Task::Visit(e) => {
                let ty = e.ty;
                let span = e.span;
                match &e.kind {
                    ExprKind::Bool(v) => out.push(Expr { kind: ExprKind::Bool(*v), ty, span }),
                    ExprKind::Int(v) => out.push(Expr { kind: ExprKind::Int(*v), ty, span }),
                    ExprKind::Atom(id, idx) => {
                        out.push(Expr { kind: ExprKind::Atom(*id, *idx), ty, span })
                    }
                    ExprKind::Const(id) => out.push(Expr { kind: ExprKind::Const(*id), ty, span }),
                    ExprKind::Local(id) => out.push(Expr { kind: ExprKind::Local(*id), ty, span }),
                    ExprKind::BitVec(v) => out.push(Expr { kind: ExprKind::BitVec(*v), ty, span }),
                    ExprKind::Float(v) => out.push(Expr { kind: ExprKind::Float(*v), ty, span }),
                    ExprKind::Rational(v) => {
                        out.push(Expr { kind: ExprKind::Rational(*v), ty, span })
                    }
                    ExprKind::Char(v) => out.push(Expr { kind: ExprKind::Char(*v), ty, span }),
                    ExprKind::Str(s) => out.push(Expr { kind: ExprKind::Str(s.clone()), ty, span }),
                    ExprKind::Field(inner, idx) => {
                        tasks.push(Task::Assemble { build: Build::Field(*idx), ty, span });
                        tasks.push(Task::Visit(inner));
                    }
                    ExprKind::Component(inner, idx) => {
                        tasks.push(Task::Assemble { build: Build::Component(*idx), ty, span });
                        tasks.push(Task::Visit(inner));
                    }
                    ExprKind::Index(a, b) => {
                        tasks.push(Task::Assemble { build: Build::Index, ty, span });
                        tasks.push(Task::Visit(b));
                        tasks.push(Task::Visit(a));
                    }
                    ExprKind::Unary(op, inner) => {
                        tasks.push(Task::Assemble { build: Build::Unary(*op), ty, span });
                        tasks.push(Task::Visit(inner));
                    }
                    ExprKind::Binary(op, a, b) => {
                        tasks.push(Task::Assemble { build: Build::Binary(*op), ty, span });
                        tasks.push(Task::Visit(b));
                        tasks.push(Task::Visit(a));
                    }
                    ExprKind::Builtin(b, args) => {
                        tasks.push(Task::Assemble {
                            build: Build::Builtin(*b, args.len()),
                            ty,
                            span,
                        });
                        for a in args.iter().rev() {
                            tasks.push(Task::Visit(a));
                        }
                    }
                    ExprKind::Call(f, args) => {
                        tasks.push(Task::Assemble { build: Build::Call(*f, args.len()), ty, span });
                        for a in args.iter().rev() {
                            tasks.push(Task::Visit(a));
                        }
                    }
                    ExprKind::If { cond, then, otherwise } => {
                        tasks.push(Task::Assemble { build: Build::If, ty, span });
                        tasks.push(Task::Visit(otherwise));
                        tasks.push(Task::Visit(then));
                        tasks.push(Task::Visit(cond));
                    }
                    ExprKind::Match { scrutinee, arms } => {
                        let patterns = arms.iter().map(|(p, _)| p).collect();
                        tasks.push(Task::Assemble { build: Build::Match { patterns }, ty, span });
                        for (_, body) in arms.iter().rev() {
                            tasks.push(Task::Visit(body));
                        }
                        tasks.push(Task::Visit(scrutinee));
                    }
                    ExprKind::Let { local, value, body } => {
                        tasks.push(Task::Assemble { build: Build::Let(*local), ty, span });
                        tasks.push(Task::Visit(body));
                        tasks.push(Task::Visit(value));
                    }
                    ExprKind::Struct(id, fields) => {
                        tasks.push(Task::Assemble {
                            build: Build::Struct(*id, fields.len()),
                            ty,
                            span,
                        });
                        for f in fields.iter().rev() {
                            tasks.push(Task::Visit(f));
                        }
                    }
                    ExprKind::Ctor(id, idx, fields) => {
                        tasks.push(Task::Assemble {
                            build: Build::Ctor(*id, *idx, fields.len()),
                            ty,
                            span,
                        });
                        for f in fields.iter().rev() {
                            tasks.push(Task::Visit(f));
                        }
                    }
                    ExprKind::Tuple(items) => {
                        tasks.push(Task::Assemble { build: Build::Tuple(items.len()), ty, span });
                        for item in items.iter().rev() {
                            tasks.push(Task::Visit(item));
                        }
                    }
                    ExprKind::Set(items) => {
                        tasks.push(Task::Assemble { build: Build::Set(items.len()), ty, span });
                        for item in items.iter().rev() {
                            tasks.push(Task::Visit(item));
                        }
                    }
                    ExprKind::Seq(items) => {
                        tasks.push(Task::Assemble { build: Build::Seq(items.len()), ty, span });
                        for item in items.iter().rev() {
                            tasks.push(Task::Visit(item));
                        }
                    }
                    ExprKind::Map(entries) => {
                        tasks.push(Task::Assemble { build: Build::Map(entries.len()), ty, span });
                        for (k, v) in entries.iter().rev() {
                            tasks.push(Task::Visit(v));
                            tasks.push(Task::Visit(k));
                        }
                    }
                    ExprKind::Update { base, updates } => {
                        let mut step_shapes = Vec::with_capacity(updates.len());
                        for (path, _) in updates {
                            let shapes = path
                                .iter()
                                .map(|s| match s {
                                    PathStep::Field(i) => PathStepShape::Field(*i),
                                    PathStep::Component(i) => PathStepShape::Component(*i),
                                    PathStep::Index(_) => PathStepShape::Index,
                                })
                                .collect();
                            step_shapes.push(shapes);
                        }
                        tasks.push(Task::Assemble {
                            build: Build::Update { step_shapes },
                            ty,
                            span,
                        });
                        for (path, val) in updates.iter().rev() {
                            tasks.push(Task::Visit(val));
                            for step in path.iter().rev() {
                                if let PathStep::Index(idx) = step {
                                    tasks.push(Task::Visit(idx));
                                }
                            }
                        }
                        tasks.push(Task::Visit(base));
                    }
                    ExprKind::Quant { exists, binders, body } => {
                        let mut shapes = Vec::with_capacity(binders.len());
                        let mut child_tasks = Vec::new();
                        for (local, domain) in binders {
                            shapes.push((*local, push_domain(&mut child_tasks, domain)));
                        }
                        tasks.push(Task::Assemble {
                            build: Build::Quant { exists: *exists, binders: shapes },
                            ty,
                            span,
                        });
                        tasks.push(Task::Visit(body));
                        tasks.extend(child_tasks.into_iter().rev());
                    }
                    ExprKind::Choose { local, domain, body } => {
                        let mut child_tasks = Vec::new();
                        let dom_shape = push_domain(&mut child_tasks, domain);
                        tasks.push(Task::Assemble {
                            build: Build::Choose { local: *local, domain: dom_shape },
                            ty,
                            span,
                        });
                        tasks.push(Task::Visit(body));
                        tasks.extend(child_tasks.into_iter().rev());
                    }
                    ExprKind::SetOf { binders, filter, value } => {
                        let mut shapes = Vec::with_capacity(binders.len());
                        let mut child_tasks = Vec::new();
                        for (local, domain) in binders {
                            shapes.push((*local, push_domain(&mut child_tasks, domain)));
                        }
                        tasks.push(Task::Assemble {
                            build: Build::SetOf { binders: shapes, has_filter: filter.is_some() },
                            ty,
                            span,
                        });
                        tasks.push(Task::Visit(value));
                        if let Some(f) = filter {
                            tasks.push(Task::Visit(f));
                        }
                        tasks.extend(child_tasks.into_iter().rev());
                    }
                    ExprKind::SeqOf { binders, filter, value } => {
                        let mut shapes = Vec::with_capacity(binders.len());
                        let mut child_tasks = Vec::new();
                        for (local, domain) in binders {
                            shapes.push((*local, push_domain(&mut child_tasks, domain)));
                        }
                        tasks.push(Task::Assemble {
                            build: Build::SeqOf { binders: shapes, has_filter: filter.is_some() },
                            ty,
                            span,
                        });
                        tasks.push(Task::Visit(value));
                        if let Some(f) = filter {
                            tasks.push(Task::Visit(f));
                        }
                        tasks.extend(child_tasks.into_iter().rev());
                    }
                    ExprKind::SumOf { binders, value } => {
                        let mut shapes = Vec::with_capacity(binders.len());
                        let mut child_tasks = Vec::new();
                        for (local, domain) in binders {
                            shapes.push((*local, push_domain(&mut child_tasks, domain)));
                        }
                        tasks.push(Task::Assemble {
                            build: Build::SumOf { binders: shapes },
                            ty,
                            span,
                        });
                        tasks.push(Task::Visit(value));
                        tasks.extend(child_tasks.into_iter().rev());
                    }
                    ExprKind::MapOf { local, domain, value } => {
                        let mut child_tasks = Vec::new();
                        let dom_shape = push_domain(&mut child_tasks, domain);
                        tasks.push(Task::Assemble {
                            build: Build::MapOf { local: *local, domain: dom_shape },
                            ty,
                            span,
                        });
                        tasks.push(Task::Visit(value));
                        tasks.extend(child_tasks.into_iter().rev());
                    }
                    ExprKind::Enabled(a, args) => {
                        tasks.push(Task::Assemble {
                            build: Build::Enabled(*a, args.len()),
                            ty,
                            span,
                        });
                        for arg in args.iter().rev() {
                            tasks.push(Task::Visit(arg));
                        }
                    }
                }
            }
            Task::Assemble { build, ty, span } => {
                let kind = match build {
                    Build::Field(idx) => ExprKind::Field(Box::new(out.pop().expect("field")), idx),
                    Build::Component(idx) => {
                        ExprKind::Component(Box::new(out.pop().expect("component")), idx)
                    }
                    Build::Index => {
                        let b = out.pop().expect("index b");
                        let a = out.pop().expect("index a");
                        ExprKind::Index(Box::new(a), Box::new(b))
                    }
                    Build::Unary(op) => ExprKind::Unary(op, Box::new(out.pop().expect("unary"))),
                    Build::Binary(op) => {
                        let b = out.pop().expect("bin b");
                        let a = out.pop().expect("bin a");
                        ExprKind::Binary(op, Box::new(a), Box::new(b))
                    }
                    Build::Builtin(b, n) => {
                        let start = out.len() - n;
                        ExprKind::Builtin(b, out.drain(start..).collect())
                    }
                    Build::Call(f, n) => {
                        let start = out.len() - n;
                        ExprKind::Call(f, out.drain(start..).collect())
                    }
                    Build::If => {
                        let otherwise = out.pop().expect("if else");
                        let then = out.pop().expect("if then");
                        let cond = out.pop().expect("if cond");
                        ExprKind::If {
                            cond: Box::new(cond),
                            then: Box::new(then),
                            otherwise: Box::new(otherwise),
                        }
                    }
                    Build::Match { patterns } => {
                        let n = patterns.len();
                        let start = out.len() - n;
                        let bodies: Vec<Expr> = out.drain(start..).collect();
                        let scrutinee = out.pop().expect("match scrutinee");
                        let arms = patterns.into_iter().cloned().zip(bodies).collect();
                        ExprKind::Match { scrutinee: Box::new(scrutinee), arms }
                    }
                    Build::Let(local) => {
                        let body = out.pop().expect("let body");
                        let value = out.pop().expect("let value");
                        ExprKind::Let { local, value: Box::new(value), body: Box::new(body) }
                    }
                    Build::Struct(id, n) => {
                        let start = out.len() - n;
                        ExprKind::Struct(id, out.drain(start..).collect())
                    }
                    Build::Ctor(id, idx, n) => {
                        let start = out.len() - n;
                        ExprKind::Ctor(id, idx, out.drain(start..).collect())
                    }
                    Build::Tuple(n) => {
                        let start = out.len() - n;
                        ExprKind::Tuple(out.drain(start..).collect())
                    }
                    Build::Set(n) => {
                        let start = out.len() - n;
                        ExprKind::Set(out.drain(start..).collect())
                    }
                    Build::Seq(n) => {
                        let start = out.len() - n;
                        ExprKind::Seq(out.drain(start..).collect())
                    }
                    Build::Map(n) => {
                        let start = out.len() - 2 * n;
                        let mut flat = out.drain(start..);
                        let mut entries = Vec::with_capacity(n);
                        while let (Some(k), Some(v)) = (flat.next(), flat.next()) {
                            entries.push((k, v));
                        }
                        ExprKind::Map(entries)
                    }
                    Build::Update { step_shapes } => {
                        let expr_count: usize = step_shapes
                            .iter()
                            .map(|ps| {
                                1 + ps.iter().filter(|s| matches!(s, PathStepShape::Index)).count()
                            })
                            .sum();
                        let start = out.len() - expr_count;
                        let mut iter = out.drain(start..);
                        let mut updates = Vec::with_capacity(step_shapes.len());
                        for shapes in step_shapes {
                            let mut path = Vec::with_capacity(shapes.len());
                            for s in shapes {
                                path.push(match s {
                                    PathStepShape::Field(i) => PathStep::Field(i),
                                    PathStepShape::Component(i) => PathStep::Component(i),
                                    PathStepShape::Index => {
                                        PathStep::Index(iter.next().expect("update index"))
                                    }
                                });
                            }
                            let val = iter.next().expect("update value");
                            updates.push((path, val));
                        }
                        drop(iter);
                        let base = out.pop().expect("update base");
                        ExprKind::Update { base: Box::new(base), updates }
                    }
                    Build::Quant { exists, binders: shapes } => {
                        let body = out.pop().expect("quant body");
                        let set_count = shapes
                            .iter()
                            .filter(|(_, d)| matches!(d, DomainShape::Set | DomainShape::Seq))
                            .count();
                        let start = out.len() - set_count;
                        let mut iter = out.drain(start..);
                        let binders = shapes
                            .into_iter()
                            .map(|(local, d)| {
                                let dom = match d {
                                    DomainShape::Type(ty) => Domain::Type(ty),
                                    DomainShape::Set => {
                                        Domain::Set(iter.next().expect("quant domain"))
                                    }
                                    DomainShape::Seq => {
                                        Domain::Seq(iter.next().expect("quant domain"))
                                    }
                                };
                                (local, dom)
                            })
                            .collect();
                        ExprKind::Quant { exists, binders, body: Box::new(body) }
                    }
                    Build::Choose { local, domain } => {
                        let body = out.pop().expect("choose body");
                        let domain = match domain {
                            DomainShape::Type(ty) => Domain::Type(ty),
                            DomainShape::Set => Domain::Set(out.pop().expect("choose domain")),
                            DomainShape::Seq => Domain::Seq(out.pop().expect("choose domain")),
                        };
                        ExprKind::Choose { local, domain: Box::new(domain), body: Box::new(body) }
                    }
                    Build::SetOf { binders: shapes, has_filter } => {
                        let value = out.pop().expect("set_of value");
                        let filter = if has_filter {
                            Some(Box::new(out.pop().expect("set_of filter")))
                        } else {
                            None
                        };
                        let set_count = shapes
                            .iter()
                            .filter(|(_, d)| matches!(d, DomainShape::Set | DomainShape::Seq))
                            .count();
                        let start = out.len() - set_count;
                        let mut iter = out.drain(start..);
                        let binders = shapes
                            .into_iter()
                            .map(|(local, d)| {
                                let dom = match d {
                                    DomainShape::Type(ty) => Domain::Type(ty),
                                    DomainShape::Set => {
                                        Domain::Set(iter.next().expect("set_of domain"))
                                    }
                                    DomainShape::Seq => {
                                        Domain::Seq(iter.next().expect("set_of domain"))
                                    }
                                };
                                (local, dom)
                            })
                            .collect();
                        ExprKind::SetOf { binders, filter, value: Box::new(value) }
                    }
                    Build::SeqOf { binders: shapes, has_filter } => {
                        let value = out.pop().expect("seq_of value");
                        let filter = if has_filter {
                            Some(Box::new(out.pop().expect("seq_of filter")))
                        } else {
                            None
                        };
                        let set_count = shapes
                            .iter()
                            .filter(|(_, d)| matches!(d, DomainShape::Set | DomainShape::Seq))
                            .count();
                        let start = out.len() - set_count;
                        let mut iter = out.drain(start..);
                        let binders = shapes
                            .into_iter()
                            .map(|(local, d)| {
                                let dom = match d {
                                    DomainShape::Type(ty) => Domain::Type(ty),
                                    DomainShape::Set => {
                                        Domain::Set(iter.next().expect("seq_of domain"))
                                    }
                                    DomainShape::Seq => {
                                        Domain::Seq(iter.next().expect("seq_of domain"))
                                    }
                                };
                                (local, dom)
                            })
                            .collect();
                        ExprKind::SeqOf { binders, filter, value: Box::new(value) }
                    }
                    Build::SumOf { binders: shapes } => {
                        let value = out.pop().expect("sum_of value");
                        let set_count = shapes
                            .iter()
                            .filter(|(_, d)| matches!(d, DomainShape::Set | DomainShape::Seq))
                            .count();
                        let start = out.len() - set_count;
                        let mut iter = out.drain(start..);
                        let binders = shapes
                            .into_iter()
                            .map(|(local, d)| {
                                let dom = match d {
                                    DomainShape::Type(ty) => Domain::Type(ty),
                                    DomainShape::Set => {
                                        Domain::Set(iter.next().expect("sum_of domain"))
                                    }
                                    DomainShape::Seq => {
                                        Domain::Seq(iter.next().expect("sum_of domain"))
                                    }
                                };
                                (local, dom)
                            })
                            .collect();
                        ExprKind::SumOf { binders, value: Box::new(value) }
                    }
                    Build::MapOf { local, domain } => {
                        let value = out.pop().expect("map_of value");
                        let domain = match domain {
                            DomainShape::Type(ty) => Domain::Type(ty),
                            DomainShape::Set => Domain::Set(out.pop().expect("map_of domain")),
                            DomainShape::Seq => Domain::Seq(out.pop().expect("map_of domain")),
                        };
                        ExprKind::MapOf { local, domain: Box::new(domain), value: Box::new(value) }
                    }
                    Build::Enabled(a, n) => {
                        let start = out.len() - n;
                        ExprKind::Enabled(a, out.drain(start..).collect())
                    }
                };
                out.push(Expr { kind, ty, span });
            }
        }
    }
    debug_assert_eq!(out.len(), 1);
    out.pop().expect("cloned root expr")
}

/// Drops the trees in `work`, and theirs, without recursion.
fn drain(mut work: Vec<DropItem>) {
    while let Some(item) = work.pop() {
        match item {
            DropItem::Past(p) => p.into_children(|child| work.push(DropItem::Past(child))),
            DropItem::Branch(formula) => match formula {
                BranchFormula::State(_) => {}
                BranchFormula::Not(p) | BranchFormula::Paths(_, p) => {
                    work.push(DropItem::Branch(*p));
                }
                BranchFormula::And(p, q)
                | BranchFormula::Or(p, q)
                | BranchFormula::Implies(p, q) => {
                    work.push(DropItem::Branch(*p));
                    work.push(DropItem::Branch(*q));
                }
            },
            DropItem::Temporal(formula) => match formula {
                Temporal::Branch(p) => work.push(DropItem::Branch(*p)),
                Temporal::Past(p) => work.push(DropItem::Past(*p)),
                Temporal::Probability(..) => {}
                Temporal::State(_, args) | Temporal::Step(_, args) => {
                    work.extend(args.into_iter().map(DropItem::Expr));
                }
                Temporal::Not(p) | Temporal::Always(p) | Temporal::Eventually(p) => {
                    work.push(DropItem::Temporal(*p));
                }
                Temporal::Implies(p, q) | Temporal::LeadsTo(p, q) | Temporal::Guarantees(p, q) => {
                    work.push(DropItem::Temporal(*p));
                    work.push(DropItem::Temporal(*q));
                }
                Temporal::And(ps) | Temporal::Or(ps) => {
                    work.extend(ps.into_iter().map(DropItem::Temporal));
                }
                Temporal::All(_, d, p)
                | Temporal::Any(_, d, p)
                | Temporal::ExistsVar { domain: d, body: p, .. }
                | Temporal::ForallVar { domain: d, body: p, .. } => {
                    push_domain(&mut work, d);
                    work.push(DropItem::Temporal(*p));
                }
            },
            DropItem::Expr(e) => drain_ir_expr(&mut work, e.kind),
            DropItem::Step(s) => drain_ir_step(&mut work, s),
            DropItem::Pattern(p) => match p {
                Pattern::Wild
                | Pattern::Bool(_)
                | Pattern::Int(_)
                | Pattern::BitVec(_)
                | Pattern::Float(_)
                | Pattern::Rational(_)
                | Pattern::Char(_)
                | Pattern::Str(_)
                | Pattern::Bind(_)
                | Pattern::Atom(..) => {}
                Pattern::Ctor(_, _, items)
                | Pattern::Struct(_, items)
                | Pattern::Tuple(items)
                | Pattern::Or(items) => {
                    work.extend(items.into_iter().map(DropItem::Pattern));
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn int_expr(n: i64) -> Expr {
        Expr { kind: ExprKind::Int(n), ty: Ty(1), span: Span { file: 0, lo: 0, hi: 0 } }
    }

    #[test]
    fn expr_visit_preserves_preorder_and_uses_no_call_stack() {
        let leaf = |n| Box::new(int_expr(n));
        let span = Span { file: 0, lo: 0, hi: 0 };
        let tree = Expr {
            kind: ExprKind::If {
                cond: leaf(1),
                then: Box::new(Expr {
                    kind: ExprKind::Binary(BinOp::Add, leaf(2), leaf(3)),
                    ty: Ty(1),
                    span,
                }),
                otherwise: leaf(4),
            },
            ty: Ty(1),
            span,
        };
        let mut seen = Vec::new();
        tree.visit(&mut |e| {
            if let ExprKind::Int(n) = e.kind {
                seen.push(n);
            }
        });
        assert_eq!(seen, vec![1, 2, 3, 4]);

        std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(move || {
                let mut cur = int_expr(0);
                for i in 1..=100_000 {
                    cur = Expr {
                        kind: ExprKind::Binary(BinOp::Add, Box::new(cur), Box::new(int_expr(i))),
                        ty: Ty(1),
                        span,
                    };
                }
                let mut count = 0usize;
                let mut last = -1i64;
                cur.visit(&mut |e| {
                    count += 1;
                    if let ExprKind::Int(n) = e.kind {
                        assert_eq!(n, last + 1);
                        last = n;
                    }
                });
                assert_eq!(count, 200_001);
                assert_eq!(last, 100_000);
                // Dismantle iteratively so `Box<Expr>`'s derived Drop doesn't recurse on 64 KiB.
                while let ExprKind::Binary(_, l, _) = cur.kind {
                    cur = *l;
                }
            })
            .expect("spawn 64 KiB thread")
            .join()
            .expect("visit 100k chain without overflow");
    }

    #[test]
    fn drop_step_uses_no_call_stack() {
        // An action's lets, each with a deep expression, in `else if`s: its drop glue would take
        // frames for every level of both.
        let span = Span { file: 0, lo: 0, hi: 0 };
        let sum = |n: i64| {
            (1..n).fold(int_expr(0), |sum, i| Expr {
                kind: ExprKind::Binary(BinOp::Add, Box::new(sum), Box::new(int_expr(i))),
                ty: Ty(1),
                span,
            })
        };
        let lets = (0..100_000).fold(Step::Yield(sum(10)), |then, i| Step::Let {
            local: LocalId(i),
            value: sum(3),
            then: Box::new(then),
        });
        let step = (0..1_000).fold(lets, |otherwise, i| Step::If {
            cond: sum(if i == 0 { 100_000 } else { 10 }),
            then: Box::new(Step::Stop),
            otherwise: Box::new(otherwise),
        });
        std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(move || drop_step(step))
            .expect("spawn 64 KiB thread")
            .join()
            .expect("drop a deep step without overflow");
    }

    #[test]
    fn step_visit_preserves_preorder_and_uses_no_call_stack() {
        let tree = Step::If {
            cond: int_expr(1),
            then: Box::new(Step::Bind {
                local: LocalId(0),
                action: ActionId(10),
                args: vec![int_expr(2)],
                then: Box::new(Step::Yield(int_expr(3))),
            }),
            otherwise: Box::new(Step::Any(vec![
                Step::Bind {
                    local: LocalId(1),
                    action: ActionId(20),
                    args: vec![int_expr(4)],
                    then: Box::new(Step::Stop),
                },
                Step::Yield(int_expr(5)),
            ])),
        };
        let mut exprs = Vec::new();
        let mut binds = Vec::new();
        tree.visit(
            &mut |e| {
                if let ExprKind::Int(n) = e.kind {
                    exprs.push(n);
                }
            },
            &mut |a| binds.push(a.index()),
        );
        assert_eq!(exprs, vec![1, 2, 3, 4, 5]);
        assert_eq!(binds, vec![10, 20]);

        let deep = (0..100_000i64).rev().fold(Step::Yield(int_expr(100_000)), |then, i| Step::If {
            cond: int_expr(i),
            then: Box::new(then),
            otherwise: Box::new(Step::Stop),
        });
        std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(move || {
                let mut last = -1i64;
                deep.visit(
                    &mut |e| {
                        if let ExprKind::Int(n) = e.kind {
                            assert_eq!(n, last + 1);
                            last = n;
                        }
                    },
                    &mut |_| {},
                );
                assert_eq!(last, 100_000);
                drop_step(deep);
            })
            .expect("spawn 64 KiB thread")
            .join()
            .expect("visit 100k step chain without overflow");
    }

    #[test]
    fn expr_clone_is_iterative_on_deep_trees_issue_9() {
        let span = Span::default();
        let ty = Ty(0);
        let mut deep = Expr { kind: ExprKind::Int(0), ty, span };
        for i in 1..=20_000i64 {
            deep = Expr {
                kind: ExprKind::Binary(
                    BinOp::Add,
                    Box::new(deep),
                    Box::new(Expr { kind: ExprKind::Int(i), ty, span }),
                ),
                ty,
                span,
            };
        }
        std::thread::Builder::new()
            .stack_size(128 * 1024)
            .spawn(move || {
                let cloned = deep.clone();
                // Verify structural match at the root and tear both down iteratively.
                match (&deep.kind, &cloned.kind) {
                    (ExprKind::Binary(BinOp::Add, _, r1), ExprKind::Binary(BinOp::Add, _, r2)) => {
                        assert_eq!(r1.kind, r2.kind);
                    }
                    other => panic!("unexpected cloned shape: {other:?}"),
                }
                drop_expr(deep);
                drop_expr(cloned);
            })
            .expect("spawn 128 KiB thread")
            .join()
            .expect("clone 20k expr chain without stack overflow");
    }
}
