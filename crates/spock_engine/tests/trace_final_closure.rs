//! Hidden steps after the last line (RFD0008). Hidden steps come between any two events, so
//! every state before an event is closed under them and checked. After the last event a match
//! needs none, and the states they would reach there aren't checked: a hidden step that only
//! the last event enables, and that breaks an invariant, isn't a violation. These tests pin
//! that down for a single trace.

use spock_engine::{
    trace::{Options, Outcome},
    validate,
};
use spock_ir::{ActionId, Event, Program, Seen, Trace, Value};

/// `e` and `f` are logged; the hidden `h` is enabled only once `f` has set `x`, and breaks the
/// invariant.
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
fn a_hidden_step_only_the_last_line_enables_is_not_checked() {
    // e then f, and h breaks the invariant from there: past the last line, so a match.
    let p = load(SPEC);
    let report = validate(&p, &trace(&p, &named(&["e", "f"])), &Options::default());
    assert_matches(&report.outcome, "h after the last line");
}

#[test]
fn a_trace_of_one_line_is_not_closed_under_hidden_steps() {
    // x starts at 1, so h is enabled from the initial state, the only line.
    let p = load(&SPEC.replace("State { x: 0, y: 0, z: 0 }", "State { x: 1, y: 0, z: 0 }"));
    let report = validate(&p, &trace(&p, &[]), &Options::default());
    assert_matches(&report.outcome, "h after the only line");
    // One more line, and h's state is before it: checked.
    let report = validate(&p, &trace(&p, &named(&["e"])), &Options::default());
    assert_inv_violated(&report.outcome, "h before e");
}
