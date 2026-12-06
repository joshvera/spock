//! Every goal family of `spock check --cover` in one search (RFD0016).
//!
//! Each family (guards, condition rows, writes) is a transform of the program that
//! adds goal actions, each a stutter, and binds them in `next` beside the action they're
//! about. Stutters add no states, so the goals of every family fit in one program whose
//! states are the model's: one breadth-first search finds a shortest witness for each, where
//! a search per family would explore the same states once per family.
//!
//! The model's own answer comes from a search of the model as written, as `--cover actions`
//! gives it; the goals come from a second search of a copy that checks nothing. Each goal is
//! in `Builtin::Defined`: where it is undefined (a negated require that makes the rest of its
//! action fail, a wrong write with no value) it is only not met, so no goal can stop the
//! search, and every goal is the one the family asks for. Guards search their unique-cause and
//! short-circuit goals together, and condition rows their unique-cause and masking rows; each
//! goal's report takes the witness its family prefers.

use std::collections::HashMap;

use spock_ir::{ActionId, Program};

use crate::conditions::{self, Decision};
use crate::report::{Coverage, Options, Report, State};
use crate::requires::{self, RequireGoal};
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
}

/// What the search found for each family asked for.
#[derive(Debug, Clone, Default)]
pub struct Covered {
    pub actions: Coverage,
    pub guards: Option<Vec<RequireGoal>>,
    pub conditions: Option<Vec<Decision>>,
    pub writes: Option<Vec<WriteGoal>>,
    /// The goals a cap kept out, so none is left out silently.
    pub truncated: Vec<Truncated>,
    /// How many state-space searches it took: 1 for actions alone, 2 when the goals fit in
    /// one search, more when a family needed its own.
    pub searches: u32,
}

/// Goals a cap kept out of a family.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Truncated {
    /// An action with more wrong versions of its writes than
    /// [`crate::writes::MAX_PER_ACTION`]: the first `cap` are goals, `left_out` more aren't.
    Writes { action: ActionId, cap: usize, left_out: usize },
    /// A decision with more conditions than [`crate::conditions::MAX_ALL_ROWS`]: only its
    /// N+1 rows (and MUMCUT's points) are goals, not every row.
    Rows { action: ActionId, index: u32, part: Option<u32>, conditions: usize, cap: usize },
}

/// The model's answer, and each family's goals with their witnesses. The report is the
/// goals' search's when it fails (a limit, or an error outside any goal), with no coverage.
pub fn cover(
    program: &Program,
    options: &Options,
    families: &[Family],
) -> (Report, Option<Covered>) {
    let (report, coverage) = crate::cover_actions(program, options);
    let Some(actions) = coverage else { return (report, None) };
    let want = |f: Family| families.contains(&f);
    let mut covered = Covered { actions, searches: 1, ..Covered::default() };
    if !(want(Family::Guards) || want(Family::Conditions) || want(Family::Writes)) {
        return (report, Some(covered));
    }
    let mut augmented = program.clone();
    let model = &mut augmented.model;
    model.invariants.clear();
    model.step_properties.clear();
    model.properties.clear();
    model.fairness.clear();
    let base = augmented.actions.len();
    let mut guards = None;
    if want(Family::Guards) {
        let (p, goals) = requires::augment(&augmented, base);
        augmented = p;
        guards = Some(goals);
    }
    let mut rows = None;
    if want(Family::Conditions) {
        let (p, unique) = conditions::augment(&augmented, conditions::Form::UniqueCause, base);
        let (p, masking) = conditions::augment(&p, conditions::Form::Masking, base);
        augmented = p;
        rows = Some((unique, masking));
    }
    let mut writes = None;
    if want(Family::Writes) {
        let (mut p, goals, left_out) = writes::augment(&augmented, base);
        covered.truncated.extend(left_out.into_iter().map(|(action, left_out)| {
            Truncated::Writes { action, cap: writes::MAX_PER_ACTION, left_out }
        }));
        let next = p.model.next.index();
        let mut body = p.actions[next].body.clone();
        writes::bind_goals(&mut body, &goals.iter().collect::<Vec<_>>());
        p.actions[next].body = body;
        augmented = p;
        writes = Some(goals);
    }
    // No family has a goal: nothing for a second search to find.
    let found = if augmented.actions.len() == base {
        Coverage { witnesses: Vec::new(), ..covered.actions.clone() }
    } else {
        let (searched, found) = crate::cover_actions(&augmented, options);
        covered.searches += 1;
        match found {
            Some(found) => found,
            None => return (searched, None),
        }
    };
    let mut reached: HashMap<ActionId, Vec<State>> = found.witnesses.iter().cloned().collect();
    covered.guards = guards.map(|g| requires::finish(g, &mut reached, &found));
    covered.conditions = rows.map(|(unique, masking)| {
        let (complete, depth, constrained) = (found.complete, found.depth, found.constrained);
        let decide = |p, form| conditions::decide(p, form, &reached, complete, depth, constrained);
        let mut masking: Vec<Option<conditions::Planned>> = masking.into_iter().map(Some).collect();
        unique
            .into_iter()
            .map(|u| {
                let other = masking.iter_mut().find(|m| m.as_ref().is_some_and(|m| m.same(&u)));
                let unique = decide(u, conditions::Form::UniqueCause);
                // The masking rows, where a condition the short circuit skips made a
                // unique-cause row undefined, when they show more conditions deciding alone.
                // Only after a complete search: a search the budget stopped may not have
                // reached the unique-cause rows yet, and a larger budget must only add cases.
                match other.and_then(Option::take) {
                    Some(m) if complete => {
                        let masked = decide(m, conditions::Form::Masking);
                        if masked.paired() > unique.paired() { masked } else { unique }
                    }
                    _ => unique,
                }
            })
            .collect()
    });
    for d in covered.conditions.iter().flatten() {
        if d.conditions.len() > conditions::MAX_ALL_ROWS {
            covered.truncated.push(Truncated::Rows {
                action: d.action,
                index: d.index,
                part: d.part,
                conditions: d.conditions.len(),
                cap: conditions::MAX_ALL_ROWS,
            });
        }
    }
    covered.writes = writes.map(|g| writes::finish(g, &mut reached, &found));
    (report, Some(covered))
}
