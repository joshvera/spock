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
//! reachable pair after a complete search is reported as such: no test the model allows can
//! show it matters on its own. When the budget (`--max-distinct`) stops the search first, a
//! row without a witness is only not reached within it, and no row takes its place.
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
    /// The decision: the require, or a quantifier body inside it.
    pub span: Span,
    /// For a quantifier body, the quantifier. Its rows are a binding's: each is a state where
    /// some binding has the row's values, with the require true and, separately, false.
    pub within: Option<Span>,
    /// The conditions, in the order they're written.
    pub conditions: Vec<Span>,
    /// A condition the report must name itself, as `vote.term ==` for a field of a record
    /// `in` a set, which is unfolded into one condition per field.
    pub labels: Vec<Option<String>>,
    /// The N+1 rows, then any row taken in place of one that is unreachable, then MUMCUT's.
    pub rows: Vec<Row>,
    /// For each condition, the two rows (indices into `rows`) that show it alone decides the
    /// decision, or `None` when no two reachable rows do.
    pub pairs: Vec<Option<(usize, usize)>>,
    /// MUMCUT's points that are possible but no reachable state has. Empty when the search
    /// wasn't `complete`: they are in `not_reached` instead.
    pub unmet: Vec<String>,
    /// MUMCUT's points no state found has before the budget stopped the search: none has a
    /// witness `depth` steps long or shorter, but a longer one may.
    pub not_reached: Vec<String>,
    pub form: Form,
    /// Whether the search for the rows explored every reachable state. When not, a row
    /// without a witness has none `depth` steps long or shorter, and no row replaces it.
    pub complete: bool,
    pub depth: usize,
    /// Whether the model has state or step constraints: a row a complete search didn't
    /// reach is unreachable within them.
    pub constrained: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Each condition's value, or `None` where the short circuit skips it (masking form).
    pub values: Vec<Option<bool>>,
    /// The decision's value in this row.
    pub value: bool,
    /// The require's value in this row's goal: the input is taken when it holds.
    pub outcome: bool,
    pub kind: RowKind,
    /// The behavior to the state and the input: taken when `outcome`, refused otherwise.
    /// `None` when no reachable state and arguments of `next` have this row.
    pub witness: Option<(Vec<State>, State)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    /// One of the N+1 rows the expression's tree gives.
    Planned,
    /// A reachable row in place of an unreachable planned one.
    Replacement,
    /// A point MUMCUT asks for that the others leave out: a unique true point or near false
    /// point with a condition outside its term at a given value.
    Mumcut,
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

pub(crate) struct Planned {
    action: ActionId,
    index: u32,
    part: Option<u32>,
    span: Span,
    /// The quantifier whose body this decision is, for a decision inside one.
    within: Option<Span>,
    conditions: Vec<Span>,
    labels: Vec<Option<String>>,
    tree: Tree,
    /// The N+1 rows, as a row's values.
    planned: Vec<Vec<Option<bool>>>,
    /// Every row searched for, with the require's outcome its goal asks for, and the goal.
    searched: Vec<(Vec<Option<bool>>, bool, ActionId)>,
    /// Whether every row was searched for, so MUMCUT's rows can be picked from them.
    exhaustive: bool,
}

impl Planned {
    /// The require's condition.
    pub(crate) fn span(&self) -> Span {
        self.span
    }

    /// The action the require is in.
    pub(crate) fn action(&self) -> ActionId {
        self.action
    }
}

/// `--cover actions`, and the rows of each require with `||`, and of each quantifier body of
/// several conditions inside a require, of every step action.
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
        let (augmented, planned) = augment(&quiet, form, quiet.actions.len());
        // No require has a condition to cover: nothing for a second search to find.
        if planned.is_empty() {
            return (report, Some((actions, Vec::new())));
        }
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
    let (complete, depth, constrained) = (coverage.complete, coverage.depth, coverage.constrained);
    let reached: HashMap<ActionId, Vec<State>> = coverage.witnesses.into_iter().collect();
    let decisions = planned
        .into_iter()
        .map(|p| decide(p, form, &reached, complete, depth, constrained))
        .collect();
    (report, Some((actions, decisions)))
}

/// A row's values and its outcome.
type Valued = (Vec<Option<bool>>, bool);

/// Picks a decision's rows from those reached: the planned N+1, then for each condition left
/// without a pair, the reachable pair that adds the fewest rows, then rows for MUMCUT's
/// points that those leave out.
pub(crate) fn decide(
    p: Planned,
    form: Form,
    reached: &HashMap<ActionId, Vec<State>>,
    complete: bool,
    depth: usize,
    constrained: bool,
) -> Decision {
    let witness = |goal: ActionId| {
        reached.get(&goal).cloned().map(|mut trace| {
            let last = trace.pop().expect("a witness has its step");
            (trace, State { action: Some(p.action), args: last.args, fields: last.fields })
        })
    };
    // Rows by the decision's own value: inside a quantifier, that is the body's value for
    // the binding, which the require's outcome needn't follow.
    let value = |v: &[Option<bool>]| eval_masked(&p.tree, v);
    let mut reachable: Vec<Valued> = Vec::new();
    for (v, _, goal) in &p.searched {
        if reached.contains_key(goal) && !reachable.iter().any(|(w, _)| w == v) {
            reachable.push((v.clone(), value(v)));
        }
    }
    let mut chosen: Vec<(Vec<Option<bool>>, bool, RowKind)> = Vec::new();
    for v in &p.planned {
        let v = if form == Form::Masking { mask(&p.tree, v) } else { v.clone() };
        if !chosen.iter().any(|(w, ..)| *w == v) {
            let o = value(&v);
            chosen.push((v, o, RowKind::Planned));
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
        // A planned row the budget didn't reach isn't known to be unreachable, so nothing
        // takes its place.
        if have.is_some() || !complete {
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
            let mut index = |x: Valued| {
                chosen.iter().position(|(w, ..)| *w == x.0).unwrap_or_else(|| {
                    chosen.push((x.0, x.1, RowKind::Replacement));
                    chosen.len() - 1
                })
            };
            let (i, j) = (index(a), index(b));
            pairs[c] = Some((i.min(j), i.max(j)));
        }
    }
    // MUMCUT: the points that catch an inserted or omitted condition, which MC/DC's pairs
    // needn't include. Each is met by a reachable row, added greedily, or reported.
    let mut unmet = Vec::new();
    let mut not_reached = Vec::new();
    if p.exhaustive && form == Form::UniqueCause {
        let terms = dnf(&p.tree);
        let full =
            |v: &[Option<bool>]| -> Vec<bool> { v.iter().map(|x| x.unwrap_or(false)).collect() };
        let all_points: Vec<Vec<bool>> = (0..1u32 << n)
            .map(|bits| (0..n).map(|i| bits >> (n - 1 - i) & 1 == 1).collect())
            .collect();
        let mut open: Vec<Req> = mumcut(&terms, n)
            .into_iter()
            .filter(|r| all_points.iter().any(|v| r.holds(&terms, v)))
            .filter(|r| !chosen.iter().any(|(w, ..)| is_reachable(w) && r.holds(&terms, &full(w))))
            .collect();
        loop {
            let best = reachable
                .iter()
                .filter(|(w, _)| !chosen.iter().any(|(x, ..)| x == w))
                .map(|(w, o)| (open.iter().filter(|r| r.holds(&terms, &full(w))).count(), w, *o))
                .max_by_key(|(k, ..)| *k);
            match best {
                Some((k, w, o)) if k > 0 => {
                    let w = w.clone();
                    open.retain(|r| !r.holds(&terms, &full(&w)));
                    chosen.push((w, o, RowKind::Mumcut));
                }
                _ => break,
            }
        }
        let points: Vec<String> = open.iter().map(|r| r.describe(&terms)).collect();
        if complete {
            unmet = points;
        } else {
            not_reached = points;
        }
    }
    let rows = chosen
        .into_iter()
        .flat_map(|(values, own, kind)| {
            let goals: Vec<(bool, ActionId)> = p
                .searched
                .iter()
                .filter(|(v, ..)| *v == values)
                .map(|(_, o, g)| (*o, *g))
                .collect();
            let mut rows: Vec<Row> = goals
                .iter()
                .filter_map(|&(outcome, g)| {
                    witness(g).map(|w| Row {
                        values: values.clone(),
                        value: own,
                        outcome,
                        kind,
                        witness: Some(w),
                    })
                })
                .collect();
            if rows.is_empty() {
                let outcome = if p.within.is_none() { own } else { false };
                rows.push(Row { values, value: own, outcome, kind, witness: None });
            }
            rows
        })
        .collect::<Vec<_>>();
    // Pairs index the rows by values; with two outcomes a row is listed twice, so map each
    // pair to the first listing of each of its rows.
    let keys: Vec<Vec<Option<bool>>> = {
        let mut seen: Vec<Vec<Option<bool>>> = Vec::new();
        for r in &rows {
            if !seen.contains(&r.values) {
                seen.push(r.values.clone());
            }
        }
        seen
    };
    let first = |k: usize| rows.iter().position(|r| r.values == keys[k]).expect("listed");
    let pairs = pairs.into_iter().map(|p| p.map(|(a, b)| (first(a), first(b)))).collect();
    Decision {
        action: p.action,
        index: p.index,
        part: p.part,
        span: p.span,
        within: p.within,
        conditions: p.conditions,
        labels: p.labels,
        rows,
        pairs,
        unmet,
        not_reached,
        form,
        complete,
        depth,
        constrained,
    }
}

/// The require's value in a masking row: a skipped condition doesn't change it.
fn eval_masked(t: &Tree, row: &[Option<bool>]) -> bool {
    let full: Vec<bool> = row.iter().map(|v| v.unwrap_or(false)).collect();
    eval_short(t, &full, &mut vec![false; row.len()])
}

/// A term of a disjunctive normal form: each condition it reads, with the value it needs.
type Term = Vec<(usize, bool)>;

/// `t` as a sum of products, without contradictory terms or terms another term absorbs.
fn dnf(t: &Tree) -> Vec<Term> {
    fn go(t: &Tree, neg: bool) -> Vec<Term> {
        match t {
            Tree::Leaf(i) => vec![vec![(*i, !neg)]],
            Tree::Not(x) => go(x, !neg),
            Tree::And(l, r) | Tree::Or(l, r) => {
                let (a, b) = (go(l, neg), go(r, neg));
                if matches!(t, Tree::And(..)) != neg {
                    let mut out = Vec::new();
                    for x in &a {
                        for y in &b {
                            let mut m = x.clone();
                            for lit in y {
                                if !m.contains(lit) {
                                    m.push(*lit);
                                }
                            }
                            if !m.iter().any(|(i, v)| m.contains(&(*i, !v))) {
                                m.sort();
                                out.push(m);
                            }
                        }
                    }
                    out
                } else {
                    a.into_iter().chain(b).collect()
                }
            }
        }
    }
    let mut terms = go(t, false);
    terms.sort();
    terms.dedup();
    let all = terms.clone();
    terms.retain(|t| !all.iter().any(|u| u != t && u.iter().all(|l| t.contains(l))));
    terms
}

/// A point MUMCUT asks for (Chen and Lau, 2001), over a DNF's terms.
#[derive(Debug, Clone)]
enum Req {
    /// A unique true point of term `t`: it alone is true. With `c`, also that condition, one
    /// `t` doesn't read, has that value (MUTP), so a condition wrongly added to `t` shows.
    Utp { t: usize, c: Option<(usize, bool)> },
    /// A near false point of term `t` for its literal `l`: the decision is false, and flipping
    /// `l` alone makes `t` true. With `c`, as for `Utp` (MNFP), so an omitted one shows.
    Nfp { t: usize, l: usize, c: Option<(usize, bool)> },
}

impl Req {
    fn holds(&self, terms: &[Term], v: &[bool]) -> bool {
        let sat = |t: &Term| t.iter().all(|&(i, b)| v[i] == b);
        let c_ok = |c: &Option<(usize, bool)>| c.is_none_or(|(i, b)| v[i] == b);
        match self {
            Req::Utp { t, c } => {
                sat(&terms[*t])
                    && terms.iter().enumerate().all(|(u, x)| u == *t || !sat(x))
                    && c_ok(c)
            }
            Req::Nfp { t, l, c } => {
                let (i, b) = terms[*t][*l];
                v[i] != b
                    && terms[*t].iter().enumerate().all(|(k, &(j, w))| k == *l || v[j] == w)
                    && terms.iter().all(|x| !sat(x))
                    && c_ok(c)
            }
        }
    }

    fn describe(&self, terms: &[Term]) -> String {
        let show = |t: &Term| {
            t.iter()
                .map(|(i, b)| format!("{}c{}", if *b { "" } else { "!" }, i + 1))
                .collect::<Vec<_>>()
                .join(" && ")
        };
        let with = |c: &Option<(usize, bool)>| match c {
            Some((i, b)) => format!(" with c{} {}", i + 1, if *b { "true" } else { "false" }),
            None => String::new(),
        };
        match self {
            Req::Utp { t, c } => {
                format!("a point where only `{}` holds{}", show(&terms[*t]), with(c))
            }
            Req::Nfp { t, l, c } => {
                let (i, _) = terms[*t][*l];
                format!(
                    "a false point one flip of c{} from `{}`{}",
                    i + 1,
                    show(&terms[*t]),
                    with(c)
                )
            }
        }
    }
}

/// MUMCUT's points for `terms` over `n` conditions: MUTP, MNFP, and a unique true point and
/// near false points for each term (CUTPNFP's, which the MC/DC pairs mostly give already).
fn mumcut(terms: &[Term], n: usize) -> Vec<Req> {
    let mut out = Vec::new();
    for (t, term) in terms.iter().enumerate() {
        let outside: Vec<usize> = (0..n).filter(|i| !term.iter().any(|(j, _)| j == i)).collect();
        let cs = std::iter::once(None)
            .chain(outside.iter().flat_map(|&i| [Some((i, true)), Some((i, false))]))
            .collect::<Vec<_>>();
        for &c in &cs {
            out.push(Req::Utp { t, c });
        }
        for l in 0..term.len() {
            for &c in &cs {
                out.push(Req::Nfp { t, l, c });
            }
        }
    }
    out
}

/// A decision to cover in a require: the require itself when it has `||`, and each quantifier
/// body inside it of several conditions, with the binders that lead to it.
struct Spec {
    cond: Expr,
    path: Vec<(spock_ir::LocalId, spock_ir::Domain)>,
    within: Option<Span>,
}

fn specs(
    cond: &Expr,
    path: Vec<(spock_ir::LocalId, spock_ir::Domain)>,
    within: Option<Span>,
    out: &mut Vec<Spec>,
) {
    let mut leaves = Vec::new();
    let t = tree(cond, &mut leaves);
    if (within.is_none() && has_or(&t)) || (within.is_some() && leaves.len() >= 2) {
        out.push(Spec { cond: cond.clone(), path: path.clone(), within });
    }
    for leaf in &leaves {
        if let ExprKind::Quant { binders, body, .. } = &leaf.kind {
            let mut p = path.clone();
            p.extend(binders.iter().cloned());
            specs(body, p, Some(leaf.span), out);
        }
    }
}

/// `e` with each `S { f: x, .. } in s` among its conditions written as `any v in s { v.f == x
/// && .. }`, which holds for the same states, so each field is a condition of its own.
fn unfold(e: &Expr, locals: &mut Vec<spock_ir::Local>, program: &Program) -> Expr {
    let mut out = e.clone();
    match &mut out.kind {
        ExprKind::Unary(UnOp::Not, x) => **x = unfold(x, locals, program),
        ExprKind::Binary(BinOp::And | BinOp::Or | BinOp::Implies, l, r) => {
            **l = unfold(l, locals, program);
            **r = unfold(r, locals, program);
        }
        ExprKind::Quant { body, .. } => **body = unfold(body, locals, program),
        ExprKind::Binary(BinOp::In, x, s) => {
            if let (ExprKind::Struct(tid, fields), Type::Set(elem)) = (&x.kind, program.ty(s.ty))
                && let spock_ir::TypeDefKind::Struct(decl) = &program.def(*tid).kind
                && !fields.is_empty()
            {
                let local = spock_ir::LocalId(locals.len() as u32);
                locals.push(spock_ir::Local {
                    name: program.def(*tid).name.to_lowercase(),
                    ty: *elem,
                    span: x.span,
                });
                let var = Expr { kind: ExprKind::Local(local), ty: *elem, span: x.span };
                let mut body: Option<Expr> = None;
                for (k, (value, field)) in fields.iter().zip(decl).enumerate() {
                    let eq = Expr {
                        kind: ExprKind::Binary(
                            BinOp::Eq,
                            Box::new(Expr {
                                kind: ExprKind::Field(Box::new(var.clone()), k as u32),
                                ty: field.ty,
                                span: value.span,
                            }),
                            Box::new(value.clone()),
                        ),
                        ty: e.ty,
                        span: value.span,
                    };
                    body = Some(match body {
                        None => eq,
                        Some(b) => Expr {
                            kind: ExprKind::Binary(BinOp::And, Box::new(b), Box::new(eq)),
                            ty: e.ty,
                            span: e.span,
                        },
                    });
                }
                out = Expr {
                    kind: ExprKind::Quant {
                        exists: true,
                        binders: vec![(local, spock_ir::Domain::Set((**s).clone()))],
                        body: Box::new(body.expect("a struct with fields")),
                    },
                    ty: e.ty,
                    span: e.span,
                };
            }
        }
        _ => {}
    }
    out
}

/// A condition `unfold` made, `v.f == x`, labelled `v.f ==` for reports.
fn label(
    leaf: &Expr,
    locals: &[spock_ir::Local],
    made: usize,
    program: &Program,
) -> Option<String> {
    if let ExprKind::Binary(BinOp::Eq, l, _) = &leaf.kind
        && let ExprKind::Field(v, k) = &l.kind
        && let ExprKind::Local(id) = v.kind
        && id.index() >= made
        && let Type::Def(tid) = program.ty(v.ty)
        && let spock_ir::TypeDefKind::Struct(decl) = &program.def(*tid).kind
    {
        return Some(format!("{}.{} ==", locals[id.index()].name, decl[*k as usize].name));
    }
    None
}

/// The program with a row action and a goal action for every row searched, and `next`
/// binding the goals.
pub(crate) fn augment(program: &Program, form: Form, base: usize) -> (Program, Vec<Planned>) {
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
        let made = original.locals.len();
        let mut conds = Vec::new();
        require_conds(&original.body, &mut conds);
        let conds: Vec<Expr> =
            conds.iter().map(|c| unfold(c, &mut original.locals, program)).collect();
        for (k, cond) in conds.iter().enumerate() {
            let (index, part) = places[k];
            let mut found = Vec::new();
            specs(cond, vec![], None, &mut found);
            for spec in found {
                // A quantifier body's condition can be undefined for a binding the
                // quantifier's short circuit never reaches; masking leaves bodies out.
                if spec.within.is_some() && form == Form::Masking {
                    continue;
                }
                let mut leaves = Vec::new();
                let t = tree(&spec.cond, &mut leaves);
                let n = leaves.len();
                let plan = rows(&t, n);
                let exhaustive = n <= MAX_ALL_ROWS;
                let mut search: Vec<Vec<Option<bool>>> = if exhaustive {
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
                for values in search {
                    let pred = row_pred(&leaves, &values, bool_ty, spec.cond.span);
                    // At the top, the row decides the require. Inside a quantifier, it is a
                    // binding's, and the require may go either way: one goal for each.
                    let variants: Vec<(bool, Expr)> = if spec.within.is_none() {
                        vec![(eval_masked(&t, &values), pred)]
                    } else {
                        let witness = Expr {
                            kind: ExprKind::Quant {
                                exists: true,
                                binders: spec.path.clone(),
                                body: Box::new(pred),
                            },
                            ty: bool_ty,
                            span: spec.cond.span,
                        };
                        [true, false]
                            .into_iter()
                            .map(|o| {
                                let whole = if o {
                                    cond.clone()
                                } else {
                                    Expr {
                                        kind: ExprKind::Unary(UnOp::Not, Box::new(cond.clone())),
                                        ty: bool_ty,
                                        span: cond.span,
                                    }
                                };
                                let both = Expr {
                                    kind: ExprKind::Binary(
                                        BinOp::And,
                                        Box::new(whole),
                                        Box::new(witness.clone()),
                                    ),
                                    ty: bool_ty,
                                    span: cond.span,
                                };
                                (o, both)
                            })
                            .collect()
                    };
                    for (outcome, literal) in variants {
                        let r = searched.len() + 1;
                        let row_action = ActionId(out.actions.len() as u32);
                        let mut body = original.body.clone();
                        replace(&mut body, k, &mut 0, &literal);
                        // Only steps through this require count: another branch of the
                        // action, which doesn't read it, must not enable the row.
                        only_through(&mut body, k, &mut 0, false);
                        let d = planned.len();
                        out.actions.push(Action {
                            name: format!("{}%{}.{}:{}", original.name, k + 1, d, r),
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
                            name: format!("{}?{}.{}:{}", original.name, k + 1, d, r),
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
                        searched.push((values.clone(), outcome, goal));
                    }
                }
                planned.push(Planned {
                    action,
                    index,
                    part,
                    span: spec.cond.span,
                    within: spec.within,
                    conditions: leaves.iter().map(|l| l.span).collect(),
                    labels: leaves
                        .iter()
                        .map(|l| label(l, &original.locals, made, program))
                        .collect(),
                    tree: t,
                    planned: plan,
                    searched,
                    exhaustive,
                });
            }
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
    fn mumcut_asks_for_the_point_an_inserted_condition_changes() {
        // a || (b && c): the bug `(a && c) || (b && c)` differs only where a alone holds and
        // c is false, which MUTP asks for and the N+1 rows don't have.
        let t = Tree::Or(leaf(0), Box::new(Tree::And(leaf(1), leaf(2))));
        let terms = dnf(&t);
        assert_eq!(terms, vec![vec![(0, true)], vec![(1, true), (2, true)]]);
        let reqs = mumcut(&terms, 3);
        let point = [true, false, false];
        assert!(reqs.iter().any(
            |r| matches!(r, Req::Utp { t: 0, c: Some((2, false)) }) && r.holds(&terms, &point)
        ));
        let planned: Vec<Vec<bool>> =
            rows(&t, 3).iter().map(|r| r.iter().map(|v| v.unwrap()).collect()).collect();
        assert!(!planned.contains(&point.to_vec()));
    }

    #[test]
    fn masking_leaves_out_what_the_short_circuit_skips() {
        let t = Tree::Or(leaf(0), leaf(1));
        assert_eq!(mask(&t, &[Some(true), Some(false)]), vec![Some(true), None]);
        assert_eq!(mask(&t, &[Some(false), Some(true)]), vec![Some(false), Some(true)]);
    }
}
