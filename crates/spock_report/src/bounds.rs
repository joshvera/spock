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
    /// The constraint or step constraint the behavior first breaks, at `state`, before the
    /// violating state. None when it breaks none there (or the model has none): then the
    /// check failed too, or constants, symmetry or an incomplete search are left.
    pub constraint: Option<String>,
    /// The state of the reported behavior, from 0, that breaks it, or the state after the
    /// step that breaks a step constraint.
    pub state: Option<usize>,
}

impl Bounds {
    /// The bounds an invariant or step-property violation left, or None for any other
    /// outcome and for a violation by an initial state, which no bound of `spock check`
    /// leaves out, and when re-checking the behavior against the constraints fails.
    pub fn of(program: &Program, outcome: &Outcome) -> Option<Bounds> {
        let behavior = match outcome {
            Outcome::InvariantViolated { behavior, .. }
            | Outcome::PropertyViolated { behavior, .. } => behavior,
            _ => return None,
        };
        if behavior.len() <= 1 {
            return None;
        }
        // `spock check` checks a state outside its constraints, and explores none after it:
        // only a breach before the violating state hid the violation from it. A re-check
        // that fails says nothing either way, so the report says nothing of bounds.
        let violating = behavior.len() - 1;
        let (constraint, state) = match first_outside(program, behavior).ok()? {
            Some((name, state)) if state < violating => (Some(name), Some(state)),
            _ => (None, None),
        };
        Some(Bounds { constraint, state })
    }
}

/// The first constraint `behavior` breaks, and the state where, or None: the behavior
/// checked as a trace against the model with its constraints as its only invariants and step
/// properties, every step logged. An error when that check can't read or match the behavior.
fn first_outside(program: &Program, behavior: &[Matched]) -> Result<Option<(String, usize)>, ()> {
    let model = &program.model;
    if model.constraints.is_empty() && model.step_constraints.is_empty() {
        return Ok(None);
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
    let Ok(trace) = spock_types::trace(&bounded, "<behavior>", &text) else {
        debug_assert!(false, "a reported behavior reads back as a trace: {text}");
        return Err(());
    };
    let options = spock_engine::trace::Options::default();
    match spock_engine::validate(&bounded, &trace, &options).outcome {
        Outcome::InvariantViolated { name, at, .. }
        | Outcome::PropertyViolated { name, at, .. } => Ok(Some((name, at))),
        Outcome::Matches { .. } => Ok(None),
        // A constraint that errors on a state past the bounds: `spock check` errors there
        // too, and nothing is said of bounds.
        Outcome::Error { .. } => Err(()),
        // A behavior of the model is one of the bounded model's: a bug, which debug builds
        // (the tests) stop on, and a release says nothing of bounds about.
        outcome @ Outcome::Diverges { .. } => {
            debug_assert!(false, "a reported behavior is one of the bounded model's: {outcome:?}");
            Err(())
        }
    }
}
