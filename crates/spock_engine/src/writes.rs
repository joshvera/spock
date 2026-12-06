//! Coverage of what an action writes (RFD0016): for each plausible wrong version of what a
//! step of an action computes, a shortest behavior to a reachable state and arguments where
//! the action is enabled and the wrong version yields a different successor. That is weak
//! mutation of the model, restricted to what actions write: a test that replays the behavior
//! and the input puts the implementation where a bug of that shape would write a different
//! value, and `spock trace` judges the state it does write.
//!
//! Guard coverage (`--cover guards`, `--cover conditions`) never asks for such a state. A new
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
use crate::requires::{binds, each_child};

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
        ExprKind::Quant { binders, .. } | ExprKind::SetOf { binders, .. } => {
            binders.iter_mut().for_each(|(l, _)| bump(l))
        }
        ExprKind::Match { arms, .. } => {
            arms.iter_mut().for_each(|(p, _)| relabel_pattern(p, to))
        }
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
    bound.retain(|a| {
        *a != program.model.init && !program.model.hidden.contains(a) && a.index() < base
    });
    bound.sort_by_key(|a| a.index());
    bound.dedup();

    let mut fns = FnMutants { memo: HashMap::new(), visiting: HashSet::new() };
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
        collect_sites(&original.body, &mut HashMap::new(), &mut sites);
        let mut index = 0u32;
        let mut left_out = 0usize;
        let first = goals.len();
        for (site, (expr, env)) in sites.iter().enumerate() {
            let mut seen: HashSet<String> = HashSet::new();
            let ctx = init.as_ref().map(|(fields, _)| Ctx {
                init: fields.clone(),
                state: program.state,
                env: env.clone(),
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
        let cond = Expr {
            kind: ExprKind::Builtin(Builtin::Defined, vec![cond]),
            ty: bool_ty,
            span,
        };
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

/// The expressions a step computes, in the order they're written: each `let`'s value, and
/// each state it yields.
fn collect_sites(
    step: &Step,
    env: &mut HashMap<LocalId, Expr>,
    out: &mut Vec<(Expr, HashMap<LocalId, Expr>)>,
) {
    match step {
        Step::Let { local, value, then } => {
            out.push((value.clone(), env.clone()));
            env.insert(*local, value.clone());
            collect_sites(then, env, out);
            env.remove(local);
        }
        Step::Yield(e) => out.push((e.clone(), env.clone())),
        _ => each_child(step, &mut |s| collect_sites(s, env, out)),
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
                let mut rest = updates.clone();
                let (_, value) = rest.remove(i);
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
                let (path, _) = &updates[i];
                if let Some(ctx) = ctx
                    && let Some(old) = at_path(base, path, program, value.ty)
                    && let Some(init_base) = ctx.initial(base)
                    && let Some(first) = at_path(&init_base, path, program, value.ty)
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
        _ => {}
    }
    // Each part's wrong versions, in place.
    let mut probe = e.clone();
    let n = children_mut(&mut probe).len();
    for i in 0..n {
        let child = {
            let mut c = e.clone();
            children_mut(&mut c)[i].clone()
        };
        for v in variants(&child, ctx, chain, program, fns) {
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

/// The expressions directly in `e`, in order.
fn children_mut(e: &mut Expr) -> Vec<&mut Expr> {
    fn domain(d: &mut Domain) -> Option<&mut Expr> {
        match d {
            Domain::Set(e) => Some(e),
            Domain::Type(_) => None,
        }
    }
    match &mut e.kind {
        ExprKind::Bool(_)
        | ExprKind::Int(_)
        | ExprKind::Atom(..)
        | ExprKind::Const(_)
        | ExprKind::Local(_)
        | ExprKind::BitVec(_) => vec![],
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
        ExprKind::SetOf { binders, filter, value } => {
            let mut out: Vec<&mut Expr> =
                binders.iter_mut().filter_map(|(_, d)| domain(d)).collect();
            if let Some(f) = filter {
                out.push(f);
            }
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
