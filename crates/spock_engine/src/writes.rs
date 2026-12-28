//! Coverage of what an action writes (RFD0016): for each plausible wrong version of what a
//! step of an action computes, a shortest behavior to a reachable state and arguments where
//! the action is enabled and the wrong version yields a different successor. That is weak
//! mutation of the model, restricted to what actions write: a test that replays the behavior
//! and the input puts the implementation where a bug of that shape would write a different
//! value, and `spock trace` judges the state it does write.
//!
//! Guard coverage (`--cover guards`) never asks for such a state. A new
//! leader that re-proposes the lowest-ballot vote instead of the highest passes every guard
//! goal, because no guard goal needs two votes in different ballots with different values.
//!
//! The wrong versions come from a small set of operators ([`Op`]) applied to every expression
//! a step computes: the values of its `let`s and the state it yields, and the bodies of the
//! functions they call, each call site apart. A mutation inside a function is a copy of the
//! function with that change, called in place of the original at that one site.
//!
//! Like `--cover guards`, it is a transform of the program, and the search is `--cover
//! actions`' own. For an action `a` and its `k`th mutant, the action `a!k` takes `a`'s
//! parameters and runs `a`'s body, with the mutated `let` (or yield) computed beside the
//! original under a second name, and each later `let` that reads it computed again from the
//! second name. Where `a` yields a state `s`, `a!k` yields `self`, a stutter, if the mutant's
//! state differs from `s`, and nothing otherwise; the goal action `a!k?` yields `self` where
//! `a!k` is enabled. Guards read the original values, so the goal is a state where `a` takes
//! the input and the mutant would write something else. The
//! model's states and answers don't change; only the input is pinned, never the state.
//!
//! A goal no reachable state has is a mutant the model can't tell from the original at these
//! bounds: widening them (more ballots, more replicas) may separate them. The goal is in
//! `Builtin::Defined`: a mutant undefined in a state (a `choose` with no element once a
//! conjunct is dropped) only isn't met there, and one undefined somewhere without a witness
//! is reported as such.

use std::collections::{HashMap, HashSet};

use spock_ir::{
    Action, ActionId, BinOp, Builtin, Domain, Expr, ExprKind, FnId, Function, Local, LocalId,
    PathStep, Program, Span, Step,
};

use crate::report::{Coverage, State};
use crate::requires::{binds, each_child, probeable};

/// A kind of wrong version of an expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Op {
    /// `<` for `<=` and back, `>` for `>=` and back: an off-by-one boundary.
    Boundary,
    /// `>=` for `<=`, `>` for `<` and back: the opposite extreme, as lowest for highest.
    Flip,
    /// `max` for `min` and back.
    Extremum,
    /// One side of `&&` or `||`: a condition left out.
    DropCondition,
    /// A comprehension's filter left out.
    DropFilter,
    /// An `if` that always takes one branch: a decision the code doesn't make.
    Branch,
    /// One path of an update left out: the old value kept.
    KeepOld,
    /// `a` for `a | b` or `a - b`: a message not sent, or an element not removed.
    DropSetOp,
    /// One path of an update left out once it holds something other than its initial value:
    /// the first write happens, a later one doesn't.
    KeepOldWhenSet,
    /// A read of the state replaced by the initial value of what it reads: the write
    /// doesn't depend on it.
    ReadInit,
}

impl Op {
    pub fn name(self) -> &'static str {
        match self {
            Op::Boundary => "boundary",
            Op::Flip => "flip",
            Op::Extremum => "extremum",
            Op::DropCondition => "drop-condition",
            Op::DropFilter => "drop-filter",
            Op::Branch => "branch",
            Op::KeepOld => "keep-old",
            Op::DropSetOp => "drop-set-op",
            Op::KeepOldWhenSet => "keep-old-when-set",
            Op::ReadInit => "read-init",
        }
    }
}

/// A wrong version of something an action of `next` writes, and the shortest behavior to a
/// state where it would write something else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteGoal {
    pub action: ActionId,
    /// The mutant's place among the action's, from 1.
    pub index: u32,
    pub op: Op,
    /// What the mutant replaces: an expression of the action, or of a function it calls.
    pub span: Span,
    /// What it's replaced with, for a report: `<`, `min`, `false`, the side kept.
    pub with: String,
    /// The behavior to the state, and the action and arguments taken there.
    pub witness: Option<(Vec<State>, State)>,
    /// Whether, without a witness, the mutant was undefined in some state it was evaluated
    /// in: it may write something else there but for a value it would fail on.
    pub undefined: bool,
    pub complete: bool,
    /// Whether the model has state or step constraints: a goal they keep out of reach is
    /// unreachable within them, not unreachable.
    pub constrained: bool,
    pub depth: usize,
}

#[cfg(test)]
thread_local! {
    /// Set by tests that compare the goals with and without pruning.
    static KEEP_EQUIVALENT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether to leave out wrong versions that write the same as the original wherever they're
/// defined ([`read_init_same`], [`once_set_same`], [`arms_agree`], a write a guard pins):
/// a goal no state can meet at any bounds, or one another goal already is.
fn prune() -> bool {
    #[cfg(test)]
    {
        !KEEP_EQUIVALENT.with(|k| k.get())
    }
    #[cfg(not(test))]
    {
        true
    }
}

/// The most mutants of one action; the rest are dropped, in the order they're found.
pub const MAX_PER_ACTION: usize = 200;

/// The goals' witnesses, from those a search of the augmented program reached.
pub(crate) fn finish(
    goals: Vec<Goal>,
    reached: &mut HashMap<ActionId, Vec<State>>,
    coverage: &Coverage,
) -> Vec<WriteGoal> {
    goals
        .into_iter()
        .map(|goal| {
            let witness = reached.remove(&goal.goal).map(|mut trace| {
                let mut last = trace.pop().expect("a witness has its step");
                // A shared entry's goal also takes the yielded state and the `let`s.
                last.args.truncate(goal.arity);
                let input =
                    State { action: Some(goal.action), args: last.args, fields: last.fields };
                (trace, input)
            });
            WriteGoal {
                action: goal.action,
                index: goal.index,
                op: goal.op,
                span: goal.span,
                with: goal.with,
                undefined: witness.is_none() && coverage.undefined.contains(&goal.goal),
                witness,
                complete: coverage.complete,
                constrained: coverage.constrained,
                depth: coverage.depth,
            }
        })
        .collect()
}

#[derive(Clone)]
pub(crate) struct Goal {
    action: ActionId,
    index: u32,
    op: Op,
    span: Span,
    with: String,
    goal: ActionId,
    /// What `next` binds to reach the goal: the goal, or its action's shared entry.
    entry: ActionId,
    /// The arguments the action takes after `self`: the goal's first ones.
    arity: usize,
    state_ty: spock_ir::Ty,
}

/// A wrong version of an expression.
struct Variant {
    expr: Expr,
    op: Op,
    span: Span,
    with: String,
}

/// What the operators that compare with the initial state need, at a site of an action.
#[derive(Clone)]
struct Ctx {
    /// The initial state's fields, with `init`'s locals moved past the action's.
    init: Vec<Expr>,
    state: spock_ir::TypeId,
    /// The locals bound so far on the way to the site to reads of the state.
    env: HashMap<LocalId, Expr>,
    /// What the `require`s, `if`s and `match` arms on the way to the site pin: a read (as
    /// [`Ctx::key`] gives it) and the closed value it has there.
    facts: Vec<(Expr, Expr)>,
    /// Per field of the state, whether no action writes it: its value is always its initial one.
    fixed: Vec<bool>,
}

impl Ctx {
    /// `e`, a read of the state through fields, components and indexes, as the same read of
    /// the initial state.
    fn initial(&self, e: &Expr) -> Option<Expr> {
        let kind = match &e.kind {
            ExprKind::Field(x, i) => {
                if let ExprKind::Local(LocalId(0)) = x.kind {
                    return self.init.get(*i as usize).cloned();
                }
                ExprKind::Field(Box::new(self.initial(x)?), *i)
            }
            ExprKind::Component(x, i) => ExprKind::Component(Box::new(self.initial(x)?), *i),
            ExprKind::Index(x, k) => ExprKind::Index(Box::new(self.initial(x)?), k.clone()),
            ExprKind::Local(LocalId(0)) => ExprKind::Struct(self.state, self.init.clone()),
            ExprKind::Local(l) => return self.initial(self.env.get(l)?),
            _ => return None,
        };
        Some(Expr { kind, ty: e.ty, span: e.span })
    }

    /// `e` with the locals bound on the way to the site read as what they're bound to, and
    /// without spans: the form facts are kept in.
    fn key(&self, e: &Expr) -> Expr {
        let mut e = resolve(e, &self.env, 0);
        erase(&mut e);
        e
    }

    /// The value a fact pins `e` to at the site.
    fn pinned(&self, e: &Expr) -> Option<&Expr> {
        let k = self.key(e);
        self.facts.iter().find(|(read, _)| *read == k).map(|(_, v)| v)
    }

    /// The initial value of `e`, a read of the state, simplified.
    fn first(&self, e: &Expr) -> Option<Expr> {
        self.initial(e).map(|e| simplify(&e))
    }

    /// Whether `e` reads, through fields, components and indexes, a field no action writes.
    fn reads_fixed(&self, e: &Expr) -> bool {
        let mut e = resolve(e, &self.env, 0);
        loop {
            match e.kind {
                ExprKind::Field(x, i) if matches!(x.kind, ExprKind::Local(LocalId(0))) => {
                    return self.fixed.get(i as usize).copied().unwrap_or(false);
                }
                ExprKind::Field(x, _) | ExprKind::Component(x, _) | ExprKind::Index(x, _) => e = *x,
                _ => return false,
            }
        }
    }

    /// The site's context under `cond` holding (or not).
    fn assuming(&self, cond: &Expr, holds: bool) -> Ctx {
        let mut out = self.clone();
        facts_of(cond, holds, &mut |read, value| out.facts.push((out.key(read), value)));
        out
    }

    /// The site's context in a `match` arm of `scrutinee` with pattern `p`.
    fn matching(&self, scrutinee: &Expr, p: &spock_ir::Pattern) -> Ctx {
        let mut out = self.clone();
        if let Some(value) = pattern_value(p, scrutinee) {
            out.facts.push((out.key(scrutinee), value));
        }
        out
    }
}

/// `e` with every span and type the default, so two expressions compare by what they
/// compute: a literal `0` typed `Int` and one typed `0..=1` are the same value.
fn erase(e: &mut Expr) {
    e.span = Span::default();
    e.ty = spock_ir::Ty::default();
    for c in children_mut(e) {
        erase(c);
    }
}

/// `e` with each local `env` binds read as its value, to a small depth.
fn resolve(e: &Expr, env: &HashMap<LocalId, Expr>, depth: u32) -> Expr {
    if depth > 16 {
        return e.clone();
    }
    if let ExprKind::Local(l) = &e.kind
        && let Some(v) = env.get(l)
    {
        return resolve(v, env, depth + 1);
    }
    let mut e = e.clone();
    for c in children_mut(&mut e) {
        *c = resolve(c, env, depth);
    }
    e
}

/// Whether `e` reads no local: the state, a parameter or a binder. Its value is fixed by the
/// model's constants.
fn closed(e: &Expr) -> bool {
    if matches!(e.kind, ExprKind::Local(_) | ExprKind::Enabled(..)) {
        return false;
    }
    let mut e = e.clone();
    children_mut(&mut e).into_iter().all(|c| closed(c))
}

/// Whether `a` and `b` are the same closed expression, so they have the same value.
fn same_closed(a: &Expr, b: &Expr) -> bool {
    if !closed(a) || !closed(b) {
        return false;
    }
    let (mut a, mut b) = (a.clone(), b.clone());
    erase(&mut a);
    erase(&mut b);
    a == b
}

/// Calls `f` with each read and the closed value `cond` holding (or not, by `holds`) pins it
/// to: `x == c`, `x != c` failing, a Boolean read, through `&&`, `||` failing and `!`.
fn facts_of(cond: &Expr, holds: bool, f: &mut impl FnMut(&Expr, Expr)) {
    let pin = |read: &Expr, value: &Expr, f: &mut dyn FnMut(&Expr, Expr)| {
        if closed(value) && !closed(read) {
            let mut value = value.clone();
            erase(&mut value);
            f(read, value);
        }
    };
    match &cond.kind {
        ExprKind::Binary(BinOp::And, a, b) if holds => {
            facts_of(a, true, f);
            facts_of(b, true, f);
        }
        ExprKind::Binary(BinOp::Or, a, b) if !holds => {
            facts_of(a, false, f);
            facts_of(b, false, f);
        }
        ExprKind::Unary(spock_ir::UnOp::Not, a) => facts_of(a, !holds, f),
        ExprKind::Binary(op @ (BinOp::Eq | BinOp::Ne), a, b) if (*op == BinOp::Eq) == holds => {
            pin(a, b, f);
            pin(b, a, f);
        }
        ExprKind::Field(..)
        | ExprKind::Index(..)
        | ExprKind::Component(..)
        | ExprKind::Local(_) => {
            let value = Expr { kind: ExprKind::Bool(holds), ty: cond.ty, span: Span::default() };
            pin(cond, &value, f);
        }
        _ => {}
    }
}

/// The value a pattern that binds nothing matches, as an expression of `scrutinee`'s type.
fn pattern_value(p: &spock_ir::Pattern, scrutinee: &Expr) -> Option<Expr> {
    use spock_ir::Pattern;
    let kind = match p {
        Pattern::Bool(b) => ExprKind::Bool(*b),
        Pattern::Int(i) => ExprKind::Int(*i),
        Pattern::Atom(t, i) => ExprKind::Atom(*t, *i),
        Pattern::Ctor(t, i, items) if items.is_empty() => ExprKind::Ctor(*t, *i, vec![]),
        _ => return None,
    };
    Some(Expr { kind, ty: scrutinee.ty, span: Span::default() })
}

/// `e`, a read of the initial state, with reads of a literal struct or of a map built by
/// a comprehension whose value doesn't depend on the key taken as the part they read.
fn simplify(e: &Expr) -> Expr {
    let mut e = e.clone();
    for c in children_mut(&mut e) {
        *c = simplify(c);
    }
    match &e.kind {
        ExprKind::Field(x, i) => {
            if let ExprKind::Struct(_, fields) = &x.kind
                && let Some(f) = fields.get(*i as usize)
            {
                return f.clone();
            }
        }
        ExprKind::Index(x, _) => {
            if let ExprKind::MapOf { local, value, .. } = &x.kind
                && !reads_local(value, *local)
            {
                return (**value).clone();
            }
        }
        _ => {}
    }
    e
}

/// Whether `e` reads `local`.
fn reads_local(e: &Expr, local: LocalId) -> bool {
    if let ExprKind::Local(l) = &e.kind {
        return *l == local;
    }
    let mut e = e.clone();
    children_mut(&mut e).into_iter().any(|c| reads_local(c, local))
}

/// Per field of the state, whether no action but `init` yields a state that changes it.
/// Conservative: a yield it can't follow writes every field.
fn fixed_fields(program: &Program) -> Vec<bool> {
    let n = match &program.types[program.state.index()].kind {
        spock_ir::TypeDefKind::Struct(fields) => fields.len(),
        _ => return vec![],
    };
    let mut written = vec![false; n];
    let state_ty = |ty: spock_ir::Ty| matches!(program.tys[ty.index()], spock_ir::Type::Def(t) if t == program.state);
    // The actions `next` takes, through the actions they bind.
    let mut todo = vec![program.model.next];
    let mut taken = HashSet::new();
    while let Some(a) = todo.pop() {
        if taken.insert(a) {
            binds(&program.actions[a.index()].body, &mut todo);
        }
    }
    for &id in &taken {
        let action = &program.actions[id.index()];
        if !action.locals.first().is_some_and(|l| state_ty(l.ty)) {
            return vec![false; n];
        }
        let mut env = HashMap::new();
        if !writes_of(&action.body, &mut env, &mut written) {
            return vec![false; n];
        }
    }
    written.iter().map(|w| !w).collect()
}

/// Marks in `written` the fields the states `step` yields change from `self`'s; false where
/// it can't tell.
fn writes_of(step: &Step, env: &mut HashMap<LocalId, Expr>, written: &mut [bool]) -> bool {
    match step {
        Step::Yield(e) => yielded_writes(e, env, written, 0),
        Step::Random { .. } => false,
        Step::Let { local, value, then } => {
            env.insert(*local, value.clone());
            writes_of(then, env, written)
        }
        // Another action's successor: what it writes is counted where it yields.
        Step::Bind { local, then, args, .. } => {
            let Some(this) = args.first() else { return false };
            env.insert(*local, this.clone());
            writes_of(then, env, written)
        }
        _ => {
            let mut ok = true;
            each_child(step, &mut |s| ok = ok && writes_of(s, env, written));
            ok
        }
    }
}

fn yielded_writes(
    e: &Expr,
    env: &HashMap<LocalId, Expr>,
    written: &mut [bool],
    depth: u32,
) -> bool {
    if depth > 16 {
        return false;
    }
    match &e.kind {
        ExprKind::Local(LocalId(0)) => true,
        ExprKind::Local(l) => {
            env.get(l).is_some_and(|v| yielded_writes(v, env, written, depth + 1))
        }
        ExprKind::Update { base, updates } => {
            for (path, _) in updates {
                match path.first() {
                    Some(PathStep::Field(f)) if (*f as usize) < written.len() => {
                        written[*f as usize] = true
                    }
                    _ => return false,
                }
            }
            yielded_writes(base, env, written, depth + 1)
        }
        ExprKind::Struct(_, fields) if fields.len() == written.len() => {
            for (i, f) in fields.iter().enumerate() {
                let kept = matches!(&f.kind, ExprKind::Field(x, j)
                    if *j as usize == i && matches!(x.kind, ExprKind::Local(LocalId(0))));
                if !kept {
                    written[i] = true;
                }
            }
            true
        }
        ExprKind::If { then, otherwise, .. } => {
            yielded_writes(then, env, written, depth + 1)
                && yielded_writes(otherwise, env, written, depth + 1)
        }
        ExprKind::Match { arms, .. } => {
            arms.iter().all(|(_, a)| yielded_writes(a, env, written, depth + 1))
        }
        ExprKind::Let { body, value, local } => {
            let mut env = env.clone();
            env.insert(*local, (**value).clone());
            yielded_writes(body, &env, written, depth + 1)
        }
        _ => false,
    }
}

/// Whether the arms of `if a op b { then } else { otherwise }`, `op` an order, are equal where
/// `a == b`: then `<` and `<=` (or `>` and `>=`) choose the same value, as in `min` and `max`.
/// A slice from `x` to `x` is empty where defined.
fn arms_agree(cond: &Expr, then: &Expr, otherwise: &Expr) -> bool {
    let ExprKind::Binary(BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, a, b) = &cond.kind else {
        return false;
    };
    let (mut a, mut b) = ((**a).clone(), (**b).clone());
    erase(&mut a);
    erase(&mut b);
    let at_equal = |e: &Expr| {
        let mut e = e.clone();
        erase(&mut e);
        let mut e = replace(&e, &b, &a);
        empty_slices(&mut e);
        e
    };
    at_equal(then) == at_equal(otherwise)
}

/// `e` with each `from` (spans erased) as `to`.
fn replace(e: &Expr, from: &Expr, to: &Expr) -> Expr {
    if e == from {
        return to.clone();
    }
    let mut e = e.clone();
    for c in children_mut(&mut e) {
        *c = replace(c, from, to);
    }
    e
}

/// `s.slice(x, x)` as `[]`.
fn empty_slices(e: &mut Expr) {
    for c in children_mut(e) {
        empty_slices(c);
    }
    if let ExprKind::Builtin(Builtin::Slice, args) = &e.kind
        && args.len() == 3
        && args[1] == args[2]
    {
        e.kind = ExprKind::Seq(vec![]);
    }
}

/// Follows `path` from `base`, as a read.
fn at_path(base: &Expr, path: &[PathStep], program: &Program, leaf: spock_ir::Ty) -> Option<Expr> {
    let mut out = base.clone();
    for (i, step) in path.iter().enumerate() {
        let ty = if i + 1 == path.len() {
            leaf
        } else {
            // The type of a part on the way: only known for the last; middle steps keep
            // their part's type from the base's type.
            part_ty(program, out.ty, step)?
        };
        let kind = match step {
            PathStep::Field(f) => ExprKind::Field(Box::new(out), *f),
            PathStep::Component(c) => ExprKind::Component(Box::new(out), *c),
            PathStep::Index(k) => ExprKind::Index(Box::new(out), Box::new(k.clone())),
        };
        out = Expr { kind, ty, span: base.span };
    }
    Some(out)
}

fn part_ty(program: &Program, ty: spock_ir::Ty, step: &PathStep) -> Option<spock_ir::Ty> {
    match (&program.tys[ty.index()], step) {
        (spock_ir::Type::Def(t), PathStep::Field(f)) => match &program.types[t.index()].kind {
            spock_ir::TypeDefKind::Struct(fields) => fields.get(*f as usize).map(|f| f.ty),
            _ => None,
        },
        (spock_ir::Type::Map(_, v), PathStep::Index(_)) => Some(*v),
        (spock_ir::Type::Seq(v), PathStep::Index(_)) => Some(*v),
        (spock_ir::Type::Tuple(ts), PathStep::Component(c)) => ts.get(*c as usize).copied(),
        _ => None,
    }
}

/// The initial state's fields, when `init` takes no arguments and yields one struct, through
/// `let`s, which are substituted; its other locals are renumbered from `offset`.
fn init_fields(program: &Program, offset: u32) -> Option<(Vec<Expr>, Vec<Local>)> {
    let init = &program.actions[program.model.init.index()];
    if init.params != 0 {
        return None;
    }
    let mut env: HashMap<LocalId, Expr> = HashMap::new();
    let mut step = &init.body;
    let fields = loop {
        match step {
            Step::Let { local, value, then } => {
                env.insert(*local, inline(value, &env));
                step = then;
            }
            Step::Yield(e) => match &e.kind {
                ExprKind::Struct(_, fields) => break fields.clone(),
                _ => return None,
            },
            _ => return None,
        }
    };
    let fields = fields
        .iter()
        .map(|f| {
            let mut f = inline(f, &env);
            renumber(&mut f, offset);
            f
        })
        .collect();
    Some((fields, init.locals.clone()))
}

fn inline(e: &Expr, env: &HashMap<LocalId, Expr>) -> Expr {
    if let ExprKind::Local(l) = &e.kind
        && let Some(v) = env.get(l)
    {
        return v.clone();
    }
    let mut e = e.clone();
    for c in children_mut(&mut e) {
        *c = inline(c, env);
    }
    e
}

/// `e` with every local, bound or read, moved up by `offset`.
fn renumber(e: &mut Expr, offset: u32) {
    relabel(e, &|l| LocalId(l.0 + offset));
}

/// `e` with every local, bound or read, `l` as `to(l)`.
fn relabel(e: &mut Expr, to: &impl Fn(LocalId) -> LocalId) {
    let bump = |l: &mut LocalId| *l = to(*l);
    match &mut e.kind {
        ExprKind::Local(l) => bump(l),
        ExprKind::Let { local, .. }
        | ExprKind::Choose { local, .. }
        | ExprKind::MapOf { local, .. } => bump(local),
        ExprKind::Quant { binders, .. }
        | ExprKind::SetOf { binders, .. }
        | ExprKind::SeqOf { binders, .. }
        | ExprKind::SumOf { binders, .. } => binders.iter_mut().for_each(|(l, _)| bump(l)),
        ExprKind::Match { arms, .. } => arms.iter_mut().for_each(|(p, _)| relabel_pattern(p, to)),
        _ => {}
    }
    for c in children_mut(e) {
        relabel(c, to);
    }
}

fn relabel_pattern(p: &mut spock_ir::Pattern, to: &impl Fn(LocalId) -> LocalId) {
    use spock_ir::Pattern;
    match p {
        Pattern::Bind(l) => *l = to(*l),
        Pattern::Ctor(_, _, ps) | Pattern::Tuple(ps) | Pattern::Or(ps) => {
            ps.iter_mut().for_each(|p| relabel_pattern(p, to))
        }
        _ => {}
    }
}

/// The program with a goal action per mutant of each action `next` binds. `next` binds none
/// of them yet: [`bind_goals`] does, for the goals left in.
/// Also returns, for each action with more than [`MAX_PER_ACTION`] wrong versions, how many it
/// left out.
///
/// Where an action yields in one place, reached through `let`s and `require`s only, its goals
/// share one entry action `a!?`: it runs `a`'s body once, and where `a` yields `s` it calls
/// each goal `a!k?` with `s` and `a`'s `let`s, which computes only what its mutant changes,
/// and stutters if that differs from `s` ([`Shared`]). Any other action's goal runs its
/// mutant `a!k`, a copy of `a`'s body, on its own.
pub(crate) fn augment(
    program: &Program,
    base: usize,
) -> (Program, Vec<Goal>, Vec<(ActionId, usize)>) {
    let mut out = program.clone();
    let next = program.model.next;
    let mut bound = Vec::new();
    binds(&program.actions[next.index()].body, &mut bound);
    bound.retain(|a| probeable(program, *a, base));
    bound.sort_by_key(|a| a.index());
    bound.dedup();

    let mut fns = FnMutants { memo: HashMap::new(), visiting: HashSet::new() };
    let fixed = fixed_fields(program);
    let mut goals = Vec::new();
    let mut truncated = Vec::new();
    for &action in &bound {
        let mut original = program.actions[action.index()].clone();
        let init = init_fields(program, original.locals.len() as u32);
        if let Some((_, init_locals)) = &init {
            original.locals.extend(init_locals.iter().cloned());
        }
        let shared = Shared::of(&original);
        let mut sites = Vec::new();
        collect_sites(&original.body, &mut HashMap::new(), &mut Path::default(), &mut sites);
        let mut index = 0u32;
        let mut left_out = 0usize;
        let first = goals.len();
        for (site, Site { expr, env, path }) in sites.iter().enumerate() {
            let mut seen: HashSet<String> = HashSet::new();
            let ctx = init.as_ref().map(|(fields, _)| {
                let mut ctx = Ctx {
                    init: fields.clone(),
                    state: program.state,
                    env: env.clone(),
                    facts: vec![],
                    fixed: fixed.clone(),
                };
                for (cond, holds) in &path.conds {
                    ctx = ctx.assuming(cond, *holds);
                }
                for (scrutinee, p) in &path.arms {
                    ctx = ctx.matching(scrutinee, p);
                }
                ctx
            });
            for variant in variants(expr, ctx.as_ref(), false, &mut out, &mut fns) {
                // The same wrong version reached two ways is one goal.
                if !seen.insert(format!("{:?}", variant.expr.kind)) {
                    continue;
                }
                let mut locals = original.locals.clone();
                let mut shadow = HashMap::new();
                let body = shadowed(
                    &original.body,
                    site,
                    &mut 0,
                    &variant.expr,
                    &mut shadow,
                    &mut locals,
                    &mut out,
                );
                if !yields(&body) {
                    continue;
                }
                // Past the cap a wrong version is only counted, so the report says how many
                // it left out instead of dropping them silently.
                if index as usize >= MAX_PER_ACTION {
                    left_out += 1;
                    continue;
                }
                index += 1;
                let bool_ty = out.intern(spock_ir::Type::Bool);
                let span = variant.span;
                let goal = if let Some(shared) = &shared {
                    out.actions.push(shared.goal(
                        &original,
                        site,
                        &variant.expr,
                        format!("{}!{}?", original.name, index),
                        bool_ty,
                        span,
                    ));
                    ActionId(out.actions.len() as u32 - 1)
                } else {
                    let mutant = ActionId(out.actions.len() as u32);
                    out.actions.push(Action {
                        name: format!("{}!{}", original.name, index),
                        params: original.params,
                        locals,
                        body,
                        span: original.span,
                    });
                    // The goal: the mutant writes something else, where it is defined. In
                    // `Builtin::Defined`, a mutant undefined in a state (a `choose` with no
                    // element once a conjunct is dropped) only doesn't tell the states apart
                    // there; each branch of the action is tried on its own.
                    let goal = ActionId(out.actions.len() as u32);
                    let params = &original.locals[..original.params as usize];
                    let args = params_as_args(params);
                    let enabled =
                        Expr { kind: ExprKind::Enabled(mutant, args.clone()), ty: bool_ty, span };
                    let cond = Expr {
                        kind: ExprKind::Builtin(Builtin::Defined, vec![enabled]),
                        ty: bool_ty,
                        span,
                    };
                    out.actions.push(Action {
                        name: format!("{}!{}?", original.name, index),
                        params: original.params,
                        locals: params.to_vec(),
                        body: Step::If {
                            cond,
                            then: Box::new(Step::Yield(args[0].clone())),
                            otherwise: Box::new(Step::Stop),
                        },
                        span: original.span,
                    });
                    goal
                };
                goals.push(Goal {
                    action,
                    index,
                    op: variant.op,
                    span: variant.span,
                    with: variant.with,
                    goal,
                    entry: goal,
                    arity: arity(&original),
                    state_ty: original.locals[0].ty,
                });
            }
        }
        if let Some(shared) = shared
            && goals.len() > first
        {
            let entry = ActionId(out.actions.len() as u32);
            let mine: Vec<ActionId> = goals[first..].iter().map(|g| g.goal).collect();
            out.actions.push(shared.entry(&original, &mine));
            goals[first..].iter_mut().for_each(|g| g.entry = entry);
        }
        if left_out > 0 {
            truncated.push((action, left_out));
        }
    }
    (out, goals, truncated)
}

/// The arguments an action takes after `self`.
fn arity(action: &Action) -> usize {
    let skip = usize::from(action.locals.first().is_some_and(|l| l.name == "self"));
    action.params as usize - skip
}

/// Each of `params` read, as the arguments of a call.
fn params_as_args(params: &[Local]) -> Vec<Expr> {
    params
        .iter()
        .enumerate()
        .map(|(i, l)| Expr { kind: ExprKind::Local(LocalId(i as u32)), ty: l.ty, span: l.span })
        .collect()
}

/// An action whose goals share one entry: its single yield, the `let`s on the way to it, and
/// each one's site number (as [`collect_sites`] numbers them).
struct Shared {
    lets: Vec<(LocalId, Expr, usize)>,
    yielded: Expr,
    at: usize,
}

impl Shared {
    /// `action`'s single yield and the `let`s on the way, if its body is only `let`s,
    /// `if`s (`require`s) and one yield.
    fn of(action: &Action) -> Option<Shared> {
        fn walk(
            step: &Step,
            n: &mut usize,
            lets: &mut Vec<(LocalId, Expr, usize)>,
        ) -> Result<Option<(Expr, usize)>, ()> {
            match step {
                Step::Let { local, value, then } => {
                    lets.push((*local, value.clone(), *n));
                    *n += 1;
                    let found = walk(then, n, lets)?;
                    if found.is_none() {
                        lets.pop();
                    }
                    Ok(found)
                }
                Step::Yield(e) => {
                    *n += 1;
                    Ok(Some((e.clone(), *n - 1)))
                }
                Step::Stop => Ok(None),
                Step::If { then, otherwise, .. } => {
                    let a = walk(then, n, lets)?;
                    // The yield's `let`s are in `lets` while `otherwise` is walked; its own
                    // come off again.
                    let b = walk(otherwise, n, lets)?;
                    match (a, b) {
                        (Some(_), Some(_)) => Err(()),
                        (a, b) => Ok(a.or(b)),
                    }
                }
                _ => Err(()),
            }
        }
        let mut lets = Vec::new();
        let (yielded, at) = walk(&action.body, &mut 0, &mut lets).ok()??;
        Some(Shared { lets, yielded, at })
    }

    /// The goal for the mutant `variant` of site `site`: an action taking `action`'s
    /// parameters, the state `action` yields, and its `let`s on the way, which stutters
    /// where the mutant is defined and yields another state. It computes the mutated site
    /// and each later `let` that reads what it changes, from the values it's given.
    fn goal(
        &self,
        action: &Action,
        site: usize,
        variant: &Expr,
        name: String,
        bool_ty: spock_ir::Ty,
        span: Span,
    ) -> Action {
        // Locals as `action` numbers them, then the state it yields, then the shadows.
        let mut locals = action.locals.clone();
        let yielded = LocalId(locals.len() as u32);
        locals.push(Local { name: "yielded".into(), ty: self.yielded.ty, span });
        let mut shadow: HashMap<LocalId, LocalId> = HashMap::new();
        let mut chain = Vec::new();
        for (local, value, at) in &self.lets {
            let other = if *at == site {
                variant.clone()
            } else if reads(value, &shadow) {
                substitute(value, &shadow)
            } else {
                continue;
            };
            let id = LocalId(locals.len() as u32);
            let mut l = locals[local.index()].clone();
            l.name = format!("{}'", l.name);
            locals.push(l);
            shadow.insert(*local, id);
            chain.push((id, other));
        }
        let other =
            if self.at == site { variant.clone() } else { substitute(&self.yielded, &shadow) };
        let read = |l: LocalId, ty| Expr { kind: ExprKind::Local(l), ty, span };
        let mut cond = Expr {
            kind: ExprKind::Binary(
                BinOp::Ne,
                Box::new(read(yielded, self.yielded.ty)),
                Box::new(other),
            ),
            ty: bool_ty,
            span,
        };
        for (id, value) in chain.into_iter().rev() {
            cond = Expr {
                kind: ExprKind::Let { local: id, value: Box::new(value), body: Box::new(cond) },
                ty: bool_ty,
                span,
            };
        }
        // Renumbered so the parameters come first: `action`'s, the yielded state, the `let`s.
        let params = action.params as usize;
        let mut order: Vec<LocalId> = (0..params as u32).map(LocalId).collect();
        order.push(yielded);
        order.extend(self.lets.iter().map(|(l, ..)| *l));
        let taken: HashSet<LocalId> = order.iter().copied().collect();
        order.extend((0..locals.len() as u32).map(LocalId).filter(|l| !taken.contains(l)));
        let mut to = vec![LocalId(0); locals.len()];
        for (new, old) in order.iter().enumerate() {
            to[old.index()] = LocalId(new as u32);
        }
        relabel(&mut cond, &|l| to[l.index()]);
        let cond =
            Expr { kind: ExprKind::Builtin(Builtin::Defined, vec![cond]), ty: bool_ty, span };
        Action {
            name,
            params: (params + 1 + self.lets.len()) as u32,
            locals: order.iter().map(|l| locals[l.index()].clone()).collect(),
            body: Step::If {
                cond,
                then: Box::new(Step::Yield(read(LocalId(0), action.locals[0].ty))),
                otherwise: Box::new(Step::Stop),
            },
            span: action.span,
        }
    }

    /// The entry of `action`'s goals `goals`: `action`'s body, where its yield of `s` calls
    /// each goal with `s` and the `let`s, any of them.
    fn entry(&self, action: &Action, goals: &[ActionId]) -> Action {
        let mut locals = action.locals.clone();
        let span = self.yielded.span;
        let ty = self.yielded.ty;
        let yielded = LocalId(locals.len() as u32);
        locals.push(Local { name: "yielded".into(), ty, span });
        let next = LocalId(locals.len() as u32);
        locals.push(Local { name: "next".into(), ty, span });
        let read = |l: LocalId, ty| Expr { kind: ExprKind::Local(l), ty, span };
        let mut args = params_as_args(&action.locals[..action.params as usize]);
        args.push(read(yielded, ty));
        args.extend(self.lets.iter().map(|(l, ..)| read(*l, locals[l.index()].ty)));
        let calls = goals
            .iter()
            .map(|g| Step::Bind {
                local: next,
                action: *g,
                args: args.clone(),
                then: Box::new(Step::Yield(read(next, ty))),
            })
            .collect();
        let at_yield = Step::Let {
            local: yielded,
            value: self.yielded.clone(),
            then: Box::new(Step::Any(calls)),
        };
        Action {
            name: format!("{}!?", action.name),
            params: action.params,
            locals,
            body: replace_yield(&action.body, &at_yield),
            span: action.span,
        }
    }
}

/// `step` with its yield replaced by `with`.
fn replace_yield(step: &Step, with: &Step) -> Step {
    match step {
        Step::Yield(_) => with.clone(),
        Step::Let { local, value, then } => Step::Let {
            local: *local,
            value: value.clone(),
            then: Box::new(replace_yield(then, with)),
        },
        Step::If { cond, then, otherwise } => Step::If {
            cond: cond.clone(),
            then: Box::new(replace_yield(then, with)),
            otherwise: Box::new(replace_yield(otherwise, with)),
        },
        other => other.clone(),
    }
}

/// A site: an expression a step computes, the `let`s bound on the way to it, and what the
/// `require`s, `if`s and `match` arms on the way pin (as [`facts_of`] gives them).
struct Site {
    expr: Expr,
    env: HashMap<LocalId, Expr>,
    path: Path,
}

/// The branches taken on the way to a site: `if` conditions and whether they hold, and
/// `match` scrutinees with the arm's pattern.
#[derive(Clone, Default)]
struct Path {
    conds: Vec<(Expr, bool)>,
    arms: Vec<(Expr, spock_ir::Pattern)>,
}

/// The expressions a step computes, in the order they're written: each `let`'s value, and
/// each state it yields.
fn collect_sites(
    step: &Step,
    env: &mut HashMap<LocalId, Expr>,
    path: &mut Path,
    out: &mut Vec<Site>,
) {
    let here = |expr: &Expr, env: &HashMap<LocalId, Expr>, path: &Path| Site {
        expr: expr.clone(),
        env: env.clone(),
        path: path.clone(),
    };
    match step {
        Step::Let { local, value, then } => {
            out.push(here(value, env, path));
            env.insert(*local, value.clone());
            collect_sites(then, env, path, out);
            env.remove(local);
        }
        Step::Yield(e) => out.push(here(e, env, path)),
        Step::If { cond, then, otherwise } => {
            for (branch, holds) in [(then, true), (otherwise, false)] {
                path.conds.push((cond.clone(), holds));
                collect_sites(branch, env, path, out);
                path.conds.pop();
            }
        }
        Step::Match { scrutinee, arms } => {
            for (p, arm) in arms {
                path.arms.push((scrutinee.clone(), p.clone()));
                collect_sites(arm, env, path, out);
                path.arms.pop();
            }
        }
        _ => each_child(step, &mut |s| collect_sites(s, env, path, out)),
    }
}

/// Whether `step` yields anywhere.
fn yields(step: &Step) -> bool {
    if let Step::Yield(_) = step {
        return true;
    }
    let mut found = false;
    each_child(step, &mut |s| found = found || yields(s));
    found
}

/// The goal body for the mutant `variant` of site `site`: `step`, with the site's value
/// computed again as the mutant under a new local, every later `let` that reads a shadowed
/// local computed again from the shadows, and each yield replaced by "yield `self` if the
/// shadowed state differs".
#[allow(clippy::too_many_arguments)]
fn shadowed(
    step: &Step,
    site: usize,
    seen: &mut usize,
    variant: &Expr,
    shadow: &mut HashMap<LocalId, LocalId>,
    locals: &mut Vec<Local>,
    program: &mut Program,
) -> Step {
    match step {
        Step::Let { local, value, then } => {
            let here = *seen;
            *seen += 1;
            let other = if here == site {
                Some(variant.clone())
            } else if reads(value, shadow) {
                Some(substitute(value, shadow))
            } else {
                None
            };
            let saved = shadow.get(local).copied();
            let mut wrap: Option<(LocalId, Expr)> = None;
            if let Some(other) = other {
                let id = LocalId(locals.len() as u32);
                let mut l = locals[local.index()].clone();
                l.name = format!("{}'", l.name);
                locals.push(l);
                shadow.insert(*local, id);
                wrap = Some((id, other));
            } else {
                shadow.remove(local);
            }
            let inner = shadowed(then, site, seen, variant, shadow, locals, program);
            match saved {
                Some(s) => {
                    shadow.insert(*local, s);
                }
                None => {
                    shadow.remove(local);
                }
            }
            let inner = match wrap {
                Some((id, other)) => Step::Let { local: id, value: other, then: Box::new(inner) },
                None => inner,
            };
            Step::Let { local: *local, value: value.clone(), then: Box::new(inner) }
        }
        Step::Yield(e) => {
            let here = *seen;
            *seen += 1;
            let other = if here == site { variant.clone() } else { substitute(e, shadow) };
            if other == *e {
                return Step::Stop;
            }
            let bool_ty = program.intern(spock_ir::Type::Bool);
            let span = e.span;
            let this = Expr { kind: ExprKind::Local(LocalId(0)), ty: e.ty, span };
            Step::If {
                cond: Expr {
                    kind: ExprKind::Binary(BinOp::Ne, Box::new(e.clone()), Box::new(other)),
                    ty: bool_ty,
                    span,
                },
                then: Box::new(Step::Yield(this)),
                otherwise: Box::new(Step::Stop),
            }
        }
        Step::Stop | Step::Random { .. } => {
            // A random step's outcomes aren't a write this rule mutates; count its site so
            // the numbering matches `collect_sites`.
            Step::Stop
        }
        Step::OneOf { local, domain, then } => Step::OneOf {
            local: *local,
            domain: domain.clone(),
            then: Box::new(shadowed(then, site, seen, variant, shadow, locals, program)),
        },
        Step::Bind { local, action, args, then } => Step::Bind {
            local: *local,
            action: *action,
            args: args.clone(),
            then: Box::new(shadowed(then, site, seen, variant, shadow, locals, program)),
        },
        Step::Any(steps) => Step::Any(
            steps
                .iter()
                .map(|s| shadowed(s, site, seen, variant, shadow, locals, program))
                .collect(),
        ),
        Step::If { cond, then, otherwise } => {
            let then = shadowed(then, site, seen, variant, shadow, locals, program);
            let otherwise = shadowed(otherwise, site, seen, variant, shadow, locals, program);
            Step::If { cond: cond.clone(), then: Box::new(then), otherwise: Box::new(otherwise) }
        }
        Step::Match { scrutinee, arms } => Step::Match {
            scrutinee: scrutinee.clone(),
            arms: arms
                .iter()
                .map(|(p, s)| {
                    (p.clone(), shadowed(s, site, seen, variant, shadow, locals, program))
                })
                .collect(),
        },
    }
}

/// Whether `e` reads a local in `shadow`.
fn reads(e: &Expr, shadow: &HashMap<LocalId, LocalId>) -> bool {
    if shadow.is_empty() {
        return false;
    }
    if let ExprKind::Local(l) = &e.kind {
        return shadow.contains_key(l);
    }
    let mut e = e.clone();
    children_mut(&mut e).into_iter().any(|c| reads(c, shadow))
}

/// `e` reading each shadowed local's shadow.
fn substitute(e: &Expr, shadow: &HashMap<LocalId, LocalId>) -> Expr {
    let mut e = e.clone();
    substitute_mut(&mut e, shadow);
    e
}

fn substitute_mut(e: &mut Expr, shadow: &HashMap<LocalId, LocalId>) {
    if let ExprKind::Local(l) = &mut e.kind {
        if let Some(s) = shadow.get(l) {
            *l = *s;
        }
        return;
    }
    for c in children_mut(e) {
        substitute_mut(c, shadow);
    }
}

/// The mutants of each function's body, memoized: a mutant of `f` is a new function.
struct FnMutants {
    memo: HashMap<FnId, Vec<(FnId, Op, Span, String)>>,
    visiting: HashSet<FnId>,
}

fn fn_mutants(
    f: FnId,
    program: &mut Program,
    fns: &mut FnMutants,
) -> Vec<(FnId, Op, Span, String)> {
    if let Some(found) = fns.memo.get(&f) {
        return found.clone();
    }
    let original: Function = program.fns[f.index()].clone();
    // A recursive function's mutants would call themselves under the original name; leave
    // them, and any function already being mutated up the call chain, alone.
    if original.recursive || !fns.visiting.insert(f) {
        return vec![];
    }
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for v in variants(&original.body, None, false, program, fns) {
        if !seen.insert(format!("{:?}", v.expr.kind)) {
            continue;
        }
        let id = FnId(program.fns.len() as u32);
        program.fns.push(Function {
            name: format!("{}!{}", original.name, found.len() + 1),
            body: v.expr,
            ..original.clone()
        });
        found.push((id, v.op, v.span, v.with));
    }
    fns.visiting.remove(&f);
    fns.memo.insert(f, found.clone());
    found
}

/// The wrong versions of `e`: the operators applied at `e`, then at each part of it, then in
/// the functions it calls.
fn variants(
    e: &Expr,
    ctx: Option<&Ctx>,
    in_chain: bool,
    program: &mut Program,
    fns: &mut FnMutants,
) -> Vec<Variant> {
    let mut out = Vec::new();
    // A read of the state, as its initial value; only the whole read, not its base.
    let chain =
        matches!(e.kind, ExprKind::Field(..) | ExprKind::Index(..) | ExprKind::Component(..));
    if chain
        && !in_chain
        && let Some(ctx) = ctx
        && let Some(initial) = ctx.initial(e)
        && !(prune() && read_init_same(ctx, e))
    {
        out.push(Variant {
            expr: initial,
            op: Op::ReadInit,
            span: e.span,
            with: "its initial value".into(),
        });
    }
    let at = |kind: ExprKind, op: Op, with: &str| Variant {
        expr: Expr { kind, ty: e.ty, span: e.span },
        op,
        span: e.span,
        with: with.to_string(),
    };
    match &e.kind {
        ExprKind::Binary(op, a, b) => {
            let swap = |o: BinOp| ExprKind::Binary(o, a.clone(), b.clone());
            let sym = |o: BinOp| match o {
                BinOp::Lt => "<",
                BinOp::Le => "<=",
                BinOp::Gt => ">",
                BinOp::Ge => ">=",
                _ => "?",
            };
            let boundary = match op {
                BinOp::Lt => Some(BinOp::Le),
                BinOp::Le => Some(BinOp::Lt),
                BinOp::Gt => Some(BinOp::Ge),
                BinOp::Ge => Some(BinOp::Gt),
                _ => None,
            };
            let flip = match op {
                BinOp::Lt => Some(BinOp::Gt),
                BinOp::Gt => Some(BinOp::Lt),
                BinOp::Le => Some(BinOp::Ge),
                BinOp::Ge => Some(BinOp::Le),
                _ => None,
            };
            if let Some(o) = boundary {
                out.push(at(swap(o), Op::Boundary, sym(o)));
            }
            if let Some(o) = flip {
                out.push(at(swap(o), Op::Flip, sym(o)));
            }
            match op {
                BinOp::And | BinOp::Or => {
                    out.push(Variant {
                        expr: (**a).clone(),
                        op: Op::DropCondition,
                        span: b.span,
                        with: "left out".into(),
                    });
                    out.push(Variant {
                        expr: (**b).clone(),
                        op: Op::DropCondition,
                        span: a.span,
                        with: "left out".into(),
                    });
                }
                BinOp::Union | BinOp::Diff => out.push(Variant {
                    expr: (**a).clone(),
                    op: Op::DropSetOp,
                    span: e.span,
                    with: "left side only".into(),
                }),
                _ => {}
            }
        }
        ExprKind::Builtin(Builtin::Max, args) => {
            out.push(at(ExprKind::Builtin(Builtin::Min, args.clone()), Op::Extremum, "min"))
        }
        ExprKind::Builtin(Builtin::Min, args) => {
            out.push(at(ExprKind::Builtin(Builtin::Max, args.clone()), Op::Extremum, "max"))
        }
        ExprKind::If { then, otherwise, .. } => {
            out.push(Variant {
                expr: (**then).clone(),
                op: Op::Branch,
                span: e.span,
                with: "always the first branch".into(),
            });
            out.push(Variant {
                expr: (**otherwise).clone(),
                op: Op::Branch,
                span: e.span,
                with: "always the else branch".into(),
            });
        }
        ExprKind::Update { base, updates } => {
            for i in 0..updates.len() {
                let (path, value) = &updates[i];
                // The old value here and the initial one, read the same way.
                let old = at_path(base, path, program, value.ty);
                let first = ctx.and_then(|ctx| {
                    let init_base = ctx.initial(base)?;
                    Some(simplify(&at_path(&init_base, path, program, value.ty)?))
                });
                // What the old value is a fact about: the place before this update. Keeping
                // it exposes what an earlier path of the same update wrote there when the two
                // can be the same place (`m.update(p, x).update(q, y)` at `p == q`), so a
                // guard's fact about it says nothing of the kept value then.
                let alone = updates[..i].iter().all(|(earlier, _)| disjoint(earlier, path));
                let pinned =
                    ctx.zip(old.as_ref()).and_then(|(ctx, old)| ctx.pinned(old)).filter(|_| alone);
                // Where a guard pins the old value to the one written, keeping it writes the
                // same: neither keep-old nor its once-set form can differ.
                if prune() && pinned.is_some_and(|k| same_closed(k, value)) {
                    continue;
                }
                let mut rest = updates.clone();
                rest.remove(i);
                let kind = if rest.is_empty() {
                    base.kind.clone()
                } else {
                    ExprKind::Update { base: base.clone(), updates: rest }
                };
                let kept = Expr { kind, ty: e.ty, span: e.span };
                out.push(Variant {
                    expr: kept.clone(),
                    op: Op::KeepOld,
                    span: value.span,
                    with: "old value kept".into(),
                });
                // Kept only once the path holds something other than its initial value.
                if let (Some(old), Some(first)) = (old, first)
                    && !(prune() && alone && once_set_same(program, value, &first, pinned))
                {
                    let bool_ty = program.intern(spock_ir::Type::Bool);
                    let set = Expr {
                        kind: ExprKind::Binary(BinOp::Ne, Box::new(old), Box::new(first)),
                        ty: bool_ty,
                        span: value.span,
                    };
                    out.push(Variant {
                        expr: Expr {
                            kind: ExprKind::If {
                                cond: Box::new(set),
                                then: Box::new(kept),
                                otherwise: Box::new(e.clone()),
                            },
                            ty: e.ty,
                            span: e.span,
                        },
                        op: Op::KeepOldWhenSet,
                        span: value.span,
                        with: "old value kept once set".into(),
                    });
                }
            }
        }
        ExprKind::SetOf { binders, filter: Some(filter), value } => out.push(Variant {
            expr: Expr {
                kind: ExprKind::SetOf {
                    binders: binders.clone(),
                    filter: None,
                    value: value.clone(),
                },
                ty: e.ty,
                span: e.span,
            },
            op: Op::DropFilter,
            span: filter.span,
            with: "left out".into(),
        }),
        ExprKind::SeqOf { binders, filter: Some(filter), value } => out.push(Variant {
            expr: Expr {
                kind: ExprKind::SeqOf {
                    binders: binders.clone(),
                    filter: None,
                    value: value.clone(),
                },
                ty: e.ty,
                span: e.span,
            },
            op: Op::DropFilter,
            span: filter.span,
            with: "left out".into(),
        }),
        _ => {}
    }
    // Each part's wrong versions, in place, under what the branch it's in pins.
    let mut probe = e.clone();
    let n = children_mut(&mut probe).len();
    let agree = prune()
        && match &e.kind {
            ExprKind::If { cond, then, otherwise } => arms_agree(cond, then, otherwise),
            _ => false,
        };
    for i in 0..n {
        let child = {
            let mut c = e.clone();
            children_mut(&mut c)[i].clone()
        };
        let inner = ctx.map(|ctx| match &e.kind {
            ExprKind::If { cond, .. } if i > 0 => ctx.assuming(cond, i == 1),
            ExprKind::Match { scrutinee, arms } if i > 0 => ctx.matching(scrutinee, &arms[i - 1].0),
            _ => ctx.clone(),
        });
        for v in variants(&child, inner.as_ref(), chain, program, fns) {
            // `<` for `<=` in a condition whose branches agree where its sides are equal
            // chooses the same value: `min` and `max` written as an `if`.
            if agree && i == 0 && v.op == Op::Boundary && v.span == child.span {
                continue;
            }
            let mut whole = e.clone();
            *children_mut(&mut whole)[i] = v.expr;
            out.push(Variant { expr: whole, op: v.op, span: v.span, with: v.with });
        }
    }
    // A call's wrong versions: the function's, at this call.
    if let ExprKind::Call(f, args) = &e.kind {
        for (g, op, span, with) in fn_mutants(*f, program, fns) {
            out.push(Variant {
                expr: Expr { kind: ExprKind::Call(g, args.clone()), ty: e.ty, span: e.span },
                op,
                span,
                with,
            });
        }
    }
    out
}

/// Whether `a` and `b`, two paths of one update, name different places in every state: at
/// some step they take different fields or components, or index with different closed
/// values. A path that is a prefix of the other, or a key computed from the state, may
/// overlap.
fn disjoint(a: &[PathStep], b: &[PathStep]) -> bool {
    a.iter().zip(b).any(|steps| match steps {
        (PathStep::Field(x), PathStep::Field(y)) => x != y,
        (PathStep::Component(x), PathStep::Component(y)) => x != y,
        (PathStep::Index(x), PathStep::Index(y)) => closed(x) && closed(y) && !same_closed(x, y),
        _ => false,
    })
}

/// Whether the initial value of `e`, a read of the state, is the value it has at the site:
/// it reads a field no action writes, or a guard pins it to the initial value.
fn read_init_same(ctx: &Ctx, e: &Expr) -> bool {
    ctx.reads_fixed(e)
        || ctx.pinned(e).zip(ctx.first(e)).is_some_and(|(k, first)| same_closed(k, &first))
}

/// Whether keeping the old value once it differs from `first`, the initial value, writes
/// the same as writing `value`, or the same as keeping it always (keep-old's goal):
/// - `value` is the initial value: once-set is keep-old.
/// - A guard pins the old value to the initial value: it is never set here.
/// - A Boolean written one literal, initially the other: once set it is `value`.
fn once_set_same(program: &Program, value: &Expr, first: &Expr, pinned: Option<&Expr>) -> bool {
    let is_bool = matches!(program.tys[value.ty.index()], spock_ir::Type::Bool);
    same_closed(value, first)
        || pinned.is_some_and(|k| same_closed(k, first))
        || (is_bool
            && matches!((&value.kind, &first.kind),
                (ExprKind::Bool(a), ExprKind::Bool(b)) if a != b))
}

/// The expressions directly in `e`, in order.
fn children_mut(e: &mut Expr) -> Vec<&mut Expr> {
    fn domain(d: &mut Domain) -> Option<&mut Expr> {
        d.expr_mut()
    }
    match &mut e.kind {
        ExprKind::Bool(_)
        | ExprKind::Int(_)
        | ExprKind::Atom(..)
        | ExprKind::Const(_)
        | ExprKind::Local(_)
        | ExprKind::BitVec(_)
        | ExprKind::Float(_)
        | ExprKind::Rational(_)
        | ExprKind::Char(_)
        | ExprKind::Str(_) => vec![],
        ExprKind::Field(a, _) | ExprKind::Component(a, _) | ExprKind::Unary(_, a) => vec![a],
        ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => vec![a, b],
        ExprKind::Builtin(_, args)
        | ExprKind::Call(_, args)
        | ExprKind::Struct(_, args)
        | ExprKind::Ctor(_, _, args)
        | ExprKind::Tuple(args)
        | ExprKind::Set(args)
        | ExprKind::Seq(args)
        | ExprKind::Enabled(_, args) => args.iter_mut().collect(),
        ExprKind::If { cond, then, otherwise } => vec![cond, then, otherwise],
        ExprKind::Match { scrutinee, arms } => {
            let mut out: Vec<&mut Expr> = vec![scrutinee];
            out.extend(arms.iter_mut().map(|(_, e)| e));
            out
        }
        ExprKind::Let { value, body, .. } => vec![value, body],
        ExprKind::Map(pairs) => pairs.iter_mut().flat_map(|(k, v)| [k, v]).collect(),
        ExprKind::Update { base, updates } => {
            let mut out: Vec<&mut Expr> = vec![base];
            for (path, value) in updates.iter_mut() {
                for step in path.iter_mut() {
                    if let PathStep::Index(k) = step {
                        out.push(k);
                    }
                }
                out.push(value);
            }
            out
        }
        ExprKind::Quant { binders, body, .. } => {
            let mut out: Vec<&mut Expr> =
                binders.iter_mut().filter_map(|(_, d)| domain(d)).collect();
            out.push(body);
            out
        }
        ExprKind::Choose { domain: d, body, .. } => {
            let mut out: Vec<&mut Expr> = domain(d).into_iter().collect();
            out.push(body);
            out
        }
        ExprKind::SetOf { binders, filter, value } | ExprKind::SeqOf { binders, filter, value } => {
            let mut out: Vec<&mut Expr> =
                binders.iter_mut().filter_map(|(_, d)| domain(d)).collect();
            if let Some(f) = filter {
                out.push(f);
            }
            out.push(value);
            out
        }
        ExprKind::SumOf { binders, value } => {
            let mut out: Vec<&mut Expr> =
                binders.iter_mut().filter_map(|(_, d)| domain(d)).collect();
            out.push(value);
            out
        }
        ExprKind::MapOf { domain: d, value, .. } => {
            let mut out: Vec<&mut Expr> = domain(d).into_iter().collect();
            out.push(value);
            out
        }
    }
}

/// Wherever `step` binds an action with goals, it binds the goals too, with the same
/// arguments, each yielding the state as it was.
pub(crate) fn bind_goals(step: &mut Step, goals: &[&Goal]) {
    crate::requires::each_child_mut(step, &mut |s| bind_goals(s, goals));
    let original = step.clone();
    if let Step::Bind { local, action, args, .. } = &original {
        let mut entries: Vec<&Goal> = Vec::new();
        for goal in goals.iter().filter(|g| g.action == *action) {
            if entries.iter().all(|e| e.entry != goal.entry) {
                entries.push(goal);
            }
        }
        if entries.is_empty() {
            return;
        }
        let mut branches = vec![original.clone()];
        for goal in entries {
            branches.push(Step::Bind {
                local: *local,
                action: goal.entry,
                args: args.clone(),
                then: Box::new(Step::Yield(Expr {
                    kind: ExprKind::Local(*local),
                    ty: goal.state_ty,
                    span: goal.span,
                })),
            });
        }
        *step = Step::Any(branches);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The actions `next` binds once the goals are bound.
    fn bound(source: &str) -> (Vec<String>, usize) {
        let program = spock_types::load("test.spock", source, Some("m"))
            .unwrap_or_else(|d| panic!("{}", d.render("test.spock", source)));
        let base = program.actions.len();
        let (mut out, goals, _) = augment(&program, base);
        let next = out.model.next.index();
        let mut body = out.actions[next].body.clone();
        bind_goals(&mut body, &goals.iter().collect::<Vec<_>>());
        out.actions[next].body = body;
        let mut ids = Vec::new();
        binds(&out.actions[next].body, &mut ids);
        (ids.iter().map(|a| out.actions[a.index()].name.clone()).collect(), goals.len())
    }

    /// Each goal's operator and the source text of what it replaces.
    fn goals(source: &str) -> Vec<(&'static str, String)> {
        let program = spock_types::load("test.spock", source, Some("m"))
            .unwrap_or_else(|d| panic!("{}", d.render("test.spock", source)));
        let base = program.actions.len();
        let (_, goals, _) = augment(&program, base);
        goals
            .iter()
            .map(|g| (g.op.name(), source[g.span.lo as usize..g.span.hi as usize].to_string()))
            .collect()
    }

    fn has(goals: &[(&str, String)], op: &str, text: &str) -> bool {
        goals.iter().any(|(o, t)| *o == op && t == text)
    }

    #[test]
    fn a_boundary_where_both_branches_agree_at_equality_is_not_a_goal() {
        let goals = goals(
            r#"
            fn min(a: Int, b: Int) -> Int { if a <= b { a } else { b } }
            fn dist(a: Int, b: Int) -> Int { if a > b { a - b } else { b - a } }
            fn cut(s: Seq<Int>, from: Int, to: Int) -> Seq<Int> {
                if to <= from { [] } else { s.slice(from, to) }
            }
            fn step(a: Int, b: Int) -> Int { if a < b { a + 1 } else { b } }
            struct State { x: 0..=3, y: 0..=3, s: Seq<Int> }
            impl State {
                action init() -> State { State { x: 0, y: 3, s: [1, 2] } }
                action go(self) -> State {
                    State { x: min(self.x, self.y), y: dist(self.x, self.y),
                            s: cut(self.s, self.x, self.y) }
                }
                action up(self) -> State { State { ..self, x: step(self.x, self.y) } }
                action next(self) -> State { any { self.go(), self.up() } }
            }
            model m { init = State::init; next = State::next; deadlock = false; }
            "#,
        );
        for cond in ["a <= b", "a > b", "to <= from"] {
            assert!(!has(&goals, "boundary", cond), "{cond}: {goals:?}");
            // The opposite extreme still is one.
            assert!(has(&goals, "flip", cond), "{cond}: {goals:?}");
        }
        // At a == b, a + 1 and b differ.
        assert!(has(&goals, "boundary", "a < b"), "{goals:?}");
    }

    #[test]
    fn a_write_a_guard_makes_the_same_is_not_a_goal() {
        let goals = goals(
            r#"
            type Pc = | A0 | A1 | A2;
            struct State { pc: Map<0..=1, Pc>, n: Int, done: Bool }
            impl State {
                action init() -> State {
                    State { pc: { p -> A0 for p: 0..=1 }, n: 0, done: false }
                }
                action start(self, p: 0..=1) -> State {
                    match self.pc[p] {
                        A0 => Self { ..self, pc: self.pc.update(p, A1), n: self.n + 1 },
                        _ => Self { ..self, pc: self.pc.update(p, A2) },
                    }
                }
                action finish(self) -> State {
                    require self.n == 2;
                    require !self.done;
                    Self { ..self, n: 2, done: true }
                }
                action next(self) -> State {
                    any { any p: 0..=1 { self.start(p) }, self.finish() }
                }
            }
            model m { init = State::init; next = State::next; deadlock = false; }
            "#,
        );
        // Under `A0 =>`, pc[p] is its initial value: never set, and reading its initial
        // value reads it.
        assert!(!has(&goals, "keep-old-when-set", "A1"), "{goals:?}");
        assert!(has(&goals, "keep-old", "A1"), "{goals:?}");
        // Under `_ =>` nothing pins it.
        assert!(has(&goals, "keep-old-when-set", "A2"), "{goals:?}");
        // n is 2 where finish writes 2: keeping it writes the same.
        assert!(!has(&goals, "keep-old", "2"), "{goals:?}");
        assert!(!has(&goals, "keep-old-when-set", "2"), "{goals:?}");
        // done is false, its initial value, where it's written true; and a Boolean set to
        // true from false holds true once set.
        assert!(has(&goals, "keep-old", "true"), "{goals:?}");
        assert!(!has(&goals, "keep-old-when-set", "true"), "{goals:?}");
        // n isn't pinned in start.
        assert!(has(&goals, "keep-old-when-set", "self.n + 1"), "{goals:?}");
        assert!(has(&goals, "read-init", "self.n"), "{goals:?}");
    }

    #[test]
    fn reading_the_initial_value_of_a_field_no_action_writes_is_not_a_goal() {
        let goals = goals(
            r#"
            struct State { limit: Int, n: Int, m: Int }
            impl State {
                action init() -> State { State { limit: 2, n: 0, m: 0 } }
                action inc(self) -> State {
                    require self.n < self.limit;
                    Self { ..self, n: self.n + 1, m: self.limit + self.m }
                }
                action reset(self) -> State { State { limit: self.limit, n: 0, m: 0 } }
                action next(self) -> State { any { self.inc(), self.reset() } }
            }
            model m { init = State::init; next = State::next; deadlock = false; }
            "#,
        );
        assert!(!has(&goals, "read-init", "self.limit"), "{goals:?}");
        assert!(has(&goals, "read-init", "self.m"), "{goals:?}");
    }

    /// Writing the initial value, keeping the old value once set is keep-old's own goal.
    #[test]
    fn keeping_the_old_value_once_set_is_not_a_second_goal_where_the_write_is_the_initial_value() {
        let goals = goals(
            r#"
            struct State { lock: 0..=1 }
            impl State {
                action init() -> State { State { lock: 0 } }
                action take(self) -> State { Self { ..self, lock: 1 } }
                action free(self) -> State { Self { ..self, lock: 0 } }
                action next(self) -> State { any { self.take(), self.free() } }
            }
            model m { init = State::init; next = State::next; deadlock = false; }
            "#,
        );
        assert!(has(&goals, "keep-old", "0"), "{goals:?}");
        assert!(!has(&goals, "keep-old-when-set", "0"), "{goals:?}");
        assert!(has(&goals, "keep-old-when-set", "1"), "{goals:?}");
    }

    /// Keeping the old value at one path of an update exposes what an earlier path wrote
    /// when the two are the same place, so neither a guard's pin nor the Boolean rule
    /// says what the kept value is there: both goals stay unless the paths are disjoint.
    #[test]
    fn an_earlier_path_of_the_same_update_that_may_alias_keeps_the_goals() {
        let aliased = goals(
            r#"
            struct State { m: Map<0..=1, 0..=2>, b: Map<0..=1, Bool> }
            impl State {
                action init() -> State {
                    State { m: { k -> 0 for k: 0..=1 }, b: { k -> false for k: 0..=1 } }
                }
                action set(self, k: 0..=1) -> State { Self { ..self, m: self.m.update(k, 1) } }
                action go(self, p: 0..=1, q: 0..=1) -> State {
                    require self.m[q] == 1;
                    Self { ..self, m: self.m.update(p, 2).update(q, 1) }
                }
                action flip(self, p: 0..=1, q: 0..=1) -> State {
                    Self { ..self, b: self.b.update(p, false).update(q, true) }
                }
                action next(self) -> State {
                    any {
                        any k: 0..=1 { self.set(k) },
                        any p: 0..=1 { any q: 0..=1 { any { self.go(p, q), self.flip(p, q) } } },
                    }
                }
            }
            model m { init = State::init; next = State::next; deadlock = false; }
            "#,
        );
        // go at p == q: keeping q's old 1 leaves p's 2. (set's 1 has no pin.)
        let ones = |op: &str| aliased.iter().filter(|(o, t)| *o == op && t == "1").count();
        assert_eq!(ones("keep-old"), 2, "{aliased:?}");
        assert_eq!(ones("keep-old-when-set"), 2, "{aliased:?}");
        // flip at p == q: keeping q's old value once set leaves p's false.
        assert!(has(&aliased, "keep-old-when-set", "true"), "{aliased:?}");
        let apart = goals(
            r#"
            struct State { c: Map<0..=1, Bool> }
            impl State {
                action init() -> State { State { c: { k -> false for k: 0..=1 } } }
                action apart(self) -> State {
                    Self { ..self, c: self.c.update(0, false).update(1, true) }
                }
                action next(self) -> State { self.apart() }
            }
            model m { init = State::init; next = State::next; deadlock = false; }
            "#,
        );
        // Different literal keys: once set, c[1] holds true.
        assert!(!has(&apart, "keep-old-when-set", "true"), "{apart:?}");
        assert!(has(&apart, "keep-old", "true"), "{apart:?}");
    }

    /// Each goal by what it replaces and how, with how many reached it and how many didn't.
    fn statuses(program: &Program) -> HashMap<(String, &'static str, String, Span), (u32, u32)> {
        use crate::cover::{Family, cover};
        let options = crate::Options {
            workers: 1,
            progress: false,
            max_distinct: Some(500_000),
            ..crate::Options::default()
        };
        let (_, covered) = cover(program, &options, &[Family::Actions, Family::Writes]);
        let covered = covered.expect("the model passes");
        assert!(covered.actions.complete, "a complete search");
        let mut out: HashMap<_, (u32, u32)> = HashMap::new();
        for g in covered.writes.expect("write goals") {
            let key = (program.actions[g.action.index()].name.clone(), g.op.name(), g.with, g.span);
            let entry = out.entry(key).or_default();
            if g.witness.is_some() { entry.0 += 1 } else { entry.1 += 1 }
        }
        out
    }

    /// Pruning only leaves out goals no state reaches, or a once-set goal whose keep-old goal
    /// is the same and is reached: on corpus specs where it prunes, every goal reached
    /// without pruning is reached with it.
    #[test]
    fn pruning_keeps_every_write_goal_a_corpus_spec_reaches() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for (file, model) in [
            ("specs/two_phase.spock", "three_rms"),
            ("specs/echo.spock", "three_nodes"),
            ("specs/kvstore.spock", "three_keys"),
            ("specs/random_access_file.spock", "small"),
            ("specs/lock.spock", "two_procs"),
            ("specs/simple.spock", "five"),
            ("examples/reset_cause.spock", "one_reader"),
        ] {
            let source = std::fs::read_to_string(root.join(file)).expect(file);
            let program = spock_types::load(file, &source, Some(model))
                .unwrap_or_else(|d| panic!("{}", d.render(file, &source)));
            KEEP_EQUIVALENT.with(|k| k.set(true));
            let all = statuses(&program);
            KEEP_EQUIVALENT.with(|k| k.set(false));
            let pruned = statuses(&program);
            let count = |m: &HashMap<_, (u32, u32)>| m.values().map(|(r, u)| r + u).sum::<u32>();
            assert!(count(&pruned) < count(&all), "{file}: nothing pruned");
            for ((action, op, with, span), (reached, _)) in &all {
                let kept =
                    pruned.get(&(action.clone(), op, with.clone(), *span)).map_or(0, |s| s.0);
                if kept >= *reached {
                    continue;
                }
                // Once-set where the write is the initial value: keep-old's goal.
                let keep_old = (action.clone(), "keep-old", "old value kept".to_string(), *span);
                assert!(
                    *op == "keep-old-when-set" && pruned.get(&keep_old).is_some_and(|s| s.0 > 0),
                    "{file}: {action} {op} {with} at {span:?} reached {reached} times, \
                     {kept} once pruned"
                );
            }
        }
    }

    #[test]
    fn an_action_that_yields_once_has_one_entry_for_all_its_goals() {
        let (names, goals) = bound(
            r#"
            struct State { n: Int, m: Int }
            impl State {
                action init() -> State { State { n: 0, m: 0 } }
                action step(self, k: 1..=2) -> State {
                    let a = self.n + k;
                    require a < 4;
                    let b = if a > 1 { a } else { 0 };
                    State { n: a, m: if b > self.m { b } else { self.m } }
                }
                action next(self) -> State { any k: 1..=2 { self.step(k) } }
            }
            model m { init = State::init; next = State::next; deadlock = false; }
            "#,
        );
        assert!(goals > 3, "{goals} goals");
        assert_eq!(names, ["State::step", "State::step!?"]);
    }

    #[test]
    fn an_action_that_yields_in_two_places_has_an_entry_per_goal() {
        let (names, goals) = bound(
            r#"
            struct State { n: Int }
            impl State {
                action init() -> State { State { n: 0 } }
                action step(self) -> State {
                    require self.n < 3;
                    if self.n > 1 { State { n: self.n + 1 } } else { State { n: self.n + 2 } }
                }
                action next(self) -> State { any { self.step() } }
            }
            model m { init = State::init; next = State::next; deadlock = false; }
            "#,
        );
        assert_eq!(names.len(), goals + 1, "{names:?}");
    }
}
