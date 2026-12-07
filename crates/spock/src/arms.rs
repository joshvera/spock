//! `spock check --arms`, `spock walk --arms` and `spock trace --arms`: each arm of the model's decisions (an `if`
//! that isn't a `require`, a `match`) and whether the search or the walk took it. An arm is a
//! place in the source: one in a function inlined in several places is one arm. Its `id`
//! digests the model, the decision's syntax tree and the arm's index (`cases.rs`), so layout
//! keeps it. A report of reach, not a test: an arm taken is not an arm whose effect a test
//! observes.

use serde_json::{Value, json};
use spock_engine::{Arm, ArmKind};
use spock_report::Sources;

use crate::{cases, require_text, span_location};

/// What an arm no step took means, from how the run ended.
#[derive(Clone, Copy)]
pub(crate) enum Untaken {
    /// The search was complete: no reachable state takes it.
    Unreachable,
    /// The search was complete, but the constraints bound it: no state within them takes it.
    UnreachableWithinConstraints,
    /// The budget, or a violation, stopped the search first.
    NotReached,
    /// A walk: no state it visited had a step that took it.
    NotWalked,
    /// A trace: no step from any state the run could have been in took it.
    NotTaken,
}

impl Untaken {
    fn name(self) -> &'static str {
        match self {
            Untaken::Unreachable => "unreachable",
            Untaken::UnreachableWithinConstraints => "unreachable_within_constraints",
            Untaken::NotReached => "not_reached",
            Untaken::NotWalked => "not_walked",
            Untaken::NotTaken => "not_taken",
        }
    }
}

/// The arms as JSON entries, in code order: `{id, kind, decision, arm, of, at, status}`.
pub(crate) fn entries(sources: &Sources, arms: &[(Arm, bool)], untaken: Untaken) -> Vec<Value> {
    let mut entries: Vec<Value> = arms
        .iter()
        .map(|(arm, taken)| {
            json!({
                "kind": match arm.kind { ArmKind::If => "if", ArmKind::Match => "match" },
                "decision": require_text(sources, arm.decision),
                "arm": arm.index,
                "of": arm.of,
                "at": span_location(sources, arm.decision),
                "status": if *taken { "taken" } else { untaken.name() },
            })
        })
        .collect();
    let model = &sources.program.model.name;
    let ids = cases::ids(model, &json!({ "arms": entries })).unwrap_or_default();
    for (e, id) in entries.iter_mut().zip(ids) {
        e["id"] = id.into();
    }
    entries
}

/// One line of totals, then a line for each arm not taken.
pub(crate) fn text(entries: &[Value]) -> String {
    let taken = entries.iter().filter(|e| e["status"] == "taken").count();
    let mut out = format!("arms: {taken} of {} taken\n", entries.len());
    for e in entries.iter().filter(|e| e["status"] != "taken") {
        let at = &e["at"];
        out.push_str(&format!(
            "  {} {}:{}:{} {} `{}` arm {} of {}\n",
            e["status"].as_str().unwrap_or("?"),
            at["file"].as_str().unwrap_or("?"),
            at["line"],
            at["column"],
            e["kind"].as_str().unwrap_or("?"),
            e["decision"].as_str().unwrap_or("?"),
            e["arm"],
            e["of"],
        ));
    }
    out
}
