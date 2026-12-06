//! Every goal family of `spock check --cover` in one search (RFD0016).
//!
//! Each family (guards, condition rows, writes, values) is a transform of the program that
//! adds goal actions, each a stutter, and binds them in `next` beside the action they're
//! about. Stutters add no states, so the goals of every family fit in one program whose
//! states are the model's: one breadth-first search finds a shortest witness for each, where
//! a search per family would explore the same states once per family.
//!
//! The model's own answer comes from a search of the model as written, as `--cover actions`
//! gives it; the goals come from a second search of a copy that checks nothing, as each
//! family's own does. A family whose goals are undefined somewhere (a negated require that
//! makes the rest of its action fail, a wrong write that is undefined) stops the combined
//! search with an error; the search is run again with that family's own fallback (the
//! short-circuit form of guards, the masking form of condition rows, the wrong write left
//! out), so the goals are the ones each family's own search would give.

use std::collections::{HashMap, HashSet};

use spock_ir::{ActionId, Program};

use crate::conditions::{self, Decision};
use crate::report::{Coverage, Options, Report, State};
use crate::requires::{self, RequireGoal};
use crate::values::{self, ValueGoal};
use crate::writes::{self, WriteGoal};

/// A goal family of `--cover`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Family {
    /// A shortest behavior ending in each action of `next`.
    Actions,
    /// A state where each guard alone disables an input.
    Guards,
    /// The rows of each `require` with `||` or `==>`, and MUMCUT's points.
    Conditions,
    /// A state where each plausible wrong write would write something else.
    Writes,
    /// A state where each `let` takes each of its values.
    Values,
}

/// What the search found for each family asked for.
#[derive(Debug, Clone, Default)]
pub struct Covered {
    pub actions: Coverage,
    pub guards: Option<Vec<RequireGoal>>,
    pub conditions: Option<Vec<Decision>>,
    pub writes: Option<Vec<WriteGoal>>,
    pub values: Option<Vec<ValueGoal>>,
    /// How many state-space searches it took: 1 for actions alone, 2 when the goals fit in
    /// one search, more when a family needed its own.
    pub searches: u32,
}

/// The model's answer, and each family's goals with their witnesses.
pub fn cover(
    program: &Program,
    options: &Options,
    families: &[Family],
) -> (Report, Option<Covered>) {
    let (report, coverage) = crate::cover_actions(program, options);
    let Some(actions) = coverage else { return (report, None) };
    let want = |f: Family| families.contains(&f);
    let mut covered = Covered { actions, searches: 1, ..Covered::default() };
    if !(want(Family::Guards)
        || want(Family::Conditions)
        || want(Family::Writes)
        || want(Family::Values))
    {
        return (report, Some(covered));
    }
    let mut quiet = program.clone();
    let model = &mut quiet.model;
    model.invariants.clear();
    model.step_properties.clear();
    model.properties.clear();
    model.fairness.clear();
    // The constants, for the bounds of an `Int`; a model with no initial state has no
    // behavior, so no value goals.
    let consts = if want(Family::Values) {
        match crate::seed(program, options) {
            crate::Seed::Ready { consts, .. } => Some(consts),
            crate::Seed::Done(_) => None,
        }
    } else {
        None
    };

    let base = quiet.actions.len();
    // Each family's fallback, as its own search would take it: a guard or condition goal
    // that is undefined switches its family to the form that doesn't evaluate past a
    // failing require; an undefined wrong write is left out. Goal steps are stutters, so
    // the states searched, and where each family's goals are undefined, don't depend on
    // which other families' goals are there.
    let mut guard_form = requires::Form::UniqueCause;
    let mut condition_form = conditions::Form::UniqueCause;
    let mut dropped: HashSet<ActionId> = HashSet::new();
    // Whether a family's unique-cause goals are known to be defined everywhere.
    let (mut guards_defined, mut rows_defined) = (false, false);
    let (found, guards, rows, writes, values) = loop {
        let mut augmented = quiet.clone();
        let added = |p: Program, augmented: &mut Program| {
            let range = augmented.actions.len()..p.actions.len();
            *augmented = p;
            range
        };
        let mut guards = None;
        let mut guard_range = 0..0;
        if want(Family::Guards) {
            let (p, goals) = requires::augment(&augmented, guard_form, base);
            guard_range = added(p, &mut augmented);
            guards = Some(goals);
        }
        let mut rows = None;
        let mut row_range = 0..0;
        if want(Family::Conditions) {
            let (p, planned) = conditions::augment(&augmented, condition_form, base);
            row_range = added(p, &mut augmented);
            rows = Some(planned);
        }
        let mut writes = None;
        if want(Family::Writes) {
            let (mut p, goals) = writes::augment(&augmented, base);
            let next = p.model.next.index();
            let mut body = p.actions[next].body.clone();
            let keep: Vec<&writes::Goal> =
                goals.iter().filter(|g| !dropped.contains(&g.goal())).collect();
            writes::bind_goals(&mut body, &keep);
            p.actions[next].body = body;
            augmented = p;
            writes = Some(goals);
        }
        let mut values = None;
        if let Some(consts) = &consts {
            let (p, goals) = values::augment(&augmented, consts, base);
            augmented = p;
            values = Some(goals);
        }
        // No family has a goal: nothing for a second search to find.
        if augmented.actions.len() == base {
            let none = Coverage { witnesses: Vec::new(), ..covered.actions.clone() };
            break (none, guards, rows, writes, values);
        }
        let (searched, found) = crate::cover_actions(&augmented, options);
        covered.searches += 1;
        if let Some(found) = found {
            break (found, guards, rows, writes, values);
        }
        // Whose goal the error is in: the goal action it names, or else each family whose
        // goals hold the expression it's in. When that's more than one family, or none,
        // each family runs on its own.
        let culprit = culprit(&augmented, &searched, base);
        let in_range = |r: &std::ops::Range<usize>| culprit.is_some_and(|a| r.contains(&a.index()));
        let span = match &searched.outcome {
            crate::report::Outcome::Error { span, .. } => *span,
            _ => None,
        };
        let holds = |outer: spock_ir::Span| {
            span.is_some_and(|s| outer.file == s.file && outer.lo <= s.lo && s.hi <= outer.hi)
        };
        // The action of the model the error is in; none when it's in a function, which any
        // action may call.
        let within =
            (0..base).find(|&a| holds(augmented.actions[a].span)).map(|a| ActionId(a as u32));
        let about = |action: ActionId, cond: spock_ir::Span| {
            holds(cond) || span.is_some() && within.is_none_or(|w| w == action)
        };
        let guard = guard_form == requires::Form::UniqueCause
            && !guards_defined
            && (in_range(&guard_range)
                || culprit.is_none()
                    && guards.iter().flatten().any(|g| about(g.action(), g.span())));
        let row = condition_form == conditions::Form::UniqueCause
            && !rows_defined
            && (in_range(&row_range)
                || culprit.is_none() && rows.iter().flatten().any(|p| about(p.action(), p.span())));
        let write = writes.as_ref().and_then(|goals| {
            let keep: Vec<&writes::Goal> =
                goals.iter().filter(|g| !dropped.contains(&g.goal())).collect();
            writes::blame(&augmented, &searched, &keep)
        });
        let write = write.filter(|_| !in_range(&guard_range) && !in_range(&row_range));
        match (guard, row, write) {
            (true, false, None) => guard_form = requires::Form::ShortCircuit,
            (false, true, None) => condition_form = conditions::Form::Masking,
            (false, false, Some(goal)) => {
                dropped.insert(goal);
            }
            // More than one family could be at fault: search with only the guard goals (or
            // only the condition goals), as that family's own search would first.
            (true, _, _) => {
                let (alone, _) = requires::augment(&quiet, requires::Form::UniqueCause, base);
                covered.searches += 1;
                match crate::cover_actions(&alone, options).1 {
                    Some(_) => guards_defined = true,
                    None => guard_form = requires::Form::ShortCircuit,
                }
            }
            (false, true, _) => {
                let (alone, _) = conditions::augment(&quiet, conditions::Form::UniqueCause, base);
                covered.searches += 1;
                match crate::cover_actions(&alone, options).1 {
                    Some(_) => rows_defined = true,
                    None => condition_form = conditions::Form::Masking,
                }
            }
            (false, false, None) => {
                return (report, Some(apart(program, options, families, covered)));
            }
        }
    };
    let (complete, depth, constrained) = (found.complete, found.depth, found.constrained);
    let mut reached: HashMap<ActionId, Vec<State>> = found.witnesses.iter().cloned().collect();
    covered.guards =
        guards.map(|g| requires::finish(g, guard_form, &mut reached, complete, depth, constrained));
    covered.conditions = rows.map(|planned| {
        planned
            .into_iter()
            .map(|p| conditions::decide(p, condition_form, &reached, complete, depth, constrained))
            .collect()
    });
    covered.writes = writes.map(|g| writes::finish(g, &dropped, &mut reached, &found));
    covered.values = values
        .or_else(|| want(Family::Values).then(Vec::new))
        .map(|g| values::finish(g, &mut reached, &found));
    (report, Some(covered))
}

/// The goal action an error stopped the search in: the last step of its trace, or the
/// action its message names.
fn culprit(program: &Program, report: &Report, base: usize) -> Option<ActionId> {
    let crate::report::Outcome::Error { message, trace, .. } = &report.outcome else {
        return None;
    };
    if let Some(last) = trace.last().and_then(|s| s.action)
        && last.index() >= base
    {
        return Some(last);
    }
    // The longest name the message holds, so `a@1` doesn't stand in for `a@10`.
    program
        .actions
        .iter()
        .enumerate()
        .skip(base)
        .filter(|(_, a)| message.contains(a.name.as_str()))
        .max_by_key(|(_, a)| a.name.len())
        .map(|(i, _)| ActionId(i as u32))
}

/// Each family's own search, for when their goals together stop the combined search.
fn apart(
    program: &Program,
    options: &Options,
    families: &[Family],
    mut covered: Covered,
) -> Covered {
    for family in families {
        match family {
            Family::Actions => {}
            Family::Guards => {
                if let (_, Some((_, goals))) = requires::cover_requires(program, options) {
                    covered.guards = Some(goals);
                }
                covered.searches += 2;
            }
            Family::Conditions => {
                if let (_, Some((_, decisions))) = conditions::cover_conditions(program, options) {
                    covered.conditions = Some(decisions);
                }
                covered.searches += 2;
            }
            Family::Writes => {
                if let (_, Some((_, goals))) = writes::cover_writes(program, options) {
                    covered.writes = Some(goals);
                }
                covered.searches += 2;
            }
            Family::Values => {
                if let (_, Some((_, goals))) = values::cover_values(program, options) {
                    covered.values = Some(goals);
                }
                covered.searches += 2;
            }
        }
    }
    covered
}
