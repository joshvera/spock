//! Constant maps (#17). Compare the raw packed result so replay cannot hide a wrong answer.
use spock_engine::{Options, Outcome, Seed};
use spock_gpu::{
    eval::{PackedOutcome, run_packed_cpu},
    lower::lower,
};

fn compare(src: &str, states: Option<u64>) {
    let p = spock_types::load("map.spock", src, None)
        .unwrap_or_else(|d| panic!("{}", d.render("map.spock", src)));
    let options = Options::default();
    let cpu = spock_engine::check(&p, &options);
    let expected = if let Some(distinct) = states {
        assert!(matches!(cpu.outcome, Outcome::Ok), "{cpu:?}");
        assert_eq!(cpu.distinct, distinct);
        PackedOutcome::Ok { distinct, generated: cpu.generated, depth: cpu.depth }
    } else {
        assert!(matches!(cpu.outcome, Outcome::Error { .. }), "{cpu:?}");
        PackedOutcome::EvalError
    };
    let Seed::Ready { consts, init_states, init_generated } = spock_engine::seed(&p, &options)
    else {
        panic!("expected a nonempty initial frontier");
    };
    let pp = lower(&p, &consts, &init_states, 6, 3, false).expect("GPU-eligible constant map");
    let start: Vec<_> = init_states.iter().map(|s| pp.layout.pack_state(s).unwrap()).collect();
    assert_eq!(run_packed_cpu(&pp, &start, init_generated, None), expected);
    #[cfg(any(target_os = "macos", all(target_os = "linux", not(target_env = "musl"))))]
    if cfg!(target_os = "macos") || std::path::Path::new("/dev/nvidia0").exists() {
        let (native, _) = spock_gpu::run_native_gpu(&pp, &start, init_generated, None).unwrap();
        assert_eq!(native, expected);
    }
}

#[test]
fn contains_key_tests_actual_sparse_keys_including_out_of_domain_probes() {
    compare(
        r#"
        const BOOK: Map<0..=4, Bool>;
        struct State { i: -1..=5 }
        impl State {
            action init() -> State { State { i: -1 } }
            action next(self) -> State { require self.i < 5; State { i: self.i + 1 } }
            fn exact(self) -> Bool {
                BOOK.contains_key(1) && !BOOK.contains_key(2)
                    && (BOOK.contains_key(self.i) == (self.i == 1 || self.i == 3))
            }
        }
        model m {
            const BOOK = {3 -> true, 1 -> false};
            init = State::init; next = State::next; invariants = [State::exact]; deadlock = false;
        }
    "#,
        Some(7),
    );
}

#[test]
fn chained_updates_insert_replace_and_preserve_the_original_map() {
    compare(
        r#"
        const BASE: Map<Int, Int>;
        struct State { i: 0..=3, sum: 0..=7 }
        impl State {
            action init() -> State { State { i: 0, sum: 0 } }
            action next(self) -> State {
                require self.i < 3;
                let m = BASE.update(2, 3).update(1, 2).update(2, 4);
                require m.len() == 3 && BASE[2] == 0 && m[2] == 4;
                State { i: self.i + 1, sum: self.sum + m[self.i] }
            }
            fn exact(self) -> Bool { self.i != 3 || self.sum == 7 }
        }
        model m {
            const BASE = {2 -> 0, 0 -> 1};
            init = State::init; next = State::next; invariants = [State::exact]; deadlock = false;
        }
    "#,
        Some(4),
    );
}

#[test]
fn even_an_empty_map_evaluates_the_probe() {
    compare(
        r#"
        const EMPTY: Map<Int, Bool>;
        struct State { i: 0..=1 }
        impl State {
            action init() -> State { State { i: 0 } }
            action next(self) -> State { require !EMPTY.contains_key(1 / self.i); self }
        }
        model m { const EMPTY = {}; init = State::init; next = State::next; }
    "#,
        None,
    );
}

#[test]
fn inserting_negative_keys_preserves_membership_after_repeated_writes() {
    compare(
        r#"
        const M: Map<Int, Int>;
        struct State { i: -3..=4 }
        impl State {
            action init() -> State { State { i: -3 } }
            action next(self) -> State { require self.i < 4; State { i: self.i + 1 } }
            fn exact(self) -> Bool {
                M.update(-2,2).update(-3,1).update(-2,4).contains_key(self.i) ==
                (self.i == -2 || self.i == -3 || self.i == 3)
            }
        }
        model m {
            const M = {3 -> 7};
            init = State::init; next = State::next; invariants = [State::exact]; deadlock = false;
        }
    "#,
        Some(8),
    );
}

#[test]
fn overwritten_runtime_values_can_fail() {
    let src = r#"
        const M: Map<Int, Int>;
        struct State { i: 0..=1 }
        impl State {
            action init() -> State { State { i: 0 } }
            action next(self) -> State {
                let m = M.update(0,1/self.i).update(0,1);
                require m.contains_key(0);
                self
            }
        }
        model m { const M = {0 -> 0}; init = State::init; next = State::next; }
    "#;
    let p = spock_types::load("map.spock", src, None).unwrap();
    let options = Options::default();
    assert!(matches!(spock_engine::check(&p, &options).outcome, Outcome::Error { .. }));
    let Seed::Ready { consts, init_states, init_generated } = spock_engine::seed(&p, &options)
    else {
        panic!()
    };
    // Refusing the model and falling back to the CPU is safe. If this
    // case becomes eligible the first write must still raise an error.
    if let Ok(pp) = lower(&p, &consts, &init_states, 6, 3, false) {
        let start: Vec<_> = init_states.iter().map(|s| pp.layout.pack_state(s).unwrap()).collect();
        assert_eq!(run_packed_cpu(&pp, &start, init_generated, None), PackedOutcome::EvalError);
    }
}
