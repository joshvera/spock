//! Views (RFD0007, slice 2): states with equal `view(self)` count as one state, as TLC's
//! `VIEW` does. Each model is checked with both machine code and the VM loop, and with 1 and 4
//! workers, verifying exact counts, deterministic representative selection, real shortest traces,
//! view + symmetry, view runtime errors, and view + liveness.

mod common;

use spock_engine::{Outcome, Report, Value};
use spock_ir::Program;

use common::{check_both, load};

fn spec(body: &str, model: &str) -> Program {
    load(&format!("{body}\nmodel m {{ {model} }}"), "m")
}

fn counts(report: &Report) -> (u64, u32) {
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.outcome);
    (report.distinct, report.depth)
}

#[test]
fn view_projects_out_unbounded_history_counter() {
    // `x` cycles 0 -> 1 -> 2 -> 0 while `clock` grows without bound; `view` keeps only `x`.
    // Without `view` this state space is infinite; with `view` it has 3 distinct states, depth 2.
    let body = "struct State { x: Int, clock: Int }
    impl State {
        action init() -> State { State { x: 0, clock: 0 } }
        action next(self) -> State {
            Self { x: (self.x + 1) % 3, clock: self.clock + 1 }
        }
        fn v(self) -> Int { self.x }
    }";
    let model = "init = State::init; next = State::next; view = State::v;";
    assert_eq!(counts(&check_both(&spec(body, model))), (3, 3));
}

#[test]
fn view_keeps_first_found_state_and_reports_real_trace_on_violation() {
    // Two initial states share the same view `v = 0`: `(tag: 0, bad: false)` comes first in
    // one-worker order, `(tag: 1, bad: true)` second. The first is kept, so `ok` holds;
    // swapping their order makes the kept state violate `ok` with a real 1-state trace.
    let body = "struct State { tag: Int, bad: Bool }
    impl State {
        action init() -> State {
            any {
                State { tag: 0, bad: false },
                State { tag: 1, bad: true },
            }
        }
        action next(self) -> State { self }
        fn v(self) -> Int { 0 }
        fn ok(self) -> Bool { !self.bad }
    }";
    let model =
        "init = State::init; next = State::next; invariants = [State::ok]; view = State::v;";
    assert_eq!(counts(&check_both(&spec(body, model))), (1, 1));

    let body_fail = "struct State { tag: Int, bad: Bool }
    impl State {
        action init() -> State {
            any {
                State { tag: 1, bad: true },
                State { tag: 0, bad: false },
            }
        }
        action next(self) -> State { self }
        fn v(self) -> Int { 0 }
        fn ok(self) -> Bool { !self.bad }
    }";
    let report = check_both(&spec(body_fail, model));
    let Outcome::InvariantViolated { name, trace } = &report.outcome else {
        panic!("expected invariant violation, got {:?}", report.outcome);
    };
    assert_eq!(name, "State::ok");
    assert_eq!(trace.len(), 1);
    assert_eq!(trace[0].fields[0], Value::Int(1));
}

#[test]
fn view_combines_with_symmetry_by_viewing_least_renaming() {
    // 2 atoms {a, b}; `who` is an atom and `clk` increments. `symmetry = [P]` collapses
    // `who = a` and `who = b`, and `view` drops `clk`, leaving 1 distinct state!
    let body = "type P;
    struct State { who: P, clk: Int }
    impl State {
        action init() -> State {
            any p: P { State { who: p, clk: 0 } }
        }
        action next(self) -> State {
            any p: P { Self { who: p, clk: self.clk + 1 } }
        }
        fn v(self) -> P { self.who }
    }";
    let model =
        "type P = {a, b}; init = State::init; next = State::next; symmetry = [P]; view = State::v;";
    assert_eq!(counts(&check_both(&spec(body, model))), (1, 1));
}

#[test]
fn error_in_view_is_reported() {
    let body = "struct State { x: Int }
    impl State {
        action init() -> State { State { x: 0 } }
        action next(self) -> State { Self { x: self.x + 1 } }
        fn v(self) -> Int { 1 / self.x }
    }";
    let model = "init = State::init; next = State::next; view = State::v;";
    let report = check_both(&spec(body, model));
    assert!(matches!(report.outcome, Outcome::Error { .. }), "{:?}", report.outcome);
}

#[test]
fn view_supports_liveness_on_view_quotient() {
    let body = "struct State { x: Int, clk: Int }
    impl State {
        action init() -> State { State { x: 0, clk: 0 } }
        action next(self) -> State {
            Self { x: (self.x + 1) % 3, clk: self.clk + 1 }
        }
        fn v(self) -> Int { self.x }
        fn reaches_two() -> Temporal { eventually(State::is_two) }
        fn is_two(self) -> Bool { self.x == 2 }
    }";
    let model = "init = State::init; next = State::next; view = State::v; fairness = [weakly_fair(State::next)]; properties = [State::reaches_two];";
    assert_eq!(counts(&check_both(&spec(body, model))), (3, 3));
}
