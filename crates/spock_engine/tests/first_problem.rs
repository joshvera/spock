//! A state's successors are looked at in the order they were found, and the first one that
//! stops the search decides its outcome: a violation, or an error making or checking one.
//! A worker may find several successors before it looks at them (RFD0004), so these specs
//! put two problems on either side of each other, close together and far apart, among 40
//! successors of one state. Every count is by hand.

mod common;

use spock_engine::{Outcome, Report};

use common::{check_both, load};

/// Where among the 40 successors something goes wrong; 99 is nowhere.
#[derive(Clone, Copy, Debug)]
struct At {
    /// Violates the invariant `fine`.
    bad: i64,
    /// Divides by zero while it is made.
    make: i64,
    /// Divides by zero while `checkable` checks it.
    check: i64,
    /// Puts a key outside its map's slots, so the state is outside its types.
    over: i64,
    /// Violates the step property `moves`.
    step: i64,
}

const NOWHERE: At = At { bad: 99, make: 99, check: 99, over: 99, step: 99 };

/// The initial state, `x = -1`, has a successor for each `i` in `0..40`, `x = i`.
fn run(at: At) -> Report {
    let At { bad, make, check, over, step } = at;
    let source = format!(
        "struct State {{ x: Int, z: Int, m: Map<0..2, Int> }}
        impl State {{
            action init() -> State {{ State {{ x: -1, z: 0, m: {{0 -> 0}} }} }}
            action next(self) -> State {{
                require self.x == -1;
                any i in 0..40 {{
                    require i != {make} || 10 / self.z == 0;
                    Self {{ ..self, x: i, m: self.m.update(if i == {over} {{ 5 }} else {{ 0 }}, 0) }}
                }}
            }}
            fn fine(self) -> Bool {{ self.x != {bad} }}
            fn checkable(self) -> Bool {{ self.x != {check} || 10 / self.z == 0 }}
            fn moves(self, next: State) -> Bool {{ next.x != {step} }}
        }}
        model m {{
            init = State::init;
            next = State::next;
            invariants = [State::fine, State::checkable];
            step_properties = [State::moves];
            deadlock = false;
        }}"
    );
    check_both(&load(&source, "m"))
}

/// What stopped the search, and the `x` of the last state of its trace.
fn stopped(report: &Report) -> (String, Option<String>) {
    let last = |trace: &[spock_engine::State]| {
        let x = format!("{:?}", trace.last().expect("a trace").fields[0]);
        Some(x.trim_start_matches("Int(").trim_end_matches(')').to_string())
    };
    match &report.outcome {
        Outcome::InvariantViolated { name, trace } => (name.clone(), last(trace)),
        Outcome::PropertyViolated { name, trace } => (name.clone(), last(trace)),
        Outcome::Error { message, .. } => (message.clone(), None),
        outcome => panic!("didn't stop: {outcome:?}"),
    }
}

/// Each problem the first of two, close together and far apart, and the distinct and
/// generated states: the initial one and the successors up to the problem's.
fn first_of_two(first: impl Fn(i64) -> At, second: impl Fn(At, i64) -> At, found: i64) {
    for (a, b) in [(3, 5), (20, 30), (15, 16), (0, 39)] {
        let report = run(second(first(a), b));
        let (what, x) = stopped(&report);
        let want = (report.distinct, report.generated);
        assert_eq!(want, ((a + found) as u64, (a + found) as u64), "{what} at {a} then {b}");
        if let Some(x) = x {
            assert_eq!(x, a.to_string(), "{what}");
        }
    }
}

#[test]
fn a_violation_comes_before_whatever_is_after_it() {
    let bad = |a| At { bad: a, ..NOWHERE };
    first_of_two(bad, |at, b| At { make: b, ..at }, 2);
    first_of_two(bad, |at, b| At { check: b, ..at }, 2);
    first_of_two(bad, |at, b| At { over: b, ..at }, 2);
    first_of_two(bad, |at, b| At { step: b, ..at }, 2);
}

#[test]
fn an_error_making_a_successor_comes_before_whatever_is_after_it() {
    // The successors before it are found.
    let make = |a| At { make: a, ..NOWHERE };
    first_of_two(make, |at, b| At { bad: b, ..at }, 1);
    first_of_two(make, |at, b| At { check: b, ..at }, 1);
    first_of_two(make, |at, b| At { over: b, ..at }, 1);
    first_of_two(make, |at, b| At { step: b, ..at }, 1);
}

#[test]
fn an_error_checking_a_successor_comes_before_whatever_is_after_it() {
    let check = |a| At { check: a, ..NOWHERE };
    first_of_two(check, |at, b| At { bad: b, ..at }, 2);
    first_of_two(check, |at, b| At { make: b, ..at }, 2);
    first_of_two(check, |at, b| At { over: b, ..at }, 2);
    first_of_two(check, |at, b| At { step: b, ..at }, 2);
}

#[test]
fn a_state_outside_its_types_comes_before_whatever_is_after_it() {
    let over = |a| At { over: a, ..NOWHERE };
    first_of_two(over, |at, b| At { bad: b, ..at }, 2);
    first_of_two(over, |at, b| At { make: b, ..at }, 2);
    first_of_two(over, |at, b| At { check: b, ..at }, 2);
    first_of_two(over, |at, b| At { step: b, ..at }, 2);
}

#[test]
fn a_step_property_comes_before_whatever_is_after_it() {
    let step = |a| At { step: a, ..NOWHERE };
    first_of_two(step, |at, b| At { bad: b, ..at }, 2);
    first_of_two(step, |at, b| At { make: b, ..at }, 2);
    first_of_two(step, |at, b| At { check: b, ..at }, 2);
    first_of_two(step, |at, b| At { over: b, ..at }, 2);
}

#[test]
fn with_nothing_wrong_every_successor_is_found() {
    let report = run(NOWHERE);
    assert_eq!(report.outcome, Outcome::Ok);
    assert_eq!((report.distinct, report.generated, report.depth), (41, 41, 2));
}

#[test]
fn step_properties_stop_at_the_first_false_or_error_on_a_seen_successor() {
    let source = "struct State { x: Int }
        impl State {
            action init() -> State { State { x: 0 } }
            action next(self) -> State { Self { ..self, x: 1 - self.x } }
            fn changes(self, next: State) -> Bool { next.x != self.x }
            fn grows(self, next: State) -> Bool { next.x > self.x }
            fn divides(self, next: State) -> Bool { 1 / next.x == 1 }
        }
        model violation {
            init = State::init; next = State::next;
            step_properties = [State::changes, State::grows, State::divides];
        }
        model error {
            init = State::init; next = State::next;
            step_properties = [State::changes, State::divides, State::grows];
        }";
    use spock_engine::{Backend, Options, check_on};
    let violation = load(source, "violation");
    let error = load(source, "error");
    let options = Options { workers: 1, ..Options::default() };
    for backend in [Backend::Vm, Backend::MachineCode] {
        let report = check_on(&violation, &options, backend);
        assert_eq!(stopped(&report), ("State::grows".into(), Some("0".into())));
        let report = check_on(&error, &options, backend);
        let Outcome::Error { message, .. } = report.outcome else { panic!("{report:?}") };
        assert!(message.contains("evaluating State::divides"), "{message}");
    }
}
