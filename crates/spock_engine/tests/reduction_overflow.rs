//! A write-only field is still observable when evaluating its value fails.
//! Exercise source lowering and search together, with one reduction at a time.

mod common;

use spock_engine::{Backend, Options, Outcome, check_on};

fn model(value: &str) -> spock_ir::Program {
    let source = format!(
        "struct State {{ live: Bool, spare: Int }}
         fn sum(s: Set<Int>) -> Int {{
             if s.is_empty() {{ 0 }} else {{
                 let x = choose x in s {{ true }};
                 x + sum(s - {{x}})
             }}
         }}
         impl State {{
             action init() -> State {{ State {{ live: true, spare: 0 }} }}
             action next(self) -> State {{
                 any {{ self, State {{ live: self.live, spare: {value} }} }}
             }}
             fn holds(self) -> Bool {{ self.live }}
         }}
         model m {{ init = State::init; next = State::next; invariants = [State::holds]; }}"
    );
    common::load(&source, "m")
}

fn exact() -> Options {
    Options { workers: 1, ..Options::exact() }
}

fn coi() -> Options {
    Options { coi: true, ..exact() }
}

fn por() -> Options {
    Options { por: true, ..exact() }
}

fn keeps_overflow(value: &str, backend: Backend) {
    let program = model(value);
    for options in [exact(), coi(), por()] {
        let outcome = check_on(&program, &options, backend).outcome;
        assert!(
            matches!(&outcome, Outcome::Error { message, .. }
                if message.contains("integer overflow")),
            "{value} on {backend:?} with COI={} POR={} gave {outcome:?}",
            options.coi,
            options.por,
        );
    }
}

#[test]
fn coi_projects_a_harmless_write() {
    let program = model("1");
    let full = check_on(&program, &exact(), Backend::Vm);
    let projected = check_on(&program, &coi(), Backend::Vm);
    assert_eq!(full.outcome, Outcome::Ok);
    assert_eq!(projected.outcome, Outcome::Ok);
    assert_eq!((full.distinct, projected.distinct), (2, 1));
}

#[test]
fn a_dead_write_still_exposes_checked_arithmetic() {
    for backend in [Backend::Vm, Backend::MachineCode] {
        for value in [
            "9223372036854775807 + 1",
            // Each summand fits. The checked addition occurs in the recursive fold.
            "sum({9223372036854775807, 1})",
            // The negative literal fits. Only the subtraction is undefined.
            "-9223372036854775808 - 1",
        ] {
            keeps_overflow(value, backend);
        }
    }
}
