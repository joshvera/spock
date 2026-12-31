use spock_engine::{Options, Outcome};
use spock_gpu::{Backend, GpuCheckResult, GpuOptions, check_with_options, lower};
use spock_ir::{
    ExprKind,
    bitvec::{BitVec, BitVecType, IntWidth, Signedness},
};

fn assert_gpu_parity(name: &str, src: &str, expect_gpu_direct: bool) {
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
                panic!("{name} ({backend:?}): unexpected GPU ineligibility: {why}");
            }
        }
    }
}

#[test]
fn bitvec_u8_i8_u32_u64_i64_run_natively_on_gpu_with_exact_parity() {
    let src = r#"
        struct State {
            seq: u8,
            delta: i8,
            mask: u32,
            wide: u64,
            swide: i64,
        }
        impl State {
            action init() -> State {
                State {
                    seq: 0u8,
                    delta: -2i8,
                    mask: 1u32,
                    wide: 1000000000000u64,
                    swide: -500000000000i64,
                }
            }
            action next(self) -> State {
                any {
                    {
                        require self.seq < 12u8 && self.wide < 4000000000000u64;
                        State {
                            seq: self.seq.wrapping_add(5u8),
                            delta: self.delta.saturating_add(1i8),
                            mask: (self.mask.wrapping_shl(1u32) | 1u32) ^ 2u32,
                            wide: self.wide.wrapping_add(1000000000000u64),
                            swide: self.swide + 250000000000i64,
                        }
                    },
                    {
                        require self.seq >= 5u8;
                        State {
                            ..self,
                            seq: (self.seq - 5u8) / 1u8,
                            delta: match self.delta {
                                0i8 => -1i8,
                                _ => self.delta.saturating_sub(1i8),
                            },
                            mask: self.mask >> 1u32,
                        }
                    },
                    {
                        require self.seq == 0u8;
                        self
                    },
                }
            }
            fn ok(self) -> Bool {
                self.seq.to_int() >= 0 && self.delta >= -4i8 && self.wide >= 1000000000000u64
            }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::ok];
        }
    "#;
    assert_gpu_parity("bitvec_gpu.spock", src, true);
}

#[test]
fn bitvec_checked_overflow_and_shift_oom_trap_to_exact_cpu_error() {
    let overflow_src = r#"
        struct State { x: u8 }
        impl State {
            action init() -> State { State { x: 250u8 } }
            action next(self) -> State { State { x: self.x + 10u8 } }
        }
        model m { init = State::init; next = State::next; }
    "#;
    let prog = spock_types::load("bv_ovf.spock", overflow_src, None).unwrap();
    assert!(matches!(
        spock_engine::check(&prog, &Options::default()).outcome,
        Outcome::Error { .. }
    ));
    assert_gpu_parity("bv_ovf.spock", overflow_src, false);

    let shift_src = r#"
        struct State { x: i8 }
        impl State {
            action init() -> State { State { x: 1i8 } }
            action next(self) -> State { State { x: self.x << 8i8 } }
        }
        model m { init = State::init; next = State::next; }
    "#;
    let prog2 = spock_types::load("bv_sh.spock", shift_src, None).unwrap();
    assert!(matches!(
        spock_engine::check(&prog2, &Options::default()).outcome,
        Outcome::Error { .. }
    ));
    assert_gpu_parity("bv_sh.spock", shift_src, false);
}

#[test]
fn malformed_bitvec_invariant_body_is_still_rejected() {
    const ORDINARY: &str = r#"
        struct State { ok: Bool }
        impl State {
            action init() -> State { State { ok: true } }
            action next(self) -> State { self }
            fn safe(self) -> Bool { self.ok }
        }
        model base {
            init = State::init;
            next = State::next;
            invariants = [State::safe];
        }
    "#;
    const U8: BitVecType = BitVecType { width: IntWidth::W8, signedness: Signedness::Unsigned };
    let mut malformed = spock_types::load("base.spock", ORDINARY, None).unwrap();
    let inv_fn = malformed.model.invariants[0].index();
    let u8_ty = malformed.intern(spock_ir::Type::BitVec(U8));
    malformed.fns[inv_fn].body.kind = ExprKind::BitVec(BitVec::from_int(U8, 42).unwrap());
    malformed.fns[inv_fn].body.ty = u8_ty;
    assert!(matches!(
        check_with_options(
            &malformed,
            &Options::default(),
            GpuOptions { skip_liveness: true },
            Backend::PackedCpu,
        )
        .unwrap(),
        GpuCheckResult::Ineligible(_)
    ));
    assert!(lower::lower(&malformed, &[], &[], 8, 3, true).is_err());
}

#[test]
fn packet_sequence_needs_only_bitvector_helpers() {
    let src = include_str!("../../../specs/packet_sequence.spock");
    let p = spock_types::load("packet_sequence.spock", src, Some("wrapped")).unwrap();
    let spock_engine::Seed::Ready { consts, init_states, .. } =
        spock_engine::seed(&p, &Options::default())
    else {
        panic!("expected an initial state")
    };
    let packed = lower::lower(&p, &consts, &init_states, 8, 3, true).unwrap();
    for source in
        [spock_gpu::cuda::emit_cuda(&packed).unwrap(), spock_gpu::msl::emit_msl(&packed).unwrap()]
    {
        assert!(source.contains("spock_bv_mask"));
        assert!(!source.contains("spock_f_load"));
        assert!(!source.contains("spock_rat_new"));
    }
}
