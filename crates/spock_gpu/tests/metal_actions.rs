//! The Metal compiler should only see one outlined function per run of
//! identical actions parameterized by the choice index.
use spock_engine::{Options, Seed};
use spock_gpu::{
    eval::PackedOutcome,
    lower::{PackedProgram, lower},
    msl::emit_msl,
};

fn program(src: &str) -> (PackedProgram, Vec<Vec<u32>>, u64) {
    let p = spock_types::load("actions.spock", src, None)
        .unwrap_or_else(|d| panic!("{}", d.render("actions.spock", src)));
    let Seed::Ready { consts, init_states, init_generated } =
        spock_engine::seed(&p, &Options::exact())
    else {
        panic!("unexpected empty frontier");
    };
    let pp = lower(&p, &consts, &init_states, 8, 3, false).unwrap();
    let packed = init_states.iter().map(|s| pp.layout.pack_state(s).unwrap()).collect();
    (pp, packed, init_generated)
}

#[test]
fn repeated_choices_share_code_without_combining_successors() {
    let (pp, _init, _generated) =
        program(include_str!("../../../redteam/gpu/regress/slab_flat/dup_wide.spock"));
    let msl = emit_msl(&pp).unwrap();
    assert_eq!(pp.actions.len(), 192);
    assert_eq!(msl.matches("bool try_action_").count(), 3);
    assert!(msl.contains("switch (_act / 64u)"));
    #[cfg(target_os = "macos")]
    {
        let (native, _stats) = spock_gpu::run_native_gpu(&pp, &_init, _generated, None).unwrap();
        assert_eq!(
            native,
            PackedOutcome::Ok { distinct: 278_528, generated: 13_635_584, depth: 8 }
        );
    }
}

const ACTIONS: &str = r#"
struct State { d: 0..=11, c: 0..=1, x: Int }
impl State {
    action init() -> State { State { d: 11, c: 0, x: 0 } }
    action next(self) -> State {
        require self.c == 0;
        any k in 0..=11 { Self { ..self, c: 1, x: 100 / (self.d - k) } }
    }
}
model m { init = State::init; next = State::next; deadlock = false; }
"#;

#[test]
fn last_choice_can_still_report_an_error() {
    let (pp, init, generated) = program(ACTIONS);
    let msl = emit_msl(&pp).unwrap();
    assert_eq!(msl.matches("bool try_action_").count(), 1);
    assert_eq!(
        spock_gpu::eval::run_packed_cpu(&pp, &init, generated, None),
        PackedOutcome::EvalError
    );
    #[cfg(target_os = "macos")]
    {
        let (native, _) = spock_gpu::run_native_gpu(&pp, &init, generated, None).unwrap();
        assert_eq!(native, PackedOutcome::EvalError);
    }
}

#[test]
fn a_second_differing_literal_prevents_merging() {
    let (pp, _, _) = program(&ACTIONS.replace("c: 1, x:", "c: 1, d: k, x:"));
    assert_eq!(emit_msl(&pp).unwrap().matches("bool try_action_").count(), 12);
}

#[test]
fn mixed_runs_keep_the_last_duplicate_action() {
    let (mut pp, init, generated) = program(&ACTIONS.replace("100 / (self.d - k)", "self.d - k"));
    pp.actions.push(pp.actions[11].clone());
    let msl = emit_msl(&pp).unwrap();
    assert_eq!(msl.matches("bool try_action_").count(), 2);
    assert!(msl.contains("switch (_act)"));
    let expected = PackedOutcome::Ok { distinct: 13, generated: 14, depth: 2 };
    assert_eq!(spock_gpu::eval::run_packed_cpu(&pp, &init, generated, None), expected);
    #[cfg(target_os = "macos")]
    {
        let (native, _) = spock_gpu::run_native_gpu(&pp, &init, generated, None).unwrap();
        assert_eq!(native, expected);
    }
}

// The first expansion fills half the flat slab. The second promotes
// mid-level. The last expansion can only find old states from depth 1.
#[cfg(target_os = "macos")]
#[test]
fn promotion_keeps_seen_states_frontier_depth_and_level_counts() {
    let (pp, init, generated) = program(
        r#"
struct State { step: 0..=2, x: 0..=2097151, a: 0..=65535, b: 0..=65535, c: 0..=65535 }
impl State {
    action init() -> State { any i in 0..=65535 { State { step: 0, x: i, a: 1, b: 2, c: 3 } } }
    action burst(self) -> State {
        require self.step == 0;
        any k in 0..=31 { Self { ..self, step: 1, x: self.x * 32 + k } }
    }
    action advance(self) -> State { require self.step == 1; Self { ..self, step: 2 } }
    action back(self) -> State { require self.step == 2; Self { ..self, step: 0, x: self.x % 65536 } }
    action next(self) -> State { any { self.burst(), self.advance(), self.back() } }
}
model m { init = State::init; next = State::next; deadlock = false; }
"#,
    );
    let distinct = 65_536 + 2 * 2_097_152;
    for (cap, expected) in [
        (None, PackedOutcome::Ok { distinct, generated: distinct + 2_097_152, depth: 3 }),
        (
            Some(2_200_000),
            PackedOutcome::MaxDistinctExceeded { distinct, generated: distinct, depth: 3 },
        ),
    ] {
        let (outcome, stats) = spock_gpu::run_native_gpu(&pp, &init, generated, cap).unwrap();
        assert_eq!(outcome, expected);
        assert_eq!(stats.levels, if cap.is_some() { 2 } else { 3 });
    }
}
