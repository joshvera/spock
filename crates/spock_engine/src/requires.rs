//! Coverage of an action's guards (RFD0016): for each `require` of each action `next` binds, a
//! shortest behavior to a state and arguments where that require alone keeps the action
//! disabled, which is unique-cause MC/DC with the action's own witness as the partner.
//!
//! It is a transform of the program, so the search is `--cover actions`' own. For an action
//! `a` and its `k`th require, `a#k` is `a` with that require negated and every yield made
//! `self`: whether `a` would have a successor were the require true is the question, not what
//! it would be. The goal action `a@k` takes `a`'s parameters and yields `self`, a stutter,
//! when `enabled(a#k(args))` and not `enabled(a(args))`.
//!
//! Each require has two goals, searched together: the unique-cause one (`a#k`: every other
//! require holds) and the short-circuit one (`a#k~`: only the requires before it hold, and
//! the action is enabled right there). A goal is in `Builtin::Defined`, and `a#k`'s branches
//! are each lenient, so where a later require or a value is undefined once this one fails,
//! as `m[k]` after `require k in m`, the goal is only not met there. The report takes the
//! unique-cause witness where there is one, and the short-circuit one otherwise. Wherever `next` binds `a`, it also binds each `a@k` to the same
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

use spock_ir::{Action, ActionId, BinOp, Builtin, Expr, ExprKind, Program, Span, Step, Type, UnOp};

use crate::report::{Coverage, State};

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
    /// Whether, without a witness, the goal was undefined in some state it was evaluated in:
    /// it may hold there but for a value the action would fail on.
    pub undefined: bool,
}

/// What a goal asks of the action's other requires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// Every other require holds: unique-cause MC/DC.
    UniqueCause,
    /// Only the requires before it hold. Its witness is taken where the unique-cause goal has
    /// none: a later require that fails, or is undefined, once this one fails, as `m[k]` after
    /// `require k in m`.
    ShortCircuit,
}

/// The goals' witnesses, from those a search of the augmented program reached: for each
/// require, the unique-cause witness if it has one, else the short-circuit one.
pub(crate) fn finish(
    goals: Vec<Goal>,
    reached: &mut std::collections::HashMap<ActionId, Vec<State>>,
    coverage: &Coverage,
    walked: bool,
) -> Vec<RequireGoal> {
    let (complete, depth, constrained) = (coverage.complete, coverage.depth, coverage.constrained);
    let mut out: Vec<RequireGoal> = Vec::new();
    for goal in goals {
        let witness = reached.remove(&goal.goal).map(|mut trace| {
            // The goal's step is a stutter named by the goal action: the probe is the action
            // itself, with the same arguments, from the state before it.
            let last = trace.pop().expect("a witness has its step");
            let probe = State { action: Some(goal.action), args: last.args, fields: last.fields };
            (trace, probe)
        });
        let undefined = coverage.undefined.contains(&goal.goal);
        let same =
            |g: &RequireGoal| (g.action, g.index, g.part) == (goal.action, goal.index, goal.part);
        // The unique-cause goal comes first: the short-circuit one only fills in for it,
        // and only once a complete search has shown it unreachable. A search the budget
        // stopped may not have reached it yet, and a larger budget must only add cases.
        // A walk is never complete, but it reports what it reached: there the short-circuit
        // goal fills in whenever the walk missed the unique-cause one, and its `form` says
        // which was reached (both carry the require's id).
        if let Some(have) = out.iter_mut().find(|g| same(g)) {
            if have.witness.is_none() {
                if witness.is_some() && (complete || walked) {
                    have.witness = witness;
                    have.form = goal.form;
                    have.undefined = false;
                } else {
                    have.undefined |= undefined;
                }
            }
            continue;
        }
        out.push(RequireGoal {
            action: goal.action,
            index: goal.index,
            part: goal.part,
            span: goal.span,
            undefined: undefined && witness.is_none(),
            witness,
            form: goal.form,
            complete,
            depth,
            constrained,
        });
    }
    out
}

#[derive(Clone)]
pub(crate) struct Goal {
    action: ActionId,
    index: u32,
    part: Option<u32>,
    span: Span,
    form: Form,
    /// The goal action, `a@k`.
    goal: ActionId,
    /// The type of the states it yields.
    state_ty: spock_ir::Ty,
}

/// Whether goals can be about `action`, one `next` binds: a method of the state (its first
/// parameter `self`, as the goals' stutter yields it) of the program as written (below
/// `base`), not `Init`, and not hidden. A free action, as `reset()`, has action goals only.
pub(crate) fn probeable(program: &Program, action: ActionId, base: usize) -> bool {
    let a = &program.actions[action.index()];
    action != program.model.init
        && !program.model.hidden.contains(&action)
        && action.index() < base
        && a.params > 0
        && a.locals.first().is_some_and(|l| {
            l.name == "self" && *program.ty(l.ty) == spock_ir::Type::Def(program.state)
        })
}

/// The actions with guard goals: those `next` binds and those they tail-call, transitively,
/// that are [`probeable`].
pub(crate) fn guarded(program: &Program, base: usize) -> Vec<ActionId> {
    let next = program.model.next;
    let skip = |a: &ActionId| {
        *a == program.model.init || program.model.hidden.contains(a) || a.index() >= base
    };
    // Every action `next` reaches through binds, not only those it binds itself: a trace
    // names a step by the innermost action it tail-calls, so a PlusCal label that a
    // `process` action calls is an input, and its requires are guards.
    let mut bound = Vec::new();
    binds(&program.actions[next.index()].body, &mut bound);
    let mut i = 0;
    while i < bound.len() {
        let a = bound[i];
        i += 1;
        if skip(&a) {
            continue;
        }
        let mut inner = Vec::new();
        tail_calls(&program.actions[a.index()].body, &mut inner);
        for b in inner {
            if !bound.contains(&b) {
                bound.push(b);
            }
        }
    }
    bound.retain(|a| probeable(program, *a, base));
    bound.sort_by_key(|a| a.index());
    bound.dedup();
    bound
}

/// The program with the negated and goal actions added, and `next` binding the goals. Only
/// actions below `base`, those of the program as written, get goals.
pub(crate) fn augment(program: &Program, base: usize) -> (Program, Vec<Goal>) {
    let mut out = program.clone();
    let bool_ty = out.intern(Type::Bool);
    let next = program.model.next;
    let bound = guarded(program, base);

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
        let self_ty = original.locals[0].ty;
        for (k, span) in spans.into_iter().enumerate() {
            let (index, part) = places[k];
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
            // Whether the action can take another path with the same arguments: then the
            // require failing on this path doesn't disable the action, and the goal asks so.
            // Without a choice above it, the path to the require is the one the action takes,
            // so the action is disabled wherever the negated one is enabled.
            let branches = branches_above(&split, k);
            for form in [Form::UniqueCause, Form::ShortCircuit] {
                let tag = if form == Form::UniqueCause { "" } else { "~" };
                let negated = ActionId(out.actions.len() as u32);
                let mut body = split.clone();
                negate(&mut body, k, &mut 0, bool_ty, form);
                // Only paths through the require count: another branch of the action, which
                // doesn't read it, must not enable the goal.
                only_through(&mut body, k, &mut 0, false);
                yield_self(&mut body, self_ty, span);
                out.actions.push(Action {
                    name: format!("{}#{}{tag}", original.name, k + 1),
                    params: original.params,
                    locals: original.locals.clone(),
                    body,
                    span: original.span,
                });
                let goal = ActionId(out.actions.len() as u32);
                let expr = |kind| Expr { kind, ty: bool_ty, span };
                let enabled = |a: ActionId| expr(ExprKind::Enabled(a, args.clone()));
                let defined = |e: Expr| expr(ExprKind::Builtin(Builtin::Defined, vec![e]));
                // The negated action's own `Defined` makes its branches lenient; the action as
                // written is evaluated as the search evaluates it.
                let mut cond = defined(enabled(negated));
                if branches {
                    let disabled = expr(ExprKind::Unary(UnOp::Not, Box::new(enabled(action))));
                    cond = defined(expr(ExprKind::Binary(
                        BinOp::And,
                        Box::new(cond),
                        Box::new(disabled),
                    )));
                }
                let this = args[0].clone();
                out.actions.push(Action {
                    name: format!("{}@{}{tag}", original.name, k + 1),
                    params: original.params,
                    locals: params.to_vec(),
                    body: Step::If {
                        cond,
                        then: Box::new(Step::Yield(this)),
                        otherwise: Box::new(Step::Stop),
                    },
                    span: original.span,
                });
                goals.push(Goal { action, index, part, span, form, goal, state_ty: params[0].ty });
            }
        }
    }
    let mut body = out.actions[next.index()].body.clone();
    bind_goals(&mut body, &goals);
    let mut wraps = Wraps { program, base, made: std::collections::HashMap::new() };
    bind_called_goals(&mut body, &goals, &mut wraps, &mut out);
    out.actions[next.index()].body = body;
    (out, goals)
}

/// The wrappers that reach a callee's goal action through the actions that call it.
struct Wraps<'a> {
    program: &'a Program,
    base: usize,
    /// `(caller, goal action)` to the wrapper already made.
    made: std::collections::HashMap<(ActionId, ActionId), ActionId>,
}

impl Wraps<'_> {
    /// Whether `from`'s body binds `to`, directly or through actions it binds.
    fn reaches(&self, from: ActionId, to: ActionId) -> bool {
        let mut seen = vec![from];
        let mut i = 0;
        while i < seen.len() {
            let a = seen[i];
            i += 1;
            if a.index() >= self.base {
                continue;
            }
            let mut inner = Vec::new();
            tail_calls(&self.program.actions[a.index()].body, &mut inner);
            for b in inner {
                if b == to {
                    return true;
                }
                if !seen.contains(&b) {
                    seen.push(b);
                }
            }
        }
        false
    }

    /// `caller` with each path to `goal.action` ending in `goal.goal` instead, and every
    /// other path stopped: a stutter, enabled where the caller's path reaches a state and
    /// arguments where the callee's goal holds. The caller is copied as written, so the goal
    /// conditions that read `enabled` of it see the model's own action.
    fn wrap(&mut self, caller: ActionId, goal: &Goal, out: &mut Program) -> ActionId {
        if let Some(&made) = self.made.get(&(caller, goal.goal)) {
            return made;
        }
        let original = &self.program.actions[caller.index()];
        let id = ActionId(out.actions.len() as u32);
        self.made.insert((caller, goal.goal), id);
        out.actions.push(Action {
            name: format!("{}>{}", original.name, out.actions[goal.goal.index()].name),
            params: original.params,
            locals: original.locals.clone(),
            body: Step::Stop,
            span: original.span,
        });
        let mut body = original.body.clone();
        self.retarget(&mut body, goal, out);
        out.actions[id.index()].body = body;
        id
    }

    fn retarget(&mut self, step: &mut Step, goal: &Goal, out: &mut Program) {
        match step {
            Step::Yield(_) | Step::Random { .. } => *step = Step::Stop,
            Step::Bind { local, action, then, args } => {
                let target = if !on_self(args) {
                    // A call on a state the caller made is the caller's step, not one the
                    // callee names: its goal there would yield that state, not a stutter.
                    None
                } else if *action == goal.action {
                    Some(goal.goal)
                } else if self.reaches(*action, goal.action) {
                    Some(self.wrap(*action, goal, out))
                } else {
                    None
                };
                match target {
                    Some(t) => {
                        *action = t;
                        let span = goal.span;
                        **then = Step::Yield(Expr {
                            kind: ExprKind::Local(*local),
                            ty: goal.state_ty,
                            span,
                        });
                    }
                    None => *step = Step::Stop,
                }
            }
            _ => each_child_mut(step, &mut |s| self.retarget(s, goal, out)),
        }
    }
}

/// Wherever `step` binds an action that reaches, through binds of its own, an action with
/// goals, it also binds a wrapper of the action it binds whose only paths end in the goal
/// (see [`Wraps::wrap`]), with the same arguments.
fn bind_called_goals(step: &mut Step, goals: &[Goal], wraps: &mut Wraps, out: &mut Program) {
    each_child_mut(step, &mut |s| bind_called_goals(s, goals, wraps, out));
    let original = step.clone();
    if let Step::Bind { local, action, args, .. } = &original {
        if action.index() >= wraps.base {
            return;
        }
        let mine: Vec<&Goal> = goals
            .iter()
            .filter(|g| g.action != *action && wraps.reaches(*action, g.action))
            .collect();
        if mine.is_empty() {
            return;
        }
        let mut branches = vec![original.clone()];
        for goal in mine {
            let wrapper = wraps.wrap(*action, goal, out);
            branches.push(Step::Bind {
                local: *local,
                action: wrapper,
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

/// The actions `step` calls on its own `self`, the calls that name a step (as TLC names it
/// by the innermost disjunct): a call on a state the action made is part of its own step.
fn tail_calls(step: &Step, out: &mut Vec<ActionId>) {
    each_child(step, &mut |s| tail_calls(s, out));
    if let Step::Bind { action, args, .. } = step
        && on_self(args)
    {
        out.push(*action);
    }
}

/// Whether a bind's first argument, the callee's `self`, is the caller's own `self`.
fn on_self(args: &[Expr]) -> bool {
    matches!(args.first(), Some(Expr { kind: ExprKind::Local(spock_ir::LocalId(0)), .. }))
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

/// Every yield of `step` made `self`, of type `ty`: a negated action asks only whether there
/// would be a successor, and building it could be undefined where the require fails.
pub(crate) fn yield_self(step: &mut Step, ty: spock_ir::Ty, span: Span) {
    if let Step::Yield(e) = step {
        *e = Expr { kind: ExprKind::Local(spock_ir::LocalId(0)), ty, span };
        return;
    }
    each_child_mut(step, &mut |s| yield_self(s, ty, span));
}

/// Whether a choice (`any`, a choice over a domain, a bound action, a random choice) is
/// above the `k`th require of `step`, in `requires`' order: then the action may take another
/// path with the same arguments where that require fails.
fn branches_above(step: &Step, k: usize) -> bool {
    fn walk(step: &Step, k: usize, seen: &mut usize, above: bool) -> Option<bool> {
        if let Step::If { otherwise, .. } = step
            && matches!(**otherwise, Step::Stop)
        {
            if *seen == k {
                return Some(above);
            }
            *seen += 1;
        }
        let choice = matches!(
            step,
            Step::Any(_) | Step::OneOf { .. } | Step::Bind { .. } | Step::Random { .. }
        );
        let mut found = None;
        each_child(step, &mut |s| {
            if found.is_none() {
                found = walk(s, k, seen, above || choice);
            }
        });
        found
    }
    walk(step, k, &mut 0, false).unwrap_or(true)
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

/// `step` with every yield that is not under its `k`th require, counting from `seen`, made a
/// stop.
fn only_through(step: &mut Step, k: usize, seen: &mut usize, inside: bool) {
    let mut inside = inside;
    if let Step::If { otherwise, .. } = step
        && matches!(**otherwise, Step::Stop)
    {
        inside |= *seen == k;
        *seen += 1;
    }
    if let Step::Yield(_) = step
        && !inside
    {
        *step = Step::Stop;
        return;
    }
    each_child_mut(step, &mut |s| only_through(s, k, seen, inside));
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
