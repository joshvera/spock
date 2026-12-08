use spock_engine::Options;
use spock_gpu::{Backend, GpuCheckResult, GpuOptions, check_with_options, lower};
use spock_ir::Type;

const BASE: &str = r#"
    struct State { ok: Bool }
    impl State {
        action init() -> State { State { ok: true } }
        action next(self) -> State { self }
    }
    model m { init = State::init; next = State::next; }
"#;

fn refusal(program: &spock_ir::Program) {
    let options = GpuOptions { skip_liveness: true };
    let result =
        check_with_options(program, &Options::default(), options, Backend::PackedCpu).unwrap();
    assert!(
        matches!(result, GpuCheckResult::Ineligible(ref why)
        if why.reason.contains("Nat requires the CPU check") && why.reason.contains("boundary check")),
        "{result:?}"
    );
    let Err(why) = lower::lower(program, &[], &[], 8, 3, true) else {
        panic!("packed lowering admitted Nat");
    };
    assert!(why.reason.contains("Nat requires the CPU check"), "{why:?}");
}

#[test]
fn nat_declines_honestly_before_seed_execution_or_packed_lowering() {
    let ordinary = spock_types::load("base.spock", BASE, None).unwrap();
    assert!(matches!(
        check_with_options(
            &ordinary,
            &Options::default(),
            GpuOptions { skip_liveness: true },
            Backend::PackedCpu
        )
        .unwrap(),
        GpuCheckResult::Checked { .. }
    ));
    // Eligibility must inspect unused types, not confuse a signed slot with checked Nat.
    let mut typed = ordinary.clone();
    typed.intern(Type::Nat);
    assert!(typed.validate().is_ok());
    refusal(&typed);
    // This seed fails on the CPU. Ineligibility must be reported before seeding it, even
    // when the caller requests safety-only mode. Do not turn an eval error into fallback.
    let source = BASE.replace("ok: Bool", "ok: Nat").replace("ok: true", "ok: 0 - 1");
    let bad_seed = spock_types::load("bad.spock", &source, None).unwrap();
    refusal(&bad_seed);
}
