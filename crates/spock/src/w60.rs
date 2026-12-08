//! The default walk's weights, W60 (eval 3c's A verdict, testbed `eval/RULE.md` item 4).
//!
//! Derived once per model from the clean spec, with walks that only calibrate:
//!
//! 1. 100 uniform walks of up to 60 steps, seeds 1000 to 1099.
//! 2. **inverse**: an action taken in a fraction p of all steps weighs `min(12, ceil(p_max /
//!    p))`; an action never taken weighs 12.
//! 3. **iterated**: the same formula applied 3 times, each round measuring p on the previous
//!    round's weighted walks.
//! 4. **goal path**: weight 12 on every action of the search's shortest behavior to each
//!    action that fewer than 10 of the uniform walks take, and 1 on the others.
//!
//! Each scheme, and uniform, walks seeds 1000 to 1099 again, and is scored over every goal any
//! of them reaches (each action, guard and write goal): the number of its walks that reach its
//! least-reached goal, then the total. The best score wins, ties going to the first of
//! uniform, inverse, iterated, goal path. Uniform winning means plain uniform walks.
//!
//! The eval's version is the testbed's `eval/reach.py`, which counts conditions goals too
//! (since removed) and runs each batch as a `spock check --cover --walk-seeds` call.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use spock_engine::Options;
use spock_engine::cover::{Covered, Family};
use spock_engine::requires::Form;
use spock_engine::walk::Walk;
use spock_ir::{ActionId, Program};

/// The calibration seeds; no walk a test takes uses them by default.
pub const SEEDS: std::ops::Range<u64> = 1000..1100;
/// The default walk's most steps.
pub const STEPS: u32 = 60;
/// The largest weight.
const CAP: u32 = 12;
/// Fewer uniform walks than this taking an action make it rare (goal path).
const RARE: usize = 10;

/// A W60 derivation.
#[derive(Debug, Clone)]
pub struct Derived {
    /// The winning scheme.
    pub scheme: &'static str,
    /// Its weights (empty for uniform).
    pub weights: Vec<(ActionId, u32)>,
    /// Each scheme's score: walks reaching the least-reached goal, and the total, over
    /// `goals` goals.
    pub scores: Vec<(&'static str, usize, usize)>,
    pub goals: usize,
}

/// A goal a walk reached.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Goal {
    Action(ActionId),
    Guard(ActionId, u32, Option<u32>),
    Write(ActionId, u32),
}

/// One calibration walk: the actions it took, in order, and the goals it reached.
struct Run {
    taken: Vec<ActionId>,
    reached: BTreeSet<Goal>,
}

fn batch(
    program: &Program,
    options: &Options,
    weights: &[(ActionId, u32)],
    short_circuit: &BTreeSet<Goal>,
) -> Result<Vec<Run>, String> {
    let walks: Vec<Walk> = SEEDS
        .map(|seed| Walk { seed, steps: STEPS, weights: weights.to_vec(), ..Default::default() })
        .collect();
    let runs: Mutex<Vec<Option<Run>>> = Mutex::new((0..walks.len()).map(|_| None).collect());
    let report = spock_engine::cover::cover_by_walks(
        program,
        options,
        &[Family::Guards, Family::Writes],
        false,
        &walks,
        &|i, _report, covered, walked| {
            let taken: Vec<ActionId> =
                walked.trace.iter().skip(1).filter_map(|s| s.action).collect();
            let mut reached: BTreeSet<Goal> = taken.iter().map(|a| Goal::Action(*a)).collect();
            if let Some(covered) = covered {
                reached.extend(goals_reached(&covered, short_circuit));
            }
            runs.lock().expect("the runs")[i] = Some(Run { taken, reached });
        },
    );
    let runs: Vec<Run> = runs.into_inner().expect("the runs").into_iter().flatten().collect();
    if runs.len() != walks.len() {
        return Err(format!(
            "{} of {} calibration walks ran: {:?}",
            runs.len(),
            walks.len(),
            report.outcome
        ));
    }
    Ok(runs)
}

/// The guard and write goals `covered` (one walk's) reached. A guard's short-circuit form
/// counts only where it is the family's goal: where the search found no unique-cause witness.
fn goals_reached(covered: &Covered, short_circuit: &BTreeSet<Goal>) -> Vec<Goal> {
    let mut out = Vec::new();
    for g in covered.guards.iter().flatten().filter(|g| g.witness.is_some()) {
        let goal = Goal::Guard(g.action, g.index, g.part);
        if g.form == Form::UniqueCause || short_circuit.contains(&goal) {
            out.push(goal);
        }
    }
    for w in covered.writes.iter().flatten().filter(|w| w.witness.is_some()) {
        out.push(Goal::Write(w.action, w.index));
    }
    out
}

/// `min(12, ceil(p_max / p))` per action from the steps the runs took; 12 where never taken.
fn inverse(actions: &[ActionId], runs: &[Run]) -> Vec<(ActionId, u32)> {
    let mut taken: BTreeMap<ActionId, usize> = actions.iter().map(|a| (*a, 0)).collect();
    for run in runs {
        for a in &run.taken {
            *taken.entry(*a).or_default() += 1;
        }
    }
    let most = taken.values().copied().max().unwrap_or(0);
    taken
        .into_iter()
        .map(|(a, n)| {
            let w = if n == 0 { CAP } else { most.div_ceil(n).min(CAP as usize) as u32 };
            (a, w)
        })
        .collect()
}

fn counts(runs: &[Run]) -> BTreeMap<Goal, usize> {
    let mut out = BTreeMap::new();
    for run in runs {
        for g in &run.reached {
            *out.entry(g.clone()).or_default() += 1;
        }
    }
    out
}

/// Derives the default walk's weights for `program`'s model.
pub fn derive(program: &Program, options: &Options) -> Result<Derived, String> {
    // The search's guard goals (which form each require's goal takes) and its shortest
    // behavior to each action.
    let (report, covered) = spock_engine::cover::cover(program, options, &[Family::Guards]);
    let covered = covered.ok_or_else(|| format!("the search failed: {:?}", report.outcome))?;
    let short_circuit: BTreeSet<Goal> = covered
        .guards
        .iter()
        .flatten()
        .filter(|g| g.form == Form::ShortCircuit)
        .map(|g| Goal::Guard(g.action, g.index, g.part))
        .collect();
    // The step actions: those the search takes, and those it found no step of.
    let actions: Vec<ActionId> = covered
        .actions
        .witnesses
        .iter()
        .map(|(a, _)| *a)
        .chain(covered.actions.unreachable.iter().copied())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let uniform = batch(program, options, &[], &short_circuit)?;
    let inv = inverse(&actions, &uniform);
    let inv_runs = batch(program, options, &inv, &short_circuit)?;
    let it2 = inverse(&actions, &inv_runs);
    let it2_runs = batch(program, options, &it2, &short_circuit)?;
    let it = inverse(&actions, &it2_runs);
    let it_runs = batch(program, options, &it, &short_circuit)?;

    let mut walks_with: BTreeMap<ActionId, usize> = actions.iter().map(|a| (*a, 0)).collect();
    for run in &uniform {
        for a in run.taken.iter().collect::<BTreeSet<_>>() {
            *walks_with.entry(*a).or_default() += 1;
        }
    }
    let mut gp: BTreeMap<ActionId, u32> = actions.iter().map(|a| (*a, 1)).collect();
    for (action, trace) in &covered.actions.witnesses {
        if walks_with.get(action).copied().unwrap_or(0) < RARE {
            for state in trace.iter().skip(1) {
                if let Some(a) = state.action {
                    gp.insert(a, CAP);
                }
            }
        }
    }
    let gp: Vec<(ActionId, u32)> = gp.into_iter().collect();
    let gp_runs = batch(program, options, &gp, &short_circuit)?;

    let per_scheme = [
        ("uniform", Vec::new(), counts(&uniform)),
        ("inverse", inv, counts(&inv_runs)),
        ("iterated", it, counts(&it_runs)),
        ("goal_path", gp, counts(&gp_runs)),
    ];
    let universe: BTreeSet<Goal> =
        per_scheme.iter().flat_map(|(_, _, c)| c.keys().cloned()).collect();
    let score = |c: &BTreeMap<Goal, usize>| {
        let vals: Vec<usize> = universe.iter().map(|g| c.get(g).copied().unwrap_or(0)).collect();
        (vals.iter().copied().min().unwrap_or(0), vals.iter().sum::<usize>())
    };
    let scores: Vec<(&'static str, usize, usize)> = per_scheme
        .iter()
        .map(|(n, _, c)| {
            let (min, sum) = score(c);
            (*n, min, sum)
        })
        .collect();
    // The first of the best: `max_by_key` keeps the last, so scan in reverse.
    let best = (0..per_scheme.len())
        .rev()
        .max_by_key(|&i| (scores[i].1, scores[i].2))
        .expect("four schemes");
    let (scheme, weights, _) = &per_scheme[best];
    let weights = if *scheme == "uniform" { Vec::new() } else { weights.clone() };
    Ok(Derived { scheme, weights, scores, goals: universe.len() })
}

/// The derivation as JSON: `{"scheme", "weights": {ACTION: N}, "scores": {...}, "goals"}`.
pub fn json(program: &Program, d: &Derived) -> serde_json::Value {
    let name = |id: ActionId| program.actions[id.index()].name.clone();
    let weights: serde_json::Map<String, serde_json::Value> =
        d.weights.iter().map(|(a, w)| (name(*a), (*w).into())).collect();
    let scores: serde_json::Map<String, serde_json::Value> = d
        .scores
        .iter()
        .map(|(n, min, sum)| ((*n).to_string(), serde_json::json!({"min": min, "sum": sum})))
        .collect();
    serde_json::json!({"scheme": d.scheme, "weights": weights, "scores": scores, "goals": d.goals})
}
