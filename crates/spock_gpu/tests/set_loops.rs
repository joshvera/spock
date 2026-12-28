//! Runtime folds over finite set words. Compare the raw results before CPU replay.
use spock_engine::{Options, Outcome, Seed};
use spock_gpu::{
    eval::{PackedOutcome, run_packed_cpu},
    lower::lower,
};

fn compare(source: &str, expected: Option<u64>) {
    let p = spock_types::load("loop.spock", source, None)
        .unwrap_or_else(|e| panic!("{}", e.render("loop.spock", source)));
    let opts = Options::exact();
    let cpu = spock_engine::check(&p, &opts);
    let outcome = if let Some(n) = expected {
        assert!(matches!(cpu.outcome, Outcome::Ok), "{cpu:?}");
        assert_eq!(cpu.distinct, n);
        PackedOutcome::Ok { distinct: n, generated: cpu.generated, depth: cpu.depth }
    } else {
        assert!(matches!(cpu.outcome, Outcome::Error { .. }), "{cpu:?}");
        PackedOutcome::EvalError
    };
    let Seed::Ready { consts, init_states, init_generated } = spock_engine::seed(&p, &opts) else {
        panic!("unexpected initial decision")
    };
    let pp =
        lower(&p, &consts, &init_states, 6, 3, false).expect("runtime set operation must lower");
    let start: Vec<_> = init_states.iter().map(|s| pp.layout.pack_state(s).unwrap()).collect();
    assert_eq!(run_packed_cpu(&pp, &start, init_generated, None), outcome);
    #[cfg(any(target_os = "macos", all(target_os = "linux", not(target_env = "musl"))))]
    if cfg!(target_os = "macos") || std::path::Path::new("/dev/nvidia0").exists() {
        let (native, _) = spock_gpu::run_native_gpu(&pp, &start, init_generated, None).unwrap();
        assert_eq!(native, outcome);
    }
}

#[test]
fn typed_range_quantifiers_use_the_same_loop_as_explicit_ranges() {
    compare(
        r#"
type Index = -100..=1000;
struct State { n: 0..=2 }
impl State {
    action init() -> State { State { n: 0 } }
    action next(self) -> State { require self.n < 2; State { n: self.n + 1 } }
    fn valid(self) -> Bool {
        (all i: Index { i + self.n >= -100 }) &&
        (exists i: Index { i == 1000 - self.n }) &&
        !(exists i: Index { i == 1001 })
    }
}
model m { init = State::init; next = State::next; invariants = [State::valid]; deadlock = false; }
"#,
        Some(3),
    );
}

const WIDE: &str = r#"
type Index = -70..=120;
struct State { xs: Set<Index>, cut: Index, answer: Index }
impl State {
    action init() -> State { State { xs: {-70, -7, -6, 57, 58, 120}, cut: -70, answer: -70 } }
    action next(self) -> State {
        require self.cut < 120;
        let later = {x for x in self.xs if x > self.cut};
        let y = choose x in later { true };
        Self { ..self, cut: y, answer: y }
    }
    fn valid(self) -> Bool {
        self.answer in self.xs &&
        (all x in self.xs { x >= -70 }) &&
        (exists x in self.xs { x == 120 })
    }
}
model m { init = State::init; next = State::next; invariants = [State::valid]; deadlock = false; }
"#;

#[test]
fn chooses_least_member_after_a_dynamic_filter_across_word_boundaries() {
    compare(WIDE, Some(6));
}
#[test]
fn empty_choice_and_predicate_errors_are_preserved() {
    compare(&WIDE.replace("x > self.cut", "x > 120"), None);
    compare(&WIDE.replace("in later { true }", "in later { 10 / (x + 7) >= 0 }"), None);
}
#[test]
fn choose_stops_before_a_later_error() {
    compare(
        &WIDE.replace(
            "in later { true }",
            "in later { x == -7 || self.cut != -70 || 10 / (x + 6) > 0 }",
        ),
        Some(6),
    );
}
#[test]
fn an_unused_choice_without_a_witness_still_fails() {
    compare(
        &WIDE.replace(
            "let y = choose x in later { true };",
            "let unused = choose x in later { x < -70 }; let y = 120;",
        ),
        None,
    );
}

#[test]
fn comprehension_can_remap_across_words() {
    compare(
        &WIDE
            .replace(
                "{x for x in self.xs if x > self.cut}",
                "{self.cut for x in self.xs if x == 120}",
            )
            .replace("cut: y, answer: y", "cut: 120, answer: y")
            .replace("self.answer in self.xs", "self.answer == -70"),
        Some(2),
    );
}

#[test]
fn one_word_set_uses_its_negative_base() {
    compare(
        &WIDE
            .replace("-70..=120", "-30..=30")
            .replace("-70, -7, -6, 57, 58, 120", "-30, -5, 1, 30")
            .replace("-70", "-30")
            .replace("120", "30"),
        Some(4),
    );
}

fn int_model(valid: &str) -> String {
    r#"
struct State { a: Int, b: Int, k: 0..=2 }
impl State {
    action init() -> State { State { a: 3, b: -2, k: 0 } }
    action next(self) -> State {
        require self.k < 2;
        Self { ..self, k: self.k + 1 }
    }
    fn valid(self) -> Bool {
        self.k == 0 || (VALID)
    }
}
model m { init = State::init; next = State::next; invariants = [State::valid]; deadlock = false; }
"#
    .replace("VALID", valid)
}

#[test]
fn int_literals_are_sorted_and_deduplicated_without_a_bitset_domain() {
    compare(
        &int_model(
            r#"
        { self.a, self.b, self.a, -2 }.len() == 2 &&
        { self.b, self.a, self.b }.min() == -2 &&
        { self.a, self.b, self.b }.max() == 3 &&
        { self.a, self.b, self.a } == { -2, 3 } &&
        { self.a, self.b } == { self.b, self.a } &&
        { self.a, self.a } <= { self.b, self.a } &&
        !({ self.b, self.a } <= { self.b }) &&
        { self.b, self.a } != { self.b } &&
        (choose x in { self.a * 1000000000, self.b, self.a, self.b, -17 } { x > -2 }) == 3 &&
        (all x in { self.b, self.a } { x != 0 }) &&
        (exists x in { self.b, self.a } { x == 3 })
    "#,
        ),
        Some(3),
    );
}
#[test]
fn int_literals_short_circuit_in_canonical_order() {
    compare(
        &int_model(
            r#"
        (choose x in { self.a, self.b } { x == -2 || 1 / (x - 3) == 0 }) == -2 &&
        (exists x in { self.a, self.b } { x == -2 || 1 / (x - 3) == 0 }) &&
        !(all x in { self.a, self.b } { x != -2 && 1 / (x - 3) == 0 })
    "#,
        ),
        Some(3),
    );
}
#[test]
fn int_literals_do_not_hide_missing_witnesses_or_eager_errors() {
    for expr in [
        "(choose x in { self.a, self.b } { x == 4 }) > 0",
        "(exists x in { self.a, 10 / (self.b + 2) } { true })",
        "(exists x in { self.a, self.b } { x == 3 || 1 / (x + 2) == 0 })",
        "{ self.a, 10 / (self.b + 2) }.len() == 2",
        "{ self.a, 10 / (self.b + 2) } != { self.b }",
    ] {
        compare(&int_model(expr), None);
    }
}

#[test]
fn an_unused_action_binder_cannot_hide_a_failing_int_literal() {
    let src = int_model("true").replace(
        "Self { ..self, k: self.k + 1 }",
        "any x in { 10 / (self.b + 2) } { Self { ..self, k: self.k + 1 } }",
    );
    compare(&src, None);
    let via_fn = src.replace("any x in { 10 / (self.b + 2) }", "any x in self.values()").replace(
        "action next(self)",
        "fn values(self) -> Set<Int> { { 10 / (self.b + 2) } } action next(self)",
    );
    compare(&via_fn, None);
}
#[test]
fn largest_sorted_literal_and_the_next_size_use_the_expected_backends() {
    let source = int_model("{ 7, self.b, self.a, self.a, -2, -4, 1, 0 }.len() == 6");
    compare(&source, Some(3));
    let source = source.replace("7, self.b", "8, 7, self.b");
    let p = spock_types::load("literal.spock", &source, None).unwrap();
    let Seed::Ready { consts, init_states, .. } = spock_engine::seed(&p, &Options::exact()) else {
        panic!("expected initial frontier");
    };
    let err =
        lower(&p, &consts, &init_states, 6, 3, false).expect_err("literal exceeds sorting limit");
    assert!(err.reason.contains("at most 8 elements"), "{err:?}");
}
