//! `dead-arm`: an arm of a decision in `next` (or a function it calls) that no reachable state
//! takes, via `spock_engine::check_arms`.
//!
//! Adapted from Josh Vera's `lint_arms.rs` in `joshvera/vrai` (MIT).
//!
//! An arm is reported only after a complete search of the linted model. Small models switch
//! behavior off on purpose (`const FORWARD = false;`), so an arm another model takes is
//! configuration, not a bug: the file's other models are searched too, each within the same
//! budget, and an arm any of them takes is a note naming that model. So is an arm of a
//! decision that reads nothing but constants. The rest, dead in every model searched, are
//! warnings: code the spec can never run, whatever the model.

use std::collections::{BTreeSet, HashSet};

use spock_engine::{Arm, ArmKind, Options, Outcome};
use spock_ir::Program;
use spock_report::json::Location;

use crate::{Lint, span_location, span_text};

/// An arm's key across models: the decision's place (file, line, column) and the arm's index.
type Key = (String, usize, usize, u32);

fn arm_key(spec: &str, source: &str, program: &Program, arm: &Arm) -> Option<Key> {
    let loc = span_location(spec, source, program, arm.decision)?;
    Some((loc.file, loc.line, loc.column, arm.index))
}

pub(crate) fn lints(
    spec: &str,
    source: &str,
    program: &Program,
    budget: u64,
    root: Option<&std::path::Path>,
) -> Vec<Lint> {
    let options = Options { max_distinct: Some(budget), ..Options::exact() };
    let (report, found) = spock_engine::check_arms(program, &options);
    // Only report dead arms after a complete, clean search.
    if report.outcome != Outcome::Ok || report.distinct >= budget {
        return Vec::new();
    }
    let constrained =
        !program.model.constraints.is_empty() || !program.model.step_constraints.is_empty();
    let dead: Vec<Arm> =
        found.into_iter().filter_map(|(arm, taken)| (!taken).then_some(arm)).collect();
    if dead.is_empty() {
        return Vec::new();
    }
    let model = &program.model.name;
    let others: Vec<String> = spock_syntax::parse(source)
        .map(|f| spock_types::models(&f))
        .unwrap_or_default()
        .into_iter()
        .filter(|m| m != model)
        .collect();
    let taken: Vec<(String, HashSet<Key>)> = others
        .iter()
        .filter_map(|m| {
            let mut other = crate::load_sibling(spec, source, m, root)?;
            // Strip invariants/properties/deadlock so negative-test (`expect = invariant(...)`)
            // sibling models explore all reachable arms under their constants.
            other.model.invariants.clear();
            other.model.inductive.clear();
            other.model.step_properties.clear();
            other.model.properties.clear();
            other.model.deadlock = false;
            let (_, arms) = spock_engine::check_arms(&other, &options);
            let keys: HashSet<Key> = arms
                .into_iter()
                .filter_map(|(arm, hit)| hit.then(|| arm_key(spec, source, &other, &arm)).flatten())
                .collect();
            Some((m.clone(), keys))
        })
        .collect();
    let consts: BTreeSet<&str> = program.consts.iter().map(|k| k.name.as_str()).collect();
    dead.into_iter()
        .map(|arm| {
            let key = arm_key(spec, source, program, &arm);
            let elsewhere = key
                .as_ref()
                .and_then(|k| taken.iter().find(|(_, keys)| keys.contains(k)))
                .map(|(m, _)| m.as_str());
            let decision =
                span_text(spec, source, program, arm.decision).unwrap_or_else(|| "?".to_string());
            let location = span_location(spec, source, program, arm.decision);
            let constant = reads_only(&decision, &consts);
            dead_arm(arm, &decision, location, constrained, elsewhere, constant)
        })
        .collect()
}

/// Whether the decision's text names nothing but the model's constants (and literals).
fn reads_only(text: &str, consts: &BTreeSet<&str>) -> bool {
    let words: Vec<&str> = text
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| w.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_'))
        .collect();
    !words.is_empty() && words.iter().all(|w| consts.contains(w) || matches!(*w, "true" | "false"))
}

fn dead_arm(
    arm: Arm,
    decision: &str,
    location: Option<Location>,
    constrained: bool,
    taken_in: Option<&str>,
    constant: bool,
) -> Lint {
    let decision = decision.split_whitespace().collect::<Vec<_>>().join(" ");
    let which = match (arm.kind, arm.index) {
        (ArmKind::If, 0) => "the `then` arm".to_string(),
        (ArmKind::If, _) => "the `else` arm".to_string(),
        (ArmKind::Match, i) => format!("arm {} of {}", i + 1, arm.of),
    };
    let within = if constrained { " within the model's constraints" } else { "" };
    let verify = format!(
        "`spock lint` no longer reports {which} of `{decision}` once a reachable state takes it"
    );
    if taken_in.is_some() || constant {
        let why = match taken_in {
            Some(m) => format!("model {m} takes it"),
            None => "the decision reads only constants".to_string(),
        };
        return Lint {
            code: "dead-arm",
            severity: "note",
            class: "configuration",
            message: format!(
                "{which} of `{decision}` is never taken in this model{within}, but {why}: \
                 this model's settings switch it off"
            ),
            location,
            span: Some(arm.decision),
            fix: "nothing, if this model is meant to leave it out; otherwise change the \
                  model's constants"
                .into(),
            verify,
            breaks: Vec::new(),
            measured: None,
        };
    }
    Lint {
        code: "dead-arm",
        severity: "warning",
        class: "spec-bug",
        message: format!(
            "{which} of `{decision}` is never taken: no reachable state{within} of this \
             model, nor of the file's other models searched within the same budget, goes \
             through it, so the code there never runs and its implementation goes untested"
        ),
        location,
        span: Some(arm.decision),
        fix: "find what keeps the decision one way (an input `next` never offers, a value \
              that can't arise) and widen the model, or remove the arm if it can't happen"
            .into(),
        verify,
        breaks: Vec::new(),
        measured: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decision_on_constants_alone_reads_only_constants() {
        let consts: BTreeSet<&str> = ["FORWARD", "MAX"].into_iter().collect();
        assert!(reads_only("FORWARD", &consts));
        assert!(reads_only("MAX > 0 && !FORWARD", &consts));
        assert!(reads_only("FORWARD == true", &consts));
        assert!(!reads_only("r.leader", &consts));
        assert!(!reads_only("MAX > self.x", &consts));
        assert!(!reads_only("0 < 1", &consts));
    }
}
