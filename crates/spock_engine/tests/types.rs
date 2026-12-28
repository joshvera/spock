//! Range types are checked on every state found (RFD0001), at any depth of a value, and a
//! violation is reported like an invariant's, named after the field and its type. A constant
//! outside its range type is an error at its declaration. Each spec
//! here breaks a range through one kind of value; the trace lengths are counted by hand.

mod common;

use spock_engine::{Outcome, Report, Value};

use common::{check_capped, load};

/// A spec whose state is `fields`, starting at `init`, taking the step `next`.
fn spec(types: &str, fields: &str, init: &str, next: &str) -> Report {
    let source = format!(
        "{types}
        struct State {{ {fields} }}
        impl State {{
            action init() -> State {{ State {{ {init} }} }}
            action next(self) -> State {{ {next} }}
        }}
        model m {{ init = State::init; next = State::next; }}"
    );
    // Most of these specs grow without bound if the check they test doesn't fire.
    check_capped(&load(&source, "m"), 1_000)
}

/// The violated field's name and the trace's length.
fn violation(report: &Report) -> (&str, usize) {
    match &report.outcome {
        Outcome::InvariantViolated { name, trace } => (name, trace.len()),
        outcome => panic!("not a violation: {outcome:?}"),
    }
}

#[test]
fn a_field_outside_its_range_is_a_violation() {
    let report = spec("", "x: 0..3", "x: 0", "Self { ..self, x: self.x + 1 }");
    // 0, 1, 2, then 3, which isn't in 0..3.
    assert_eq!(violation(&report), ("State.x: 0..=2", 4));
}

/// With this many fields the seen set packs a state by its types, so the state that breaks one
/// must come back from it as it was.
#[test]
fn a_state_outside_its_types_is_reported_whole() {
    let fields = "a: 0..3, b: -2..3, c: 0..100, s: Set<0..3>, q: Seq<Int>, t: (Int, Int)";
    let init = "a: 0, b: 0, c: 50, s: {}, q: [], t: (0, 0)";
    for (next, name, last) in [
        ("a: self.a + 1", "State.a: 0..=2", Value::Int(3)),
        ("b: self.b - 1", "State.b: -2..=2", Value::Int(-3)),
        ("c: self.c * 1000000000000000", "State.c: 0..=99", Value::Int(50_000_000_000_000_000)),
    ] {
        let next = format!("Self {{ ..self, q: [self.a], {next} }}");
        let report = spec("", fields, init, &next);
        let Outcome::InvariantViolated { name: violated, trace } = &report.outcome else {
            panic!("not a violation: {:?}", report.outcome);
        };
        assert_eq!(violated, name);
        let state = &trace.last().expect("a trace").fields;
        assert!(state.contains(&last), "{state:?} has no {last:?}");
        assert_eq!(state.last(), Some(&Value::Tuple(vec![Value::Int(0), Value::Int(0)])));
    }
}

/// Negative control: a compact map-of-ranges state (Philosophers7 shape, 21 slots packed into 1
/// word) that steps outside its packed range must take the interned fallback cleanly and report
/// the range violation with the exact offending value.
#[test]
fn packed_map_range_violation_triggers_fallback_and_reports_cleanly() {
    let report = spec(
        "type Phase = | Think | Wait | Eat;",
        "phase: Map<0..7, Phase>, owner: Map<0..7, 0..=7>, meals: Map<0..7, 0..=2>",
        "phase: { i -> Think for i in 0..7 }, owner: { i -> i for i in 0..7 }, meals: { i -> 0 for i in 0..7 }",
        "Self { ..self, meals: self.meals.update(0, self.meals[0] + 1) }",
    );
    // meals[0]: 0 -> 1 -> 2 -> 3 (out of 0..=2)
    assert_eq!(violation(&report), ("State.meals: Map<0..=6, 0..=2>", 4));
    let Outcome::InvariantViolated { trace, .. } = &report.outcome else { unreachable!() };
    let last_meals = &trace.last().expect("a trace").fields[2];
    let Value::Map(entries) = last_meals else { panic!("expected map, got {last_meals:?}") };
    assert!(
        entries.contains(&(Value::Int(0), Value::Int(3))),
        "expected meals[0] == 3 in trace, got {entries:?}"
    );
}

#[test]
fn an_initial_state_outside_its_range_is_a_violation() {
    let report = spec("", "x: 0..3", "x: 5", "self");
    assert_eq!(violation(&report), ("State.x: 0..=2", 1));
}

#[test]
fn values_within_their_ranges_are_not_violations() {
    // x goes 0, 1, 2 and then stutters; m gains the keys 1 and 2, each mapped to 2.
    let report = spec(
        "",
        "x: 0..3, m: Map<0..3, 1..=2>",
        "x: 0, m: {0 -> 1}",
        "if self.x < 2 { Self { ..self, x: self.x + 1, m: self.m.update(self.x + 1, 2) } } else { self }",
    );
    assert_eq!((report.distinct, report.depth, &report.outcome), (3, 3, &Outcome::Ok));
}

#[test]
fn ranges_are_checked_in_map_values_and_keys() {
    let values = spec(
        "type Q = | A | B",
        "m: Map<Q, 0..2>",
        "m: {A -> 0, B -> 0}",
        "Self { ..self, m: self.m.update(A, self.m[A] + 1) }",
    );
    assert_eq!(violation(&values).1, 3, "{{A -> 2}} is the third state");
    let keys = spec(
        "",
        "m: Map<0..2, Bool>",
        "m: {0 -> true}",
        "Self { ..self, m: self.m.update(self.m.len(), true) }",
    );
    assert_eq!(violation(&keys), ("State.m: Map<0..=1, Bool>", 3));
}

#[test]
fn ranges_are_checked_in_sets_and_sequences() {
    let set = spec("", "s: Set<0..2>", "s: {0}", "Self { ..self, s: self.s | {self.s.len()} }");
    assert_eq!(violation(&set), ("State.s: Set<0..=1>", 3));
    let seq = spec("", "q: Seq<0..2>", "q: [0]", "Self { ..self, q: self.q.push(self.q.len()) }");
    assert_eq!(violation(&seq), ("State.q: Seq<0..=1>", 3));
}

#[test]
fn ranges_are_checked_in_structs_tuples_and_payloads() {
    let point = spec(
        "struct Point { x: 0..2, y: Bool }",
        "p: Point",
        "p: Point { x: 0, y: false }",
        "Self { ..self, p: Point { ..self.p, x: self.p.x + 1 } }",
    );
    assert_eq!(violation(&point), ("State.p: Point", 3));
    // Line holds a range only through Point, declared after it.
    let line = spec(
        "struct Line { from: Point, to: Point } struct Point { x: 0..2, y: Bool }",
        "l: Line",
        "l: Line { from: Point { x: 0, y: false }, to: Point { x: 0, y: false } }",
        "Self { ..self, l: Line { ..self.l, to: Point { ..self.l.to, x: self.l.to.x + 1 } } }",
    );
    assert_eq!(violation(&line), ("State.l: Line", 3));
    let tuple =
        spec("", "t: (0..2, Bool)", "t: (0, false)", "Self { ..self, t: (self.t.0 + 1, true) }");
    assert_eq!(violation(&tuple).1, 3);
    let option = spec(
        "",
        "o: Option<0..2>",
        "o: None",
        "Self { ..self, o: match self.o { None => Some(0), Some(n) => Some(n + 1) } }",
    );
    // None, Some(0), Some(1), then Some(2).
    assert_eq!(violation(&option).1, 4);
}

#[test]
fn ranges_are_checked_in_recursive_types() {
    let report = spec(
        "type List = | Nil | Cons { head: 0..2, tail: List }",
        "l: List, n: Int",
        "l: Nil, n: 0",
        "Self { ..self, l: Cons { head: self.n, tail: self.l }, n: self.n + 1 }",
    );
    // Nil, then lists with heads 0, 1 and 2.
    assert_eq!(violation(&report), ("State.l: List", 4));
}

#[test]
fn a_constant_outside_its_range_type_is_an_error_at_its_declaration() {
    let source = "const N: 1..=3;
        struct State { x: Int }
        impl State {
            action init() -> State { State { x: N } }
            action next(self) -> State { self }
        }
        model m { const N = 5; init = State::init; next = State::next; }";
    let report = check_capped(&load(source, "m"), 1_000);
    let Outcome::Error { message, span: Some(span), trace, .. } = &report.outcome else {
        panic!("not an error with a location: {:?}", report.outcome);
    };
    assert_eq!(message, "the constant N is outside its type 1..=3");
    assert_eq!(&source[span.lo as usize..span.hi as usize], "const N: 1..=3;");
    assert!(trace.is_empty());
}
