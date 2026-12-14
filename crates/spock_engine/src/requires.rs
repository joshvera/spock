//! Coverage of an action's guards (RFD0016): for each `require` of each action `next` binds, a
//! shortest behavior to a state and arguments where that require alone keeps the action
//! disabled, which is unique-cause MC/DC with the action's own witness as the partner.
//!
//! It is a transform of the program, so it is searched by [`crate::cover_actions`]. For an action
//! `a` and its `k`th require, `a#k` is `a` with that require negated, and the goal action
//! `a@k` takes `a`'s parameters and yields `self`, a stutter, when `enabled(a#k(args))` and
//! not `enabled(a(args))`. Wherever `next` binds `a`, it also binds each `a@k` to the same
//! arguments, so the goals range over the domains `next` calls `a` on. A goal step is a
//! stutter, so the states and the model's answers don't change; [`crate::cover_actions`] on the
//! transformed program finds the first step of each goal action, whose arguments are the
//! input the require refuses.
//!
//! A require that is a conjunction, `require a && b;`, is one condition per conjunct, as if
//! written `require a; require b;`: each conjunct gets its own goal, the others holding.
//!
//! A require inside `any` is negated for every choice: `a#k` is enabled when some choice has
//! that require false and the rest true, and `a` is then disabled for every choice.

use std::collections::{HashMap, HashSet};

use spock_ir::{Action, ActionId, BinOp, Expr, ExprKind, LocalId, Program, Span, Step, Type, UnOp};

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

/// Action coverage and the requires of every step action.
pub(crate) fn cover_requires(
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
    pub(crate) action: ActionId,
    pub(crate) index: u32,
    pub(crate) part: Option<u32>,
    pub(crate) span: Span,
    /// The goal action, `a@k`.
    pub(crate) goal: ActionId,
    /// The type of the states it yields.
    state_ty: spock_ir::Ty,
}

/// The program with the negated and goal actions added, and `next` binding the goals. Only
/// actions below `base`, those of the program as written, get goals.
pub(crate) fn augment(program: &Program, form: Form, base: usize) -> (Program, Vec<Goal>) {
    augment_with(program, form, base, false)
}

/// [`augment`], with goals for the model's `hidden` actions too when `hidden` is set: a trace
/// check can say a hidden action's guard held, though no test can drive its input.
pub(crate) fn augment_with(
    program: &Program,
    form: Form,
    base: usize,
    hidden: bool,
) -> (Program, Vec<Goal>) {
    let mut out = program.clone();
    let bool_ty = out.intern(Type::Bool);
    let names = crate::trace::step_actions(program);
    let mut bound = Vec::new();
    reachable_binds(program, &mut bound);
    bound.retain(|a| {
        *a != program.model.init
            && (hidden || !program.model.hidden.contains(a))
            && a.index() < base
            && names.contains(&program.actions[a.index()].name)
            && program.actions[a.index()].params > 0
            && program.actions[a.index()]
                .locals
                .first()
                .is_some_and(|l| l.name == "self" && *program.ty(l.ty) == Type::Def(program.state))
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
        for (k, span) in spans.into_iter().enumerate() {
            let (index, part) = places[k];
            let negated = ActionId(out.actions.len() as u32);
            let mut body = split.clone();
            negate(&mut body, k, &mut 0, bool_ty, form);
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
            let cond = Expr {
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
    let targets: Vec<ProbeTarget> = goals
        .iter()
        .map(|g| ProbeTarget { action: g.action, goal: g.goal, state_ty: g.state_ty, span: g.span })
        .collect();
    bind_goal_probes(&mut out, &targets);
    (out, goals)
}

/// A stuttering probe action `goal` to bind wherever `next` reaches `action` directly or through
/// a chain of tail calls on `self`.
#[derive(Clone, Copy)]
pub(crate) struct ProbeTarget {
    pub(crate) action: ActionId,
    pub(crate) goal: ActionId,
    pub(crate) state_ty: spock_ir::Ty,
    pub(crate) span: Span,
}

fn is_self_action(program: &Program, action: ActionId) -> bool {
    let a = &program.actions[action.index()];
    a.params > 0
        && a.locals
            .first()
            .is_some_and(|l| l.name == "self" && *program.ty(l.ty) == Type::Def(program.state))
}

fn is_tail_on_self(
    program: &Program,
    local: LocalId,
    action: ActionId,
    args: &[Expr],
    then: &Step,
    self_locals: &[LocalId],
) -> bool {
    let tail = matches!(then, Step::Yield(Expr { kind: ExprKind::Local(l), .. }) if *l == local);
    tail && is_self_action(program, action)
        && args
            .first()
            .is_some_and(|e| matches!(e.kind, ExprKind::Local(l) if self_locals.contains(&l)))
}

/// Actions `next` binds directly or reaches through tail calls on `self`.
/// Calls on a newly constructed state (e.g. `let s = Self { .. }; s.mv(d)`) are not followed.
pub(crate) fn reachable_binds(program: &Program, out: &mut Vec<ActionId>) {
    fn walk(
        program: &Program,
        step: &Step,
        top_level: bool,
        self_locals: &[LocalId],
        visited: &mut HashSet<ActionId>,
        out: &mut Vec<ActionId>,
    ) {
        let mut todo = vec![(step, self_locals.to_vec())];
        while let Some((step, mut self_locals)) = todo.pop() {
            match step {
                Step::Yield(_) | Step::Stop | Step::Random { .. } => {}
                Step::Let { local, value, then } => {
                    if matches!(value.kind, ExprKind::Local(l) if self_locals.contains(&l)) {
                        self_locals.push(*local);
                    } else {
                        self_locals.retain(|l| l != local);
                    }
                    todo.push((then, self_locals));
                }
                Step::OneOf { local, then, .. } => {
                    self_locals.retain(|l| l != local);
                    todo.push((then, self_locals));
                }
                Step::Any(steps) => {
                    todo.extend(steps.iter().map(|s| (s, self_locals.clone())));
                }
                Step::If { then, otherwise, .. } => {
                    todo.push((otherwise, self_locals.clone()));
                    todo.push((then, self_locals));
                }
                Step::Match { arms, .. } => {
                    todo.extend(arms.iter().map(|(_, s)| (s, self_locals.clone())));
                }
                Step::Bind { local, action, args, then } => {
                    let tail_self =
                        is_tail_on_self(program, *local, *action, args, then, &self_locals);
                    if top_level || tail_self {
                        out.push(*action);
                    }
                    if tail_self {
                        if visited.insert(*action) {
                            walk(
                                program,
                                &program.actions[action.index()].body,
                                false,
                                &[LocalId(0)],
                                visited,
                                out,
                            );
                        }
                    } else {
                        self_locals.retain(|l| l != local);
                        todo.push((then, self_locals));
                    }
                }
            }
        }
    }

    let next = program.model.next;
    let init_self = if is_self_action(program, next) { vec![LocalId(0)] } else { Vec::new() };
    let mut visited = HashSet::new();
    visited.insert(next);
    walk(program, &program.actions[next.index()].body, true, &init_self, &mut visited, out);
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

/// Binds stuttering goal probes into `out.model.next`, both for direct binds and for actions
/// reached through chains of tail calls on `self` (synthesizing probe-only copies of callers so
/// caller guards hold and non-target paths stop).
pub(crate) fn bind_goal_probes(out: &mut Program, targets: &[ProbeTarget]) {
    if targets.is_empty() {
        return;
    }

    struct Binder<'a> {
        out: &'a mut Program,
        /// Cache of `(caller, goal_action) -> Some(wrapper_action)` or `None` if unreachable.
        wrappers: HashMap<(ActionId, ActionId), Option<ActionId>>,
        visiting: HashSet<(ActionId, ActionId)>,
    }

    impl Binder<'_> {
        fn wrap_caller(&mut self, caller: ActionId, target: ProbeTarget) -> Option<ActionId> {
            if caller == target.action {
                return Some(target.goal);
            }
            let key = (caller, target.goal);
            if let Some(&cached) = self.wrappers.get(&key) {
                return cached;
            }
            if !self.visiting.insert(key) {
                return None;
            }
            let body = self.out.actions[caller.index()].body.clone();
            let init_self =
                if is_self_action(self.out, caller) { vec![LocalId(0)] } else { Vec::new() };
            let rewritten = self.rewrite_callee(&body, &init_self, target);
            self.visiting.remove(&key);
            let wrapped = if matches!(rewritten, Step::Stop) {
                None
            } else {
                let id = ActionId(self.out.actions.len() as u32);
                let orig = &self.out.actions[caller.index()];
                let goal_name = self.out.actions[target.goal.index()].name.clone();
                let wrapper = Action {
                    name: format!("{}~{goal_name}", orig.name),
                    params: orig.params,
                    locals: orig.locals.clone(),
                    body: rewritten,
                    span: orig.span,
                };
                self.out.actions.push(wrapper);
                Some(id)
            };
            self.wrappers.insert(key, wrapped);
            wrapped
        }

        fn rewrite_callee(
            &mut self,
            step: &Step,
            self_locals: &[LocalId],
            target: ProbeTarget,
        ) -> Step {
            match step {
                Step::Yield(_) | Step::Stop | Step::Random { .. } => Step::Stop,
                Step::Let { local, value, then } => {
                    let mut next_self = self_locals.to_vec();
                    if matches!(value.kind, ExprKind::Local(l) if self_locals.contains(&l)) {
                        next_self.push(*local);
                    } else {
                        next_self.retain(|l| l != local);
                    }
                    let then = self.rewrite_callee(then, &next_self, target);
                    if matches!(then, Step::Stop) {
                        Step::Stop
                    } else {
                        Step::Let { local: *local, value: value.clone(), then: Box::new(then) }
                    }
                }
                Step::OneOf { local, domain, then } => {
                    let mut next_self = self_locals.to_vec();
                    next_self.retain(|l| l != local);
                    let then = self.rewrite_callee(then, &next_self, target);
                    if matches!(then, Step::Stop) {
                        Step::Stop
                    } else {
                        Step::OneOf { local: *local, domain: domain.clone(), then: Box::new(then) }
                    }
                }
                Step::Any(steps) => {
                    let mut kept = Vec::new();
                    for s in steps {
                        let r = self.rewrite_callee(s, self_locals, target);
                        if !matches!(r, Step::Stop) {
                            kept.push(r);
                        }
                    }
                    match kept.len() {
                        0 => Step::Stop,
                        1 => kept.pop().expect("one branch"),
                        _ => Step::Any(kept),
                    }
                }
                Step::If { cond, then, otherwise } => {
                    let then = self.rewrite_callee(then, self_locals, target);
                    let otherwise = self.rewrite_callee(otherwise, self_locals, target);
                    if matches!(then, Step::Stop) && matches!(otherwise, Step::Stop) {
                        Step::Stop
                    } else {
                        Step::If {
                            cond: cond.clone(),
                            then: Box::new(then),
                            otherwise: Box::new(otherwise),
                        }
                    }
                }
                Step::Match { scrutinee, arms } => {
                    let rewritten: Vec<_> = arms
                        .iter()
                        .map(|(pat, body)| {
                            (pat.clone(), self.rewrite_callee(body, self_locals, target))
                        })
                        .collect();
                    if rewritten.iter().all(|(_, b)| matches!(b, Step::Stop)) {
                        Step::Stop
                    } else {
                        Step::Match { scrutinee: scrutinee.clone(), arms: rewritten }
                    }
                }
                Step::Bind { local, action, args, then } => {
                    if is_tail_on_self(self.out, *local, *action, args, then, self_locals) {
                        if let Some(wrapped) = self.wrap_caller(*action, target) {
                            Step::Bind {
                                local: *local,
                                action: wrapped,
                                args: args.clone(),
                                then: Box::new(Step::Yield(Expr {
                                    kind: ExprKind::Local(*local),
                                    ty: target.state_ty,
                                    span: target.span,
                                })),
                            }
                        } else {
                            Step::Stop
                        }
                    } else if matches!(
                        then.as_ref(),
                        Step::Yield(Expr { kind: ExprKind::Local(l), .. }) if *l == *local
                    ) {
                        // Tail call on a non-self state: not delegated, stop.
                        Step::Stop
                    } else {
                        // Non-tail helper bind before a downstream tail call on self.
                        let mut next_self = self_locals.to_vec();
                        next_self.retain(|l| l != local);
                        let then = self.rewrite_callee(then, &next_self, target);
                        if matches!(then, Step::Stop) {
                            Step::Stop
                        } else {
                            Step::Bind {
                                local: *local,
                                action: *action,
                                args: args.clone(),
                                then: Box::new(then),
                            }
                        }
                    }
                }
            }
        }

        fn rewrite_next(
            &mut self,
            step: &mut Step,
            self_locals: &[LocalId],
            targets: &[ProbeTarget],
        ) {
            match step {
                Step::Yield(_) | Step::Stop | Step::Random { .. } => {}
                Step::Let { local, value, then } => {
                    let mut next_self = self_locals.to_vec();
                    if matches!(value.kind, ExprKind::Local(l) if self_locals.contains(&l)) {
                        next_self.push(*local);
                    } else {
                        next_self.retain(|l| l != local);
                    }
                    self.rewrite_next(then, &next_self, targets);
                }
                Step::OneOf { local, then, .. } => {
                    let mut next_self = self_locals.to_vec();
                    next_self.retain(|l| l != local);
                    self.rewrite_next(then, &next_self, targets);
                }
                Step::Any(steps) => {
                    for s in steps {
                        self.rewrite_next(s, self_locals, targets);
                    }
                }
                Step::If { then, otherwise, .. } => {
                    self.rewrite_next(then, self_locals, targets);
                    self.rewrite_next(otherwise, self_locals, targets);
                }
                Step::Match { arms, .. } => {
                    for (_, s) in arms {
                        self.rewrite_next(s, self_locals, targets);
                    }
                }
                Step::Bind { local, action, args, then } => {
                    let tail_self =
                        is_tail_on_self(self.out, *local, *action, args, then, self_locals);
                    if !tail_self {
                        let mut next_self = self_locals.to_vec();
                        next_self.retain(|l| l != local);
                        self.rewrite_next(then, &next_self, targets);
                    }
                    let mut extras = Vec::new();
                    for &target in targets {
                        let probe_action = if target.action == *action {
                            Some(target.goal)
                        } else if tail_self {
                            self.wrap_caller(*action, target)
                        } else {
                            None
                        };
                        if let Some(probe_action) = probe_action {
                            extras.push(Step::Bind {
                                local: *local,
                                action: probe_action,
                                args: args.clone(),
                                then: Box::new(Step::Yield(Expr {
                                    kind: ExprKind::Local(*local),
                                    ty: target.state_ty,
                                    span: target.span,
                                })),
                            });
                        }
                    }
                    if !extras.is_empty() {
                        let mut branches = Vec::with_capacity(1 + extras.len());
                        branches.push(step.clone());
                        branches.extend(extras);
                        *step = Step::Any(branches);
                    }
                }
            }
        }
    }

    let next = out.model.next;
    let init_self = if is_self_action(out, next) { vec![LocalId(0)] } else { Vec::new() };
    let mut body = out.actions[next.index()].body.clone();
    let mut binder = Binder { out, wrappers: HashMap::new(), visiting: HashSet::new() };
    binder.rewrite_next(&mut body, &init_self, targets);
    out.actions[next.index()].body = body;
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
