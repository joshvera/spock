//! Hidden steps after the last line (RFD0008). A behavior matching a trace may go on past its
//! last line, and every state a behavior matching the trace up to an event can reach is
//! checked. So the states after the last event are closed under hidden steps and checked, as
//! every state before an event is: a hidden step that only the last event enables, and that
//! breaks an invariant, is a violation at the last event. A match itself needs no hidden step
//! after the last line, so closing never turns a match into a divergence. These tests pin that
//! down, for one trace and for several logs, and check that one log gives the answer one
//! trace does on a model with a hidden action and an invariant.

use spock_engine::{
    trace::{Options, Outcome, Report, Search},
    validate, validate_logs,
};
use spock_ir::{ActionId, Edge, Event, Log, Logs, Order, Place, Program, Seen, Trace, Value};

/// `e` and `f` are logged; the hidden `h` is enabled only once `f` has set `x`, and breaks the
/// invariant. F0002's counterexample 2.
const SPEC: &str = r#"
struct State { x: Int, y: Int, z: Int }

impl State {
    action init() -> State { State { x: 0, y: 0, z: 0 } }

    action e(self) -> State { require self.z == 0; Self { ..self, z: 1 } }
    action f(self) -> State { require self.x == 0; Self { ..self, x: 1 } }
    action h(self) -> State { require self.x == 1 && self.y == 0; Self { ..self, y: 1 } }

    action next(self) -> State { any { self.e(), self.f(), self.h() } }

    fn inv(self) -> Bool { !(self.x == 1 && self.y == 1) }
}

model m {
    init = State::init;
    next = State::next;
    invariants = [State::inv];
    hidden = [State::h];
    deadlock = false;
}
"#;

fn load(spec: &str) -> Program {
    spock_types::load("closure.spock", spec, Some("m")).expect("the spec")
}

fn action(program: &Program, name: &str) -> ActionId {
    let found = program.actions.iter().position(|a| a.name == name);
    ActionId(found.unwrap_or_else(|| panic!("no action {name}")) as u32)
}

/// What a line sees: `x` and `y` if given, `z` never.
fn sees(x: Option<i64>, y: Option<i64>) -> Seen {
    let field = |v: Option<i64>| v.map_or(Seen::Unknown, |v| Seen::Is(Value::Int(v)));
    Seen::Fields(vec![field(x), field(y), Seen::Unknown])
}

/// A line: the action it names, if any, and what it sees of `x` and `y`.
type Line = (Option<&'static str>, Option<i64>, Option<i64>);

/// A trace of the initial state, then `lines`.
fn trace(program: &Program, lines: &[Line]) -> Trace {
    let mut events = vec![Event {
        action: None,
        state: sees(None, None),
        line: 1,
        stutter: false,
        derived: Seen::Unknown,
    }];
    for (i, &(name, x, y)) in lines.iter().enumerate() {
        let action = name.map(|n| (action(program, &format!("State::{n}")), vec![]));
        events.push(Event {
            action,
            state: sees(x, y),
            line: i as u32 + 2,
            stutter: false,
            derived: Seen::Unknown,
        });
    }
    Trace { events, ..Default::default() }
}

fn named(names: &[&'static str]) -> Vec<Line> {
    names.iter().map(|&n| (Some(n), None, None)).collect()
}

fn assert_inv_violated(outcome: &Outcome, context: &str) {
    match outcome {
        Outcome::InvariantViolated { name, .. } => {
            assert!(name.ends_with("inv"), "{context}: violated {name}, not inv");
        }
        other => panic!("{context}: expected State::inv violated, got {other:?}"),
    }
}

fn assert_matches(outcome: &Outcome, context: &str) {
    assert!(
        matches!(outcome, Outcome::Matches { .. }),
        "{context}: expected a match, got {outcome:?}"
    );
}

#[test]
fn a_hidden_step_between_lines_that_breaks_an_invariant_is_a_violation() {
    let p = load(SPEC);
    let report = validate(&p, &trace(&p, &named(&["f", "e"])), &Options::default());
    assert_inv_violated(&report.outcome, "h between f and e");
}

#[test]
fn a_hidden_step_only_the_last_line_enables_is_a_violation_at_that_line() {
    // e then f, and h breaks the invariant from there, past the last line.
    let p = load(SPEC);
    let report = validate(&p, &trace(&p, &named(&["e", "f"])), &Options::default());
    assert_inv_violated(&report.outcome, "h after the last line");
    let Outcome::InvariantViolated { at, behavior, .. } = &report.outcome else { unreachable!() };
    assert_eq!(*at, 2, "the violation is at f, the last line");
    // The behavior ends in h's state: a hidden step, no event.
    let last = behavior.last().expect("a behavior");
    assert_eq!(last.event, None, "{behavior:?}");
}

#[test]
fn a_trace_of_one_line_is_closed_under_hidden_steps() {
    // x starts at 1, so h is enabled from the initial state, the only line.
    let p = load(&SPEC.replace("State { x: 0, y: 0, z: 0 }", "State { x: 1, y: 0, z: 0 }"));
    let report = validate(&p, &trace(&p, &[]), &Options::default());
    assert_inv_violated(&report.outcome, "h after the only line");
    let report = validate(&p, &trace(&p, &named(&["e"])), &Options::default());
    assert_inv_violated(&report.outcome, "h before e");
}

/// Logs a = [init, e] and b = [init, f], with an edge putting f after e, so the only order
/// ends with f: no cut short of the end has h enabled.
fn ordered_logs(p: &Program, edge: bool) -> Logs {
    let one = |name: &str, act: &'static str| Log {
        name: name.to_owned(),
        trace: trace(p, &named(&[act])),
    };
    let edges = edge.then(|| Edge {
        from: Place { log: 0, event: 1 },
        to: Place { log: 1, event: 1 },
        why: Order::Join("e-f".into()),
    });
    Logs {
        logs: vec![one("a", "e"), one("b", "f")],
        edges: edges.into_iter().collect(),
        probes: vec![],
    }
}

#[test]
fn several_logs_close_the_last_cut_too() {
    let p = load(SPEC);
    for search in [Search::Breadth, Search::Depth] {
        let report = validate_logs(&p, &ordered_logs(&p, true), &Options::default(), search);
        assert_inv_violated(&report.report.outcome, &format!("{search:?}, f after e"));
    }
}

#[test]
fn without_the_edge_an_order_with_h_before_the_last_event_is_a_violation() {
    // f then e is an order too, and there h comes before e. Either way h's state is checked:
    // before e, or after the last event, so depth first finds it whichever order it tries.
    let p = load(SPEC);
    for search in [Search::Breadth, Search::Depth] {
        let report = validate_logs(&p, &ordered_logs(&p, false), &Options::default(), search);
        assert_inv_violated(&report.report.outcome, &format!("{search:?}, no edge"));
    }
}

/// Every trace of up to `len` lines over the spec's actions and unnamed lines, each seeing
/// nothing, or `x` and `y` as some values.
fn traces(len: usize) -> Vec<Vec<Line>> {
    let choices: Vec<Line> = vec![
        (Some("e"), None, None),
        (Some("f"), None, None),
        (Some("h"), None, None),
        (None, None, None),
        (None, Some(1), Some(0)),
        (None, Some(1), Some(1)),
        (Some("f"), Some(1), Some(0)),
    ];
    let mut all = vec![Vec::new()];
    let mut last = vec![Vec::new()];
    for _ in 0..len {
        let mut grown = Vec::new();
        for t in &last {
            for &c in &choices {
                let mut t: Vec<Line> = t.clone();
                t.push(c);
                grown.push(t);
            }
        }
        all.extend(grown.iter().cloned());
        last = grown;
    }
    all
}

fn kind(outcome: &Outcome) -> (&'static str, Option<usize>) {
    match outcome {
        Outcome::Matches { .. } => ("matches", None),
        Outcome::InvariantViolated { at, .. } => ("invariant", Some(*at)),
        Outcome::PropertyViolated { at, .. } => ("property", Some(*at)),
        Outcome::Diverges { at, .. } => ("diverges", Some(*at)),
        Outcome::Error { at, .. } => ("error", *at),
    }
}

/// Checks one log against one trace on every short trace: breadth first and depth first give
/// one trace's answer, the violations included.
fn parity(spec: &str) {
    let p = load(spec);
    let mut checked = 0;
    for lines in traces(3) {
        let t = trace(&p, &lines);
        let alone: Report = validate(&p, &t, &Options::default());
        let logs =
            Logs { logs: vec![Log { name: "a".into(), trace: t }], edges: vec![], probes: vec![] };
        for search in [Search::Breadth, Search::Depth] {
            let report = validate_logs(&p, &logs, &Options::default(), search).report;
            let context = format!("{search:?} on {lines:?}");
            assert_eq!(kind(&report.outcome), kind(&alone.outcome), "{context}: outcome");
            assert_eq!(report.matched, alone.matched, "{context}: matched");
            if search == Search::Breadth {
                assert_eq!(report.outcome, alone.outcome, "{context}: outcome");
            }
        }
        checked += 1;
    }
    assert_eq!(checked, 1 + 7 + 49 + 343);
}

#[test]
fn one_log_gives_the_answer_one_trace_does_with_a_hidden_action_and_an_invariant() {
    // Depth first used to miss some: [stutter, e] matched by init, stutter, e, never visiting
    // the f branch where h breaks the invariant before e. A model with an invariant is now
    // searched through, as breadth first does.
    parity(SPEC);
}

#[test]
fn one_log_gives_the_answer_one_trace_does_with_a_hidden_action_alone() {
    parity(&SPEC.replace("invariants = [State::inv];", ""));
}

/// The reference semantics (RFD0008): what checking logs against SPEC means, worked out
/// apart from the engine, over SPEC's states by hand. Pairs of a state and a cut go layer by
/// layer, a layer being the events matched. At each, the states hidden steps reach (h's) are
/// added, and every state reached is checked: a violation is at the layer it is found in.
/// The last layer is closed and checked too, and then the logs match. A layer with no pair
/// after it diverges there. Returns the outcome's kind and the events matched.
mod reference {
    use std::collections::BTreeSet;

    use super::Line;

    type S = (i64, i64, i64);

    fn steps(s: S) -> Vec<(&'static str, S)> {
        let (x, y, z) = s;
        let mut out = Vec::new();
        if z == 0 {
            out.push(("e", (x, y, 1)));
        }
        if x == 0 {
            out.push(("f", (1, y, z)));
        }
        if x == 1 && y == 0 {
            out.push(("h", (x, 1, z)));
        }
        out
    }

    fn sees(line: &Line, s: S) -> bool {
        line.1.is_none_or(|x| x == s.0) && line.2.is_none_or(|y| y == s.1)
    }

    pub fn check(init: S, invariant: bool, logs: &[Vec<Line>]) -> (&'static str, usize) {
        let bad = |s: S| invariant && s.0 == 1 && s.1 == 1;
        let total: usize = logs.iter().map(|l| l.len() + 1).sum();
        let mut m = logs.len();
        if bad(init) {
            return ("invariant", 0);
        }
        let mut layer: BTreeSet<(S, Vec<usize>)> = [(init, vec![0; logs.len()])].into();
        loop {
            let mut next = BTreeSet::new();
            for (s, cut) in &layer {
                // The closure under h, the hidden action.
                let mut closure = vec![*s];
                let mut i = 0;
                while i < closure.len() {
                    for (a, t) in steps(closure[i]) {
                        if a == "h" && !closure.contains(&t) {
                            if bad(t) {
                                return ("invariant", m);
                            }
                            closure.push(t);
                        }
                    }
                    i += 1;
                }
                for &t in &closure {
                    for (l, log) in logs.iter().enumerate() {
                        let Some(line) = log.get(cut[l]) else { continue };
                        let mut to = cut.clone();
                        to[l] += 1;
                        if line.0.is_none() && sees(line, t) {
                            next.insert((t, to.clone()));
                        }
                        for (a, u) in steps(t) {
                            if line.0.is_none_or(|n| n == a) && sees(line, u) {
                                if bad(u) {
                                    return ("invariant", m);
                                }
                                next.insert((u, to.clone()));
                            }
                        }
                    }
                }
            }
            if m == total {
                return ("matches", m);
            }
            if next.is_empty() {
                return ("diverges", m);
            }
            layer = next;
            m += 1;
        }
    }
}

/// Each way the engine checks `logs`: one trace in a batch and pushed to a session (one log
/// only), and the logs breadth first and depth first. Each with its outcome's kind and the
/// events matched.
fn every_way(p: &Program, logs: &[Vec<Line>]) -> Vec<(String, (&'static str, usize))> {
    let short = |o: &Outcome| match kind(o).0 {
        "property" => "step_property",
        k => k,
    };
    let mut out = Vec::new();
    if let [one] = logs {
        let t = trace(p, one);
        let batch = validate(p, &t, &Options::default());
        out.push(("batch".into(), (short(&batch.outcome), batch.matched)));
        let mut session = spock_engine::trace::Session::open(p, &Options::default()).unwrap();
        let mut pushed = None;
        for event in &t.events {
            if let Err(report) = session.push(event) {
                pushed = Some(report);
                break;
            }
        }
        let report = pushed.unwrap_or_else(|| session.finish());
        out.push(("session".into(), (short(&report.outcome), report.matched)));
        // A batch and a session agree on the whole report, behavior included.
        assert_eq!(report.outcome, batch.outcome, "session vs batch on {one:?}");
    }
    let named = logs
        .iter()
        .enumerate()
        .map(|(i, l)| Log { name: format!("l{i}"), trace: trace(p, l) })
        .collect();
    let all = Logs { logs: named, edges: vec![], probes: vec![] };
    for search in [Search::Breadth, Search::Depth] {
        let report = validate_logs(p, &all, &Options::default(), search).report;
        out.push((format!("{search:?}"), (short(&report.outcome), report.matched)));
    }
    out
}

fn against_the_reference(spec: &str, init: (i64, i64, i64), invariant: bool) -> usize {
    let p = load(spec);
    let mut cases = Vec::new();
    // Every trace of up to 3 lines as one log: 400 traces.
    cases.extend(traces(3).into_iter().map(|t| vec![t]));
    // Two logs: one of up to 1 line, one of up to 2.
    for a in traces(1) {
        for b in traces(2) {
            cases.push(vec![a.clone(), b]);
        }
    }
    let mut violations = 0;
    for logs in &cases {
        let expected = reference::check(init, invariant, logs);
        violations += usize::from(expected.0 == "invariant");
        for (way, got) in every_way(&p, logs) {
            assert_eq!(got, expected, "{way} on {logs:?}");
        }
    }
    violations
}

#[test]
fn every_way_of_checking_gives_the_reference_semantics_answer() {
    let found = against_the_reference(SPEC, (0, 0, 0), true);
    assert!(found > 50, "only {found} violations: the cases don't exercise the closure");
    let x1 = SPEC.replace("State { x: 0, y: 0, z: 0 }", "State { x: 1, y: 0, z: 0 }");
    assert!(against_the_reference(&x1, (1, 0, 0), true) > 50);
    let none = SPEC.replace("invariants = [State::inv];", "");
    assert_eq!(against_the_reference(&none, (0, 0, 0), false), 0);
}

#[test]
fn closing_after_the_last_line_never_turns_a_match_into_a_failure() {
    // Without the invariant, h after the last line is just a state the run could be in.
    let p = load(&SPEC.replace("invariants = [State::inv];", ""));
    let one = validate(&p, &trace(&p, &named(&["e", "f"])), &Options::default());
    assert_matches(&one.outcome, "one trace");
    for search in [Search::Breadth, Search::Depth] {
        let logs = validate_logs(&p, &ordered_logs(&p, true), &Options::default(), search);
        assert_matches(&logs.report.outcome, &format!("{search:?}"));
    }
}
