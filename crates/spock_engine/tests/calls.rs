//! Calls to functions. A function's body has registers, loops and builders of its own, which
//! a call to the function while it runs, a recursive call, keeps for the call it interrupts.
//! Each check here holds by its definition, so a model whose invariant states them all
//! checks as Ok, and one wrong answer is a violation of it.

mod common;

use spock_engine::Outcome;

use common::{check_both, load};

/// The state counts `n` up to 6, and the invariant checks each function on `n`.
const CALLS: &str = "
// `n` is read after the recursive call returns.
fn sum(n: Int) -> Int { if n == 0 { 0 } else { n + sum(n - 1) } }

// A loop and a builder are open across the recursive calls, whose sets aren't the start of
// the caller's: {n, .., 2n - 1}.
fn above(n: Int) -> Set<Int> { { above(k).len() + n for k in 0..n } }

// Each calls the other, and reads `n` after it returns.
fn ev(n: Int) -> Int { if n == 0 { 0 } else { n + od(n - 1) } }
fn od(n: Int) -> Int { if n == 0 { 0 } else { 2 * n + ev(n - 1) } }

// A function called in another's loop, with a loop of its own: {0, .., n - 1}.
fn upto(n: Int) -> Set<Int> { { k for k in 0..n } }
fn sizes(n: Int) -> Set<Int> { { upto(k).len() for k in 0..n } }

struct State { n: Int }

impl State {
    action init() -> State { State { n: 0 } }

    action next(self) -> State {
        require self.n < 6;
        Self { ..self, n: self.n + 1 }
    }

    fn holds(self) -> Bool {
        let n = self.n;
        2 * sum(n) == n * (n + 1)
            && above(n) == { n + k for k in 0..n }
            && ev(n) == [0, 1, 4, 8, 14, 21, 30][n]
            && sizes(n) == upto(n)
    }
}

model m { init = State::init; next = State::next; invariants = [State::holds]; deadlock = false; }
";

#[test]
fn a_recursive_call_keeps_the_values_of_the_call_it_interrupts() {
    let report = check_both(&load(CALLS, "m"));
    assert_eq!(report.outcome, Outcome::Ok);
    // n is 0 to 6, a state each, in a chain.
    assert_eq!((report.distinct, report.depth), (7, 7));
}

#[test]
fn a_deep_chain_of_non_recursive_calls_falls_back_to_subroutine_calls() {
    // P2-BB: a chain of 300 distinct non-recursive functions exceeds MAX_INLINED (256 natively,
    // 16 in wasm). Past the cap, calls emit CallFn instead of erroring or overflowing the
    // compiler's stack — covering plain values, State arguments, constants, and `enabled`.
    let n = 300usize;
    let mut src = String::new();
    for i in 0..n - 1 {
        src.push_str(&format!(
            "fn f{i}(v: Int) -> Int {{ f{}(v + 1) }}
",
            i + 1
        ));
    }
    src.push_str(&format!(
        "fn f{}(v: Int) -> Int {{ v + 1 }}
",
        n - 1
    ));
    for i in 0..n - 1 {
        src.push_str(&format!(
            "fn s{i}(st: State) -> Int {{ s{}(st) }}
",
            i + 1
        ));
    }
    src.push_str(&format!(
        "fn s{}(st: State) -> Int {{ if enabled(State::next(st)) {{ st.n + 1 }} else {{ st.n }} }}
",
        n - 1
    ));
    src.push_str(
        "const K: Int;
        struct State { n: 0..=2 }
        impl State {
            action init() -> State { State { n: 0 } }
            action next(self) -> State { require self.n < 2; Self { n: self.n + 1 } }
            fn holds(self) -> Bool {
                K == 300
                    && f0(self.n) == self.n + 300
                    && s0(self) == (if self.n < 2 { self.n + 1 } else { self.n })
            }
        }
        model m { const K = f0(0); init = State::init; next = State::next; invariants = [State::holds]; deadlock = false; }
        ",
    );
    let report = check_both(&load(&src, "m"));
    assert_eq!(report.outcome, Outcome::Ok);
    assert_eq!((report.distinct, report.depth), (3, 3));
}

#[test]
fn composable_actions_returning_primitives_and_tuples() {
    let src = "
        type Sent = | Delivered | Lost;
        struct Net { delivered: 0..=2 }
        impl Net {
            action send(self) -> (Net, Sent) {
                require self.delivered < 2;
                any {
                    (Self { delivered: self.delivered + 1 }, Sent::Delivered),
                    (self, Sent::Lost),
                }
            }
        }
        action coin_flip() -> Bool { any { true, false } }
        struct State { heads: Bool, net: Net, acks: 0..=2 }
        impl State {
            action init() -> State {
                State { heads: false, net: Net { delivered: 0 }, acks: 0 }
            }
            action next(self) -> State {
                let h = coin_flip();
                let (net2, res) = self.net.send();
                match res {
                    Delivered => Self { heads: h, net: net2, acks: self.acks + 1 },
                    Lost => Self { ..self, heads: h, net: net2 },
                }
            }
            fn synced(self) -> Bool { self.net.delivered == self.acks }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::synced];
            deadlock = false;
        }
    ";
    let prog = load(src, "m");
    let report = check_both(&prog);
    assert_eq!(report.outcome, Outcome::Ok);
    // With default COI, dead `heads: Bool` is projected out: 3 states (`delivered == acks in 0..=2`).
    assert_eq!(report.distinct, 3);
    // Exact unreduced BFS explores (heads in {false, true}) x (0..=2) = 6 states.
    let exact = spock_engine::check(
        &prog,
        &spock_engine::Options { workers: 1, ..spock_engine::Options::exact() },
    );
    assert_eq!(exact.outcome, Outcome::Ok);
    assert_eq!(exact.distinct, 6);
}

#[test]
fn user_fn_named_rel_closure_or_reach_is_not_hijacked_issue_70() {
    let closure_src = "
fn __rel_closure_keep(r: Set<(Int, Int)>) -> Set<(Int, Int)> { r - r }
struct S { x: Int, done: Bool }
impl S {
    action init() -> S { S { x: 1, done: false } }
    action next(self) -> S {
        require !self.done;
        S { x: __rel_closure_keep({(self.x, 0)}).len(), done: true }
    }
    fn ok(self) -> Bool { !self.done || self.x == 0 }
}
model m { init = S::init; next = S::next; invariants = [S::ok]; deadlock = false; }
";
    let p = load(closure_src, "m");
    assert_eq!(check_both(&p).outcome, Outcome::Ok);
    assert_eq!(
        spock_engine::check_arms(&p, &spock_engine::Options::default()).0.outcome,
        Outcome::Ok
    );

    let reach_src = "
fn __rel_reach_keep(r: Set<(Int, Int)>, roots: Set<Int>) -> Set<Int> { roots - roots }
struct S { x: Int, done: Bool }
impl S {
    action init() -> S { S { x: 1, done: false } }
    action next(self) -> S {
        require !self.done;
        S { x: __rel_reach_keep({(self.x, 0)}, {self.x}).len(), done: true }
    }
    fn ok(self) -> Bool { !self.done || self.x == 0 }
}
model m { init = S::init; next = S::next; invariants = [S::ok]; deadlock = false; }
";
    let p2 = load(reach_src, "m");
    assert_eq!(check_both(&p2).outcome, Outcome::Ok);
    assert_eq!(
        spock_engine::check_arms(&p2, &spock_engine::Options::default()).0.outcome,
        Outcome::Ok
    );
}

#[test]
fn check_and_check_arms_agree_at_recursion_limit_issue_71() {
    let src = "
fn inner(n: Int) -> Int { if n == 0 { 1 } else { inner(n - 1) + 0 } }
fn outer(n: Int) -> Int { if n == 0 { inner(0) } else { outer(n - 1) + 0 } }
struct S { x: Int, done: Bool }
impl S {
    action init() -> S { S { x: 99999, done: false } }
    action next(self) -> S { require !self.done; S { x: outer(self.x), done: true } }
    fn ok(self) -> Bool { !self.done || self.x == 1 }
}
model m { init = S::init; next = S::next; invariants = [S::ok]; deadlock = false; }
";
    let p = load(src, "m");
    let opts = spock_engine::Options { workers: 1, max_distinct: Some(5), ..Default::default() };
    let r_check = check_both(&p);
    let r_arms = spock_engine::check_arms(&p, &opts).0;
    assert!(
        matches!(r_check.outcome, Outcome::Error { .. }),
        "expected Error, got {:?}",
        r_check.outcome
    );
    assert!(
        matches!(r_arms.outcome, Outcome::Error { .. }),
        "expected Error, got {:?}",
        r_arms.outcome
    );

    // At 99998 (99,999 outer calls + 1 inner call = 100,000), both succeed.
    let p_ok = load(&src.replace("99999", "99998"), "m");
    assert_eq!(check_both(&p_ok).outcome, Outcome::Ok);
    assert_eq!(spock_engine::check_arms(&p_ok, &opts).0.outcome, Outcome::Ok);
}

/// `s` is {1, 2, 3, 4, 5} and `z` 0 in the state after the first step, where the invariant is
/// `holds`: initial states are checked by the VM, whatever the backend.
/// `upto(self, p)` is how many elements of `s` are at most `p`: `p`, for each of them.
fn repeated(holds: &str) -> Outcome {
    let source = format!(
        "struct State {{ s: Set<Int>, z: Int, done: Bool }}
        impl State {{
            action init() -> State {{ State {{ s: {{1, 2, 3, 4, 5}}, z: 0, done: false }} }}
            action next(self) -> State {{ Self {{ ..self, done: true }} }}
            fn upto(self, p: Int) -> Int {{ {{ y for y in self.s if y <= p }}.len() }}
            fn both(self, p: (Int, Int)) -> Int {{ {{ y for y in self.s if y <= p.0 + p.1 }}.len() }}
            fn quotients(self, p: Int) -> Int {{ {{ y for y in self.s if 10 / (p - 2) != y }}.len() }}
            fn holds(self) -> Bool {{ !self.done || ({holds}) }}
        }}
        model m {{ init = State::init; next = State::next; invariants = [State::holds]; }}"
    );
    check_both(&load(&source, "m")).outcome
}

#[test]
fn a_repeated_call_is_computed_once_per_binding() {
    // Neither use comes before the other on every path, and each element has a value of its
    // own: one kept from the element before would be wrong.
    for holds in [
        "all p in self.s { (p % 2 == 0 && self.upto(p) == p) || (p % 2 == 1 && self.upto(p) == p) }",
        "{ p -> if p > 2 { self.upto(p) } else { self.upto(p) + 0 } for p in self.s } == { p -> p for p in self.s }",
        "{ self.upto(p) * 10 for p in self.s if self.upto(p) > 3 } == {40, 50}",
        // Bound by a `let`, whose value changes with the loop.
        "all p in self.s { let q = p - 1; self.upto(q) == q && self.upto(q) != p }",
        // By two loops, of which only the inner one goes on.
        "all p in self.s, q in self.s {
            p + q > 5 || (self.both((p, q)) == p + q && self.both((p, q)) != 0)
        }",
        // Not the same call: its arguments differ, or are in the other order.
        "all p in self.s, q in self.s { self.both((p, 0)) == p && self.both((q, 0)) == q }",
        "self.upto(1) == 1 && self.upto(2) == 2 && self.upto(1) == 1",
        // One loop unrolled, one not.
        "all p in {1, 2, 3} { self.upto(p) == p && self.upto(p) < 4 }",
        "all p in 0..40 { self.upto(p) == (if p > 5 { 5 } else { p }) && self.upto(p) <= 5 }",
    ] {
        assert_eq!(repeated(holds), Outcome::Ok, "{holds}");
    }
}

#[test]
fn a_repeated_call_that_fails_is_reported_only_where_its_reached() {
    // `quotients(2)` divides by zero.
    for holds in [
        "all p in self.s { p == 2 || (self.quotients(p) >= 0 && self.quotients(p) <= 5) }",
        "all p in {1, 2, 3} { p == 2 || (self.quotients(p) >= 0 && self.quotients(p) <= 5) }",
        "self.z == 0 || self.quotients(self.z + 2) == self.quotients(self.z + 2)",
        "all p in self.s { if p < 2 { self.quotients(p) >= 0 } else { p < 9 || self.quotients(p) > 0 } }",
    ] {
        assert_eq!(repeated(holds), Outcome::Ok, "{holds}");
    }
    let error = |holds: &str| match repeated(holds) {
        Outcome::Error { message, .. } => message,
        outcome => panic!("{holds}: not an error: {outcome:?}"),
    };
    assert_eq!(
        error("all p in self.s { self.quotients(p) >= 0 && self.quotients(p) <= 5 }"),
        "evaluating State::holds: division by zero"
    );
    // What comes before the first use fails first.
    assert_eq!(
        error(
            "all p in self.s {
                p == 1 || ({ y for y in self.s if y > 9 }.min() == 0
                    && self.quotients(p) == self.quotients(p))
            }"
        ),
        "evaluating State::holds: min of an empty set"
    );
}
