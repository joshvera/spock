//! A predicate of one state is checked again after a step only if the step changed a field it
//! reads: the state the step left held every predicate. These specs read a field in each way
//! code can, while other fields change on other steps, so a field missed from what a
//! predicate reads would let the violation through. Every count is by hand.

mod common;

use spock_engine::{Outcome, Report};

use common::{check_capped, load};

/// `a`, the key 0 of `m` and its key 1 each go up by one on a step of their own; `m` starts
/// without the key 0, and gains it on the first step of `bump`.
fn check(predicates: &str, model: &str) -> Report {
    let source = format!(
        "struct State {{ a: Int, m: Map<0..3, Int> }}
        fn deep(s: State, k: Int) -> Int {{ if k == 0 {{ s.m.len() }} else {{ deep(s, k - 1) }} }}
        fn via(s: State) -> Bool {{ s.m.contains_key(0) && s.m[0] >= 2 }}
        impl State {{
            action init() -> State {{ State {{ a: 0, m: {{1 -> 0}} }} }}
            action bump(self) -> State {{
                if self.m.contains_key(0) {{ Self {{ ..self, m: self.m.update(0, self.m[0] + 1) }} }}
                else {{ Self {{ ..self, m: self.m.update(0, 1) }} }}
            }}
            action bump1(self) -> State {{ Self {{ ..self, m: self.m.update(1, self.m[1] + 1) }} }}
            action guarded(self) -> State {{ require self.m.contains_key(0); self }}
            action next(self) -> State {{
                any {{ Self {{ ..self, a: self.a + 1 }}, self.bump(), self.bump1() }}
            }}
            {predicates}
        }}
        model m {{ init = State::init; next = State::next; {model} }}"
    );
    check_capped(&load(&source, "m"), 1_000)
}

/// The violated invariant and the trace's length.
fn violation(report: &Report) -> (&str, usize) {
    match &report.outcome {
        Outcome::InvariantViolated { name, trace } => (name, trace.len()),
        outcome => panic!("not a violation: {outcome:?}"),
    }
}

#[test]
fn an_invariant_reading_a_key_is_checked_when_the_key_changes() {
    // m[0] reaches 2 on the second bump: the initial state, then two steps.
    let report = check(
        "fn low(self) -> Bool { !self.m.contains_key(0) || self.m[0] < 2 }",
        "invariants = [State::low];",
    );
    assert_eq!(violation(&report), ("State::low", 3));
}

#[test]
fn an_invariant_reading_one_key_is_checked_when_only_that_key_changes() {
    // bump1 changes the second slot of m and no other.
    let report = check("fn low(self) -> Bool { self.m[1] < 2 }", "invariants = [State::low];");
    assert_eq!(violation(&report), ("State::low", 3));
}

#[test]
fn an_invariant_testing_a_key_is_checked_when_the_key_appears() {
    let report = check(
        "fn no_zero(self) -> Bool { !self.m.contains_key(0) }",
        "invariants = [State::no_zero];",
    );
    assert_eq!(violation(&report), ("State::no_zero", 2));
}

#[test]
fn an_invariant_passing_the_state_on_is_checked_when_any_field_changes() {
    // `deep` recurses, so it gets the state whole; `via` is inlined, and reads keys of `m`.
    let deep =
        check("fn small(self) -> Bool { deep(self, 3) < 2 }", "invariants = [State::small];");
    assert_eq!(violation(&deep), ("State::small", 2), "m gains its second key");
    let via = check("fn low(self) -> Bool { !via(self) }", "invariants = [State::low];");
    assert_eq!(violation(&via), ("State::low", 3));
}

#[test]
fn an_invariant_reading_through_enabled_is_checked_when_its_fields_change() {
    let report =
        check("fn idle(self) -> Bool { !enabled(self.guarded()) }", "invariants = [State::idle];");
    assert_eq!(violation(&report), ("State::idle", 2));
}

#[test]
fn a_step_property_reading_only_the_next_state_is_checked_on_every_step() {
    let report = check(
        "fn calm(self, next: State) -> Bool { next.a < 2 }",
        "step_properties = [State::calm];",
    );
    match &report.outcome {
        Outcome::PropertyViolated { name, trace } => {
            assert_eq!((name.as_str(), trace.len()), ("State::calm", 3));
        }
        outcome => panic!("not a violated step property: {outcome:?}"),
    }
}

#[test]
fn a_constraint_reading_a_key_is_checked_when_the_key_changes() {
    // a in 0..=2, m[0] absent or 1, m[1] 0: 3 x 2 states, the deepest with a = 2 and
    // m[0] = 1.
    let report = check(
        "fn few(self) -> Bool { self.a < 3 }
        fn low(self) -> Bool { !self.m.contains_key(0) || self.m[0] < 2 }
        fn flat(self) -> Bool { self.m[1] < 1 }",
        "constraints = [State::few, State::low, State::flat];",
    );
    assert_eq!((report.distinct, report.depth, &report.outcome), (6, 4, &Outcome::Ok));
}

#[test]
fn a_constant_predicate_is_still_checked_on_initial_states() {
    // A predicate that reads no state field has `reads == Fields::NONE`; initial states pass
    // `changed == Fields::ALL`, so it must still be evaluated there (and in trace validation).
    let inv = check("fn never(self) -> Bool { 1 == 2 }", "invariants = [State::never];");
    assert_eq!(violation(&inv), ("State::never", 1));

    let con = check("fn none(self) -> Bool { 1 == 2 }", "constraints = [State::none];");
    assert_eq!((con.distinct, con.depth, &con.outcome), (0, 0, &Outcome::Ok));

    let source = "
        struct State { a: Int }
        impl State {
            action init() -> State { State { a: 0 } }
            action next(self) -> State { Self { a: self.a } }
            fn never(self) -> Bool { 1 == 2 }
        }
        fn starts_false() -> Temporal { State::never }
        model m { init = State::init; next = State::next; properties = [starts_false]; }
    ";
    let init_prop = check_capped(&load(source, "m"), 100);
    match &init_prop.outcome {
        Outcome::TemporalViolated { name, trace, .. } => {
            assert_eq!((name.as_str(), trace.len()), ("starts_false", 1));
        }
        outcome => panic!("expected initial property violation, got {outcome:?}"),
    }

    // Trace validation checks initial states through the same `failing` path.
    let inv_source = "
        struct State { a: Int }
        impl State {
            action init() -> State { State { a: 0 } }
            action next(self) -> State { Self { a: self.a } }
            fn never(self) -> Bool { 1 == 2 }
        }
        model m { init = State::init; next = State::next; invariants = [State::never]; }
    ";
    let trace_res = spock_engine::validate(
        &load(inv_source, "m"),
        &spock_ir::Trace {
            events: vec![spock_ir::Event {
                line: 1,
                action: None,
                state: spock_ir::Seen::Unknown,
                stutter: false,
                derived: spock_ir::Seen::Unknown,
            }],
            ..Default::default()
        },
        &spock_engine::trace::Options::default(),
    );
    assert!(
        matches!(
            trace_res.outcome,
            spock_engine::trace::Outcome::InvariantViolated { ref name, at: 0, .. }
                if name == "State::never"
        ),
        "expected trace InvariantViolated at 0, got {:?}",
        trace_res.outcome
    );
}
