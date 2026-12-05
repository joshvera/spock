//! Condition coverage of a `require` with `||` (RFD0016): a require that is one decision of
//! several conditions gets N+1 rows of condition values, as Robin's Rule picks for unique-cause
//! MC/DC (Lee and Nam, arXiv 2507.14687), each with a shortest behavior to a reachable state
//! and arguments where the require's conditions take that row's values and the action's other
//! requires hold.
//!
//! `--cover requires` treats `require a || b` as one condition: it finds a state where the
//! whole require is false, and the action's own witness is one where it is true, so nothing
//! shows that `a` and `b` each matter. Here each condition gets an independence pair: two rows
//! that differ only in that condition and in the require's outcome. A row whose outcome is true
//! is an input the model takes; one whose outcome is false, an input the require alone refuses.
//!
//! The conditions are the leaves of the require's `&&`, `||`, `==>` and `!`; a comparison, a
//! quantifier or a call is one condition. The rows are built from the expression's tree
//! (`rows`), which for an expression where each condition appears once gives N+1 rows, the
//! fewest unique-cause MC/DC allows. Conditions share state (`x == 0 || x == 1` can't have both
//! true), so a row may have no reachable state. The search looks for every row of up to
//! `MAX_ALL_ROWS` conditions at once, and where one of the N+1 rows is unreachable, it takes
//! another reachable pair for each condition it left without one. A condition with no
//! reachable pair is reported as such: no test the model allows can show it matters on its
//! own.
//!
//! Like `--cover requires`, it is a transform of the program: `a%k:r` is `a` with require `k`
//! replaced by the row's literals, and the goal action `a?k:r` yields `self`, a stutter, when
//! `enabled(a%k:r(args))`, and, for a row whose outcome is false, not `enabled(a(args))`.
//!
//! Evaluating a condition the require's short circuit skips can be undefined, as `m[k]` in
//! `!(k in m) || m[k] == v`. When the unique-cause rows can't be evaluated, the rows fall back
//! to masking form: a condition the short circuit skips in a row is left out of it.

use std::collections::{HashMap, HashSet};

use spock_ir::{Action, ActionId, BinOp, Expr, ExprKind, Program, Span, Step, Type, UnOp};

use crate::report::{Coverage, Options, Report, State};
use crate::requires::{binds, conjunctions, each_child, each_child_mut, split};

/// The most conditions in one require whose every row is searched for; above it, only the
/// N+1 rows are.
pub const MAX_ALL_ROWS: usize = 6;

/// A require with `||` (or `==>`), its conditions, and its rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub action: ActionId,
    /// The require's place among the action's, from 1, as `--cover requires` counts them.
    pub index: u32,
    /// For a require `a && (b || c)`, which conjunct, from 1, as `--cover requires` splits it.
    pub part: Option<u32>,
    pub span: Span,
    /// The conditions, in the order they're written.
    pub conditions: Vec<Span>,
    /// The N+1 rows, then any row taken in place of one that is unreachable.
    pub rows: Vec<Row>,
    /// For each condition, the two rows (indices into `rows`) that show it alone decides the
    /// require, or `None` when no two reachable rows do.
    pub pairs: Vec<Option<(usize, usize)>>,
    pub form: Form,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Each condition's value, or `None` where the short circuit skips it (masking form).
    pub values: Vec<Option<bool>>,
    /// The require's value in this row.
    pub outcome: bool,
    /// One of the N+1 rows the expression's tree gives, rather than a replacement.
    pub planned: bool,
    /// The behavior to the state and the input: taken when `outcome`, refused otherwise.
    /// `None` when no reachable state and arguments of `next` have this row.
    pub witness: Option<(Vec<State>, State)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// Every condition has the row's value; the action's other requires hold.
    UniqueCause,
    /// A condition the short circuit skips is unconstrained.
    Masking,
}

/// A require's expression over its conditions.
#[derive(Debug, Clone)]
enum Tree {
    Leaf(usize),
    Not(Box<Tree>),
    And(Box<Tree>, Box<Tree>),
    Or(Box<Tree>, Box<Tree>),
}

fn tree(expr: &Expr, leaves: &mut Vec<Expr>) -> Tree {
    match &expr.kind {
        ExprKind::Unary(UnOp::Not, e) => Tree::Not(Box::new(tree(e, leaves))),
        ExprKind::Binary(BinOp::And, l, r) => {
            Tree::And(Box::new(tree(l, leaves)), Box::new(tree(r, leaves)))
        }
        ExprKind::Binary(BinOp::Or, l, r) => {
            Tree::Or(Box::new(tree(l, leaves)), Box::new(tree(r, leaves)))
        }
        ExprKind::Binary(BinOp::Implies, l, r) => {
            Tree::Or(Box::new(Tree::Not(Box::new(tree(l, leaves)))), Box::new(tree(r, leaves)))
        }
        _ => {
            leaves.push(expr.clone());
            Tree::Leaf(leaves.len() - 1)
        }
    }
}

fn has_or(t: &Tree) -> bool {
    match t {
        Tree::Leaf(_) => false,
        Tree::Not(t) => has_or(t),
        Tree::And(l, r) => has_or(l) || has_or(r),
        Tree::Or(..) => true,
    }
}

/// The value of `t` in a row where every condition `t` reads has a value.
fn eval(t: &Tree, row: &[Option<bool>]) -> bool {
    match t {
        Tree::Leaf(i) => row[*i].expect("a row gives the conditions its tree reads"),
        Tree::Not(t) => !eval(t, row),
        Tree::And(l, r) => eval(l, row) && eval(r, row),
        Tree::Or(l, r) => eval(l, row) || eval(r, row),
    }
}

/// The value of `t` under the short circuit, marking the conditions it reads.
fn eval_short(t: &Tree, row: &[bool], read: &mut [bool]) -> bool {
    match t {
        Tree::Leaf(i) => {
            read[*i] = true;
            row[*i]
        }
        Tree::Not(t) => !eval_short(t, row, read),
        Tree::And(l, r) => eval_short(l, row, read) && eval_short(r, row, read),
        Tree::Or(l, r) => eval_short(l, row, read) || eval_short(r, row, read),
    }
}

/// N+1 rows for `t` with N conditions, each condition with an independence pair among them.
///
/// A condition is its two rows. For `l && r`, `l`'s rows each with one row where `r` is true,
/// then `r`'s other rows each with one row where `l` is true: the `l && r` value is `l`'s in the
/// first and `r`'s in the second, so each side's pairs carry over, and the row shared by both
/// halves is counted once, giving (N_l + 1) + N_r rows. `||` is the same with false rows, and
/// `!` keeps the rows. This is the row count and the shape Robin's Rule gives; the paper builds
/// the same table by laying out base patterns.
fn rows(t: &Tree, n: usize) -> Vec<Vec<Option<bool>>> {
    match t {
        Tree::Leaf(i) => [true, false]
            .into_iter()
            .map(|v| {
                let mut row = vec![None; n];
                row[*i] = Some(v);
                row
            })
            .collect(),
        Tree::Not(t) => rows(t, n),
        Tree::And(l, r) | Tree::Or(l, r) => {
            let neutral = matches!(t, Tree::And(..));
            let (ls, rs) = (rows(l, n), rows(r, n));
            let fix_r = rs.iter().position(|x| eval(r, x) == neutral).expect("a row of each value");
            let fix_l = ls.iter().position(|x| eval(l, x) == neutral).expect("a row of each value");
            let merge = |a: &[Option<bool>], b: &[Option<bool>]| -> Vec<Option<bool>> {
                a.iter().zip(b).map(|(x, y)| x.or(*y)).collect()
            };
            let mut out: Vec<_> = ls.iter().map(|x| merge(x, &rs[fix_r])).collect();
            out.extend(
                rs.iter()
                    .enumerate()
                    .filter(|(i, _)| *i != fix_r)
                    .map(|(_, y)| merge(&ls[fix_l], y)),
            );
            out
        }
    }
}

/// In masking form, `row` with the conditions the short circuit skips left out.
fn mask(t: &Tree, row: &[Option<bool>]) -> Vec<Option<bool>> {
    let full: Vec<bool> = row.iter().map(|v| v.unwrap_or(false)).collect();
    let mut read = vec![false; row.len()];
    eval_short(t, &full, &mut read);
    row.iter().zip(read).map(|(v, r)| if r { *v } else { None }).collect()
}

/// Whether rows `a` and `b` show condition `c` alone decides the require: they differ in `c`
/// and in their outcome, and agree on every other condition both give.
fn pair(a: &(Vec<Option<bool>>, bool), b: &(Vec<Option<bool>>, bool), c: usize) -> bool {
    a.1 != b.1
        && matches!((a.0[c], b.0[c]), (Some(x), Some(y)) if x != y)
        && a.0.iter().zip(&b.0).enumerate().all(|(d, (x, y))| {
            d == c
                || match (x, y) {
                    (Some(x), Some(y)) => x == y,
                    _ => true,
                }
        })
}

struct Planned {
    action: ActionId,
    index: u32,
    part: Option<u32>,
    span: Span,
    conditions: Vec<Span>,
    tree: Tree,
    /// The N+1 rows, as a row's values.
    planned: Vec<Vec<Option<bool>>>,
    /// Every row searched for, with its goal action.
    searched: Vec<(Vec<Option<bool>>, bool, ActionId)>,
}

/// `--cover actions`, and the rows of each require with `||` of every step action.
pub fn cover_conditions(
    program: &Program,
    options: &Options,
) -> (Report, Option<(Coverage, Vec<Decision>)>) {
    let (report, coverage) = crate::cover_actions(program, options);
    let Some(actions) = coverage else { return (report, None) };
    let mut quiet = program.clone();
    let model = &mut quiet.model;
    model.invariants.clear();
    model.step_properties.clear();
    model.properties.clear();
    model.fairness.clear();
    let mut found = None;
    for form in [Form::UniqueCause, Form::Masking] {
        let (augmented, planned) = augment(&quiet, form);
        let (searched, coverage) = crate::cover_actions(&augmented, options);
        match coverage {
            Some(coverage) => {
                found = Some((form, planned, coverage));
                break;
            }
            None if form == Form::UniqueCause => continue,
            None => return (searched, None),
        }
    }
    let (form, planned, coverage) = found.expect("the masking form returns or is found");
    let mut reached: HashMap<ActionId, Vec<State>> = coverage.witnesses.into_iter().collect();
    let decisions = planned.into_iter().map(|p| decide(p, form, &mut reached)).collect();
    (report, Some((actions, decisions)))
}

/// A row's values and its outcome.
type Valued = (Vec<Option<bool>>, bool);

/// Picks a decision's rows from those reached: the planned N+1, then for each condition left
/// without a pair, the reachable pair that adds the fewest rows.
fn decide(p: Planned, form: Form, reached: &mut HashMap<ActionId, Vec<State>>) -> Decision {
    let witness = |goal: ActionId, reached: &HashMap<ActionId, Vec<State>>| {
        reached.get(&goal).cloned().map(|mut trace| {
            let last = trace.pop().expect("a witness has its step");
            (trace, State { action: Some(p.action), args: last.args, fields: last.fields })
        })
    };
    let reachable: Vec<(Vec<Option<bool>>, bool)> = p
        .searched
        .iter()
        .filter(|(_, _, goal)| reached.contains_key(goal))
        .map(|(v, o, _)| (v.clone(), *o))
        .collect();
    let mut chosen: Vec<(Vec<Option<bool>>, bool, bool)> = Vec::new();
    for v in &p.planned {
        let v = if form == Form::Masking { mask(&p.tree, v) } else { v.clone() };
        if !chosen.iter().any(|(w, ..)| *w == v) {
            let o = eval_masked(&p.tree, &v);
            chosen.push((v, o, true));
        }
    }
    let n = p.conditions.len();
    let is_reachable = |v: &Vec<Option<bool>>| reachable.iter().any(|(w, _)| w == v);
    let mut pairs = vec![None; n];
    #[allow(clippy::needless_range_loop)]
    for c in 0..n {
        let live: Vec<usize> = (0..chosen.len()).filter(|&i| is_reachable(&chosen[i].0)).collect();
        let row = |i: usize| (chosen[i].0.clone(), chosen[i].1);
        let have = live
            .iter()
            .flat_map(|&a| live.iter().map(move |&b| (a, b)))
            .find(|&(a, b)| a < b && pair(&row(a), &row(b), c));
        if have.is_some() {
            pairs[c] = have;
            continue;
        }
        // Another reachable pair: one row already chosen if possible.
        let mut best: Option<(usize, Valued, Valued)> = None;
        for a in &reachable {
            for b in &reachable {
                if !pair(a, b, c) || a.1 {
                    continue;
                }
                let new = [a, b].iter().filter(|x| !chosen.iter().any(|(w, ..)| *w == x.0)).count();
                if best.as_ref().is_none_or(|(k, ..)| new < *k) {
                    best = Some((new, a.clone(), b.clone()));
                }
            }
        }
        if let Some((_, a, b)) = best {
            let mut index = |x: (Vec<Option<bool>>, bool)| {
                chosen.iter().position(|(w, ..)| *w == x.0).unwrap_or_else(|| {
                    chosen.push((x.0, x.1, false));
                    chosen.len() - 1
                })
            };
            let (i, j) = (index(a), index(b));
            pairs[c] = Some((i.min(j), i.max(j)));
        }
    }
    let goal_of: HashMap<&Vec<Option<bool>>, ActionId> =
        p.searched.iter().map(|(v, _, g)| (v, *g)).collect();
    let rows = chosen
        .into_iter()
        .map(|(values, outcome, planned)| {
            let witness = goal_of.get(&values).and_then(|g| witness(*g, reached));
            Row { values, outcome, planned, witness }
        })
        .collect();
    Decision {
        action: p.action,
        index: p.index,
        part: p.part,
        span: p.span,
        conditions: p.conditions,
        rows,
        pairs,
        form,
    }
}

/// The require's value in a masking row: a skipped condition doesn't change it.
fn eval_masked(t: &Tree, row: &[Option<bool>]) -> bool {
    let full: Vec<bool> = row.iter().map(|v| v.unwrap_or(false)).collect();
    eval_short(t, &full, &mut vec![false; row.len()])
}

/// The program with a row action and a goal action for every row searched, and `next`
/// binding the goals.
fn augment(program: &Program, form: Form) -> (Program, Vec<Planned>) {
    let mut out = program.clone();
    let bool_ty = out.intern(Type::Bool);
    let next = program.model.next;
    let mut bound = Vec::new();
    binds(&program.actions[next.index()].body, &mut bound);
    bound.retain(|a| *a != program.model.init && !program.model.hidden.contains(a));
    bound.sort_by_key(|a| a.index());
    bound.dedup();

    let mut planned = Vec::new();
    let mut goals: Vec<(ActionId, ActionId, Span, spock_ir::Ty)> = Vec::new();
    for &action in &bound {
        let mut original = program.actions[action.index()].clone();
        // `--cover requires`' places: a conjunct of a require is a require of its own.
        let mut counts = Vec::new();
        conjunctions(&original.body, &mut counts);
        let places: Vec<(u32, Option<u32>)> = counts
            .iter()
            .enumerate()
            .flat_map(|(i, &n)| (1..=n).map(move |j| (i as u32 + 1, (n > 1).then_some(j))))
            .collect();
        original.body = split(&original.body);
        let mut conds = Vec::new();
        require_conds(&original.body, &mut conds);
        for (k, cond) in conds.into_iter().enumerate() {
            let (index, part) = places[k];
            let mut leaves = Vec::new();
            let t = tree(&cond, &mut leaves);
            if !has_or(&t) {
                continue;
            }
            let n = leaves.len();
            let plan = rows(&t, n);
            // The rows to search for: all of them for a small decision, else the plan.
            let mut search: Vec<Vec<Option<bool>>> = if n <= MAX_ALL_ROWS {
                (0..1u32 << n)
                    .map(|bits| (0..n).map(|i| Some(bits >> (n - 1 - i) & 1 == 1)).collect())
                    .collect()
            } else {
                plan.clone()
            };
            if form == Form::Masking {
                search = search.iter().map(|v| mask(&t, v)).collect();
            }
            let mut seen = HashSet::new();
            search.retain(|v| seen.insert(v.clone()));
            let mut searched = Vec::new();
            for (r, values) in search.into_iter().enumerate() {
                let outcome = eval_masked(&t, &values);
                let row_action = ActionId(out.actions.len() as u32);
                let mut body = original.body.clone();
                let literal = row_pred(&leaves, &values, bool_ty, cond.span);
                replace(&mut body, k, &mut 0, &literal);
                // Only steps through this require count: another branch of the action, which
                // doesn't read it, must not enable the row.
                only_through(&mut body, k, &mut 0, false);
                out.actions.push(Action {
                    name: format!("{}%{}:{}", original.name, k + 1, r + 1),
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
                let enabled = |a: ActionId| Expr {
                    kind: ExprKind::Enabled(a, args.clone()),
                    ty: bool_ty,
                    span: cond.span,
                };
                let mut test = enabled(row_action);
                if !outcome {
                    test = Expr {
                        kind: ExprKind::Binary(
                            BinOp::And,
                            Box::new(test),
                            Box::new(Expr {
                                kind: ExprKind::Unary(UnOp::Not, Box::new(enabled(action))),
                                ty: bool_ty,
                                span: cond.span,
                            }),
                        ),
                        ty: bool_ty,
                        span: cond.span,
                    };
                }
                out.actions.push(Action {
                    name: format!("{}?{}:{}", original.name, k + 1, r + 1),
                    params: original.params,
                    locals: params.to_vec(),
                    body: Step::If {
                        cond: test,
                        then: Box::new(Step::Yield(args[0].clone())),
                        otherwise: Box::new(Step::Stop),
                    },
                    span: original.span,
                });
                goals.push((action, goal, cond.span, params[0].ty));
                searched.push((values, outcome, goal));
            }
            planned.push(Planned {
                action,
                index,
                part,
                span: cond.span,
                conditions: leaves.iter().map(|l| l.span).collect(),
                tree: t,
                planned: plan,
                searched,
            });
        }
    }
    let mut body = out.actions[next.index()].body.clone();
    bind_goals(&mut body, &goals);
    out.actions[next.index()].body = body;
    (out, planned)
}

/// The row's literals, in the order the conditions are written, joined by `&&`, so a later
/// condition is read only once the earlier ones have the row's values.
fn row_pred(leaves: &[Expr], values: &[Option<bool>], bool_ty: spock_ir::Ty, span: Span) -> Expr {
    let mut lits = leaves.iter().zip(values).filter_map(|(leaf, v)| {
        v.map(|v| {
            if v {
                leaf.clone()
            } else {
                Expr {
                    kind: ExprKind::Unary(UnOp::Not, Box::new(leaf.clone())),
                    ty: bool_ty,
                    span: leaf.span,
                }
            }
        })
    });
    let first = lits.next().unwrap_or(Expr { kind: ExprKind::Bool(true), ty: bool_ty, span });
    lits.fold(first, |acc, lit| Expr {
        kind: ExprKind::Binary(BinOp::And, Box::new(acc), Box::new(lit)),
        ty: bool_ty,
        span,
    })
}

/// The conditions of `step`'s requires, in `--cover requires`' order.
fn require_conds(step: &Step, out: &mut Vec<Expr>) {
    if let Step::If { cond, otherwise, .. } = step
        && matches!(**otherwise, Step::Stop)
    {
        out.push(cond.clone());
    }
    each_child(step, &mut |s| require_conds(s, out));
}

/// Replaces the condition of the `k`th require of `step`, counting from `seen`.
fn replace(step: &mut Step, k: usize, seen: &mut usize, with: &Expr) {
    if let Step::If { cond, otherwise, .. } = step
        && matches!(**otherwise, Step::Stop)
    {
        if *seen == k {
            *cond = with.clone();
        }
        *seen += 1;
    }
    each_child_mut(step, &mut |s| replace(s, k, seen, with));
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

/// Wherever `step` binds an action with goals, it binds the goals too, as a stutter.
fn bind_goals(step: &mut Step, goals: &[(ActionId, ActionId, Span, spock_ir::Ty)]) {
    each_child_mut(step, &mut |s| bind_goals(s, goals));
    let original = step.clone();
    if let Step::Bind { local, action, args, .. } = &original {
        let mine: Vec<_> = goals.iter().filter(|g| g.0 == *action).collect();
        if mine.is_empty() {
            return;
        }
        let mut branches = vec![original.clone()];
        for (_, goal, span, ty) in mine {
            branches.push(Step::Bind {
                local: *local,
                action: *goal,
                args: args.clone(),
                then: Box::new(Step::Yield(Expr {
                    kind: ExprKind::Local(*local),
                    ty: *ty,
                    span: *span,
                })),
            });
        }
        *step = Step::Any(branches);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaf(i: usize) -> Box<Tree> {
        Box::new(Tree::Leaf(i))
    }

    /// Every condition has a unique-cause pair among the N+1 rows, and there are N+1.
    fn check(t: &Tree, n: usize) {
        let rows: Vec<_> = rows(t, n)
            .into_iter()
            .map(|r| {
                let o = eval(t, &r);
                (r, o)
            })
            .collect();
        assert_eq!(rows.len(), n + 1, "{t:?}");
        for c in 0..n {
            assert!(
                rows.iter().any(|a| rows.iter().any(|b| pair(a, b, c))),
                "condition {c} of {t:?} has no pair in {rows:?}"
            );
        }
    }

    #[test]
    fn n_plus_one_rows_with_a_pair_each() {
        check(&Tree::Or(leaf(0), leaf(1)), 2);
        check(&Tree::Or(leaf(0), Box::new(Tree::And(leaf(1), leaf(2)))), 3);
        check(&Tree::Or(Box::new(Tree::Or(leaf(0), leaf(1))), leaf(2)), 3);
        check(
            &Tree::And(
                Box::new(Tree::Or(leaf(0), Box::new(Tree::Not(leaf(1))))),
                Box::new(Tree::Or(Box::new(Tree::And(leaf(2), leaf(3))), leaf(4))),
            ),
            5,
        );
    }

    #[test]
    fn masking_leaves_out_what_the_short_circuit_skips() {
        let t = Tree::Or(leaf(0), leaf(1));
        assert_eq!(mask(&t, &[Some(true), Some(false)]), vec![Some(true), None]);
        assert_eq!(mask(&t, &[Some(false), Some(true)]), vec![Some(false), Some(true)]);
    }
}
