//! `dead-arm`: an arm of a decision in `next` (or a function it calls) that no reachable state
//! takes, from `spock check --arms --json` (`docs/design/arms.md`).
//!
//! An arm is reported only after a complete search of the linted model. Small models switch
//! behavior off on purpose (`const FORWARD = false;`), so an arm another model takes is
//! configuration, not a bug: the file's other models are searched too, each within the same
//! budget, and an arm any of them takes is a note naming that model. So is an arm of a
//! decision that reads nothing but constants. The rest, dead in every model searched, are
//! warnings: code the spec can never run, whatever the model.

use std::collections::{BTreeSet, HashSet};

use serde_json::Value;
use spock_ir::Program;
use spock_report::json::Location;

use crate::lint_cmd::Lint;

/// An arm's key across models: the decision's place and the arm's index. Ids digest the
/// model, so they differ between models.
type Key = (String, u64, u64, u64);

fn key(arm: &Value) -> Key {
    let at = &arm["at"];
    (
        at["file"].as_str().unwrap_or_default().to_string(),
        at["line"].as_u64().unwrap_or(0),
        at["column"].as_u64().unwrap_or(0),
        arm["arm"].as_u64().unwrap_or(0),
    )
}

/// `spock check --arms --json` on `model`, as its own process, or `None` if it gave no arms.
fn arms(spec: &str, model: &str, budget: u64) -> Option<Vec<Value>> {
    let output = std::env::current_exe().ok().and_then(|exe| {
        std::process::Command::new(exe)
            .args(["check", spec, "--model", model, "--arms", "--json", "--no-cache"])
            .args(["--max-distinct", &budget.to_string()])
            .output()
            .ok()
    })?;
    let report: Value = serde_json::from_slice(&output.stdout).ok()?;
    report["arms"].as_array().cloned()
}

pub(crate) fn lints(spec: &str, source: &str, program: &Program, budget: u64) -> Vec<Lint> {
    let model = &program.model.name;
    let Some(found) = arms(spec, model, budget) else { return Vec::new() };
    let dead: Vec<&Value> = found
        .iter()
        .filter(|a| {
            matches!(a["status"].as_str(), Some("unreachable" | "unreachable_within_constraints"))
        })
        .collect();
    if dead.is_empty() {
        return Vec::new();
    }
    let others: Vec<String> = spock_syntax::parse(source)
        .map(|f| spock_types::models(&f))
        .unwrap_or_default()
        .into_iter()
        .filter(|m| m != model)
        .collect();
    let taken: Vec<(String, HashSet<Key>)> = others
        .iter()
        .filter_map(|m| {
            let arms = arms(spec, m, budget)?;
            let keys = arms.iter().filter(|a| a["status"] == "taken").map(key).collect();
            Some((m.clone(), keys))
        })
        .collect();
    let consts: BTreeSet<&str> = program.consts.iter().map(|k| k.name.as_str()).collect();
    dead.into_iter()
        .map(|arm| {
            let elsewhere = taken.iter().find(|(_, keys)| keys.contains(&key(arm)));
            dead_arm(arm, elsewhere.map(|(m, _)| m.as_str()), reads_only(arm, &consts))
        })
        .collect()
}

/// Whether the decision's text names nothing but the model's constants (and literals).
fn reads_only(arm: &Value, consts: &BTreeSet<&str>) -> bool {
    let text = arm["decision"].as_str().unwrap_or_default();
    let words: Vec<&str> = text
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| w.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_'))
        .collect();
    !words.is_empty() && words.iter().all(|w| consts.contains(w) || matches!(*w, "true" | "false"))
}

fn dead_arm(arm: &Value, taken_in: Option<&str>, constant: bool) -> Lint {
    let at = &arm["at"];
    let location = at["file"].as_str().map(|file| Location {
        file: file.to_string(),
        line: at["line"].as_u64().unwrap_or(0) as usize,
        column: at["column"].as_u64().unwrap_or(0) as usize,
    });
    let decision = arm["decision"].as_str().unwrap_or("?");
    let decision = decision.split_whitespace().collect::<Vec<_>>().join(" ");
    let which = match (arm["kind"].as_str(), arm["arm"].as_u64()) {
        (Some("if"), Some(0)) => "the `then` arm".to_string(),
        (Some("if"), _) => "the `else` arm".to_string(),
        (_, Some(i)) => format!("arm {} of {}", i + 1, arm["of"]),
        _ => "arm".to_string(),
    };
    let within = if arm["status"] == "unreachable_within_constraints" {
        " within the model's constraints"
    } else {
        ""
    };
    let verify = format!(
        "`spock check --arms` lists {which} of `{decision}` as `taken`, or the lint no \
         longer reports it"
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
        let on = |text: &str| reads_only(&serde_json::json!({ "decision": text }), &consts);
        assert!(on("FORWARD"));
        assert!(on("MAX > 0 && !FORWARD"));
        assert!(on("FORWARD == true"));
        assert!(!on("r.leader"));
        assert!(!on("MAX > self.x"));
        assert!(!on("0 < 1"));
    }
}
