//! The compiler from spock_ir to bytecode (RFD0004).
//!
//! Each action's step tree becomes code with explicit loops and branches. A yield emits the
//! state to the search, binds it for the rest of an action that called this one, or, under
//! `enabled`, says that the action has a successor. A function that doesn't recurse is
//! inlined; a recursive one is a subroutine with a frame for each call. Constants are compiled
//! and run first, so the rest of the code uses their values as literals. The state is never
//! built as a value unless the code uses it as one: `self.f` reads the field.

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use spock_ir::{
    ActionId, BinOp, Builtin, Domain, Expr, ExprKind, FnId, LocalId, PathStep, Pattern, Program,
    Span, Step, Ty, Type, TypeDefKind, UnOp,
};

use crate::{
    Backend,
    code::*,
    footprint::{Footprints, SleepPlan, ValueBounds, sleep_plan},
    hoist::Hoist,
    layout::Layout,
    order::int_of,
    rt::{Error, ErrorKind, Heap, MAX_ELEMENTS},
    types::TypeChecks,
    vm::Vm,
    word::Word,
};

mod specialize;

use specialize::{Pool, Specialize};

type R<T> = std::result::Result<T, Error>;

/// The most instructions a model compiles to.
const MAX_INSTS: usize = 1 << 23;
/// Above these thresholds, compiling the whole model as a single Cranelift function costs
/// far more compile time and memory than running the Tier 0 VM loop (issues #23, #69).
const MAX_NATIVE_INSTS: usize = 16_384;
const MAX_NATIVE_REGS: u32 = 8_192;
const MAX_NATIVE_FNS: usize = 128;
/// The most instructions `next` may take once unrolled for sleep sets (RFD0028).
const MAX_SLEEP_INSTS: usize = 8_192;
/// The most calls inlined inside one another before emitting a subroutine call (`CallFn`)
/// instead. Keeps non-recursive call chains from exhausting the compiler's call stack —
/// especially in wasm, where the stack is the JavaScript engine's (P2-BB, RFD0011).
#[cfg(not(target_arch = "wasm32"))]
const MAX_INLINED: usize = 256;
#[cfg(target_arch = "wasm32")]
const MAX_INLINED: usize = 16;
/// The most elements of a finite type whose sets `Domain::Type` enumerates.
const MAX_SET_ELEMENTS: usize = 20;

/// An action being compiled.
#[derive(Clone)]
struct Frame {
    action: ActionId,
    /// Its arguments after `self`.
    args: Vec<Bind>,
    /// Whether it names the steps it emits. A trace names a step by the innermost action it
    /// reaches through tail calls on `self`, as TLC names a step by the innermost disjunct it
    /// went through: a call on a state an action made belongs to the action that made it, so
    /// `let s = self.a(); s.b()` names the action it is in, not `b`.
    names: bool,
}

/// What a local is bound to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bind {
    Reg(Reg),
    /// A state that isn't built: its fields are read from the current state or the next one.
    State(Src),
    /// A single field of an unbuilt state, kept lazy until indexed, updated in-place into
    /// the next state, or materialized as a value.
    StateField(Src, u32),
    /// The `idx`-th map of `maps(keys, vals)`, kept uninterned until stored straight into a
    /// slotted map field (`StoreMapAt`) or materialized via `Op3::MapAt`.
    MapAt {
        keys: Reg,
        vals: Reg,
        idx: Reg,
    },
    /// The map that a function of the state is, checked but not built (`specialize`): read at a
    /// known key without building it, and otherwise built once in each run of the entry.
    MapCall(FnId, Src),
}

/// The locals of the body being compiled, by id.
#[derive(Clone)]
struct Scope {
    locals: Vec<Option<Bind>>,
    /// The depth of each local: the level of the deepest loop of the action being compiled
    /// whose iterations can change its value, 0 for none, `UNKNOWN` when not worked out.
    depths: Vec<u32>,
}

/// The depth of a local whose value may change anywhere.
const UNKNOWN: u32 = u32::MAX;

impl Scope {
    fn new(n: usize) -> Scope {
        Scope { locals: vec![None; n], depths: vec![UNKNOWN; n] }
    }

    fn set(&mut self, id: LocalId, bind: Bind) {
        self.set_at(id, bind, UNKNOWN);
    }

    fn set_at(&mut self, id: LocalId, bind: Bind, depth: u32) {
        self.locals[id.index()] = Some(bind);
        self.depths[id.index()] = depth;
    }

    /// The depth of `e`: the deepest of the locals it reads. A local it binds itself isn't
    /// bound yet, and doesn't count.
    fn depth(&self, e: &Expr) -> u32 {
        let mut depth = 0;
        e.visit(&mut |e| {
            if let ExprKind::Local(l) = e.kind
                && self.locals[l.index()].is_some()
            {
                depth = depth.max(self.depths[l.index()]);
            }
        });
        depth
    }
}

/// The most integers in a range built when compiling.
const FOLD_MAX: usize = 1 << 12;

/// What stops a check under a symmetry where the symmetric evaluator refuses: code whose
/// answer depends on the names of a permuted type's atoms (RFD0007, "The symmetric evaluator").
const TIE: &str = "under the symmetry, this `choose` has several matches, and which one it \
                   picks depends on the atoms' names: pin one value in its condition, or drop \
                   the type from `symmetry`";
const SUM: &str = "under the symmetry, this sum's positive or negative values add up past an \
                   `Int`, so whether it overflows depends on the order of the atoms' names";
const SEQ_OF: &str = "under a symmetry, a sequence comprehension can't range over a set or a \
                      type that holds atoms the symmetry renames: it would list them in the \
                      order of their names. Range over a sequence, or build a set";

/// The element of `e`, if it is a set literal with one.
/// Whether a domain is streamed without first building its set (`Compiler::each`).
fn is_streamed(domain: &Domain) -> bool {
    matches!(
        domain,
        Domain::Set(set)
            if matches!(
                set.kind,
                ExprKind::Builtin(
                    Builtin::RangeSet
                        | Builtin::RangeSetExcl
                        | Builtin::Maps
                        | Builtin::Subsets,
                    _
                )
            )
    )
}

/// Whether loops over `domains` can run more times than a collection that exists has
/// elements: there are several, or the one is streamed without materializing a set. What a
/// comprehension collects in such loops is limited (`Code::limited`); `Hoist::can_fail` knows
/// the same of it.
pub(crate) fn unbounded<'d>(mut domains: impl Iterator<Item = &'d Domain>) -> bool {
    match (domains.next(), domains.next()) {
        (None, _) => false,
        (Some(only), None) => is_streamed(only),
        (Some(_), Some(_)) => true,
    }
}

/// Whether each combination of the binders' values can be read back from `value`, which
/// can't fail: it is built of tuples and structs of the binders, their components and fields,
/// lets of those, and literals. Distinct combinations then give distinct values, since a
/// domain's elements are distinct, so `{ value for binders if filter }` has as many elements
/// as there are combinations for which `filter` holds, and counting them needs no set.
fn reads_back(p: &Program, value: &Expr, binders: &[(LocalId, Domain)]) -> bool {
    // A sequence's elements needn't be distinct.
    if binders.iter().any(|(_, d)| matches!(d, Domain::Seq(_))) {
        return false;
    }
    /// A binder and the components or fields to its part, outermost first.
    type Path = (LocalId, Vec<u32>);
    fn walk(
        e: &Expr,
        lets: &mut Vec<(LocalId, Path)>,
        binders: &[LocalId],
        leaves: &mut Vec<Path>,
    ) -> bool {
        if let Some(path) = path_of(e, lets, binders) {
            leaves.push(path);
            return true;
        }
        match &e.kind {
            ExprKind::Bool(_) | ExprKind::Int(_) | ExprKind::Atom(..) | ExprKind::Const(_) => true,
            ExprKind::Tuple(items) | ExprKind::Struct(_, items) => {
                items.iter().all(|item| walk(item, lets, binders, leaves))
            }
            ExprKind::Let { local, value, body } => {
                let Some(path) = path_of(value, lets, binders) else { return false };
                lets.push((*local, path));
                let ok = walk(body, lets, binders, leaves);
                lets.pop();
                ok
            }
            _ => false,
        }
    }
    fn path_of(e: &Expr, lets: &[(LocalId, Path)], binders: &[LocalId]) -> Option<Path> {
        match &e.kind {
            ExprKind::Local(l) if binders.contains(l) => Some((*l, Vec::new())),
            ExprKind::Local(l) => lets.iter().rev().find(|(m, _)| m == l).map(|(_, p)| p.clone()),
            ExprKind::Component(base, i) | ExprKind::Field(base, i) => {
                let (l, mut steps) = path_of(base, lets, binders)?;
                steps.push(*i);
                Some((l, steps))
            }
            _ => None,
        }
    }
    // Whether the part at `path`, of type `ty`, can be read back from `leaves`: it is one, or
    // it is a tuple or a struct each of whose parts can.
    fn covered(p: &Program, leaves: &[Path], path: &mut Path, ty: Ty) -> bool {
        if leaves.contains(path) {
            return true;
        }
        let parts: Vec<Ty> = match p.ty(ty) {
            Type::Tuple(items) => items.clone(),
            Type::Def(id) => match &p.types[id.index()].kind {
                TypeDefKind::Struct(fields) => fields.iter().map(|f| f.ty).collect(),
                _ => return false,
            },
            _ => return false,
        };
        // A struct or tuple without parts has one value.
        parts.iter().enumerate().all(|(i, &part)| {
            path.1.push(i as u32);
            let ok = covered(p, leaves, path, part);
            path.1.pop();
            ok
        })
    }
    let locals: Vec<LocalId> = binders.iter().map(|(l, _)| *l).collect();
    let mut leaves = Vec::new();
    if !walk(value, &mut Vec::new(), &locals, &mut leaves) {
        return false;
    }
    binders.iter().all(|(local, domain)| {
        let ty = match domain {
            Domain::Type(ty) => *ty,
            Domain::Set(set) | Domain::Seq(set) => match p.ty(set.ty) {
                Type::Set(elem) | Type::Seq(elem) => *elem,
                _ => return false,
            },
        };
        covered(p, &leaves, &mut (*local, Vec::new()), ty)
    })
}

/// Whether `step` calls an action on `local`'s state: steps from it.
fn steps_from(step: &Step, local: LocalId) -> bool {
    let mut todo = vec![step];
    while let Some(step) = todo.pop() {
        match step {
            Step::Yield(_) | Step::Stop => {}
            Step::Let { then, .. } | Step::OneOf { then, .. } => todo.push(then),
            Step::Random { .. } => {}
            Step::Any(branches) => todo.extend(branches),
            Step::If { then, otherwise, .. } => todo.extend([&**then, &**otherwise]),
            Step::Match { arms, .. } => todo.extend(arms.iter().map(|(_, arm)| arm)),
            Step::Bind { args, then, .. } => {
                if args.first().is_some_and(|a| matches!(a.kind, ExprKind::Local(l) if l == local))
                {
                    return true;
                }
                todo.push(then);
            }
        }
    }
    false
}

fn only_element(e: &Expr) -> Option<&Expr> {
    match &e.kind {
        ExprKind::Set(elements) if elements.len() == 1 => Some(&elements[0]),
        _ => None,
    }
}

/// What a binary operation does once its left operand is in a register.
enum AfterLeft<'e> {
    /// `a && b`, `a || b` and `a ==> b`: `right` unless `a` is `when`, and then `value`.
    Short { when: bool, value: bool, right: &'e Expr },
    /// `op` of `a` and `right`.
    Op2 { op: Op2, right: &'e Expr },
}

/// What `a op b` does once `a` is in a register, if it compiles `a` before anything else, as
/// all but `x in s` and `{x} | s` do.
fn after_left<'e>(op: BinOp, a: &'e Expr, b: &'e Expr) -> Option<AfterLeft<'e>> {
    let short = |when, value| Some(AfterLeft::Short { when, value, right: b });
    let op = match op {
        BinOp::And => return short(false, false),
        BinOp::Or => return short(true, true),
        BinOp::Implies => return short(false, true),
        BinOp::In => return None,
        // A set with one element more or less, without building `{x}`.
        BinOp::Union | BinOp::Diff if let Some(x) = only_element(b) => {
            let op = if op == BinOp::Union { Op2::With } else { Op2::Without };
            return Some(AfterLeft::Op2 { op, right: x });
        }
        BinOp::Union if only_element(a).is_some() => return None,
        BinOp::Eq => Op2::Eq,
        BinOp::Ne => Op2::Ne,
        BinOp::Lt => Op2::Lt,
        BinOp::Le => Op2::Le,
        BinOp::Gt => Op2::Gt,
        BinOp::Ge => Op2::Ge,
        BinOp::Add => Op2::Add,
        BinOp::Sub => Op2::Sub,
        BinOp::Mul => Op2::Mul,
        BinOp::Div => Op2::Div,
        BinOp::Rem => Op2::Rem,
        BinOp::Union => Op2::Union,
        BinOp::Intersect => Op2::Intersect,
        BinOp::Diff => Op2::Diff,
        BinOp::Subset => Op2::Subset,
        BinOp::Concat => Op2::Concat,
    };
    Some(AfterLeft::Op2 { op, right: b })
}

fn is_local_component(e: &Expr, local: LocalId, idx: u32) -> bool {
    matches!(
        &e.kind,
        ExprKind::Component(inner, i) if *i == idx && matches!(inner.kind, ExprKind::Local(l) if l == local)
    )
}

fn expr_mentions_local(e: &Expr, target: LocalId) -> bool {
    let mut found = false;
    e.visit(&mut |sub| {
        if matches!(sub.kind, ExprKind::Local(l) if l == target) {
            found = true;
        }
    });
    found
}

/// Matches relational composition `{ (p.0, q.1) for p in r1, q in r2 if p.1 == q.0 }`
/// (where `r2` does not depend on `p`), allowing `compile` to emit O(|E1| + |E2| + |out|)
/// `Op2::RelJoin` while keeping pure `SetOf` IR for SMT and GPU backends.
fn match_rel_join_setof<'a>(
    binders: &'a [(LocalId, Domain)],
    filter: Option<&'a Expr>,
    value: &'a Expr,
) -> Option<(&'a Expr, &'a Expr)> {
    let [(p, Domain::Set(r1)), (q, Domain::Set(r2))] = binders else {
        return None;
    };
    if expr_mentions_local(r2, *p) {
        return None;
    }
    let ExprKind::Tuple(elems) = &value.kind else {
        return None;
    };
    if elems.len() != 2
        || !is_local_component(&elems[0], *p, 0)
        || !is_local_component(&elems[1], *q, 1)
    {
        return None;
    }
    let ExprKind::Binary(BinOp::Eq, lhs, rhs) = &filter?.kind else {
        return None;
    };
    let eq_ok = (is_local_component(lhs, *p, 1) && is_local_component(rhs, *q, 0))
        || (is_local_component(lhs, *q, 0) && is_local_component(rhs, *p, 1));
    eq_ok.then_some((r1, r2))
}

enum RelImageMatch<'a> {
    Single { verts: &'a Expr, edges: &'a Expr, src: &'a Expr },
    Multi { verts: &'a Expr, edges: &'a Expr, from: &'a Expr },
}

/// Matches relational image comprehensions:
/// - `{ c for c in V if (v, c) in E }`
/// - `{ c for c in V if exists v in vs { (v, c) in E } }`
///
/// Requires that `V`, `E`, and `v`/`vs` do not mention `c` (nor `v` in `E`) and cannot fail.
/// Only pairs with `c` as the whole second component match; mirrored `(c, v)` is declined.
fn match_rel_image_setof<'a>(
    hoist: &mut Hoist<'_>,
    binders: &'a [(LocalId, Domain)],
    filter: Option<&'a Expr>,
    value: &'a Expr,
) -> Option<RelImageMatch<'a>> {
    let [(c, Domain::Set(verts))] = binders else {
        return None;
    };
    if !matches!(value.kind, ExprKind::Local(l) if l == *c) {
        return None;
    }
    let fl = filter?;
    let matched = match &fl.kind {
        ExprKind::Binary(BinOp::In, lhs, edges) => {
            let ExprKind::Tuple(elems) = &lhs.kind else {
                return None;
            };
            if elems.len() != 2 || !matches!(elems[1].kind, ExprKind::Local(l) if l == *c) {
                return None;
            }
            let src = &elems[0];
            if expr_mentions_local(edges, *c) || expr_mentions_local(src, *c) {
                return None;
            }
            RelImageMatch::Single { verts, edges, src }
        }
        ExprKind::Quant { exists: true, binders: qbinders, body } => {
            let [(v, Domain::Set(from))] = qbinders.as_slice() else {
                return None;
            };
            if expr_mentions_local(from, *c) {
                return None;
            }
            let ExprKind::Binary(BinOp::In, lhs, edges) = &body.kind else {
                return None;
            };
            let ExprKind::Tuple(elems) = &lhs.kind else {
                return None;
            };
            if elems.len() != 2
                || !matches!(elems[0].kind, ExprKind::Local(lv) if lv == *v)
                || !matches!(elems[1].kind, ExprKind::Local(lc) if lc == *c)
            {
                return None;
            }
            if expr_mentions_local(edges, *c) || expr_mentions_local(edges, *v) {
                return None;
            }
            RelImageMatch::Multi { verts, edges, from }
        }
        _ => return None,
    };
    let (v_expr, e_expr, t_expr) = match matched {
        RelImageMatch::Single { verts, edges, src } => (verts, edges, src),
        RelImageMatch::Multi { verts, edges, from } => (verts, edges, from),
    };
    if hoist.can_fail(v_expr) || hoist.can_fail(e_expr) || hoist.can_fail(t_expr) {
        return None;
    }
    Some(matched)
}

fn collect_pattern_locals(pat: &Pattern, out: &mut Vec<LocalId>) {
    match pat {
        Pattern::Bind(l) => out.push(*l),
        Pattern::Ctor(_, _, subs) | Pattern::Struct(_, subs) | Pattern::Tuple(subs) => {
            for s in subs {
                collect_pattern_locals(s, out);
            }
        }
        Pattern::Or(alts) => {
            if let Some(first) = alts.first() {
                collect_pattern_locals(first, out);
            }
        }
        Pattern::Wild
        | Pattern::Bool(_)
        | Pattern::Int(_)
        | Pattern::BitVec(_)
        | Pattern::Float(_)
        | Pattern::Rational(_)
        | Pattern::Char(_)
        | Pattern::Str(_)
        | Pattern::Atom(..) => {}
    }
}

/// Checks whether `choose x in S { all y in S' { x <= y } }` (or `y <= x`, `x >= y`)
/// is an exact integer/range extremum over the same pure set expression `S`.
fn match_choose_extremum(x: LocalId, set_expr: &Expr, body: &Expr, p: &Program) -> Option<Op1> {
    let Type::Set(elem_ty) = p.ty(set_expr.ty) else {
        return None;
    };
    if !matches!(p.ty(*elem_ty), Type::Int | Type::Nat | Type::Range { .. }) {
        return None;
    }
    let ExprKind::Quant { exists: false, binders, body: qbody } = &body.kind else {
        return None;
    };
    if binders.len() != 1 {
        return None;
    }
    let (y, Domain::Set(inner_set)) = &binders[0] else {
        return None;
    };
    if !same_simple_expr(set_expr, inner_set) {
        return None;
    }
    let ExprKind::Binary(op, lhs, rhs) = &qbody.kind else {
        return None;
    };
    let is_x = |e: &Expr| matches!(e.kind, ExprKind::Local(l) if l == x);
    let is_y = |e: &Expr| matches!(e.kind, ExprKind::Local(l) if l == *y);
    match op {
        BinOp::Le if is_x(lhs) && is_y(rhs) => Some(Op1::Min),
        BinOp::Ge if is_y(lhs) && is_x(rhs) => Some(Op1::Min),
        BinOp::Le if is_y(lhs) && is_x(rhs) => Some(Op1::Max),
        BinOp::Ge if is_x(lhs) && is_y(rhs) => Some(Op1::Max),
        _ => None,
    }
}

fn same_simple_expr(a: &Expr, b: &Expr) -> bool {
    match (&a.kind, &b.kind) {
        (ExprKind::Local(x), ExprKind::Local(y)) => x == y,
        (ExprKind::Const(x), ExprKind::Const(y)) => x == y,
        (ExprKind::Field(ea, fa), ExprKind::Field(eb, fb)) => fa == fb && same_simple_expr(ea, eb),
        (ExprKind::Component(ea, ia), ExprKind::Component(eb, ib)) => {
            ia == ib && same_simple_expr(ea, eb)
        }
        (ExprKind::Index(ea, ka), ExprKind::Index(eb, kb)) => {
            same_simple_expr(ea, eb) && same_simple_expr(ka, kb)
        }
        (ExprKind::Call(fa, aa), ExprKind::Call(fb, ab)) => {
            fa == fb
                && aa.len() == ab.len()
                && aa.iter().zip(ab).all(|(x, y)| same_simple_expr(x, y))
        }
        _ => false,
    }
}

/// Whether `e` loops or calls, so that computing it once is worth a cache.
fn costly(e: &Expr) -> bool {
    let mut costly = false;
    e.visit(&mut |e| {
        costly |= matches!(
            e.kind,
            ExprKind::Quant { .. }
                | ExprKind::SetOf { .. }
                | ExprKind::SeqOf { .. }
                | ExprKind::SumOf { .. }
                | ExprKind::MapOf { .. }
                | ExprKind::Choose { .. }
                | ExprKind::Call(..)
                | ExprKind::Enabled(..)
        );
    });
    costly
}

/// How the next state gets a field.
#[derive(Clone, Copy)]
enum Write {
    /// Copied from the current state when the state is emitted.
    Copy,
    /// Stored from a register when the state is emitted.
    Reg(Reg),
    /// Written straight into a slotted map field from a streamed `maps(keys, vals)` loop.
    MapAt { keys: Reg, vals: Reg, idx: Reg },
    /// Already written into the next state.
    Done,
}

/// Where a step's yields go.
#[derive(Clone, Copy)]
enum Yield {
    /// To the search, as the action `action` made it.
    Emit,
    /// Into `reg`, then into the rest of the calling action, the subroutine at `at`.
    Cont { reg: Reg, at: Label },
    /// For `enabled`: set `reg` to true, unwind to `mark` and jump to `done`.
    Flag { reg: Reg, mark: Reg, done: Label },
}

/// Configuration for optional IR and lowering rewrites in [`compile`].
///
/// `rewrites` defaults to `true` unless `SPOCK_NO_REWRITES` is set to a non-empty value other
/// than `"0"` (on non-wasm targets). Future Waves 2–3 optimization passes should gate on
/// `self.rewrites` so differential tests and fuzzers can compare plain vs optimized lowering
/// across both JIT and VM backends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompileOptions {
    /// Enable optional IR / lowering rewrites (hoisting, loop-invariant caching, lazy
    /// memoization, constant folding, `try_set_fold_loop`, `try_seq_from_loop`,
    /// `try_tail_rec_loop`, `nest_unordered`, `try_bounded_subsets_step`, `try_slot_update`,
    /// `try_deforest_match`, `try_tuple_eq`, singleton-diff iteration peeling, relation-join
    /// rewrite, and `enabled()` pre-commit slicing).
    pub rewrites: bool,
    pub por: bool,
    pub arms: bool,
    pub tiered: bool,
    pub gates: Option<usize>,
}

impl CompileOptions {
    /// Whether optional rewrites are enabled by default in this process: `false` when
    /// `SPOCK_NO_REWRITES` is set to a non-empty value other than `"0"` (on non-wasm targets),
    /// `true` otherwise.
    pub fn default_rewrites() -> bool {
        let wasm = cfg!(target_family = "wasm");
        let flag = if wasm { None } else { std::env::var_os("SPOCK_NO_REWRITES") };
        Self::rewrites_from_env(wasm, flag.as_deref())
    }

    /// Whether sleep sets are used by default in this process: `false` when `SPOCK_NO_SLEEP` is
    /// set to a non-empty value other than `"0"` (on non-wasm targets), `true` otherwise.
    pub fn default_sleep() -> bool {
        let wasm = cfg!(target_family = "wasm");
        let flag = if wasm { None } else { std::env::var_os("SPOCK_NO_SLEEP") };
        Self::rewrites_from_env(wasm, flag.as_deref())
    }

    /// How many successors a search generates before it uses sleep sets: `SPOCK_SLEEP_AFTER`, if it
    /// is a number (on non-wasm targets), so that tests can use them from the start.
    pub(crate) fn default_sleep_after() -> u64 {
        let set = if cfg!(target_family = "wasm") {
            None
        } else {
            std::env::var("SPOCK_SLEEP_AFTER").ok()
        };
        set.and_then(|n| n.parse().ok()).unwrap_or(1 << 19)
    }

    pub(crate) fn rewrites_from_env(wasm: bool, flag: Option<&std::ffi::OsStr>) -> bool {
        wasm || !flag.is_some_and(|value| !value.is_empty() && value != "0")
    }
}

impl Default for CompileOptions {
    fn default() -> Self {
        Self {
            rewrites: Self::default_rewrites(),
            por: false,
            arms: false,
            tiered: false,
            gates: None,
        }
    }
}

/// Compiles `program` for the search, with `initial` checked on every initial state, and
/// `live`, each with how many states it takes and how many arguments after them, for the
/// liveness check. Its constants are run, and interned in `heap`. With `arms`, each arm of a
/// decision marks itself taken (`Inst::Hit`, `Code::arms`).
pub(crate) fn compile(
    program: &Program,
    initial: &[FnId],
    live: &[(FnId, usize, usize)],
    heap: &mut Heap,
    backend: Backend,
    arms: bool,
    gates: Option<usize>,
) -> R<Compiled> {
    compile_with_options_extra(
        program,
        initial,
        live,
        &[],
        heap,
        backend,
        CompileOptions { arms, gates, ..CompileOptions::default() },
        Entries::Regular,
    )
    .map(|(compiled, _)| compiled)
}

/// Compile the regular entries and a second entry for a trace that supplies all of an
/// action's parameters. The trace matcher proves when it may use that entry instead of next.
pub(crate) fn compile_trace_action(
    program: &Program,
    initial: &[FnId],
    live: &[(FnId, usize, usize)],
    action: ActionId,
    heap: &mut Heap,
    backend: Backend,
    gates: Option<usize>,
) -> R<(Compiled, Param)> {
    let (compiled, entry) = compile_with_options_extra(
        program,
        initial,
        live,
        &[],
        heap,
        backend,
        CompileOptions { gates, ..CompileOptions::default() },
        Entries::Trace(action),
    )?;
    Ok((compiled, entry.expect("requested an action entry")))
}

/// Like [`compile`], also compiling `extra` zero-arg state functions (`fn(self) -> T`) into
/// [`Compiled::extra`] for witness reachability goals and projections (issues #37, #39).
pub(crate) fn compile_with_extra(
    program: &Program,
    initial: &[FnId],
    extra: &[FnId],
    heap: &mut Heap,
    backend: Backend,
) -> R<Compiled> {
    compile_with_options_extra(
        program,
        initial,
        &[],
        extra,
        heap,
        backend,
        CompileOptions::default(),
        Entries::Regular,
    )
    .map(|(compiled, _)| compiled)
}

pub(crate) fn compile_with_options(
    program: &Program,
    initial: &[FnId],
    live: &[(FnId, usize, usize)],
    heap: &mut Heap,
    backend: Backend,
    opts: CompileOptions,
) -> R<Compiled> {
    compile_with_options_extra(program, initial, live, &[], heap, backend, opts, Entries::Regular)
        .map(|(compiled, _)| compiled)
}

enum Entries {
    Regular,
    Trace(ActionId),
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    Compact,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(crate) fn compile_compact(
    program: &Program,
    initial: &[FnId],
    live: &[(FnId, usize, usize)],
    heap: &mut Heap,
    backend: Backend,
    opts: CompileOptions,
) -> R<Compiled> {
    compile_with_options_extra(program, initial, live, &[], heap, backend, opts, Entries::Compact)
        .map(|(compiled, _)| compiled)
}

/// Stay within the compact queue's limit on independent input tables.
pub(crate) const MAX_MEMO_PREDICATES: usize = 16;

/// Keep the left-to-right short circuit of an invariant. Separate entries
/// let the queue reuse a quantified check when only a sibling's inputs
/// changed. Never flatten inside a binder, disjunction or implication.
fn invariant_parts(body: &Expr, spare: usize) -> Vec<&Expr> {
    let mut parts = Vec::new();
    let mut left = body;
    while let ExprKind::Binary(BinOp::And, a, b) = &left.kind {
        if parts.len() == spare {
            return vec![body];
        }
        parts.push(b.as_ref());
        left = a;
    }
    parts.push(left);
    if parts.len() < 2 || !parts.iter().any(|p| matches!(p.kind, ExprKind::Quant { .. })) {
        return vec![body];
    }
    parts.reverse();
    parts
}

/// The CPU checker observes ordinary invariants first, then any
/// additional inductive conjuncts, in declaration order.
pub(crate) fn invariant_ids(model: &spock_ir::Model) -> Vec<FnId> {
    let mut inv_ids = model.invariants.clone();
    for &fid in &model.inductive {
        if !inv_ids.contains(&fid) {
            inv_ids.push(fid);
        }
    }
    inv_ids
}

/// A large initial Cartesian product can finish most of the search before
/// the first frontier prompts tier-up. Count only consecutive, unconditional
/// split loops at the start of init. A guard, branch, or dependent domain
/// ends the estimate. Never evaluate an expression to choose a backend.
fn large_initial_product(code: &Code, init: &[Inst], store: &crate::store::Store) -> bool {
    const THRESHOLD: u64 = 65_536;
    let constant = |r| code.consts.iter().find_map(|&(reg, w)| (reg == r).then_some(w));
    let mut product = 1u64;
    for chunk in init.as_chunks::<3>().0 {
        let [source, Inst::IterNext { it, .. }, Inst::Split { it: split, .. }] = chunk else {
            break;
        };
        if it != split {
            break;
        }
        let size = match *source {
            Inst::IterStart { it: id, src } if id == *it => {
                let Some(word) = constant(src) else { break };
                if let Some((mask, _, _)) = word.small_set_parts() {
                    u64::from(mask.count_ones())
                } else {
                    store.words(word).len() as u64
                }
            }
            Inst::IterRange { it: id, lo, hi, inclusive } if id == *it => {
                let Some(low) = constant(lo).and_then(Word::as_small) else { break };
                let Some(high) = constant(hi).and_then(Word::as_small) else { break };
                (high - low + i64::from(inclusive)).max(0) as u64
            }
            _ => break,
        };
        product = product.saturating_mul(size);
        if product >= THRESHOLD {
            return true;
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn compile_with_options_extra(
    program: &Program,
    initial: &[FnId],
    live: &[(FnId, usize, usize)],
    extra_fns: &[FnId],
    heap: &mut Heap,
    backend: Backend,
    opts: CompileOptions,
    entries: Entries,
) -> R<(Compiled, Option<Param>)> {
    let CompileOptions { rewrites, por, arms, tiered, gates } = opts;
    let model = &program.model;
    for def in &program.types {
        if matches!(def.kind, TypeDefKind::Abstract) {
            return Err(Error::new(format!(
                "type {} is unbound: bind `type {} = {{a, b}};` for `spock check`, or run \
                 `spock prove` / `spock check --symbolic`",
                def.name, def.name
            ))
            .at(def.span));
        }
    }
    for k in &program.consts {
        if k.value.is_none() {
            return Err(Error::new(format!(
                "constant {} is unbound: bind `const {} = ..;` for `spock check`, or run \
                 `spock prove` / `spock check --symbolic`",
                k.name, k.name
            ))
            .at(k.span));
        }
    }
    let mut c = Compiler::new(program, heap, backend, rewrites);
    c.constants()?;
    c.hoist.ints = c.consts.iter().map(|w| w.as_small()).collect();
    c.code.layout = Layout::new(program, c.heap, &c.consts);
    let types = TypeChecks::new(program, &c.code.layout, |bound| {
        int_of(c.heap.store, c.consts[bound.index()])
    });
    types.constants(program, c.heap.store, &c.consts)?;
    c.splits = true;
    let init_start = c.code.insts.len();
    let init = c.action_entry(model.init, false)?.entry;
    let init_end = c.code.insts.len();
    c.splits = false;
    // Arms are the steps' decisions: `next`'s, not the constants' or `init`'s, which every
    // run takes before its first step.
    c.arms = arms.then(HashMap::new);
    c.gates = gates;
    let next = c.action_entry(model.next, true)?.entry;
    c.gates = None;
    let arms = c.arms.take();
    let bound = match entries {
        Entries::Trace(id) => Some(c.action_entry(id, true)?),
        _ => None,
    };
    let log = model.log.map(|id| c.log_entry(id)).transpose()?;
    let mut por_candidates = Vec::new();
    if por {
        for plan in crate::por::plan(program) {
            let ample = c.step_entry(plan.owner, &plan.ample)?;
            let guard_disabled = match &plan.guard_disabled {
                Some(g) => Some(c.step_entry(plan.owner, g)?),
                None => None,
            };
            por_candidates.push(PorCandidate { ample, guard_disabled });
        }
    }
    let mut checks = |fns: &[FnId], srcs: &[Src], split: bool| -> R<Vec<Predicate>> {
        if split {
            let mut spare = MAX_MEMO_PREDICATES.saturating_sub(fns.len());
            let mut out = Vec::new();
            for &f in fns {
                let func = &program.fns[f.index()];
                let parts = invariant_parts(&func.body, spare);
                spare -= parts.len() - 1;
                for part in parts {
                    let (entry, reads) = c.predicate_body(f, srcs, part)?;
                    out.push(Predicate { name: func.name.clone(), entry, reads });
                }
            }
            return Ok(out);
        }
        fns.iter()
            .map(|f| {
                let (entry, reads) = c.predicate(*f, srcs)?;
                Ok(Predicate { name: program.fns[f.index()].name.clone(), entry, reads })
            })
            .collect()
    };
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    let split = matches!(entries, Entries::Compact) && rewrites;
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    let split = false;
    let assumptions = checks(&model.assumptions, &[], false)?;
    let inv_ids = invariant_ids(model);
    let invariants = checks(&inv_ids, &[Src::Cur], split)?;
    let initial = checks(initial, &[Src::Cur], false)?;
    let constraints = checks(&model.constraints, &[Src::Cur], false)?;
    let step_constraints = checks(&model.step_constraints, &[Src::Cur, Src::Next], false)?;
    let extra = checks(extra_fns, &[Src::Cur], false)?;
    let step_properties = c.step_properties(&model.step_properties)?;
    let terminal = model
        .terminal
        .map(|f| {
            let (entry, reads) = c.predicate(f, &[Src::Cur])?;
            Ok(Predicate { name: program.fns[f.index()].name.clone(), entry, reads })
        })
        .transpose()?;
    let view = model
        .view
        .map(|f| {
            let (entry, reads) = c.predicate(f, &[Src::Cur])?;
            Ok(Predicate { name: program.fns[f.index()].name.clone(), entry, reads })
        })
        .transpose()?;
    let mut params = HashMap::new();
    for &(f, states, extra) in live {
        let param = c.parametric(f, &[Src::Cur, Src::Next][..states], extra)?;
        params.insert(f, param);
    }
    c.arms = arms;
    c.functions()?;
    c.code.resolve();
    // Every entry the search, the checks and the liveness check run.
    let predicates = [&assumptions, &invariants, &initial, &constraints, &step_constraints, &extra];
    let entries = [init, next]
        .into_iter()
        .chain(log.iter().map(|p| p.entry))
        .chain(
            por_candidates.iter().flat_map(|pc| std::iter::once(pc.ample).chain(pc.guard_disabled)),
        )
        .chain(predicates.into_iter().flatten().map(|p| p.entry))
        .chain(step_properties.iter().map(|p| p.entry))
        .chain(terminal.iter().map(|p| p.entry))
        .chain(view.iter().map(|p| p.entry))
        .chain(params.values().map(|p| p.entry))
        .chain(bound.iter().map(|p| p.entry))
        .map(|e| c.code.pos(e.at))
        .collect::<Vec<_>>();
    c.code.wants_native = c.backend == Backend::MachineCode && c.fits_native();
    let init_code = &c.code.insts[init_start..init_end];
    c.code.init_heavy = c.code.insts.len() <= 2_500
        && (init_code.iter().any(|i| matches!(i, Inst::IterMaps { .. }))
            || large_initial_product(&c.code, init_code, c.heap.store));
    c.code.native_entries = entries;
    if c.code.wants_native && !tiered {
        c.code.promote_native(c.heap.store)?;
    }
    let vars = c.code.layout.slots;
    let compiled = Compiled {
        code: std::sync::Arc::new(c.code),
        vars,
        init,
        next,
        log,
        assumptions,
        types,
        invariants,
        initial,
        step_properties,
        constraints,
        step_constraints,
        params,
        consts: std::mem::take(&mut c.consts),
        symmetry: None,
        view,
        deadlock: model.deadlock,
        terminal,
        por_candidates,
        extra,
    };
    Ok((compiled, bound))
}

/// The sleep sets of `program` (RFD0028), which `compiled` is the code of, with its `next` unrolled
/// into action instances. `None` if no instance can sleep, or the unrolled code would be too large
/// or slower than `compiled`'s: the search then goes on without them.
///
/// It is code of its own, so that a search can make it once it proves long enough to repay it.
pub(crate) fn sleep_sets(
    program: &Program,
    compiled: &Compiled,
    heap: &mut Heap,
    backend: Backend,
    rewrites: bool,
) -> Option<SleepSets> {
    let SleepPlan { footprints, dep, can_sleep } =
        sleep_plan(program, ValueBounds::FixedPoint).ok()?;
    let mut c = Compiler::new(program, heap, backend, rewrites);
    // Running them again could take long.
    c.consts.clone_from(&compiled.consts);
    c.hoist.ints = c.consts.iter().map(|w| w.as_small()).collect();
    c.code.layout = Layout::new(program, c.heap, &c.consts);
    let entry = c.instances_entry(&footprints).ok()?;
    c.functions().ok()?;
    if c.code.insts.len() > MAX_SLEEP_INSTS || compiled.code.wants_native && !c.fits_native() {
        return None;
    }
    c.code.resolve();
    c.code.wants_native = c.backend == Backend::MachineCode && c.fits_native();
    c.code.native_entries = vec![c.code.pos(entry.at)];
    c.code.promote_native(c.heap.store).ok()?;
    Some(SleepSets { code: c.code, entry, dep, can_sleep })
}

struct Compiler<'p, 'h, 's> {
    p: &'p Program,
    heap: &'h mut Heap<'s>,
    code: Code,
    consts: Vec<Word>,
    /// Recursive functions with code, or code to come: their index in `code.functions`.
    fns: HashMap<FnId, u32>,
    pending: Vec<FnId>,
    /// The subroutine functions a step calls, directly or through others: those with arms.
    stepped: HashSet<FnId>,
    type_values: HashMap<Ty, Word>,
    masks: HashMap<Vec<u32>, u32>,
    /// The register that holds each constant word, in `code.consts`.
    pool: Pool,
    /// While compiling a predicate of one state: the fields of it the code reads.
    reads: Option<Fields>,
    /// The loops of the action being compiled that enclose the code being compiled, outside
    /// in: the iterator of each. A local the loop at level `n` binds has depth `n`.
    loops: Vec<u32>,
    hoist: Hoist<'p>,
    /// Each action's body with what can leave its loops moved out of them.
    bodies: Bodies,
    /// Where an error in the code emitted now is reported.
    span: Span,
    /// The actions being compiled, inside one another: to catch an action calling itself, and
    /// to name the action that emits each state.
    actions: Vec<Frame>,
    inlined: usize,
    /// Whether the code being compiled is the model's `log` action's (RFD0008 Slice 2): a step
    /// it emits is named by the call the log action made, not the innermost one (#45).
    log_naming: bool,
    /// In the log action: the calls on `self` it binds to a local, by the local, to name a
    /// step that yields that local.
    bound_calls: HashMap<LocalId, Frame>,
    /// Whether the code being compiled is `init`'s, whose choices are split among workers.
    splits: bool,
    /// What runs the code, its constants' too.
    backend: Backend,
    /// Whether the action body being compiled is an `enabled` that `Builtin::Defined` wraps
    /// directly: each branch of an `any` and each iteration of a choice is its own `Try`
    /// region, so a branch that is undefined only yields nothing.
    lenient: bool,
    /// The goal action of the `Builtin::Defined` being compiled, if any: the owner of the
    /// `Try` regions in it.
    owner: Option<ActionId>,
    /// Which types can hold an atom the model's symmetry permutes, if it has one
    /// (`atom_ordered`).
    permuted: Option<crate::symmetry::Mentions>,
    /// With `spock check --arms`: each arm's place in `Code::arms`. One arm per place in
    /// the source, however often the compiler inlines the function it is in.
    arms: Option<HashMap<crate::report::Arm, u32>>,
    /// With goals gated (a cover's walks): the first goal action. Each bind of a goal action
    /// in `next` is behind a `Gate` (`Code::gates`).
    gates: Option<usize>,
    /// True while evaluating a `const` declaration or compile-time constant fold.
    in_const: bool,
    /// True while compiling a `CallFn` subroutine body (`functions()`), where runtime call
    /// depth can be nonzero and folding a recursive callee would mask `MAX_DEPTH`.
    in_fn: bool,
    /// Cached compile-time evaluations of 0-arg pure functions (`None` = cannot fold / exceeded budget).
    const_fns: HashMap<FnId, Option<Word>>,
    /// Per-entry lazy memoization for costly pure functions (`MemoKey -> (cache_reg, thunk_lbl)`).
    cur_memo: Option<HashMap<MemoKey, (Reg, Label)>>,
    /// Thunks pending emission at the end of the current entry.
    cur_memo_pending: Vec<(MemoKey, Reg, Label)>,
    /// Functions currently being compiled as a `cur_memo` thunk (guards re-entrancy).
    cur_memo_active: std::collections::HashSet<MemoKey>,
    /// Whether `Src::Next` is immutable for the current entry (true only in step predicates).
    memo_next: bool,
    /// Locals bound by enclosing `Quant` loops, so `nest_unordered` never fuses a loop-invariant
    /// `SetOf` / helper call (which would defeat `hoist.rs` caching).
    active_quant_locals: Vec<LocalId>,
    /// Whether optional IR / lowering rewrites are enabled (`SPOCK_NO_REWRITES=1` sets `false`).
    rewrites: bool,
    special: Specialize,
}

/// Key for per-entry lazy memoization (`Compiler::cur_memo`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum MemoKey {
    Const(FnId),
    State(FnId, Src),
    /// Whether the map a function of the state is fails to build (`Compiler::map_fails`).
    MapFails(FnId, Src),
}

/// A slotted state map field with zero or more chained single-step index updates.
struct SlotMapUpdates<'a> {
    src: Src,
    field: u32,
    puts: Vec<(&'a Expr, &'a Expr)>,
}

/// The bodies of the actions compiled, each with what can leave its loops moved out of it.
/// They're copies, as deep as their lets, `require`s and `else if`s, deeper than wasm's stack
/// holds their drop glue in some engines (RFD0011), so they're dropped in a loop, as the
/// program is (`spock_ir::drop_step`).
#[derive(Default)]
struct Bodies(HashMap<ActionId, Rc<Step>>);

impl Drop for Bodies {
    fn drop(&mut self) {
        for (_, body) in self.0.drain() {
            // The compiler holds no other copy of a body once it's done.
            if let Ok(body) = Rc::try_unwrap(body) {
                spock_ir::drop_step(body);
            }
        }
    }
}

impl<'p, 'h, 's> Compiler<'p, 'h, 's> {
    fn new(p: &'p Program, heap: &'h mut Heap<'s>, backend: Backend, rewrites: bool) -> Self {
        Compiler {
            p,
            heap,
            backend,
            code: Code::default(),
            consts: Vec::new(),
            fns: HashMap::new(),
            pending: Vec::new(),
            stepped: HashSet::new(),
            type_values: HashMap::new(),
            masks: HashMap::new(),
            pool: Pool::default(),
            reads: None,
            loops: Vec::new(),
            hoist: Hoist::new(p),
            bodies: Bodies::default(),
            span: p.model.span,
            actions: Vec::new(),
            inlined: 0,
            log_naming: false,
            bound_calls: HashMap::new(),
            splits: false,
            lenient: false,
            owner: None,
            permuted: crate::symmetry::Mentions::of_model(p),
            arms: None,
            gates: None,
            in_const: false,
            in_fn: false,
            const_fns: HashMap::new(),
            cur_memo: None,
            cur_memo_pending: Vec::new(),
            cur_memo_active: std::collections::HashSet::new(),
            memo_next: false,
            active_quant_locals: Vec::new(),
            rewrites,
            special: Specialize::default(),
        }
    }

    /// Marks arm `index` of the decision at `decision` taken, when arms are recorded. Not
    /// while working out a closed value, whose arms the search never takes.
    fn hit(&mut self, decision: Span, kind: crate::report::ArmKind, index: u32, of: u32) {
        if self.in_const {
            return;
        }
        let Some(arms) = &mut self.arms else { return };
        let arm = crate::report::Arm { decision, kind, index, of };
        let at = *arms.entry(arm).or_insert_with(|| {
            self.code.arms.push(arm);
            self.code.hits.push(std::sync::atomic::AtomicBool::new(false));
            self.code.arms.len() as u32 - 1
        });
        self.emit(Inst::Hit { arm: at });
    }

    fn error(&self, message: impl Into<String>) -> Error {
        Error::new(message).at(self.span)
    }

    fn emit(&mut self, inst: Inst) {
        self.code.insts.push(inst);
        self.code.spans.push(self.span);
    }

    fn reg(&mut self) -> Reg {
        self.code.regs += 1;
        self.code.regs - 1
    }

    fn label(&mut self) -> Label {
        self.code.labels.push(u32::MAX);
        Label(self.code.labels.len() as u32 - 1)
    }

    fn place(&mut self, label: Label) {
        self.code.labels[label.0 as usize] = self.code.insts.len() as u32;
    }

    /// A register that holds `w`, which no instruction may write.
    fn konst(&mut self, w: Word) -> Reg {
        if let Some(reg) = self.pool.reg(w) {
            return reg;
        }
        let reg = self.reg();
        self.code.consts.push((reg, w));
        self.pool.insert(w, reg);
        reg
    }

    /// A register of its own set to `w` each time the code gets here, for code that writes
    /// it after.
    fn fresh(&mut self, w: Word) -> Reg {
        let dst = self.reg();
        self.emit(Inst::Const { dst, w });
        dst
    }

    /// Static collection representation domain for a collection of IR type `ty`.
    fn set_dom_of(&self, ty: Ty) -> SetDom {
        match self.p.ty(ty) {
            Type::Seq(_) | Type::Map(_, _) => SetDom::NeverBitset,
            Type::Set(elem) => self.elem_set_dom(*elem),
            _ => SetDom::Dynamic,
        }
    }

    /// Static set representation domain for `Set<elem>`.
    fn elem_set_dom(&self, elem: Ty) -> SetDom {
        match self.p.ty(elem) {
            Type::Int | Type::Nat | Type::Range { .. } => SetDom::MaybeInt,
            Type::Def(id) => {
                let ty = id.0;
                if ty >= (1 << 24) {
                    return SetDom::EmptyOnly;
                }
                match &self.p.def(*id).kind {
                    TypeDefKind::Atoms(atoms) => {
                        if atoms.len() <= 32 {
                            SetDom::AlwaysAtom(ty)
                        } else {
                            SetDom::MaybeAtom(ty)
                        }
                    }
                    TypeDefKind::Variant(ctors) => {
                        if ctors.iter().all(|c| c.fields.is_empty()) {
                            if ctors.len() <= 32 {
                                SetDom::AlwaysCtor(ty)
                            } else {
                                SetDom::MaybeCtor(ty)
                            }
                        } else if ctors.iter().any(|c| c.fields.is_empty()) {
                            // Mixed variant (e.g. `Option<T> = None | Some(T)`): sets containing
                            // only 0-payload constructors pack into `SmallCtorSet`, while sets
                            // containing payload constructors use heap `Tag::Set`.
                            SetDom::MaybeCtor(ty)
                        } else {
                            SetDom::EmptyOnly
                        }
                    }
                    TypeDefKind::Struct(_) => SetDom::EmptyOnly,
                    TypeDefKind::Abstract => SetDom::Dynamic,
                }
            }
            _ => SetDom::EmptyOnly,
        }
    }

    /// Annotates the most recently emitted instruction with a non-`Dynamic` `SetDom` hint.
    fn hint_last(&mut self, dom: SetDom) {
        if dom != SetDom::Dynamic {
            let pc = self.code.insts.len() as u32 - 1;
            self.code.set_doms.insert(pc, dom);
        }
    }

    fn op1(&mut self, op: Op1, a: Reg) -> Reg {
        let dst = self.reg();
        self.emit(Inst::Op1 { op, dst, a });
        dst
    }

    fn op1_hint(&mut self, op: Op1, a: Reg, dom: SetDom) -> Reg {
        let dst = self.op1(op, a);
        self.hint_last(dom);
        dst
    }

    fn op2(&mut self, op: Op2, a: Reg, b: Reg) -> Reg {
        let dst = self.reg();
        self.emit(Inst::Op2 { op, dst, a, b });
        dst
    }

    fn op2_hint(&mut self, op: Op2, a: Reg, b: Reg, dom: SetDom) -> Reg {
        let dst = self.op2(op, a, b);
        self.hint_last(dom);
        dst
    }

    fn fail(&mut self, message: &str, kind: ErrorKind) {
        self.code.messages.push(crate::code::Failure::Message(message.to_string(), kind));
        let message = self.code.messages.len() as u32 - 1;
        self.emit(Inst::Fail { message });
    }

    fn mask(&mut self, vars: Vec<u32>) -> u32 {
        if let Some(m) = self.masks.get(&vars) {
            return *m;
        }
        self.code.masks.push(vars.clone());
        let m = self.code.masks.len() as u32 - 1;
        self.masks.insert(vars, m);
        m
    }

    fn check_size(&self) -> R<()> {
        if self.code.insts.len() > MAX_INSTS {
            return Err(
                self.error(format!("the model compiles to more than {MAX_INSTS} instructions"))
            );
        }
        Ok(())
    }

    fn bound(&self, scope: &Scope, id: LocalId) -> R<Bind> {
        scope.locals[id.index()].ok_or_else(|| self.error(format!("local {} isn't bound", id.0)))
    }

    // Entries.

    /// Runs each constant, in order, and keeps its value.
    fn constants(&mut self) -> R<()> {
        let p = self.p;
        self.in_const = true;
        for k in &p.consts {
            let main = std::mem::take(&mut self.code);
            let fns = std::mem::take(&mut self.fns);
            let pending = std::mem::take(&mut self.pending);
            let pool = std::mem::take(&mut self.pool);
            self.span = k.span;
            let at = self.label();
            self.place(at);
            let mut scope = Scope::new(k.locals.len());
            let Some(value) = &k.value else {
                self.in_const = false;
                return Err(Error::new(format!("constant {} is unbound", k.name)).at(k.span));
            };
            let result = self.expr(value, &mut scope)?;
            self.emit(Inst::Ret);
            self.functions()?;
            self.code.resolve();
            let code = std::mem::replace(&mut self.code, main);
            self.fns = fns;
            self.pending = pending;
            self.pool = pool;
            // Constants run once: always evaluate on Tier 0 VM to avoid per-const JIT compile cost.
            let mut vm = Vm::new(&code, 0);
            vm.run(self.heap, &Entry { at, result }, &[], &mut |_, _, _| Ok(true))
                .map_err(|e| e.context(&format!("the constant {}", k.name)))?;
            self.consts.push(vm.regs[result as usize]);
        }
        self.in_const = false;
        Ok(())
    }

    /// Evaluates a closed, side-effect-free expression once at compile time on a bounded VM.
    /// Returns `None` if evaluation fails or exceeds the step budget (preserving runtime error semantics).
    fn eval_const_expr(&mut self, e: &Expr, locals_len: usize) -> Option<Word> {
        self.eval_const_given(e, locals_len, &[], 2_000_000)
    }

    /// [`Compiler::eval_const_expr`], for an expression closed but for the locals of `known`,
    /// in at most `steps` steps.
    fn eval_const_given(
        &mut self,
        e: &Expr,
        locals_len: usize,
        known: &[(LocalId, Word)],
        steps: usize,
    ) -> Option<Word> {
        if self.in_const || self.arms.is_some() {
            return None;
        }
        let main = std::mem::take(&mut self.code);
        let fns = std::mem::take(&mut self.fns);
        let pending = std::mem::take(&mut self.pending);
        let pool = std::mem::take(&mut self.pool);
        let loops = std::mem::take(&mut self.loops);
        let reads = self.reads.take();
        let splits = std::mem::replace(&mut self.splits, false);
        let inlined = std::mem::replace(&mut self.inlined, 0);
        let in_fn = std::mem::replace(&mut self.in_fn, false);
        let saved_span = self.span;
        self.in_const = true;

        self.span = e.span;
        let at = self.label();
        self.place(at);
        let mut scope = Scope::new(locals_len);
        for (local, w) in known {
            let r = self.konst(*w);
            scope.set(*local, Bind::Reg(r));
        }
        let compiled = self.expr(e, &mut scope).and_then(|result| {
            self.emit(Inst::Ret);
            self.functions()?;
            self.code.resolve();
            Ok(result)
        });
        let code = std::mem::replace(&mut self.code, main);
        self.fns = fns;
        self.pending = pending;
        self.pool = pool;
        self.loops = loops;
        self.reads = reads;
        self.splits = splits;
        self.inlined = inlined;
        self.in_fn = in_fn;
        self.span = saved_span;
        self.in_const = false;

        let result = compiled.ok()?;
        let mut vm = Vm::new(&code, 0);
        vm.run_bounded(self.heap, &Entry { at, result }, steps).ok()?;
        Some(vm.regs[result as usize])
    }

    fn is_closed_const_root(&self, e: &Expr) -> bool {
        self.is_closed_given(e, &[])
    }

    /// Whether `e` reads only constants and the locals of `known`.
    fn is_closed_given(&self, e: &Expr, known: &[(LocalId, Word)]) -> bool {
        let mut bound = known.iter().map(|(l, _)| *l).collect();
        let mut seen_fns = std::collections::HashSet::new();
        self.is_closed_const(e, &mut bound, &mut seen_fns, 0)
    }

    fn is_closed_const(
        &self,
        e: &Expr,
        bound: &mut std::collections::HashSet<LocalId>,
        seen_fns: &mut std::collections::HashSet<FnId>,
        depth: usize,
    ) -> bool {
        if depth > 24 {
            return false;
        }
        match &e.kind {
            ExprKind::Bool(_)
            | ExprKind::Int(_)
            | ExprKind::BitVec(_)
            | ExprKind::Float(_)
            | ExprKind::Rational(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::Atom(..) => true,
            ExprKind::Const(id) => id.index() < self.consts.len(),
            ExprKind::Local(l) => bound.contains(l),
            ExprKind::Enabled(..) => false,
            ExprKind::Field(a, _) | ExprKind::Component(a, _) | ExprKind::Unary(_, a) => {
                self.is_closed_const(a, bound, seen_fns, depth + 1)
            }
            ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => {
                self.is_closed_const(a, bound, seen_fns, depth + 1)
                    && self.is_closed_const(b, bound, seen_fns, depth + 1)
            }
            ExprKind::Struct(_, items)
            | ExprKind::Tuple(items)
            | ExprKind::Ctor(_, _, items)
            | ExprKind::Set(items)
            | ExprKind::Seq(items) => {
                items.iter().all(|x| self.is_closed_const(x, bound, seen_fns, depth + 1))
            }
            ExprKind::Map(pairs) => pairs.iter().all(|(k, v)| {
                self.is_closed_const(k, bound, seen_fns, depth + 1)
                    && self.is_closed_const(v, bound, seen_fns, depth + 1)
            }),
            ExprKind::Builtin(b, args) => {
                // Never eagerly materialize potentially huge maps or ranges > FOLD_MAX.
                // `Builtin::Subsets` is allowed because `eval_const_expr` enforces both
                // `MAX_SUBSETS_OF` and the bounded VM step limit.
                if matches!(b, Builtin::Maps) {
                    return false;
                }
                if matches!(b, Builtin::RangeSet | Builtin::RangeSetExcl) {
                    match (self.known_int(&args[0]), self.known_int(&args[1])) {
                        (Some(lo), Some(hi)) if hi < lo || hi.abs_diff(lo) <= FOLD_MAX as u64 => {}
                        _ => return false,
                    }
                }
                args.iter().all(|x| self.is_closed_const(x, bound, seen_fns, depth + 1))
            }
            ExprKind::Update { base, updates } => {
                self.is_closed_const(base, bound, seen_fns, depth + 1)
                    && updates.iter().all(|(path, val)| {
                        path.iter().all(|step| match step {
                            PathStep::Field(_) | PathStep::Component(_) => true,
                            PathStep::Index(k) => {
                                self.is_closed_const(k, bound, seen_fns, depth + 1)
                            }
                        }) && self.is_closed_const(val, bound, seen_fns, depth + 1)
                    })
            }
            ExprKind::If { cond, then, otherwise } => {
                self.is_closed_const(cond, bound, seen_fns, depth + 1)
                    && self.is_closed_const(then, bound, seen_fns, depth + 1)
                    && self.is_closed_const(otherwise, bound, seen_fns, depth + 1)
            }
            ExprKind::Let { local, value, body } => {
                if !self.is_closed_const(value, bound, seen_fns, depth + 1) {
                    return false;
                }
                let added = bound.insert(*local);
                let ok = self.is_closed_const(body, bound, seen_fns, depth + 1);
                if added {
                    bound.remove(local);
                }
                ok
            }
            ExprKind::Match { scrutinee, arms } => {
                if !self.is_closed_const(scrutinee, bound, seen_fns, depth + 1) {
                    return false;
                }
                for (pat, body) in arms {
                    let mut added = Vec::new();
                    collect_pattern_locals(pat, &mut added);
                    let mut newly = Vec::new();
                    for l in added {
                        if bound.insert(l) {
                            newly.push(l);
                        }
                    }
                    let ok = self.is_closed_const(body, bound, seen_fns, depth + 1);
                    for l in newly {
                        bound.remove(&l);
                    }
                    if !ok {
                        return false;
                    }
                }
                true
            }
            ExprKind::Quant { binders, body, .. } => {
                let mut newly = Vec::new();
                for (l, dom) in binders {
                    if let Domain::Set(s) = dom
                        && !self.is_closed_const(s, bound, seen_fns, depth + 1)
                    {
                        for x in newly {
                            bound.remove(&x);
                        }
                        return false;
                    }
                    if bound.insert(*l) {
                        newly.push(*l);
                    }
                }
                let ok = self.is_closed_const(body, bound, seen_fns, depth + 1);
                for x in newly {
                    bound.remove(&x);
                }
                ok
            }
            ExprKind::Choose { local, domain, body }
            | ExprKind::MapOf { local, domain, value: body } => {
                if let Domain::Set(s) = domain.as_ref()
                    && !self.is_closed_const(s, bound, seen_fns, depth + 1)
                {
                    return false;
                }
                let added = bound.insert(*local);
                let ok = self.is_closed_const(body, bound, seen_fns, depth + 1);
                if added {
                    bound.remove(local);
                }
                ok
            }
            ExprKind::SetOf { binders, filter, value }
            | ExprKind::SeqOf { binders, filter, value } => {
                let mut newly = Vec::new();
                for (l, dom) in binders {
                    if let Domain::Set(s) | Domain::Seq(s) = dom
                        && !self.is_closed_const(s, bound, seen_fns, depth + 1)
                    {
                        for x in newly {
                            bound.remove(&x);
                        }
                        return false;
                    }
                    if bound.insert(*l) {
                        newly.push(*l);
                    }
                }
                let ok = filter
                    .as_ref()
                    .is_none_or(|f| self.is_closed_const(f, bound, seen_fns, depth + 1))
                    && self.is_closed_const(value, bound, seen_fns, depth + 1);
                for x in newly {
                    bound.remove(&x);
                }
                ok
            }
            ExprKind::SumOf { binders, value } => {
                let mut newly = Vec::new();
                for (l, dom) in binders {
                    if let Domain::Set(s) | Domain::Seq(s) = dom
                        && !self.is_closed_const(s, bound, seen_fns, depth + 1)
                    {
                        for x in newly {
                            bound.remove(&x);
                        }
                        return false;
                    }
                    if bound.insert(*l) {
                        newly.push(*l);
                    }
                }
                let ok = self.is_closed_const(value, bound, seen_fns, depth + 1);
                for x in newly {
                    bound.remove(&x);
                }
                ok
            }
            ExprKind::Call(f, args) => {
                if !args.iter().all(|a| self.is_closed_const(a, bound, seen_fns, depth + 1)) {
                    return false;
                }
                if !seen_fns.insert(*f) {
                    // Recursive call: body only uses its params & constants if already being verified.
                    return true;
                }
                let func = &self.p.fns[f.index()];
                let mut fn_bound: std::collections::HashSet<LocalId> =
                    (0..args.len() as u32).map(LocalId).collect();
                let ok = self.is_closed_const(&func.body, &mut fn_bound, seen_fns, depth + 1);
                seen_fns.remove(f);
                ok
            }
        }
    }

    /// Begins per-entry lazy memoization of costly pure functions.
    /// `memo_next` must only be set when `Src::Next` is immutable for the whole entry (step
    /// predicates), never in actions where `next` is still being written.
    /// Returns `(init_lbl, body_lbl)` to be finalized by [`Self::end_cur_memo`].
    fn begin_cur_memo(&mut self, memo_next: bool) -> Option<(Label, Label)> {
        if !self.rewrites || self.arms.is_some() || self.in_const {
            return None;
        }
        let init_lbl = self.label();
        let body_lbl = self.label();
        self.emit(Inst::Jump { to: init_lbl });
        self.place(body_lbl);
        self.cur_memo = Some(HashMap::new());
        self.cur_memo_pending.clear();
        self.memo_next = memo_next;
        Some((init_lbl, body_lbl))
    }

    /// Emits all pending `cur_memo` thunks and the `init_lbl` register-reset stub.
    fn end_cur_memo(&mut self, labels: Option<(Label, Label)>) -> R<()> {
        let Some((init_lbl, body_lbl)) = labels else {
            return Ok(());
        };
        let saved_span = self.span;
        while let Some((key, cache_reg, thunk_lbl)) = self.cur_memo_pending.pop() {
            let (f, state_src) = match key {
                MemoKey::Const(f) => (f, None),
                MemoKey::State(f, src) | MemoKey::MapFails(f, src) => (f, Some(src)),
            };
            let func = &self.p.fns[f.index()];
            self.span = func.span;
            self.place(thunk_lbl);
            let mut sub = Scope::new(func.locals.len());
            if let Some(src) = state_src {
                sub.set(LocalId(0), Bind::State(src));
            }
            self.cur_memo_active.insert(key);
            let val = match key {
                MemoKey::MapFails(f, src) => self.map_fails(f, src)?,
                _ => self.body_of(f, &func.body, &mut sub)?,
            };
            self.cur_memo_active.remove(&key);
            self.emit(Inst::Move { dst: cache_reg, src: val });
            self.emit(Inst::Ret);
        }
        self.span = saved_span;
        self.memo_next = false;
        let memo = self.cur_memo.take().unwrap_or_default();
        self.place(init_lbl);
        let mut regs: Vec<Reg> = memo.values().map(|&(r, _)| r).collect();
        regs.sort_unstable();
        for r in regs {
            self.emit(Inst::Const { dst: r, w: Word::ABSENT });
        }
        self.emit(Inst::Jump { to: body_lbl });
        Ok(())
    }

    fn action_entry(&mut self, id: ActionId, has_self: bool) -> R<Param> {
        let p = self.p;
        let a = &p.actions[id.index()];
        self.start_unrolling();
        self.span = a.span;
        let at = self.label();
        self.place(at);
        let memo = if has_self { self.begin_cur_memo(false) } else { None };
        let mut scope = Scope::new(a.locals.len());
        if has_self {
            scope.set_at(LocalId(0), Bind::State(Src::Cur), 0);
        }
        // init and next have no extra parameters. A direct trace call takes its
        // remaining arguments in registers, as a parametric predicate does.
        let mut params = Vec::new();
        for i in u32::from(has_self)..a.params {
            let reg = self.reg();
            scope.set_at(LocalId(i), Bind::Reg(reg), 0);
            params.push(reg);
        }
        let args = params.iter().copied().map(Bind::Reg).collect();
        self.actions.push(Frame { action: id, args, names: true });
        let body = self.body(id);
        self.step(&body, &mut scope, Yield::Emit)?;
        self.actions.pop();
        self.emit(Inst::Ret);
        self.end_cur_memo(memo)?;
        self.check_size()?;
        Ok(Param { entry: Entry { at, result: 0 }, params })
    }

    /// Compiles a standalone sub-step of `owner` (used for POR ample-set candidates).
    fn step_entry(&mut self, owner: ActionId, body: &Step) -> R<Entry> {
        let a = &self.p.actions[owner.index()];
        self.start_unrolling();
        self.span = a.span;
        let at = self.label();
        self.place(at);
        let memo = self.begin_cur_memo(false);
        let mut scope = Scope::new(a.locals.len());
        scope.set_at(LocalId(0), Bind::State(Src::Cur), 0);
        self.actions.push(Frame { action: owner, args: Vec::new(), names: true });
        self.step(body, &mut scope, Yield::Emit)?;
        self.actions.pop();
        self.emit(Inst::Ret);
        self.end_cur_memo(memo)?;
        self.check_size()?;
        Ok(Entry { at, result: 0 })
    }

    /// Whether the code so far is small enough to make machine code of.
    fn fits_native(&self) -> bool {
        self.code.insts.len() <= MAX_NATIVE_INSTS
            && self.code.regs <= MAX_NATIVE_REGS
            && self.code.functions.len() <= MAX_NATIVE_FNS
    }

    /// Compiles the instances of `next` in order, each behind its gate.
    fn instances_entry(&mut self, next: &Footprints) -> R<Entry> {
        let owner = self.p.model.next;
        self.start_unrolling();
        self.span = self.p.actions[owner.index()].span;
        let at = self.label();
        self.place(at);
        let memo = self.begin_cur_memo(false);
        // A trace names its steps by running `next` itself, so no instance needs its own name.
        self.actions.push(Frame { action: owner, args: Vec::new(), names: true });
        for (bit, instance) in next.instances.iter().enumerate() {
            let over = self.label();
            self.emit(Inst::SleepGate { bit: bit as u8, to: over });
            let mut scope = Scope::new(next.locals.len());
            scope.set_at(LocalId(0), Bind::State(Src::Cur), 0);
            self.step(&instance.step, &mut scope, Yield::Emit)?;
            self.place(over);
        }
        self.actions.pop();
        self.emit(Inst::Ret);
        self.end_cur_memo(memo)?;
        self.check_size()?;
        Ok(Entry { at, result: 0 })
    }

    /// The model's `log` action, `(self, line) -> State`: from the current state, with the
    /// line in the one register of its parameters (RFD0008 Slice 2).
    fn log_entry(&mut self, id: ActionId) -> R<Param> {
        let p = self.p;
        let a = &p.actions[id.index()];
        self.span = a.span;
        let at = self.label();
        self.place(at);
        let mut scope = Scope::new(a.locals.len());
        scope.set_at(LocalId(0), Bind::State(Src::Cur), 0);
        let line = self.reg();
        scope.set(LocalId(1), Bind::Reg(line));
        self.actions.push(Frame { action: id, args: Vec::new(), names: true });
        let body = self.body(id);
        self.log_naming = true;
        let stepped = self.step(&body, &mut scope, Yield::Emit);
        self.log_naming = false;
        self.bound_calls.clear();
        stepped?;
        self.actions.pop();
        self.emit(Inst::Ret);
        self.check_size()?;
        Ok(Param { entry: Entry { at, result: 0 }, params: vec![line] })
    }

    /// Compile a short-circuiting conjunction so each changing edge needs only one copy
    /// of the successor, one VM entry and one set of lazy current-state memo registers.
    fn step_properties(&mut self, fns: &[FnId]) -> R<Option<StepProperties>> {
        if fns.is_empty() {
            return Ok(None);
        }
        let p = self.p;
        let names = fns.iter().map(|f| p.fns[f.index()].name.clone()).collect();
        if let [f] = fns {
            let (entry, _) = self.predicate(*f, &[Src::Cur, Src::Next])?;
            return Ok(Some(StepProperties { entry, names, index: None }));
        }
        self.start_unrolling();
        let at = self.label();
        self.place(at);
        let memo = self.begin_cur_memo(true);
        let done = self.label();
        let index = self.reg();
        let result = self.reg();
        for (i, f) in fns.iter().enumerate() {
            let func = &p.fns[f.index()];
            self.span = func.span;
            // Set before evaluation so a runtime error also names the right property.
            self.emit(Inst::Const { dst: index, w: Word::int(i as i32) });
            let mut scope = Scope::new(func.locals.len());
            scope.set(LocalId(0), Bind::State(Src::Cur));
            scope.set(LocalId(1), Bind::State(Src::Next));
            let src = self.expr(&func.body, &mut scope)?;
            self.emit(Inst::Move { dst: result, src });
            if i + 1 < fns.len() {
                self.emit(Inst::Test { cond: result, when: false, to: done });
            }
            self.check_size()?;
        }
        self.place(done);
        self.emit(Inst::Ret);
        self.end_cur_memo(memo)?;
        self.check_size()?;
        Ok(Some(StepProperties { entry: Entry { at, result }, names, index: Some(index) }))
    }

    /// A check on the state, or on a step: `self`, and `next`, read the fields of `srcs`.
    /// A predicate's code, and the fields of the state it reads: all of them for one on a
    /// step.
    fn predicate(&mut self, f: FnId, srcs: &[Src]) -> R<(Entry, Fields)> {
        self.predicate_body(f, srcs, &self.p.fns[f.index()].body)
    }

    fn predicate_body(&mut self, f: FnId, srcs: &[Src], body: &Expr) -> R<(Entry, Fields)> {
        self.start_unrolling();
        let p = self.p;
        let func = &p.fns[f.index()];
        self.span = func.span;
        let at = self.label();
        self.place(at);
        let memo = self.begin_cur_memo(srcs.contains(&Src::Next));
        let mut scope = Scope::new(func.locals.len());
        for (i, src) in srcs.iter().enumerate() {
            scope.set(LocalId(i as u32), Bind::State(*src));
        }
        self.reads = (srcs == [Src::Cur]).then_some(Fields::NONE);
        let result = self.expr(body, &mut scope)?;
        self.emit(Inst::Ret);
        self.end_cur_memo(memo)?;
        let reads = self.reads.take().unwrap_or(Fields::ALL);
        self.check_size()?;
        Ok((Entry { at, result }, reads))
    }

    /// Compiles `f`, whose first locals are the states `srcs` and whose next `extra` are
    /// arguments, for the liveness check to run with any arguments (RFD0006).
    fn parametric(&mut self, f: FnId, srcs: &[Src], extra: usize) -> R<Param> {
        self.start_unrolling();
        let p = self.p;
        let func = &p.fns[f.index()];
        self.span = func.span;
        let at = self.label();
        self.place(at);
        let mut scope = Scope::new(func.locals.len());
        for (i, src) in srcs.iter().enumerate() {
            scope.set(LocalId(i as u32), Bind::State(*src));
        }
        let params: Vec<Reg> = (0..extra)
            .map(|i| {
                let r = self.reg();
                scope.set(LocalId((srcs.len() + i) as u32), Bind::Reg(r));
                r
            })
            .collect();
        self.reads = None;
        let result = self.expr(&func.body, &mut scope)?;
        self.emit(Inst::Ret);
        self.check_size()?;
        Ok(Param { entry: Entry { at, result }, params })
    }

    /// Notes that the code reads field `i` of the state `src`, for the predicate being
    /// compiled. Every read of a state goes through here: a field loaded or built whole, or
    /// a key of a map field read from its slots.
    fn read(&mut self, src: Src, i: u32) {
        if let (Src::Cur, Some(reads)) = (src, &mut self.reads) {
            reads.0 |= Fields::of(i as usize).0;
        }
    }

    /// Compiles the subroutine functions called so far (recursive, or past `MAX_INLINED`),
    /// each into registers of its own.
    /// Returns true if `root` is recursive or transitively calls any recursive function.
    fn reaches_recursive(&self, root: FnId) -> bool {
        let mut seen = std::collections::HashSet::new();
        let mut fn_stack = vec![root];
        while let Some(fid) = fn_stack.pop() {
            if !seen.insert(fid) {
                continue;
            }
            let func = &self.p.fns[fid.index()];
            if func.recursive {
                return true;
            }
            func.body.visit(&mut |e| {
                if let ExprKind::Call(callee, _) = &e.kind {
                    fn_stack.push(*callee);
                }
            });
        }
        false
    }

    fn functions(&mut self) -> R<()> {
        let prev_in_fn = std::mem::replace(&mut self.in_fn, true);
        // With arms on, first the subroutines a step calls (`stepped`, which grows as they
        // are compiled), with arms; then the rest, which only checks and `init` call, without.
        let res = (|| {
            while let Some(i) = self.pending.iter().rposition(|f| self.stepped.contains(f)) {
                let f = self.pending.remove(i);
                self.function(f)?;
            }
            let arms = self.arms.take();
            while let Some(f) = self.pending.pop() {
                if let Err(e) = self.function(f) {
                    self.arms = arms;
                    return Err(e);
                }
            }
            self.arms = arms;
            Ok(())
        })();
        self.in_fn = prev_in_fn;
        res
    }

    fn function(&mut self, f: FnId) -> R<()> {
        let p = self.p;
        // A constant worked out while a loop is unrolled spends that entry's budget, and
        // unrolls nothing itself.
        if !self.in_const {
            self.start_unrolling();
        }
        {
            let func = &p.fns[f.index()];
            let index = self.fns[&f] as usize;
            let (regs, iters, builders) = (self.code.regs, self.code.iters, self.code.builders);
            let mut scope = Scope::new(func.locals.len());
            let params: Vec<Reg> = (0..func.params)
                .map(|i| {
                    let r = self.reg();
                    scope.set(LocalId(i), Bind::Reg(r));
                    r
                })
                .collect();
            self.span = func.span;
            let at = self.code.functions[index].at;
            self.place(at);
            let result = self.expr(&func.body, &mut scope)?;
            self.emit(Inst::RetFn { src: result });
            self.check_size()?;
            let code = &mut self.code;
            code.functions[index] = FnCode {
                at,
                params,
                regs: (regs, code.regs),
                iters: (iters, code.iters),
                builders: (builders, code.builders),
            };
        }
        Ok(())
    }

    // Steps.

    /// `s`. Lets, `require`s and `else if`s nest each in the last, as deep as a spec writes
    /// them, deeper than wasm's stack holds in some engines (RFD0011), so down a chain of them
    /// in a loop, to the code the recursion would emit. A `require` is an `if` whose `else`
    /// stops, and the chain goes on in its `then`; after an `else if`, in its `else`. The
    /// labels after the `if`s are placed at the chain's end, the last `if`'s first.
    fn step(&mut self, s: &Step, scope: &mut Scope, y: Yield) -> R<()> {
        let mut labels = Vec::new();
        let mut s = s;
        loop {
            // Pre-commit `enabled()` slicing: under `Yield::Flag` (enabledness / fairness /
            // guard coverage), once we reach a step proved total (cannot stop) and error-free,
            // it is guaranteed to yield a successor without executing its post-commit body.
            if self.rewrites
                && self.permuted.is_none()
                && let Yield::Flag { reg, mark, done } = y
                && self.p.step_is_total(s)
                && !self.hoist.step_can_fail(s)
            {
                self.emit(Inst::Const { dst: reg, w: Word::TRUE });
                self.emit(Inst::StackReset { src: mark });
                self.emit(Inst::Jump { to: done });
                break;
            }
            match s {
                Step::Let { local, value, then } => {
                    let depth = scope.depth(value);
                    let bind = if self.state_of(value, scope).is_some()
                        || self.state_field_of(value, scope).is_some()
                    {
                        self.bind_value(value, scope)?
                    } else {
                        match self.cache_level(value, depth) {
                            Some(level) => Bind::Reg(self.cached(value, scope, level)?),
                            None => self.bind_value(value, scope)?,
                        }
                    };
                    scope.set_at(*local, bind, depth);
                    s = then;
                }
                Step::If { cond, then, otherwise } => {
                    let c = match self.cache_level(cond, scope.depth(cond)) {
                        Some(level) => self.cached(cond, scope, level)?,
                        None => self.expr(cond, scope)?,
                    };
                    let (other, end) = (self.label(), self.label());
                    self.emit(Inst::Test { cond: c, when: false, to: other });
                    if matches!(**otherwise, Step::Stop) {
                        // A `require`: its guard, not a decision.
                        labels.extend([end, other]);
                        s = then;
                    } else {
                        self.hit(cond.span, crate::report::ArmKind::If, 0, 2);
                        self.step(then, scope, y)?;
                        self.emit(Inst::Jump { to: end });
                        self.place(other);
                        self.hit(cond.span, crate::report::ArmKind::If, 1, 2);
                        labels.push(end);
                        s = otherwise;
                    }
                }
                _ => {
                    self.step_one(s, scope, y)?;
                    break;
                }
            }
        }
        for label in labels.into_iter().rev() {
            self.place(label);
        }
        Ok(())
    }

    /// `s`, but for a `let` or an `if`, which [`Compiler::step`] takes.
    fn step_one(&mut self, s: &Step, scope: &mut Scope, y: Yield) -> R<()> {
        match s {
            Step::Let { .. } | Step::If { .. } => unreachable!("`step` takes lets and ifs"),
            Step::Yield(e) => self.yield_state(e, scope, y),
            Step::Stop => Ok(()),
            Step::OneOf { local, domain, then } if self.splits => {
                let nested = self.has_choice(then);
                let it = self.code.iters;
                let defer_map = matches!(y, Yield::Emit)
                    && matches!(domain, Domain::Set(s) if matches!(s.kind, ExprKind::Builtin(Builtin::Maps, _)))
                    && only_stored_in_slotted_fields(then, *local, &self.code.layout);
                self.each_bind(domain, scope, Some((it, nested)), defer_map, |c, scope, bind| {
                    c.loops.push(it);
                    scope.set_at(*local, bind, c.loops.len() as u32);
                    c.step(then, scope, y)?;
                    c.loops.pop();
                    Ok(())
                })
            }
            Step::OneOf { local, domain, then } => {
                if self.rewrites
                    && !self.splits
                    && let Domain::Set(set_expr) = domain
                    && let ExprKind::Builtin(Builtin::Subsets, sub_args) = &set_expr.kind
                    && let Some(compiled) = self.try_bounded_subsets_step(
                        *local,
                        &sub_args[0],
                        set_expr.span,
                        then,
                        scope,
                        y,
                    )?
                {
                    let () = compiled;
                    return Ok(());
                }
                let it = self.code.iters;
                let defer_map = matches!(y, Yield::Emit)
                    && matches!(domain, Domain::Set(s) if matches!(s.kind, ExprKind::Builtin(Builtin::Maps, _)))
                    && only_stored_in_slotted_fields(then, *local, &self.code.layout);
                self.each_bind(domain, scope, None, defer_map, |c, scope, bind| {
                    c.loops.push(it);
                    scope.set_at(*local, bind, c.loops.len() as u32);
                    c.region(|c| c.step(then, scope, y))?;
                    c.loops.pop();
                    Ok(())
                })
            }
            Step::Random { local, domain, outcome } => {
                let it = self.code.iters;
                self.each(domain, scope, |c, scope, elem| {
                    c.loops.push(it);
                    scope.set_at(*local, Bind::Reg(elem), c.loops.len() as u32);
                    // The loop body is compiled once and allocates one Emitted.site.
                    // Replay uses this site for the arm, not the enclosing action ID.
                    c.yield_state(outcome, scope, y)?;
                    c.loops.pop();
                    Ok(())
                })
            }
            Step::Any(branches) => {
                for b in branches {
                    self.region(|c| c.step(b, scope, y))?;
                }
                Ok(())
            }
            Step::Match { scrutinee, arms } => {
                let v = self.expr(scrutinee, scope)?;
                let end = self.label();
                let of = arms.len() as u32;
                for (i, (pattern, arm)) in arms.iter().enumerate() {
                    let next = self.label();
                    self.pattern(pattern, v, scrutinee.ty, scope, next)?;
                    self.hit(scrutinee.span, crate::report::ArmKind::Match, i as u32, of);
                    self.step(arm, scope, y)?;
                    self.emit(Inst::Jump { to: end });
                    self.place(next);
                }
                let saved = std::mem::replace(&mut self.span, scrutinee.span);
                self.fail("no arm of the match matched", ErrorKind::Undefined);
                self.span = saved;
                self.place(end);
                Ok(())
            }
            Step::Bind { local, action, args, then } => {
                self.bind_action(*local, *action, args, then, scope, y)
            }
        }
    }

    /// Algebraic powerset tightening for `any r in D.subsets() { require r <= hi; require lo <= r; ... }`.
    /// Shrinks `D` to `D' = D & hi` (and if lower bounds `lo` exist, checks `lo <= D'`, streams
    /// `delta in (D' - lo).subsets()`, and sets `r = lo | delta`). Returns `Ok(Some(()))` if applied.
    fn try_bounded_subsets_step(
        &mut self,
        local: LocalId,
        dom_expr: &Expr,
        subsets_span: Span,
        then: &Step,
        scope: &mut Scope,
        y: Yield,
    ) -> R<Option<()>> {
        fn expr_uses_local(e: &Expr, target: LocalId) -> bool {
            let mut found = false;
            e.visit(&mut |n| {
                if matches!(n.kind, ExprKind::Local(l) if l == target) {
                    found = true;
                }
            });
            found
        }
        fn collect_bounds<'e>(
            cond: &'e Expr,
            target: LocalId,
            upper: &mut Vec<&'e Expr>,
            lower: &mut Vec<&'e Expr>,
        ) -> bool {
            match &cond.kind {
                ExprKind::Binary(BinOp::And, a, b) => {
                    let ok_a = collect_bounds(a, target, upper, lower);
                    let ok_b = collect_bounds(b, target, upper, lower);
                    ok_a && ok_b
                }
                ExprKind::Binary(BinOp::Subset, a, b) => {
                    if matches!(a.kind, ExprKind::Local(l) if l == target)
                        && !expr_uses_local(b, target)
                    {
                        upper.push(b);
                        true
                    } else if matches!(b.kind, ExprKind::Local(l) if l == target)
                        && !expr_uses_local(a, target)
                    {
                        lower.push(a);
                        true
                    } else {
                        false
                    }
                }
                _ => false,
            }
        }
        let mut upper = Vec::new();
        let mut lower = Vec::new();
        let mut cur = then;
        while let Step::If { cond, then: next, otherwise } = cur
            && matches!(otherwise.as_ref(), Step::Stop)
        {
            let u0 = upper.len();
            let l0 = lower.len();
            if collect_bounds(cond, local, &mut upper, &mut lower) {
                cur = next;
            } else {
                upper.truncate(u0);
                lower.truncate(l0);
                break;
            }
        }
        if upper.is_empty() && lower.is_empty() {
            return Ok(None);
        }
        let mut d = self.expr(dom_expr, scope)?;
        for hi in upper {
            let hi_r = self.expr(hi, scope)?;
            d = self.op2(Op2::Intersect, d, hi_r);
        }
        let mut lo_reg: Option<Reg> = None;
        for lo in lower {
            let r = self.expr(lo, scope)?;
            lo_reg = Some(match lo_reg {
                Some(prev) => self.op2(Op2::Union, prev, r),
                None => r,
            });
        }
        let skip_all = self.label();
        let stream_src = if let Some(lo) = lo_reg {
            let ok = self.op2(Op2::Subset, lo, d);
            self.emit(Inst::Test { cond: ok, when: false, to: skip_all });
            self.op2(Op2::Diff, d, lo)
        } else {
            d
        };
        let it = self.code.iters;
        self.code.iters += 1;
        let outer = std::mem::replace(&mut self.span, subsets_span);
        self.emit(Inst::IterSubsets { it, src: stream_src });
        self.span = outer;
        let (top, done) = (self.label(), self.label());
        let raw = self.reg();
        self.place(top);
        self.emit(Inst::IterNext { it, dst: raw, done });
        let sub = self.op2(Op2::SubsetAt, stream_src, raw);
        let elem = match lo_reg {
            Some(lo) => self.op2(Op2::Union, lo, sub),
            None => sub,
        };
        self.loops.push(it);
        scope.set_at(local, Bind::Reg(elem), self.loops.len() as u32);
        self.step(cur, scope, y)?;
        self.loops.pop();
        self.emit(Inst::Jump { to: top });
        self.place(done);
        self.place(skip_all);
        Ok(Some(()))
    }

    /// The body of action `id`, with what can leave its loops moved out of them.
    fn body(&mut self, id: ActionId) -> Rc<Step> {
        if let Some(body) = self.bodies.0.get(&id) {
            return body.clone();
        }
        let body = if self.rewrites {
            Rc::new(self.hoist.step(&self.p.actions[id.index()].body))
        } else {
            Rc::new(self.p.actions[id.index()].body.clone())
        };
        self.bodies.0.insert(id, body.clone());
        body
    }

    /// The loop that `e`, of depth `depth`, is computed once in each time it starts, if it is
    /// worth it: the outermost loop around the code whose iterations don't change `e`.
    fn cache_level(&self, e: &Expr, depth: u32) -> Option<usize> {
        (self.rewrites && (depth as usize) < self.loops.len() && costly(e))
            .then_some(depth as usize)
    }

    /// Compiles `e` to be computed once each time the loop at `level` starts. Each evaluation
    /// gives the value `e` would have, since none of the loop's iterations change what it
    /// reads; evaluations stay where they were, so an error is still where it was.
    fn cached(&mut self, e: &Expr, scope: &mut Scope, level: usize) -> R<Reg> {
        let it = self.loops[level];
        let (dst, epoch, have) = (self.reg(), self.reg(), self.label());
        self.emit(Inst::Cached { epoch, it, to: have });
        let src = self.expr(e, scope)?;
        self.emit(Inst::Cache { dst, src, epoch, it });
        self.place(have);
        Ok(dst)
    }

    /// Whether `step` holds a choice of `init`'s that can be split: a `one_of`, here or in
    /// an action it calls.
    fn has_choice(&self, step: &Step) -> bool {
        // The steps still to look in, on a stack: lets, `require`s and `else if`s nest as deep
        // as a spec writes them.
        let mut todo = vec![step];
        while let Some(step) = todo.pop() {
            match step {
                Step::Yield(_) | Step::Stop => {}
                Step::OneOf { .. } => return true,
                Step::Random { .. } => {} // Valid only in next, which is not split.
                Step::Let { then, .. } => todo.push(then),
                Step::Any(branches) => todo.extend(branches),
                Step::If { then, otherwise, .. } => todo.extend([&**then, &**otherwise]),
                Step::Match { arms, .. } => todo.extend(arms.iter().map(|(_, arm)| arm)),
                // Actions don't recurse (spock_ir validates it), so this ends.
                Step::Bind { action, then, .. } => {
                    todo.extend([&self.p.actions[action.index()].body, &**then]);
                }
            }
        }
        false
    }

    /// `then` with `local` bound to each successor of `action(args)`. With goals gated, a
    /// goal action's bind is skipped once its gate is closed: the gate lists the actions of
    /// the steps the bind can make, which are the sites compiled inside it.
    fn bind_action(
        &mut self,
        local: LocalId,
        action: ActionId,
        args: &[Expr],
        then: &Step,
        scope: &mut Scope,
        y: Yield,
    ) -> R<()> {
        let gated = self.gates.is_some_and(|base| action.index() >= base) && !self.in_const;
        if !gated {
            return self.bind_action_ungated(local, action, args, then, scope, y);
        }
        let mut can_fail =
            args.iter().any(|a| self.hoist.can_fail(a)) || self.hoist.step_can_fail(then);
        if !can_fail {
            let body = self.body(action);
            can_fail = self.hoist.step_can_fail(&body);
        }
        let (gate, past) = (self.code.gates.len() as u32, self.label());
        self.code.gates.push(Vec::new());
        self.code.closed.push(std::sync::atomic::AtomicBool::new(false));
        self.code.gate_sites.push((0, 0));
        self.code.gate_fallible.push(can_fail);
        self.emit(Inst::Gate { gate, to: past });
        let first = self.code.sites.len();
        self.bind_action_ungated(local, action, args, then, scope, y)?;
        let mut actions: Vec<u32> = self.code.sites[first..].iter().map(|s| s.action).collect();
        actions.sort_unstable();
        actions.dedup();
        self.code.gates[gate as usize] = actions;
        self.code.gate_sites[gate as usize] = (first as u32, self.code.sites.len() as u32);
        self.place(past);
        Ok(())
    }

    fn bind_action_ungated(
        &mut self,
        local: LocalId,
        action: ActionId,
        args: &[Expr],
        then: &Step,
        scope: &mut Scope,
        y: Yield,
    ) -> R<()> {
        let p = self.p;
        let a = &p.actions[action.index()];
        if self.actions.iter().any(|f| f.action == action) {
            return Err(Error::new(format!("the action {} calls itself", a.name)).at(a.span));
        }
        let mut inner = Scope::new(a.locals.len());
        let mut binds = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate() {
            let bind = match self.bind_value(arg, scope)? {
                Bind::StateField(Src::Next, f) => Bind::Reg(self.load_field(Src::Next, f)),
                other => other,
            };
            inner.set_at(LocalId(i as u32), bind, scope.depth(arg));
            binds.push(bind);
        }
        // In the log action a chain of calls is the line's steps, one per call. An action it
        // calls that chains calls would make them one step of its own: a chain means what it
        // says only where the log action writes it, so it is refused anywhere else.
        if self.log_naming
            && let Some((first, then_action)) = chained(&self.body(action))
        {
            let name = |id: ActionId| p.actions[id.index()].name.as_str();
            let message = format!(
                "{} steps by {} from the state {} gave, and the log action reaches it: a \
                 line's chain of steps is written in the log action itself, where each call is \
                 one of the line's steps",
                a.name,
                name(then_action),
                name(first)
            );
            return Err(Error::new(message).at(a.span));
        }
        let tail =
            matches!(then, Step::Yield(Expr { kind: ExprKind::Local(l), .. }) if *l == local);
        // A frame that names has the current state as `self`, so a call on `self` is one whose
        // `self` is the current state. Only a tail call can name: any other yields into
        // `then`, which is compiled outside its frame.
        let on_self = match a.locals.first().is_some_and(|l| l.name == "self") {
            true => matches!(binds.remove(0), Bind::State(Src::Cur)),
            false => true,
        };
        // In the log action, its own calls are the line's steps: the first on `self`, each
        // after it on the state the one before gave (RFD0008 slice 2, phase B).
        let line_step = self.log_naming
            && self.actions.len() == 1
            && (on_self
                || args.first().is_some_and(
                    |a| matches!(a.kind, ExprKind::Local(l) if self.bound_calls.contains_key(&l)),
                ));
        let names = line_step || (on_self && self.actions.last().is_some_and(|f| f.names));
        // Each names the step it makes, even when the log action binds its successor and
        // yields it after a `require` (#45).
        if line_step {
            self.bound_calls.insert(local, Frame { action, args: binds.clone(), names: true });
        }
        // A bound step that another call steps from is set aside as one of the line's steps
        // before the rest runs: the engine checks each one, and the witness shows it.
        let noted =
            line_step.then(|| self.bound_calls[&local].clone()).filter(|_| steps_from(then, local));
        let frame = Frame { action, args: binds, names };
        if tail {
            self.actions.push(frame);
            let body = self.body(action);
            self.step(&body, &mut inner, y)?;
            self.actions.pop();
            return Ok(());
        }
        let reg = self.reg();
        let (rest, over) = (self.label(), self.label());
        self.emit(Inst::Jump { to: over });
        self.place(rest);
        scope.set(local, Bind::Reg(reg));
        if let Some(frame) = &noted {
            let ty = p.actions[self.actions[0].action.index()].locals[0].ty;
            let state = Expr { kind: ExprKind::Local(local), ty, span: self.span };
            self.note(&state, scope, frame)?;
        }
        self.step(then, scope, y)?;
        if noted.is_some() {
            self.emit(Inst::Unnote);
        }
        self.emit(Inst::Ret);
        self.place(over);
        self.actions.push(frame);
        let body = self.body(action);
        self.step(&body, &mut inner, Yield::Cont { reg, at: rest })?;
        self.actions.pop();
        Ok(())
    }

    fn yield_state(&mut self, e: &Expr, scope: &mut Scope, y: Yield) -> R<()> {
        let saved = std::mem::replace(&mut self.span, e.span);
        match y {
            Yield::Emit => {
                let mask = self.build_next(e, scope)?;
                let bound = match &e.kind {
                    ExprKind::Local(l) if self.log_naming => self.bound_calls.get(l).cloned(),
                    _ => None,
                };
                let namer = match bound {
                    Some(frame) => Some(frame),
                    // In the log action, the outermost call that names: the one it made.
                    None if self.log_naming => {
                        let mut naming = self.actions.iter().filter(|f| f.names);
                        let log = naming.next();
                        naming.next().or(log).cloned()
                    }
                    None => self.actions.iter().rev().find(|f| f.names).cloned(),
                };
                // The frames between the model's entry (`next`, `init`) and the namer that
                // also name: the actions a line may name the step by.
                let outer: Vec<Frame> = match self.log_naming {
                    true => Vec::new(),
                    false => {
                        let naming: Vec<&Frame> =
                            self.actions.iter().skip(1).filter(|f| f.names).collect();
                        naming[..naming.len().saturating_sub(1)]
                            .iter()
                            .map(|&f| f.clone())
                            .collect()
                    }
                };
                let Frame { action, args: binds, .. } = namer.expect("an action being compiled");
                let site = self.site(action, &binds, &outer);
                self.emit(Inst::Emit { mask, site });
            }
            Yield::Cont { reg, at } => {
                let v = self.expr(e, scope)?;
                self.emit(Inst::Move { dst: reg, src: v });
                self.emit(Inst::Call { to: at });
            }
            Yield::Flag { reg, mark, done } => {
                // The successor must exist, so it is computed: an error in it is an error. It
                // is built as a value, since `enabled` can run while a state is being built.
                // The current state exists already: an action that yields its `self`
                // unchanged, as `--cover guards`' goal steps do, would otherwise store a copy
                // of every state it's enabled in.
                // Otherwise, enabled discards the successor: copying an unbuilt state would
                // mark every field as read. Direct field replacements cannot fail,
                // but their values can, so evaluate them all in order. Indexed paths
                // still need the full update for bounds checks.
                if self.state_of(e, scope) == Some(Src::Cur) {
                    // Already valid; avoid storing a copy of `self`.
                } else if self.rewrites
                    && let ExprKind::Update { base, updates } = &e.kind
                    && self.state_of(base, scope).is_some()
                    && updates.iter().all(|(p, _)| matches!(p.as_slice(), [PathStep::Field(_)]))
                {
                    for (_, value) in updates {
                        self.expr(value, scope)?;
                    }
                } else {
                    self.expr(e, scope)?;
                }
                self.emit(Inst::Const { dst: reg, w: Word::TRUE });
                // Under a symmetry the action's other choices run too, as `all` and `any`
                // do (`atom_ordered`): stopping at the first successor, in an order that
                // compares atoms, would make whether a state errors depend on their names.
                if self.permuted.is_none() {
                    self.emit(Inst::StackReset { src: mark });
                    self.emit(Inst::Jump { to: done });
                }
            }
        }
        self.span = saved;
        Ok(())
    }

    /// Builds the state `e` as the next state, and returns the mask of the slots it leaves
    /// to be copied from the current state.
    fn build_next(&mut self, e: &Expr, scope: &mut Scope) -> R<u32> {
        self.emit(Inst::Fresh);
        let fields = self.next_fields(e, scope)?;
        let mut copied = Vec::new();
        for (i, write) in fields.into_iter().enumerate() {
            let layout = &self.code.layout;
            let (f, width) = (layout.fields[i], layout.width(i) as u32);
            let field = i as u32;
            match write {
                Write::Copy => copied.extend(f.slot..f.slot + width),
                Write::Reg(src) if f.keys.is_some() => self.emit(Inst::StoreField { field, src }),
                Write::Reg(src) => self.emit(Inst::StoreNext { var: f.slot, src }),
                Write::MapAt { keys, vals, idx } => {
                    self.emit(Inst::StoreMapAt { field, keys, vals, idx })
                }
                Write::Done => {}
            }
        }
        Ok(self.mask(copied))
    }

    /// Materializes action arguments into `Arg`s for a `Site`.
    fn site_args(&mut self, binds: &[Bind]) -> Vec<Arg> {
        binds
            .iter()
            .map(|bind| match bind {
                Bind::Reg(reg) => Arg::Reg(*reg),
                Bind::State(Src::Cur) => Arg::Cur,
                Bind::State(Src::Next) => Arg::Next,
                Bind::StateField(src, field) => Arg::Reg(self.load_field(*src, *field)),
                Bind::MapAt { .. } | Bind::MapCall(..) => {
                    unreachable!("action arguments are materialized")
                }
            })
            .collect()
    }

    /// The site of a step `action` takes with the arguments `binds`.
    fn site(&mut self, action: ActionId, binds: &[Bind], outer: &[Frame]) -> u32 {
        let args = self.site_args(binds);
        let outer = outer.iter().map(|f| (f.action.0, self.site_args(&f.args))).collect();
        self.code.sites.push(Site { action: action.0, args, outer });
        self.code.sites.len() as u32 - 1
    }

    /// Sets the state `e`, a step of a chained line that `frame` made, aside (`Inst::Note`).
    fn note(&mut self, e: &Expr, scope: &mut Scope, frame: &Frame) -> R<()> {
        let mask = self.build_next(e, scope)?;
        let site = self.site(frame.action, &frame.args, &[]);
        self.emit(Inst::Note { mask, site });
        Ok(())
    }

    /// How the next state gets each field of the yielded state `e`. A key of a map field
    /// with a slot per key is written into the next state at once.
    fn next_fields(&mut self, e: &Expr, scope: &mut Scope) -> R<Vec<Write>> {
        let p = self.p;
        let n = p.state_fields().len();
        if self.state_of(e, scope) == Some(Src::Cur) {
            return Ok(vec![Write::Copy; n]);
        }
        match &e.kind {
            ExprKind::Struct(_, fields) => {
                fields.iter().enumerate().map(|(i, f)| self.field_write(i, f, scope)).collect()
            }
            ExprKind::Update { base, updates } if self.state_of(base, scope) == Some(Src::Cur) => {
                let mut fields = vec![Write::Copy; n];
                for (path, value) in updates {
                    let Some((PathStep::Field(i), rest)) = path.split_first() else {
                        return Err(self.error("an update of the state that doesn't name a field"));
                    };
                    let i = *i as usize;
                    if rest.is_empty() {
                        if self.rewrites && self.try_slot_update(i, &mut fields[i], value, scope)? {
                            continue;
                        }
                        fields[i] = self.field_write(i, value, scope)?;
                        continue;
                    }
                    let ty = p.state_fields()[i].ty;
                    if let (Some(_), Some((PathStep::Index(key), rest)), Type::Map(_, vty)) =
                        (self.code.layout.fields[i].keys, rest.split_first(), p.ty(ty))
                    {
                        self.start_field(i, &mut fields[i]);
                        let field = i as u32;
                        let key = self.expr(key, scope)?;
                        let src = if rest.is_empty() {
                            self.expr(value, scope)?
                        } else {
                            let entry = self.reg();
                            self.emit(Inst::GetSlot { dst: entry, src: Src::Next, field, key });
                            self.update_path(entry, *vty, rest, value, scope)?
                        };
                        self.emit(Inst::PutSlot { field, key, src });
                        continue;
                    }
                    let current = match fields[i] {
                        Write::Reg(r) => r,
                        Write::MapAt { keys, vals, idx } => {
                            let dst = self.reg();
                            self.emit(Inst::Op3 { op: Op3::MapAt, dst, a: keys, b: vals, c: idx });
                            dst
                        }
                        Write::Copy => self.load_field(Src::Cur, i as u32),
                        Write::Done => self.load_field(Src::Next, i as u32),
                    };
                    fields[i] = Write::Reg(self.update_path(current, ty, rest, value, scope)?);
                }
                Ok(fields)
            }
            _ => {
                let v = self.expr(e, scope)?;
                Ok((0..n)
                    .map(|i| {
                        let dst = self.reg();
                        self.emit(Inst::Field { dst, src: v, index: i as u32 });
                        Write::Reg(dst)
                    })
                    .collect())
            }
        }
    }

    /// Before a key of the map field `i` is written into the next state: the field's slots
    /// there, copied from the current state or laid out from a value assigned to it before.
    fn start_field(&mut self, i: usize, write: &mut Write) {
        let field = i as u32;
        match *write {
            Write::Copy => self.emit(Inst::CopyField { field }),
            Write::Reg(src) => self.emit(Inst::StoreField { field, src }),
            Write::MapAt { keys, vals, idx } => {
                self.emit(Inst::StoreMapAt { field, keys, vals, idx })
            }
            Write::Done => {}
        }
        *write = Write::Done;
    }

    fn field_write(&mut self, i: usize, e: &Expr, scope: &mut Scope) -> R<Write> {
        if self.state_field_of(e, scope) == Some((Src::Cur, i as u32)) {
            return Ok(Write::Copy);
        }
        if self.code.layout.fields[i].keys.is_some()
            && let ExprKind::Local(l) = e.kind
            && let Some(Bind::MapAt { keys, vals, idx }) = scope.locals[l.index()]
        {
            return Ok(Write::MapAt { keys, vals, idx });
        }
        Ok(Write::Reg(self.expr(e, scope)?))
    }

    /// Returns whether `e` is a chain of `Map::update` / `let` / `if` / non-recursive helper
    /// calls rooted at `active_src`'s slotted map field `i` (so it can be emitted in-place with
    /// `CopyField` + `PutSlot` and zero heap map allocation).
    fn can_slot_update(
        &self,
        i: usize,
        e: &Expr,
        scope: &Scope,
        active_src: Src,
        depth: usize,
    ) -> bool {
        if depth > 8 {
            return false;
        }
        if self.state_field_of(e, scope) == Some((active_src, i as u32)) {
            return true;
        }
        match &e.kind {
            ExprKind::Update { base, updates } => {
                !updates.is_empty()
                    && updates
                        .iter()
                        .all(|(path, _)| matches!(path.first(), Some(PathStep::Index(_))))
                    && self.can_slot_update(i, base, scope, active_src, depth + 1)
            }
            ExprKind::Let { local, value, body } => {
                if self.can_slot_update(i, value, scope, active_src, depth + 1) {
                    let mut inner = scope.clone();
                    inner.set(*local, Bind::StateField(Src::Next, i as u32));
                    self.can_slot_update(i, body, &inner, Src::Next, depth + 1)
                } else {
                    let mut inner = scope.clone();
                    inner.locals[local.index()] = None;
                    self.can_slot_update(i, body, &inner, active_src, depth + 1)
                }
            }
            ExprKind::If { then, otherwise, .. } => {
                self.can_slot_update(i, then, scope, active_src, depth + 1)
                    && self.can_slot_update(i, otherwise, scope, active_src, depth + 1)
            }
            ExprKind::Call(f, args) => {
                let func = &self.p.fns[f.index()];
                if func.recursive || self.inlined + depth >= MAX_INLINED {
                    return false;
                }
                let mut inner = Scope::new(func.locals.len());
                let mut has_target = false;
                for (idx, arg) in args.iter().enumerate() {
                    if let Some((src, fidx)) = self.state_field_of(arg, scope) {
                        if src == active_src && fidx == i as u32 {
                            has_target = true;
                        }
                        inner.set(LocalId(idx as u32), Bind::StateField(src, fidx));
                    } else if let Some(src) = self.state_of(arg, scope) {
                        if src == active_src {
                            has_target = true;
                        }
                        inner.set(LocalId(idx as u32), Bind::State(src));
                    }
                }
                has_target && self.can_slot_update(i, &func.body, &inner, active_src, depth + 1)
            }
            _ => false,
        }
    }

    /// Emits an in-place slotted map update for state field `i` if `e` is rooted at
    /// `StateField(Src::Cur, i)`. Returns `true` if handled in place.
    fn try_slot_update(
        &mut self,
        i: usize,
        write: &mut Write,
        e: &Expr,
        scope: &mut Scope,
    ) -> R<bool> {
        if self.code.layout.fields[i].keys.is_none() || !matches!(*write, Write::Copy) {
            return Ok(false);
        }
        if !self.can_slot_update(i, e, scope, Src::Cur, 0) {
            return Ok(false);
        }
        self.emit_slot_update(i, write, e, scope, Src::Cur, 0)?;
        Ok(true)
    }

    fn emit_slot_update(
        &mut self,
        i: usize,
        write: &mut Write,
        e: &Expr,
        scope: &mut Scope,
        active_src: Src,
        depth: usize,
    ) -> R<()> {
        if self.state_field_of(e, scope) == Some((active_src, i as u32)) {
            return Ok(());
        }
        match &e.kind {
            ExprKind::Update { base, updates } => {
                self.emit_slot_update(i, write, base, scope, active_src, depth + 1)?;
                let ty = self.p.state_fields()[i].ty;
                let Type::Map(_, vty) = *self.p.ty(ty) else {
                    unreachable!("slotted field is a map");
                };
                let field = i as u32;
                for (path, value) in updates {
                    let Some((PathStep::Index(key), rest)) = path.split_first() else {
                        unreachable!("checked by can_slot_update");
                    };
                    self.start_field(i, write);
                    let key = self.expr(key, scope)?;
                    let src = if rest.is_empty() {
                        self.expr(value, scope)?
                    } else {
                        let entry = self.reg();
                        self.emit(Inst::GetSlot { dst: entry, src: Src::Next, field, key });
                        self.update_path(entry, vty, rest, value, scope)?
                    };
                    self.emit(Inst::PutSlot { field, key, src });
                }
                Ok(())
            }
            ExprKind::Let { local, value, body } => {
                if self.can_slot_update(i, value, scope, active_src, depth + 1) {
                    self.start_field(i, write);
                    self.emit_slot_update(i, write, value, scope, active_src, depth + 1)?;
                    let mut inner = scope.clone();
                    inner.set(*local, Bind::StateField(Src::Next, i as u32));
                    self.emit_slot_update(i, write, body, &mut inner, Src::Next, depth + 1)
                } else {
                    let bind = self.bind_value(value, scope)?;
                    let mut inner = scope.clone();
                    inner.set(*local, bind);
                    self.emit_slot_update(i, write, body, &mut inner, active_src, depth + 1)
                }
            }
            ExprKind::If { cond, then, otherwise } => {
                self.start_field(i, write);
                let c = self.expr(cond, scope)?;
                let else_l = self.label();
                let done = self.label();
                self.emit(Inst::Test { cond: c, when: false, to: else_l });
                let mut then_scope = scope.clone();
                self.emit_slot_update(i, write, then, &mut then_scope, active_src, depth + 1)?;
                self.emit(Inst::Jump { to: done });
                self.place(else_l);
                let mut else_scope = scope.clone();
                self.emit_slot_update(i, write, otherwise, &mut else_scope, active_src, depth + 1)?;
                self.place(done);
                Ok(())
            }
            ExprKind::Call(f, args) => {
                let func = &self.p.fns[f.index()];
                let mut inner = Scope::new(func.locals.len());
                for (idx, arg) in args.iter().enumerate() {
                    let bind = self.bind_value(arg, scope)?;
                    inner.set(LocalId(idx as u32), bind);
                }
                self.inlined += 1;
                let res =
                    self.emit_slot_update(i, write, &func.body, &mut inner, active_src, depth + 1);
                self.inlined -= 1;
                res
            }
            _ => unreachable!("checked by can_slot_update"),
        }
    }

    /// Field `i` of an unbuilt state, as a value: a map with a slot per key is built.
    fn load_field(&mut self, src: Src, i: u32) -> Reg {
        self.read(src, i);
        let dst = self.reg();
        let f = self.code.layout.fields[i as usize];
        self.emit(match (f.keys, src) {
            (Some(_), _) => Inst::LoadField { dst, src, field: i },
            (None, Src::Cur) => Inst::LoadCur { dst, var: f.slot },
            (None, Src::Next) => Inst::LoadNext { dst, var: f.slot },
        });
        dst
    }

    /// The unbuilt state and field index that `e` aliases, if any.
    fn state_field_of(&self, e: &Expr, scope: &Scope) -> Option<(Src, u32)> {
        match &e.kind {
            ExprKind::Field(base, i) => Some((self.state_of(base, scope)?, *i)),
            ExprKind::Local(l) => match scope.locals[l.index()] {
                Some(Bind::StateField(src, i)) => Some((src, i)),
                _ => None,
            },
            _ => None,
        }
    }

    /// The unbuilt state and the field that `e` reads, if it is a map with a slot per key.
    fn map_field_of(&self, e: &Expr, scope: &Scope) -> Option<(Src, u32)> {
        let (src, i) = self.state_field_of(e, scope)?;
        self.code.layout.fields[i as usize].keys.map(|_| (src, i))
    }

    // Expressions.

    /// What a `let` or an argument binds: a state or a state field stays unbuilt if it is one.
    fn bind_value(&mut self, e: &Expr, scope: &mut Scope) -> R<Bind> {
        if let Some(src) = self.state_of(e, scope) {
            return Ok(Bind::State(src));
        }
        if let Some((src, i)) = self.state_field_of(e, scope) {
            return Ok(Bind::StateField(src, i));
        }
        Ok(Bind::Reg(self.expr(e, scope)?))
    }

    /// The state `e` reads its fields from, if it is a local bound to an unbuilt state.
    fn state_of(&self, e: &Expr, scope: &Scope) -> Option<Src> {
        match e.kind {
            ExprKind::Local(l) => match scope.locals[l.index()] {
                Some(Bind::State(src)) => Some(src),
                _ => None,
            },
            _ => None,
        }
    }

    /// Builds an unbuilt state, because the code uses it as a value.
    fn build_state(&mut self, src: Src) -> Reg {
        let n = self.p.state_fields().len();
        let b = self.builder();
        self.emit(Inst::BuildStart { b });
        for i in 0..n as u32 {
            let r = self.load_field(src, i);
            self.emit(Inst::BuildPush { b, src: r });
        }
        let dst = self.reg();
        self.emit(Inst::BuildFinish { b, dst, kind: Build::Tuple });
        dst
    }

    fn builder(&mut self) -> u32 {
        self.code.builders += 1;
        self.code.limited.push(None);
        self.code.builders - 1
    }

    /// A builder for what a comprehension over `domains` collects, a `kind`: limited to as
    /// many elements as the runtime builds unless one collection bounds its loops.
    fn collector<'d>(&mut self, kind: Build, domains: impl Iterator<Item = &'d Domain>) -> u32 {
        let b = self.builder();
        if unbounded(domains) {
            self.code.limited[b as usize] = Some(kind);
        }
        b
    }

    fn expr(&mut self, e: &Expr, scope: &mut Scope) -> R<Reg> {
        let saved = std::mem::replace(&mut self.span, e.span);
        let r = self.whole_expr(e, scope);
        self.span = saved;
        r
    }

    /// `e`, a `let` or an `if`. A block's lets nest each in the last, as an `if`'s `else if`s
    /// do, as deep as a spec writes them, deeper than wasm's stack holds in some engines
    /// (RFD0011), so down a chain of them in a loop, to the code the recursion would emit:
    /// each `if` moves its value into its register at the chain's end, the last `if` first.
    fn chain(&mut self, e: &Expr, scope: &mut Scope) -> R<Reg> {
        // Each `if` passed: its register, the label after it, and its span.
        let mut ifs = Vec::new();
        let outer = self.shared_len();
        let mut e = e;
        while matches!(e.kind, ExprKind::Let { .. } | ExprKind::If { .. }) {
            // As `expr` sets it for each expression it compiles. Neither is a literal.
            self.span = e.span;
            match &e.kind {
                ExprKind::Let { local, value, body } => {
                    let bind = self.bind_value(value, scope)?;
                    scope.set(*local, bind);
                    self.share_calls(Some(*local), scope);
                    e = body;
                }
                ExprKind::If { cond, then, otherwise } => {
                    let c = self.expr(cond, scope)?;
                    if let Some(cond) = self.known(c).and_then(Word::as_bool) {
                        e = if cond { then } else { otherwise };
                        continue;
                    }
                    let dst = self.reg();
                    let (other, end) = (self.label(), self.label());
                    self.emit(Inst::Test { cond: c, when: false, to: other });
                    self.hit(cond.span, crate::report::ArmKind::If, 0, 2);
                    let t = self.expr(then, scope)?;
                    self.emit(Inst::Move { dst, src: t });
                    self.emit(Inst::Jump { to: end });
                    self.place(other);
                    self.hit(cond.span, crate::report::ArmKind::If, 1, 2);
                    ifs.push((dst, end, e.span));
                    e = otherwise;
                }
                _ => unreachable!("only a `let` or an `if` is in the chain"),
            }
        }
        let mut value = self.expr(e, scope)?;
        self.unshare(outer);
        for (dst, end, span) in ifs.into_iter().rev() {
            self.span = span;
            self.emit(Inst::Move { dst, src: value });
            self.place(end);
            value = dst;
        }
        Ok(value)
    }

    fn expr_kind(&mut self, e: &Expr, scope: &mut Scope) -> R<Reg> {
        let p = self.p;
        if self.is_literal(e) {
            let w = self.literal(e);
            return Ok(self.konst(w));
        }
        if let Some(w) = self.known_value(e, scope) {
            return Ok(self.konst(w));
        }
        Ok(match &e.kind {
            ExprKind::Bool(b) => self.konst(Word::bool(*b)),
            ExprKind::Int(n) => {
                let w = self.heap.int(*n);
                self.konst(w)
            }
            ExprKind::BitVec(v) => {
                let w = self.heap.bitvec(*v);
                self.konst(w)
            }
            ExprKind::Float(v) => {
                let w = self.heap.float(*v);
                self.konst(w)
            }
            ExprKind::Rational(r) => {
                let w = self.heap.rational(*r);
                self.konst(w)
            }
            ExprKind::Char(c) => self.konst(Word::char(*c)),
            ExprKind::Str(s) => {
                let w = self.heap.string(s);
                self.konst(w)
            }
            ExprKind::Atom(ty, i) => self.konst(Word::atom(ty.0, *i)),
            ExprKind::Const(id) => self.konst(self.consts[id.index()]),
            ExprKind::Local(l) => match self.bound(scope, *l)? {
                Bind::Reg(r) => r,
                Bind::State(src) => self.build_state(src),
                Bind::StateField(src, i) => self.load_field(src, i),
                Bind::MapAt { keys, vals, idx } => {
                    let dst = self.reg();
                    self.emit(Inst::Op3 { op: Op3::MapAt, dst, a: keys, b: vals, c: idx });
                    dst
                }
                Bind::MapCall(f, src) => self.memoized(MemoKey::State(f, src)),
            },
            ExprKind::Field(base, i) => match self.state_of(base, scope) {
                Some(src) => self.load_field(src, *i),
                None => {
                    let src = self.expr(base, scope)?;
                    let dst = self.reg();
                    self.emit(Inst::Field { dst, src, index: *i });
                    dst
                }
            },
            ExprKind::Component(base, i) => {
                let src = self.expr(base, scope)?;
                let dst = self.reg();
                self.emit(Inst::Field { dst, src, index: *i });
                dst
            }
            ExprKind::Index(base, key)
                if let Some((src, field)) = self.map_field_of(base, scope) =>
            {
                let key = self.expr(key, scope)?;
                let dst = self.reg();
                self.read(src, field);
                self.emit(Inst::GetSlot { dst, src, field, key });
                dst
            }
            ExprKind::Index(base, key) => {
                if let Some(r) = self.index_unbuilt(base, key, scope)? {
                    return Ok(r);
                }
                let op = match p.ty(base.ty) {
                    Type::Map(..) => Op2::Get,
                    Type::Seq(_) => Op2::Index,
                    _ => return Err(self.error("indexing a value that isn't a map or a sequence")),
                };
                let (b, k) = (self.expr(base, scope)?, self.expr(key, scope)?);
                match self.fold_get(base.ty, b, k) {
                    Some(r) => r,
                    None => self.op2(op, b, k),
                }
            }
            ExprKind::Unary(op, a) => {
                let a = self.expr(a, scope)?;
                self.op1(
                    match op {
                        UnOp::Not => Op1::Not,
                        UnOp::Neg => Op1::Neg,
                    },
                    a,
                )
            }
            ExprKind::Binary(op, a, b) => self.binary(*op, a, b, scope)?,
            ExprKind::Builtin(b, args) => {
                if let Builtin::BitVec(op) = b {
                    op.check_types(p, args, e.ty).map_err(|why| self.error(why))?;
                }
                self.builtin(*b, args, e.ty, scope)?
            }
            ExprKind::Call(f, args) => self.call(*f, args, scope)?,
            ExprKind::If { .. } | ExprKind::Let { .. } => self.chain(e, scope)?,
            ExprKind::Match { scrutinee, arms } => {
                if self.rewrites
                    && self.arms.is_none()
                    && let Some(dst) = self.try_deforest_match(scrutinee, arms, scope)?
                {
                    dst
                } else {
                    let v = self.expr(scrutinee, scope)?;
                    let dst = self.reg();
                    let end = self.label();
                    let of = arms.len() as u32;
                    for (i, (pattern, arm)) in arms.iter().enumerate() {
                        let next = self.label();
                        self.pattern(pattern, v, scrutinee.ty, scope, next)?;
                        self.hit(scrutinee.span, crate::report::ArmKind::Match, i as u32, of);
                        let r = self.expr(arm, scope)?;
                        self.emit(Inst::Move { dst, src: r });
                        self.emit(Inst::Jump { to: end });
                        self.place(next);
                    }
                    self.fail("no arm of the match matched", ErrorKind::Undefined);
                    self.place(end);
                    dst
                }
            }
            ExprKind::Struct(_, fields) | ExprKind::Tuple(fields) => {
                self.build(Build::Tuple, None, fields, scope)?
            }
            ExprKind::Ctor(ty, i, fields) if fields.is_empty() => self.konst(Word::ctor(ty.0, *i)),
            ExprKind::Ctor(ty, i, fields) if fields.len() == 1 => {
                let c = self.konst(Word::ctor(ty.0, *i));
                let p = self.expr(&fields[0], scope)?;
                self.op2(Op2::Ctor1, c, p)
            }
            ExprKind::Ctor(ty, i, fields) => {
                self.build(Build::Data, Some(Word::ctor(ty.0, *i)), fields, scope)?
            }
            ExprKind::Set(items) => self.build(Build::Set, None, items, scope)?,
            ExprKind::Seq(items) => self.build(Build::Seq, None, items, scope)?,
            ExprKind::Map(pairs) => {
                let b = self.builder();
                self.emit(Inst::BuildStart { b });
                for (k, v) in pairs {
                    let k = self.expr(k, scope)?;
                    self.emit(Inst::BuildPush { b, src: k });
                    let v = self.expr(v, scope)?;
                    self.emit(Inst::BuildPush { b, src: v });
                }
                let dst = self.reg();
                self.emit(Inst::BuildFinish { b, dst, kind: Build::Map });
                dst
            }
            ExprKind::Update { base, updates } => {
                let mut v = self.expr(base, scope)?;
                for (path, value) in updates {
                    v = self.update_path(v, base.ty, path, value, scope)?;
                }
                v
            }
            ExprKind::Quant { exists, binders, body } => {
                let dst = self.fresh(Word::bool(!exists));
                let out = self.label();
                let exists = *exists;
                let every = binders.iter().any(|(_, d)| self.atom_ordered(d));
                // A domain is evaluated in full before the quantifier starts.
                // A failing body also observes the canonical order of a set.
                let ordered = self.hoist.can_fail(body);
                if every {
                    self.nest(binders, scope, &mut |c, scope| {
                        let b = c.expr(body, scope)?;
                        let skip = c.label();
                        // Over atoms of a permuted type it goes on to the end (`atom_ordered`).
                        c.emit(Inst::Test { cond: b, when: !exists, to: skip });
                        c.emit(Inst::Const { dst, w: Word::bool(exists) });
                        c.place(skip);
                        Ok(())
                    })?;
                } else {
                    let mut test = |c: &mut Self, scope: &mut Scope| {
                        let b = c.expr(body, scope)?;
                        let skip = c.label();
                        // `all` goes on while its body holds, `any` while it doesn't.
                        c.emit(Inst::Test { cond: b, when: !exists, to: skip });
                        c.emit(Inst::Const { dst, w: Word::bool(exists) });
                        c.emit(Inst::Jump { to: out });
                        c.place(skip);
                        Ok(())
                    };
                    if ordered {
                        self.nest(binders, scope, &mut test)?;
                    } else {
                        self.nest_unordered(binders, false, scope, &mut test)?;
                    }
                }
                self.place(out);
                dst
            }
            ExprKind::Choose { local, domain, body } if self.atom_ordered(domain) => {
                // The one match, with every element's condition evaluated (`atom_ordered`).
                // Which of several matches is least depends on the atoms' names, so a second
                // match stops the check, as the symmetric evaluator refuses it (RFD0007).
                let dst = self.reg();
                let have = self.fresh(Word::bool(false));
                let found = self.label();
                self.each(domain, scope, |c, scope, elem| {
                    scope.set(*local, Bind::Reg(elem));
                    let b = c.where_bound(*local, scope, |c, scope| c.expr(body, scope))?;
                    let (skip, first) = (c.label(), c.label());
                    c.emit(Inst::Test { cond: b, when: false, to: skip });
                    c.emit(Inst::Test { cond: have, when: false, to: first });
                    c.fail(TIE, ErrorKind::Internal);
                    c.place(first);
                    c.emit(Inst::Move { dst, src: elem });
                    c.emit(Inst::Const { dst: have, w: Word::bool(true) });
                    c.place(skip);
                    Ok(())
                })?;
                self.emit(Inst::Test { cond: have, when: true, to: found });
                self.fail(
                    "choose found no element for which its condition holds",
                    ErrorKind::Undefined,
                );
                self.place(found);
                dst
            }
            ExprKind::Choose { local, domain, body } => {
                // O(1) Min / Max recognition:
                // `choose x in S { all y in S { x <= y } }` -> `S.min()`
                // `choose x in S { all y in S { y <= x } }` -> `S.max()`
                if let Domain::Set(set_expr) = domain.as_ref()
                    && let Some(op1) = match_choose_extremum(*local, set_expr, body, self.p)
                {
                    let s = self.expr(set_expr, scope)?;
                    return Ok(self.op1(op1, s));
                }
                let dst = self.reg();
                let found = self.label();
                self.each(domain, scope, |c, scope, elem| {
                    scope.set(*local, Bind::Reg(elem));
                    let b = c.where_bound(*local, scope, |c, scope| c.expr(body, scope))?;
                    let skip = c.label();
                    c.emit(Inst::Test { cond: b, when: false, to: skip });
                    c.emit(Inst::Move { dst, src: elem });
                    c.emit(Inst::Jump { to: found });
                    c.place(skip);
                    Ok(())
                })?;
                self.fail(
                    "choose found no element for which its condition holds",
                    ErrorKind::Undefined,
                );
                self.place(found);
                dst
            }
            ExprKind::SetOf { binders, filter, value } => {
                if let Some(w) = self.fold(e, scope) {
                    return Ok(self.konst(w));
                }
                if self.rewrites
                    && let Some((r1, r2)) = match_rel_join_setof(binders, filter.as_deref(), value)
                {
                    let r1_reg = self.expr(r1, scope)?;
                    let dst = self.reg();
                    let empty_lbl = self.label();
                    let done_lbl = self.label();
                    let len = self.op1(Op1::Len, r1_reg);
                    let zero = self.reg();
                    self.emit(Inst::Const { dst: zero, w: Word::int(0) });
                    let is_empty = self.op2(Op2::Eq, len, zero);
                    self.emit(Inst::Test { cond: is_empty, when: true, to: empty_lbl });
                    let r2_reg = self.expr(r2, scope)?;
                    let joined = self.op2(Op2::RelJoin, r1_reg, r2_reg);
                    self.emit(Inst::Move { dst, src: joined });
                    self.emit(Inst::Jump { to: done_lbl });
                    self.place(empty_lbl);
                    self.emit(Inst::Move { dst, src: r1_reg });
                    self.place(done_lbl);
                    return Ok(dst);
                }
                if let Some(m) = self.rel_image(binders, filter.as_deref(), value) {
                    return self.emit_rel_image(m, scope);
                }
                self.collect(Build::Set, binders, filter.as_deref(), value, scope)?
            }
            ExprKind::SeqOf { binders, filter, value } => {
                // Its order would be the atoms' names' order, which a renaming changes.
                if binders.iter().any(|(_, d)| self.atom_ordered(d)) {
                    return Err(Error::new(SEQ_OF).at(e.span));
                }
                if let Some(w) = self.fold(e, scope) {
                    return Ok(self.konst(w));
                }
                self.collect(Build::Seq, binders, filter.as_deref(), value, scope)?
            }
            ExprKind::SumOf { binders, value } if self.permuted.is_some() => {
                self.sum_apart(binders, value, scope)?
            }
            ExprKind::SumOf { binders, value } => {
                let zero = self.heap.int(0);
                let dst = self.fresh(zero);
                self.nest(binders, scope, &mut |c, scope| {
                    let v = c.expr(value, scope)?;
                    let more = c.op2(Op2::Add, dst, v);
                    c.emit(Inst::Move { dst, src: more });
                    Ok(())
                })?;
                dst
            }
            ExprKind::MapOf { local, domain, value } => {
                if let Some(w) = self.fold(e, scope) {
                    return Ok(self.konst(w));
                }
                let b = self.collector(Build::SortedMap, std::iter::once(&**domain));
                self.emit(Inst::BuildStart { b });
                self.each_unrolled(domain, scope, |c, scope, elem| {
                    scope.set(*local, Bind::Reg(elem));
                    let v = c.where_bound(*local, scope, |c, scope| c.expr(value, scope))?;
                    c.emit(Inst::BuildPush { b, src: elem });
                    c.emit(Inst::BuildPush { b, src: v });
                    Ok(())
                })?;
                let dst = self.reg();
                // A domain is a set, iterated in order, so the keys come sorted and distinct.
                self.emit(Inst::BuildFinish { b, dst, kind: Build::SortedMap });
                dst
            }
            ExprKind::Enabled(action, args) => self.enabled(*action, args, scope)?,
        })
    }

    /// Whether `e`'s value needs no state, no local and nothing that can fail: integer
    /// arithmetic that doesn't overflow or divide by zero, and sets, sequences, tuples, structs
    /// and constructors of literals and constants, and ranges between known integers of at most
    /// `FOLD_MAX` of them. Such a value is built once, when compiling.
    fn is_literal(&self, e: &Expr) -> bool {
        let leaf = |e: &Expr| match &e.kind {
            ExprKind::Bool(_)
            | ExprKind::Int(_)
            | ExprKind::BitVec(_)
            | ExprKind::Float(_)
            | ExprKind::Rational(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::Atom(..) => true,
            ExprKind::Const(id) => id.index() < self.consts.len(),
            ExprKind::Ctor(_, _, fields) => fields.is_empty(),
            _ => false,
        };
        let all = |items: &[Expr]| items.iter().all(|item| leaf(item) || self.is_literal(item));
        match &e.kind {
            ExprKind::Unary(UnOp::Neg, _) | ExprKind::Binary(..) => self.known_int(e).is_some(),
            ExprKind::Set(items)
            | ExprKind::Seq(items)
            | ExprKind::Tuple(items)
            | ExprKind::Struct(_, items) => all(items),
            ExprKind::Ctor(_, _, fields) => !fields.is_empty() && all(fields),
            ExprKind::Builtin(Builtin::RangeSet, args) => {
                match (self.known_int(&args[0]), self.known_int(&args[1])) {
                    (Some(lo), Some(hi)) => hi < lo || (hi as i128 - lo as i128) < FOLD_MAX as i128,
                    _ => false,
                }
            }
            ExprKind::Builtin(Builtin::RangeSetExcl, args) => {
                match (self.known_int(&args[0]), self.known_int(&args[1])) {
                    (Some(lo), Some(hi)) => hi <= lo || hi.abs_diff(lo) <= FOLD_MAX as u64,
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// The integer `e` is, if it is a literal, a constant, or arithmetic on them that doesn't
    /// fail: what `Heap::arith` would give.
    fn known_int(&self, e: &Expr) -> Option<i64> {
        // `a + b + c` nests down its left side as deep as it is long, so down that side in a
        // loop (RFD0011). Each right operand on the way, so that a chain of unknowns, as
        // `self.x + self.y + ..`, gives up at its top.
        let mut rights = Vec::new();
        let mut left = e;
        while let ExprKind::Binary(op, a, b) = &left.kind {
            if !matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem) {
                return None;
            }
            rights.push((*op, self.known_int(b)?));
            left = a;
        }
        let mut x = match &left.kind {
            ExprKind::Int(n) => *n,
            ExprKind::Const(id) => self.consts.get(id.index())?.as_small()?,
            ExprKind::Unary(UnOp::Neg, a) => self.known_int(a)?.checked_neg()?,
            _ => return None,
        };
        for (op, y) in rights.into_iter().rev() {
            x = match op {
                BinOp::Add => x.checked_add(y),
                BinOp::Sub => x.checked_sub(y),
                BinOp::Mul => x.checked_mul(y),
                BinOp::Div => x.checked_div(y),
                BinOp::Rem => x.checked_rem(y),
                _ => unreachable!("arithmetic"),
            }?;
        }
        Some(x)
    }

    /// The value of `e`, a leaf or one for which `is_literal` holds.
    fn literal(&mut self, e: &Expr) -> Word {
        let all = |c: &mut Self, items: &[Expr]| -> Vec<Word> {
            items.iter().map(|item| c.literal(item)).collect()
        };
        match &e.kind {
            ExprKind::Bool(b) => Word::bool(*b),
            ExprKind::BitVec(v) => self.heap.bitvec(*v),
            ExprKind::Float(v) => self.heap.float(*v),
            ExprKind::Rational(r) => self.heap.rational(*r),
            ExprKind::Char(c) => Word::char(*c),
            ExprKind::Str(s) => self.heap.string(s),
            ExprKind::Atom(ty, i) => Word::atom(ty.0, *i),
            ExprKind::Const(id) => self.consts[id.index()],
            ExprKind::Int(_) | ExprKind::Unary(..) | ExprKind::Binary(..) => {
                let n = self.known_int(e).expect("a known integer");
                self.heap.int(n)
            }
            ExprKind::Ctor(ty, i, fields) if fields.is_empty() => Word::ctor(ty.0, *i),
            ExprKind::Ctor(ty, i, fields) => {
                let fields = all(self, fields);
                self.heap.data(Word::ctor(ty.0, *i), &fields)
            }
            ExprKind::Struct(_, fields) | ExprKind::Tuple(fields) => {
                let fields = all(self, fields);
                self.heap.tuple(&fields)
            }
            ExprKind::Set(items) => {
                let mut items = all(self, items);
                self.heap.set(&mut items)
            }
            ExprKind::Seq(items) => {
                let items = all(self, items);
                self.heap.seq(&items)
            }
            ExprKind::Builtin(Builtin::RangeSet, args) => {
                let (lo, hi) = (self.literal(&args[0]), self.literal(&args[1]));
                self.heap.range(lo, hi).expect("a range of at most FOLD_MAX integers")
            }
            ExprKind::Builtin(Builtin::RangeSetExcl, args) => {
                let (lo, hi) = (self.literal(&args[0]), self.literal(&args[1]));
                self.heap.range_excl(lo, hi).expect("a range of at most FOLD_MAX integers")
            }
            kind => unreachable!("not a literal: {kind:?}"),
        }
    }

    fn build(
        &mut self,
        kind: Build,
        first: Option<Word>,
        items: &[Expr],
        scope: &mut Scope,
    ) -> R<Reg> {
        let b = self.builder();
        self.emit(Inst::BuildStart { b });
        if let Some(w) = first {
            let r = self.konst(w);
            self.emit(Inst::BuildPush { b, src: r });
        }
        for item in items {
            let r = self.expr(item, scope)?;
            self.emit(Inst::BuildPush { b, src: r });
        }
        let dst = self.reg();
        self.emit(Inst::BuildFinish { b, dst, kind });
        Ok(dst)
    }

    /// In `x || (FLAG == "mode" && ...)`, the entire right operand is
    /// false when its first guard is false. Dually, a leading true guard
    /// decides a disjunction under `&&`. Never skip a demanded prefix.
    fn short_identity(&mut self, mut right: &Expr, identity: bool) -> bool {
        let chain = if identity { BinOp::Or } else { BinOp::And };
        while let ExprKind::Binary(op, first, _) = &right.kind
            && *op == chain
        {
            right = first;
        }
        let known = match &right.kind {
            ExprKind::Bool(v) => Some(*v),
            ExprKind::Const(id) => self.consts.get(id.index()).and_then(|w| w.as_bool()),
            ExprKind::Binary(op @ (BinOp::Eq | BinOp::Ne), a, b) => {
                let (id, literal) = match (&a.kind, &b.kind) {
                    (ExprKind::Const(id), ExprKind::Str(s))
                    | (ExprKind::Str(s), ExprKind::Const(id)) => (id, s),
                    _ => return false,
                };
                self.consts
                    .get(id.index())
                    .map(|w| (*w == self.heap.string(literal)) == (*op == BinOp::Eq))
            }
            _ => None,
        };
        known == Some(identity)
    }

    fn binary(&mut self, op: BinOp, a: &Expr, b: &Expr, scope: &mut Scope) -> R<Reg> {
        // Fast path 1: tuple/struct literal equality `(a1..ak) == (b1..bk)` (e.g. TLA+'s
        // `UNCHANGED <<...>>`) or `e == (b1..bk)`: compare fields directly without building
        // and interning temporary tuples.
        if self.rewrites
            && matches!(op, BinOp::Eq | BinOp::Ne)
            && let Some(r) = self.try_tuple_eq(op == BinOp::Ne, a, b, scope)?
        {
            return Ok(r);
        }
        // Fast path 1b: slotted map equality (`next.f == self.f`, `next.f == self.f.update(...)`,
        // or slotted field vs map expression): compare in slots without materializing maps.
        if self.rewrites
            && matches!(op, BinOp::Eq | BinOp::Ne)
            && let Some(r) = self.try_map_eq(op == BinOp::Ne, a, b, scope)?
        {
            return Ok(r);
        }
        // Fast path 2: `{e1, ..., ek} <= s` -> `(e1 in s) && ... && (ek in s)` without
        // constructing, sorting, and interning the LHS set literal.
        if self.rewrites
            && op == BinOp::Subset
            && let ExprKind::Set(items) = &a.kind
            && !items.is_empty()
            && items.len() <= 8
        {
            let mut item_regs = Vec::with_capacity(items.len());
            for item in items {
                item_regs.push(self.expr(item, scope)?);
            }
            let s_reg = self.expr(b, scope)?;
            let dst = self.fresh(Word::bool(true));
            let end = self.label();
            let s_dom = self.set_dom_of(b.ty);
            for item_r in item_regs {
                let hit = self.op2_hint(Op2::In, item_r, s_reg, s_dom);
                let ok = self.label();
                self.emit(Inst::Test { cond: hit, when: true, to: ok });
                self.emit(Inst::Const { dst, w: Word::bool(false) });
                self.emit(Inst::Jump { to: end });
                self.place(ok);
            }
            self.place(end);
            return Ok(dst);
        }
        let Some(then) = after_left(op, a, b) else {
            if op == BinOp::In {
                return self.membership(a, b, scope);
            }
            // `{x} | s`, without building `{x}`: `x` first, so operands are evaluated in order.
            let x = only_element(a).expect("`{x} | s`");
            let (x, s) = (self.expr(x, scope)?, self.expr(b, scope)?);
            let dom = self.set_dom_of(b.ty);
            return Ok(self.op2_hint(Op2::With, s, x, dom));
        };
        // A chain such as `a || b || c` or `a + b + c` nests down its left side as deep as it
        // is long, deeper than wasm's stack holds in some engines (RFD0011). So down that side
        // in a loop, while each level compiles its left operand first, and then each level's
        // own code, the deepest's first: the code the recursion would emit, at each level's
        // span.
        let mut levels = vec![(self.span, then)];
        let mut left = a;
        while let ExprKind::Binary(op, a, b) = &left.kind
            && !self.is_literal(left)
            && let Some(then) = after_left(*op, a, b)
        {
            levels.push((left.span, then));
            left = a;
        }
        let span = self.span;
        let mut x = self.expr(left, scope)?;
        for (at, then) in levels.into_iter().rev() {
            self.span = at;
            x = match then {
                AfterLeft::Short { when, value, right }
                    if let Some(left) = self.known(x).and_then(Word::as_bool) =>
                {
                    if left == when {
                        self.konst(Word::bool(value))
                    } else {
                        self.expr(right, scope)?
                    }
                }
                AfterLeft::Short { when, value, right } => {
                    // Keep x, including its evaluation errors, in x || false and x && true.
                    if when == value && self.short_identity(right, !when) {
                        continue;
                    }
                    // `x` decides it when `x == when`, and then the result is `value`.
                    let dst = self.fresh(Word::bool(value));
                    let end = self.label();
                    self.emit(Inst::Test { cond: x, when, to: end });
                    let y = self.expr(right, scope)?;
                    self.emit(Inst::Move { dst, src: y });
                    self.place(end);
                    dst
                }
                AfterLeft::Op2 { op, right } => {
                    let y = self.expr(right, scope)?;
                    if let (Some(a), Some(b)) = (self.known(x), self.known(y))
                        && let Some(w) = self.fold_op2(op, a, b)
                    {
                        x = self.konst(w);
                        continue;
                    }
                    let dom = match op {
                        Op2::Union | Op2::Intersect | Op2::Diff | Op2::Subset => {
                            self.set_dom_of(right.ty)
                        }
                        Op2::With | Op2::Without => self.elem_set_dom(right.ty),
                        _ => SetDom::Dynamic,
                    };
                    self.op2_hint(op, x, y, dom)
                }
            };
        }
        self.span = span;
        Ok(x)
    }

    /// If `e` is a slotted map field `src.field` with zero or more chained single-step index
    /// updates (`m.update(k1, v1)...`), returns `Some(SlotMapUpdates)` with `puts` in
    /// source evaluation order (later updates last).
    fn slot_map_updates<'a>(&self, e: &'a Expr, scope: &Scope) -> Option<SlotMapUpdates<'a>> {
        let mut cur = e;
        let mut layers: Vec<&[(Vec<PathStep>, Expr)]> = Vec::new();
        loop {
            if let Some((src, field)) = self.map_field_of(cur, scope) {
                let mut puts = Vec::new();
                for updates in layers.into_iter().rev() {
                    for (path, val) in updates {
                        let [PathStep::Index(key)] = path.as_slice() else {
                            return None;
                        };
                        puts.push((key, val));
                    }
                }
                if puts.len() > u16::MAX as usize {
                    return None;
                }
                return Some(SlotMapUpdates { src, field, puts });
            }
            match &cur.kind {
                ExprKind::Update { base, updates } => {
                    if !updates.iter().all(|(p, _)| matches!(p.as_slice(), [PathStep::Index(_)])) {
                        return None;
                    }
                    layers.push(updates);
                    cur = base;
                }
                _ => return None,
            }
        }
    }

    fn emit_map_eq(&mut self, a: MapSrc, b: MapSrc, put_regs: &[(Reg, Reg)]) -> Reg {
        let puts = self.code.args.len() as u32;
        for &(k, v) in put_regs {
            self.code.args.push(k);
            self.code.args.push(v);
        }
        let dst = self.reg();
        self.emit(Inst::MapEq { dst, a, b, puts, n: put_regs.len() as u16 });
        dst
    }

    /// Compares slotted map fields (and chained single-step `.update(k, v)` on them) in slots
    /// without materializing whole maps, preserving left-to-right operand evaluation order.
    fn try_map_eq(&mut self, ne: bool, a: &Expr, b: &Expr, scope: &mut Scope) -> R<Option<Reg>> {
        let lhs = self.slot_map_updates(a, scope);
        let rhs = self.slot_map_updates(b, scope);
        let (map_a, map_b, put_regs) = match (lhs, rhs) {
            (
                Some(SlotMapUpdates { src: sa, field: fa, puts: puts_a }),
                Some(SlotMapUpdates { src: sb, field: fb, puts: puts_b }),
            ) => {
                if puts_a.is_empty() {
                    self.read(sa, fa);
                    self.read(sb, fb);
                    let mut regs = Vec::with_capacity(puts_b.len());
                    for (k, v) in puts_b {
                        regs.push((self.expr(k, scope)?, self.expr(v, scope)?));
                    }
                    (MapSrc::Slot(sa, fa), MapSrc::Slot(sb, fb), regs)
                } else if puts_b.is_empty() {
                    self.read(sa, fa);
                    let mut regs = Vec::with_capacity(puts_a.len());
                    for (k, v) in puts_a {
                        regs.push((self.expr(k, scope)?, self.expr(v, scope)?));
                    }
                    self.read(sb, fb);
                    // `==` is symmetric; operands were already evaluated left-to-right.
                    (MapSrc::Slot(sb, fb), MapSrc::Slot(sa, fa), regs)
                } else {
                    // Both sides have updates: materialize `a` left-to-right, keep `b` in slots.
                    let ra = self.expr(a, scope)?;
                    self.read(sb, fb);
                    let mut regs = Vec::with_capacity(puts_b.len());
                    for (k, v) in puts_b {
                        regs.push((self.expr(k, scope)?, self.expr(v, scope)?));
                    }
                    (MapSrc::Reg(ra), MapSrc::Slot(sb, fb), regs)
                }
            }
            (Some(SlotMapUpdates { src: sa, field: fa, puts: puts_a }), None) => {
                self.read(sa, fa);
                let mut regs = Vec::with_capacity(puts_a.len());
                for (k, v) in puts_a {
                    regs.push((self.expr(k, scope)?, self.expr(v, scope)?));
                }
                let rb = self.expr(b, scope)?;
                (MapSrc::Reg(rb), MapSrc::Slot(sa, fa), regs)
            }
            (None, Some(SlotMapUpdates { src: sb, field: fb, puts: puts_b })) => {
                let ra = self.expr(a, scope)?;
                self.read(sb, fb);
                let mut regs = Vec::with_capacity(puts_b.len());
                for (k, v) in puts_b {
                    regs.push((self.expr(k, scope)?, self.expr(v, scope)?));
                }
                (MapSrc::Reg(ra), MapSrc::Slot(sb, fb), regs)
            }
            (None, None) => return Ok(None),
        };
        let eq = self.emit_map_eq(map_a, map_b, &put_regs);
        Ok(Some(if ne { self.op1(Op1::Not, eq) } else { eq }))
    }

    /// Compiles `(a1..ak) == (b1..bk)` (or `e == (b1..bk)` / `(a1..ak) == e`) without
    /// constructing and interning temporary tuples.
    fn try_tuple_eq(&mut self, ne: bool, a: &Expr, b: &Expr, scope: &mut Scope) -> R<Option<Reg>> {
        fn fields_of(e: &Expr) -> Option<&[Expr]> {
            match &e.kind {
                ExprKind::Tuple(fs) | ExprKind::Struct(_, fs) if !fs.is_empty() => Some(fs),
                _ => None,
            }
        }
        fn simple_infallible(e: &Expr) -> bool {
            match &e.kind {
                ExprKind::Local(_) | ExprKind::Const(_) | ExprKind::Bool(_) | ExprKind::Int(_) => {
                    true
                }
                ExprKind::Field(inner, _) => simple_infallible(inner),
                _ => false,
            }
        }
        match (fields_of(a), fields_of(b)) {
            (Some(fa), Some(fb)) if fa.len() == fb.len() => {
                let all_simple =
                    fa.iter().all(simple_infallible) && fb.iter().all(simple_infallible);
                if all_simple {
                    let dst = self.fresh(Word::bool(!ne));
                    let end = self.label();
                    for (ea, eb) in fa.iter().zip(fb) {
                        let eq = if let Some(eq) = self.try_map_eq(false, ea, eb, scope)? {
                            eq
                        } else {
                            let ra = self.expr(ea, scope)?;
                            let rb = self.expr(eb, scope)?;
                            self.op2(Op2::Eq, ra, rb)
                        };
                        let cont = self.label();
                        self.emit(Inst::Test { cond: eq, when: true, to: cont });
                        self.emit(Inst::Const { dst, w: Word::bool(ne) });
                        self.emit(Inst::Jump { to: end });
                        self.place(cont);
                    }
                    self.place(end);
                    return Ok(Some(dst));
                }
                // Preserve exact left-to-right evaluation of all subexpressions before comparing.
                // Whole slotted state map fields are lazy and infallible, so keep them in slots.
                let mut ra = Vec::with_capacity(fa.len());
                for ea in fa {
                    if let Some((src, field)) = self.map_field_of(ea, scope) {
                        self.read(src, field);
                        ra.push(MapSrc::Slot(src, field));
                    } else {
                        ra.push(MapSrc::Reg(self.expr(ea, scope)?));
                    }
                }
                let mut rb = Vec::with_capacity(fb.len());
                for eb in fb {
                    if let Some((src, field)) = self.map_field_of(eb, scope) {
                        self.read(src, field);
                        rb.push(MapSrc::Slot(src, field));
                    } else {
                        rb.push(MapSrc::Reg(self.expr(eb, scope)?));
                    }
                }
                let dst = self.fresh(Word::bool(!ne));
                let end = self.label();
                for (x, y) in ra.into_iter().zip(rb) {
                    let eq = match (x, y) {
                        (MapSrc::Reg(rx), MapSrc::Reg(ry)) => self.op2(Op2::Eq, rx, ry),
                        _ => self.emit_map_eq(x, y, &[]),
                    };
                    let cont = self.label();
                    self.emit(Inst::Test { cond: eq, when: true, to: cont });
                    self.emit(Inst::Const { dst, w: Word::bool(ne) });
                    self.emit(Inst::Jump { to: end });
                    self.place(cont);
                }
                self.place(end);
                Ok(Some(dst))
            }
            (Some(fa), None) => {
                let mut ra = Vec::with_capacity(fa.len());
                for ea in fa {
                    if let Some((src, field)) = self.map_field_of(ea, scope) {
                        self.read(src, field);
                        ra.push(MapSrc::Slot(src, field));
                    } else {
                        ra.push(MapSrc::Reg(self.expr(ea, scope)?));
                    }
                }
                let rb = self.expr(b, scope)?;
                let dst = self.fresh(Word::bool(!ne));
                let end = self.label();
                for (i, x) in ra.into_iter().enumerate() {
                    let y = self.reg();
                    self.emit(Inst::Field { dst: y, src: rb, index: i as u32 });
                    let eq = match x {
                        MapSrc::Reg(rx) => self.op2(Op2::Eq, rx, y),
                        MapSrc::Slot(..) => self.emit_map_eq(x, MapSrc::Reg(y), &[]),
                    };
                    let cont = self.label();
                    self.emit(Inst::Test { cond: eq, when: true, to: cont });
                    self.emit(Inst::Const { dst, w: Word::bool(ne) });
                    self.emit(Inst::Jump { to: end });
                    self.place(cont);
                }
                self.place(end);
                Ok(Some(dst))
            }
            (None, Some(fb)) => {
                let ra = self.expr(a, scope)?;
                let mut rb = Vec::with_capacity(fb.len());
                for eb in fb {
                    if let Some((src, field)) = self.map_field_of(eb, scope) {
                        self.read(src, field);
                        rb.push(MapSrc::Slot(src, field));
                    } else {
                        rb.push(MapSrc::Reg(self.expr(eb, scope)?));
                    }
                }
                let dst = self.fresh(Word::bool(!ne));
                let end = self.label();
                for (i, y) in rb.into_iter().enumerate() {
                    let x = self.reg();
                    self.emit(Inst::Field { dst: x, src: ra, index: i as u32 });
                    let eq = match y {
                        MapSrc::Reg(ry) => self.op2(Op2::Eq, x, ry),
                        MapSrc::Slot(..) => self.emit_map_eq(MapSrc::Reg(x), y, &[]),
                    };
                    let cont = self.label();
                    self.emit(Inst::Test { cond: eq, when: true, to: cont });
                    self.emit(Inst::Const { dst, w: Word::bool(ne) });
                    self.emit(Inst::Jump { to: end });
                    self.place(cont);
                }
                self.place(end);
                Ok(Some(dst))
            }
            _ => Ok(None),
        }
    }

    /// `x in s`, without building `s` when it is a range or the subsets of a set.
    fn membership(&mut self, x: &Expr, s: &Expr, scope: &mut Scope) -> R<Reg> {
        let x_reg = self.expr(x, scope)?;
        self.membership_reg(x_reg, s, scope)
    }

    fn membership_reg(&mut self, x_reg: Reg, s: &Expr, scope: &mut Scope) -> R<Reg> {
        match &s.kind {
            ExprKind::SetOf { binders, filter, value } if self.rewrites => {
                // Cartesian product membership: `x in { (c0, ..., ck) for c0 in D0, ... }`
                // checks each tuple component directly in O(k) instead of building the product.
                // Each binder's domain must be infallible so rejecting an earlier component
                // cannot skip an error evaluating a later domain. (Checking `domain_can_fail`
                // per binder rather than `can_fail(s)` preserves the shortcut for infallible
                // products, matching `RangeSet`/`Subsets`/`Maps` membership below.)
                if filter.is_none()
                    && let ExprKind::Tuple(elems) = &value.kind
                    && elems.len() == binders.len()
                    && elems
                        .iter()
                        .zip(binders)
                        .all(|(e, (l, _))| matches!(e.kind, ExprKind::Local(el) if el == *l))
                    && binders.iter().enumerate().all(|(idx, (_, dom))| {
                        let prev = &binders[..idx];
                        let Domain::Set(ds) = dom else { return false };
                        // An early mismatch must not skip a later domain's error.
                        if self.hoist.can_fail(ds) {
                            return false;
                        }
                        let mut dep = false;
                        ds.visit(&mut |n| {
                            if let ExprKind::Local(l) = n.kind
                                && prev.iter().any(|(pl, _)| *pl == l)
                            {
                                dep = true;
                            }
                        });
                        !dep
                    })
                    && binders.iter().all(|(_, dom)| !self.hoist.domain_can_fail(dom))
                {
                    let dst = self.fresh(Word::bool(false));
                    let done = self.label();
                    for (idx, (_, dom)) in binders.iter().enumerate() {
                        let Domain::Set(ds) = dom else { unreachable!() };
                        let comp = self.reg();
                        self.emit(Inst::Field { dst: comp, src: x_reg, index: idx as u32 });
                        let mem = self.membership_reg(comp, ds, scope)?;
                        self.emit(Inst::Test { cond: mem, when: false, to: done });
                    }
                    self.emit(Inst::Const { dst, w: Word::bool(true) });
                    self.place(done);
                    return Ok(dst);
                }
                // Membership consumes the completed set. Short circuit only
                // when all its elements and filters are total.
                if self.is_closed_const_root(s) || self.hoist.can_fail(s) {
                    let sv = self.expr(s, scope)?;
                    return Ok(self.op2(Op2::In, x_reg, sv));
                }
                if let Some(m) = self.rel_image(binders, filter.as_deref(), value) {
                    let sv = self.emit_rel_image(m, scope)?;
                    return Ok(self.op2(Op2::In, x_reg, sv));
                }
                let dst = self.fresh(Word::bool(false));
                let found = self.label();
                self.nest_unordered(binders, false, scope, &mut |c, scope| {
                    let skip = c.label();
                    if let Some(f) = filter {
                        let t = c.expr(f, scope)?;
                        c.emit(Inst::Test { cond: t, when: false, to: skip });
                    }
                    let v = c.expr(value, scope)?;
                    let eq = c.op2(Op2::Eq, v, x_reg);
                    c.emit(Inst::Test { cond: eq, when: false, to: skip });
                    c.emit(Inst::Const { dst, w: Word::bool(true) });
                    c.emit(Inst::Jump { to: found });
                    c.place(skip);
                    Ok(())
                })?;
                self.place(found);
                Ok(dst)
            }
            ExprKind::Builtin(Builtin::RangeSet, args) => {
                let (lo, hi) = (self.expr(&args[0], scope)?, self.expr(&args[1], scope)?);
                let dst = self.op2(Op2::Le, lo, x_reg);
                let end = self.label();
                self.emit(Inst::Test { cond: dst, when: false, to: end });
                self.emit(Inst::Op2 { op: Op2::Le, dst, a: x_reg, b: hi });
                self.place(end);
                Ok(dst)
            }
            ExprKind::Builtin(Builtin::RangeSetExcl, args) => {
                let (lo, hi) = (self.expr(&args[0], scope)?, self.expr(&args[1], scope)?);
                let dst = self.op2(Op2::Le, lo, x_reg);
                let end = self.label();
                self.emit(Inst::Test { cond: dst, when: false, to: end });
                self.emit(Inst::Op2 { op: Op2::Lt, dst, a: x_reg, b: hi });
                self.place(end);
                Ok(dst)
            }
            ExprKind::Builtin(Builtin::Subsets, args) => {
                let t = self.expr(&args[0], scope)?;
                let dom = self.set_dom_of(args[0].ty);
                Ok(self.op2_hint(Op2::Subset, x_reg, t, dom))
            }
            ExprKind::Builtin(Builtin::Keys, args) if self.rewrites && args.len() == 1 => {
                if let Some((src, field)) = self.map_field_of(&args[0], scope) {
                    self.read(src, field);
                    let dst = self.reg();
                    self.emit(Inst::HasSlot { dst, src, field, key: x_reg });
                    Ok(dst)
                } else {
                    let map = self.expr(&args[0], scope)?;
                    Ok(self.op2(Op2::HasKey, map, x_reg))
                }
            }
            ExprKind::Builtin(Builtin::Elements, args) if self.rewrites && args.len() == 1 => {
                let seq = self.expr(&args[0], scope)?;
                let it = self.code.iters;
                self.code.iters += 1;
                self.emit(Inst::IterStart { it, src: seq });
                self.hint_last(SetDom::NeverBitset);
                let dst = self.fresh(Word::bool(false));
                let (top, done) = (self.label(), self.label());
                let elem = self.reg();
                self.place(top);
                self.emit(Inst::IterNext { it, dst: elem, done });
                let eq = self.op2(Op2::Eq, elem, x_reg);
                self.emit(Inst::Test { cond: eq, when: false, to: top });
                self.emit(Inst::Const { dst, w: Word::bool(true) });
                self.place(done);
                Ok(dst)
            }
            ExprKind::Builtin(Builtin::Maps, args) => {
                let (keys, vals) = (self.expr(&args[0], scope)?, self.expr(&args[1], scope)?);
                let dst = self.reg();
                self.emit(Inst::Op3 { op: Op3::InMaps, dst, a: x_reg, b: keys, c: vals });
                Ok(dst)
            }
            _ => {
                let dom = self.set_dom_of(s.ty);
                let s = self.expr(s, scope)?;
                Ok(self.op2_hint(Op2::In, x_reg, s, dom))
            }
        }
    }

    fn builtin(&mut self, b: Builtin, args: &[Expr], ret_ty: Ty, scope: &mut Scope) -> R<Reg> {
        if let (Builtin::HasKey, [map, key]) = (b, args)
            && let Some((src, field)) = self.map_field_of(map, scope)
        {
            let key = self.expr(key, scope)?;
            let dst = self.reg();
            self.read(src, field);
            self.emit(Inst::HasSlot { dst, src, field, key });
            return Ok(dst);
        }
        // How many elements a range has is its bounds' to say: the set isn't built to be
        // counted, though one too large to build is the same error, where the range is. A
        // loop that counts a range each time round kept every one it built (128 MB each at
        // 2^24 elements) until the check ended.
        if let (Builtin::Len, [set]) = (b, args) {
            match &set.kind {
                ExprKind::Builtin(range @ (Builtin::RangeSet | Builtin::RangeSetExcl), bounds) => {
                    let (lo, hi) = (self.expr(&bounds[0], scope)?, self.expr(&bounds[1], scope)?);
                    let op =
                        if *range == Builtin::RangeSet { Op2::RangeLen } else { Op2::RangeLenExcl };
                    let outer = std::mem::replace(&mut self.span, set.span);
                    let dst = self.op2(op, lo, hi);
                    self.span = outer;
                    return Ok(dst);
                }
                ExprKind::Builtin(Builtin::Maps, map_args) => {
                    let (keys, vals) =
                        (self.expr(&map_args[0], scope)?, self.expr(&map_args[1], scope)?);
                    let outer = std::mem::replace(&mut self.span, set.span);
                    let dst = self.op2(Op2::MapsLen, keys, vals);
                    self.span = outer;
                    return Ok(dst);
                }
                ExprKind::Builtin(Builtin::Subsets, sub_args) => {
                    let src = self.expr(&sub_args[0], scope)?;
                    let outer = std::mem::replace(&mut self.span, set.span);
                    let dst = self.op1(Op1::SubsetsLen, src);
                    self.span = outer;
                    return Ok(dst);
                }
                _ => {}
            }
        }
        if let Builtin::Contract { owner, post } = b {
            let cond = self.expr(&args[0], scope)?;
            let passed = self.label();
            self.emit(Inst::Test { cond, when: true, to: passed });
            // Only materialize the receiver and other diagnostic values on failure.
            // The validation pass restricts these arguments to already bound locals.
            let values =
                args[1..].iter().map(|a| Ok((self.expr(a, scope)?, a.ty))).collect::<R<_>>()?;
            let message = self.code.messages.len() as u32;
            self.code.messages.push(crate::code::Failure::Contract {
                name: owner.name(self.p).to_owned(),
                post,
                values,
            });
            self.emit(Inst::Fail { message });
            self.place(passed);
            return Ok(cond);
        }
        // A comprehension that is only counted, or whose least or greatest element is all that
        // is wanted, is a loop that keeps a count or the best so far: no set is built,
        // sorted or interned, as GameOfLife's neighbour count was, once for each cell of each
        // state.
        if self.rewrites
            && let ([set], ExprKind::SetOf { binders, filter, value }) = (args, &args[0].kind)
        {
            let filter = filter.as_deref();
            if b == Builtin::Len && reads_back(self.p, value, binders) {
                return self.count_of(set.span, binders, filter, scope);
            }
            if matches!(b, Builtin::Min | Builtin::Max)
                && !unbounded(binders.iter().map(|(_, d)| d))
                && matches!(self.p.ty(value.ty), Type::Int | Type::Range { .. })
            {
                return self.extreme_of(b == Builtin::Min, set.span, binders, filter, value, scope);
            }
        }
        if b == Builtin::Defined {
            return self.defined(&args[0], scope);
        }
        let regs: Vec<Reg> = args.iter().map(|a| self.expr(a, scope)).collect::<R<_>>()?;
        let arg = |i: usize| regs[i];
        Ok(match b {
            Builtin::Defined => unreachable!("compiled above"),
            Builtin::Contract { .. } => unreachable!(),
            Builtin::Len => {
                let dom = self.set_dom_of(args[0].ty);
                self.op1_hint(Op1::Len, arg(0), dom)
            }
            Builtin::Keys => self.op1(Op1::Keys, arg(0)),
            Builtin::HasKey => self.op2(Op2::HasKey, arg(0), arg(1)),
            Builtin::Remove => self.op2(Op2::Remove, arg(0), arg(1)),
            Builtin::RangeSet => self.op2(Op2::Range, arg(0), arg(1)),
            Builtin::RangeSetExcl => self.op2(Op2::RangeExcl, arg(0), arg(1)),
            Builtin::UnionAll => self.op1(Op1::UnionAll, arg(0)),
            Builtin::Subsets => self.op1(Op1::Subsets, arg(0)),
            Builtin::Maps => self.op2(Op2::Maps, arg(0), arg(1)),
            Builtin::Push => self.op2(Op2::Push, arg(0), arg(1)),
            Builtin::Head => self.op1(Op1::Head, arg(0)),
            Builtin::Tail => self.op1(Op1::Tail, arg(0)),
            Builtin::Slice => {
                let dst = self.reg();
                self.emit(Inst::Op3 { op: Op3::Slice, dst, a: arg(0), b: arg(1), c: arg(2) });
                dst
            }
            Builtin::Elements => self.op1(Op1::Elements, arg(0)),
            Builtin::Min => {
                let dom = self.set_dom_of(args[0].ty);
                self.op1_hint(Op1::Min, arg(0), dom)
            }
            Builtin::Max => {
                let dom = self.set_dom_of(args[0].ty);
                self.op1_hint(Op1::Max, arg(0), dom)
            }
            Builtin::ToNat => self.op1(Op1::ToNat, arg(0)),
            Builtin::BitVec(op) => {
                let dst = self.reg();
                self.emit(Inst::BitVec { op, dst, a: arg(0), b: regs.get(1).copied() });
                dst
            }
            Builtin::Float(op) => {
                let dst = self.reg();
                self.emit(Inst::Float { op, dst, a: arg(0), b: regs.get(1).copied() });
                dst
            }
            Builtin::Rational(op) => {
                let dst = self.reg();
                self.emit(Inst::Rational { op, dst, a: arg(0), b: regs.get(1).copied() });
                dst
            }
            Builtin::Text(op) => {
                let dst = self.reg();
                let option_ty = match self.p.ty(ret_ty) {
                    Type::Def(id) => Some(id.0),
                    _ => None,
                };
                self.emit(Inst::Text {
                    op,
                    dst,
                    a: arg(0),
                    b: regs.get(1).copied(),
                    c: regs.get(2).copied(),
                    option_ty,
                });
                dst
            }
        })
    }

    /// `{ value for binders if filter }.len()` where `value` reads back the binders
    /// (`reads_back`): how many combinations `filter` holds for. Where no collection bounds
    /// the loops (`unbounded`), the count fails as the set's builder would
    /// (`Vm::build_room`): at the push past `2 * MAX_ELEMENTS`, and at the end past
    /// `MAX_ELEMENTS`.
    /// A set or a sequence comprehension: `value` for each combination of the binders that
    /// passes `filter`, pushed in the order the loops visit them.
    fn collect(
        &mut self,
        kind: Build,
        binders: &[(LocalId, Domain)],
        filter: Option<&Expr>,
        value: &Expr,
        scope: &mut Scope,
    ) -> R<Reg> {
        let b = self.collector(kind, binders.iter().map(|(_, domain)| domain));
        self.emit(Inst::BuildStart { b });
        self.nest(binders, scope, &mut |c, scope| {
            let skip = c.label();
            if let Some(filter) = filter {
                let t = c.expr(filter, scope)?;
                c.emit(Inst::Test { cond: t, when: false, to: skip });
            }
            let v = c.expr(value, scope)?;
            c.emit(Inst::BuildPush { b, src: v });
            c.place(skip);
            Ok(())
        })?;
        let dst = self.reg();
        self.emit(Inst::BuildFinish { b, dst, kind });
        Ok(dst)
    }

    fn count_of(
        &mut self,
        span: Span,
        binders: &[(LocalId, Domain)],
        filter: Option<&Expr>,
        scope: &mut Scope,
    ) -> R<Reg> {
        const TOO_MANY: &str = "this set has more elements than spock builds";
        let outer = std::mem::replace(&mut self.span, span);
        let limited = unbounded(binders.iter().map(|(_, d)| d));
        let zero = self.heap.int(0);
        let n = self.fresh(zero);
        let one = self.heap.int(1);
        let one = self.konst(one);
        let words = self.heap.int(2 * MAX_ELEMENTS as i64);
        let words = self.konst(words);
        self.nest(binders, scope, &mut |c, scope| {
            let skip = c.label();
            if let Some(filter) = filter {
                let t = c.expr(filter, scope)?;
                c.emit(Inst::Test { cond: t, when: false, to: skip });
            }
            if limited {
                let room = c.label();
                let full = c.op2(Op2::Ge, n, words);
                c.emit(Inst::Test { cond: full, when: false, to: room });
                c.fail(TOO_MANY, ErrorKind::Limit);
                c.place(room);
            }
            let more = c.op2(Op2::Add, n, one);
            c.emit(Inst::Move { dst: n, src: more });
            c.place(skip);
            Ok(())
        })?;
        if limited {
            let most = self.heap.int(MAX_ELEMENTS as i64);
            let most = self.konst(most);
            let fits = self.label();
            let over = self.op2(Op2::Gt, n, most);
            self.emit(Inst::Test { cond: over, when: false, to: fits });
            self.fail(TOO_MANY, ErrorKind::Limit);
            self.place(fits);
        }
        self.span = outer;
        Ok(n)
    }

    /// `{ value for binders if filter }.min()` (or `.max()`) of integers, over loops a
    /// collection bounds: the least (greatest) `value` so far, and the same error as the
    /// set's when there is none.
    fn extreme_of(
        &mut self,
        min: bool,
        span: Span,
        binders: &[(LocalId, Domain)],
        filter: Option<&Expr>,
        value: &Expr,
        scope: &mut Scope,
    ) -> R<Reg> {
        let outer = std::mem::replace(&mut self.span, span);
        let best = self.reg();
        let found = self.fresh(Word::bool(false));
        self.nest(binders, scope, &mut |c, scope| {
            let skip = c.label();
            if let Some(filter) = filter {
                let t = c.expr(filter, scope)?;
                c.emit(Inst::Test { cond: t, when: false, to: skip });
            }
            let v = c.expr(value, scope)?;
            let take = c.label();
            c.emit(Inst::Test { cond: found, when: false, to: take });
            let better = c.op2(if min { Op2::Lt } else { Op2::Gt }, v, best);
            c.emit(Inst::Test { cond: better, when: false, to: skip });
            c.place(take);
            c.emit(Inst::Move { dst: best, src: v });
            c.emit(Inst::Const { dst: found, w: Word::bool(true) });
            c.place(skip);
            Ok(())
        })?;
        let some = self.label();
        self.emit(Inst::Test { cond: found, when: true, to: some });
        self.fail(
            if min { "min of an empty set" } else { "max of an empty set" },
            ErrorKind::Undefined,
        );
        self.place(some);
        self.span = outer;
        Ok(best)
    }

    /// Constructor-destructor fusion (deforestation) for `Option` / `Result` / `?` and
    /// simple enum matches: when `scrutinee` directly yields `Ctor(...)` (possibly through
    /// `let`, an inlined non-recursive helper call, or a 2-arm `if/else` like `if ok { Ok(v) }
    /// else { Err(e) }`), dispatch directly to the matching arm without heap-allocating the
    /// intermediate `Data` constructor.
    fn try_deforest_match(
        &mut self,
        scrutinee: &Expr,
        arms: &[(Pattern, Expr)],
        scope: &mut Scope,
    ) -> R<Option<Reg>> {
        let simple_arms = arms.iter().all(|(p, _)| match p {
            Pattern::Wild => true,
            Pattern::Ctor(_, _, sub) => {
                sub.iter().all(|s| matches!(s, Pattern::Bind(_) | Pattern::Wild))
            }
            _ => false,
        });
        if !simple_arms || !self.can_deforest_ctor(scrutinee, arms.len() <= 2, 0) {
            return Ok(None);
        }
        let dst = self.reg();
        self.emit_deforest_match(scrutinee, None, arms, scope, dst)?;
        Ok(Some(dst))
    }

    fn can_deforest_ctor(&self, e: &Expr, allow_if: bool, depth: usize) -> bool {
        if depth > 6 {
            return false;
        }
        match &e.kind {
            ExprKind::Ctor(..) => true,
            ExprKind::Let { body, .. } => self.can_deforest_ctor(body, allow_if, depth + 1),
            ExprKind::If { then, otherwise, .. } if allow_if => {
                // Only branch-split once so nested `if`s cannot duplicate arm code exponentially.
                self.can_deforest_ctor(then, false, depth + 1)
                    && self.can_deforest_ctor(otherwise, false, depth + 1)
            }
            ExprKind::Call(f, _) => {
                let func = &self.p.fns[f.index()];
                !func.recursive
                    && self.inlined + depth < MAX_INLINED
                    && self.can_deforest_ctor(&func.body, allow_if, depth + 1)
            }
            _ => false,
        }
    }

    fn emit_deforest_match(
        &mut self,
        scrutinee: &Expr,
        mut scr_scope: Option<&mut Scope>,
        arms: &[(Pattern, Expr)],
        arm_scope: &mut Scope,
        dst: Reg,
    ) -> R<()> {
        match &scrutinee.kind {
            ExprKind::Ctor(tid, var, fields) => {
                // Evaluate every payload field strictly left-to-right (preserving any eval error).
                let mut binds = Vec::with_capacity(fields.len());
                for f in fields {
                    let s = match scr_scope.as_deref_mut() {
                        Some(s) => s,
                        None => arm_scope,
                    };
                    binds.push(self.bind_value(f, s)?);
                }
                for (pat, arm) in arms {
                    match pat {
                        Pattern::Wild => {
                            let r = self.expr(arm, arm_scope)?;
                            self.emit(Inst::Move { dst, src: r });
                            return Ok(());
                        }
                        Pattern::Ctor(pt, pv, sub) if pt == tid && pv == var => {
                            let mut branch_scope = arm_scope.clone();
                            for (sp, bind) in sub.iter().zip(binds) {
                                if let Pattern::Bind(l) = sp {
                                    branch_scope.set(*l, bind);
                                }
                            }
                            let r = self.expr(arm, &mut branch_scope)?;
                            self.emit(Inst::Move { dst, src: r });
                            return Ok(());
                        }
                        _ => {}
                    }
                }
                self.fail("no arm of the match matched", ErrorKind::Undefined);
                Ok(())
            }
            ExprKind::Let { local, value, body } => {
                if let Some(s) = scr_scope {
                    let mut next_scr = s.clone();
                    let bind = self.bind_value(value, &mut next_scr)?;
                    next_scr.set(*local, bind);
                    self.emit_deforest_match(body, Some(&mut next_scr), arms, arm_scope, dst)
                } else {
                    let mut next_arm = arm_scope.clone();
                    let bind = self.bind_value(value, &mut next_arm)?;
                    next_arm.set(*local, bind);
                    self.emit_deforest_match(body, None, arms, &mut next_arm, dst)
                }
            }
            ExprKind::If { cond, then, otherwise } => {
                let c = {
                    let s = match scr_scope.as_deref_mut() {
                        Some(s) => s,
                        None => arm_scope,
                    };
                    self.expr(cond, s)?
                };
                let (other, end) = (self.label(), self.label());
                self.emit(Inst::Test { cond: c, when: false, to: other });
                let mut then_arm = arm_scope.clone();
                let mut then_scr = scr_scope.as_deref().cloned();
                self.emit_deforest_match(then, then_scr.as_mut(), arms, &mut then_arm, dst)?;
                self.emit(Inst::Jump { to: end });
                self.place(other);
                let mut else_arm = arm_scope.clone();
                let mut else_scr = scr_scope.as_deref().cloned();
                self.emit_deforest_match(otherwise, else_scr.as_mut(), arms, &mut else_arm, dst)?;
                self.place(end);
                Ok(())
            }
            ExprKind::Call(f, args) => {
                let func = &self.p.fns[f.index()];
                let mut inner = Scope::new(func.locals.len());
                for (idx, arg) in args.iter().enumerate() {
                    let s = match scr_scope.as_deref_mut() {
                        Some(s) => s,
                        None => arm_scope,
                    };
                    let bind = self.bind_value(arg, s)?;
                    inner.set(LocalId(idx as u32), bind);
                }
                self.inlined += 1;
                let res =
                    self.emit_deforest_match(&func.body, Some(&mut inner), arms, arm_scope, dst);
                self.inlined -= 1;
                res
            }
            _ => unreachable!("checked by can_deforest_ctor"),
        }
    }

    /// Compiles recursive set max/min folds (e.g. PaxosCommit's `maximum_max`) into O(1)
    /// `Op1::Max` / `Op1::Min` combined with the empty-set base value.
    #[allow(clippy::too_many_arguments)]
    fn try_set_extremum_fold(
        &mut self,
        f: FnId,
        args: &[Expr],
        s_idx: usize,
        s_local: LocalId,
        base_expr: &Expr,
        otherwise: &Expr,
        scope: &mut Scope,
    ) -> R<Option<Reg>> {
        let func = &self.p.fns[f.index()];
        let is_choose_s = |e: &Expr| {
            matches!(
                &e.kind,
                ExprKind::Choose { domain, body, .. }
                    if matches!(body.kind, ExprKind::Bool(true))
                        && matches!(domain.as_ref(), Domain::Set(d) if matches!(d.kind, ExprKind::Local(l) if l == s_local))
            )
        };
        let (x_local_opt, branch_expr) = match &otherwise.kind {
            ExprKind::Let { local, value, body } if is_choose_s(value) => {
                (Some(*local), body.as_ref())
            }
            _ => (None, otherwise),
        };
        let ExprKind::If { cond, then, otherwise: els } = &branch_expr.kind else {
            return Ok(None);
        };
        let is_elem = |e: &Expr| -> bool {
            match x_local_opt {
                Some(xl) => matches!(e.kind, ExprKind::Local(l) if l == xl),
                None => is_choose_s(e),
            }
        };
        let is_rec = |e: &Expr| -> bool {
            let ExprKind::Call(cf, cargs) = &e.kind else {
                return false;
            };
            if *cf != f || cargs.len() != args.len() {
                return false;
            }
            cargs.iter().enumerate().all(|(i, ca)| {
                if i == s_idx {
                    matches!(
                        &ca.kind,
                        ExprKind::Binary(BinOp::Diff, a, b)
                            if matches!(a.kind, ExprKind::Local(l) if l == s_local)
                                && matches!(&b.kind, ExprKind::Set(xs) if xs.len() == 1 && is_elem(&xs[0]))
                    )
                } else {
                    matches!(ca.kind, ExprKind::Local(l) if l == LocalId(i as u32))
                }
            })
        };
        let ExprKind::Binary(cmp_op, lhs, rhs) = &cond.kind else {
            return Ok(None);
        };
        // Determine whether this computes max or min over `(elem, rec)`.
        let is_max = match cmp_op {
            BinOp::Ge | BinOp::Gt
                if is_elem(lhs) && is_rec(rhs) && is_elem(then) && is_rec(els) =>
            {
                true
            }
            BinOp::Le | BinOp::Lt
                if is_rec(lhs) && is_elem(rhs) && is_elem(then) && is_rec(els) =>
            {
                true
            }
            BinOp::Le | BinOp::Lt
                if is_elem(lhs) && is_rec(rhs) && is_rec(then) && is_elem(els) =>
            {
                true
            }
            BinOp::Ge | BinOp::Gt
                if is_rec(lhs) && is_elem(rhs) && is_rec(then) && is_elem(els) =>
            {
                true
            }
            BinOp::Le | BinOp::Lt
                if is_elem(lhs) && is_rec(rhs) && is_elem(then) && is_rec(els) =>
            {
                false
            }
            BinOp::Ge | BinOp::Gt
                if is_rec(lhs) && is_elem(rhs) && is_elem(then) && is_rec(els) =>
            {
                false
            }
            BinOp::Ge | BinOp::Gt
                if is_elem(lhs) && is_rec(rhs) && is_rec(then) && is_elem(els) =>
            {
                false
            }
            BinOp::Le | BinOp::Lt
                if is_rec(lhs) && is_elem(rhs) && is_rec(then) && is_elem(els) =>
            {
                false
            }
            _ => return Ok(None),
        };
        let mut base_ok = true;
        base_expr.visit(&mut |n| {
            if matches!(n.kind, ExprKind::Call(cf, _) if cf == f)
                || matches!(n.kind, ExprKind::Local(l) if l == s_local)
            {
                base_ok = false;
            }
        });
        if !base_ok {
            return Ok(None);
        }
        let mut sub = Scope::new(func.locals.len());
        let mut s_reg = 0;
        for (i, a) in args.iter().enumerate() {
            let r = self.expr(a, scope)?;
            if i == s_idx {
                s_reg = r;
            }
            sub.set(LocalId(i as u32), Bind::Reg(r));
        }
        let base_reg = self.expr(base_expr, &mut sub)?;
        let dst = self.reg();
        self.emit(Inst::Move { dst, src: base_reg });
        let len_r = self.reg();
        self.emit(Inst::Op1 { op: Op1::Len, dst: len_r, a: s_reg });
        let zero = self.konst(Word::int(0));
        let empty = self.reg();
        self.emit(Inst::Op2 { op: Op2::Eq, dst: empty, a: len_r, b: zero });
        let done = self.label();
        self.emit(Inst::Test { cond: empty, when: true, to: done });
        let ext = self.reg();
        self.emit(Inst::Op1 { op: if is_max { Op1::Max } else { Op1::Min }, dst: ext, a: s_reg });
        let take_ext = self.reg();
        self.emit(Inst::Op2 {
            op: if is_max { Op2::Ge } else { Op2::Le },
            dst: take_ext,
            a: ext,
            b: base_reg,
        });
        self.emit(Inst::Test { cond: take_ext, when: false, to: done });
        self.emit(Inst::Move { dst, src: ext });
        self.place(done);
        Ok(Some(dst))
    }

    /// The registers of a function's first `n` locals, its arguments, with a map that wasn't
    /// built built.
    fn bound_args(&mut self, scope: &Scope, n: usize) -> R<Vec<Reg>> {
        (0..n as u32)
            .map(|i| match self.bound(scope, LocalId(i))? {
                Bind::Reg(r) => Ok(r),
                Bind::MapCall(f, src) => Ok(self.memoized(MemoKey::State(f, src))),
                bind => Err(self.error(format!("a fold's argument is bound to {bind:?}"))),
            })
            .collect()
    }

    /// Compiles a recursive set-fold function
    /// `fn F(a0.., s) { if s.is_empty() { base } else { let x = choose x in s { true }; term(x) <op> F(a0.., s - {x}) } }`
    /// into a zero-allocation inline `IterStart(s)` accumulator loop.
    fn try_set_fold_loop(&mut self, f: FnId, args: &[Expr], scope: &mut Scope) -> R<Option<Reg>> {
        let func = &self.p.fns[f.index()];
        let ExprKind::If { cond, then: base_expr, otherwise } = &func.body.kind else {
            return Ok(None);
        };
        let s_param: Option<usize> = match &cond.kind {
            ExprKind::Binary(BinOp::Eq, lhs, rhs) => {
                let len_local = |e: &Expr| match &e.kind {
                    ExprKind::Builtin(Builtin::Len, a) => match a[0].kind {
                        ExprKind::Local(l) if l.index() < args.len() => Some(l.index()),
                        _ => None,
                    },
                    _ => None,
                };
                let set_local = |e: &Expr| match e.kind {
                    ExprKind::Local(l) if l.index() < args.len() => Some(l.index()),
                    _ => None,
                };
                let is_zero = |e: &Expr| matches!(e.kind, ExprKind::Int(0));
                let is_empty_set = |e: &Expr| matches!(&e.kind, ExprKind::Set(xs) if xs.is_empty());
                if is_zero(rhs) {
                    len_local(lhs)
                } else if is_zero(lhs) {
                    len_local(rhs)
                } else if is_empty_set(rhs) {
                    set_local(lhs)
                } else if is_empty_set(lhs) {
                    set_local(rhs)
                } else {
                    None
                }
            }
            _ => None,
        };
        let Some(s_idx) = s_param else {
            return Ok(None);
        };
        let s_local = LocalId(s_idx as u32);
        // Fast path: recursive set max/min of the shape
        // `if s.is_empty() { base } else if choose(s) >= f(s - {choose(s)}) { choose(s) } else { f(s - {choose(s)}) }`
        // (with or without `let x = choose(s)`), which is O(2^|s|) if left unoptimized!
        // Reduces directly to O(1) `if s.is_empty() { base } else { max(s.max(), base) }`.
        if let Some(res) =
            self.try_set_extremum_fold(f, args, s_idx, s_local, base_expr, otherwise, scope)?
        {
            return Ok(Some(res));
        }
        let ExprKind::Let { local: x_local, value: x_val, body: step_body } = &otherwise.kind
        else {
            return Ok(None);
        };
        let ExprKind::Choose { domain, body: cbody, .. } = &x_val.kind else {
            return Ok(None);
        };
        if !matches!(cbody.kind, ExprKind::Bool(true))
            || !matches!(domain.as_ref(), Domain::Set(d) if matches!(d.kind, ExprKind::Local(l) if l == s_local))
        {
            return Ok(None);
        }
        let ExprKind::Binary(bin_op, lhs, rhs) = &step_body.kind else {
            return Ok(None);
        };
        let op2 = match bin_op {
            BinOp::Add => Op2::Add,
            BinOp::Mul => Op2::Mul,
            BinOp::Union => Op2::Union,
            BinOp::Intersect => Op2::Intersect,
            _ => return Ok(None),
        };
        let is_rec_call = |e: &Expr| -> bool {
            let ExprKind::Call(cf, cargs) = &e.kind else {
                return false;
            };
            if *cf != f || cargs.len() != args.len() {
                return false;
            }
            cargs.iter().enumerate().all(|(i, ca)| {
                if i == s_idx {
                    matches!(
                        &ca.kind,
                        ExprKind::Binary(BinOp::Diff, a, b)
                            if matches!(a.kind, ExprKind::Local(l) if l == s_local)
                                && matches!(&b.kind, ExprKind::Set(xs) if xs.len() == 1 && matches!(xs[0].kind, ExprKind::Local(lx) if lx == *x_local))
                    )
                } else {
                    matches!(ca.kind, ExprKind::Local(l) if l == LocalId(i as u32))
                }
            })
        };
        let is_right_rec = is_rec_call(rhs);
        let term_expr = if is_right_rec {
            lhs.as_ref()
        } else if is_rec_call(lhs) {
            rhs.as_ref()
        } else {
            return Ok(None);
        };
        let mut ok = true;
        let check = |e: &Expr, ok: &mut bool| {
            e.visit(&mut |n| {
                if matches!(n.kind, ExprKind::Call(cf, _) if cf == f)
                    || matches!(n.kind, ExprKind::Local(l) if l == s_local)
                {
                    *ok = false;
                }
            });
        };
        check(term_expr, &mut ok);
        check(base_expr.as_ref(), &mut ok);
        if !ok {
            return Ok(None);
        }
        // Preserve evaluation order of fallible expressions:
        // - `term <op> F(s - {x})` evaluates terms in ascending order before `base`; the loop
        //   evaluates `base` first, so `base` must be infallible.
        // - `F(s - {x}) <op> term` evaluates `base` then terms in descending order; the loop
        //   runs in ascending order, so `term` must be infallible.
        if is_right_rec {
            if self.hoist.can_fail(base_expr) {
                return Ok(None);
            }
        } else if self.hoist.can_fail(term_expr) {
            return Ok(None);
        }
        let mut sub = Scope::new(func.locals.len());
        let known_set = self.known_set(&args[s_idx], scope);
        let elements = known_set.as_ref().and_then(|(_, elements)| elements.as_deref());
        for (i, a) in args.iter().enumerate() {
            let bind = match (&known_set, self.map_of_state(a, scope)) {
                (Some((set, _)), _) if i == s_idx => Bind::Reg(self.konst(*set)),
                // Each term reads the map at a known key: there may be no need to build it.
                (_, Some((g, src)))
                    if elements.is_some()
                        && let Some(map) = self.elided_map(g, src) =>
                {
                    self.check_elided_map(g, src, &map);
                    Bind::MapCall(g, src)
                }
                _ => Bind::Reg(self.expr(a, scope)?),
            };
            sub.set(LocalId(i as u32), bind);
        }
        let base_r = self.expr(base_expr.as_ref(), &mut sub)?;
        if let Some(elements) = elements {
            let locals = sub.clone();
            let mut recursion = |c: &mut Self| {
                let regs = c.bound_args(&locals, args.len())?;
                let func = c.function_index(f);
                let start = c.code.args.len() as u32;
                c.code.args.extend(regs);
                let dst = c.reg();
                c.emit(Inst::CallFn { func, args: start, dst });
                Ok(dst)
            };
            if let Some(r) = self.unroll_fold(
                op2,
                base_r,
                elements,
                *x_local,
                term_expr,
                &mut sub,
                &mut recursion,
            )? {
                return Ok(Some(r));
            }
        }
        let arg_regs = self.bound_args(&sub, args.len())?;
        for (i, r) in arg_regs.iter().enumerate() {
            sub.set(LocalId(i as u32), Bind::Reg(*r));
        }
        let s_reg = arg_regs[s_idx];
        let acc = self.reg();
        self.emit(Inst::Move { dst: acc, src: base_r });

        // For `Add`/`Mul`, track the saturating magnitude (`sum |t|` or `prod max(|t|, 1)`,
        // base included). While it fits in `i64`, no evaluation order can overflow and the
        // loop's result is exact; if it saturates (`-1`), fall back to the original `CallFn`.
        let mag_guard = match op2 {
            Op2::Add | Op2::Mul => {
                let mag_op = if op2 == Op2::Add { Op2::AddMag } else { Op2::MulMag };
                let init_w = Word::int(if op2 == Op2::Add { 0 } else { 1 });
                let mag_init = self.konst(init_w);
                let mag = self.op2(mag_op, mag_init, base_r);
                let sentinel = self.konst(Word::int(-1));
                let fallback = self.label();
                let base_sat = self.op2(Op2::Eq, mag, sentinel);
                self.emit(Inst::Test { cond: base_sat, when: true, to: fallback });
                Some((mag_op, mag, sentinel, fallback))
            }
            _ => None,
        };

        let it = self.code.iters;
        self.code.iters += 1;
        let s_dom = self.set_dom_of(args[s_idx].ty);
        self.emit(Inst::IterStart { it, src: s_reg });
        self.hint_last(s_dom);
        let (top, done) = (self.label(), self.label());
        let elem = self.reg();
        self.place(top);
        self.emit(Inst::IterNext { it, dst: elem, done });
        sub.set(*x_local, Bind::Reg(elem));
        let t = self.expr(term_expr, &mut sub)?;
        if let Some((mag_op, mag, sentinel, fallback)) = mag_guard {
            let next_mag = self.op2(mag_op, mag, t);
            self.emit(Inst::Move { dst: mag, src: next_mag });
            let sat = self.op2(Op2::Eq, mag, sentinel);
            self.emit(Inst::Test { cond: sat, when: true, to: fallback });
        }
        let next_acc = self.op2(op2, acc, t);
        self.emit(Inst::Move { dst: acc, src: next_acc });
        self.emit(Inst::Jump { to: top });
        self.place(done);
        if let Some((_, _, _, fallback)) = mag_guard {
            let end = self.label();
            self.emit(Inst::Jump { to: end });
            self.place(fallback);
            let func_idx = self.function_index(f);
            let start = self.code.args.len() as u32;
            self.code.args.extend(arg_regs);
            self.emit(Inst::CallFn { func: func_idx, args: start, dst: acc });
            self.place(end);
        }
        Ok(Some(acc))
    }

    /// The value of `key`, computed by the first use that the run of the entry reaches.
    fn memoized(&mut self, key: MemoKey) -> Reg {
        let existing = self.cur_memo.as_ref().and_then(|m| m.get(&key).copied());
        let (cache_reg, thunk_lbl) = match existing {
            Some(pair) => pair,
            None => {
                let r = self.reg();
                let l = self.label();
                if let Some(m) = &mut self.cur_memo {
                    m.insert(key, (r, l));
                }
                self.cur_memo_pending.push((key, r, l));
                (r, l)
            }
        };
        let absent = self.konst(Word::ABSENT);
        let is_absent = self.op2(Op2::Eq, cache_reg, absent);
        let hit = self.label();
        self.emit(Inst::Test { cond: is_absent, when: false, to: hit });
        self.emit(Inst::Call { to: thunk_lbl });
        self.place(hit);
        cache_reg
    }

    /// The body of `f`, which isn't recursive, compiled here for `args`.
    fn inline_call(&mut self, f: FnId, args: &[Expr], scope: &mut Scope) -> R<Reg> {
        let func = &self.p.fns[f.index()];
        let mut inner = Scope::new(func.locals.len());
        for (i, arg) in args.iter().enumerate() {
            let bind = self.bind_value(arg, scope)?;
            inner.set(LocalId(i as u32), bind);
        }
        self.inlined += 1;
        let r = self.body_of(f, &func.body, &mut inner);
        self.inlined -= 1;
        r
    }

    fn call(&mut self, f: FnId, args: &[Expr], scope: &mut Scope) -> R<Reg> {
        let p = self.p;
        let func = &p.fns[f.index()];
        if self.rewrites
            && args.is_empty()
            && !self.in_const
            && self.arms.is_none()
            && !(self.in_fn && self.reaches_recursive(f))
        {
            if let Some(cached) = self.const_fns.get(&f).copied() {
                if let Some(w) = cached {
                    return Ok(self.konst(w));
                }
            } else {
                let folded = if self.is_closed_const_root(&func.body) {
                    self.eval_const_expr(&func.body, func.locals.len())
                } else {
                    None
                };
                self.const_fns.insert(f, folded);
                if let Some(w) = folded {
                    return Ok(self.konst(w));
                }
            }
            // If a costly 0-arg closed pure function exceeded the compile-time fold budget
            // (e.g. `test()` in `MCReachabilityTestAllGraphs`), memoize it once per entry!
            let key = MemoKey::Const(f);
            if self.cur_memo.is_some()
                && !func.recursive
                && !self.cur_memo_active.contains(&key)
                && costly(&func.body)
            {
                return Ok(self.memoized(key));
            }
        }
        if self.rewrites
            && !args.is_empty()
            && !self.in_const
            && self.arms.is_none()
            && !(self.in_fn && self.reaches_recursive(f))
            && args
                .iter()
                .all(|a| self.is_closed_const_root(a) || self.known_value(a, scope).is_some())
        {
            let synthetic =
                Expr { kind: ExprKind::Call(f, args.to_vec()), ty: func.ret, span: self.span };
            if let Some(w) = self.fold(&synthetic, scope) {
                return Ok(self.konst(w));
            }
        }
        if func.name.starts_with("$rel_closure_") && args.len() == 1 {
            let rel = self.expr(&args[0], scope)?;
            return Ok(self.op1(Op1::RelClosure, rel));
        }
        if func.name.starts_with("$rel_reach_") && args.len() == 2 {
            let rel = self.expr(&args[0], scope)?;
            let roots = self.expr(&args[1], scope)?;
            return Ok(self.op2(Op2::RelReachable, rel, roots));
        }
        if args.len() == 1
            && self.cur_memo.is_some()
            && !self.in_const
            && self.arms.is_none()
            && !func.recursive
            && let Some(src) = self.state_of(&args[0], scope)
            && (src == Src::Cur || self.memo_next)
            && costly(&func.body)
        {
            let key = MemoKey::State(f, src);
            if !self.cur_memo_active.contains(&key) {
                return Ok(self.memoized(key));
            }
        }
        if self.rewrites
            && func.recursive
            && !self.in_const
            && self.arms.is_none()
            && let Some(res) = self.try_set_fold_loop(f, args, scope)?
        {
            return Ok(res);
        }
        if self.rewrites
            && func.recursive
            && !self.in_const
            && self.arms.is_none()
            && self.inlined < MAX_INLINED
            && let Some(res) = self.try_seq_from_loop(f, args, scope)?
        {
            return Ok(res);
        }
        if self.rewrites
            && func.recursive
            && !self.in_const
            && self.arms.is_none()
            && self.inlined < MAX_INLINED
            && let Some(res) = self.try_tail_rec_loop(f, args, scope)?
        {
            return Ok(res);
        }
        if func.recursive || self.inlined >= MAX_INLINED {
            let regs: Vec<Reg> = args.iter().map(|a| self.expr(a, scope)).collect::<R<_>>()?;
            let func = self.function_index(f);
            let start = self.code.args.len() as u32;
            self.code.args.extend(regs);
            let dst = self.reg();
            self.emit(Inst::CallFn { func, args: start, dst });
            return Ok(dst);
        }
        if let Some(at) = self.shared_call(f, args, scope) {
            return self.use_shared(at, f, args, scope);
        }
        self.inline_call(f, args, scope)
    }

    /// Compiles recursive sequence builders of the shape
    /// `fn f(n: Int, ...) -> Seq<T> { if n <= 0 { [] } else { f(n - 1, ...).push(elem(n)) } }`
    /// into a zero-recursion `BuildStart(Seq)` + `IterRange(1..=n)` + `BuildPush` + `BuildFinish(Seq)`.
    fn try_seq_from_loop(&mut self, f: FnId, args: &[Expr], scope: &mut Scope) -> R<Option<Reg>> {
        if args.iter().any(|a| self.state_of(a, scope).is_some()) {
            return Ok(None);
        }
        let func = &self.p.fns[f.index()];
        let ExprKind::If { cond, then: empty_expr, otherwise } = &func.body.kind else {
            return Ok(None);
        };
        if !matches!(&empty_expr.kind, ExprKind::Seq(xs) if xs.is_empty()) {
            return Ok(None);
        }
        // Match `n <= 0` or `0 >= n` or `n == 0`.
        let n_idx = match &cond.kind {
            ExprKind::Binary(BinOp::Le | BinOp::Eq, lhs, rhs)
                if matches!(rhs.kind, ExprKind::Int(0)) =>
            {
                match lhs.kind {
                    ExprKind::Local(l) if l.index() < args.len() => Some(l.index()),
                    _ => None,
                }
            }
            ExprKind::Binary(BinOp::Ge | BinOp::Eq, lhs, rhs)
                if matches!(lhs.kind, ExprKind::Int(0)) =>
            {
                match rhs.kind {
                    ExprKind::Local(l) if l.index() < args.len() => Some(l.index()),
                    _ => None,
                }
            }
            _ => None,
        };
        let Some(n_idx) = n_idx else {
            return Ok(None);
        };
        let n_local = LocalId(n_idx as u32);
        let ExprKind::Builtin(Builtin::Push, push_args) = &otherwise.kind else {
            return Ok(None);
        };
        if push_args.len() != 2 {
            return Ok(None);
        }
        let ExprKind::Call(cf, cargs) = &push_args[0].kind else {
            return Ok(None);
        };
        if *cf != f || cargs.len() != args.len() {
            return Ok(None);
        }
        let args_ok = cargs.iter().enumerate().all(|(i, ca)| {
            if i == n_idx {
                matches!(
                    &ca.kind,
                    ExprKind::Binary(BinOp::Sub, a, b)
                        if matches!(a.kind, ExprKind::Local(l) if l == n_local)
                            && matches!(b.kind, ExprKind::Int(1))
                )
            } else {
                matches!(ca.kind, ExprKind::Local(l) if l == LocalId(i as u32))
            }
        });
        if !args_ok {
            return Ok(None);
        }
        let elem_expr = &push_args[1];
        let mut elem_has_rec = false;
        elem_expr.visit(&mut |n| {
            if matches!(n.kind, ExprKind::Call(cf, _) if cf == f) {
                elem_has_rec = true;
            }
        });
        if elem_has_rec {
            return Ok(None);
        }
        let mut sub = Scope::new(func.locals.len());
        let mut n_reg = 0;
        for (i, a) in args.iter().enumerate() {
            let r = self.expr(a, scope)?;
            if i == n_idx {
                n_reg = r;
            }
            sub.set(LocalId(i as u32), Bind::Reg(r));
        }
        let b = self.builder();
        self.emit(Inst::BuildStart { b });
        let it = self.code.iters;
        self.code.iters += 1;
        let one = self.konst(Word::int(1));
        self.emit(Inst::IterRange { it, lo: one, hi: n_reg, inclusive: true });
        let (top, done) = (self.label(), self.label());
        let idx_reg = self.reg();
        self.place(top);
        self.emit(Inst::IterNext { it, dst: idx_reg, done });
        sub.set(n_local, Bind::Reg(idx_reg));
        self.inlined += 1;
        let v = self.expr(elem_expr, &mut sub);
        self.inlined -= 1;
        let v = v?;
        self.emit(Inst::BuildPush { b, src: v });
        self.emit(Inst::Jump { to: top });
        self.place(done);
        let dst = self.reg();
        self.emit(Inst::BuildFinish { b, dst, kind: Build::Seq });
        Ok(Some(dst))
    }

    /// Compiles 100% tail-recursive functions (e.g. `__seq_map`, `__seq_filter`, `__seq_flat_map`,
    /// `_fold_seq_0`) into a flat inline register-update `Jump` loop with zero `CallFn`/`RetFn`
    /// frame overhead. When a parameter is an empty-sequence accumulator that only receives
    /// `push`/`concat` updates and is returned in every base case, it is promoted to a private
    /// `Build::Seq` builder with a single final intern instead of copying/interning every prefix.
    fn try_tail_rec_loop(&mut self, f: FnId, args: &[Expr], scope: &mut Scope) -> R<Option<Reg>> {
        fn has_call(e: &Expr, f: FnId) -> bool {
            let mut found = false;
            e.visit(&mut |n| {
                if matches!(n.kind, ExprKind::Call(cf, _) if cf == f) {
                    found = true;
                }
            });
            found
        }
        fn mentions_local(e: &Expr, target: LocalId) -> bool {
            let mut found = false;
            e.visit(&mut |n| {
                if matches!(n.kind, ExprKind::Local(l) if l == target) {
                    found = true;
                }
            });
            found
        }
        fn pat_binds_local(pat: &Pattern, target: LocalId) -> bool {
            match pat {
                Pattern::Bind(l) => *l == target,
                Pattern::Struct(_, ps)
                | Pattern::Tuple(ps)
                | Pattern::Ctor(_, _, ps)
                | Pattern::Or(ps) => ps.iter().any(|p| pat_binds_local(p, target)),
                _ => false,
            }
        }
        fn valid_seq_acc_update(e: &Expr, acc: LocalId) -> bool {
            match &e.kind {
                ExprKind::Local(l) => *l == acc,
                ExprKind::Builtin(Builtin::Push, xs) if xs.len() == 2 => {
                    matches!(xs[0].kind, ExprKind::Local(l) if l == acc)
                        && !mentions_local(&xs[1], acc)
                }
                ExprKind::Binary(BinOp::Concat, lhs, rhs) => {
                    matches!(lhs.kind, ExprKind::Local(l) if l == acc) && !mentions_local(rhs, acc)
                }
                ExprKind::If { cond, then, otherwise } => {
                    !mentions_local(cond, acc)
                        && valid_seq_acc_update(then, acc)
                        && valid_seq_acc_update(otherwise, acc)
                }
                _ => false,
            }
        }
        fn valid_seq_acc_body(e: &Expr, f: FnId, acc_idx: usize, acc: LocalId) -> bool {
            match &e.kind {
                ExprKind::Call(cf, cargs) if *cf == f => cargs.iter().enumerate().all(|(i, a)| {
                    if i == acc_idx {
                        valid_seq_acc_update(a, acc)
                    } else {
                        !mentions_local(a, acc)
                    }
                }),
                ExprKind::If { cond, then, otherwise } => {
                    !mentions_local(cond, acc)
                        && valid_seq_acc_body(then, f, acc_idx, acc)
                        && valid_seq_acc_body(otherwise, f, acc_idx, acc)
                }
                ExprKind::Let { local, value, body } => {
                    !mentions_local(value, acc)
                        && *local != acc
                        && valid_seq_acc_body(body, f, acc_idx, acc)
                }
                ExprKind::Match { scrutinee, arms } => {
                    !mentions_local(scrutinee, acc)
                        && arms.iter().all(|(pat, arm)| {
                            !pat_binds_local(pat, acc) && valid_seq_acc_body(arm, f, acc_idx, acc)
                        })
                }
                _ => matches!(e.kind, ExprKind::Local(l) if l == acc),
            }
        }
        fn only_tail_calls(e: &Expr, f: FnId, arity: usize) -> bool {
            match &e.kind {
                ExprKind::Call(cf, cargs) if *cf == f => {
                    cargs.len() == arity && cargs.iter().all(|a| !has_call(a, f))
                }
                ExprKind::If { cond, then, otherwise } => {
                    !has_call(cond, f)
                        && only_tail_calls(then, f, arity)
                        && only_tail_calls(otherwise, f, arity)
                }
                ExprKind::Let { value, body, .. } => {
                    !has_call(value, f) && only_tail_calls(body, f, arity)
                }
                ExprKind::Match { scrutinee, arms } => {
                    !has_call(scrutinee, f)
                        && arms.iter().all(|(_, arm)| only_tail_calls(arm, f, arity))
                }
                _ => !has_call(e, f),
            }
        }
        if args.iter().any(|a| self.state_of(a, scope).is_some()) {
            return Ok(None);
        }
        let func = &self.p.fns[f.index()];
        if !has_call(&func.body, f) || !only_tail_calls(&func.body, f, args.len()) {
            return Ok(None);
        }
        let seq_acc_idx = args.iter().enumerate().find_map(|(i, a)| {
            if matches!(&a.kind, ExprKind::Seq(xs) if xs.is_empty())
                && valid_seq_acc_body(&func.body, f, i, LocalId(i as u32))
            {
                Some(i)
            } else {
                None
            }
        });
        let seq_acc = seq_acc_idx.map(|idx| (idx, self.builder()));
        let mut param_regs = Vec::with_capacity(args.len());
        let mut sub = Scope::new(func.locals.len());
        for (i, a) in args.iter().enumerate() {
            if let Some((acc_idx, b)) = seq_acc
                && i == acc_idx
            {
                self.emit(Inst::BuildStart { b });
                param_regs.push(0);
                continue;
            }
            let init_r = self.expr(a, scope)?;
            let p_reg = self.reg();
            self.emit(Inst::Move { dst: p_reg, src: init_r });
            param_regs.push(p_reg);
            sub.set(LocalId(i as u32), Bind::Reg(p_reg));
        }
        let dst = self.reg();
        let top = self.label();
        let done = self.label();
        self.place(top);
        self.inlined += 1;
        let res =
            self.emit_tail_body(&func.body, f, &param_regs, seq_acc, top, done, dst, &mut sub);
        self.inlined -= 1;
        res?;
        self.place(done);
        Ok(Some(dst))
    }

    fn emit_seq_acc_update(&mut self, e: &Expr, b: u32, scope: &mut Scope) -> R<()> {
        match &e.kind {
            ExprKind::Local(_) => Ok(()),
            ExprKind::Builtin(Builtin::Push, xs) => {
                let v = self.expr(&xs[1], scope)?;
                self.emit(Inst::BuildPush { b, src: v });
                Ok(())
            }
            ExprKind::Binary(BinOp::Concat, _, piece) => {
                let seq_r = self.expr(piece, scope)?;
                let it = self.code.iters;
                self.code.iters += 1;
                self.emit(Inst::IterStart { it, src: seq_r });
                self.hint_last(SetDom::NeverBitset);
                let (ltop, ldone) = (self.label(), self.label());
                let el = self.reg();
                self.place(ltop);
                self.emit(Inst::IterNext { it, dst: el, done: ldone });
                self.emit(Inst::BuildPush { b, src: el });
                self.emit(Inst::Jump { to: ltop });
                self.place(ldone);
                Ok(())
            }
            ExprKind::If { cond, then, otherwise } => {
                let c = self.expr(cond, scope)?;
                let els = self.label();
                let end = self.label();
                self.emit(Inst::Test { cond: c, when: false, to: els });
                self.emit_seq_acc_update(then, b, &mut scope.clone())?;
                self.emit(Inst::Jump { to: end });
                self.place(els);
                self.emit_seq_acc_update(otherwise, b, &mut scope.clone())?;
                self.place(end);
                Ok(())
            }
            _ => unreachable!("validated by valid_seq_acc_update"),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_tail_body(
        &mut self,
        e: &Expr,
        f: FnId,
        param_regs: &[Reg],
        seq_acc: Option<(usize, u32)>,
        top: Label,
        done: Label,
        dst: Reg,
        scope: &mut Scope,
    ) -> R<()> {
        match &e.kind {
            ExprKind::Call(cf, cargs) if *cf == f => {
                let mut next_vals = Vec::with_capacity(cargs.len());
                for (i, ca) in cargs.iter().enumerate() {
                    if let Some((acc_idx, b)) = seq_acc
                        && i == acc_idx
                    {
                        self.emit_seq_acc_update(ca, b, scope)?;
                        next_vals.push(0);
                    } else {
                        next_vals.push(self.expr(ca, scope)?);
                    }
                }
                for (i, (&p, v)) in param_regs.iter().zip(next_vals).enumerate() {
                    if seq_acc.is_some_and(|(acc_idx, _)| i == acc_idx) {
                        continue;
                    }
                    if p != v {
                        self.emit(Inst::Move { dst: p, src: v });
                    }
                }
                self.emit(Inst::Jump { to: top });
                Ok(())
            }
            ExprKind::If { cond, then, otherwise } => {
                let c = self.expr(cond, scope)?;
                let els = self.label();
                self.emit(Inst::Test { cond: c, when: false, to: els });
                self.emit_tail_body(
                    then,
                    f,
                    param_regs,
                    seq_acc,
                    top,
                    done,
                    dst,
                    &mut scope.clone(),
                )?;
                self.place(els);
                self.emit_tail_body(
                    otherwise,
                    f,
                    param_regs,
                    seq_acc,
                    top,
                    done,
                    dst,
                    &mut scope.clone(),
                )
            }
            ExprKind::Let { local, value, body } => {
                let mut inner = scope.clone();
                let bind = self.bind_value(value, &mut inner)?;
                inner.set(*local, bind);
                self.emit_tail_body(body, f, param_regs, seq_acc, top, done, dst, &mut inner)
            }
            ExprKind::Match { scrutinee, arms } => {
                let v = self.expr(scrutinee, scope)?;
                for (pat, arm) in arms {
                    let next = self.label();
                    let mut arm_scope = scope.clone();
                    self.pattern(pat, v, scrutinee.ty, &mut arm_scope, next)?;
                    self.emit_tail_body(
                        arm,
                        f,
                        param_regs,
                        seq_acc,
                        top,
                        done,
                        dst,
                        &mut arm_scope,
                    )?;
                    self.place(next);
                }
                self.fail("no arm of the match matched", ErrorKind::Undefined);
                Ok(())
            }
            _ => {
                if let Some((_, b)) = seq_acc {
                    self.emit(Inst::BuildFinish { b, dst, kind: Build::Seq });
                } else {
                    let v = self.expr(e, scope)?;
                    self.emit(Inst::Move { dst, src: v });
                }
                self.emit(Inst::Jump { to: done });
                Ok(())
            }
        }
    }

    /// The index of a subroutine function's code, which is compiled after the entries.
    fn function_index(&mut self, f: FnId) -> u32 {
        if self.arms.is_some() {
            self.stepped.insert(f);
        }
        if let Some(i) = self.fns.get(&f) {
            return *i;
        }
        let at = self.label();
        self.code.functions.push(FnCode {
            at,
            params: Vec::new(),
            regs: (0, 0),
            iters: (0, 0),
            builders: (0, 0),
        });
        let i = self.code.functions.len() as u32 - 1;
        self.fns.insert(f, i);
        self.pending.push(f);
        i
    }

    /// Whether `action(args)` has a successor: the action's code, stopping at its first yield.
    /// `Builtin::Defined`: `e`, or false if evaluating it is undefined. `e` runs in a `Try`
    /// region whose handler sets the result to false. An `enabled` it wraps directly is
    /// lenient: a branch of the action that is undefined yields nothing, and the others are
    /// still tried, so the answer doesn't depend on the order of the branches.
    fn defined(&mut self, e: &Expr, scope: &mut Scope) -> R<Reg> {
        let dst = self.reg();
        let owner = self.owner.or_else(|| self.actions.last().map(|f| f.action));
        let outer = std::mem::replace(&mut self.owner, owner);
        let (handler, end) = (self.label(), self.label());
        let site = self.try_site();
        self.emit(Inst::Try { handler, site });
        let v = match &e.kind {
            ExprKind::Enabled(action, args) => self.enabled_as(*action, args, scope, true)?,
            _ => self.expr(e, scope)?,
        };
        self.emit(Inst::EndTry);
        self.emit(Inst::Move { dst, src: v });
        self.emit(Inst::Jump { to: end });
        self.place(handler);
        self.emit(Inst::Const { dst, w: Word::FALSE });
        self.place(end);
        self.owner = outer;
        Ok(dst)
    }

    /// A new `Try` region's site, owned by the goal being compiled.
    fn try_site(&mut self) -> u32 {
        self.code.tries.push(crate::code::TrySite { owner: self.owner });
        self.code.caught.push(std::sync::atomic::AtomicBool::new(false));
        self.code.tries.len() as u32 - 1
    }

    /// `then`, compiled in a `Try` region of its own when the action is lenient: an
    /// undefined error in it ends only it, and the code after it goes on.
    fn region(&mut self, then: impl FnOnce(&mut Self) -> R<()>) -> R<()> {
        if !self.lenient {
            return then(self);
        }
        let handler = self.label();
        let site = self.try_site();
        self.emit(Inst::Try { handler, site });
        then(self)?;
        self.emit(Inst::EndTry);
        self.place(handler);
        Ok(())
    }

    fn enabled(&mut self, action: ActionId, args: &[Expr], scope: &mut Scope) -> R<Reg> {
        self.enabled_as(action, args, scope, false)
    }

    /// `enabled(action(args))`, lenient or not ([`Compiler::defined`]).
    fn enabled_as(
        &mut self,
        action: ActionId,
        args: &[Expr],
        scope: &mut Scope,
        lenient: bool,
    ) -> R<Reg> {
        let p = self.p;
        let a = &p.actions[action.index()];
        if self.actions.iter().any(|f| f.action == action) {
            return Err(Error::new(format!("the action {} calls itself", a.name)).at(a.span));
        }
        let mut inner = Scope::new(a.locals.len());
        for (i, arg) in args.iter().enumerate() {
            let bind = self.bind_value(arg, scope)?;
            inner.set(LocalId(i as u32), bind);
        }
        // `enabled` asks of every step the action can make, whatever a gate says.
        let gates = self.gates.take();
        let reg = self.fresh(Word::FALSE);
        let mark = self.reg();
        let done = self.label();
        self.emit(Inst::StackMark { dst: mark });
        self.actions.push(Frame { action, args: Vec::new(), names: false });
        let body = self.body(action);
        let outer = std::mem::replace(&mut self.lenient, lenient);
        let stepped = self.step(&body, &mut inner, Yield::Flag { reg, mark, done });
        self.lenient = outer;
        self.gates = gates;
        stepped?;
        self.actions.pop();
        self.place(done);
        Ok(reg)
    }

    /// `base` with the value at `path` replaced by `value`.
    fn update_path(
        &mut self,
        base: Reg,
        ty: Ty,
        path: &[PathStep],
        value: &Expr,
        scope: &mut Scope,
    ) -> R<Reg> {
        let p = self.p;
        let Some((step, rest)) = path.split_first() else {
            return self.expr(value, scope);
        };
        let dst = self.reg();
        match step {
            PathStep::Field(i) | PathStep::Component(i) => {
                let new = if rest.is_empty() {
                    self.expr(value, scope)?
                } else {
                    let inner = self.reg();
                    self.emit(Inst::Field { dst: inner, src: base, index: *i });
                    let inner_ty = self.component_ty(ty, *i)?;
                    self.update_path(inner, inner_ty, rest, value, scope)?
                };
                self.emit(Inst::SetField { dst, src: base, index: *i, value: new });
            }
            PathStep::Index(key) => {
                let k = self.expr(key, scope)?;
                let (get, put, inner_ty) = match p.ty(ty) {
                    Type::Map(_, v) => (Op2::Get, Op3::Put, *v),
                    Type::Seq(t) => (Op2::Index, Op3::SetIndex, *t),
                    _ => {
                        return Err(self.error(
                            "an update that indexes a value that isn't a map or a sequence",
                        ));
                    }
                };
                let new = if rest.is_empty() {
                    self.expr(value, scope)?
                } else {
                    let inner = self.op2(get, base, k);
                    self.update_path(inner, inner_ty, rest, value, scope)?
                };
                self.emit(Inst::Op3 { op: put, dst, a: base, b: k, c: new });
            }
        }
        Ok(dst)
    }

    /// The type of field or component `i` of a struct or tuple type.
    fn component_ty(&self, ty: Ty, i: u32) -> R<Ty> {
        let p = self.p;
        match p.ty(ty) {
            Type::Def(id) => match &p.def(*id).kind {
                TypeDefKind::Struct(fields) => Ok(fields[i as usize].ty),
                _ => Err(self.error("a field of a type that isn't a struct")),
            },
            Type::Tuple(tys) => Ok(tys[i as usize]),
            _ => Err(self.error("a field of a value that isn't a struct or a tuple")),
        }
    }

    // Domains and patterns.

    /// The range from `lo` to `hi`, if they are known and it is short.
    fn known_range(&mut self, lo: Reg, hi: Reg, inclusive: bool) -> Option<Reg> {
        let (lo, hi) = (self.known(lo)?, self.known(hi)?);
        let (a, b) = (lo.as_small()?, hi.as_small()?);
        if b.checked_sub(a)? > FOLD_MAX as i64 {
            return None;
        }
        let range = if inclusive { self.heap.range(lo, hi) } else { self.heap.range_excl(lo, hi) };
        let w = range.ok()?;
        Some(self.konst(w))
    }

    /// A loop over a domain's elements, in order, with `body` compiled once inside it.
    fn each(
        &mut self,
        domain: &Domain,
        scope: &mut Scope,
        mut body: impl FnMut(&mut Self, &mut Scope, Reg) -> R<()>,
    ) -> R<()> {
        self.each_bind(domain, scope, None, false, |c, scope, bind| match bind {
            Bind::Reg(elem) => body(c, scope, elem),
            _ => unreachable!("non-deferred each binds a register"),
        })
    }

    /// Like [`Compiler::each`], but with `body` compiled once for each element when the domain
    /// is a small set known now (`Compiler::unroll`).
    fn each_unrolled(
        &mut self,
        domain: &Domain,
        scope: &mut Scope,
        mut body: impl FnMut(&mut Self, &mut Scope, Reg) -> R<()>,
    ) -> R<()> {
        self.each_kind(domain, scope, None, false, true, |c, scope, bind| match bind {
            Bind::Reg(elem) => body(c, scope, elem),
            _ => unreachable!("non-deferred each binds a register"),
        })
    }

    /// Like [`Compiler::each`], placing `Split` before lazy element materialization
    /// (`MapAt` / `SubsetAt`) when `init` is split across workers so skipped iterations never
    /// construct maps or subsets. When `defer_map` is true, a `maps(K, V)` loop binds
    /// `Bind::MapAt` so slotted state fields can be written directly via `StoreMapAt`.
    fn each_bind(
        &mut self,
        domain: &Domain,
        scope: &mut Scope,
        split: Option<(u32, bool)>,
        defer_map: bool,
        body: impl FnMut(&mut Self, &mut Scope, Bind) -> R<()>,
    ) -> R<()> {
        self.each_kind(domain, scope, split, defer_map, false, body)
    }

    /// The number of a new iterator.
    fn iterator(&mut self) -> u32 {
        let it = self.code.iters;
        self.code.iters += 1;
        it
    }

    fn each_kind(
        &mut self,
        domain: &Domain,
        scope: &mut Scope,
        split: Option<(u32, bool)>,
        defer_map: bool,
        unroll: bool,
        mut body: impl FnMut(&mut Self, &mut Scope, Bind) -> R<()>,
    ) -> R<()> {
        enum Lazy {
            Direct,
            Map { keys: Reg, vals: Reg },
            Subset { src: Reg },
        }
        // A choice step reads the number its loop will get, so that loop takes it first. One that
        // may be unrolled takes it only once it has to be a loop: a VM holds an iterator for each.
        let reserved = (!unroll).then(|| self.iterator());
        // Fast path: iterating `S - {x}` (or `S - {x} - {y}`) without `split` peels singleton
        // exclusions and iterates `S` directly, skipping excluded elements (zero set-diff alloc,
        // zero `Store::intern`, exact canonical order preserved).
        if self.rewrites
            && split.is_none()
            && !defer_map
            && let Domain::Set(set_expr) = domain
        {
            let mut set_ref: &Expr = set_expr;
            let mut peeled = Vec::new();
            while let ExprKind::Binary(BinOp::Diff, lhs, rhs) = &set_ref.kind
                && let ExprKind::Set(xs) = &rhs.kind
                && xs.len() == 1
            {
                peeled.push(&xs[0]);
                set_ref = lhs.as_ref();
            }
            if !peeled.is_empty() {
                let src = self.expr(set_ref, scope)?;
                // Evaluate excluded elements in left-to-right order (outermost last).
                let mut skip_vals = Vec::with_capacity(peeled.len());
                for x in peeled.into_iter().rev() {
                    skip_vals.push(self.expr(x, scope)?);
                }
                if unroll && self.unroll(src, &skip_vals, scope, &mut body)? {
                    return Ok(());
                }
                let it = reserved.unwrap_or_else(|| self.iterator());
                let s_dom = self.set_dom_of(set_ref.ty);
                self.emit(Inst::IterStart { it, src });
                self.hint_last(s_dom);
                let (top, done) = (self.label(), self.label());
                let raw = self.reg();
                self.place(top);
                self.emit(Inst::IterNext { it, dst: raw, done });
                for sv in skip_vals {
                    let eq = self.op2(Op2::Eq, raw, sv);
                    self.emit(Inst::Test { cond: eq, when: true, to: top });
                }
                body(self, scope, Bind::Reg(raw))?;
                self.emit(Inst::Jump { to: top });
                self.place(done);
                return Ok(());
            }
        }
        let (it, lazy) = match domain {
            Domain::Set(set) => match &set.kind {
                ExprKind::Builtin(Builtin::RangeSet, args) => {
                    let (lo, hi) = (self.expr(&args[0], scope)?, self.expr(&args[1], scope)?);
                    if unroll
                        && let Some(src) = self.known_range(lo, hi, true)
                        && self.unroll(src, &[], scope, &mut body)?
                    {
                        return Ok(());
                    }
                    let it = reserved.unwrap_or_else(|| self.iterator());
                    self.emit(Inst::IterRange { it, lo, hi, inclusive: true });
                    (it, Lazy::Direct)
                }
                ExprKind::Builtin(Builtin::RangeSetExcl, args) => {
                    let (lo, hi) = (self.expr(&args[0], scope)?, self.expr(&args[1], scope)?);
                    if unroll
                        && let Some(src) = self.known_range(lo, hi, false)
                        && self.unroll(src, &[], scope, &mut body)?
                    {
                        return Ok(());
                    }
                    let it = reserved.unwrap_or_else(|| self.iterator());
                    self.emit(Inst::IterRange { it, lo, hi, inclusive: false });
                    (it, Lazy::Direct)
                }
                ExprKind::Builtin(Builtin::Maps, args) => {
                    let (keys, vals) = (self.expr(&args[0], scope)?, self.expr(&args[1], scope)?);
                    let it = reserved.unwrap_or_else(|| self.iterator());
                    let outer = std::mem::replace(&mut self.span, set.span);
                    self.emit(Inst::IterMaps { it, keys, vals });
                    self.span = outer;
                    (it, Lazy::Map { keys, vals })
                }
                ExprKind::Builtin(Builtin::Subsets, args) => {
                    let src = self.expr(&args[0], scope)?;
                    let it = reserved.unwrap_or_else(|| self.iterator());
                    let outer = std::mem::replace(&mut self.span, set.span);
                    self.emit(Inst::IterSubsets { it, src });
                    self.span = outer;
                    (it, Lazy::Subset { src })
                }
                _ => {
                    let src = self.expr(set, scope)?;
                    if unroll && self.unroll(src, &[], scope, &mut body)? {
                        return Ok(());
                    }
                    let it = reserved.unwrap_or_else(|| self.iterator());
                    let s_dom = self.set_dom_of(set.ty);
                    self.emit(Inst::IterStart { it, src });
                    self.hint_last(s_dom);
                    (it, Lazy::Direct)
                }
            },
            Domain::Type(ty) => {
                let w = self.type_values(*ty)?;
                let src = self.konst(w);
                if unroll && self.unroll(src, &[], scope, &mut body)? {
                    return Ok(());
                }
                let it = reserved.unwrap_or_else(|| self.iterator());
                let s_dom = self.elem_set_dom(*ty);
                self.emit(Inst::IterStart { it, src });
                self.hint_last(s_dom);
                (it, Lazy::Direct)
            }
            // A sequence's words are its elements, in order.
            Domain::Seq(seq) => {
                let src = self.expr(seq, scope)?;
                let it = reserved.unwrap_or_else(|| self.iterator());
                self.emit(Inst::IterStart { it, src });
                self.hint_last(SetDom::NeverBitset);
                (it, Lazy::Direct)
            }
        };
        let (top, done) = (self.label(), self.label());
        let raw = self.reg();
        self.place(top);
        self.emit(Inst::IterNext { it, dst: raw, done });
        let skip = split.map(|(split_it, nested)| {
            let skip = self.label();
            self.emit(Inst::Split { it: split_it, nested, skip });
            skip
        });
        let bind = match lazy {
            Lazy::Direct => Bind::Reg(raw),
            Lazy::Map { keys, vals } if defer_map => Bind::MapAt { keys, vals, idx: raw },
            Lazy::Map { keys, vals } => {
                let elem = self.reg();
                self.emit(Inst::Op3 { op: Op3::MapAt, dst: elem, a: keys, b: vals, c: raw });
                Bind::Reg(elem)
            }
            Lazy::Subset { src } => {
                let elem = self.reg();
                self.emit(Inst::Op2 { op: Op2::SubsetAt, dst: elem, a: src, b: raw });
                Bind::Reg(elem)
            }
        };
        body(self, scope, bind)?;
        if let Some(skip) = skip {
            self.emit(Inst::Unsplit);
            self.place(skip);
        }
        self.emit(Inst::Jump { to: top });
        self.place(done);
        Ok(())
    }

    /// A sum under a symmetry: its positive and its negative values add up apart, and it
    /// stops the check if either part passes an `Int`. Whether a running total overflows
    /// depends on the order of the values, which compares atoms, so the symmetric evaluator
    /// refuses a sum that can overflow in some order (RFD0007). The two parts' total can't
    /// overflow, one being at least 0 and the other at most 0.
    fn sum_apart(
        &mut self,
        binders: &[(LocalId, Domain)],
        value: &Expr,
        scope: &mut Scope,
    ) -> R<Reg> {
        let zero = self.heap.int(0);
        let (lo, hi) = (self.heap.int(i64::MIN), self.heap.int(i64::MAX));
        let (lo, hi, nought) = (self.konst(lo), self.konst(hi), self.konst(zero));
        let (pos, neg) = (self.fresh(zero), self.fresh(zero));
        self.nest(binders, scope, &mut |c, scope| {
            let v = c.expr(value, scope)?;
            let below = c.op2(Op2::Lt, v, nought);
            let (up, fits, end) = (c.label(), c.label(), c.label());
            c.emit(Inst::Test { cond: below, when: false, to: up });
            // neg + v < MIN, as neg < MIN - v, which is in range for v < 0.
            let room = c.op2(Op2::Sub, lo, v);
            let over = c.op2(Op2::Lt, neg, room);
            c.emit(Inst::Test { cond: over, when: false, to: fits });
            c.fail(SUM, ErrorKind::Internal);
            c.place(fits);
            let less = c.op2(Op2::Add, neg, v);
            c.emit(Inst::Move { dst: neg, src: less });
            c.emit(Inst::Jump { to: end });
            c.place(up);
            // pos + v > MAX, as MAX - v < pos, which is in range for v >= 0.
            let (room, fits) = (c.op2(Op2::Sub, hi, v), c.label());
            let over = c.op2(Op2::Lt, room, pos);
            c.emit(Inst::Test { cond: over, when: false, to: fits });
            c.fail(SUM, ErrorKind::Internal);
            c.place(fits);
            let more = c.op2(Op2::Add, pos, v);
            c.emit(Inst::Move { dst: pos, src: more });
            c.place(end);
            Ok(())
        })?;
        Ok(self.op2(Op2::Add, pos, neg))
    }

    /// Whether a loop over `domain` visits atoms of a type the model's symmetry permutes, in
    /// spock's order, which compares atoms. Then `all`, `any` and `choose` over it evaluate
    /// every element rather than stopping at the first that decides them: stopping early
    /// would make whether a state errors depend on the atoms' names, so the state kept for a
    /// class could hide an error its renamings have (RFD0007, "The symmetric evaluator").
    fn atom_ordered(&self, domain: &Domain) -> bool {
        // A sequence is visited by position, which renaming atoms doesn't change.
        let ty = match domain {
            Domain::Type(ty) => *ty,
            Domain::Set(set) => set.ty,
            Domain::Seq(_) => return false,
        };
        self.permuted.as_ref().is_some_and(|m| m.ty(self.p, ty))
    }

    /// Like [`Compiler::nest`], but for order- and duplicate-invariant consumers (`all`/`exists`
    /// and `x in { ... }`): walks `seq.elements()` directly without materializing a set, and
    /// fuses single-binder non-constant `SetOf` domains (and 1-hop non-memoized helpers
    /// returning a `SetOf` that depend on an enclosing binder, like `children(dag, v)`) directly
    /// into the loop without defeating loop-invariant hoisting or `cur_memo`.
    fn nest_unordered(
        &mut self,
        binders: &[(LocalId, Domain)],
        body_can_fail: bool,
        scope: &mut Scope,
        inner: &mut dyn FnMut(&mut Self, &mut Scope) -> R<()>,
    ) -> R<()> {
        let Some(((local, domain), rest)) = binders.split_first() else {
            return inner(self, scope);
        };
        // Walk a sequence directly instead of building `seq.elements()` when neither the body
        // nor any remaining binder domain can fail, and arm recording is off (sequence order
        // differs from canonical set order, which can change short-circuit arm hits under
        // `check_arms`, while duplicates are harmless for order- and duplicate-invariant
        // consumers).
        if self.rewrites
            && self.arms.is_none()
            && !body_can_fail
            && rest.iter().all(|(_, d)| !self.hoist.domain_can_fail(d))
            && let Domain::Set(set) = domain
            && let ExprKind::Builtin(Builtin::Elements, args) = &set.kind
            && args.len() == 1
        {
            let seq = self.expr(&args[0], scope)?;
            let it = self.code.iters;
            self.code.iters += 1;
            self.emit(Inst::IterStart { it, src: seq });
            self.hint_last(SetDom::NeverBitset);
            let (top, done) = (self.label(), self.label());
            let elem = self.reg();
            self.place(top);
            self.emit(Inst::IterNext { it, dst: elem, done });
            let mut body_scope = scope.clone();
            body_scope.set(*local, Bind::Reg(elem));
            self.active_quant_locals.push(*local);
            let r = self.where_bound(*local, &mut body_scope, |c, scope| {
                c.nest_unordered(rest, body_can_fail, scope, inner)
            });
            self.active_quant_locals.pop();
            r?;
            self.emit(Inst::Jump { to: top });
            self.place(done);
            return Ok(());
        }
        let mentions_active = |e: &Expr, active: &[LocalId]| -> bool {
            if active.is_empty() {
                return true;
            }
            let mut hit = false;
            e.visit(&mut |n| {
                if let ExprKind::Local(l) = n.kind
                    && active.contains(&l)
                {
                    hit = true;
                }
            });
            hit
        };
        if self.rewrites
            && rest.is_empty()
            && let Domain::Set(set) = domain
            && !self.is_closed_const_root(set)
            && mentions_active(set, &self.active_quant_locals)
            && !self.hoist.can_fail(set)
        {
            if let ExprKind::SetOf { binders: inner_binders, filter, value } = &set.kind
                && inner_binders.len() == 1
            {
                let (inner_local, inner_dom) = &inner_binders[0];
                let is_identity = matches!(value.kind, ExprKind::Local(l) if l == *inner_local);
                let is_rel_image =
                    self.rel_image(inner_binders, filter.as_deref(), value).is_some();
                let can_fuse = !is_rel_image
                    && !self.hoist.domain_can_fail(inner_dom)
                    && filter.as_ref().is_none_or(|fl| !self.hoist.can_fail(fl))
                    && !self.hoist.can_fail(value)
                    && (!body_can_fail || is_identity);
                if can_fuse {
                    let mut inner_scope = scope.clone();
                    return self.nest_unordered(
                        inner_binders,
                        body_can_fail,
                        &mut inner_scope,
                        &mut |c, s| {
                            let skip = c.label();
                            if let Some(f) = filter {
                                let t = c.expr(f, s)?;
                                c.emit(Inst::Test { cond: t, when: false, to: skip });
                            }
                            let elem = c.expr(value, s)?;
                            let mut outer_scope = scope.clone();
                            outer_scope.set(*local, Bind::Reg(elem));
                            c.active_quant_locals.push(*local);
                            let r = c.where_bound(*local, &mut outer_scope, |c, s| inner(c, s));
                            c.active_quant_locals.pop();
                            r?;
                            c.place(skip);
                            Ok(())
                        },
                    );
                }
            }
            if let ExprKind::Call(f, args) = &set.kind
                && self.inlined < MAX_INLINED
                && !(args.len() == 1 && self.state_of(&args[0], scope) == Some(Src::Cur))
                && args.iter().any(|a| mentions_active(a, &self.active_quant_locals))
            {
                let func = &self.p.fns[f.index()];
                if !func.recursive
                    && let ExprKind::SetOf { binders: inner_binders, filter, value } =
                        &func.body.kind
                    && inner_binders.len() == 1
                {
                    let (inner_local, inner_dom) = &inner_binders[0];
                    let is_identity = matches!(value.kind, ExprKind::Local(l) if l == *inner_local);
                    let is_rel_image =
                        self.rel_image(inner_binders, filter.as_deref(), value).is_some();
                    let can_fuse = !is_rel_image
                        && !self.hoist.domain_can_fail(inner_dom)
                        && filter.as_ref().is_none_or(|fl| !self.hoist.can_fail(fl))
                        && !self.hoist.can_fail(value)
                        && (!body_can_fail || is_identity);
                    if can_fuse {
                        let mut fn_scope = Scope::new(func.locals.len());
                        for (i, arg) in args.iter().enumerate() {
                            let bind = self.bind_value(arg, scope)?;
                            fn_scope.set(LocalId(i as u32), bind);
                        }
                        self.inlined += 1;
                        let saved_active = std::mem::take(&mut self.active_quant_locals);
                        let res = self.nest_unordered(
                            inner_binders,
                            body_can_fail,
                            &mut fn_scope,
                            &mut |c, s| {
                                let skip = c.label();
                                if let Some(fl) = filter {
                                    let t = c.expr(fl, s)?;
                                    c.emit(Inst::Test { cond: t, when: false, to: skip });
                                }
                                let elem = c.expr(value, s)?;
                                let mut outer_scope = scope.clone();
                                outer_scope.set(*local, Bind::Reg(elem));
                                c.active_quant_locals = saved_active.clone();
                                c.active_quant_locals.push(*local);
                                let r = c.where_bound(*local, &mut outer_scope, |c, s| inner(c, s));
                                c.active_quant_locals.clear();
                                r?;
                                c.place(skip);
                                Ok(())
                            },
                        );
                        self.active_quant_locals = saved_active;
                        self.inlined -= 1;
                        return res;
                    }
                }
            }
        }
        self.each_unrolled(domain, scope, |c, scope, elem| {
            scope.set(*local, Bind::Reg(elem));
            c.active_quant_locals.push(*local);
            let r = c.where_bound(*local, scope, |c, scope| {
                c.nest_unordered(rest, body_can_fail, scope, inner)
            });
            c.active_quant_locals.pop();
            r
        })
    }

    /// The relational image a `SetOf` lowers to, if it's eligible. Both emission sites and both
    /// fusion exclusions in [`Compiler::nest_unordered`] ask here, so they can't disagree.
    ///
    /// Never while recording arms: the instruction evaluates `E` and the source up front, and
    /// would hit arms in them that the filter never reaches over an empty `V` or `vs`.
    fn rel_image<'a>(
        &mut self,
        binders: &'a [(LocalId, Domain)],
        filter: Option<&'a Expr>,
        value: &'a Expr,
    ) -> Option<RelImageMatch<'a>> {
        if !self.rewrites || self.arms.is_some() {
            return None;
        }
        match_rel_image_setof(&mut self.hoist, binders, filter, value)
    }

    fn emit_rel_image(&mut self, m: RelImageMatch<'_>, scope: &mut Scope) -> R<Reg> {
        let (op, verts, edges, third) = match m {
            RelImageMatch::Single { verts, edges, src } => (Op3::RelImage, verts, edges, src),
            RelImageMatch::Multi { verts, edges, from } => (Op3::RelImageSet, verts, edges, from),
        };
        let v_reg = self.expr(verts, scope)?;
        let e_reg = self.expr(edges, scope)?;
        let t_reg = self.expr(third, scope)?;
        let dst = self.reg();
        self.emit(Inst::Op3 { op, dst, a: e_reg, b: v_reg, c: t_reg });
        Ok(dst)
    }

    /// Loops over every combination of the binders' domains, a later domain seeing the
    /// earlier binders, with `inner` compiled once inside them.
    fn nest(
        &mut self,
        binders: &[(LocalId, Domain)],
        scope: &mut Scope,
        inner: &mut dyn FnMut(&mut Self, &mut Scope) -> R<()>,
    ) -> R<()> {
        match binders.split_first() {
            None => inner(self, scope),
            Some(((local, domain), rest)) => self.each_unrolled(domain, scope, |c, scope, elem| {
                scope.set(*local, Bind::Reg(elem));
                c.where_bound(*local, scope, |c, scope| c.nest(rest, scope, inner))
            }),
        }
    }

    /// Code that jumps to `fail` unless `v`, of type `ty`, matches `pattern`, and binds the
    /// pattern's locals if it does.
    fn pattern(
        &mut self,
        pattern: &Pattern,
        v: Reg,
        ty: Ty,
        scope: &mut Scope,
        fail: Label,
    ) -> R<()> {
        let p = self.p;
        match pattern {
            Pattern::Wild => {}
            Pattern::Bind(local) => {
                // Alternatives of an `or` bind a local in the same register.
                let r = match scope.locals[local.index()] {
                    Some(Bind::Reg(r)) => r,
                    _ => {
                        let r = self.reg();
                        scope.set(*local, Bind::Reg(r));
                        r
                    }
                };
                self.emit(Inst::Move { dst: r, src: v });
            }
            Pattern::Bool(b) => self.test_eq(v, Word::bool(*b), fail),
            Pattern::Int(n) => {
                let w = self.heap.int(*n);
                self.test_eq(v, w, fail);
            }
            Pattern::BitVec(n) => {
                let w = self.heap.bitvec(*n);
                self.test_eq(v, w, fail);
            }
            Pattern::Float(f) => {
                let w = self.heap.float(*f);
                self.test_eq(v, w, fail);
            }
            Pattern::Rational(r) => {
                let w = self.heap.rational(*r);
                self.test_eq(v, w, fail);
            }
            Pattern::Char(c) => {
                self.test_eq(v, Word::char(*c), fail);
            }
            Pattern::Str(s) => {
                let w = self.heap.string(s);
                self.test_eq(v, w, fail);
            }
            Pattern::Atom(t, i) => self.test_eq(v, Word::atom(t.0, *i), fail),
            Pattern::Ctor(t, i, fields) => {
                let ctor = self.op1(Op1::CtorOf, v);
                self.test_eq(ctor, Word::ctor(t.0, *i), fail);
                let TypeDefKind::Variant(ctors) = &p.def(*t).kind else {
                    return Err(self.error("a constructor pattern on a type that isn't a variant"));
                };
                let decl = &ctors[*i as usize];
                for (j, sub) in fields.iter().enumerate() {
                    if matches!(sub, Pattern::Wild) {
                        continue;
                    }
                    let r = self.reg();
                    self.emit(Inst::Payload { dst: r, src: v, index: j as u32 });
                    self.pattern(sub, r, decl.fields[j].ty, scope, fail)?;
                }
            }
            Pattern::Struct(id, items) => {
                let TypeDefKind::Struct(fields) = &p.def(*id).kind else {
                    return Err(self.error("a struct pattern on a non-struct type"));
                };
                for (j, sub) in items.iter().enumerate() {
                    if matches!(sub, Pattern::Wild) {
                        continue;
                    }
                    let r = self.reg();
                    self.emit(Inst::Field { dst: r, src: v, index: j as u32 });
                    self.pattern(sub, r, fields[j].ty, scope, fail)?;
                }
            }
            Pattern::Tuple(items) => {
                let Type::Tuple(tys) = p.ty(ty) else {
                    return Err(self.error("a tuple pattern on a value that isn't a tuple"));
                };
                for (j, sub) in items.iter().enumerate() {
                    if matches!(sub, Pattern::Wild) {
                        continue;
                    }
                    let r = self.reg();
                    self.emit(Inst::Field { dst: r, src: v, index: j as u32 });
                    self.pattern(sub, r, tys[j], scope, fail)?;
                }
            }
            Pattern::Or(alternatives) => {
                let matched = self.label();
                for (k, alt) in alternatives.iter().enumerate() {
                    if k + 1 == alternatives.len() {
                        self.pattern(alt, v, ty, scope, fail)?;
                    } else {
                        let next = self.label();
                        self.pattern(alt, v, ty, scope, next)?;
                        self.emit(Inst::Jump { to: matched });
                        self.place(next);
                    }
                }
                self.place(matched);
            }
        }
        Ok(())
    }

    fn test_eq(&mut self, v: Reg, w: Word, fail: Label) {
        let k = self.konst(w);
        let t = self.op2(Op2::Eq, v, k);
        self.emit(Inst::Test { cond: t, when: false, to: fail });
    }

    // Finite types.

    /// The set of every value of a finite type, built once.
    fn type_values(&mut self, ty: Ty) -> R<Word> {
        if let Some(w) = self.type_values.get(&ty) {
            return Ok(*w);
        }
        let mut values = self.values_of(ty)?;
        let w = self.heap.set(&mut values);
        self.type_values.insert(ty, w);
        Ok(w)
    }

    /// Every value of a finite type, sorted.
    fn values_of(&mut self, ty: Ty) -> R<Vec<Word>> {
        let p = self.p;
        let mut values = match p.ty(ty) {
            Type::Bool => vec![Word::FALSE, Word::TRUE],
            Type::BitVec(_) | Type::Float(_) | Type::Rational | Type::Char | Type::String => {
                return Err(
                    self.error(format!("{} can't be enumerated; use an explicit set", p.show(ty)))
                );
            }
            Type::Int | Type::Nat | Type::Seq(_) => {
                return Err(self.error(format!(
                    "{} has infinitely many values, so it can't be enumerated",
                    p.show(ty)
                )));
            }
            Type::Range { lo, hi } => {
                let (lo, hi) = (self.consts[lo.index()], self.consts[hi.index()]);
                let set = self.heap.range(lo, hi).map_err(|e| e.at(self.span))?;
                let mut buf = [Word::FALSE; 56];
                crate::rt::set_words(self.heap.store, set, &mut buf).to_vec()
            }
            Type::Def(id) => match &p.def(*id).kind {
                TypeDefKind::Atoms(atoms) => {
                    (0..atoms.len()).map(|i| Word::atom(id.0, i as u32)).collect()
                }
                TypeDefKind::Abstract => {
                    return Err(Error::new(format!(
                        "abstract type {} can't be enumerated",
                        p.def(*id).name
                    ))
                    .at(self.span));
                }
                TypeDefKind::Variant(ctors) => {
                    let mut out = Vec::new();
                    for (i, ctor) in ctors.iter().enumerate() {
                        let c = Word::ctor(id.0, i as u32);
                        if ctor.fields.is_empty() {
                            out.push(c);
                            continue;
                        }
                        let lists: Vec<Vec<Word>> =
                            ctor.fields.iter().map(|f| self.values_of(f.ty)).collect::<R<_>>()?;
                        for combination in self.product(&lists, ty)? {
                            out.push(self.heap.data(c, &combination));
                        }
                    }
                    out
                }
                TypeDefKind::Struct(fields) => {
                    let lists: Vec<Vec<Word>> =
                        fields.iter().map(|f| self.values_of(f.ty)).collect::<R<_>>()?;
                    let combinations = self.product(&lists, ty)?;
                    combinations.iter().map(|c| self.heap.tuple(c)).collect()
                }
            },
            Type::Tuple(tys) => {
                let lists: Vec<Vec<Word>> =
                    tys.iter().map(|t| self.values_of(*t)).collect::<R<_>>()?;
                let combinations = self.product(&lists, ty)?;
                combinations.iter().map(|c| self.heap.tuple(c)).collect()
            }
            Type::Set(t) => {
                let elements = self.values_of(*t)?;
                if elements.len() > MAX_SET_ELEMENTS {
                    return Err(self.error(format!(
                        "{} has 2^{} values, more than spock enumerates",
                        p.show(ty),
                        elements.len()
                    )));
                }
                let set = self.heap.set_sorted(&elements);
                let subsets = self.heap.subsets(set).map_err(|e| e.at(self.span))?;
                let mut buf = [Word::FALSE; 56];
                crate::rt::set_words(self.heap.store, subsets, &mut buf).to_vec()
            }
            Type::Map(k, v) => {
                let (keys, values) = (self.values_of(*k)?, self.values_of(*v)?);
                let count = ((values.len() + 1) as f64).powi(keys.len() as i32);
                if count > MAX_ELEMENTS as f64 {
                    return Err(
                        self.error(format!("{} has more values than spock enumerates", p.show(ty)))
                    );
                }
                // Each key is absent, or mapped to one of the values.
                let choices: Vec<Vec<Option<Word>>> = keys
                    .iter()
                    .map(|_| {
                        std::iter::once(None).chain(values.iter().copied().map(Some)).collect()
                    })
                    .collect();
                let mut out = Vec::new();
                let mut digits = vec![0usize; keys.len()];
                let mut words = Vec::new();
                loop {
                    words.clear();
                    for ((key, choice), d) in keys.iter().zip(&choices).zip(&digits) {
                        if let Some(v) = choice[*d] {
                            words.extend([*key, v]);
                        }
                    }
                    out.push(self.heap.map_sorted(&words));
                    let mut i = keys.len();
                    loop {
                        if i == 0 {
                            break;
                        }
                        i -= 1;
                        digits[i] += 1;
                        if digits[i] < choices[i].len() {
                            break;
                        }
                        digits[i] = 0;
                    }
                    if digits.iter().all(|d| *d == 0) {
                        break;
                    }
                }
                out
            }
        };
        let heap = &*self.heap;
        values.sort_unstable_by(|a, b| heap.cmp(*a, *b));
        Ok(values)
    }

    /// Every combination of one element from each list, in lexicographic order.
    fn product(&self, lists: &[Vec<Word>], ty: Ty) -> R<Vec<Vec<Word>>> {
        let count = lists.iter().map(|l| l.len() as f64).product::<f64>();
        if count > MAX_ELEMENTS as f64 {
            return Err(
                self.error(format!("{} has more values than spock enumerates", self.p.show(ty)))
            );
        }
        let mut out = vec![Vec::new()];
        for list in lists {
            out = out
                .into_iter()
                .flat_map(|prefix| {
                    list.iter().map(move |w| {
                        let mut c = prefix.clone();
                        c.push(*w);
                        c
                    })
                })
                .collect();
        }
        Ok(out)
    }
}

/// A call in `body` on the state an earlier call in it gave, if there is one: the earlier
/// call's action and the later's.
fn chained(body: &Step) -> Option<(ActionId, ActionId)> {
    let mut todo: Vec<(&Step, Vec<(LocalId, ActionId)>)> = vec![(body, Vec::new())];
    while let Some((step, bound)) = todo.pop() {
        match step {
            Step::Yield(_) | Step::Stop | Step::Random { .. } => {}
            Step::Let { then, .. } | Step::OneOf { then, .. } => todo.push((then, bound)),
            Step::Any(branches) => todo.extend(branches.iter().map(|b| (b, bound.clone()))),
            Step::If { then, otherwise, .. } => {
                todo.push((then, bound.clone()));
                todo.push((otherwise, bound));
            }
            Step::Match { arms, .. } => todo.extend(arms.iter().map(|(_, a)| (a, bound.clone()))),
            Step::Bind { local, action, args, then } => {
                let from = args.first().and_then(|a| match a.kind {
                    ExprKind::Local(l) => bound.iter().find(|(b, _)| *b == l),
                    _ => None,
                });
                if let Some(&(_, first)) = from {
                    return Some((first, *action));
                }
                let mut bound = bound;
                bound.push((*local, *action));
                todo.push((then, bound));
            }
        }
    }
    None
}

fn expr_mentions(e: &Expr, local: LocalId) -> bool {
    let mut found = false;
    e.visit(&mut |sub| {
        if matches!(sub.kind, ExprKind::Local(l) if l == local) {
            found = true;
        }
    });
    found
}

fn domain_mentions(d: &Domain, local: LocalId) -> bool {
    match d {
        Domain::Set(e) | Domain::Seq(e) => expr_mentions(e, local),
        Domain::Type(_) => false,
    }
}

fn pattern_binds(p: &Pattern, local: LocalId) -> bool {
    match p {
        Pattern::Bind(l) => *l == local,
        Pattern::Struct(_, ps) | Pattern::Tuple(ps) | Pattern::Ctor(_, _, ps) | Pattern::Or(ps) => {
            ps.iter().any(|p| pattern_binds(p, local))
        }
        Pattern::Wild
        | Pattern::Bool(_)
        | Pattern::Int(_)
        | Pattern::BitVec(_)
        | Pattern::Float(_)
        | Pattern::Rational(_)
        | Pattern::Char(_)
        | Pattern::Str(_)
        | Pattern::Atom(..) => false,
    }
}

/// Whether every reference to `local` in `step` writes it directly into a slotted map field of
/// a yielded state, so `local` never needs to be interned into `Store` as a `Kind::Map`.
/// Iterative so deep `let`/`if` chains stay in a small stack (RFD0011).
fn only_stored_in_slotted_fields(step: &Step, local: LocalId, layout: &Layout) -> bool {
    let mut todo = vec![step];
    while let Some(step) = todo.pop() {
        match step {
            Step::Stop => {}
            Step::Yield(e) => match &e.kind {
                ExprKind::Struct(_, fields) => {
                    for (i, f) in fields.iter().enumerate() {
                        if matches!(f.kind, ExprKind::Local(l) if l == local) {
                            if layout.fields[i].keys.is_none() {
                                return false;
                            }
                        } else if expr_mentions(f, local) {
                            return false;
                        }
                    }
                }
                ExprKind::Update { base, updates } => {
                    if expr_mentions(base, local) {
                        return false;
                    }
                    for (path, value) in updates {
                        for p in path {
                            if let PathStep::Index(k) = p
                                && expr_mentions(k, local)
                            {
                                return false;
                            }
                        }
                        if matches!(value.kind, ExprKind::Local(l) if l == local) {
                            if !matches!(
                                path.as_slice(),
                                [PathStep::Field(i)] if layout.fields[*i as usize].keys.is_some()
                            ) {
                                return false;
                            }
                        } else if expr_mentions(value, local) {
                            return false;
                        }
                    }
                }
                _ => {
                    if expr_mentions(e, local) {
                        return false;
                    }
                }
            },
            Step::Let { local: l, value, then } => {
                if expr_mentions(value, local) {
                    return false;
                }
                if *l != local {
                    todo.push(then);
                }
            }
            Step::OneOf { local: l, domain, then } => {
                if domain_mentions(domain, local) {
                    return false;
                }
                if *l != local {
                    todo.push(then);
                }
            }
            Step::Random { domain, outcome, .. } => {
                if domain_mentions(domain, local) || expr_mentions(outcome, local) {
                    return false;
                }
            }
            Step::Any(bs) => todo.extend(bs),
            Step::If { cond, then, otherwise } => {
                if expr_mentions(cond, local) {
                    return false;
                }
                todo.extend([&**then, &**otherwise]);
            }
            Step::Match { scrutinee, arms } => {
                if expr_mentions(scrutinee, local) {
                    return false;
                }
                for (p, arm) in arms {
                    if !pattern_binds(p, local) {
                        todo.push(arm);
                    }
                }
            }
            Step::Bind { local: l, args, then, .. } => {
                if args.iter().any(|a| expr_mentions(a, local)) {
                    return false;
                }
                if *l != local {
                    todo.push(then);
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    /// Whether the code for a step setting `s` to `value` builds a value while checking.
    fn builds(value: &str) -> bool {
        builds_with_rewrites(value, true)
    }

    fn builds_with_rewrites(value: &str, rewrites: bool) -> bool {
        let source = format!(
            "type Color = | Red | Green | Blue
            const N: Int;
            struct State {{ z: Int, s: Set<Int>, t: (Int, Seq<Int>), b: Bool }}
            impl State {{
                action init() -> State {{ State {{ z: 0, s: {{}}, t: (0, []), b: false }} }}
                action next(self) -> State {{ Self {{ ..self, {value} }} }}
            }}
            model m {{ const N = 3; init = State::init; next = State::next; }}"
        );
        let program = spock_types::load("test.spock", &source, Some("m")).expect("the spec loads");
        let store = Store::new(12, 1);
        let mut heap = Heap::new(store.writer(0));
        let compiled = compile_with_options(
            &program,
            &[],
            &[],
            &mut heap,
            Backend::default(),
            CompileOptions { rewrites, ..CompileOptions::default() },
        )
        .expect("the spec compiles");
        compiled.code.insts.iter().any(|inst| {
            matches!(
                inst,
                Inst::BuildFinish { .. } | Inst::Op2 { op: Op2::Range | Op2::RangeExcl, .. }
            )
        })
    }

    #[test]
    fn eager_init_needs_large_unconditional_constant_choices() {
        fn eager(init: &str) -> bool {
            let source = format!(
                r#"
                type A = 0..=15;
                type B = A;
                fn options() -> Set<Int> {{ {{0, 1, 2, 3, 4, 5, 6, 7}} }}
                struct State {{ x: Int }}
                impl State {{
                    action init() -> State {{ {init} }}
                    action next(self) -> State {{ self }}
                }}
                model m {{ init = State::init; next = State::next; }}
            "#
            );
            let p = spock_types::load("startup.spock", &source, None)
                .unwrap_or_else(|e| panic!("{}", e.render("startup.spock", &source)));
            let store = Store::new(12, 1);
            let mut heap = Heap::new(store.writer(0));
            compile(&p, &[], &[], &mut heap, Backend::Vm, false, None).unwrap().code.init_heavy
        }

        assert!(eager("any a: A, b: B, c: A, d: B { State { x: a + b + c + d } }"));
        assert!(eager("any a in 0..8192 { let b = one_of(options()); State { x: a + b } }"));
        assert!(!eager("any a in 0..8191 { let b = one_of(options()); State { x: a + b } }"));
        assert!(!eager("any a: A, b: B { State { x: a + b } }"));
        assert!(!eager("any a in 0..1024 { require a == 3; any b in 0..1024 { State { x: b } } }"));
        assert!(!eager("any a in 0..1024 { any b in 0..a { State { x: b } } }"));
        assert!(!eager("any a in 5..1 { any b in 0..100000 { State { x: b } } }"));
    }

    #[test]
    fn literal_values_are_built_when_compiling() {
        assert!(!builds("z: 1"));
        assert!(!builds("s: {3, 1, N}"));
        assert!(!builds("s: 1..=N"));
        assert!(!builds("s: (0..N) - {1}"));
        assert!(!builds("t: (N, [2, 1])"));
        assert!(!builds("b: Blue in {Red, Blue}"));
        assert!(!builds("z: (0..=4095).len()"));
    }

    #[test]
    fn a_range_is_counted_without_being_built() {
        // Its bounds say how many elements it has, whenever they are known.
        assert!(!builds("z: (self.z..=self.z + 5).len()"));
        assert!(!builds("z: (self.z..self.z + 5).len()"));
        assert!(!builds("z: (0..=99999999).len()"));
        // As a value, or as an operand, it is a set.
        assert!(builds("s: self.z..=self.z + 5"));
        assert!(builds("z: ((self.z..=self.z + 5) | {0}).len()"));
    }

    #[test]
    fn a_comprehension_counted_or_folded_is_not_built() {
        // Counted, where the value reads the binders back.
        assert!(!builds("z: { x for x in self.s if x > 1 }.len()"));
        assert!(!builds("z: { (x, y) for x in self.s, y in self.s if x < y }.len()"));
        // Its least or greatest integer.
        assert!(!builds("z: { x + self.z for x in self.s }.min()"));
        assert!(!builds("z: { x % 2 for x in self.s if x > 0 }.max()"));
        // Closed: worked out once, when compiling.
        assert!(!builds("s: { x * N for x in 0..4 }"));
        assert!(!builds("z: { (dx, dy) for dx in -1..=1, dy in -1..=1 if dx != 0 }.len()"));
        // A value that may give the same element twice is a set to count.
        assert!(builds("z: { x % 2 for x in self.s }.len()"));
        assert!(builds("z: { self.z for x in self.s }.len()"));
        // A min over loops no collection bounds may be of a set too large to build.
        assert!(builds("z: { x for x in 0..self.z }.min()"));

        // With `rewrites = false`, the plain path materializes `SetOf` for membership,
        // `count_of`, `extreme_of`, and closed comprehensions.
        assert!(builds_with_rewrites("z: { x for x in self.s if x > 1 }.len()", false));
        assert!(builds_with_rewrites(
            "z: { (x, y) for x in self.s, y in self.s if x < y }.len()",
            false
        ));
        assert!(builds_with_rewrites("z: { x + self.z for x in self.s }.min()", false));
        assert!(builds_with_rewrites("z: { x % 2 for x in self.s if x > 0 }.max()", false));
        assert!(builds_with_rewrites("b: self.z in { x * 2 for x in self.s if x > 0 }", false));
        assert!(builds_with_rewrites(
            "b: (self.z, self.z) in { (x, y) for x in self.s, y in self.s }",
            false
        ));
        assert!(builds_with_rewrites("s: { x * N for x in 0..4 }", false));
    }

    #[test]
    fn unordered_sequence_elements_avoids_op1_elements() {
        let emits_elements = |value: &str, rewrites: bool| -> bool {
            let source = format!(
                "struct State {{ z: Int, s: Set<Int>, q: Seq<Int>, b: Bool }}
                impl State {{
                    action init() -> State {{ State {{ z: 0, s: {{}}, q: [1, 2], b: false }} }}
                    action next(self) -> State {{ Self {{ ..self, {value} }} }}
                }}
                model m {{ init = State::init; next = State::next; }}"
            );
            let program =
                spock_types::load("test.spock", &source, Some("m")).expect("the spec loads");
            let store = Store::new(12, 1);
            let mut heap = Heap::new(store.writer(0));
            let compiled = compile_with_options(
                &program,
                &[],
                &[],
                &mut heap,
                Backend::default(),
                CompileOptions { rewrites, ..CompileOptions::default() },
            )
            .expect("the spec compiles");
            compiled
                .code
                .insts
                .iter()
                .any(|inst| matches!(inst, Inst::Op1 { op: Op1::Elements, .. }))
        };

        // Infallible `all`, `exists`, and membership over `.elements()` walk the sequence directly.
        assert!(!emits_elements("b: all x in self.q.elements() { x > 0 }", true));
        assert!(!emits_elements("b: exists x in self.q.elements() { x == self.z }", true));
        assert!(!emits_elements("b: self.z in self.q.elements()", true));
        assert!(!emits_elements("b: all x in self.q.elements(), y in self.s { x != y }", true));
        assert!(!emits_elements("b: self.z in { x for x in self.q.elements() }", true));

        // Disabled under `rewrites = false`.
        assert!(emits_elements("b: all x in self.q.elements() { x > 0 }", false));
        assert!(emits_elements("b: exists x in self.q.elements() { x == self.z }", false));
        assert!(emits_elements("b: self.z in self.q.elements()", false));

        // Fallible body or fallible later domain keeps canonical set order via `Op1::Elements`.
        assert!(emits_elements("b: all x in self.q.elements() { 10 / x > 0 }", true));
        assert!(emits_elements("b: all x in self.q.elements(), y in {10 / x} { y > 0 }", true));

        // Non-unordered consumers (`choose`, `SetOf`, `.len()`) always materialize the set.
        assert!(emits_elements("z: choose x in self.q.elements() { x > 0 }", true));
        assert!(emits_elements("s: { x for x in self.q.elements() }", true));
        assert!(emits_elements("z: self.q.elements().len()", true));
    }

    #[test]
    fn long_chains_compile_in_a_small_stack() {
        // `a || b || ..` and `a + b + ..` nest down their left side as deep as they are long.
        // In wasm the compiler runs on the JavaScript engine's stack, which in Safari's Workers
        // ran out in chains of 230 terms (RFD0011). They compile in a loop, so a stack the
        // recursion would need many times over holds chains of 3,000 terms.
        let chain = |term: &str, op: &str| vec![term; 3000].join(op);
        let source = format!(
            "struct State {{ x: 0..=1 }}
            impl State {{
                action init() -> State {{ State {{ x: 0 }} }}
                action next(self) -> State {{ Self {{ x: 1 - self.x }} }}
                fn one_holds(self) -> Bool {{ {} }}
                fn all_hold(self) -> Bool {{ {} }}
                fn sum_fits(self) -> Bool {{ {} >= 0 }}
            }}
            model m {{
                init = State::init;
                next = State::next;
                invariants = [State::one_holds, State::all_hold, State::sum_fits];
            }}",
            chain("self.x == 0", " || "),
            chain("self.x <= 1", " && "),
            chain("self.x", " + "),
        );
        let program = spock_types::load("test.spock", &source, Some("m")).expect("the spec loads");
        let compiles = || {
            let store = Store::new(12, 1);
            let mut heap = Heap::new(store.writer(0));
            compile(&program, &[], &[], &mut heap, Backend::default(), false, None).is_ok()
        };
        let small = std::thread::Builder::new().stack_size(256 * 1024);
        let compiled = std::thread::scope(|s| small.spawn_scoped(s, compiles).map(|t| t.join()));
        assert!(matches!(compiled, Ok(Ok(true))), "the spec compiles");
    }

    #[test]
    fn long_lets_and_else_ifs_compile_in_a_small_stack() {
        // A block's lets nest each in the last, as an `if`'s `else if`s and an action's
        // `require`s do, as deep as a spec writes them. The compiler goes down them in a loop,
        // as do its copies of the actions' bodies, hoisted and dropped, and the naming of a
        // trace's steps, so a stack the recursion would need many times over holds chains of
        // 3,000 (RFD0011).
        let n = 3000;
        let lets: String = (1..n).map(|i| format!("let v{i} = v{} + 1; ", i - 1)).collect();
        let else_ifs: String =
            (0..n).map(|i| format!("if self.x == {i} {{ {i} }} else ")).collect();
        let statements = |v: &str| -> String {
            (1..n).map(|i| format!("let {v}{i} = {v}{}; require {v}{i} <= 1; ", i - 1)).collect()
        };
        let else_steps: String = (0..n)
            .map(|i| format!("if self.x == {i} {{ Self {{ x: {} }} }} else ", (i + 1) % 2))
            .collect();
        let source = format!(
            "struct State {{ x: 0..=1 }}
            impl State {{
                action init() -> State {{ let i0 = one_of(0..=1); {init}State {{ x: i{last} }} }}
                action flip(self) -> State {{ let s0 = self.x; {flip}Self {{ x: 1 - s{last} }} }}
                action pick(self) -> State {{ let k = one_of(0..=1); {pick}{{ Self {{ x: k }} }} }}
                action next(self) -> State {{ any {{ self.flip(), self.pick() }} }}
                fn lets(self) -> Int {{ let v0 = self.x; {lets}v{last} - {last} }}
                fn else_ifs(self) -> Int {{ {else_ifs}{{ 7 }} }}
                fn fits(self) -> Bool {{ self.lets() == self.x && self.else_ifs() <= 1 }}
            }}
            model m {{ init = State::init; next = State::next; invariants = [State::fits]; }}",
            init = statements("i"),
            flip = statements("s"),
            pick = else_steps,
            last = n - 1,
        );
        let program = spock_types::load("test.spock", &source, Some("m")).expect("the spec loads");
        let compiles = || {
            let store = Store::new(12, 1);
            let mut heap = Heap::new(store.writer(0));
            // The VM's loop, as in wasm: machine code would take seconds in cranelift.
            let compiled = compile(&program, &[], &[], &mut heap, Backend::Vm, false, None).is_ok();
            compiled && crate::trace::step_actions(&program) == ["State::flip", "State::pick"]
        };
        let small = std::thread::Builder::new().stack_size(256 * 1024);
        let compiled = std::thread::scope(|s| small.spawn_scoped(s, compiles).map(|t| t.join()));
        assert!(matches!(compiled, Ok(Ok(true))), "the spec compiles");
    }

    #[test]
    fn values_that_read_the_state_are_built_when_checking() {
        assert!(builds("s: {3, self.z}"));
        assert!(builds("s: 1..=self.z"));
        assert!(builds("t: (N, [2, self.z])"));
        assert!(builds("b: Blue in {Red, if self.b { Blue } else { Green }}"));
        // Longer ranges, which may never be evaluated, aren't built when compiling.
        assert!(builds("s: 0..=4096"));
        assert!(builds("z: ((0..=4096) - {1}).len()"));
    }

    #[test]
    fn sailfish_type_ok_still_fuses_children() {
        let source = include_str!("../../../specs/sailfish.spock");
        let program = spock_types::load("sailfish.spock", source, Some("three_nodes"))
            .expect("sailfish loads");
        let store = Store::new(12, 1);
        let mut heap = Heap::new(store.writer(0));
        let compiled = compile(&program, &[], &[], &mut heap, Backend::Vm, false, None)
            .expect("sailfish compiles");
        let type_ok = compiled
            .invariants
            .iter()
            .find(|p| p.name == "State::type_ok")
            .expect("State::type_ok present");
        let start = compiled.code.labels[type_ok.entry.at.0 as usize] as usize;
        let end = compiled.code.insts[start..]
            .iter()
            .position(|inst| matches!(inst, Inst::Ret))
            .map(|off| start + off)
            .expect("State::type_ok ends with Ret");
        let builds_set = compiled.code.insts[start..end]
            .iter()
            .any(|inst| matches!(inst, Inst::BuildFinish { kind: Build::Set, .. }));
        assert!(
            !builds_set,
            "State::type_ok must fuse children(self.dag(), v) without building a Set"
        );
    }
}
