//! A comprehension that is only counted, or whose least or greatest integer is all that is
//! wanted, is a loop that keeps the count or the best so far, and builds no set; and one that
//! reads nothing but its own binders and constants is worked out once, when compiling. Each
//! gives the value, and the error, the set it no longer builds gave, on both backends.

mod common;

use spock_engine::{Backend, Options, Outcome, Report, check_on};

use common::load;

/// One step to a state whose invariant is `holds`, which reads `self.s` (`{1, 2, 3}` after
/// the step, empty before it) and `self.n`.
fn check(n: i64, holds: &str, backend: Backend) -> Report {
    let source = format!(
        "struct State {{ done: Bool, n: Int, s: Set<Int> }}
        impl State {{
            action init() -> State {{ State {{ done: false, n: {n}, s: {{}} }} }}
            action next(self) -> State {{
                require !self.done;
                Self {{ ..self, done: true, s: {{1, 2, 3}} }}
            }}
            fn holds(self) -> Bool {{ !self.done || {holds} }}
        }}
        model m {{
            init = State::init; next = State::next; invariants = [State::holds];
            deadlock = false;
        }}"
    );
    let options =
        Options { workers: 1, progress: false, max_distinct: Some(10), ..Options::default() };
    check_on(&load(&source, "m"), &options, backend)
}

fn passes(n: i64, holds: &str) {
    for backend in [Backend::MachineCode, Backend::Vm] {
        let report = check(n, holds, backend);
        assert_eq!(report.outcome, Outcome::Ok, "{holds} with n = {n} on {backend:?}");
        assert_eq!(report.distinct, 2);
    }
}

fn fails(n: i64, holds: &str, message: &str) {
    for backend in [Backend::MachineCode, Backend::Vm] {
        match check(n, holds, backend).outcome {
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
fn a_count_is_the_number_of_combinations_the_filter_keeps() {
    passes(0, "{ x for x in self.s if x > 1 }.len() == 2");
    passes(0, "{ x for x in self.s if x > 5 }.len() == 0");
    passes(0, "{ (x, y) for x in self.s, y in self.s if x < y }.len() == 3");
    // A pattern binder, as GameOfLife's neighbours: the value is the element taken apart and
    // put back together.
    passes(
        0,
        "{ (dx, dy) for (dx, dy) in { (a, b) for a in self.s, b in self.s } if dx != dy }.len() == 6",
    );
    // Swapped, or with a literal beside them, the binders still read back.
    passes(2, "{ (y, 7, x) for x in self.s, y in 0..self.n }.len() == 6");
    // A later domain that reads an earlier binder.
    passes(0, "{ (x, y) for x in self.s, y in 0..x }.len() == 6");
    // Values that don't read the binders back are a set, as before: duplicates count once.
    passes(0, "{ x % 2 for x in self.s }.len() == 2");
    passes(0, "{ a for (a, b) in { (x % 2, x) for x in self.s } }.len() == 2");
}

#[test]
fn a_count_fails_as_the_set_did() {
    // The filter's error, at the element it was at.
    fails(0, "{ x for x in self.s if 6 / (x - 2) > 0 }.len() > 0", "division by zero");
    // The domain's.
    fails(0, "{ x for x in 0..(1 / self.n) }.len() > 0", "division by zero");
}

#[test]
fn a_least_or_greatest_is_the_sets() {
    passes(0, "{ x * 10 for x in self.s }.min() == 10 && { x * 10 for x in self.s }.max() == 30");
    passes(0, "{ 5 - x for x in self.s if x != 2 }.min() == 2");
    passes(0, "{ x % 2 for x in self.s }.max() == 1");
    fails(0, "{ x for x in self.s if x > 3 }.min() == 0", "min of an empty set");
    fails(0, "{ x for x in self.s if x > 3 }.max() == 0", "max of an empty set");
    // Every element is worked out, so an error after the least is still one.
    fails(0, "{ 6 / (x - 3) for x in self.s }.min() < 0", "division by zero");
}

#[test]
fn a_closed_comprehension_is_its_value() {
    passes(0, "{ (dx, dy) for dx in -1..=1, dy in -1..=1 if dx != 0 || dy != 0 }.len() == 8");
    passes(0, "{ x * 2 for x in 0..4 } == {0, 2, 4, 6}");
    passes(0, "{ k -> k * k for k in 1..=3 }[3] == 9");
    // One that fails to work out fails where it runs, and only if it does.
    fails(0, "{ 1 / x for x in -1..=1 }.len() > 0", "division by zero");
    passes(0, "self.n == 0 || { 1 / x for x in -1..=1 }.len() > 0");
}

/// A closed comprehension too large to work out while compiling is left to run where it runs,
/// so compiling it costs no more than any other. Here it never runs: a check that worked it
/// out first, 2 * 10^8 iterations on the VM's loop, took 30 s in a debug build.
#[test]
fn a_closed_comprehension_past_the_budget_is_left_to_run() {
    let big = "{ (x, y, z) for x in 0..1000, y in 0..1000, z in 0..200 if x < 0 } == {}";
    let started = std::time::Instant::now();
    passes(1, &format!("self.n == 1 || {big}"));
    let took = started.elapsed();
    assert!(took.as_secs() < 10, "compiling took {took:?}");
    // Run, it still has its value.
    passes(0, "{ (x, y) for x in 0..1100, y in 0..1000 if x < 0 } == {}");
}

#[test]
fn a_recursive_sum_overflows_only_where_the_recursion_does() {
    let run = |extra: &str, holds: &str, backend: Backend| -> Report {
        let source = format!(
            "struct State {{ done: Bool, s: Set<Int> }}
            {extra}
            impl State {{
                action init() -> State {{ State {{ done: false, s: {{}} }} }}
                action next(self) -> State {{
                    require !self.done;
                    State {{ done: true, s: {{1, 2, 3}} }}
                }}
                fn holds(self) -> Bool {{ !self.done || {holds} }}
            }}
            model m {{
                init = State::init; next = State::next; invariants = [State::holds];
                deadlock = false;
            }}"
        );
        let options =
            Options { workers: 1, progress: false, max_distinct: Some(10), ..Options::default() };
        check_on(&load(&source, "m"), &options, backend)
    };

    let assert_ok = |label: &str, extra: &str, holds: &str| {
        for backend in [Backend::MachineCode, Backend::Vm] {
            let report = run(extra, holds, backend);
            assert_eq!(report.outcome, Outcome::Ok, "{label} on {backend:?}");
            assert_eq!(report.distinct, 2);
        }
    };
    let assert_err = |label: &str, extra: &str, holds: &str, msg: &str| {
        for backend in [Backend::MachineCode, Backend::Vm] {
            match run(extra, holds, backend).outcome {
                Outcome::Error { message, .. } => {
                    assert_eq!(
                        message,
                        format!("evaluating State::holds: {msg}"),
                        "{label} on {backend:?}"
                    );
                }
                outcome => panic!("{label} on {backend:?}: expected error {msg}, got {outcome:?}"),
            }
        }
    };

    // Row 1: f(1) = MAX, f(2) = 1, f(3) = -1.
    // Recursive: MAX + (1 + (-1 + 0)) = MAX (no overflow).
    assert_ok(
        "sum MAX, 1, -1",
        "fn f(i: Int) -> Int { if i == 1 { 9223372036854775807 } else if i == 2 { 1 } else { -1 } }
         fn sum(s: Set<Int>) -> Int {
             if s.is_empty() { 0 } else { let x = choose x in s { true }; f(x) + sum(s - {x}) }
         }",
        "sum(self.s) == 9223372036854775807",
    );

    // Row 2: f(1) = -1, f(2) = 1, f(3) = MAX.
    // Recursive: -1 + (1 + (MAX + 0)) -> 1 + MAX overflows.
    assert_err(
        "sum -1, 1, MAX",
        "fn f(i: Int) -> Int { if i == 1 { -1 } else if i == 2 { 1 } else { 9223372036854775807 } }
         fn sum(s: Set<Int>) -> Int {
             if s.is_empty() { 0 } else { let x = choose x in s { true }; f(x) + sum(s - {x}) }
         }",
        "sum(self.s) == 9223372036854775807",
        "integer overflow",
    );

    // Multiplication false overflow: 2 * (MAX * (0 * 1)) = 0 (no overflow).
    assert_ok(
        "mul 2, MAX, 0",
        "fn f(i: Int) -> Int { if i == 1 { 2 } else if i == 2 { 9223372036854775807 } else { 0 } }
         fn prod(s: Set<Int>) -> Int {
             if s.is_empty() { 1 } else { let x = choose x in s { true }; f(x) * prod(s - {x}) }
         }",
        "prod(self.s) == 0",
    );

    // Multiplication missed overflow: 0 * (MAX * (2 * 1)) -> MAX * 2 overflows.
    assert_err(
        "mul 0, MAX, 2",
        "fn f(i: Int) -> Int { if i == 1 { 0 } else if i == 2 { 9223372036854775807 } else { 2 } }
         fn prod(s: Set<Int>) -> Int {
             if s.is_empty() { 1 } else { let x = choose x in s { true }; f(x) * prod(s - {x}) }
         }",
        "prod(self.s) == 0",
        "integer overflow",
    );

    // Recursive term evaluated before base: term's error must fire before base's error.
    assert_err(
        "term error before base error",
        "fn f(i: Int) -> Int { let e: Set<Int> = {}; if i == 1 { e.min() } else { i } }
         fn sum(s: Set<Int>) -> Int {
             if s.is_empty() { 1 / 0 } else { let x = choose x in s { true }; f(x) + sum(s - {x}) }
         }",
        "sum(self.s) == 0",
        "min of an empty set",
    );

    // Left-recursive sum(s - {x}) + f(x) evaluates base then terms in descending order (3, 2, 1).
    assert_err(
        "left-rec descending term error order",
        "fn f(i: Int) -> Int {
             let e: Set<Int> = {};
             if i == 1 { 1 / 0 } else if i == 3 { e.min() } else { i }
         }
         fn sum(s: Set<Int>) -> Int {
             if s.is_empty() { 0 } else { let x = choose x in s { true }; sum(s - {x}) + f(x) }
         }",
        "sum(self.s) == 0",
        "min of an empty set",
    );

    // Small magnitudes stay on the fast loop and still match the exact recursive value.
    assert_ok(
        "small sum fast path",
        "fn f(i: Int) -> Int { i * 10 }
         fn sum(s: Set<Int>) -> Int {
             if s.is_empty() { 5 } else { let x = choose x in s { true }; f(x) + sum(s - {x}) }
         }",
        "sum(self.s) == 65",
    );
    assert_ok(
        "small mul fast path",
        "fn f(i: Int) -> Int { i + 1 }
         fn prod(s: Set<Int>) -> Int {
             if s.is_empty() { 1 } else { let x = choose x in s { true }; f(x) * prod(s - {x}) }
         }",
        "prod(self.s) == 24",
    );
}
