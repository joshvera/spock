//! What a trace check's invariant or step-property violation means for the model (RFD0008,
//! what a trace checks): a run that matches a model whose `spock check` passed left the
//! bounds that check explored. Where the model has constraints, this finds the first state
//! of the violating behavior outside them.

use serde::Serialize;
use spock_engine::trace::{Matched, Outcome};
use spock_ir::Program;

/// Where a violating behavior left the model's checked bounds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Bounds {
    /// The constraint or step constraint the behavior first breaks, at `state`. None when it
    /// breaks none (or the model has none): then constants or an incomplete search are left.
    pub constraint: Option<String>,
    /// The state of the reported behavior, from 0, that breaks it, or the state after the
    /// step that breaks a step constraint.
    pub state: Option<usize>,
}

impl Bounds {
    /// The bounds an invariant or step-property violation left, or None for any other
    /// outcome and for a violation by an initial state, which no bound of `spock check`
    /// leaves out: its constants differ, or the check didn't pass.
    pub fn of(program: &Program, outcome: &Outcome) -> Option<Bounds> {
        let behavior = match outcome {
            Outcome::InvariantViolated { behavior, .. }
            | Outcome::PropertyViolated { behavior, .. } => behavior,
            _ => return None,
        };
        if behavior.len() <= 1 {
            return None;
        }
        let (constraint, state) = match first_outside(program, behavior) {
            Some((name, state)) => (Some(name), Some(state)),
            None => (None, None),
        };
        Some(Bounds { constraint, state })
    }
}

/// The first constraint `behavior` breaks, and the state where: the behavior checked as a
/// trace against the model with its constraints as its only invariants and step properties,
/// every step logged.
fn first_outside(program: &Program, behavior: &[Matched]) -> Option<(String, usize)> {
    let model = &program.model;
    if model.constraints.is_empty() && model.step_constraints.is_empty() {
        return None;
    }
    let mut bounded = program.clone();
    let model = &mut bounded.model;
    model.invariants = std::mem::take(&mut model.constraints);
    model.step_properties = std::mem::take(&mut model.step_constraints);
    model.properties.clear();
    model.hidden.clear();
    model.log = None;
    let states: Vec<_> = behavior.iter().map(|m| m.state.clone()).collect();
    let lines = crate::json::trace_json(&bounded, &states);
    let text: String = lines
        .as_array()
        .expect("a trace is an array")
        .iter()
        .map(|line| format!("{line}\n"))
        .collect();
    let trace = spock_types::trace(&bounded, "<behavior>", &text).ok()?;
    let options = spock_engine::trace::Options::default();
    match spock_engine::validate(&bounded, &trace, &options).outcome {
        Outcome::InvariantViolated { name, at, .. }
        | Outcome::PropertyViolated { name, at, .. } => Some((name, at)),
        _ => None,
    }
}
