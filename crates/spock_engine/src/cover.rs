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
#[derive(Debug, Default)]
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
    /// The goals' search's report when it failed though the model's check passed: the
    /// families other than actions then have no goals.
    pub failure: Option<Report>,
    /// The families asked for that weren't searched, with why: under step constraints,
    /// condition and write goals, whose taken inputs' real steps aren't checked against the
    /// constraints yet (F0005). Guard goals are searched.
    pub unsupported: Vec<(Family, Unsupported)>,
}

/// Why a family wasn't searched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unsupported {
    /// The model has step constraints; the family's goals are stutters.
    StepConstraints,
}

impl Unsupported {
    /// The name in a JSON report.
    pub fn as_str(self) -> &'static str {
        match self {
            Unsupported::StepConstraints => "step_constraints",
        }
    }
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

/// The goal families' program: `program` with every requested family's goal actions bound
/// in `next`, and nothing to check. Shared by [`plan`] and [`cover`], so the goals a plan lists
/// are the goals a search looks for.
struct Augmented {
    program: Program,
    base: usize,
    guards: Option<Vec<requires::Goal>>,
    rows: Option<(Vec<conditions::Planned>, Vec<conditions::Planned>)>,
    writes: Option<Vec<writes::Goal>>,
    truncated: Vec<Truncated>,
}

fn augment(program: &Program, families: &[Family]) -> Augmented {
    let want = |f: Family| families.contains(&f);
    let mut augmented = program.clone();
    let model = &mut augmented.model;
    model.invariants.clear();
    model.step_properties.clear();
    model.properties.clear();
    model.fairness.clear();
    let base = augmented.actions.len();
    let mut out = Augmented {
        program: augmented,
        base,
        guards: None,
        rows: None,
        writes: None,
        truncated: Vec::new(),
    };
    if want(Family::Guards) {
        let (p, goals) = requires::augment(&out.program, base);
        out.program = p;
        out.guards = Some(goals);
    }
    if want(Family::Conditions) {
        let (p, unique) = conditions::augment(&out.program, conditions::Form::UniqueCause, base);
        let (p, masking) = conditions::augment(&p, conditions::Form::Masking, base);
        out.program = p;
        out.rows = Some((unique, masking));
    }
    if want(Family::Writes) {
        let (mut p, goals, left_out) = writes::augment(&out.program, base);
        out.truncated.extend(left_out.into_iter().map(|(action, left_out)| Truncated::Writes {
            action,
            cap: writes::MAX_PER_ACTION,
            left_out,
        }));
        let next = p.model.next.index();
        let mut body = p.actions[next].body.clone();
        writes::bind_goals(&mut body, &goals.iter().collect::<Vec<_>>());
        p.actions[next].body = body;
        out.program = p;
        out.writes = Some(goals);
    }
    out
}

/// Each family's goals from the witnesses `found` reached (none, for a [`plan`]).
/// `walked`: the goals come from one random walk ([`cover_by_walks`]), not a search.
fn finish(covered: &mut Covered, augmented: &Augmented, found: &Coverage, walked: bool) {
    let Augmented { guards, rows, writes, truncated, .. } = augmented;
    let (guards, rows, writes) = (guards.clone(), rows.clone(), writes.clone());
    covered.truncated.extend(truncated.iter().cloned());
    let mut reached: HashMap<ActionId, Vec<State>> = found.witnesses.iter().cloned().collect();
    covered.guards = guards.map(|g| requires::finish(g, &mut reached, found, walked));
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
    covered.writes = writes.map(|g| writes::finish(g, &mut reached, found));
}

/// Every goal the families of a [`cover`] would search for, without searching: the step
/// actions of `next` are all missing and no goal has a witness. A plan's missing witnesses
/// are not search results; its `actions.complete` is false and its depth 0.
pub fn plan(program: &Program, families: &[Family]) -> Covered {
    let names = crate::trace::step_actions(program);
    let constrained =
        !program.model.constraints.is_empty() || !program.model.step_constraints.is_empty();
    let actions = Coverage {
        unreachable: (0..program.actions.len())
            .map(|i| ActionId(i as u32))
            .filter(|id| names.contains(&program.actions[id.index()].name))
            .collect(),
        constrained,
        ..Coverage::default()
    };
    let mut covered = Covered { actions, ..Covered::default() };
    let augmented = augment(program, families);
    let found = Coverage { complete: false, depth: 0, ..covered.actions.clone() };
    finish(&mut covered, &augmented, &found, false);
    covered
}

/// The model's answer, and each family's goals with their witnesses. When the model's own
/// check fails there is no coverage. When it passes but the goals' search fails (a limit, or an
/// error outside any goal), the coverage has the actions and that search's report in
/// [`Covered::failure`], with no goals: the model's answer is never replaced by the goals'.
pub fn cover(
    program: &Program,
    options: &Options,
    families: &[Family],
) -> (Report, Option<Covered>) {
    let (report, coverage) = crate::cover_actions(program, options);
    let Some(actions) = coverage else { return (report, None) };
    let mut covered = Covered { actions, searches: 1, ..Covered::default() };
    let goals: Vec<Family> = families.iter().copied().filter(|f| *f != Family::Actions).collect();
    if goals.is_empty() {
        return (report, Some(covered));
    }
    // Under step constraints only guard goals are searched (F0005): a guard goal's input is
    // refused, so it takes no step to constrain, its prefix is a stored path, and its probe's
    // stutter is exempt as every stutter is. Condition rows and write goals whose input is
    // taken would need its real step checked against the constraints, which they don't do yet.
    let mut families = families.to_vec();
    if !program.model.step_constraints.is_empty() {
        let (kept, unsupported): (Vec<Family>, Vec<Family>) =
            goals.iter().partition(|f| **f == Family::Guards);
        covered.unsupported =
            unsupported.iter().map(|f| (*f, Unsupported::StepConstraints)).collect();
        if kept.is_empty() {
            return (report, Some(covered));
        }
        families.retain(|f| *f == Family::Actions || *f == Family::Guards);
    }
    let augmented = augment(program, &families);
    // No family has a goal: nothing for a second search to find.
    let found = if augmented.program.actions.len() == augmented.base {
        Coverage { witnesses: Vec::new(), ..covered.actions.clone() }
    } else {
        let (searched, found) = crate::cover_actions(&augmented.program, options);
        covered.searches += 1;
        match found {
            Some(found) => found,
            None => {
                covered.failure = Some(searched);
                return (report, Some(covered));
            }
        }
    };
    finish(&mut covered, &augmented, &found, false);
    (report, Some(covered))
}

/// What [`cover_by_walks`] hands each walk to: its index, report, coverage, and the walk.
pub type EachWalk<'a> = dyn Fn(usize, Report, Option<Covered>, &crate::walk::Walked) + Sync + 'a;

/// The goals each of many random walks reaches ([`crate::walk::Walk`]): `cover` with the
/// search replaced by each walk in turn. The families' goals are generated, and their program
/// compiled, once for every walk ([`crate::walks`]), so a walk costs only its own steps.
///
/// Each walk picks among the model's own actions only; a goal is reached when its goal action
/// has a successor at some state the walk passes, and its witness is the walk up to that
/// state, then the goal's step. An action is reached when the walk takes it. Nothing is
/// complete: a goal the walk misses is `budget_exhausted`, never unreachable.
///
/// `each` gets every walk as it ends, in order: its index in `walks`, the report and coverage
/// a run of that walk alone gives (no coverage when the walk was refused or has no state),
/// and the walk. A walk's answer doesn't depend on the others in the batch. The report
/// returned is the run's: the initial states' answer, or what stopped the run. Each walk's
/// report is a check of the states it took: an invariant, a type or a step property the walk
/// breaks is its outcome, and the walk stops there.
///
/// Without `witnesses`, each witness is only its last state (and the goal's step): every
/// goal's status is the same, and a walk doesn't copy its prefix once per goal it reached.
pub fn cover_by_walks(
    program: &Program,
    options: &Options,
    families: &[Family],
    witnesses: bool,
    walks: &[crate::walk::Walk],
    each: &EachWalk<'_>,
) -> Report {
    let goals: Vec<Family> = families.iter().copied().filter(|f| *f != Family::Actions).collect();
    let mut augmented = augment(program, &goals);
    // A walk takes only the model's own steps (`pick_below`), so the states it passes are
    // the model's and their checks apply: the walk checks them as the search would. Goal
    // steps are only noted, never taken, so no goal state is checked.
    let model = &mut augmented.program.model;
    model.invariants.clone_from(&program.model.invariants);
    model.step_properties.clone_from(&program.model.step_properties);
    let base = augmented.base;
    let picking: Vec<crate::walk::Walk> = walks
        .iter()
        .map(|walk| crate::walk::Walk {
            seed: walk.seed,
            steps: walk.steps,
            weights: walk.weights.clone(),
            pick_below: Some(base),
            ..Default::default()
        })
        .collect();
    let names = crate::trace::step_actions(program);
    // Where a witness ending at state `at` starts.
    let from = |at: usize| if witnesses { 0 } else { at };
    let covered = |walked: &crate::walk::Walked| {
        let mut witnesses: Vec<(ActionId, Vec<State>)> = Vec::new();
        for (i, st) in walked.trace.iter().enumerate().skip(1) {
            if let Some(a) = st.action
                && !witnesses.iter().any(|(w, _)| *w == a)
            {
                witnesses.push((a, walked.trace[from(i)..=i].to_vec()));
            }
        }
        let actions = Coverage {
            unreachable: (0..base)
                .map(|i| ActionId(i as u32))
                .filter(|id| names.contains(&program.actions[id.index()].name))
                .filter(|id| !witnesses.iter().any(|(w, _)| w == id))
                .collect(),
            witnesses: witnesses.clone(),
            complete: false,
            depth: 0,
            ..Coverage::default()
        };
        let mut found = actions.clone();
        for (goal, at, step) in &walked.goals {
            let mut trace = walked.trace[from(*at)..=*at].to_vec();
            trace.push(step.clone());
            found.witnesses.push((*goal, trace));
        }
        let mut covered = Covered { actions, searches: 1, ..Covered::default() };
        finish(&mut covered, &augmented, &found, true);
        covered
    };
    let batch = crate::walk::Walks {
        walks: &picking,
        each: &|i, report, walked| {
            let found =
                (walked.refused.is_none() && !walked.trace.is_empty()).then(|| covered(&walked));
            each(i, report, found, &walked);
        },
    };
    crate::walks(&augmented.program, options, &batch)
}

/// The actions a guard, condition or write goal can be about ([`requires::probeable`]). Another
/// step action of `next` gets action goals only.
pub fn probed(program: &Program) -> Vec<ActionId> {
    requires::guarded(program, program.actions.len())
}
