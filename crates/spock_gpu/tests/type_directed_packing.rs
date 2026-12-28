use spock_engine::{Options, Outcome};
use spock_gpu::{Backend, GpuCheckResult, GpuOptions, check_with_options, compact, lower};

fn assert_gpu_parity(name: &str, src: &str) {
    let program = spock_types::load(name, src, None).unwrap();
    let cpu = spock_engine::check(&program, &Options::default());
    let gpu_opts = GpuOptions { skip_liveness: true };
    for backend in [Backend::PackedCpu, Backend::Auto] {
        let res = check_with_options(&program, &Options::default(), gpu_opts, backend).unwrap();
        match res {
            GpuCheckResult::Checked { report, .. } => {
                assert_eq!(
                    std::mem::discriminant(&report.outcome),
                    std::mem::discriminant(&cpu.outcome),
                    "{name} ({backend:?}): outcome mismatch gpu={:?} cpu={:?}",
                    report.outcome,
                    cpu.outcome
                );
                assert_eq!(report.distinct, cpu.distinct, "{name} ({backend:?}) distinct");
                assert_eq!(report.depth, cpu.depth, "{name} ({backend:?}) depth");
            }
            GpuCheckResult::Ineligible(why) => {
                panic!("{name} ({backend:?}): unexpected GPU ineligibility: {why}");
            }
        }
    }
}

#[test]
fn per_field_interval_int_packs_tight_and_widens_soundly_on_violation() {
    let tight_src = r#"
        struct State {
            clock: Int,
            phase: Int,
            step: Int,
        }
        impl State {
            action init() -> State {
                State { clock: 1, phase: -1, step: 0 }
            }
            action next(self) -> State {
                any {
                    State {
                        clock: if self.clock == 12 { 1 } else { self.clock + 1 },
                        phase: if self.phase == 1 { -1 } else { self.phase + 1 },
                        step: if self.step < 2 { self.step + 1 } else { 0 },
                    },
                    self,
                }
            }
            fn ok(self) -> Bool {
                self.clock >= 1 && self.clock <= 12
                    && self.phase >= -1 && self.phase <= 1
                    && self.step >= 0 && self.step <= 2
            }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::ok];
        }
    "#;
    let prog_ir = spock_types::load("interval_tight.spock", tight_src, None).unwrap();
    let lowered = lower::lower(&prog_ir, &[], &[], 6, 3, true).unwrap();
    // Without per-field intervals, three Signed(6) fields need 18 bits.
    // With per-field intervals: clock [1..=12] = 4 bits, phase [-1..=1] = 2 bits, step [0..=2] = 2 bits => 8 bits!
    assert_eq!(
        lowered.layout.total_bits, 8,
        "expected per-field IntervalInt to pack 3 fields in 8 bits, got {}",
        lowered.layout.total_bits
    );
    assert_gpu_parity("interval_tight.spock", tight_src);

    // Soundness check: an invariant violation exceeding the inferred interval must trigger
    // FLAG_OVERFLOW -> widen cleanly -> report the exact invariant violation!
    let viol_src = r#"
        struct State { x: Int }
        impl State {
            action init() -> State { State { x: 0 } }
            action next(self) -> State {
                State { x: if self.x < 7 { self.x + 1 } else { 7 } }
            }
            fn bound(self) -> Bool { self.x >= 0 && self.x <= 5 }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::bound];
        }
    "#;
    let prog_v = spock_types::load("interval_viol.spock", viol_src, None).unwrap();
    assert!(matches!(
        spock_engine::check(&prog_v, &Options::default()).outcome,
        Outcome::InvariantViolated { .. }
    ));
    assert_gpu_parity("interval_viol.spock", viol_src);
}

#[test]
fn mixed_radix_packing_crosses_word_and_inline62_boundaries_with_exact_parity() {
    // 18 fields of a 3-state enum = 36 bits (2 words) bit-aligned,
    // vs 3^18 = 387,420,489 -> 29 bits (1 word!) via mixed-radix compaction.
    let src_word = r#"
        type Tri = A | B | C;
        struct State {
            f0: Tri, f1: Tri, f2: Tri, f3: Tri, f4: Tri, f5: Tri,
            f6: Tri, f7: Tri, f8: Tri, f9: Tri, f10: Tri, f11: Tri,
            f12: Tri, f13: Tri, f14: Tri, f15: Tri, f16: Tri, f17: Tri,
        }
        impl State {
            action init() -> State {
                State {
                    f0: Tri::A, f1: Tri::A, f2: Tri::A, f3: Tri::A, f4: Tri::A, f5: Tri::A,
                    f6: Tri::A, f7: Tri::A, f8: Tri::A, f9: Tri::A, f10: Tri::A, f11: Tri::A,
                    f12: Tri::A, f13: Tri::A, f14: Tri::A, f15: Tri::A, f16: Tri::A, f17: Tri::A,
                }
            }
            fn step_tri(t: Tri) -> Tri {
                match t { Tri::A => Tri::B, Tri::B => Tri::C, Tri::C => Tri::A }
            }
            action next(self) -> State {
                any {
                    // Mutate multiple mixed-radix slots in the SAME action!
                    State {
                        ..self,
                        f0: State::step_tri(self.f0),
                        f1: State::step_tri(self.f1),
                        f2: State::step_tri(self.f2),
                        f3: State::step_tri(self.f3),
                        f4: State::step_tri(self.f4),
                        f5: State::step_tri(self.f5),
                    },
                    State {
                        ..self,
                        f6: State::step_tri(self.f6),
                        f7: State::step_tri(self.f7),
                        f8: State::step_tri(self.f8),
                        f9: State::step_tri(self.f9),
                        f10: State::step_tri(self.f10),
                        f11: State::step_tri(self.f11),
                    },
                    State {
                        ..self,
                        f12: State::step_tri(self.f12),
                        f13: State::step_tri(self.f13),
                        f14: State::step_tri(self.f14),
                        f15: State::step_tri(self.f15),
                        f16: State::step_tri(self.f16),
                        f17: State::step_tri(self.f17),
                    },
                }
            }
            fn ok(self) -> Bool {
                self.f0 == self.f1 && self.f6 == self.f7 && self.f12 == self.f17
            }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::ok];
        }
    "#;
    let ir = spock_types::load("mr_word.spock", src_word, None).unwrap();
    let mut lowered = lower::lower(&ir, &[], &[], 6, 3, true).unwrap();
    assert_eq!(lowered.layout.total_bits, 36);
    assert_eq!(lowered.layout.words, 2);
    let mut init_packed = vec![vec![0u32; 2]];
    let saved = compact::compact_packed_program(&mut lowered, &mut init_packed);
    assert_eq!(saved, 7, "36 -> 29 bits must save 7 bits via mixed-radix packing");
    assert_eq!(lowered.layout.total_bits, 29);
    assert_eq!(lowered.layout.words, 1);
    assert_gpu_parity("mr_word.spock", src_word);

    // 32 fields of a 3-state enum = 64 bits (> 62 inline limit) naively,
    // vs two 32-bit mixed-radix groups: 20*Tri (32b) + 12*Tri (20b) = 52 bits (<= 62 INLINE62!!).
    let mut fields = String::new();
    let mut init_fields = String::new();
    let mut grp1 = String::new();
    let mut grp2 = String::new();
    for i in 0..32 {
        fields.push_str(&format!("f{i}: Tri, "));
        init_fields.push_str(&format!("f{i}: Tri::A, "));
        if i < 16 {
            grp1.push_str(&format!("f{i}: State::step_tri(self.f{i}), "));
        } else {
            grp2.push_str(&format!("f{i}: State::step_tri(self.f{i}), "));
        }
    }
    let src_inline62 = format!(
        r#"
        type Tri = A | B | C;
        struct State {{ {fields} }}
        impl State {{
            action init() -> State {{ State {{ {init_fields} }} }}
            fn step_tri(t: Tri) -> Tri {{
                match t {{ Tri::A => Tri::B, Tri::B => Tri::C, Tri::C => Tri::A }}
            }}
            action next(self) -> State {{
                any {{
                    State {{ ..self, {grp1} }},
                    State {{ ..self, {grp2} }},
                }}
            }}
            fn ok(self) -> Bool {{ self.f0 == self.f15 && self.f16 == self.f31 }}
        }}
        model m {{ init = State::init; next = State::next; invariants = [State::ok]; }}
        "#
    );
    let ir62 = spock_types::load("mr_inline62.spock", &src_inline62, None).unwrap();
    let mut lowered62 = lower::lower(&ir62, &[], &[], 6, 3, true).unwrap();
    assert_eq!(lowered62.layout.total_bits, 64);
    let mut init62 = vec![vec![0u32; 2]];
    let saved62 = compact::compact_packed_program(&mut lowered62, &mut init62);
    assert!(
        lowered62.layout.total_bits <= 62 && saved62 >= 12,
        "expected 64 bits to compact into <= 62-bit INLINE62, got total_bits={} saved={saved62}",
        lowered62.layout.total_bits
    );
    assert_gpu_parity("mr_inline62.spock", &src_inline62);
}
