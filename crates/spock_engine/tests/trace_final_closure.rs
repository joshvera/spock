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
/// invariant. RFD0017's counterexample 2.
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
    let mut events = vec![Event { action: None, state: sees(None, None), line: 1 }];
    for (i, &(name, x, y)) in lines.iter().enumerate() {
        let action = name.map(|n| (action(program, &format!("State::{n}")), vec![]));
        events.push(Event { action, state: sees(x, y), line: i as u32 + 2 });
    }
    Trace { events }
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
    Logs { logs: vec![one("a", "e"), one("b", "f")], edges: edges.into_iter().collect() }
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

/// Checks one log against one trace on every short trace: the number of violations depth
/// first misses.
fn parity(spec: &str) -> usize {
    let p = load(spec);
    let (mut checked, mut depth_missed, mut depth_later) = (0, 0, 0);
    for lines in traces(3) {
        let t = trace(&p, &lines);
        let alone: Report = validate(&p, &t, &Options::default());
        let logs = Logs { logs: vec![Log { name: "a".into(), trace: t }], edges: vec![] };
        for search in [Search::Breadth, Search::Depth] {
            let report = validate_logs(&p, &logs, &Options::default(), search).report;
            let context = format!("{search:?} on {lines:?}");
            if search == Search::Breadth {
                assert_eq!(report.outcome, alone.outcome, "{context}: outcome");
                assert_eq!(report.matched, alone.matched, "{context}: matched");
                continue;
            }
            // Depth first checks invariants only on the states it visits (RFD0008), so where
            // one trace finds a violation it may find a match by a path that avoids it.
            // Otherwise it gives the same answer.
            let violated = matches!(
                alone.outcome,
                Outcome::InvariantViolated { .. } | Outcome::PropertyViolated { .. }
            );
            if violated && matches!(report.outcome, Outcome::Matches { .. }) {
                depth_missed += 1;
                continue;
            }
            let ((depth, depth_at), (one, one_at)) = (kind(&report.outcome), kind(&alone.outcome));
            assert_eq!(depth, one, "{context}");
            if violated {
                // The first violation depth first meets, along the path it took, may be after
                // the earliest one breadth first finds.
                assert!(depth_at >= one_at, "{context}: {depth_at:?} before {one_at:?}");
                depth_later += usize::from(depth_at > one_at);
            } else {
                assert_eq!(depth_at, one_at, "{context}");
                assert_eq!(report.matched, alone.matched, "{context}: matched");
            }
        }
        checked += 1;
    }
    assert_eq!(checked, 1 + 7 + 49 + 343);
    eprintln!("depth first: {depth_missed} violations missed, {depth_later} found later");
    depth_missed
}

#[test]
fn one_log_gives_the_answer_one_trace_does_with_a_hidden_action_and_an_invariant() {
    // Depth first does miss some: [stutter, e] matches by init, stutter, e, never visiting
    // the f branch where h breaks the invariant before e.
    assert!(parity(SPEC) > 0);
}

#[test]
fn one_log_gives_the_answer_one_trace_does_with_a_hidden_action_alone() {
    assert_eq!(parity(&SPEC.replace("invariants = [State::inv];", "")), 0);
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
