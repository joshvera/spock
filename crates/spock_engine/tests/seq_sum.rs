//! Sequence comprehensions (`[v for x in s if p]`) and sums (`sum x in s { e }`), F0012: a
//! sequence comprehension keeps its domain's order, a sum adds every value its binders give,
//! and both give the same values, and the same errors, on both backends.

mod common;

use spock_engine::{Backend, Options, Outcome, Report, check_on};

use common::load;

/// One step to a state whose invariant is `holds`, which reads `self.q` (`[3, 1, 2]` after
/// the step, empty before it), `self.s` (`{1, 2, 3}` after) and `self.m` (`{1 -> 10, 2 -> 20}`
/// after).
fn check(holds: &str, backend: Backend) -> Report {
    let source = format!(
        "struct State {{ done: Bool, q: Seq<Int>, s: Set<Int>, m: Map<Int, Int> }}
        impl State {{
            action init() -> State {{ State {{ done: false, q: [], s: {{}}, m: {{}} }} }}
            action next(self) -> State {{
                require !self.done;
                Self {{ ..self, done: true, q: [3, 1, 2], s: {{1, 2, 3}}, m: {{1 -> 10, 2 -> 20}} }}
            }}
            fn holds(self) -> Bool {{ !self.done || {holds} }}
        }}
        model m {{
            init = State::init; next = State::next; invariants = [State::holds];
            deadlock = false;
        }}"
    );
    let options =
        Options { workers: 1, progress: false, max_distinct: Some(10), expected_distinct: None };
    check_on(&load(&source, "m"), &options, backend)
}

fn passes(holds: &str) {
    for backend in [Backend::MachineCode, Backend::Vm] {
        let report = check(holds, backend);
        assert_eq!(report.outcome, Outcome::Ok, "{holds} on {backend:?}");
        assert_eq!(report.distinct, 2);
    }
}

fn violates(holds: &str) {
    for backend in [Backend::MachineCode, Backend::Vm] {
        let outcome = check(holds, backend).outcome;
        assert!(
            matches!(outcome, Outcome::InvariantViolated { .. }),
            "{holds} on {backend:?}: {outcome:?}"
        );
    }
}

fn fails(holds: &str, message: &str) {
    for backend in [Backend::MachineCode, Backend::Vm] {
        match check(holds, backend).outcome {
            Outcome::Error { message: m, .. } => {
                assert_eq!(
                    m,
                    format!("evaluating State::holds: {message}"),
                    "{holds} on {backend:?}"
                )
            }
            outcome => panic!("{holds} on {backend:?}: not an error: {outcome:?}"),
        }
    }
}

#[test]
fn a_sequence_comprehension_keeps_its_domains_order() {
    passes("[x * 10 for x in self.q] == [30, 10, 20]");
    passes("[x for x in self.q if x != 1] == [3, 2]");
    passes("[x for x in self.q if x > 5] == []");
    // Over a set or a range, the set's order; nested binders, the outer one slowest.
    passes("[x for x in self.s] == [1, 2, 3]");
    passes(
        "[(x, y) for x in self.q, y in 0..2] == [(3, 0), (3, 1), (1, 0), (1, 1), (2, 0), (2, 1)]",
    );
    // Duplicates stay, as in a sequence.
    passes("[x % 2 for x in self.q] == [1, 1, 0]");
    // Indices, as `take` and `skip` use them.
    passes("[self.q[i] for i in 0..self.q.len() if i >= 1] == [1, 2]");
    violates("[x for x in self.q] == [1, 2, 3]");
}

#[test]
fn a_sum_adds_every_value() {
    passes("(sum x in self.q { x }) == 6");
    passes("(sum x in self.s { x * x }) == 14");
    passes("(sum k in self.m.keys() { self.m[k] }) == 30");
    passes("(sum x in self.q, y in self.s { x * y }) == 36");
    passes("(sum x in [y for y in self.q if y > 1] { 1 }) == 2");
    passes("(sum x in self.s { if x > 5 { 1 } else { 0 } }) == 0");
    violates("(sum x in self.q { x }) == 7");
}

#[test]
fn a_sum_fails_as_its_values_do() {
    fails("(sum x in self.q { 6 / (x - 1) }) > 0", "division by zero");
    fails("(sum x in self.q { 9223372036854775807 }) > 0", "integer overflow");
}
