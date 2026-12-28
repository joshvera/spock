//! Differential tests for `SPOCK_NO_REWRITES=1` (`Options::rewrites = false`) vs optimized
//! lowering (`Options::rewrites = true`) across both JIT (`Backend::MachineCode`) and VM
//! (`Backend::Vm`) backends, plus fail-first mutation gates (`verify.breaks` style).
//!
//! Any optional IR / lowering rewrite added in `compile.rs` (including Waves 2–3 passes) must
//! gate on `self.rewrites` so plain vs optimized runs can be compared here and in fuzzers.

mod common;

use spock_engine::{Backend, Options, Outcome, Report, Value, check_arms, check_on};

use common::load;

/// Observable report fields (excluding wall-clock time) that must match 100% across
/// `{rewrites: true, rewrites: false} x {Backend::MachineCode, Backend::Vm}`.
fn answer(r: &Report) -> (u64, u64, u32, Outcome, Vec<String>) {
    (r.distinct, r.generated, r.depth, r.outcome.clone(), r.unchecked.clone())
}

/// Runs `source` (`model`) under all 4 combinations of `(rewrites, backend)` and asserts
/// identical outcomes, distinct/generated counts, depths, traces, and runtime error messages.
/// Returns the canonical report (MachineCode, rewrites = true).
fn assert_rewrites_agree(source: &str, model: &str, max_distinct: u64) -> Report {
    let program = load(source, model);
    let base = Options {
        workers: 1,
        progress: false,
        max_distinct: Some(max_distinct),
        ..Options::exact()
    };
    let opt_on = Options { rewrites: true, ..base };
    let opt_off = Options { rewrites: false, ..base };

    let jit_on = check_on(&program, &opt_on, Backend::MachineCode);
    let jit_off = check_on(&program, &opt_off, Backend::MachineCode);
    let vm_on = check_on(&program, &opt_on, Backend::Vm);
    let vm_off = check_on(&program, &opt_off, Backend::Vm);

    let expected = answer(&jit_off);
    assert_eq!(
        answer(&jit_on),
        expected,
        "JIT rewrites=true disagreed with JIT rewrites=false on model `{model}`"
    );
    assert_eq!(
        answer(&vm_off),
        expected,
        "VM rewrites=false disagreed with JIT rewrites=false on model `{model}`"
    );
    assert_eq!(
        answer(&vm_on),
        expected,
        "VM rewrites=true disagreed with JIT rewrites=false on model `{model}`"
    );
    jit_on
}

// ---------------------------------------------------------------------------
// 1. Differential suite: rewrites=true vs rewrites=false (JIT + VM)
// ---------------------------------------------------------------------------

#[test]
fn diff_set_fold_loops_and_recursion_rewrites() {
    let source = r#"
        fn sum_set(s: Set<Int>) -> Int {
            if s.len() == 0 {
                0
            } else {
                let x = choose x in s { true };
                (x * 2) + sum_set(s - {x})
            }
        }

        fn prod_set(s: Set<Int>) -> Int {
            if s == {} {
                1
            } else {
                let x = choose x in s { true };
                x * prod_set(s - {x})
            }
        }

        fn max_set(s: Set<Int>) -> Int {
            if s.len() == 0 {
                0
            } else {
                let x = choose x in s { true };
                if x >= max_set(s - {x}) { x } else { max_set(s - {x}) }
            }
        }

        fn union_pairs(s: Set<Int>) -> Set<Int> {
            if s.len() == 0 {
                {}
            } else {
                let x = choose x in s { true };
                {x, x + 10} | union_pairs(s - {x})
            }
        }

        fn tail_sum(n: Int, acc: Int) -> Int {
            if n <= 0 { acc } else { tail_sum(n - 1, acc + n) }
        }

        struct State { s: Set<Int>, total: Int, prod: Int, hi: Int, u: Set<Int>, ts: Int }
        impl State {
            action init() -> State {
                State { s: {1, 2, 3}, total: 0, prod: 1, hi: 0, u: {}, ts: 0 }
            }
            action next(self) -> State {
                any x in 1..=4 {
                    let s2 = self.s | {x};
                    Self {
                        s: s2,
                        total: sum_set(s2),
                        prod: prod_set(s2),
                        hi: max_set(s2),
                        u: union_pairs(s2),
                        ts: tail_sum(x, 0),
                    }
                }
            }
            fn ok(self) -> Bool {
                self.total >= 0 && self.prod >= 1 && self.hi >= 0 && self.ts >= 0
            }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::ok];
        }
    "#;
    let r = assert_rewrites_agree(source, "m", 200);
    assert_eq!(r.outcome, Outcome::Ok);
    assert!(r.distinct > 1);
}

#[test]
fn diff_unordered_nests_and_comprehension_fusion() {
    let source = r#"
        fn shifted(s: Set<Int>, d: Int) -> Set<Int> {
            { x + d for x in s if x > 0 }
        }

        struct State { s: Set<Int>, k: Int }
        impl State {
            action init() -> State {
                State { s: {1, 2, 3}, k: 1 }
            }
            action next(self) -> State {
                any d in 1..=3 {
                    require all y in { x * 2 for x in self.s if x >= d } { y % 2 == 0 };
                    require exists z in shifted(self.s, d) { z > 2 };
                    Self { s: self.s, k: d }
                }
            }
            fn check_all(self) -> Bool {
                all a in self.s {
                    all b in shifted(self.s, a) { b >= 2 }
                }
            }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::check_all];
        }
    "#;
    let r = assert_rewrites_agree(source, "m", 100);
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!(r.distinct, 3);
}

#[test]
fn diff_range_map_hoist_memo_and_fast_paths() {
    let source = r#"
        type Mode = | Idle | Busy(0..=3);

        fn heavy_const() -> Set<Int> {
            { x * x for x in 1..=4 if x != 3 }
        }

        struct State {
            m: Map<0..3, 0..=2>,
            mode: Mode,
            s: Set<Int>,
        }
        impl State {
            action init() -> State {
                State {
                    m: { i -> 0 for i in 0..3 },
                    mode: Idle,
                    s: {1, 2, 3},
                }
            }
            fn score(self) -> Int {
                { k for k in 0..3 if self.m[k] > 0 }.len()
            }
            action next(self) -> State {
                any i in 0..3 {
                    // Loop-invariant let + require for hoisting, plus S - {x} peeling,
                    // tuple equality fast path, subset-literal fast path, match deforest,
                    // slot update, and self-only memoization.
                    let base = self.score();
                    require {1, 2} <= self.s;
                    require (base, 0) != (99, 1);
                    any j in self.s - {i} {
                        let bonus = match self.mode {
                            Idle => 1,
                            Busy(v) => v,
                        };
                        let next_v = if self.m[i] + bonus <= 2 { self.m[i] + bonus } else { 0 };
                        let next_mode = if j == 2 { Busy(1) } else { Idle };
                        require next_v in heavy_const() || next_v <= 2;
                        Self {
                            ..self,
                            m: self.m.update(i, next_v),
                            mode: next_mode,
                        }
                    }
                }
            }
            fn ok(self) -> Bool {
                self.score() <= 3 && { k -> self.m[k] for k in 0..3 }[0] <= 2
            }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::ok];
        }
    "#;
    let r = assert_rewrites_agree(source, "m", 250);
    assert_eq!(r.outcome, Outcome::Ok);
    assert!(r.distinct > 10);
}

#[test]
fn diff_error_ordering_and_runtime_error_messages() {
    // 1. Hoisting must preserve domain evaluation errors even when an inner require is false.
    let hoist_err = r#"
        struct State { n: Int }
        impl State {
            action init() -> State { State { n: 0 } }
            action next(self) -> State {
                any x in 0..(1 / self.n) {
                    require self.n > 0;
                    Self { n: x }
                }
            }
        }
        model m { init = State::init; next = State::next; }
    "#;
    let r1 = assert_rewrites_agree(hoist_err, "m", 10);
    assert!(
        matches!(&r1.outcome, Outcome::Error { message, .. } if message.contains("division by zero")),
        "expected division by zero, got {:?}",
        r1.outcome
    );

    // 2. Runtime error inside a comprehension filter / choose must report identically.
    let filter_err = r#"
        struct State { s: Set<Int> }
        impl State {
            action init() -> State { State { s: {1, 2, 3} } }
            action next(self) -> State { self }
            fn bad(self) -> Bool {
                { x for x in self.s if 6 / (x - 2) > 0 }.len() > 0
            }
        }
        model m { init = State::init; next = State::next; invariants = [State::bad]; }
    "#;
    let r2 = assert_rewrites_agree(filter_err, "m", 10);
    assert!(
        matches!(&r2.outcome, Outcome::Error { message, .. } if message.contains("division by zero")),
        "expected division by zero, got {:?}",
        r2.outcome
    );

    // 3. Empty choose error must match across rewrites=true/false and JIT/VM.
    let choose_err = r#"
        struct State { s: Set<Int> }
        impl State {
            action init() -> State { State { s: {1, 2} } }
            action next(self) -> State {
                let x = choose y in self.s { y > 10 };
                Self { s: {x} }
            }
        }
        model m { init = State::init; next = State::next; }
    "#;
    let r3 = assert_rewrites_agree(choose_err, "m", 10);
    assert!(
        matches!(&r3.outcome, Outcome::Error { message, .. } if message.contains("choose found no element")),
        "expected choose error, got {:?}",
        r3.outcome
    );
}

// ---------------------------------------------------------------------------
// 2. L0 rewrite soundness regressions (try_set_fold_loop & nest_unordered)
// ---------------------------------------------------------------------------

/// Regression test for L0 `try_set_fold_loop` (`compile.rs`):
/// Plain recursion accumulates right-to-left (`term(x0) + (term(x1) + (term(x2) + 0))`),
/// whereas an unchecked left-to-right accumulator (`((0 + term(x0)) + term(x1)) + term(x2)`)
/// would disagree on integer overflow. Both `rewrites=true` and `rewrites=false` must agree
/// across JIT and VM.
#[test]
fn l0_try_set_fold_loop_overflow_order_parity() {
    let source = r#"
        fn term(x: Int) -> Int {
            if x == 1 { 9223372036854775807 }
            else if x == 2 { 1 }
            else { -1 }
        }

        fn sum_set(s: Set<Int>) -> Int {
            if s.len() == 0 {
                0
            } else {
                let x = choose x in s { true };
                term(x) + sum_set(s - {x})
            }
        }

        struct State { s: Set<Int>, total: Int }
        impl State {
            action init() -> State { State { s: {1, 2, 3}, total: 0 } }
            action next(self) -> State { Self { ..self, total: sum_set(self.s) } }
        }
        model m { init = State::init; next = State::next; }
    "#;
    assert_rewrites_agree(source, "m", 10);
}

/// Regression test for L0 `nest_unordered` (`compile.rs`):
/// Plain lowering materializes the set comprehension `{ ... for x in {1, 2} }` before evaluating
/// the outer `all` predicate, so a runtime error at `x = 2` is always raised. `nest_unordered`
/// must not fuse fallible comprehensions in a way that short-circuits past the division-by-zero
/// error at `x = 2`. Both `rewrites=true` and `rewrites=false` must agree across JIT and VM.
#[test]
fn l0_nest_unordered_error_short_circuit_parity() {
    let source = r#"
        struct State { s: Set<Int> }
        impl State {
            action init() -> State { State { s: {1, 2} } }
            action next(self) -> State { self }
            fn inv(self) -> Bool {
                all y in { if x == 1 { 0 } else { 1 / 0 } for x in self.s } { y > 0 }
            }
        }
        model m { init = State::init; next = State::next; invariants = [State::inv]; }
    "#;
    assert_rewrites_agree(source, "m", 10);
}

// ---------------------------------------------------------------------------
// 3. Fail-first mutation gates (`verify.breaks` style)
//    Each mutated spec MUST fail with the exact expected Outcome variant and
//    name/message across both rewrites=true/false and JIT/VM.
// ---------------------------------------------------------------------------

#[test]
fn mutation_gate_out_of_range_packed_field_must_fail() {
    // Philosophers7-shaped compact packed state (21 slots packed into 1 word).
    // Mutating `meals[0]` past `0..=2` must NOT be masked by packing or rewrites.
    let source = r#"
        type Phase = | Think | Wait | Eat;
        struct State {
            phase: Map<0..7, Phase>,
            owner: Map<0..7, 0..=7>,
            meals: Map<0..7, 0..=2>,
        }
        impl State {
            action init() -> State {
                State {
                    phase: { i -> Think for i in 0..7 },
                    owner: { i -> i for i in 0..7 },
                    meals: { i -> 0 for i in 0..7 },
                }
            }
            action next(self) -> State {
                Self { ..self, meals: self.meals.update(0, self.meals[0] + 1) }
            }
        }
        model m { init = State::init; next = State::next; }
    "#;
    let report = assert_rewrites_agree(source, "m", 100);
    let Outcome::InvariantViolated { name, trace } = &report.outcome else {
        panic!("expected type/range violation, got {:?}", report.outcome);
    };
    assert_eq!(name, "State.meals: Map<0..=6, 0..=2>");
    assert_eq!(trace.len(), 4);
    let Value::Map(entries) = &trace.last().expect("trace").fields[2] else {
        panic!("expected map for meals");
    };
    assert!(entries.contains(&(Value::Int(0), Value::Int(3))));
}

#[test]
fn mutation_gate_broken_type_ok_message_must_fail() {
    // Mutated message-passing model (MCLamportMutex-style): sends a message with an
    // invalid negative clock, violating `State::type_ok`.
    let source = r#"
        type Proc = | P0 | P1;
        type Msg = | Req(Int) | Ack(Int);
        struct State {
            clock: Map<Proc, Int>,
            net: Set<(Proc, Msg)>,
        }
        impl State {
            action init() -> State {
                State {
                    clock: { p -> 0 for p: Proc },
                    net: {},
                }
            }
            action next(self) -> State {
                // Mutant: injects a negative-timestamp message.
                Self { ..self, net: self.net | {(P0, Req(-1))} }
            }
            fn type_ok(self) -> Bool {
                all p: Proc { self.clock[p] >= 0 }
                    && all (_, msg) in self.net {
                        match msg {
                            Req(t) => t >= 0,
                            Ack(t) => t >= 0,
                        }
                    }
            }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::type_ok];
        }
    "#;
    let report = assert_rewrites_agree(source, "m", 100);
    let Outcome::InvariantViolated { name, trace } = &report.outcome else {
        panic!("expected TypeOK violation, got {:?}", report.outcome);
    };
    assert_eq!(name, "State::type_ok");
    assert_eq!(trace.len(), 2);
}

#[test]
fn mutation_gate_broken_invariant_must_fail() {
    let source = r#"
        struct State { x: Int, y: Int }
        impl State {
            action init() -> State { State { x: 0, y: 0 } }
            action next(self) -> State {
                // Mutant: increments x without updating y, breaking x == y.
                Self { ..self, x: self.x + 1 }
            }
            fn safety(self) -> Bool { self.x == self.y }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::safety];
        }
    "#;
    let report = assert_rewrites_agree(source, "m", 100);
    let Outcome::InvariantViolated { name, trace } = &report.outcome else {
        panic!("expected invariant violation, got {:?}", report.outcome);
    };
    assert_eq!(name, "State::safety");
    assert_eq!(trace.len(), 2);
}

#[test]
fn mutation_gate_broken_step_property_must_fail() {
    let source = r#"
        struct State { c: Int }
        impl State {
            action init() -> State { State { c: 1 } }
            action next(self) -> State {
                // Mutant: decrements c, violating the monotonic step property.
                if self.c > 0 { Self { c: self.c - 1 } } else { self }
            }
            fn monotone(self, next: State) -> Bool { next.c >= self.c }
            fn always_monotone() -> Temporal { always(State::monotone) }
        }
        model m {
            init = State::init;
            next = State::next;
            properties = [State::always_monotone];
        }
    "#;
    let report = assert_rewrites_agree(source, "m", 100);
    let Outcome::PropertyViolated { name, trace } = &report.outcome else {
        panic!("expected step property violation, got {:?}", report.outcome);
    };
    assert_eq!(name, "State::always_monotone");
    assert_eq!(trace.len(), 2);
}

#[test]
fn mutation_gate_runtime_error_must_fail() {
    let source = r#"
        struct State { n: Int }
        impl State {
            action init() -> State { State { n: 2 } }
            action next(self) -> State {
                // Mutant: steps to n = 0 where the invariant divides by self.n.
                Self { n: self.n - 1 }
            }
            fn ratio_ok(self) -> Bool { (10 / self.n) >= 0 }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::ratio_ok];
        }
    "#;
    let report = assert_rewrites_agree(source, "m", 100);
    let Outcome::Error { message, trace, .. } = &report.outcome else {
        panic!("expected runtime error, got {:?}", report.outcome);
    };
    assert!(
        message.contains("division by zero"),
        "expected division by zero message, got: {message}"
    );
    assert_eq!(trace.len(), 3);
}

#[test]
fn diff_comprehension_membership_count_and_extrema() {
    let source = r#"
        struct State { s: Set<Int>, z: Int, ok_flag: Bool }
        impl State {
            action init() -> State {
                State { s: {1, 2, 3}, z: 0, ok_flag: true }
            }
            action next(self) -> State {
                any x in 1..=4 {
                    let s2 = self.s | {x};
                    let cnt = { a for a in s2 if a > 1 }.len();
                    let pair_cnt = { (a, b) for a in s2, b in s2 if a < b }.len();
                    let lo = { a + 10 for a in s2 if a > 0 }.min();
                    let hi = { a * 3 for a in s2 }.max();
                    let in_mapped = (x * 2) in { a * 2 for a in s2 if a > 0 };
                    let in_prod = (x, 1) in { (a, b) for a in s2, b in s2 };
                    Self {
                        s: s2,
                        z: cnt + pair_cnt + lo + hi,
                        ok_flag: in_mapped && in_prod,
                    }
                }
            }
            fn holds(self) -> Bool {
                self.ok_flag && self.z >= 0
            }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::holds];
        }
    "#;
    let r = assert_rewrites_agree(source, "m", 200);
    assert_eq!(r.outcome, Outcome::Ok);
    assert!(r.distinct > 1);
}

#[test]
fn coi_projected_failure_replay_respects_explicit_rewrites_false() {
    // `dead` is infallible (`!self.dead`) and unread by `ok`, so COI eliminates it during
    // search and `replay_coi_trace` / `replay_projected_trace` restores it on failure.
    // Running with explicit `coi: true, rewrites: false` (opposite the process default)
    // must agree with `coi: true, rewrites: true` and `coi: false, rewrites: false` across
    // JIT and VM.
    let source = r#"
        struct State { x: Int, dead: Bool }
        impl State {
            action init() -> State { State { x: 0, dead: false } }
            action next(self) -> State {
                Self { x: self.x + 1, dead: !self.dead }
            }
            fn ok(self) -> Bool { self.x < 3 }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::ok];
        }
    "#;
    let program = load(source, "m");
    let projected = spock_ir::coi::project_dead_fields(&program)
        .expect("COI must project out the infallible dead field `dead`");
    assert_eq!(projected.live_fields, vec![0], "only `x` (field 0) should remain live under COI");

    let coi_off_rewrites_off = Options {
        workers: 1,
        progress: false,
        max_distinct: Some(50),
        coi: false,
        por: false,
        rewrites: false,
        ..Options::default()
    };
    let coi_on_rewrites_off = Options { coi: true, rewrites: false, ..coi_off_rewrites_off };
    let coi_on_rewrites_on = Options { coi: true, rewrites: true, ..coi_off_rewrites_off };

    for backend in [Backend::MachineCode, Backend::Vm] {
        let baseline = check_on(&program, &coi_off_rewrites_off, backend);
        let replayed_off = check_on(&program, &coi_on_rewrites_off, backend);
        let replayed_on = check_on(&program, &coi_on_rewrites_on, backend);

        assert_eq!(
            replayed_off.outcome, baseline.outcome,
            "COI replay with rewrites=false disagreed with exact baseline on {backend:?}"
        );
        assert_eq!(
            replayed_on.outcome, baseline.outcome,
            "COI replay with rewrites=true disagreed with exact baseline on {backend:?}"
        );
        let Outcome::InvariantViolated { name, trace } = &replayed_off.outcome else {
            panic!("expected invariant violation, got {:?}", replayed_off.outcome);
        };
        assert_eq!(name, "State::ok");
        assert_eq!(trace.len(), 4);
        // Dead field `dead` must be genuinely replayed: false -> true -> false -> true.
        assert_eq!(trace.last().expect("trace").fields, vec![Value::Int(3), Value::Bool(true)]);
    }
}

#[test]
fn unordered_sequence_elements_parity_and_negative_control() {
    // 4-way `{rewrites=true, false} x {JIT, VM}` parity over empty, unsorted, and duplicate
    // sequences for `all`, `exists`, `in`, multi-binder quantifiers, and nested comprehensions.
    let ok_source = r#"
        struct State { q: Seq<Int>, seen: Bool }
        impl State {
            action init() -> State { State { q: [], seen: false } }
            action next(self) -> State {
                require self.q.len() < 3;
                any x in {2, 1, 2} {
                    let q2 = self.q.push(x);
                    let has_two = 2 in q2.elements();
                    let all_ok = all e in q2.elements() { e == 1 || e == 2 };
                    let pair_ok = all e in q2.elements(), y in {1, 2} { e + y <= 4 };
                    let ex = exists e in q2.elements() { e == 1 };
                    let in_comp = 1 in { e for e in q2.elements() };
                    Self { q: q2, seen: has_two && all_ok && pair_ok && (ex == in_comp) }
                }
            }
            fn holds(self) -> Bool {
                all e in self.q.elements() { e >= 1 && e <= 2 }
            }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::holds];
            deadlock = false;
        }
    "#;
    let r = assert_rewrites_agree(ok_source, "m", 200);
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!(r.distinct, 15); // 1 + 2 + 4 + 8 sequences of length 0..=3 over {1, 2}

    // Fallible body & fallible later domain error-order parity across all 4 modes.
    let err_body = r#"
        struct State { q: Seq<Int>, done: Bool }
        impl State {
            action init() -> State { State { q: [2, 0], done: false } }
            action next(self) -> State { require !self.done; Self { ..self, done: true } }
            fn holds(self) -> Bool {
                !self.done || !(all y in self.q.elements() { if y == 2 { false } else { 10 / y != 77 } })
            }
        }
        model m { init = State::init; next = State::next; invariants = [State::holds]; deadlock = false; }
    "#;
    let r = assert_rewrites_agree(err_body, "m", 10);
    assert!(
        matches!(r.outcome, Outcome::Error { ref message, .. } if message.contains("division by zero"))
    );

    // Fallible sequence expression (`self.q.tail()` on empty seq) fails identically across all 4 modes.
    let err_seq = r#"
        struct State { q: Seq<Int>, done: Bool }
        impl State {
            action init() -> State { State { q: [], done: false } }
            action next(self) -> State { require !self.done; Self { ..self, done: true } }
            fn holds(self) -> Bool { !self.done || (1 in self.q.tail().elements()) }
        }
        model m { init = State::init; next = State::next; invariants = [State::holds]; deadlock = false; }
    "#;
    let r = assert_rewrites_agree(err_seq, "m", 10);
    assert!(matches!(r.outcome, Outcome::Error { .. }));

    // Negative control: invariant using `all m in self.q.elements() { m <= 2 }` must catch a
    // pushed out-of-range element (`3`) at the same depth with the same trace in all 4 modes.
    let bad_source = r#"
        struct State { q: Seq<Int> }
        impl State {
            action init() -> State { State { q: [2, 1, 2] } }
            action next(self) -> State {
                require self.q.len() < 4;
                Self { q: self.q.push(3) }
            }
            fn holds(self) -> Bool {
                all e in self.q.elements() { e <= 2 }
            }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::holds];
            deadlock = false;
        }
    "#;
    let r = assert_rewrites_agree(bad_source, "m", 10);
    let Outcome::InvariantViolated { name, trace } = &r.outcome else {
        panic!("expected invariant violation, got {:?}", r.outcome);
    };
    assert_eq!((name.as_str(), trace.len()), ("State::holds", 2));
}

#[test]
fn unordered_sequence_elements_check_arms_preserves_set_order() {
    // Canonical set order for `[2, 0].elements()` visits 0 then 2, so the `exists` body
    // executes both the `else` arm (x == 0) and the `then` arm (x == 2). Direct sequence
    // order would visit 2 first and short-circuit before hitting the `else` arm.
    let source = r#"
        struct State { q: Seq<Int>, seen: Bool }
        impl State {
            action init() -> State { State { q: [2, 0], seen: false } }
            action next(self) -> State {
                Self { ..self, seen: exists x in self.q.elements() {
                    if x == 2 { true } else { x == 1 }
                } }
            }
        }
        model m { init = State::init; next = State::next; }
    "#;
    let program = load(source, "m");
    let base = Options { workers: 1, progress: false, ..Options::exact() };
    let (report_on, arms_on) = check_arms(&program, &Options { rewrites: true, ..base });
    let (report_off, arms_off) = check_arms(&program, &Options { rewrites: false, ..base });

    assert_eq!(report_on.outcome, Outcome::Ok);
    assert_eq!(report_off.outcome, Outcome::Ok);
    assert_eq!(arms_on, arms_off, "check_arms hit flags disagreed between rewrites=true and false");
    assert_eq!(arms_on.len(), 2, "expected both arms of the `if` expression");
    assert!(
        arms_on.iter().all(|&(_, hit)| hit),
        "expected both arms to be hit in canonical set order, got {arms_on:?}"
    );
}

#[test]
fn unordered_sequence_elements_membership_evaluates_probe_before_sequence() {
    // Both the membership probe (`10 / 0`, division by zero) and the sequence (`self.q.tail()`
    // on `[]`, empty sequence) fail with distinct errors. Probe evaluation must take precedence
    // across all `{rewrites=true, false} x {JIT, VM}` modes.
    let source = r#"
        struct State { q: Seq<Int>, done: Bool }
        impl State {
            action init() -> State { State { q: [], done: false } }
            action next(self) -> State { require !self.done; Self { ..self, done: true } }
            fn holds(self) -> Bool { !self.done || ((10 / 0) in self.q.tail().elements()) }
        }
        model m { init = State::init; next = State::next; invariants = [State::holds]; deadlock = false; }
    "#;
    let r = assert_rewrites_agree(source, "m", 10);
    assert!(
        matches!(r.outcome, Outcome::Error { ref message, .. } if message.contains("division by zero")),
        "expected probe's division-by-zero error to take precedence, got {:?}",
        r.outcome
    );
}

#[test]
fn rel_image_single_and_multi_source_agree_across_rewrites_and_backends() {
    // Sailfish-like DAG with single-source `children`, multi-source `descendants`,
    // `all c in children(...)` (`nest_unordered`), and a negative-control broken invariant.
    let ok_source = r#"
        fn children(vs: Set<Int>, es: Set<(Int, Int)>, v: Int) -> Set<Int> {
            { c for c in vs if (v, c) in es }
        }
        fn step_down(vs: Set<Int>, es: Set<(Int, Int)>, from: Set<Int>) -> Set<Int> {
            { c for c in vs if exists v in from { (v, c) in es } }
        }
        struct State { vs: Set<Int>, es: Set<(Int, Int)> }
        impl State {
            action init() -> State { State { vs: {0}, es: {} } }
            action next(self) -> State {
                any v in {1, 2, 3} {
                    require !(v in self.vs);
                    any ps in { u for u in self.vs if u < v }.subsets() {
                        require !ps.is_empty();
                        Self {
                            vs: self.vs | {v},
                            es: self.es | { (v, p) for p in ps } | { (v, 99) },
                        }
                    }
                }
            }
            fn inv(self) -> Bool {
                all v in self.vs {
                    all c in children(self.vs, self.es, v) { c < v }
                }
                    && step_down(self.vs, self.es, self.vs) <= self.vs
            }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::inv];
            deadlock = false;
        }
    "#;
    let r = assert_rewrites_agree(ok_source, "m", 500);
    assert_eq!(r.outcome, Outcome::Ok);

    // Negative control: adding an edge to a larger vertex violates `inv` at the exact same
    // depth/trace across JIT/VM and rewrites=true/false.
    let bad_source = ok_source.replace("c < v", "c + 1 < v");
    let r_bad = assert_rewrites_agree(&bad_source, "m", 500);
    assert!(matches!(r_bad.outcome, Outcome::InvariantViolated { .. }));
}

/// Runs `check_arms` with rewrites on and off on a model whose step assigns `consumer` to
/// `out: out_type`, over fixed `vs`, `es` and `from`, and asserts that both record exactly
/// `expected` hits. The 300 initial states pass the tiered search's promotion threshold (256),
/// so under the default backend every step runs as machine code, and under `SPOCK_VM=1` on the
/// VM's loop.
fn assert_rel_image_arms(
    (vs, from): (&str, &str),
    (out_type, out_init): (&str, &str),
    consumer: &str,
    expected: &[bool],
) {
    let source = format!(
        r#"
        struct State {{
            n: Int, vs: Set<Int>, es: Set<(Int, Int)>, from: Set<Int>, out: {out_type}
        }}
        impl State {{
            action init() -> State {{
                any n in 1..=300 {{
                    State {{ n: n, vs: {vs}, es: {{(1, 3)}}, from: {from}, out: {out_init} }}
                }}
            }}
            action next(self) -> State {{ Self {{ ..self, out: {consumer} }} }}
        }}
        model m {{ init = State::init; next = State::next; }}
    "#
    );
    let program = load(&source, "m");
    let base = Options { workers: 1, progress: false, ..Options::exact() };
    for rewrites in [false, true] {
        let (report, arms) = check_arms(&program, &Options { rewrites, ..base });
        assert_eq!(report.outcome, Outcome::Ok, "rewrites={rewrites}: {consumer}");
        assert!(report.distinct >= 300, "too few states to reach machine code");
        let hits: Vec<bool> = arms.iter().map(|&(_, hit)| hit).collect();
        assert_eq!(hits, expected, "rewrites={rewrites}, vs={vs}, from={from}: {consumer}");
    }
}

/// Asserts `set`'s arm hits as a materialized result, under `in`, and as a quantifier's domain.
fn assert_rel_image_arms_in_every_consumer(domains: (&str, &str), set: &str, expected: &[bool]) {
    assert_rel_image_arms(domains, ("Set<Int>", "{}"), set, expected);
    assert_rel_image_arms(domains, ("Bool", "false"), &format!("2 in {set}"), expected);
    assert_rel_image_arms(
        domains,
        ("Bool", "false"),
        &format!("all d in {set} {{ d > 0 }}"),
        expected,
    );
}

const SINGLE_SOURCE_IMAGE: &str = "{ c for c in self.vs if (1, c) in \
    (if self.vs.is_empty() { self.es } else { self.es | {(1, 2)} }) }";

const MULTI_SOURCE_IMAGE: &str = "{ c for c in self.vs if exists v in self.from { (v, c) in \
    (if self.from.is_empty() { self.es } else { self.es | {(1, 2)} }) } }";

#[test]
fn rel_image_check_arms_hits_nothing_for_empty_vertices() {
    // With no candidate `c` the filter never runs, so neither arm of its `if` is taken.
    let domains = ("{}", "{1}");
    assert_rel_image_arms_in_every_consumer(domains, SINGLE_SOURCE_IMAGE, &[false, false]);
    assert_rel_image_arms_in_every_consumer(domains, MULTI_SOURCE_IMAGE, &[false, false]);
}

#[test]
fn rel_image_check_arms_hits_nothing_for_empty_sources() {
    // Candidates exist, but `exists v in {}` never evaluates the edge set.
    let domains = ("{2, 3}", "{}");
    assert_rel_image_arms_in_every_consumer(domains, MULTI_SOURCE_IMAGE, &[false, false]);
}

#[test]
fn rel_image_check_arms_hits_the_taken_arm_for_nonempty_domains() {
    let domains = ("{2, 3}", "{1}");
    assert_rel_image_arms_in_every_consumer(domains, SINGLE_SOURCE_IMAGE, &[false, true]);
    assert_rel_image_arms_in_every_consumer(domains, MULTI_SOURCE_IMAGE, &[false, true]);
}

// ---------------------------------------------------------------------------
// Loops over few constants, repeated calls and maps read at a constant key
// ---------------------------------------------------------------------------

/// GameOfLife as `spock migrate` writes it, on an `n` by `n` grid, where a dead cell comes
/// alive with `birth` neighbours. `init` is the grids it starts from.
fn game_of_life(n: u32, birth: u32, init: &str) -> String {
    format!(
        "const N: Int;
        fn sum(f: Map<(0..=N + 1, 0..=N + 1), Int>, s: Set<(0..=N + 1, 0..=N + 1)>) -> Int {{
            if s.is_empty() {{ 0 }} else {{
                let x = choose x in s {{ true }};
                f[x] + sum(f, s - {{x}})
            }}
        }}
        fn pos() -> Set<(1..=N, 1..=N)> {{ {{ (x, y) for x in 1..=N, y in 1..=N }} }}
        struct State {{ grid: Map<(1..=N, 1..=N), Bool> }}
        impl State {{
            action init() -> State {{
                let grid: Map<(1..=N, 1..=N), Bool> = {init};
                State {{ grid }}
            }}
            action next(self) -> State {{
                Self {{
                    ..self,
                    grid: {{
                        p -> if self.grid[p] && (self.score(p) == 2 || self.score(p) == 3)
                            || !self.grid[p] && self.score(p) == {birth} {{ true }} else {{ false }}
                        for p in pos()
                    }},
                }}
            }}
            fn sc(self) -> Map<(0..=N + 1, 0..=N + 1), Int> {{
                {{
                    (x, y) -> if x == 0 || y == 0 || x > N || y > N || !self.grid[(x, y)] {{ 0 }}
                        else {{ 1 }}
                    for (x, y) in {{ (c0, c1) for c0 in 0..=N + 1, c1 in 0..=N + 1 }}
                }}
            }}
            fn score(self, p: (1..=N, 1..=N)) -> Int {{
                let nbrs = {{ x for x in {{ (c0, c1) for c0 in {{-1, 0, 1}}, c1 in {{-1, 0, 1}} }} if x != (0, 0) }};
                let points = {{ (p.0 + x, p.1 + y) for (x, y) in nbrs }};
                sum(self.sc(), points)
            }}
            fn lonely(self) -> Bool {{ {{ p for p in pos() if self.grid[p] }}.len() != 1 }}
        }}
        model m {{ const N = {n}; init = State::init; next = State::next; }}
        model lonely {{
            const N = {n}; init = State::init; next = State::next; invariants = [State::lonely];
        }}"
    )
}

const EVERY_GRID: &str = "one_of(maps(pos(), {true, false}))";
/// Three live cells in a row, which turn a quarter round at each step.
const BLINKER: &str = "{ p -> p.0 == 2 for p in pos() }";

#[test]
fn diff_game_of_life_and_its_mutant() {
    let every = assert_rewrites_agree(&game_of_life(3, 3, EVERY_GRID), "m", 1_000);
    assert_eq!((&every.outcome, every.distinct, every.generated), (&Outcome::Ok, 512, 1_024));
    let blinker = assert_rewrites_agree(&game_of_life(3, 3, BLINKER), "lonely", 100);
    assert_eq!((&blinker.outcome, blinker.distinct), (&Outcome::Ok, 2));

    // Negative control: with births at 4 neighbours nothing is born, so only the middle cell,
    // with its two neighbours, survives the first step. A rewrite that got a score or a key
    // wrong wouldn't tell the rules apart.
    let mutant = assert_rewrites_agree(&game_of_life(3, 4, BLINKER), "lonely", 100);
    let Outcome::InvariantViolated { name, trace } = &mutant.outcome else {
        panic!("expected the mutant to leave a lonely cell, got {:?}", mutant.outcome);
    };
    assert_eq!((name.as_str(), trace.len()), ("State::lonely", 2));
    let mutant = assert_rewrites_agree(&game_of_life(3, 4, BLINKER), "m", 100);
    assert_eq!(mutant.distinct, 3, "the row, the middle cell, and nothing");
    let every = assert_rewrites_agree(&game_of_life(3, 4, EVERY_GRID), "m", 1_000);
    assert_eq!((every.distinct, every.generated), (512, 1_024));
}

#[test]
fn diff_neighbours_that_coincide_count_once() {
    // On a 2 by 2 grid that wraps round, a cell's eight neighbours are three cells: with every
    // cell alive each has 3 live neighbours, not 8, and stays alive.
    let source = "
        fn sum(f: Map<(0..2, 0..2), Int>, s: Set<(0..2, 0..2)>) -> Int {
            if s.is_empty() { 0 } else {
                let x = choose x in s { true };
                f[x] + sum(f, s - {x})
            }
        }
        struct State { grid: Map<(0..2, 0..2), Bool> }
        impl State {
            action init() -> State { State { grid: { p -> true for p: (0..2, 0..2) } } }
            fn sc(self) -> Map<(0..2, 0..2), Int> {
                { p -> if self.grid[p] { 1 } else { 0 } for p: (0..2, 0..2) }
            }
            fn score(self, p: (0..2, 0..2)) -> Int {
                let points = {
                    ((p.0 + dx + 2) % 2, (p.1 + dy + 2) % 2)
                    for dx in -1..=1, dy in -1..=1 if dx != 0 || dy != 0
                };
                sum(self.sc(), points)
            }
            action next(self) -> State {
                Self { grid: { p -> self.score(p) == 3 for p: (0..2, 0..2) } }
            }
        }
        model m { init = State::init; next = State::next; }";
    let r = assert_rewrites_agree(source, "m", 100);
    assert_eq!((&r.outcome, r.distinct, r.generated), (&Outcome::Ok, 1, 2));
}

#[test]
fn diff_a_map_read_at_a_constant_key_fails_as_building_it_does() {
    // `doubled` is a map over 0..3 of a map that lacks the key 2: building it fails, whichever
    // key is read. Once 2 is there only the keys outside 0..3 are missing.
    let run = |full: bool, holds: &str| {
        let m = if full { "{0 -> 1, 1 -> 2, 2 -> 3}" } else { "{0 -> 1, 1 -> 2}" };
        let source = format!(
            "fn total(f: Map<Int, Int>, s: Set<Int>) -> Int {{
                if s.is_empty() {{ 0 }} else {{
                    let x = choose x in s {{ true }};
                    f[x] + total(f, s - {{x}})
                }}
            }}
            struct State {{ m: Map<0..3, Int>, z: Int, done: Bool }}
            impl State {{
                action init() -> State {{ State {{ m: {m}, z: 0, done: false }} }}
                action next(self) -> State {{ Self {{ ..self, done: true }} }}
                fn doubled(self) -> Map<Int, Int> {{ {{ k -> if self.m[k] > 1 {{ 2 }} else {{ 1 }} for k in 0..3 }} }}
                fn safe(self) -> Map<Int, Int> {{ {{ k -> if k == 2 || self.m[k] > 1 {{ 2 }} else {{ 1 }} for k in 0..3 }} }}
                fn holds(self) -> Bool {{ !self.done || ({holds}) }}
            }}
            model m {{ init = State::init; next = State::next; invariants = [State::holds]; }}"
        );
        assert_rewrites_agree(&source, "m", 10).outcome
    };
    let missing = |outcome: Outcome| {
        assert!(
            matches!(&outcome, Outcome::Error { message, .. } if message.contains("the key isn't in the map")),
            "{outcome:?}"
        );
    };
    for holds in ["self.doubled()[0] == 1", "total(self.doubled(), {0, 1}) == 3"] {
        missing(run(false, holds));
        assert_eq!(run(true, holds), Outcome::Ok, "{holds}");
    }
    // The key 2 is never read, so its being missing fails nothing.
    assert_eq!(
        run(false, "self.safe()[1] == 2 && total(self.safe(), {0, 1, 2}) == 5"),
        Outcome::Ok
    );
    // Not reached, and reached after another error.
    assert_eq!(run(false, "self.z == 0 || self.doubled()[0] == 1"), Outcome::Ok);
    let first = run(false, "1 / self.z == 0 && self.doubled()[0] == 1");
    assert!(
        matches!(first, Outcome::Error { ref message, .. } if message.contains("division by zero"))
    );
    // Outside its keys, and in a map written where it is read.
    missing(run(true, "self.doubled()[3] == 1"));
    missing(run(true, "total(self.doubled(), {2, 3}) == 1"));
    missing(run(true, "{ k -> k + self.z for k in 0..3 }[3] == 3"));
    assert_eq!(run(true, "{ k -> k == self.z for k in 0..3 }[0]"), Outcome::Ok);
    missing(run(true, "{ k -> k == self.z for k in 0..3 }[4]"));
}

#[test]
fn diff_an_unrolled_fold_overflows_where_the_recursion_does() {
    // As `l0_try_set_fold_loop_overflow_order_parity`, over a constant set.
    let run = |terms: [&str; 3], op: &str, base: &str| {
        let source = format!(
            "struct State {{ m: Map<0..3, Int>, r: Int }}
            impl State {{
                action init() -> State {{
                    State {{ m: {{0 -> {}, 1 -> {}, 2 -> {}}}, r: 0 }}
                }}
                fn fold(self, s: Set<Int>) -> Int {{
                    if s.is_empty() {{ {base} }} else {{
                        let x = choose x in s {{ true }};
                        self.m[x] {op} self.fold(s - {{x}})
                    }}
                }}
                action next(self) -> State {{ Self {{ ..self, r: self.fold({{0, 1, 2}}) }} }}
            }}
            model m {{ init = State::init; next = State::next; }}",
            terms[0], terms[1], terms[2]
        );
        assert_rewrites_agree(&source, "m", 10).outcome
    };
    let max = "9223372036854775807";
    let overflows = |outcome: Outcome| matches!(outcome, Outcome::Error { ref message, .. } if message.contains("integer overflow"));
    assert_eq!(run([max, "1", "-1"], "+", "0"), Outcome::Ok);
    assert!(overflows(run(["-1", "1", max], "+", "0")));
    assert_eq!(run(["2", max, "0"], "*", "1"), Outcome::Ok);
    assert!(overflows(run(["0", max, "2"], "*", "1")));
    assert_eq!(run(["1", "2", "3"], "+", "4"), Outcome::Ok);
}

#[test]
fn specialized_code_takes_the_same_arms() {
    let source = "
        struct State { m: Map<0..3, Int>, r: Bool }
        impl State {
            action init() -> State { State { m: {0 -> 0, 1 -> 1, 2 -> 2}, r: false } }
            fn big(self, k: Int) -> Bool { exists j in 0..3 { if j == k { self.m[j] > 1 } else { false } } }
            action next(self) -> State {
                Self {
                    ..self,
                    r: exists k in {0, 1, 2} {
                        if k == 0 { false } else if self.big(k) { self.big(k) } else { k == 1 }
                    },
                }
            }
        }
        model m { init = State::init; next = State::next; }";
    for source in [source.to_string(), game_of_life(3, 3, BLINKER)] {
        let program = load(&source, "m");
        let base = Options { workers: 1, progress: false, ..Options::exact() };
        let (on, arms_on) = check_arms(&program, &Options { rewrites: true, ..base });
        let (off, arms_off) = check_arms(&program, &Options { rewrites: false, ..base });
        assert_eq!(answer(&on), answer(&off));
        assert_eq!(arms_on, arms_off, "check_arms disagreed between rewrites=true and false");
        assert!(arms_on.iter().any(|(_, hit)| *hit));
    }
}

/// A model whose `s` is {1, 2, 3, 4, 5} in each of 300 initial states, enough for machine code
/// to check the steps,
/// with the invariant `holds`.
fn shared_calls(holds: &str) -> Outcome {
    let source = format!(
        "struct State {{ s: Set<Int>, w: Int, k: Int }}
        impl State {{
            action init() -> State {{
                any w in 0..300 {{ State {{ s: {{1, 2, 3, 4, 5}}, w: w, k: 0 }} }}
            }}
            action next(self) -> State {{ require self.k < 2; Self {{ ..self, k: self.k + 1 }} }}
            fn g(self, p: Int) -> Int {{ {{ y for y in self.s if y <= p }}.len() }}
            fn f(self, p: Int) -> Int {{ {{ y for y in self.s if y <= self.g(p) }}.len() }}
            fn h(self, p: Int) -> Int {{ self.g(p) + self.g(p) + self.f(p) }}
            fn holds(self) -> Bool {{ self.k < 2 || ({holds}) }}
        }}
        model m {{
            init = State::init; next = State::next; invariants = [State::holds];
            deadlock = false;
        }}"
    );
    assert_rewrites_agree(&source, "m", 1_000).outcome
}

#[test]
fn diff_a_shared_call_keeps_no_value_of_a_call_shared_only_where_it_is_first_used() {
    // `f(p)` is first used inside `h`, which shares `g(p)` too. The later use of `f(p)`, on
    // the other branch, may not read the `g(p)` of the element that last went through `h`.
    let holds = "all p in self.s {
        if p % 2 == 1 { self.h(p) == 3 * p } else { self.f(p) == p && self.f(p) >= p }
    }";
    assert_eq!(shared_calls(holds), Outcome::Ok);
    // The same, where the stale value would hide the violation.
    let broken = "all p in self.s {
        if p % 2 == 1 { self.h(p) == 3 * p } else { self.f(p) == p - 1 && self.f(p) >= p - 1 }
    }";
    assert!(matches!(shared_calls(broken), Outcome::InvariantViolated { .. }));

    // In an action, where it would change the next state.
    let source = "
        struct State { s: Set<Int> }
        impl State {
            action init() -> State { State { s: {1, 2, 3} } }
            fn rank(self, p: Int) -> Int { { y for y in self.s if y <= p }.len() }
            fn load(self, p: Int) -> Int { { y for y in self.s if y <= self.rank(p) }.len() }
            fn busy(self, p: Int) -> Bool {
                self.rank(p) > 0 && self.rank(p) < 9 && self.load(p) > 0
            }
            action next(self) -> State {
                Self { s: { q for q in self.s
                    if (q == 1 && self.busy(q)) || (self.load(q) == q && self.load(q) != 9) } }
            }
        }
        model m { init = State::init; next = State::next; }";
    let r = assert_rewrites_agree(source, "m", 10);
    assert_eq!((&r.outcome, r.distinct, r.generated), (&Outcome::Ok, 1, 2));
}

#[test]
fn diff_a_loop_too_big_to_unroll_leaves_nothing_bound() {
    // Unrolling `z` goes over budget because of `big`, and is undone. The `y` it bound, and
    // whose register is used again, may not make `both(x, y)` seem shared by every `y`. That
    // takes the two copies giving `y` the same register, which they do for some of these sizes.
    let big: Vec<String> = (5_000..5_420).map(|n| format!("self.z != {n}")).collect();
    let big = big.join(" && ");
    for (pad, more) in (1..=6).flat_map(|pad| (0..3).map(move |more| (pad, more))) {
        let more: String = (0..more).map(|n| format!("&& z + {} != self.z ", 4_000 + n)).collect();
        let source = format!(
            "struct State {{ s: Set<Int>, z: Int }}
            impl State {{
                action init() -> State {{ State {{ s: {{1, 2, 3, 4, 5}}, z: 0 }} }}
                action next(self) -> State {{ self }}
                fn both(self, p: Int, q: Int) -> Int {{ {{ v for v in self.s if v <= p + q }}.len() }}
                fn big(self, k: Int) -> Bool {{ {big} && k < 100 }}
                fn holds(self) -> Bool {{
                    all z in {{0, 1}} {{ all x in self.s {{
                        (all w in 0..(z + {pad}) {{ self.z != w + 1000 }})
                        && (if z == 0 {{ self.z != -5 }} else {{ self.z != 2000 }}) {more}
                        && (all y in self.s {{
                            self.both(x, y) == (if x + y > 5 {{ 5 }} else {{ x + y }})
                            && self.both(x, y) <= 5
                        }})
                        && self.big(x)
                    }} }}
                }}
            }}
            model m {{ init = State::init; next = State::next; invariants = [State::holds]; }}"
        );
        assert_eq!(assert_rewrites_agree(&source, "m", 10).outcome, Outcome::Ok, "{pad} {more}");
    }
}

#[test]
fn diff_nested_constant_loops_over_nothing_answer_as_loops_do() {
    // Five loops of 16 around an empty one are too many copies to unroll, though none of them
    // would make an instruction.
    let run = |holds: &str| {
        let source = format!(
            "struct State {{ z: Int, done: Bool }}
            impl State {{
                action init() -> State {{ State {{ z: 0, done: false }} }}
                action next(self) -> State {{ Self {{ ..self, done: true }} }}
                fn holds(self) -> Bool {{ !self.done || ({holds}) }}
            }}
            model m {{ init = State::init; next = State::next; invariants = [State::holds]; }}"
        );
        assert_rewrites_agree(&source, "m", 10).outcome
    };
    let nest = "v0 in 0..16, v1 in 0..16, v2 in 0..16, v3 in 0..16, v4 in 0..16";
    assert_eq!(
        run(&format!("self.z == 0 || all {nest}, k in 0..0 {{ self.z != k }}")),
        Outcome::Ok
    );
    // A domain that fails before the empty one still does, whether or not the loops around it
    // are unrolled, and one after it is never reached.
    for holds in [
        format!("all w in 0..(1 / self.z), {nest}, k in 0..0 {{ self.z != k }}"),
        format!("all {nest}, w in 0..(1 / self.z), k in 0..0 {{ self.z != k }}"),
        "all v in 0..16, w in 0..(1 / self.z), k in 0..0 { self.z != k }".to_string(),
    ] {
        let outcome = run(&holds);
        assert!(
            matches!(&outcome, Outcome::Error { message, .. } if message.contains("division by zero")),
            "{holds}: {outcome:?}"
        );
    }
    let after = "all v in 0..16, k in 0..0, w in 0..(1 / self.z) { self.z != k }";
    assert_eq!(run(after), Outcome::Ok);
}

#[test]
fn enabled_preserves_guard_reads_and_update_errors() {
    let source = r#"
        struct State { n: Int, x: Int, s: Seq<Int> }
        impl State {
            action init() -> State { State { n: 0, x: 0, s: [0] } }
            action next(self) -> State {
                if self.n == 0 { Self { ..self, n: 1 } }
                else { Self { ..self, x: 1 } }
            }
            action probe(self) -> State {
                require self.n == 1;
                Self { ..self, n: 0, x: 1 / (1 - self.x) }
            }
            fn inv(self) -> Bool { self.n == 0 || enabled(self.probe()) }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::inv];
            deadlock = false;
        }
    "#;
    // Only x changes on the last step. Its read in a discarded value still matters.
    let report = assert_rewrites_agree(source, "m", 10);
    assert!(
        matches!(&report.outcome, Outcome::Error { message, .. } if message.contains("division by zero")),
        "{report:?}"
    );

    let guard = source.replace("self.n == 0 || enabled", "!enabled");
    let report = assert_rewrites_agree(&guard, "m", 10);
    assert!(matches!(report.outcome, Outcome::InvariantViolated { .. }));

    let indexed = source.replace("x: 1 / (1 - self.x)", "s: self.s.update(self.x, 1)");
    let report = assert_rewrites_agree(&indexed, "m", 10);
    assert!(
        matches!(&report.outcome, Outcome::Error { message, .. } if message.contains("index 1 is out of range")),
        "{report:?}"
    );
}
