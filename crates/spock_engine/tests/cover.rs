//! `cover_actions` (RFD0008, slice 4): after a check passes, a shortest behavior ending in a
//! step of each action of `next`, and the actions no reachable state takes. The answers must
//! not depend on the number of workers (every check here runs with 1 and 4).

mod common;

use spock_engine::{Coverage, Options, Outcome, Report, cover_actions};
use spock_ir::Program;

use common::load;

fn cover(program: &Program) -> (Report, Option<Coverage>) {
    assert_eq!(program.validate(), Ok(()));
    let options = |workers| Options { workers, progress: false, max_distinct: Some(100_000) };
    let (one, one_cov) = cover_actions(program, &options(1));
    let (four, four_cov) = cover_actions(program, &options(4));
    assert_eq!(one.outcome, four.outcome, "1 and 4 workers disagree");
    assert_eq!(one_cov, four_cov, "1 and 4 workers disagree on coverage");
    (one, one_cov)
}

/// Each witness as (action name, the names of its steps after init).
fn names(program: &Program, coverage: &Coverage) -> Vec<(String, Vec<String>)> {
    let name = |id: spock_ir::ActionId| program.actions[id.index()].name.clone();
    coverage
        .witnesses
        .iter()
        .map(|(id, trace)| {
            assert!(trace[0].action.is_none(), "a witness starts at an initial state");
            let steps = trace[1..].iter().map(|s| name(s.action.expect("a named step"))).collect();
            (name(*id), steps)
        })
        .collect()
}

const COUNTER: &str = "
    struct State { x: Int, done: Bool }
    impl State {
        action init() -> State { State { x: 0, done: false } }
        action inc(self) -> State { require self.x < 3; State { ..self, x: self.x + 1 } }
        action finish(self) -> State { require self.x == 3; State { ..self, done: true } }
        action never(self) -> State { require self.x > 10; State { ..self, x: 0 } }
        action next(self) -> State { any { self.inc(), self.finish(), self.never() } }
    }
    model m { init = State::init; next = State::next; deadlock = false; }
";

#[test]
fn each_reachable_action_gets_a_shortest_behavior_and_the_rest_are_unreachable() {
    let program = load(COUNTER, "m");
    let (report, coverage) = cover(&program);
    assert_eq!(report.outcome, Outcome::Ok);
    let coverage = coverage.expect("coverage of a passing check");
    assert_eq!(
        names(&program, &coverage),
        vec![
            ("State::inc".to_string(), vec!["State::inc".to_string()]),
            (
                "State::finish".to_string(),
                ["inc", "inc", "inc", "finish"].map(|a| format!("State::{a}")).to_vec()
            ),
        ]
    );
    let unreachable: Vec<_> =
        coverage.unreachable.iter().map(|id| program.actions[id.index()].name.clone()).collect();
    assert_eq!(unreachable, vec!["State::never".to_string()]);
}

#[test]
fn a_witness_ends_in_the_state_its_last_step_makes() {
    let program = load(COUNTER, "m");
    let (_, coverage) = cover(&program);
    let coverage = coverage.expect("coverage");
    let (_, finish) = &coverage.witnesses[1];
    let last = finish.last().expect("a step");
    // `done` is the second field.
    assert_eq!(last.fields[1], spock_engine::Value::Bool(true));
}

#[test]
fn a_violation_has_no_coverage() {
    let source = format!("{COUNTER} model bad {{ ..m; invariants = [State::small]; }}").replace(
        "action next(self)",
        "fn small(self) -> Bool { self.x < 2 }\n        action next(self)",
    );
    let program = load(&source, "bad");
    let (report, coverage) = cover(&program);
    assert!(matches!(report.outcome, Outcome::InvariantViolated { .. }), "{:?}", report.outcome);
    assert_eq!(coverage, None);
}

#[test]
fn arguments_are_the_ones_the_step_was_named_with() {
    let source = "
        type P;
        struct State { seen: Set<P> }
        impl State {
            action init() -> State { State { seen: {} } }
            action visit(self, p: P) -> State {
                require !(p in self.seen);
                State { seen: self.seen | {p} }
            }
            action next(self) -> State { any p: P { self.visit(p) } }
        }
        model m { type P = {a, b}; init = State::init; next = State::next; deadlock = false; }
    ";
    let program = load(source, "m");
    let (_, coverage) = cover(&program);
    let coverage = coverage.expect("coverage");
    let (_, trace) = &coverage.witnesses[0];
    assert_eq!(trace.len(), 2);
    assert_eq!(trace[1].args.len(), 1, "visit's one argument after self");
}
