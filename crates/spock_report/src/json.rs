//! The reports `spock check --json` and `spock trace --json` print (RFD0003, The report).
//! Objects keep declared order: a state's fields are in the order the state struct declares
//! them.

use crate::{bounds::Bounds, show};
use std::collections::BTreeSet;

use serde::{Serialize, Serializer, ser::SerializeMap as _};
use spock_engine::{
    Ending, Outcome, Report, State, Value,
    trace::{self, Difference, Matched, Miss, Why},
};
use spock_ir::{Field, Program, Seen, Trace, Ty, Type, TypeDefKind, positional};
use spock_smt::{
    CtiReachability, DecodedState, Failure, ObligationKind, ProveOutcome, ProveReport,
    SymbolicOutcome, SymbolicReport, UnknownObligation,
};

/// Action, field, and stutter coverage observed on a conforming trace.
#[derive(Debug, Clone, Serialize)]
pub struct TraceCoverage {
    pub actions: Vec<String>,
    pub leaf_actions: Vec<String>,
    pub missing_actions: Vec<String>,
    pub observed_fields: Vec<String>,
    pub spec_fields: Vec<String>,
    pub missing_fields: Vec<String>,
    pub stutters: usize,
}

impl TraceCoverage {
    /// What `behavior`, a behavior of `program`'s model that matches `trace` or the events
    /// of it before the check stopped, covers: the actions its steps take, of those that can
    /// name a step, its stutters, and the fields of the state the events it matches saw.
    pub fn of(program: &Program, trace: &Trace, behavior: &[Matched]) -> TraceCoverage {
        let mut actions = BTreeSet::new();
        let mut stutters = 0usize;
        for (idx, step) in behavior.iter().enumerate() {
            if let Some(id) = step.state.action {
                actions.insert(program.actions[id.index()].name.clone());
            } else if idx > 0 {
                stutters += 1;
            }
        }
        let leaf_actions = spock_engine::trace::step_actions(program);
        let missing_actions =
            leaf_actions.iter().filter(|a| !actions.contains(*a)).cloned().collect();
        let spec_fields = state_field_paths(program);
        let mut observed = BTreeSet::new();
        let state_ty = program.tys.iter().position(|t| *t == Type::Def(program.state));
        if let Some(ty_idx) = state_ty {
            let state_ty = Ty(ty_idx as u32);
            // Derived fields (F0012) are observed over the state's observed type, whose fields
            // have the state's names.
            let derived = program.derived.as_ref().and_then(|d| d.observed(state_ty));
            let matched = behavior.iter().filter_map(|step| trace.events.get(step.event?));
            for ev in matched {
                collect_observed_paths(program, state_ty, "", &ev.state, &mut observed);
                if let Some(derived) = derived {
                    collect_observed_paths(program, derived, "", &ev.derived, &mut observed);
                }
            }
        }
        let missing_fields =
            spec_fields.iter().filter(|f| !observed.contains(*f)).cloned().collect();
        TraceCoverage {
            actions: actions.into_iter().collect(),
            leaf_actions,
            missing_actions,
            observed_fields: observed.into_iter().collect(),
            spec_fields,
            missing_fields,
            stutters,
        }
    }
}

/// Lists every leaf field path on `State`, expanding nested structs as `p.a`, `p.b`
/// (while keeping empty structs and non-struct fields as a single entry).
fn state_field_paths(program: &Program) -> Vec<String> {
    fn walk(program: &Program, ty: Ty, prefix: &str, out: &mut Vec<String>) {
        if let Type::Def(id) = program.ty(ty)
            && let TypeDefKind::Struct(fields) = &program.def(*id).kind
            && !fields.is_empty()
        {
            for f in fields {
                let path =
                    if prefix.is_empty() { f.name.clone() } else { format!("{prefix}.{}", f.name) };
                walk(program, f.ty, &path, out);
            }
            return;
        }
        if !prefix.is_empty() {
            out.push(prefix.to_owned());
        }
    }
    let mut out = Vec::new();
    if let TypeDefKind::Struct(fields) = &program.def(program.state).kind {
        for f in fields {
            walk(program, f.ty, &f.name, &mut out);
        }
    }
    out
}

fn seen_has_observation(seen: &Seen) -> bool {
    match seen {
        Seen::Unknown => false,
        Seen::Is(_) => true,
        Seen::Fields(parts) => parts.iter().any(seen_has_observation),
        Seen::Keys(entries) => entries.iter().any(|(_, v)| seen_has_observation(v)),
        Seen::Items(items) => items.iter().any(|(_, v)| seen_has_observation(v)),
    }
}

fn collect_observed_paths(
    program: &Program,
    ty: Ty,
    prefix: &str,
    seen: &Seen,
    out: &mut BTreeSet<String>,
) {
    match seen {
        Seen::Unknown => {}
        Seen::Is(_) => {
            if let Type::Def(id) = program.ty(ty)
                && let TypeDefKind::Struct(fields) = &program.def(*id).kind
                && !fields.is_empty()
            {
                for f in fields {
                    let path = if prefix.is_empty() {
                        f.name.clone()
                    } else {
                        format!("{prefix}.{}", f.name)
                    };
                    collect_observed_paths(program, f.ty, &path, seen, out);
                }
            } else if !prefix.is_empty() {
                out.insert(prefix.to_owned());
            }
        }
        Seen::Fields(parts) => {
            if let Type::Def(id) = program.ty(ty)
                && let TypeDefKind::Struct(fields) = &program.def(*id).kind
                && !fields.is_empty()
            {
                for (f, part) in fields.iter().zip(parts) {
                    let path = if prefix.is_empty() {
                        f.name.clone()
                    } else {
                        format!("{prefix}.{}", f.name)
                    };
                    collect_observed_paths(program, f.ty, &path, part, out);
                }
            } else if !prefix.is_empty() && seen_has_observation(seen) {
                out.insert(prefix.to_owned());
            }
        }
        Seen::Keys(_) | Seen::Items(_) => {
            if !prefix.is_empty() && seen_has_observation(seen) {
                out.insert(prefix.to_owned());
            }
        }
    }
}

/// Where an error is: a file, and a 1-based line and column.
#[derive(Clone, Debug, Serialize)]
pub struct Location {
    pub file: String,
    pub line: usize,
    pub column: usize,
}

impl Location {
    /// Where the byte `lo` of `source`, the text of the file at `path`, is.
    pub fn at(path: &str, source: &str, lo: u32) -> Location {
        let (line, column) = spock_syntax::line_col(source, lo);
        Location { file: path.to_owned(), line, column }
    }
}

/// How a suite graded one model's actual report: what the model's `expect` asked for, whether
/// the actual outcome met it, and whether the case passed under the run's grading (RFD0021).
/// It is written next to the actual report's fields and never changes them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Assessment {
    /// The model's expectation, as `expect = ..;` writes it; null when the model didn't load.
    pub expected: Option<String>,
    /// Whether the actual outcome is a complete answer that meets `expected`.
    pub expectation_matched: bool,
    /// Whether the case passed: `expectation_matched`, or with `--ignore-expect`, a successful
    /// actual outcome.
    pub passed: bool,
}

#[derive(Serialize)]
struct Json<'a> {
    version: u32,
    spec: &'a str,
    model: Option<&'a str>,
    outcome: Kind<'a>,
    distinct: u64,
    generated: u64,
    depth: u32,
    seconds: f64,
    unchecked: &'a [String],
    /// How the search stored the states it saw: `plain`, `keyed` (under a symmetry) or
    /// `packed` (RFD0004). Absent when no search ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    seen_set: Option<&'static str>,
    /// Distinct states of each depth or less, from depth 1 (the initial states), as far as
    /// the search got. Absent when no search ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    distinct_by_depth: Option<&'a [u64]>,
    trace: Vec<Step<'a>>,
    /// A branching prefix or an initial state outside a probability region is not a violating run.
    #[serde(skip_serializing_if = "Option::is_none")]
    trace_kind: Option<&'static str>,
    /// For a temporal property's violation by a behavior: the index in `trace` of the state
    /// the last state steps back to forever.
    #[serde(skip_serializing_if = "Option::is_none")]
    back_to: Option<usize>,
    /// The action and arguments of that step, unless it is a stutter.
    #[serde(skip_serializing_if = "Option::is_none")]
    back_step: Option<BackStep<'a>>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    assessment: Option<&'a Assessment>,
    /// What the model may get wrong without failing to load (F0008): on reports that carry
    /// it, always present.
    #[serde(skip_serializing_if = "Option::is_none")]
    warnings: Option<&'a serde_json::Value>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Kind<'a> {
    Ok,
    /// TLA+'s `ASSUME`.
    Assumption {
        name: &'a str,
    },
    Invariant {
        name: &'a str,
    },
    StepProperty {
        name: &'a str,
    },
    /// A temporal property.
    Property {
        name: &'a str,
    },
    Deadlock,
    Error {
        message: &'a str,
        location: Option<Location>,
        /// Why: `undefined` (a value the spec asked for doesn't exist), `limit` (more than
        /// spock builds or searches) or `internal`. None for an error before any check ran.
        #[serde(skip_serializing_if = "Option::is_none")]
        cause: Option<&'static str>,
    },
}

/// The report of a check that ran.
pub fn report(
    spec: &str,
    program: &Program,
    report: &Report,
    location: Option<Location>,
) -> String {
    reported(spec, program, report, location, None, None)
}

/// [`report`], with how a suite graded it written next to the actual outcome, and the
/// `warnings` the model loaded with (F0008, `warnings` in the checker's JSON).
pub fn report_assessed(
    spec: &str,
    program: &Program,
    report: &Report,
    location: Option<Location>,
    assessment: Option<&Assessment>,
    warnings: Option<&serde_json::Value>,
) -> String {
    reported(spec, program, report, location, assessment, warnings)
}

/// [`report`], with the `warnings` the model loaded with (F0008, `warnings` in the checker's
/// JSON), after every other field.
pub fn report_warned(
    spec: &str,
    program: &Program,
    report: &Report,
    location: Option<Location>,
    warnings: &serde_json::Value,
) -> String {
    reported(spec, program, report, location, None, Some(warnings))
}

fn reported(
    spec: &str,
    program: &Program,
    report: &Report,
    location: Option<Location>,
    assessment: Option<&Assessment>,
    warnings: Option<&serde_json::Value>,
) -> String {
    let outcome = match &report.outcome {
        Outcome::Ok => Kind::Ok,
        Outcome::AssumptionViolated { name } => Kind::Assumption { name },
        Outcome::InvariantViolated { name, .. } => Kind::Invariant { name },
        Outcome::PropertyViolated { name, .. } => Kind::StepProperty { name },
        Outcome::TemporalViolated { name, .. } => Kind::Property { name },
        Outcome::Deadlock { .. } => Kind::Deadlock,
        Outcome::Error { message, kind, .. } => {
            Kind::Error { message, location, cause: Some(kind.name()) }
        }
    };
    let (back_to, back_step) = match &report.outcome {
        Outcome::TemporalViolated { trace, ending, .. } => {
            let step = match ending {
                Ending::Back { step, .. } => Some(BackStep { program, state: step }),
                Ending::Branch | Ending::Probability | Ending::Prefix | Ending::Stutters => None,
            };
            (ending.back_to(trace.len()), step)
        }
        _ => (None, None),
    };
    let json = Json {
        version: 1,
        spec,
        model: Some(&program.model.name),
        outcome,
        distinct: report.distinct,
        generated: report.generated,
        depth: report.depth,
        seconds: report.elapsed.as_secs_f64(),
        unchecked: &report.unchecked,
        seen_set: report.search.as_ref().map(|s| s.seen.as_str()),
        distinct_by_depth: report.search.as_ref().map(|s| &s.distinct_by_depth[..]),
        trace: report.outcome.trace().iter().map(|state| Step { program, state }).collect(),
        trace_kind: match report.outcome {
            Outcome::TemporalViolated { ending: Ending::Branch, .. } => Some("branching_prefix"),
            Outcome::TemporalViolated { ending: Ending::Probability, .. } => {
                Some("probability_initial")
            }
            _ => None,
        },
        back_to,
        back_step,
        assessment,
        warnings,
    };
    to_string(&json)
}

/// The report of `spock check --cover actions --json`: [`report`]'s, with a `coverage` object
/// when the check passed: for each action of `next`, a shortest behavior whose last step takes
/// it, in the trace's format, the actions no reachable state takes (RFD0008, slice 4), and the
/// model's hidden actions.
pub fn coverage_report(
    spec: &str,
    program: &Program,
    report: &Report,
    coverage: Option<&spock_engine::Coverage>,
    location: Option<Location>,
) -> String {
    let base = self::report(spec, program, report, location);
    let mut json: serde_json::Value = serde_json::from_str(&base).expect("a report is JSON");
    if let (Some(coverage), Some(map)) = (coverage, json.as_object_mut()) {
        let name = |id: spock_ir::ActionId| program.actions[id.index()].name.clone();
        let actions: Vec<serde_json::Value> = coverage
            .witnesses
            .iter()
            .map(|(id, trace)| {
                let steps: Vec<Step<'_>> =
                    trace.iter().map(|state| Step { program, state }).collect();
                serde_json::json!({ "action": name(*id), "trace": steps })
            })
            .collect();
        // Actions no state found takes: unreachable after a complete search, or not reached
        // before the budget (`--max-distinct`) stopped it.
        // Under state or step constraints, an action a complete search didn't reach is
        // unreachable only within them.
        let missed: Vec<String> = coverage.unreachable.iter().map(|id| name(*id)).collect();
        let (unreachable, within, not_reached) = match (coverage.complete, coverage.constrained) {
            (true, false) => (missed, Vec::new(), Vec::new()),
            (true, true) => (Vec::new(), missed, Vec::new()),
            (false, _) => (Vec::new(), Vec::new(), missed),
        };
        // The model's hidden actions (RFD0008): steps a trace never names. A tool that reads
        // a match as "the model enables this here" is exact only when this is empty.
        let hidden: Vec<String> = program.model.hidden.iter().map(|id| name(*id)).collect();
        map.insert(
            "coverage".into(),
            serde_json::json!({
                "complete": coverage.complete,
                "constrained": coverage.constrained,
                "hidden": hidden,
                "actions": actions,
                "unreachable": unreachable,
                "unreachable_within_constraints": within,
                "budget_exhausted": not_reached,
            }),
        );
    }
    to_string(&json)
}

/// A require of `spock check --cover requires`, located for the report.
pub struct RequireEntry<'a> {
    pub goal: &'a spock_engine::requires::RequireGoal,
    /// The require's condition, as written.
    pub text: Option<String>,
    pub location: Option<Location>,
}

/// [`coverage_report`], with each require's goal: the behavior to a state where it alone
/// refuses an input, and that input as `probe` (RFD0016).
pub fn requires_report(
    spec: &str,
    program: &Program,
    report: &Report,
    coverage: Option<&spock_engine::Coverage>,
    requires: &[RequireEntry<'_>],
    location: Option<Location>,
) -> String {
    let base = coverage_report(spec, program, report, coverage, location);
    let mut json: serde_json::Value = serde_json::from_str(&base).expect("a report is JSON");
    if let (Some(_), Some(cov)) =
        (coverage, json.get_mut("coverage").and_then(|c| c.as_object_mut()))
    {
        let entries: Vec<serde_json::Value> = requires
            .iter()
            .map(|entry| {
                let goal = entry.goal;
                let mut value = serde_json::json!({
                    "action": program.actions[goal.action.index()].name,
                    "require": goal.index,
                    "part": goal.part,
                    "condition": entry.text,
                    "at": entry.location,
                    "form": match goal.form {
                        spock_engine::requires::Form::UniqueCause => "unique_cause",
                        spock_engine::requires::Form::ShortCircuit => "short_circuit",
                    },
                });
                if let Some((trace, probe)) = &goal.witness {
                    let steps: Vec<Step<'_>> =
                        trace.iter().map(|state| Step { program, state }).collect();
                    let args: Vec<JsonValue> = each(program, &probe.args).collect();
                    value["trace"] = serde_json::to_value(&steps).expect("a trace is JSON");
                    value["probe"] = serde_json::json!({
                        "action": program.actions[goal.action.index()].name,
                        "args": serde_json::to_value(&args).expect("arguments are JSON"),
                    });
                }
                set_status(
                    &mut value,
                    spock_engine::Status::of(
                        goal.witness.is_some(),
                        goal.complete,
                        goal.constrained,
                        goal.depth,
                    ),
                );
                if goal.undefined {
                    value["undefined"] = true.into();
                }
                value
            })
            .collect();
        cov.insert("guards".into(), serde_json::Value::Array(entries));
    }
    to_string(&json)
}

/// A mutant of what an action writes, with its source text and place, for a report.
pub struct WriteEntry<'a> {
    pub goal: &'a spock_engine::writes::WriteGoal,
    /// The expression the mutant replaces, as written.
    pub text: Option<String>,
    pub location: Option<Location>,
}

/// [`coverage_report`], with each mutant of what an action writes: the behavior to a state
/// where the action takes `input` and the mutant would write something else (RFD0016).
pub fn writes_report(
    spec: &str,
    program: &Program,
    report: &Report,
    coverage: Option<&spock_engine::Coverage>,
    writes: &[WriteEntry<'_>],
    location: Option<Location>,
) -> String {
    let base = coverage_report(spec, program, report, coverage, location);
    let mut json: serde_json::Value = serde_json::from_str(&base).expect("a report is JSON");
    if let (Some(_), Some(cov)) =
        (coverage, json.get_mut("coverage").and_then(|c| c.as_object_mut()))
    {
        let entries: Vec<serde_json::Value> = writes
            .iter()
            .map(|entry| {
                let goal = entry.goal;
                let name = &program.actions[goal.action.index()].name;
                let mut value = serde_json::json!({
                    "action": name,
                    "mutant": goal.index,
                    "op": goal.op.name(),
                    "expression": entry.text,
                    "with": goal.with,
                    "at": entry.location,
                });
                if let Some((trace, input)) = &goal.witness {
                    let steps: Vec<Step<'_>> =
                        trace.iter().map(|state| Step { program, state }).collect();
                    let args: Vec<JsonValue> = each(program, &input.args).collect();
                    value["trace"] = serde_json::to_value(&steps).expect("a trace is JSON");
                    value["status"] = "reached".into();
                    value["input"] = serde_json::json!({
                        "action": name,
                        "args": serde_json::to_value(&args).expect("arguments are JSON"),
                    });
                }
                set_status(
                    &mut value,
                    spock_engine::Status::of(
                        goal.witness.is_some(),
                        goal.complete,
                        goal.constrained,
                        goal.depth,
                    ),
                );
                // Without a witness: the mutant was undefined in some state it was evaluated
                // in, so it may write something else there but for a value it fails on.
                if goal.undefined {
                    value["undefined"] = true.into();
                }
                value
            })
            .collect();
        cov.insert("writes".into(), serde_json::Value::Array(entries));
    }
    to_string(&json)
}

/// [`coverage_report`], with each require with `||`: its conditions, its rows of condition
/// values with a behavior to each and the input then taken or refused, and each condition's
/// pair of rows (RFD0016).
pub fn conditions_report(
    spec: &str,
    program: &Program,
    report: &Report,
    coverage: Option<&spock_engine::Coverage>,
    decisions: &[spock_engine::conditions::Decision],
    text_of: &dyn Fn(spock_ir::Span) -> Option<String>,
    location: Option<Location>,
) -> String {
    let base = coverage_report(spec, program, report, coverage, location);
    let mut json: serde_json::Value = serde_json::from_str(&base).expect("a report is JSON");
    if let (Some(_), Some(cov)) =
        (coverage, json.get_mut("coverage").and_then(|c| c.as_object_mut()))
    {
        let entries: Vec<serde_json::Value> = decisions
            .iter()
            .map(|d| {
                let name = &program.actions[d.action.index()].name;
                let rows: Vec<serde_json::Value> = d
                    .rows
                    .iter()
                    .map(|row| {
                        let mut value = serde_json::json!({
                            "values": row.values,
                            "value": row.value,
                            "outcome": row.outcome,
                            "kind": match row.kind {
                                spock_engine::conditions::RowKind::Planned => "planned",
                                spock_engine::conditions::RowKind::Replacement => "replacement",
                                spock_engine::conditions::RowKind::Mumcut => "mumcut",
                            },
                        });
                        if let Some((trace, probe)) = &row.witness {
                            let steps: Vec<Step<'_>> =
                                trace.iter().map(|state| Step { program, state }).collect();
                            let args: Vec<JsonValue> = each(program, &probe.args).collect();
                            value["trace"] = serde_json::to_value(&steps).expect("a trace is JSON");
                            value["probe"] = serde_json::json!({
                                "action": name,
                                "args": serde_json::to_value(&args).expect("arguments are JSON"),
                            });
                        }
                        set_status(
                            &mut value,
                            spock_engine::Status::of(
                                row.witness.is_some(),
                                d.complete,
                                d.constrained,
                                d.depth,
                            ),
                        );
                        value
                    })
                    .collect();
                serde_json::json!({
                    "action": name,
                    "require": d.index,
                    "part": d.part,
                    "condition": text_of(d.span),
                    "form": match d.form {
                        spock_engine::conditions::Form::UniqueCause => "unique_cause",
                        spock_engine::conditions::Form::Masking => "masking",
                    },
                    "within": d.within.and_then(text_of),
                    "conditions": d
                        .conditions
                        .iter()
                        .zip(&d.labels)
                        .map(|(s, l)| match l {
                            Some(l) => Some(format!("{l} {}", text_of(*s).unwrap_or_default())),
                            None => text_of(*s),
                        })
                        .collect::<Vec<_>>(),
                    "unmet": d.unmet,
                    "not_reached_within_budget": d.not_reached,
                    "complete": d.complete,
                    "pairs": d.pairs,
                    "rows": rows,
                })
            })
            .collect();
        cov.insert("conditions".into(), serde_json::Value::Array(entries));
    }
    to_string(&json)
}

/// A goal's `status`, with `unreachable: true` when it is, and `searched_depth` when the
/// budget stopped the search before it: no witness is that many steps long or shorter.
fn set_status(value: &mut serde_json::Value, status: spock_engine::Status) {
    value["status"] = status.as_str().into();
    match status {
        spock_engine::Status::Reached => {}
        spock_engine::Status::Unreachable => value["unreachable"] = true.into(),
        spock_engine::Status::UnreachableWithinConstraints => {}
        spock_engine::Status::BudgetExhausted { depth } => value["searched_depth"] = depth.into(),
    }
}

/// One line, or indented for a terminal.
fn to_string(json: &impl Serialize) -> String {
    use std::io::IsTerminal as _;
    let text = if std::io::stdout().is_terminal() {
        serde_json::to_string_pretty(json)
    } else {
        serde_json::to_string(json)
    };
    text.expect("a report is JSON")
}

/// The report of a check that couldn't run, since the spec has an error.
pub fn spec_error(
    spec: &str,
    model: Option<&str>,
    message: &str,
    location: Option<Location>,
) -> String {
    spec_error_assessed(spec, model, message, location, None)
}

/// [`spec_error`], with how a suite graded it.
pub fn spec_error_assessed(
    spec: &str,
    model: Option<&str>,
    message: &str,
    location: Option<Location>,
    assessment: Option<&Assessment>,
) -> String {
    let json = Json {
        version: 1,
        spec,
        model,
        outcome: Kind::Error { message, location, cause: None },
        distinct: 0,
        generated: 0,
        depth: 0,
        seconds: 0.0,
        unchecked: &[],
        seen_set: None,
        distinct_by_depth: None,
        trace: Vec::new(),
        trace_kind: None,
        back_to: None,
        back_step: None,
        assessment,
        warnings: None,
    };
    to_string(&json)
}

/// The step back of a behavior that loops: its action and arguments.
struct BackStep<'a> {
    program: &'a Program,
    state: &'a State,
}

impl Serialize for BackStep<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let program = self.program;
        let action = self.state.action.map(|id| program.actions[id.index()].name.as_str());
        let args: Vec<JsonValue> = each(program, &self.state.args).collect();
        let mut map = s.serialize_map(Some(2))?;
        map.serialize_entry("action", &action)?;
        map.serialize_entry("args", &args)?;
        map.end()
    }
}

/// A step of a trace, and the action that reached it.
struct Step<'a> {
    program: &'a Program,
    state: &'a State,
}

fn decoded_state(s: &DecodedState) -> State {
    State { action: s.action, args: s.args.clone(), fields: s.fields.clone() }
}

/// The report of `spock check --symbolic --json`.
pub fn symbolic_report(
    spec: &str,
    program: &Program,
    report: &SymbolicReport,
    location: Option<Location>,
) -> String {
    symbolic_report_assessed(spec, program, report, location, None)
}

/// [`symbolic_report`], with how a suite graded it.
pub fn symbolic_report_assessed(
    spec: &str,
    program: &Program,
    report: &SymbolicReport,
    location: Option<Location>,
    assessment: Option<&Assessment>,
) -> String {
    #[derive(Serialize)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    enum SymKind<'a> {
        Ok,
        Assumption { name: &'a str },
        Invariant { name: &'a str },
        StepProperty { name: &'a str },
        Unknown { depth: usize, reason: &'a str },
        Error { message: &'a str, location: Option<Location> },
    }
    #[derive(Serialize)]
    struct SymJson<'a> {
        version: u32,
        mode: &'static str,
        spec: &'a str,
        model: &'a str,
        outcome: SymKind<'a>,
        depth_checked: usize,
        seconds: f64,
        unchecked: Vec<String>,
        trace: Vec<Step<'a>>,
        #[serde(flatten, skip_serializing_if = "Option::is_none")]
        assessment: Option<&'a Assessment>,
    }
    let (outcome, states): (SymKind<'_>, Vec<State>) = match &report.outcome {
        SymbolicOutcome::Ok => (SymKind::Ok, Vec::new()),
        SymbolicOutcome::AssumptionViolated { name } => (SymKind::Assumption { name }, Vec::new()),
        SymbolicOutcome::InvariantViolated { name, trace } => {
            (SymKind::Invariant { name }, trace.iter().map(decoded_state).collect())
        }
        SymbolicOutcome::PropertyViolated { name, trace } => {
            (SymKind::StepProperty { name }, trace.iter().map(decoded_state).collect())
        }
        SymbolicOutcome::Unknown { depth, reason } => {
            (SymKind::Unknown { depth: *depth, reason }, Vec::new())
        }
        SymbolicOutcome::Error { message, trace, .. } => {
            (SymKind::Error { message, location }, trace.iter().map(decoded_state).collect())
        }
    };
    let trace = states.iter().map(|state| Step { program, state }).collect();
    to_string(&SymJson {
        version: 1,
        mode: "symbolic",
        spec,
        model: &program.model.name,
        outcome,
        depth_checked: report.depth_checked,
        seconds: report.elapsed.as_secs_f64(),
        unchecked: crate::smt_unchecked(program),
        trace,
        assessment,
    })
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ProveKind<'a> {
    Proved,
    Failed,
    Unknown,
    Error { message: &'a str, location: Option<Location> },
}

#[derive(Serialize)]
struct ProveJson<'a> {
    version: u32,
    spec: &'a str,
    model: Option<&'a str>,
    outcome: ProveKind<'a>,
    obligations: usize,
    proved: usize,
    failed: usize,
    unknown: usize,
    seconds: f64,
    unchecked: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    failures: Vec<JsonFailure<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unknowns: Vec<JsonUnknown<'a>>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    assessment: Option<&'a Assessment>,
}

#[derive(Serialize)]
struct JsonFailure<'a> {
    kind: &'static str,
    label: &'a str,
    action: Option<&'a str>,
    target: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pre: Option<OwnedStep<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    post: Option<OwnedStep<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reachability: Option<JsonReachability<'a>>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum JsonReachability<'a> {
    Reachable { steps: usize, witness: Vec<OwnedStep<'a>> },
    Unreachable { depth: usize },
}

#[derive(Serialize)]
struct JsonUnknown<'a> {
    kind: &'static str,
    label: &'a str,
    reason: &'a str,
}

struct OwnedStep<'a> {
    program: &'a Program,
    state: State,
}

impl Serialize for OwnedStep<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        Step { program: self.program, state: &self.state }.serialize(s)
    }
}

fn obligation_kind(k: ObligationKind) -> &'static str {
    match k {
        ObligationKind::Vacuity => "vacuity",
        ObligationKind::InitType => "init_type",
        ObligationKind::InitInductive => "init_inductive",
        ObligationKind::InitProperty => "init_property",
        ObligationKind::StepType => "step_type",
        ObligationKind::StepInductive => "step_inductive",
        ObligationKind::SafetyInvariant => "safety_invariant",
        ObligationKind::StepProperty => "step_property",
        ObligationKind::WellDefined => "well_defined",
    }
}

/// The report of `spock prove --json` when the spec failed to load.
pub fn prove_error(
    spec: &str,
    model: Option<&str>,
    message: &str,
    location: Option<Location>,
) -> String {
    prove_error_assessed(spec, model, message, location, None)
}

/// [`prove_error`], with how a suite graded it.
pub fn prove_error_assessed(
    spec: &str,
    model: Option<&str>,
    message: &str,
    location: Option<Location>,
    assessment: Option<&Assessment>,
) -> String {
    to_string(&ProveJson {
        version: 1,
        spec,
        model,
        outcome: ProveKind::Error { message, location },
        obligations: 0,
        proved: 0,
        failed: 0,
        unknown: 0,
        seconds: 0.0,
        unchecked: Vec::new(),
        failures: Vec::new(),
        unknowns: Vec::new(),
        assessment,
    })
}

/// The report of `spock prove --json`.
pub fn prove_report(
    spec: &str,
    program: &Program,
    report: &ProveReport,
    triage: &[Option<CtiReachability>],
    location: Option<Location>,
) -> String {
    prove_report_assessed(spec, program, report, triage, location, None)
}

/// [`prove_report`], with how a suite graded it.
pub fn prove_report_assessed(
    spec: &str,
    program: &Program,
    report: &ProveReport,
    triage: &[Option<CtiReachability>],
    location: Option<Location>,
    assessment: Option<&Assessment>,
) -> String {
    fn map_unknowns(us: &[UnknownObligation]) -> Vec<JsonUnknown<'_>> {
        us.iter()
            .map(|u| JsonUnknown {
                kind: obligation_kind(u.kind),
                label: &u.label,
                reason: &u.reason,
            })
            .collect()
    }
    let mut failures = Vec::new();
    let mut unknowns = map_unknowns(&report.unknowns);
    let outcome = match &report.outcome {
        ProveOutcome::Proved => ProveKind::Proved,
        ProveOutcome::Failed { failures: fs } => {
            failures = fs
                .iter()
                .enumerate()
                .map(|(i, f): (usize, &Failure)| {
                    let reachability = triage.get(i).and_then(Option::as_ref).map(|r| match r {
                        CtiReachability::Reachable { witness } => JsonReachability::Reachable {
                            steps: witness.len().saturating_sub(1),
                            witness: witness
                                .iter()
                                .map(|s| OwnedStep { program, state: decoded_state(s) })
                                .collect(),
                        },
                        CtiReachability::Unreachable { depth } => {
                            JsonReachability::Unreachable { depth: *depth }
                        }
                    });
                    JsonFailure {
                        kind: obligation_kind(f.kind),
                        label: &f.label,
                        action: f.action.map(|id| program.actions[id.index()].name.as_str()),
                        target: &f.target,
                        pre: f
                            .cti
                            .pre
                            .as_ref()
                            .map(|s| OwnedStep { program, state: decoded_state(s) }),
                        post: f
                            .cti
                            .post
                            .as_ref()
                            .map(|s| OwnedStep { program, state: decoded_state(s) }),
                        reachability,
                    }
                })
                .collect();
            ProveKind::Failed
        }
        ProveOutcome::Unknown { unknowns: us } => {
            if unknowns.is_empty() {
                unknowns = map_unknowns(us);
            }
            ProveKind::Unknown
        }
        ProveOutcome::Error { message, .. } => ProveKind::Error { message, location },
    };
    to_string(&ProveJson {
        version: 1,
        spec,
        model: Some(&program.model.name),
        outcome,
        obligations: report.obligations,
        proved: report.proved,
        failed: report.failed,
        unknown: report.unknown,
        seconds: report.elapsed.as_secs_f64(),
        unchecked: crate::smt_unchecked(program),
        failures,
        unknowns,
        assessment,
    })
}

impl Serialize for Step<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(Some(3))?;
        step_entries::<S>(&mut map, self.program, self.state)?;
        map.end()
    }
}

/// A step's `action`, `args` and `state`.
fn step_entries<S: Serializer>(
    map: &mut S::SerializeMap,
    program: &Program,
    state: &State,
) -> Result<(), S::Error> {
    let action = state.action.map(|id| program.actions[id.index()].name.as_str());
    let args: Vec<JsonValue> = each(program, &state.args).collect();
    map.serialize_entry("action", &action)?;
    map.serialize_entry("args", &args)?;
    let fields = Fields { program, fields: program.state_fields(), values: &state.fields };
    map.serialize_entry("state", &fields)
}

struct Fields<'a> {
    program: &'a Program,
    fields: &'a [Field],
    values: &'a [Value],
}

impl Serialize for Fields<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(Some(self.values.len()))?;
        for (f, v) in self.fields.iter().zip(self.values) {
            map.serialize_entry(&f.name, &JsonValue { program: self.program, value: v })?;
        }
        map.end()
    }
}

/// A behavior as `spock check --json` writes a trace: each state with the action and
/// arguments that reached it.
pub fn trace_json(program: &Program, trace: &[State]) -> serde_json::Value {
    let steps: Vec<Step<'_>> = trace.iter().map(|state| Step { program, state }).collect();
    serde_json::to_value(steps).expect("a trace is JSON")
}

/// `value` as trace JSON: the encoding `spock check --json` writes and `spock trace` reads.
/// What a line saw of a value, as JSON: the value when it saw it whole, null where it saw
/// nothing, and the parts it saw of a struct, a tuple, a map or a sequence.
pub fn seen_json(program: &Program, seen: &Seen) -> serde_json::Value {
    match seen {
        Seen::Is(value) => value_json(program, value),
        Seen::Unknown => serde_json::Value::Null,
        Seen::Fields(parts) => {
            serde_json::Value::Array(parts.iter().map(|p| seen_json(program, p)).collect())
        }
        Seen::Items(items) => serde_json::Value::Array(
            items.iter().map(|(i, v)| serde_json::json!([i, seen_json(program, v)])).collect(),
        ),
        Seen::Keys(keys) => serde_json::Value::Array(
            keys.iter()
                .map(|(k, v)| serde_json::json!([value_json(program, k), seen_json(program, v)]))
                .collect(),
        ),
    }
}

pub fn value_json(program: &Program, value: &Value) -> serde_json::Value {
    serde_json::to_value(JsonValue { program, value }).expect("a value is JSON")
}

/// A value as serde writes the Rust type it would be: a struct is an object, a tuple, a set or
/// a sequence an array, a map an array of `[key, value]`, an atom or a constructor without
/// fields its name, and a constructor with fields `{ "Name": payload }`. Fixed-width
/// integers use their tagged decimal-string wire format, not a JSON number.
struct JsonValue<'a> {
    program: &'a Program,
    value: &'a Value,
}

impl Serialize for JsonValue<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let program = self.program;
        match self.value {
            Value::Bool(b) => s.serialize_bool(*b),
            Value::Int(n) => s.serialize_i64(*n),
            Value::BitVec(bits) => bits.serialize(s),
            Value::Atom(ty, index) => {
                let def = program.def(*ty);
                match &def.kind {
                    TypeDefKind::Atoms(atoms) => s.serialize_str(&atoms[*index as usize]),
                    TypeDefKind::Abstract => {
                        s.serialize_str(&spock_ir::abstract_atom(&def.name, *index))
                    }
                    _ => s.serialize_u32(*index),
                }
            }
            Value::Struct(ty, values) => match &program.def(*ty).kind {
                TypeDefKind::Struct(fields) => Fields { program, fields, values }.serialize(s),
                _ => s.collect_seq(each(program, values)),
            },
            Value::Ctor(ty, index, values) => {
                let TypeDefKind::Variant(ctors) = &program.def(*ty).kind else {
                    return s.collect_seq(each(program, values));
                };
                let ctor = &ctors[*index as usize];
                if values.is_empty() {
                    return s.serialize_str(&ctor.name);
                }
                let mut map = s.serialize_map(Some(1))?;
                match values.as_slice() {
                    [value] if positional(&ctor.fields) => {
                        map.serialize_entry(&ctor.name, &JsonValue { program, value })?
                    }
                    _ if positional(&ctor.fields) => {
                        map.serialize_entry(&ctor.name, &each(program, values).collect::<Vec<_>>())?
                    }
                    _ => map.serialize_entry(
                        &ctor.name,
                        &Fields { program, fields: &ctor.fields, values },
                    )?,
                }
                map.end()
            }
            Value::Tuple(items) | Value::Set(items) | Value::Seq(items) => {
                s.collect_seq(each(program, items))
            }
            Value::Map(pairs) => {
                s.collect_seq(pairs.iter().map(|(k, v)| {
                    (JsonValue { program, value: k }, JsonValue { program, value: v })
                }))
            }
        }
    }
}

fn each<'a>(program: &'a Program, values: &'a [Value]) -> impl Iterator<Item = JsonValue<'a>> {
    values.iter().map(move |value| JsonValue { program, value })
}

/// The version of `spock trace --json`'s report. 2: one schema for one trace, `--log` and
/// `--depth-first`, with `mode` and `search`; a failed gate is `gate_failed`. 3: `unchecked`,
/// the properties the check doesn't decide, where models with branching, past or
/// probability properties were refused (exit 150) before, and `outcome.outside_bounds` on an
/// invariant or step-property violation.
pub const TRACE_VERSION: u32 = 3;

/// The report of `spock trace`: whether a behavior of the model matches the trace, or the
/// logs. One schema for every mode (RFD0008, the report).
#[derive(Serialize)]
struct TraceJson<'a> {
    version: u32,
    /// `trace` for one trace, `logs` for `--log`s.
    mode: &'static str,
    /// `breadth_first` or `depth_first`.
    search: &'static str,
    spec: &'a str,
    model: Option<&'a str>,
    /// The trace's path, in `trace` mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    trace: Option<&'a str>,
    /// Each log's name and path, in `logs` mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    logs: Option<Vec<NamedPath<'a>>>,
    /// The edges between the logs' lines, in `logs` mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    edges: Option<&'a serde_json::Value>,
    /// In `logs` mode: `once` or `at_least_once`, how often the run may send one id.
    #[serde(skip_serializing_if = "Option::is_none")]
    sends: Option<&'static str>,
    /// In `logs` mode: the receives of ids that no log sends.
    #[serde(skip_serializing_if = "Option::is_none")]
    unmatched_receives: Option<&'a [UnmatchedReceive<'a>]>,
    /// The log action the trace's lines go through, when they are written in the system's
    /// own terms: the match is of what it makes of them (RFD0008 slice 2, #53).
    #[serde(skip_serializing_if = "Option::is_none")]
    log: Option<&'a str>,
    outcome: TraceKind<'a>,
    /// The model's properties the check doesn't decide, each `{"name", "needs",
    /// "check_refuses"}`: `needs` one of `liveness`, `branching`, `past` and `probability`,
    /// and `check_refuses` why `spock check` doesn't decide it on this model either, or null
    /// when it does. Empty when the check decides every property, or loaded no model.
    unchecked: &'a [trace::Unchecked],
    /// The trace's states: the lines of every log, in `logs` mode.
    states: usize,
    /// How many of them, from the first, a behavior matches.
    matched: usize,
    /// The most states the run could have been in at one of them.
    most: usize,
    generated: u64,
    seconds: f64,
    /// A behavior that matches the trace, or the states `matched` of it.
    behavior: Vec<MatchedStep<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    coverage: Option<&'a TraceCoverage>,
    /// In `logs` mode, when no order matches: the furthest cuts, each log's position there.
    #[serde(skip_serializing_if = "Option::is_none")]
    frontier: Option<Vec<CutJson<'a>>>,
    /// With `--strict`: the refused inputs, judged.
    #[serde(skip_serializing_if = "Option::is_none")]
    strict: Option<StrictJson<'a>>,
}

#[derive(Serialize)]
struct NamedPath<'a> {
    name: &'a str,
    path: &'a str,
}

/// A cut where every order of the logs stops: each log's events matched, the states there,
/// and the logs whose next event no state takes (`blocked`) or must wait (`waiting`).
#[derive(Serialize)]
struct CutJson<'a> {
    matched: Vec<NamedCount<'a>>,
    states: usize,
    blocked: Vec<&'a str>,
    waiting: Vec<&'a str>,
}

#[derive(Serialize)]
struct NamedCount<'a> {
    log: &'a str,
    events: u32,
}

/// Where an outcome is: the line, and in `logs` mode the log it is of.
#[derive(Serialize)]
struct At<'a> {
    line: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    log: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum TraceKind<'a> {
    Matches,
    /// The trace matches, but a gate the caller asked for failed: each one's error.
    GateFailed {
        errors: &'a [String],
    },
    Invariant {
        name: &'a str,
        #[serde(flatten)]
        at: At<'a>,
        /// Where the violating behavior left the bounds `spock check` explored; absent for
        /// an initial state's violation (RFD0008, what a trace checks).
        #[serde(skip_serializing_if = "Option::is_none")]
        outside_bounds: Option<Bounds>,
    },
    StepProperty {
        name: &'a str,
        #[serde(flatten)]
        at: At<'a>,
        #[serde(skip_serializing_if = "Option::is_none")]
        outside_bounds: Option<Bounds>,
    },
    /// No behavior matches the trace's state at `line`.
    Diverges {
        #[serde(flatten)]
        at: At<'a>,
        misses: Vec<MissJson<'a>>,
    },
    /// `--strict`: the system refused the input at `line`, but it is enabled in every state
    /// the run could be in there, so no behavior of the model refuses it.
    #[serde(rename = "diverges")]
    RefusalDiverges {
        line: u32,
        refused: &'a ProbeJudged,
        misses: [(); 0],
    },
    /// `--strict`: more refused inputs than `--max-inconclusive` are enabled in some but not
    /// all of the states the run could be in.
    Inconclusive {
        count: usize,
        max: usize,
    },
    /// The model's log action maps the line at `line` only to states `next` doesn't reach.
    MappingError {
        #[serde(flatten)]
        at: At<'a>,
        misses: Vec<MissJson<'a>>,
    },
    Error {
        message: &'a str,
        location: Option<Location>,
        /// The line of the trace the check had got to.
        line: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        log: Option<&'a str>,
    },
}

/// `spock trace --strict`: each refused input and how it was judged, and which, if any, failed.
pub struct Strict {
    pub probes: Vec<ProbeJudged>,
    /// The probe that failed, an index into `probes`: the trace's outcome is then that the
    /// refusal diverges.
    pub failed: Option<usize>,
    /// The inconclusive probes allowed (`--max-inconclusive`); past it the outcome is
    /// `inconclusive`.
    pub max_inconclusive: usize,
}

/// A refused input, judged in F, the states the run could be in after the events before it
/// closed under hidden steps.
#[derive(Serialize)]
pub struct ProbeJudged {
    pub line: u32,
    pub action: String,
    pub args: Vec<serde_json::Value>,
    /// The states of F from which the input is enabled.
    pub enabled: usize,
    /// The states of F.
    pub candidates: usize,
    /// `passed` (enabled in none), `failed` (in all), or `inconclusive` (in some).
    pub verdict: &'static str,
    /// The log the refused input is in, under `--log` (F0004); `line` is that log's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log: Option<String>,
}

impl Strict {
    pub fn inconclusive(&self) -> usize {
        self.probes.iter().filter(|p| p.verdict == "inconclusive").count()
    }

    /// Whether more refusals are inconclusive than `max_inconclusive` allows.
    pub fn too_inconclusive(&self) -> bool {
        self.inconclusive() > self.max_inconclusive
    }
}

#[derive(Serialize)]
struct StrictJson<'a> {
    probes: &'a [ProbeJudged],
    passed: usize,
    failed: usize,
    inconclusive: usize,
    max_inconclusive: usize,
}

/// What was checked: one trace, or several logs.
pub enum Checked<'a> {
    Trace {
        path: &'a str,
    },
    Logs {
        /// Each log's name and path.
        logs: &'a [(&'a str, &'a str)],
        /// The log of each event, in the order the check read them.
        of: &'a [u32],
        edges: &'a serde_json::Value,
        frontier: &'a [spock_engine::trace::Cut],
        /// `once` or `at_least_once`: how often the run may send one id.
        sends: &'static str,
        /// The receives of ids that no log sends.
        unmatched: &'a [UnmatchedReceive<'a>],
    },
}

/// A receive of an id that no log sends: nothing orders it but its own log.
#[derive(Serialize)]
pub struct UnmatchedReceive<'a> {
    pub log: &'a str,
    pub line: u32,
    pub id: &'a str,
}

/// What `spock trace` reports of a check that ran. `lines` are the lines of the trace's
/// states (of every log's, in the order the check read them), and `log` the log action they
/// go through, if any (`spock_report::mapped_by`).
#[allow(clippy::too_many_arguments)]
pub fn trace_report(
    spec: &str,
    checked: &Checked,
    depth_first: bool,
    program: &Program,
    lines: &[u32],
    log: Option<spock_ir::ActionId>,
    report: &trace::Report,
    location: Option<Location>,
    coverage: Option<&TraceCoverage>,
    coverage_errors: &[String],
    strict: Option<&Strict>,
    unchecked: &[trace::Unchecked],
) -> String {
    let name_of = |event: usize| match checked {
        Checked::Trace { .. } => None,
        Checked::Logs { logs, of, .. } => Some(logs[of[event] as usize].0),
    };
    let at = |event: usize| At { line: lines[event], log: name_of(event) };
    let failed = strict.and_then(|st| st.failed.map(|i| &st.probes[i]));
    let inconclusive = strict.filter(|st| st.too_inconclusive());
    let (outcome, behavior) = match &report.outcome {
        trace::Outcome::Matches { behavior } if failed.is_some() => {
            let refused = failed.expect("a failed probe");
            (TraceKind::RefusalDiverges { line: refused.line, refused, misses: [] }, behavior)
        }
        trace::Outcome::Matches { behavior } if inconclusive.is_some() => {
            let st = inconclusive.expect("too many inconclusive");
            let (count, max) = (st.inconclusive(), st.max_inconclusive);
            (TraceKind::Inconclusive { count, max }, behavior)
        }
        trace::Outcome::Matches { behavior } if !coverage_errors.is_empty() => {
            (TraceKind::GateFailed { errors: coverage_errors }, behavior)
        }
        trace::Outcome::Matches { behavior } => (TraceKind::Matches, behavior),
        trace::Outcome::InvariantViolated { name, at: i, behavior } => {
            let outside_bounds = Bounds::of(program, &report.outcome);
            (TraceKind::Invariant { name, at: at(*i), outside_bounds }, behavior)
        }
        trace::Outcome::PropertyViolated { name, at: i, behavior } => {
            let outside_bounds = Bounds::of(program, &report.outcome);
            (TraceKind::StepProperty { name, at: at(*i), outside_bounds }, behavior)
        }
        trace::Outcome::Diverges { at: i, behavior, misses } => {
            let at = at(*i);
            let misses = misses.iter().map(|miss| MissJson { program, miss }).collect();
            match report.outcome.kind() {
                trace::Kind::MappingError => (TraceKind::MappingError { at, misses }, behavior),
                _ => (TraceKind::Diverges { at, misses }, behavior),
            }
        }
        trace::Outcome::Error { message, at: i, behavior, .. } => {
            let (line, log) = (i.map(|i| lines[i]), i.and_then(name_of));
            (TraceKind::Error { message, location, line, log }, behavior)
        }
    };
    let (sends, unmatched_receives) = match checked {
        Checked::Trace { .. } => (None, None),
        Checked::Logs { sends, unmatched, .. } => (Some(*sends), Some(*unmatched)),
    };
    let (trace, logs, edges, frontier) = match checked {
        Checked::Trace { path } => (Some(*path), None, None, None),
        Checked::Logs { logs, edges, frontier, .. } => {
            let named = logs.iter().map(|&(name, path)| NamedPath { name, path }).collect();
            let names = |ls: &[u32]| ls.iter().map(|&l| logs[l as usize].0).collect();
            let frontier = frontier
                .iter()
                .map(|cut| CutJson {
                    matched: (cut.matched.iter().enumerate())
                        .map(|(l, &events)| NamedCount { log: logs[l].0, events })
                        .collect(),
                    states: cut.states,
                    blocked: names(&cut.blocked),
                    waiting: names(&cut.waiting),
                })
                .collect::<Vec<_>>();
            let frontier = (!frontier.is_empty()).then_some(frontier);
            (None, Some(named), Some(*edges), frontier)
        }
    };
    let json = TraceJson {
        version: TRACE_VERSION,
        mode: match checked {
            Checked::Trace { .. } => "trace",
            Checked::Logs { .. } => "logs",
        },
        search: if depth_first { "depth_first" } else { "breadth_first" },
        spec,
        model: Some(&program.model.name),
        trace,
        logs,
        edges,
        sends,
        unmatched_receives,
        log: log.map(|id| program.actions[id.index()].name.as_str()),
        outcome,
        unchecked,
        states: lines.len(),
        matched: report.matched,
        most: report.most,
        generated: report.generated,
        seconds: report.elapsed.as_secs_f64(),
        behavior: behavior
            .iter()
            .map(|matched| {
                let event = matched.event.or(matched.part.map(|part| part.event));
                MatchedStep {
                    program,
                    line: event.map(|e| lines[e]),
                    log: event.and_then(name_of),
                    matched,
                }
            })
            .collect(),
        coverage,
        frontier,
        strict: strict.map(|st| {
            let count = |v: &str| st.probes.iter().filter(|p| p.verdict == v).count();
            StrictJson {
                probes: &st.probes,
                passed: count("passed"),
                failed: count("failed"),
                inconclusive: count("inconclusive"),
                max_inconclusive: st.max_inconclusive,
            }
        }),
    };
    to_string(&json)
}

/// What `spock trace` reports when it can't check: the spec, the trace or a flag has an error.
/// `trace` is the trace's path in `trace` mode, none in `logs` mode.
pub fn trace_error(
    spec: &str,
    model: Option<&str>,
    trace: Option<&str>,
    depth_first: bool,
    message: &str,
    location: Option<Location>,
) -> String {
    let json = TraceJson {
        version: TRACE_VERSION,
        mode: if trace.is_some() { "trace" } else { "logs" },
        search: if depth_first { "depth_first" } else { "breadth_first" },
        spec,
        model,
        trace,
        logs: None,
        edges: None,
        sends: None,
        unmatched_receives: None,
        log: None,
        outcome: TraceKind::Error { message, location, line: None, log: None },
        unchecked: &[],
        states: 0,
        matched: 0,
        most: 0,
        generated: 0,
        seconds: 0.0,
        behavior: Vec::new(),
        coverage: None,
        frontier: None,
        strict: None,
    };
    to_string(&json)
}

/// A state of a behavior that matches a trace: the trace's line it matches, or null after a
/// hidden step, then the step as `--json`'s traces write it.
struct MatchedStep<'a> {
    program: &'a Program,
    line: Option<u32>,
    /// The log of the line, in `logs` mode.
    log: Option<&'a str>,
    matched: &'a Matched,
}

impl Serialize for MatchedStep<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(None)?;
        map.serialize_entry("line", &self.line)?;
        if let Some(log) = self.log {
            map.serialize_entry("log", log)?;
        }
        // A step of a line mapped to several (RFD0008 slice 2, phase B): which, `k` of `of`.
        if let Some(part) = self.matched.part {
            map.serialize_entry("part", &serde_json::json!({ "k": part.k, "of": part.of }))?;
        }
        step_entries::<S>(&mut map, self.program, &self.matched.state)?;
        map.end()
    }
}

/// Why the step fails from one of the states the run could be in: `from` it, null at the
/// first line, and `why`.
struct MissJson<'a> {
    program: &'a Program,
    miss: &'a Miss,
}

impl Serialize for MissJson<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let program = self.program;
        let mut map = s.serialize_map(Some(2))?;
        let from = self.miss.from.as_ref().map(|state| Step { program, state });
        map.serialize_entry("from", &from)?;
        map.serialize_entry("why", &WhyJson { program, why: &self.miss.why })?;
        map.end()
    }
}

/// `{"kind": "not_enabled"}`, `{"kind": "arguments", "arguments": [[..], ..]}`, or
/// `{"kind": "differs", "step": .., "differences": [..]}`, whose step is null for a stutter.
struct WhyJson<'a> {
    program: &'a Program,
    why: &'a Why,
}

impl Serialize for WhyJson<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let program = self.program;
        let mut map = s.serialize_map(None)?;
        match self.why {
            Why::NotEnabled => map.serialize_entry("kind", "not_enabled")?,
            Why::Arguments(lists) => {
                map.serialize_entry("kind", "arguments")?;
                let lists: Vec<Vec<JsonValue>> =
                    lists.iter().map(|args| each(program, args).collect()).collect();
                map.serialize_entry("arguments", &lists)?;
            }
            Why::NotNext { step } => {
                map.serialize_entry("kind", "not_next")?;
                map.serialize_entry("step", &Step { program, state: step })?;
            }
            Why::StepNotNext { k, of, step } => {
                map.serialize_entry("kind", "step_not_next")?;
                map.serialize_entry("k", k)?;
                map.serialize_entry("of", of)?;
                map.serialize_entry("step", &Step { program, state: step })?;
            }
            Why::Differs { step, differences } => {
                map.serialize_entry("kind", "differs")?;
                map.serialize_entry("step", &step.as_ref().map(|state| Step { program, state }))?;
                let differences: Vec<DifferenceJson> = differences
                    .iter()
                    .map(|difference| DifferenceJson { program, difference })
                    .collect();
                map.serialize_entry("differences", &differences)?;
            }
        }
        map.end()
    }
}

/// `{"path": "pc[a]", "seen": .., "spec": ..}`: the path as a trace's key writes it, what the
/// line saw there (null when it saw only parts), and what the spec has (null when its map or
/// sequence has nothing there).
struct DifferenceJson<'a> {
    program: &'a Program,
    difference: &'a Difference,
}

impl Serialize for DifferenceJson<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let (program, difference) = (self.program, self.difference);
        let mut map = s.serialize_map(Some(3))?;
        map.serialize_entry("path", &show::path(program, &difference.path))?;
        let seen = difference.seen.as_ref().map(|value| JsonValue { program, value });
        let spec = difference.spec.as_ref().map(|value| JsonValue { program, value });
        map.serialize_entry("seen", &seen)?;
        map.serialize_entry("spec", &spec)?;
        map.end()
    }
}
