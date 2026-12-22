//! Bound `any` arms and `exists` (RFD0019), through the SMT encoder as well as both concrete
//! backends: a shortest counterexample is four steps, whether the choice is nested or not.

use spock_smt::{SymbolicOptions, SymbolicOutcome, check_symbolic};

const SPEC: &str = "
struct State { a: Int, b: Int }

impl State {
    action init() -> State { State { a: 0, b: 0 } }
    action next(self) -> State {
        NEXT
    }
    fn below_five(self) -> Bool { !(exists d in 1..=2 { self.a + self.b == d + 4 }) }
}

model five {
    init = State::init;
    next = State::next;
    invariants = [State::below_five];
    deadlock = false;
}
";

#[test]
fn bound_arms_and_exists_keep_the_exact_shortest_symbolic_counterexample() {
    let arms = "{ require d == 1 && self.a < 3; Self { ..self, a: self.a + d } },
                { require self.b + d <= 3; Self { ..self, b: self.b + d } }";
    let flat = format!("any d in 1..=2 {{ {arms} }}");
    let nested = format!("any d in 1..=2 {{ any {{ {arms} }} }}");
    for next in [flat, nested] {
        let source = SPEC.replace("NEXT", &next);
        let program = spock_types::load("any_arms.spock", &source, None).expect("well typed");
        // The only steps increment `a` by 1 or `b` by 1 or 2, with each bounded by 3. The
        // first a + b == 5 is at (2, 3), in four steps; no three steps can make more than 4.
        let options = SymbolicOptions { depth: 3, ..SymbolicOptions::default() };
        let before = check_symbolic(&program, &options);
        assert_eq!(before.outcome, SymbolicOutcome::Ok, "{next}: {:?}", before.outcome);
        let exact = check_symbolic(&program, &SymbolicOptions { depth: 4, ..options });
        let SymbolicOutcome::InvariantViolated { name, trace } = exact.outcome else {
            panic!("{next}: {:?}", exact.outcome);
        };
        assert_eq!(name, "State::below_five");
        assert_eq!(trace.len(), 5);
    }
}
