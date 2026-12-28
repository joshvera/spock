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
