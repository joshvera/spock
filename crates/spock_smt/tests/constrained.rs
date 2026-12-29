//! Constraint evaluation must stop at the first exclusion, as in explicit search.

use spock_engine::{Backend, Options, Outcome, check_on};
use spock_smt::{Solver, SymbolicOptions, SymbolicOutcome, check_symbolic};

const COUNTER: &str = r#"
struct State { x: Int }
impl State {
    action init() -> State { State { x: 0 } }
    action mixed() -> State { any x in {0, 5} { State { x } } }
    action next(self) -> State { Self { x: self.x + 1 } }
    fn c_err(self) -> Bool { 12 / (5 - self.x) > 0 }
    fn le4(self) -> Bool { self.x <= 4 }
    fn le9(self) -> Bool { self.x <= 9 }
    fn nonneg(self) -> Bool { self.x >= 0 }
    fn within(self, next: State) -> Bool { next.x <= 4 }
    fn s_err(self, next: State) -> Bool { 12 / (5 - next.x) > 0 }
}
model errs {
    init = State::init; next = State::next;
    constraints = [State::c_err, State::le4];
    invariants = [State::nonneg]; deadlock = false;
}
model errs_not { ..errs; constraints = [State::le4, State::c_err]; }
model init_err { ..errs; init = State::mixed; }
model init_cut { ..errs_not; init = State::mixed; }
model step_errs { ..errs; step_constraints = [State::s_err]; constraints = [State::le9]; }
model step_errs_not { ..step_errs; constraints = [State::le4]; }
model step_short { ..step_errs; step_constraints = [State::within, State::s_err]; }
"#;

#[test]
fn symbolic_constraints_stop_at_the_first_exclusion() {
    for (model, depth, error) in [
        ("init_err", 0, true),
        ("init_cut", 0, false),
        ("errs", 5, true),
        ("step_errs", 5, true),
        ("errs_not", 5, false),
        ("step_errs_not", 5, false),
        ("step_short", 5, false),
    ] {
        let p = spock_types::load("counter.spock", COUNTER, Some(model)).unwrap();
        let options = Options { workers: 1, ..Options::exact() };
        for backend in [Backend::Vm, Backend::MachineCode] {
            let outcome = check_on(&p, &options, backend).outcome;
            if error {
                assert!(
                    matches!(&outcome, Outcome::Error { message, .. } if message.contains("division by zero")),
                    "{model} on {backend:?}: {outcome:?}"
                );
            } else {
                assert_eq!(outcome, Outcome::Ok, "{model} on {backend:?}");
            }
        }

        let options = SymbolicOptions { depth, solver: Solver::Native, ..Default::default() };
        let outcome = check_symbolic(&p, &options).outcome;
        if error {
            assert!(
                matches!(&outcome, SymbolicOutcome::Error { message, trace, .. }
                if message.contains("division by zero") && trace.len() == depth + 1),
                "{model}: {outcome:?}"
            );
        } else {
            assert_eq!(outcome, SymbolicOutcome::Ok, "{model}");
        }
    }
}
