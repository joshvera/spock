//! What an action's loops don't change is worked out less often: a statement that reads no
//! local of a loop leaves it when nobody can tell, and a costly value that has to stay is
//! computed once each time the loop around it starts. Neither may change the successors,
//! their order or the errors. These specs would tell: a statement moved past what can fail,
//! or a value kept after what it reads has changed, changes their answer. Every count is by
//! hand.

mod common;

use spock_engine::{Outcome, Report, Value};

use common::{check_both, load};

/// One step from a state with `z = 0`, `m` and `s` empty and `n = 99999999`, by `next`,
/// logging triples.
fn check(next: &str) -> Report {
    let source = format!(
        "struct State {{
            z: Int,
            done: Bool,
            log: Set<(Int, Int, Int)>,
            m: Map<Int, Int>,
            s: Seq<Int>,
            n: Int,
        }}
        const LOW: Int = -9223372036854775807 - 1;
        fn same(x: Int) -> Int {{ x }}
        fn tenth(x: Int) -> Int {{ 10 / x }}
        impl State {{
            action init() -> State {{
                State {{ z: 0, done: false, log: {{}}, m: {{}}, s: [], n: 99999999 }}
            }}
            action put(self, a: Int, b: Int) -> State {{
                let p = same(a) + 0;
                Self {{ ..self, done: true, log: {{(p, b, 0)}} }}
            }}
            action next(self) -> State {{
                require !self.done;
                {next}
            }}
            fn calm(self) -> Bool {{ all t in self.log {{ t.0 + t.1 != 3 }} }}
        }}
        model m {{
            init = State::init;
            next = State::next;
            invariants = [State::calm];
            deadlock = false;
        }}"
    );
    check_both(&load(&source, "m"))
}

/// The distinct states and the depth of a run that ends well.
fn counts(report: &Report) -> (u64, u32) {
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.outcome);
    (report.distinct, report.depth)
}

/// The message of a run's error.
fn error(report: &Report) -> &str {
    match &report.outcome {
        Outcome::Error { message, .. } => message,
        outcome => panic!("not an error: {outcome:?}"),
    }
}

#[test]
fn a_require_on_outer_locals_rules_out_the_same_successors() {
    // a < b: (0, 1), (0, 2), (1, 2), each with c in 0..=1.
    let report = check(
        "any a in 0..=2, b in 0..=2, c in 0..=1 {
            require a < b;
            Self { ..self, done: true, log: {(a, b + 3, c)} }
        }",
    );
    assert_eq!(counts(&report), (7, 2));
}

#[test]
fn a_require_stays_behind_a_statement_that_can_fail() {
    // With c = 0 the division fails before the require would rule the branch out.
    let report = check(
        "any c in 0..=1 {
            let q = 10 / (self.z + c);
            require self.z == 1;
            Self { ..self, done: true, log: {(q, c, 0)} }
        }",
    );
    assert_eq!(error(&report), "computing the successors of a state: division by zero");
}

#[test]
fn a_require_stays_inside_a_loop_whose_domain_can_fail() {
    let report = check(
        "any c in 0..=(10 / self.z) {
            require self.z == 1;
            Self { ..self, done: true, log: {(c, 0, 0)} }
        }",
    );
    assert_eq!(error(&report), "computing the successors of a state: division by zero");
}

#[test]
fn a_statement_that_can_fail_stays_in_a_loop_that_doesnt_run() {
    // 1..=0 is empty: the division never runs, and only the second branch steps.
    let report = check(
        "any {
            any c in 1..=0 {
                let q = 10 / self.z;
                Self { ..self, done: true, log: {(q, c, 0)} }
            },
            Self { ..self, done: true },
        }",
    );
    assert_eq!(counts(&report), (2, 2));
}

#[test]
fn every_operation_that_can_fail_stays_in_a_loop_that_doesnt_run() {
    for e in [
        "self.m[1]",
        "self.s[0]",
        "self.s.head()",
        "self.s.tail().len()",
        "self.m.keys().min()",
        "self.m.keys().max()",
        "10 % self.z",
        "-(self.z - 9223372036854775807 - 1)",
        "self.z + 9223372036854775807 + 1",
        "(self.z + 2) * 9223372036854775807",
        "choose x in self.m.keys() { true }",
        "self.s.slice(0, 1).len()",
        "(0..=(self.z + 99999999)).len()",
        "(0..=99999999).len()",
        "(0..=self.n).len()",
        "-LOW",
        "tenth(self.z)",
        // A set or a map of more elements than the runtime builds (`tests/build_limit.rs`).
        // In the last, nothing but the number of pairs can fail.
        "{ y for y in 0..=self.n }.len()",
        "{ k -> 0 for k in 0..=self.n }.len()",
        "{ (a, b) for a in 0..=4096, b in 0..=4096 }.len()",
    ] {
        let report = check(&format!(
            "any {{
                any c in 1..=0 {{
                    let q = {e};
                    Self {{ ..self, done: true, log: {{(q, c, 0)}} }}
                }},
                Self {{ ..self, done: true }},
            }}"
        ));
        assert_eq!(counts(&report), (2, 2), "{e}");
    }
}

#[test]
fn a_statement_reading_a_local_that_stays_stays_too() {
    let report = check(
        "any c in 0..=2 {
            let q = same(c) + 0;
            require q < 2;
            Self { ..self, done: true, log: {(q + 4, 0, 0)} }
        }",
    );
    assert_eq!(counts(&report), (3, 2));
}

#[test]
fn a_value_kept_in_a_loop_follows_the_loop_around_it() {
    // `same(a) + 0` can fail, so it stays, and is kept while b's loop runs. The loops are over
    // sets here and over ranges below, which start in two ways.
    let report = check(
        "any a in {0, 1, 2} {
            any b in {0, 1} {
                let p = same(a) + 0;
                Self { ..self, done: true, log: {(p + 4, b, 0)} }
            }
        }",
    );
    assert_eq!(counts(&report), (7, 2));
}

#[test]
fn a_value_kept_in_the_innermost_loop_follows_the_middle_one() {
    let report = check(
        "any a in 0..=1 {
            any b in 0..=1 {
                any c in 0..=1 {
                    let p = same(b) + 0;
                    Self { ..self, done: true, log: {(a + 4, p, c)} }
                }
            }
        }",
    );
    assert_eq!(counts(&report), (9, 2));
}

#[test]
fn a_value_of_a_kept_value_follows_the_loop_the_first_follows() {
    let report = check(
        "any a in 0..=2 {
            any b in 0..=1 {
                let p = same(a) + 0;
                let r = same(p) + 0;
                Self { ..self, done: true, log: {(r + 4, b, 0)} }
            }
        }",
    );
    assert_eq!(counts(&report), (7, 2));
}

#[test]
fn a_value_kept_in_a_called_action_follows_its_arguments() {
    // put(a, b) logs (a, b, 0): (1, 2, 0) and (2, 1, 0) break calm, so a stays below 1.
    let report = check("any a in 0..=0, b in 0..=1 { self.put(a + 4, b) }");
    assert_eq!(counts(&report), (3, 2));
    let report = check("any a in 4..=6, b in 0..=1 { self.put(a, b) }");
    assert_eq!(counts(&report), (7, 2));
}

#[test]
fn the_first_violation_in_order_is_still_reported() {
    // In order: (0, 1), (0, 2), (1, 0), then (1, 2), the first whose sum is 3.
    let report = check(
        "any a in 0..=2, b in 0..=2 {
            require a != b;
            Self { ..self, done: true, log: {(a, b, 0)} }
        }",
    );
    let Outcome::InvariantViolated { name, trace } = &report.outcome else {
        panic!("not a violation: {:?}", report.outcome);
    };
    assert_eq!((name.as_str(), trace.len()), ("State::calm", 2));
    let tuple = |a, b| Value::Tuple(vec![Value::Int(a), Value::Int(b), Value::Int(0)]);
    assert_eq!(trace[1].fields[2], Value::Set(vec![tuple(1, 2)]));
}

#[test]
fn a_range_goes_over_large_integers_as_over_small_ones() {
    // 2^55 doesn't fit a word's payload. Each range has four integers, and each makes its
    // own successor, whose triple's first two numbers never sum to 3.
    for (lo, hi) in [
        ("36028797018963966", "36028797018963969"),
        ("36028797018963968", "36028797018963971"),
        ("-36028797018963970", "-36028797018963967"),
        ("2", "5"),
    ] {
        let report = check(&format!(
            "any a in {lo}..={hi} {{
                let k = (a % 4 + 4) % 4;
                Self {{ ..self, done: true, log: {{(k, 7, a - {lo})}} }}
            }}"
        ));
        assert_eq!(counts(&report), (5, 2), "{lo}..={hi}");
    }
    // A range whose end is below its start is empty, with either end large.
    for (lo, hi) in [("36028797018963968", "2"), ("2", "-36028797018963968"), ("5", "4")] {
        let report = check(&format!(
            "any {{
                any a in {lo}..={hi} {{ Self {{ ..self, done: true, log: {{(a, a, a)}} }} }},
                Self {{ ..self, z: 1, done: true }},
            }}"
        ));
        assert_eq!(counts(&report), (2, 2), "{lo}..={hi}");
    }
}

#[test]
fn a_fused_domain_reaches_the_same_first_error_as_the_set() {
    let run = |holds: &str| -> Report {
        let source = format!(
            "struct State {{ done: Bool }}
            fn g(i: Int) -> Int {{ 3 - i }}
            impl State {{
                action init() -> State {{ State {{ done: false }} }}
                action next(self) -> State {{ require !self.done; State {{ done: true }} }}
                fn holds(self) -> Bool {{ !self.done || {holds} }}
            }}
            model m {{
                init = State::init; next = State::next; invariants = [State::holds];
                deadlock = false;
            }}"
        );
        check_both(&load(&source, "m"))
    };

    // {g(x) for x in 1..=3 if self.done} = {0, 1, 2}. At y = 0, body returns false before
    // reaching y = 2 where 10 / (y - 2) would divide by zero.
    let report = run(
        "!(all y in {g(x) for x in 1..=3 if self.done} { if y == 0 { false } else { 10 / (y - 2) != 77 } })",
    );
    assert_eq!(counts(&report), (2, 2));

    // Mirror: at y = 0, body divides by zero before reaching y = 2 where it would return false.
    let report = run(
        "!(all y in {g(x) for x in 1..=3 if self.done} { if y == 2 { false } else { 10 / y != 77 } })",
    );
    assert_eq!(error(&report), "evaluating State::holds: division by zero");
}

#[test]
fn an_error_in_a_later_element_isnt_skipped() {
    let run = |holds: &str| -> Report {
        let source = format!(
            "struct State {{ done: Bool }}
            impl State {{
                action init() -> State {{ State {{ done: false }} }}
                action next(self) -> State {{ require !self.done; State {{ done: true }} }}
                fn holds(self) -> Bool {{ !self.done || {holds} }}
            }}
            model m {{
                init = State::init; next = State::next; invariants = [State::holds];
                deadlock = false;
            }}"
        );
        check_both(&load(&source, "m"))
    };

    // Filter error at x = 2 must not be skipped when `all` exits early at x = 1.
    let report = run(
        "!(all y in {x for x in 1..=3 if self.done && (x == 1 || 10 / (x - 2) != 0)} { false })",
    );
    assert_eq!(error(&report), "evaluating State::holds: division by zero");

    // Value error at x = 2 must not be skipped when `all` exits early at x = 1.
    let report = run(
        "!(all y in {if x == 1 { 1 } else { 10 / (x - 2) } for x in 1..=3 if self.done} { false })",
    );
    assert_eq!(error(&report), "evaluating State::holds: division by zero");

    // Membership in a SetOf must not skip a filter or value error on a later element.
    let report = run("1 in {x for x in 1..=3 if self.done && (x == 1 || 10 / (x - 2) != 0)}");
    assert_eq!(error(&report), "evaluating State::holds: division by zero");

    let report = run("1 in {if x == 1 { 1 } else { 10 / (x - 2) } for x in 1..=3 if self.done}");
    assert_eq!(error(&report), "evaluating State::holds: division by zero");
}

#[test]
fn cartesian_membership_doesnt_skip_a_later_domain_error() {
    let source = "struct State { done: Bool, n: Int }
        impl State {
            action init() -> State { State { done: false, n: 1 } }
            action next(self) -> State { require !self.done; State { done: true, n: 0 } }
            fn holds(self) -> Bool {
                !self.done || (9, 0) in {(a, b) for a in 1..=2, b in {10 / self.n}}
            }
        }
        model m {
            init = State::init; next = State::next; invariants = [State::holds];
            deadlock = false;
        }";
    let report = check_both(&load(source, "m"));
    assert_eq!(error(&report), "evaluating State::holds: division by zero");
}

#[test]
fn all_over_a_sequences_elements_sees_every_element() {
    let run = |seq: &str, holds: &str| -> Report {
        let source = format!(
            "struct State {{ s: Seq<Int>, done: Bool }}
            impl State {{
                action init() -> State {{ State {{ s: {seq}, done: false }} }}
                action next(self) -> State {{ require !self.done; Self {{ ..self, done: true }} }}
                fn holds(self) -> Bool {{ !self.done || ({holds}) }}
            }}
            model m {{
                init = State::init; next = State::next; invariants = [State::holds];
                deadlock = false;
            }}"
        );
        check_both(&load(&source, "m"))
    };

    // Empty sequence: `all` holds vacuously, `exists` and `in` are false.
    assert_eq!(counts(&run("[]", "all x in self.s.elements() { x > 0 }")), (2, 2));
    assert_eq!(counts(&run("[]", "!(exists x in self.s.elements() { true })")), (2, 2));
    assert_eq!(counts(&run("[]", "!(1 in self.s.elements())")), (2, 2));

    // Unsorted sequence with duplicates: every element, including the last, is visited.
    assert_eq!(
        counts(&run("[3, 1, 3, 2, 1]", "all x in self.s.elements() { x >= 1 && x <= 3 }")),
        (2, 2)
    );
    assert_eq!(counts(&run("[3, 1, 3, 2, 4]", "exists x in self.s.elements() { x == 4 }")), (2, 2));
    assert_eq!(counts(&run("[3, 1, 3, 2, 4]", "4 in self.s.elements()")), (2, 2));
    assert_eq!(counts(&run("[3, 1, 3, 2, 4]", "!(5 in self.s.elements())")), (2, 2));

    // Negative control: a bad element at the very end of the sequence must fail the invariant.
    let report = run("[1, 2, 2, 1, 9]", "all x in self.s.elements() { x <= 5 }");
    let Outcome::InvariantViolated { name, trace } = &report.outcome else {
        panic!("expected invariant violation, got {:?}", report.outcome);
    };
    assert_eq!((name.as_str(), trace.len()), ("State::holds", 2));
}

#[test]
fn a_body_that_can_fail_keeps_the_sets_order() {
    let run = |holds: &str| -> Report {
        let source = format!(
            "struct State {{ s: Seq<Int>, done: Bool }}
            impl State {{
                action init() -> State {{ State {{ s: [2, 0], done: false }} }}
                action next(self) -> State {{ require !self.done; Self {{ ..self, done: true }} }}
                fn holds(self) -> Bool {{ !self.done || ({holds}) }}
            }}
            model m {{
                init = State::init; next = State::next; invariants = [State::holds];
                deadlock = false;
            }}"
        );
        check_both(&load(&source, "m"))
    };

    // `[2, 0].elements()` is `{0, 2}`. In set order, y = 0 returns false before reaching y = 2
    // where `10 / (y - 2)` would divide by zero.
    let report =
        run("!(all y in self.s.elements() { if y == 0 { false } else { 10 / (y - 2) != 77 } })");
    assert_eq!(counts(&report), (2, 2));

    // Mirror: in set order, y = 0 divides by zero before reaching y = 2 where it returns false.
    let report = run("!(all y in self.s.elements() { if y == 2 { false } else { 10 / y != 77 } })");
    assert_eq!(error(&report), "evaluating State::holds: division by zero");

    // Multi-binder with fallible later domain: `{0, 2}` hits `10 / 0` at y = 0 before y = 2
    // could exit early.
    let report = run("!(all y in self.s.elements(), z in {10 / y} { y != 2 })");
    assert_eq!(error(&report), "evaluating State::holds: division by zero");
}

/// Whether `holds` does, in the state after the first step, where `z` is 0 and `m` maps 0 to 10 and 1 to 11.
fn holds(holds: &str) -> Outcome {
    let source = format!(
        "fn sum(s: Set<Int>, z: Int) -> Int {{
            if s.is_empty() {{ 0 }} else {{
                let x = choose x in s {{ true }};
                (x + z) + sum(s - {{x}}, z)
            }}
        }}
        struct State {{ z: Int, m: Map<Int, Int>, done: Bool }}
        impl State {{
            action init() -> State {{ State {{ z: 0, m: {{0 -> 10, 1 -> 11}}, done: false }} }}
            action next(self) -> State {{ Self {{ ..self, done: true }} }}
            fn holds(self) -> Bool {{ !self.done || ({holds}) }}
        }}
        model m {{ init = State::init; next = State::next; invariants = [State::holds]; }}"
    );
    check_both(&load(&source, "m")).outcome
}

#[test]
fn an_unrolled_domain_gives_the_loops_answer() {
    // A loop over at most 16 constants is compiled once for each, and one over 17 is a loop.
    // `self.z` is 0, and keeps the loops from being worked out when compiling.
    for n in [0i64, 1, 16, 17] {
        let sum = n * (n - 1) / 2;
        let last = n - 1;
        for domain in [format!("0..{n}"), format!("0..={last}"), format!("{{ k for k in 0..{n} }}")]
        {
            for check in [
                format!("all x in {domain} {{ x + self.z < {n} }}"),
                format!("(all x in {domain} {{ x + self.z < {last} }}) == ({n} == 0)"),
                format!("(exists x in {domain} {{ x + self.z == {last} }}) == ({n} > 0)"),
                format!("!(exists x in {domain} {{ x + self.z == {n} }})"),
                format!("{{ x + self.z for x in {domain} }} == 0..{n}"),
                format!(
                    "{{ x for x in {domain} if x + self.z > 0 }}.len() == (if {n} > 0 {{ {last} }} else {{ 0 }})"
                ),
                format!(
                    "{{ x -> x + self.z for x in {domain} }} == {{ x -> x for x in {domain} }}"
                ),
                format!("{{ x -> x + self.z for x in {domain} }}.len() == {n}"),
                format!("{n} == 0 || {{ x + self.z for x in {domain} }}.max() == {last}"),
                format!("sum({domain}, self.z) == {sum}"),
                format!("all x in {domain}, y in {domain} {{ x + y + self.z <= 2 * {n} }}"),
            ] {
                assert_eq!(holds(&check), Outcome::Ok, "{check}");
            }
        }
    }
    // A set has each element once, however often it is given.
    assert_eq!(holds("sum({ x % 2 for x in 0..9 }, self.z) == 1"), Outcome::Ok);
}

#[test]
fn an_unrolled_loop_stops_at_the_same_first_error() {
    let error = |check: &str| match holds(check) {
        Outcome::Error { message, .. } => message,
        outcome => panic!("{check}: not an error: {outcome:?}"),
    };
    let (zero, empty) = (
        "evaluating State::holds: division by zero",
        "evaluating State::holds: min of an empty set",
    );
    // 2 divides by zero and 3 has no least element: whichever comes first in the set's order.
    let body = "if x == 2 { 1 / self.z == 0 }
        else if x == 3 { { y for y in 0..self.z }.min() == 0 }";
    assert_eq!(error(&format!("all x in {{3, 2, 1}} {{ {body} else {{ true }} }}")), zero);
    assert_eq!(error(&format!("exists x in {{3, 1}} {{ {body} else {{ false }} }}")), empty);
    assert_eq!(
        error(&format!("{{ {body} else {{ true }} for x in {{4, 3, 2}} }}.len() > 0")),
        zero
    );
    assert_eq!(
        error(&format!("{{ x -> {body} else {{ true }} for x in {{4, 3}} }}.len() > 0")),
        empty
    );
    // Elements after the one that decides it aren't looked at.
    assert_eq!(
        holds(&format!("!(all x in {{1, 2, 3}} {{ {body} else {{ false }} }})")),
        Outcome::Ok
    );
    assert_eq!(
        holds(&format!("exists x in {{1, 2, 3}} {{ {body} else {{ true }} }}")),
        Outcome::Ok
    );
    // A map lacks a key for one element only.
    assert_eq!(holds("exists k in {0, 1, 2} { self.m[k] == 11 }"), Outcome::Ok);
    assert_eq!(
        error("all k in {0, 1, 2} { self.m[k] >= 10 }"),
        "evaluating State::holds: the key isn't in the map"
    );
}
