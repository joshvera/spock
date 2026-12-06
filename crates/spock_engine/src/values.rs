//! Coverage of the values an action computes (RFD0016): for each `let` an action of `next`
//! binds, and each value it can take, a shortest behavior to a reachable state and arguments
//! where the action is enabled with the `let` at that value.
//!
//! A shortest witness of an action takes the cheapest route to it, so a value the action
//! computes from the state is often the same in every witness: Multi-Paxos's
//! `handle_commit_notice` computes `let s = n.commit_up_to + 1`, which is 1 on the shortest
//! route, and a follower that refuses the commit notice of any later slot passes every action,
//! guard and write goal. One goal per value of `s` puts it at slot 2 (#39 asks the same for a
//! projection the user names).
//!
//! The values come from the `let`'s type: `Bool`, an atom type, a variant whose constructors
//! have no payload, a range, and an `Int` whose bounds follow from ranges, constants and
//! integers by `+`, `-` and `*` (`n.commit_up_to + 1` is `1..=NUM_COMMANDS + 1`). A `let` of
//! any other type, or with more than [`MAX_VALUES`] values, has no goals.
//!
//! Like `--cover guards`, it is a transform of the program. For action `a`, `let` `x` and
//! value `v`, the goal action `a$x=v` takes `a`'s parameters and runs `a`'s body; after the
//! `let`, it goes on only where `x == v`, and where `a` would yield a state, it yields `self`,
//! a stutter. A branch that never binds the `let` yields nothing. The model's states and
//! answers don't change. A value no reachable state gives is reported unreachable: the type
//! allows it, the model never computes it.

use std::collections::HashMap;

use spock_ir::{
    Action, ActionId, BinOp, Expr, ExprKind, LocalId, Program, Span, Step, Type, TypeDefKind,
};

use crate::report::{Coverage, Options, Report, State};
use crate::requires::{binds, each_child_mut};

/// The most values of one `let` that get goals; a `let` with more gets none.
pub const MAX_VALUES: i64 = 16;

/// A value of a `let` of an action of `next`, and the behavior to a state where the action
/// computes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueGoal {
    pub action: ActionId,
    /// The `let`'s name, as written.
    pub name: String,
    /// The `let`'s place among the action's, from 1, in the order they're written.
    pub index: u32,
    pub span: Span,
    pub value: spock_ir::Value,
    /// The behavior to the state, and the action and arguments taken there.
    pub witness: Option<(Vec<State>, State)>,
    pub complete: bool,
    pub constrained: bool,
    pub depth: usize,
}

pub(crate) struct Goal {
    action: ActionId,
    name: String,
    index: u32,
    span: Span,
    value: spock_ir::Value,
    goal: ActionId,
    state_ty: spock_ir::Ty,
}

/// `--cover actions`, and a goal for each value of each `let` of each action of `next`.
pub fn cover_values(
    program: &Program,
    options: &Options,
) -> (Report, Option<(Coverage, Vec<ValueGoal>)>) {
    let (report, coverage) = crate::cover_actions(program, options);
    let Some(actions) = coverage else { return (report, None) };
    let consts = match crate::seed(program, options) {
        crate::Seed::Ready { consts, .. } => consts,
        // No initial state: no behavior, so no value goals.
        crate::Seed::Done(_) => return (report, Some((actions, Vec::new()))),
    };
    let mut quiet = program.clone();
    let model = &mut quiet.model;
    model.invariants.clear();
    model.step_properties.clear();
    model.properties.clear();
    model.fairness.clear();
    let (augmented, goals) = augment(&quiet, &consts, program.actions.len());
    let (searched, coverage) = crate::cover_actions(&augmented, options);
    let Some(mut coverage) = coverage else { return (searched, None) };
    let mut reached: HashMap<ActionId, Vec<State>> =
        std::mem::take(&mut coverage.witnesses).into_iter().collect();
    let values = finish(goals, &mut reached, &coverage);
    (report, Some((actions, values)))
}

/// The goals' witnesses, from those a search of the augmented program reached.
pub(crate) fn finish(
    goals: Vec<Goal>,
    reached: &mut HashMap<ActionId, Vec<State>>,
    coverage: &Coverage,
) -> Vec<ValueGoal> {
    goals
        .into_iter()
        .map(|goal| {
            let witness = reached.remove(&goal.goal).map(|mut trace| {
                let last = trace.pop().expect("a witness has its step");
                let input =
                    State { action: Some(goal.action), args: last.args, fields: last.fields };
                (trace, input)
            });
            ValueGoal {
                action: goal.action,
                name: goal.name,
                index: goal.index,
                span: goal.span,
                value: goal.value,
                witness,
                complete: coverage.complete,
                constrained: coverage.constrained,
                depth: coverage.depth,
            }
        })
        .collect()
}

/// The program with a goal action for each value of each `let`, and `next` binding them.
/// Only actions below `base` are given goals: those of the program as written.
pub(crate) fn augment(
    program: &Program,
    consts: &[spock_ir::Value],
    base: usize,
) -> (Program, Vec<Goal>) {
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
        let mut lets = Vec::new();
        collect_lets(&original.body, &mut lets);
        for (k, (local, value_expr, span)) in lets.into_iter().enumerate() {
            let ty = original.locals[local.index()].ty;
            let Some(values) = values_of(program, consts, ty, &value_expr) else { continue };
            for (value, literal) in values {
                let mut body = original.body.clone();
                if !restrict(&mut body, local, &literal, bool_ty) {
                    continue;
                }
                stutter(&mut body);
                let goal = ActionId(out.actions.len() as u32);
                let shown = value.show(program);
                out.actions.push(Action {
                    name: format!(
                        "{}${}={shown}",
                        original.name,
                        original.locals[local.index()].name
                    ),
                    params: original.params,
                    locals: original.locals.clone(),
                    body,
                    span: original.span,
                });
                goals.push(Goal {
                    action,
                    name: original.locals[local.index()].name.clone(),
                    index: k as u32 + 1,
                    span,
                    value,
                    goal,
                    state_ty: original.locals[0].ty,
                });
            }
        }
    }
    let mut body = out.actions[next.index()].body.clone();
    bind_goals(&mut body, &goals);
    out.actions[next.index()].body = body;
    (out, goals)
}

/// The `let`s of `step`, in the order they're written.
fn collect_lets(step: &Step, out: &mut Vec<(LocalId, Expr, Span)>) {
    if let Step::Let { local, value, .. } = step {
        out.push((*local, value.clone(), value.span));
    }
    crate::requires::each_child(step, &mut |s| collect_lets(s, out));
}

/// Makes `step` go on after the `let` of `local` only where it equals `literal`, and stop on
/// every branch that never binds it. Whether the `let` was found.
fn restrict(step: &mut Step, local: LocalId, literal: &Expr, bool_ty: spock_ir::Ty) -> bool {
    match step {
        Step::Let { local: l, value, then } if *l == local => {
            let span = value.span;
            let cond = Expr {
                kind: ExprKind::Binary(
                    BinOp::Eq,
                    Box::new(Expr { kind: ExprKind::Local(local), ty: literal.ty, span }),
                    Box::new(literal.clone()),
                ),
                ty: bool_ty,
                span,
            };
            let rest = std::mem::replace(&mut **then, Step::Stop);
            **then = Step::If { cond, then: Box::new(rest), otherwise: Box::new(Step::Stop) };
            true
        }
        Step::Yield(_) => {
            *step = Step::Stop;
            false
        }
        _ => {
            let mut found = false;
            each_child_mut(step, &mut |s| found |= restrict(s, local, literal, bool_ty));
            found
        }
    }
}

/// Makes every state `step` yields `self`: the goal's step is a stutter.
fn stutter(step: &mut Step) {
    if let Step::Yield(e) = step {
        *e = Expr { kind: ExprKind::Local(LocalId(0)), ty: e.ty, span: e.span };
        return;
    }
    each_child_mut(step, &mut stutter);
}

/// Each value of a `let` of type `ty` computing `e`, and its literal, or `None` when the type
/// has no small finite set of values.
fn values_of(
    program: &Program,
    consts: &[spock_ir::Value],
    ty: spock_ir::Ty,
    e: &Expr,
) -> Option<Vec<(spock_ir::Value, Expr)>> {
    let span = e.span;
    let lit = |kind: ExprKind| Expr { kind, ty, span };
    match program.ty(ty) {
        Type::Bool => Some(
            [false, true]
                .into_iter()
                .map(|b| (spock_ir::Value::Bool(b), lit(ExprKind::Bool(b))))
                .collect(),
        ),
        Type::Def(id) => match &program.types[id.index()].kind {
            TypeDefKind::Atoms(atoms) => Some(
                (0..atoms.len() as u32)
                    .map(|i| (spock_ir::Value::Atom(*id, i), lit(ExprKind::Atom(*id, i))))
                    .collect(),
            ),
            TypeDefKind::Variant(ctors) if ctors.iter().all(|c| c.fields.is_empty()) => Some(
                (0..ctors.len() as u32)
                    .map(|i| {
                        (spock_ir::Value::Ctor(*id, i, vec![]), lit(ExprKind::Ctor(*id, i, vec![])))
                    })
                    .collect(),
            ),
            _ => None,
        },
        Type::Range { .. } | Type::Int => {
            let (lo, hi) = bounds(program, consts, e)?;
            if hi < lo || hi - lo >= MAX_VALUES {
                return None;
            }
            Some((lo..=hi).map(|i| (spock_ir::Value::Int(i), lit(ExprKind::Int(i)))).collect())
        }
        _ => None,
    }
}

/// The least and greatest value `e` can take, from its type when it's a range, and otherwise
/// from integers, constants, `+`, `-` and `*`.
fn bounds(program: &Program, consts: &[spock_ir::Value], e: &Expr) -> Option<(i64, i64)> {
    let int = |c: spock_ir::ConstId| match consts.get(c.index()) {
        Some(spock_ir::Value::Int(i)) => Some(*i),
        _ => None,
    };
    if let Type::Range { lo, hi } = program.ty(e.ty) {
        return Some((int(*lo)?, int(*hi)?));
    }
    match &e.kind {
        ExprKind::Int(i) => Some((*i, *i)),
        ExprKind::Const(c) => int(*c).map(|i| (i, i)),
        ExprKind::Binary(op @ (BinOp::Add | BinOp::Sub | BinOp::Mul), a, b) => {
            let (al, ah) = bounds(program, consts, a)?;
            let (bl, bh) = bounds(program, consts, b)?;
            match op {
                BinOp::Add => Some((al.checked_add(bl)?, ah.checked_add(bh)?)),
                BinOp::Sub => Some((al.checked_sub(bh)?, ah.checked_sub(bl)?)),
                _ => {
                    let products = [
                        al.checked_mul(bl)?,
                        al.checked_mul(bh)?,
                        ah.checked_mul(bl)?,
                        ah.checked_mul(bh)?,
                    ];
                    Some((*products.iter().min()?, *products.iter().max()?))
                }
            }
        }
        _ => None,
    }
}

/// Wherever `step` binds an action with goals, it binds the goals too, with the same
/// arguments, each yielding the state as it was.
fn bind_goals(step: &mut Step, goals: &[Goal]) {
    each_child_mut(step, &mut |s| bind_goals(s, goals));
    let original = step.clone();
    if let Step::Bind { local, action, args, .. } = &original {
        let mine: Vec<&Goal> = goals.iter().filter(|g| g.action == *action).collect();
        if mine.is_empty() {
            return;
        }
        let mut branches = vec![original.clone()];
        for goal in mine {
            branches.push(Step::Bind {
                local: *local,
                action: goal.goal,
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
