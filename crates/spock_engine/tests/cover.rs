//! `cover_actions` (RFD0016): after a check passes, a shortest behavior ending in a
//! step of each action of `next`, and the actions no reachable state takes. The answers must
//! preserve ordinary model-check outcomes, including budget and constraint boundaries.

mod common;

use spock_engine::{Coverage, Options, Outcome, Report, cover_actions};
use spock_ir::{Program, Seen};

use common::load;

fn cover(program: &Program) -> (Report, Option<Coverage>) {
    assert_eq!(program.validate(), Ok(()));
    let options = |workers| Options {
        workers,
        progress: false,
        max_distinct: Some(100_000),
        ..Options::exact()
    };
    let (one, one_cov) = cover_actions(program, &options(1));
    let checked = spock_engine::check(program, &options(1));
    assert_eq!(one.outcome, checked.outcome);
    assert_eq!(
        (one.distinct, one.generated, one.depth),
        (checked.distinct, checked.generated, checked.depth)
    );
    let reduced = spock_engine::check(
        program,
        &Options { workers: 1, progress: false, max_distinct: Some(100_000), ..Options::default() },
    );
    assert_eq!(one.outcome, reduced.outcome);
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

#[test]
fn a_budget_stop_retains_reached_goals_but_never_calls_the_rest_unreachable() {
    let program = load(COUNTER, "m");
    for max in [0, 1, 2] {
        let opts =
            Options { workers: 1, progress: false, max_distinct: Some(max), ..Options::default() };
        let (report, coverage) = cover_actions(&program, &opts);
        assert!(matches!(report.outcome, Outcome::Error { .. }));
        let coverage = coverage.expect("partial coverage on the explicit state limit");
        assert!(!coverage.complete);
        assert_eq!(
            spock_engine::Status::of(
                false,
                coverage.complete,
                coverage.constrained,
                coverage.depth
            ),
            spock_engine::Status::BudgetExhausted { depth: coverage.depth }
        );
        for (_, witness) in &coverage.witnesses {
            assert!(witness.len() - 1 <= coverage.depth);
        }
    }
}

#[test]
fn state_and_step_constraints_exclude_their_witnesses() {
    let source = COUNTER.replace("action next(self)",
        "fn low(self) -> Bool { self.x < 2 }\nfn rising(self, after: State) -> Bool { after.x > self.x }\naction next(self)");
    for constraint in ["constraints = [State::low];", "step_constraints = [State::rising];"] {
        let source = format!("{source} model limited {{ ..m; {constraint} }}");
        let program = load(&source, "limited");
        let (_, coverage) = cover(&program);
        let coverage = coverage.unwrap();
        assert!(coverage.complete);
        assert!(coverage.constrained);
        assert!(
            coverage
                .unreachable
                .iter()
                .any(|id| program.actions[id.index()].name == "State::finish")
        );
        assert_eq!(
            spock_engine::Status::of(false, true, true, coverage.depth),
            spock_engine::Status::UnreachableWithinConstraints
        );
    }
}

#[test]
fn concrete_witnesses_replay_under_symmetry() {
    let source = "
        type P;
        struct State { seen: Set<P> }
        impl State {
            action init() -> State { State { seen: {} } }
            action visit(self, p: P) -> State { require !(p in self.seen); Self { seen: self.seen | {p} } }
            action done(self) -> State { require self.seen.len() == 2; self }
            action next(self) -> State { any { any p: P { self.visit(p) }, self.done() } }
        }
        model m { type P = {a, b}; init = State::init; next = State::next; symmetry = [P]; deadlock = false; }
    ";
    let program = load(source, "m");
    let (_, coverage) = cover(&program);
    for (_, witness) in coverage.unwrap().witnesses {
        let trace = spock_ir::Trace {
            events: witness
                .iter()
                .enumerate()
                .map(|(i, s)| spock_ir::Event {
                    action: s.action.map(|a| (a, s.args.iter().cloned().map(Seen::Is).collect())),
                    state: Seen::Fields(s.fields.iter().cloned().map(Seen::Is).collect()),
                    line: i as u32 + 1,
                    stutter: false,
                    derived: Seen::Unknown,
                })
                .collect(),
            ..spock_ir::Trace::default()
        };
        // Trace checking intentionally has no symmetry quotient: a concrete witness must
        // still be a behavior of the original model.
        let mut plain = program.clone();
        plain.model.symmetry.clear();
        let report =
            spock_engine::validate(&plain, &trace, &spock_engine::trace::Options::default());
        assert!(
            matches!(report.outcome, spock_engine::trace::Outcome::Matches { .. }),
            "{report:?}"
        );
    }
}
