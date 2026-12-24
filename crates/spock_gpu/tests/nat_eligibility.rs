use spock_engine::{Options, Outcome};
use spock_gpu::{Backend, GpuCheckResult, GpuOptions, check_with_options};

fn check_parity(name: &str, src: &str, expect_gpu_direct: bool) {
    let program = spock_types::load(name, src, None).unwrap();
    let cpu = spock_engine::check(&program, &Options::default());
    let gpu_opts = GpuOptions { skip_liveness: true };

    for backend in [Backend::PackedCpu, Backend::Auto] {
        let res = check_with_options(&program, &Options::default(), gpu_opts, backend).unwrap();
        match res {
            GpuCheckResult::Checked { report, replayed_on_cpu, .. } => {
                assert_eq!(
                    std::mem::discriminant(&report.outcome),
                    std::mem::discriminant(&cpu.outcome),
                    "{name} ({backend:?}): outcome mismatch gpu={:?} cpu={:?}",
                    report.outcome,
                    cpu.outcome
                );
                assert_eq!(report.distinct, cpu.distinct, "{name} ({backend:?}) distinct");
                assert_eq!(report.depth, cpu.depth, "{name} ({backend:?}) depth");
                if expect_gpu_direct {
                    assert!(
                        !replayed_on_cpu,
                        "{name} ({backend:?}): expected native packed/GPU check without CPU replay"
                    );
                }
            }
            // Without a GPU, as on hosted CI runners, only the packed CPU half can run.
            GpuCheckResult::Ineligible(why)
                if backend == Backend::Auto
                    && why.reason.contains("no NVIDIA CUDA driver installed") =>
            {
                eprintln!("{name}: GPU half not run: {why}");
            }
            GpuCheckResult::Ineligible(why) => {
                // Headless Linux CI runners lack an NVIDIA CUDA driver (`libcuda.so.1`);
                // `Backend::PackedCpu` already exercised full GPU lowering + packed execution above.
                let msg = why.to_string();
                if !cfg!(target_os = "macos")
                    && matches!(backend, Backend::Auto)
                    && (msg.contains("CUDA") || msg.contains("libcuda"))
                {
                    continue;
                }
                // Only initial-state failures are decided during seeding before GPU dispatch.
                assert!(
                    !expect_gpu_direct && matches!(cpu.outcome, Outcome::Error { .. }),
                    "{name} ({backend:?}): unexpected GPU ineligibility: {why}"
                );
            }
        }
    }
}

#[test]
fn nat_counters_and_widening_run_natively_on_gpu_with_exact_parity() {
    let src = r#"
        struct State { n: Nat, step: Nat }
        impl State {
            action init() -> State { State { n: 0, step: 0 } }
            action next(self) -> State {
                any {
                    {
                        require self.n < 100 && self.step < 25;
                        State { n: self.n + 3, step: self.step + 1 }
                    },
                    {
                        require self.n >= 2 && self.step < 25;
                        State { n: self.n - 2, step: self.step + 1 }
                    },
                    {
                        require self.step == 25;
                        self
                    },
                }
            }
            fn non_neg(self) -> Bool { self.n >= 0 && self.step >= 0 }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::non_neg];
        }
    "#;
    check_parity("nat_counter.spock", src, true);
}

#[test]
fn nat_negative_boundary_traps_without_wrapping_and_matches_cpu_error() {
    // Decrementing a Nat below 0 at depth > 0 must trap EvalError and match CPU's error
    // (never wrap around modulo 2^bits).
    let src = r#"
        struct State { x: Nat }
        impl State {
            action init() -> State { State { x: 1 } }
            action next(self) -> State {
                State { x: self.x - 2 }
            }
        }
        model m { init = State::init; next = State::next; }
    "#;
    let program = spock_types::load("nat_underflow.spock", src, None).unwrap();
    let cpu = spock_engine::check(&program, &Options::default());
    assert!(matches!(cpu.outcome, Outcome::Error { .. }), "expected CPU Nat error, got {cpu:?}");
    check_parity("nat_underflow.spock", src, false);

    // Negative Nat at init must also produce the exact CPU error.
    let bad_init = r#"
        struct State { x: Nat }
        impl State {
            action init() -> State { State { x: 0 - 1 } }
            action next(self) -> State { self }
        }
        model m { init = State::init; next = State::next; }
    "#;
    let bad_prog = spock_types::load("nat_bad_init.spock", bad_init, None).unwrap();
    let bad_cpu = spock_engine::check(&bad_prog, &Options::default());
    assert!(matches!(bad_cpu.outcome, Outcome::Error { .. }));
    check_parity("nat_bad_init.spock", bad_init, false);
}
