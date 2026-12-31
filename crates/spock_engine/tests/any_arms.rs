//! A bound `any` with arms (RFD0019) on both backends: every arm for every binding, each
//! from the same state, with an arm's guard guarding only its arm. The nested spelling,
//! `any d in D { any { a, b } }`, gives the same answer, and `exists` in an invariant finds a
//! shortest counterexample. The expected numbers are worked out by hand below.

use spock_engine::{Backend, Options, Outcome, Report, Value, check_on};

/// From `(0, 0)`, `a` grows by 1 up to 3 (its arm requires `d == 1`), and `b` by 1 or 2 up to
/// 3. So the states are the 16 pairs of `0..=3`. Each state has a successor for `a` unless
/// `a == 3` (12 in all) and, for `b`, two if `b <= 1`, one if `b == 2` and none if `b == 3`
/// (5 for each `a`, 20 in all): with the initial state, 33 generated. The farthest state,
/// `(3, 3)`, takes 3 steps of `a` and 2 of `b`: 6 states deep. Were the arm's `require d == 1`
/// a guard of the whole `any`, `b` would grow only by 1, 25 would be generated and the depth
/// would be 7.
///
/// `below_five` fails where `a + b` is 5 or 6: `b` reaches 3 in 2 steps and `a` 2 in 2, so a
/// shortest counterexample has 4 steps, 5 states; no 3 steps make more than 3 + 1.
const SPEC: &str = "
struct State { a: Int, b: Int }

impl State {
    action init() -> State { State { a: 0, b: 0 } }

    action next(self) -> State {
        NEXT
    }

    fn below_five(self) -> Bool { !(exists d in 1..=2 { self.a + self.b == d + 4 }) }
}

model ok {
    init = State::init;
    next = State::next;
    deadlock = false;
}

model five {
    ..ok;
    invariants = [State::below_five];
}
";

const FLAT: &str = "any d in 1..=2 {
            { require d == 1 && self.a < 3; Self { ..self, a: self.a + d } },
            { require self.b + d <= 3; Self { ..self, b: self.b + d } },
        }";

const NESTED: &str = "any d in 1..=2 {
            any {
                { require d == 1 && self.a < 3; Self { ..self, a: self.a + d } },
                { require self.b + d <= 3; Self { ..self, b: self.b + d } },
            }
        }";

/// The first arm's `d == 1` hoisted to guard both arms: what the arms must not mean.
const HOISTED: &str = "any d in 1..=2 {
            require d == 1;
            any {
                { require self.a < 3; Self { ..self, a: self.a + d } },
                { require self.b + d <= 3; Self { ..self, b: self.b + d } },
            }
        }";

fn run(next: &str, model: &str, backend: Backend) -> Report {
    let source = SPEC.replace("NEXT", next);
    run_source(&source, model, backend)
}

fn run_source(source: &str, model: &str, backend: Backend) -> Report {
    let program = spock_types::load("any_arms.spock", source, Some(model))
        .unwrap_or_else(|e| panic!("{}", e.render("any_arms.spock", source)));
    let options = Options { workers: 1, progress: false, max_distinct: None, ..Options::default() };
    check_on(&program, &options, backend)
}

#[test]
fn every_arm_for_every_binding_steps_from_the_same_state() {
    for next in [FLAT, NESTED] {
        for backend in [Backend::MachineCode, Backend::Vm] {
            let report = run(next, "ok", backend);
            assert_eq!(report.outcome, Outcome::Ok, "{backend:?} {next}");
            assert_eq!(
                (report.distinct, report.generated, report.depth),
                (16, 33, 6),
                "{backend:?} {next}"
            );
        }
    }
    let hoisted = run(HOISTED, "ok", Backend::MachineCode);
    assert_eq!((hoisted.distinct, hoisted.generated, hoisted.depth), (16, 25, 7));
}

/// Independently witness every expected state, not only the aggregate counts: each target
/// is reachable in exactly `a + ceil(b / 2)` steps. Together with the 16-state count above,
/// this identifies the entire reachable state set, for each spelling and backend.
#[test]
fn the_exact_reachable_states_are_all_pairs_from_zero_through_three() {
    for next in [FLAT, NESTED] {
        for backend in [Backend::MachineCode, Backend::Vm] {
            for a in 0..=3 {
                for b in 0..=3 {
                    let source = SPEC.replace("NEXT", next).replace(
                        "!(exists d in 1..=2 { self.a + self.b == d + 4 })",
                        &format!("self.a != {a} || self.b != {b}"),
                    );
                    let report = run_source(&source, "five", backend);
                    let Outcome::InvariantViolated { trace, .. } = &report.outcome else {
                        panic!("{backend:?} ({a}, {b}): {:?}", report.outcome);
                    };
                    let last = trace.last().expect("nonempty counterexample");
                    assert_eq!(last.fields, [Value::Int(a), Value::Int(b)]);
                    let len = usize::try_from(a + (b + 1) / 2 + 1).expect("small depth");
                    assert_eq!(trace.len(), len, "{backend:?} ({a}, {b}) {next}");
                }
            }
        }
    }
}

#[test]
fn exists_in_an_invariant_finds_a_shortest_counterexample() {
    for next in [FLAT, NESTED] {
        for backend in [Backend::MachineCode, Backend::Vm] {
            let report = run(next, "five", backend);
            let Outcome::InvariantViolated { name, trace } = &report.outcome else {
                panic!("{backend:?}: {:?}", report.outcome);
            };
            assert_eq!(name, "State::below_five");
            assert_eq!(trace.len(), 5, "{backend:?} {next}");
        }
    }
}

#[test]
fn enabled_records_only_the_decisions_it_reaches() {
    let source = "
        struct State { n: Int }
        impl State {
            action init() -> State { State { n: 0 } }
            action probe(self) -> State {
                if self.n == 0 { self } else { State { n: 1 } }
            }
            action next(self) -> State {
                require enabled(self.probe());
                self
            }
        }
        model m { init = State::init; next = State::next; }";
    let program = spock_types::load("any_arms.spock", source, Some("m")).unwrap();
    let options = Options { workers: 1, ..Options::exact() };
    let (report, arms) = spock_engine::check_arms(&program, &options);
    assert_eq!(report.outcome, Outcome::Ok);
    assert_eq!((report.distinct, report.generated), (1, 2));
    assert_eq!(arms.len(), 2, "{arms:?}");
    for (arm, hit) in arms {
        assert_eq!(arm.kind, spock_engine::ArmKind::If);
        assert_eq!(hit, arm.index == 0, "{arm:?}");
    }
}

#[test]
fn an_empty_choice_takes_no_arm() {
    let source = "
        struct State { n: Int }
        impl State {
            action init() -> State { State { n: 0 } }
            action next(self) -> State {
                any i in 0..self.n {
                    let v = if self.n == 0 { 1 } else { 2 };
                    State { n: v }
                }
            }
        }
        model m { init = State::init; next = State::next; deadlock = false; }";
    let program = spock_types::load("any_arms.spock", source, Some("m")).unwrap();
    let (report, arms) = spock_engine::check_arms(&program, &Options::exact());
    assert_eq!(report.outcome, Outcome::Ok);
    assert_eq!((report.distinct, report.generated), (1, 1));
    assert_eq!(arms.len(), 2);
    assert!(arms.iter().all(|(_, hit)| !hit), "{arms:?}");
}
