//! Coverage of an action's guards (RFD0016): for each `require` of each action `next` binds, a
//! shortest behavior to a state and arguments where that require alone keeps the action
//! disabled, which is unique-cause MC/DC with the action's own witness as the partner.
//!
//! It is a transform of the program, so the search is `--cover actions`' own. For an action
//! `a` and its `k`th require, `a#k` is `a` with that require negated, and the goal action
//! `a@k` takes `a`'s parameters and yields `self`, a stutter, when `enabled(a#k(args))` and
//! not `enabled(a(args))`. Wherever `next` binds `a`, it also binds each `a@k` to the same
//! arguments, so the goals range over the domains `next` calls `a` on. A goal step is a
//! stutter, so the states and the model's answers don't change; `--cover actions` on the
//! transformed program finds the first step of each goal action, whose arguments are the
//! input the require refuses.
//!
//! A require that is a conjunction, `require a && b;`, is one condition per conjunct, as if
//! written `require a; require b;`: each conjunct gets its own goal, the others holding.
//!
//! A require inside `any` is negated for every choice: `a#k` is enabled when some choice has
//! that require false and the rest true, and `a` is then disabled for every choice.

use spock_ir::{Action, ActionId, BinOp, Expr, ExprKind, Program, Span, Step, Type, UnOp};

use crate::report::{Coverage, Options, Report, State};

/// A `require` of a step action, and the shortest behavior to a state where it alone refuses
/// an input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequireGoal {
    pub action: ActionId,
    /// The require's place among the action's, from 1, in the order they're written.
    pub index: u32,
    /// The conjunct's place in the require, from 1, when the require is a conjunction.
    pub part: Option<u32>,
    /// The condition: the require's, or the conjunct's.
    pub span: Span,
    /// The behavior to the state, and the action and arguments the require refuses there.
    /// `None` when no reachable state and arguments of `next` have it: a require the call
    /// sites of `next` already imply, such as a message being in the set it's chosen from.
    pub witness: Option<(Vec<State>, State)>,
    pub form: Form,
    /// Whether the search for it explored every reachable state. A goal without a witness
    /// is unreachable when it did, and not reached within the budget when it didn't.
    pub complete: bool,
    /// The levels the search explored in full: a goal it didn't reach has no witness this
    /// many steps long or shorter.
    pub depth: usize,
    /// Whether the model has state or step constraints: a goal a complete search didn't
    /// reach is unreachable within them, not in the model's own behaviors.
    pub constrained: bool,
}

/// What a goal asks of the action's other requires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// Every other require holds: unique-cause MC/DC.
    UniqueCause,
    /// Only the requires before it hold. Used when the unique-cause goals can't be evaluated:
    /// a later require or the action's result is undefined once this one fails, as `m[k]`
    /// after `require k in m`.
    ShortCircuit,
}

/// `--cover actions` and the requires of every step action.
pub fn cover_requires(
    program: &Program,
    options: &Options,
) -> (Report, Option<(Coverage, Vec<RequireGoal>)>) {
    // The model's own answer, and its actions' witnesses, come from the model as written.
    let (report, coverage) = crate::cover_actions(program, options);
    let Some(actions) = coverage else { return (report, None) };
    // The goals come from a copy that checks nothing: the goal steps are stutters, which
    // must not be held to the model's step properties.
    let mut quiet = program.clone();
    let model = &mut quiet.model;
    model.invariants.clear();
    model.step_properties.clear();
    model.properties.clear();
    model.fairness.clear();
    let mut found = None;
    for form in [Form::UniqueCause, Form::ShortCircuit] {
        let (augmented, goals) = augment(&quiet, form, quiet.actions.len());
        if goals.is_empty() {
            return (report, Some((actions, Vec::new())));
        }
        let (searched, coverage) = crate::cover_actions(&augmented, options);
        match coverage {
            Some(coverage) => {
                found = Some((form, goals, coverage));
                break;
            }
            // A negated require can make the rest of its action undefined, as `m[k]` after
            // `require k in m`; the short-circuit goals don't run it.
            None if form == Form::UniqueCause => continue,
            None => return (searched, None),
        }
    }
    let (form, goals, coverage) = found.expect("the short-circuit form returns or is found");
    let (complete, depth, constrained) = (coverage.complete, coverage.depth, coverage.constrained);
    let mut reached: std::collections::HashMap<ActionId, Vec<State>> =
        coverage.witnesses.into_iter().collect();
    let requires = finish(goals, form, &mut reached, complete, depth, constrained);
    (report, Some((actions, requires)))
}

/// The goals' witnesses, from those a search of the augmented program reached.
pub(crate) fn finish(
    goals: Vec<Goal>,
    form: Form,
    reached: &mut std::collections::HashMap<ActionId, Vec<State>>,
    complete: bool,
    depth: usize,
    constrained: bool,
) -> Vec<RequireGoal> {
    goals
        .into_iter()
        .map(|goal| {
            let witness = reached.remove(&goal.goal).map(|mut trace| {
                // The goal's step is a stutter named by the goal action: the probe is the
                // action itself, with the same arguments, from the state before it.
                let last = trace.pop().expect("a witness has its step");
                let probe =
                    State { action: Some(goal.action), args: last.args, fields: last.fields };
                (trace, probe)
            });
            RequireGoal {
                action: goal.action,
                index: goal.index,
                part: goal.part,
                span: goal.span,
                witness,
                form,
                complete,
                depth,
                constrained,
            }
        })
        .collect()
}

pub(crate) struct Goal {
    action: ActionId,
    index: u32,
    part: Option<u32>,
    span: Span,
    /// The goal action, `a@k`.
    goal: ActionId,
    /// The type of the states it yields.
    state_ty: spock_ir::Ty,
}

impl Goal {
    /// The require's condition.
    pub(crate) fn span(&self) -> Span {
        self.span
    }

    /// The action the require is in.
    pub(crate) fn action(&self) -> ActionId {
        self.action
    }
}

/// The program with the negated and goal actions added, and `next` binding the goals. Only
/// actions below `base`, those of the program as written, get goals.
pub(crate) fn augment(program: &Program, form: Form, base: usize) -> (Program, Vec<Goal>) {
    let mut out = program.clone();
    let bool_ty = out.intern(Type::Bool);
    let next = program.model.next;
    let mut bound = Vec::new();
    binds(&program.actions[next.index()].body, &mut bound);
    bound.retain(|a| {
        *a != program.model.init && !program.model.hidden.contains(a) && a.index() < base
    });
    bound.sort_by_key(|a| a.index());
    bound.dedup();

    let mut goals = Vec::new();
    for &action in &bound {
        let original = &program.actions[action.index()];
        let mut counts = Vec::new();
        conjunctions(&original.body, &mut counts);
        let places: Vec<(u32, Option<u32>)> = counts
            .iter()
            .enumerate()
            .flat_map(|(i, &n)| (1..=n).map(move |j| (i as u32 + 1, (n > 1).then_some(j))))
            .collect();
        let split = split(&original.body);
        let mut spans = Vec::new();
        requires(&split, &mut spans);
        debug_assert_eq!(spans.len(), places.len());
        let mut determined = Vec::new();
        on_one_path(&split, true, &mut determined);
        debug_assert_eq!(determined.len(), places.len());
        for (k, span) in spans.into_iter().enumerate() {
            let (index, part) = places[k];
            let negated = ActionId(out.actions.len() as u32);
            let mut body = split.clone();
            negate(&mut body, k, &mut 0, bool_ty, form);
            if determined[k] {
                keep_path(&mut body, k, &mut 0);
            }
            out.actions.push(Action {
                name: format!("{}#{}", original.name, k + 1),
                params: original.params,
                locals: original.locals.clone(),
                body,
                span: original.span,
            });
            let goal = ActionId(out.actions.len() as u32);
            let params = &original.locals[..original.params as usize];
            let args: Vec<Expr> = params
                .iter()
                .enumerate()
                .map(|(i, l)| Expr {
                    kind: ExprKind::Local(spock_ir::LocalId(i as u32)),
                    ty: l.ty,
                    span: l.span,
                })
                .collect();
            let enabled =
                |a: ActionId| Expr { kind: ExprKind::Enabled(a, args.clone()), ty: bool_ty, span };
            // A require with no choice above it is reached by one path, which the arguments
            // decide. With the branches off that path stopped, the negated action is enabled
            // only where that path reaches the require and it fails, where the action stops,
            // so `enabled(a)`, which evaluates the whole action and builds its successor, is
            // left out. (Claude-written argument, unreviewed.)
            let cond = if determined[k] {
                enabled(negated)
            } else {
                Expr {
                    kind: ExprKind::Binary(
                        BinOp::And,
                        Box::new(enabled(negated)),
                        Box::new(Expr {
                            kind: ExprKind::Unary(UnOp::Not, Box::new(enabled(action))),
                            ty: bool_ty,
                            span,
                        }),
                    ),
                    ty: bool_ty,
                    span,
                }
            };
            let this = args[0].clone();
            out.actions.push(Action {
                name: format!("{}@{}", original.name, k + 1),
                params: original.params,
                locals: params.to_vec(),
                body: Step::If {
                    cond,
                    then: Box::new(Step::Yield(this)),
                    otherwise: Box::new(Step::Stop),
                },
                span: original.span,
            });
            goals.push(Goal { action, index, part, span, goal, state_ty: params[0].ty });
        }
    }
    let mut body = out.actions[next.index()].body.clone();
    bind_goals(&mut body, &goals);
    out.actions[next.index()].body = body;
    (out, goals)
}

/// The actions `step` binds.
pub(crate) fn binds(step: &Step, out: &mut Vec<ActionId>) {
    each_child(step, &mut |s| binds(s, out));
    if let Step::Bind { action, .. } = step {
        out.push(*action);
    }
}

/// The spans of the requires of `step`, in the order they're written: an `if` whose `else`
/// stops.
fn requires(step: &Step, out: &mut Vec<Span>) {
    if let Step::If { cond, otherwise, .. } = step
        && matches!(**otherwise, Step::Stop)
    {
        out.push(cond.span);
    }
    each_child(step, &mut |s| requires(s, out));
}

/// For each require of `step`, in `requires`' order, whether every evaluation of the action
/// that reaches it takes the one path there: no `any`, choice, bind or random draw above it,
/// only `let`s, `if`s and `match`es, which the same arguments decide the same way.
fn on_one_path(step: &Step, determined: bool, out: &mut Vec<bool>) {
    if let Step::If { otherwise, .. } = step
        && matches!(**otherwise, Step::Stop)
    {
        out.push(determined);
    }
    let below = determined
        && matches!(
            step,
            Step::Let { .. } | Step::If { .. } | Step::Match { .. } | Step::Yield(_) | Step::Stop
        );
    each_child(step, &mut |s| on_one_path(s, below, out));
}

/// Stops every branch of `step` that doesn't lead to its `k`th require, counting from
/// `seen`, in `requires`' order: the other arms of the `if`s and `match`es above it. Returns
/// whether `step` holds that require. Only for a require `on_one_path`.
fn keep_path(step: &mut Step, k: usize, seen: &mut usize) -> bool {
    match step {
        Step::If { then, otherwise, .. } if matches!(**otherwise, Step::Stop) => {
            let me = *seen;
            *seen += 1;
            me == k || keep_path(then, k, seen)
        }
        Step::If { then, otherwise, .. } => {
            if keep_path(then, k, seen) {
                **otherwise = Step::Stop;
                true
            } else if keep_path(otherwise, k, seen) {
                **then = Step::Stop;
                true
            } else {
                false
            }
        }
        Step::Match { arms, .. } => {
            let Some(at) = arms.iter_mut().position(|(_, arm)| keep_path(arm, k, seen)) else {
                return false;
            };
            for (i, (_, arm)) in arms.iter_mut().enumerate() {
                if i != at {
                    *arm = Step::Stop;
                }
            }
            true
        }
        _ => {
            let mut found = false;
            each_child_mut(step, &mut |s| found = keep_path(s, k, seen) || found);
            found
        }
    }
}

/// The conjuncts of `e`: `a && b && c` is `a`, `b` and `c`, in order.
fn conjuncts(e: &Expr) -> Vec<Expr> {
    match &e.kind {
        ExprKind::Binary(BinOp::And, a, b) => {
            let mut out = conjuncts(a);
            out.extend(conjuncts(b));
            out
        }
        _ => vec![e.clone()],
    }
}

/// How many conjuncts each require of `step` has, in `requires`' order.
pub(crate) fn conjunctions(step: &Step, out: &mut Vec<u32>) {
    if let Step::If { cond, otherwise, .. } = step
        && matches!(**otherwise, Step::Stop)
    {
        out.push(conjuncts(cond).len() as u32);
    }
    each_child(step, &mut |s| conjunctions(s, out));
}

/// `step` with each require of a conjunction written as one require per conjunct, nested in
/// order, which takes the same steps: `require a && b;` is `require a; require b;`.
pub(crate) fn split(step: &Step) -> Step {
    let mut out = step.clone();
    each_child_mut(&mut out, &mut |s| *s = split(s));
    if let Step::If { cond, then, otherwise } = &out
        && matches!(**otherwise, Step::Stop)
    {
        let parts = conjuncts(cond);
        if parts.len() > 1 {
            let mut inner = (**then).clone();
            for part in parts.into_iter().rev() {
                inner =
                    Step::If { cond: part, then: Box::new(inner), otherwise: Box::new(Step::Stop) };
            }
            return inner;
        }
    }
    out
}

/// Negates the `k`th require of `step`, counting from `seen`, in `requires`' order. In the
/// short-circuit form, the action is then enabled right there, yielding its `self`.
fn negate(step: &mut Step, k: usize, seen: &mut usize, bool_ty: spock_ir::Ty, form: Form) {
    if let Step::If { cond, otherwise, then } = step
        && matches!(**otherwise, Step::Stop)
    {
        if *seen == k {
            if form == Form::ShortCircuit {
                let this = Expr {
                    kind: ExprKind::Local(spock_ir::LocalId(0)),
                    ty: self_ty(then).unwrap_or(cond.ty),
                    span: cond.span,
                };
                **then = Step::Yield(this);
            }
            let inner = std::mem::replace(
                cond,
                Expr { kind: ExprKind::Bool(true), ty: bool_ty, span: cond.span },
            );
            let span = inner.span;
            *cond = Expr { kind: ExprKind::Unary(UnOp::Not, Box::new(inner)), ty: bool_ty, span };
        }
        *seen += 1;
    }
    each_child_mut(step, &mut |s| negate(s, k, seen, bool_ty, form));
}

/// The type of the states `step` yields: what a short-circuit goal yields in their place.
fn self_ty(step: &Step) -> Option<spock_ir::Ty> {
    if let Step::Yield(e) = step {
        return Some(e.ty);
    }
    let mut found = None;
    each_child(step, &mut |s| {
        if found.is_none() {
            found = self_ty(s);
        }
    });
    found
}

/// Wherever `step` binds an action with goals, it binds the goals too, with the same
/// arguments and continuation.
fn bind_goals(step: &mut Step, goals: &[Goal]) {
    each_child_mut(step, &mut |s| bind_goals(s, goals));
    let original = step.clone();
    if let Step::Bind { local, action, args, then } = &original {
        let mine: Vec<&Goal> = goals.iter().filter(|g| g.action == *action).collect();
        if mine.is_empty() {
            return;
        }
        let mut branches = vec![original.clone()];
        for goal in mine {
            // The goal's step is a stutter: it yields the state as it was, whatever `next`
            // would make of the action's successor.
            let _ = then;
            let ty = goal.state_ty;
            let span = goal.span;
            branches.push(Step::Bind {
                local: *local,
                action: goal.goal,
                args: args.clone(),
                then: Box::new(Step::Yield(Expr { kind: ExprKind::Local(*local), ty, span })),
            });
        }
        *step = Step::Any(branches);
    }
}

pub(crate) fn each_child(step: &Step, f: &mut impl FnMut(&Step)) {
    match step {
        Step::Yield(_) | Step::Stop | Step::Random { .. } => {}
        Step::Let { then, .. } | Step::OneOf { then, .. } | Step::Bind { then, .. } => f(then),
        Step::Any(steps) => steps.iter().for_each(f),
        Step::If { then, otherwise, .. } => {
            f(then);
            f(otherwise);
        }
        Step::Match { arms, .. } => arms.iter().for_each(|(_, s)| f(s)),
    }
}

pub(crate) fn each_child_mut(step: &mut Step, f: &mut impl FnMut(&mut Step)) {
    match step {
        Step::Yield(_) | Step::Stop | Step::Random { .. } => {}
        Step::Let { then, .. } | Step::OneOf { then, .. } | Step::Bind { then, .. } => f(then),
        Step::Any(steps) => steps.iter_mut().for_each(f),
        Step::If { then, otherwise, .. } => {
            f(then);
            f(otherwise);
        }
        Step::Match { arms, .. } => arms.iter_mut().for_each(|(_, s)| f(s)),
    }
}
