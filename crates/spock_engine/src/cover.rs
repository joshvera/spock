//! Discovery and coverage for model-derived implementation tests (RFD0016).
//! Based on Josh Vera's guard and write transforms. Each family uses the existing
//! checker; no predicted state is an implementation input.
use std::collections::HashMap;

use spock_ir::{ActionId, Program};

use crate::{
    Coverage, Options, Report,
    requires::{self, RequireGoal},
    writes::{self, Truncated, WriteGoal},
};

pub use crate::writes::WriteExplanation;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Family {
    Actions,
    Guards,
    Writes,
}

/// A goal search failed, independently of the original model's own check.
#[derive(Debug)]
pub struct Failure {
    pub family: Family,
    pub report: Report,
}

#[derive(Debug, Default)]
pub struct Covered {
    pub actions: Coverage,
    pub guards: Option<Vec<RequireGoal>>,
    pub writes: Option<Vec<WriteGoal>>,
    pub truncated: Vec<Truncated>,
    pub failures: Vec<Failure>,
    /// Synthetic stuttering probes cannot honor arbitrary step constraints.
    pub unsupported: Vec<Family>,
    /// Step names not represented by a directly bound self-method probe.
    pub unsupported_actions: Vec<ActionId>,
}

/// Witness-free structural discovery. Missing witnesses here are not search results.
pub fn plan(program: &Program, families: &[Family]) -> Covered {
    // Hidden steps remain opportunities, though callers must not present them as drivable.
    // Ordinary state-space checking ignores visibility; only trace capture uses it.
    let mut visible = program.clone();
    visible.model.hidden.clear();
    let names = crate::trace::step_actions(&visible);
    let actions = Coverage {
        unreachable: visible
            .actions
            .iter()
            .enumerate()
            .filter(|(_, a)| names.contains(&a.name))
            .map(|(i, _)| ActionId(i as u32))
            .collect(),
        constrained: !program.model.constraints.is_empty()
            || !program.model.step_constraints.is_empty(),
        ..Coverage::default()
    };
    let mut bound = Vec::new();
    requires::reachable_binds(&visible, &mut bound);
    let unsupported_actions = actions
        .unreachable
        .iter()
        .copied()
        .filter(|id| {
            let a = &visible.actions[id.index()];
            !bound.contains(id)
                || a.params == 0
                || !a.locals.first().is_some_and(|l| {
                    l.name == "self" && *visible.ty(l.ty) == spock_ir::Type::Def(visible.state)
                })
        })
        .collect();
    let mut planned = Covered { actions, unsupported_actions, ..Covered::default() };
    let base = visible.actions.len();
    let mut reached = HashMap::new();
    if families.contains(&Family::Guards) {
        let (_, goals) = requires::augment(&visible, requires::Form::UniqueCause, base);
        planned.guards = Some(requires::finish(
            goals,
            requires::Form::UniqueCause,
            &mut reached,
            false,
            0,
            planned.actions.constrained,
        ));
    }
    if families.contains(&Family::Writes) {
        let (_, goals, truncated) = writes::augment(&visible, base);
        planned.writes =
            Some(writes::finish(goals, &HashMap::new(), &mut reached, None, &planned.actions));
        planned.truncated = truncated;
    }
    planned
}

/// Check the original model, then search each requested probe family separately.
/// Family failures retain the original report and planned inventory, not false successes.
pub fn cover(
    program: &Program,
    options: &Options,
    families: &[Family],
) -> (Report, Option<Covered>) {
    let (report, actions) = crate::cover_actions(program, options);
    let Some(actions) = actions else { return (report, None) };
    let mut visible = program.clone();
    visible.model.hidden.clear();
    let mut covered = Covered { actions, ..Covered::default() };
    if !program.model.step_constraints.is_empty() {
        covered.unsupported = families.iter().copied().filter(|f| *f != Family::Actions).collect();
        return (report, Some(covered));
    }
    if families.contains(&Family::Guards) {
        match requires::cover_requires(&visible, options) {
            (_, Some((_, goals))) => covered.guards = Some(goals),
            (report, None) => covered.failures.push(Failure { family: Family::Guards, report }),
        }
    }
    if families.contains(&Family::Writes) {
        match writes::cover_writes(&visible, options) {
            (_, Some(writes)) => {
                covered.writes = Some(writes.goals);
                covered.truncated = writes.truncated;
            }
            (report, None) => covered.failures.push(Failure { family: Family::Writes, report }),
        }
    }
    (report, Some(covered))
}
