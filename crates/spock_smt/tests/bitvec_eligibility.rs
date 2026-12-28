use spock_ir::Value;
use spock_smt::{
    ProveOptions, ProveOutcome, Solver, SymbolicOptions, SymbolicOutcome, check_symbolic, prove,
};

fn has_z3() -> bool {
    std::process::Command::new("z3").arg("--version").output().is_ok_and(|o| o.status.success())
}

fn solvers() -> Vec<Solver> {
    if has_z3() { vec![Solver::Native, Solver::Z3] } else { vec![Solver::Native] }
}

const ERRORS: &str = r#"
    struct State { x: i8, u: u64 }
    impl State {
        action init() -> State { State { x: -128i8, u: 18446744073709551615u64 } }
        action next(self) -> State { self }
        fn test(self) -> Bool { BODY }
    }
    model m { init = State::init; next = State::next; invariants = [State::test]; }
"#;

#[test]
fn bitvec_prove_and_symbolic_exact_operators() {
    let source = ERRORS.replace(
        "BODY",
        r#"
        let n = self.x + 121i8;
        let p = self.u.wrapping_add(8u64);
        n / 3i8 == -2i8 && n % 3i8 == -1i8 && -n == 7i8 &&
            (self.u & p) == 7u64 && (p | 8u64) == 15u64 && (p ^ 1u64) == 6u64 &&
            !self.u == 0u64 && (self.u << 1u64) == 18446744073709551614u64 &&
            (self.u >> 63u64) == 1u64 && p.wrapping_shl(self.u) == 9223372036854775808u64 &&
            self.x.saturating_sub(1i8) == -128i8 && self.x.saturating_mul(-1i8) == 127i8 &&
            self.u.saturating_mul(self.u) == self.u && self.u.wrapping_mul(self.u) == 1u64 &&
            p >= 7u64 && self.u > p && n <= -7i8 && p.to_int().to_u16() == 7u16
        "#,
    );
    let program = spock_types::load("bv_ops.spock", &source, Some("m")).unwrap();
    for solver in solvers() {
        let p_rep =
            prove(&program, &ProveOptions { solver, no_cache: true, ..ProveOptions::default() });
        assert!(
            matches!(p_rep.outcome, ProveOutcome::Proved),
            "{solver:?}: expected Proved, got {p_rep:?}"
        );

        let s_rep = check_symbolic(
            &program,
            &SymbolicOptions { solver, depth: 2, ..SymbolicOptions::default() },
        );
        assert!(
            matches!(s_rep.outcome, SymbolicOutcome::Ok),
            "{solver:?}: expected SymbolicOutcome::Ok, got {s_rep:?}"
        );
    }
}

#[test]
fn bitvec_symbolic_catches_all_runtime_eval_errors_matching_engine() {
    for (body, expected) in [
        ("self.x / -1i8 == 0i8", "overflow"),
        ("self.x % -1i8 == 0i8", "overflow"),
        ("self.x / 0i8 == 0i8", "division by zero"),
        ("self.x - 1i8 == 0i8", "overflow"),
        ("self.u * self.u == 0u64", "overflow"),
        ("self.x >> -1i8 == 0i8", "shift"),
        ("self.u << 64u64 == 0u64", "shift"),
        ("self.u.to_int() == 0", "does not fit in Int"),
        ("self.u.to_i8() == 0i8", "cast out of range"),
        ("-self.x == 0i8", "overflow"),
        ("-self.u == 0u64", "overflow"),
    ] {
        let source = ERRORS.replace("BODY", body);
        let program = spock_types::load("bv_err.spock", &source, Some("m")).unwrap();
        for solver in solvers() {
            let s_rep = check_symbolic(
                &program,
                &SymbolicOptions { solver, depth: 1, ..SymbolicOptions::default() },
            );
            assert!(
                matches!(&s_rep.outcome, SymbolicOutcome::Error { message, .. } if message.contains(expected)),
                "{solver:?} on `{body}`: expected error containing `{expected}`, got {:?}",
                s_rep.outcome
            );
        }
    }
}

#[test]
fn bitvec_inductive_proof_and_symbolic_trace_decoding() {
    let source = r#"
        struct State { x: u8, s: i8, m: Map<u8, i8> }
        impl State {
            action init() -> State {
                State { x: 255u8, s: -128i8, m: {255u8 -> -128i8, 0u8 -> 1i8} }
            }
            action advance(self) -> State {
                require self.x != 0u8;
                Self { ..self, x: self.x.wrapping_add(1u8), s: self.s >> 1i8 }
            }
            action next(self) -> State { self.advance() }
            fn safe(self) -> Bool {
                let first = choose n in {1i8, self.s, -1i8} { true };
                first == self.s && self.s < -1i8 &&
                    self.m[self.x] == (if self.x == 0u8 { 1i8 } else { -128i8 }) &&
                    self.x.saturating_add(1u8) != 0u8 &&
                    self.s.wrapping_shr(-7i8) < 0i8 &&
                    (self.x == 255u8 || self.x + 1u8 == 1u8) &&
                    (self.s.to_i16()).to_int() < 0 &&
                    (match self.x { 0u8 => self.s == -64i8, _ => self.s == -128i8 })
            }
            fn reached_initial(self) -> Bool { self.x != 0u8 }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::safe, State::reached_initial];
            deadlock = false;
        }
    "#;
    let program = spock_types::load("bv_counter.spock", source, Some("m")).unwrap();
    for solver in solvers() {
        let s_rep = check_symbolic(
            &program,
            &SymbolicOptions { solver, depth: 3, ..SymbolicOptions::default() },
        );
        let SymbolicOutcome::InvariantViolated { name, trace } = s_rep.outcome else {
            panic!("{solver:?}: expected InvariantViolated, got {s_rep:?}");
        };
        assert_eq!(name, "State::reached_initial");
        assert_eq!(trace.len(), 2, "{solver:?}: expected 2-step trace");
        assert_eq!(trace[0].fields[0], Value::BitVec("255u8".parse().unwrap()));
        assert_eq!(trace[0].fields[1], Value::BitVec("-128i8".parse().unwrap()));
        assert_eq!(trace[1].fields[0], Value::BitVec("0u8".parse().unwrap()));
        assert_eq!(trace[1].fields[1], Value::BitVec("-64i8".parse().unwrap()));
    }
}

#[test]
fn bitvec_unbounded_inductive_proof_over_wrapping_ring_counter() {
    // Proves an unbounded safety invariant on a 16-bit masked counter using pure QF_BV.
    let source = r#"
        struct State { head: u16, tail: u16 }
        impl State {
            action init() -> State { State { head: 0u16, tail: 0u16 } }
            action push(self) -> State {
                require self.head.wrapping_sub(self.tail) < 8u16;
                Self { ..self, head: self.head.wrapping_add(1u16) }
            }
            action pop(self) -> State {
                require self.head != self.tail;
                Self { ..self, tail: self.tail.wrapping_add(1u16) }
            }
            action next(self) -> State {
                any {
                    self.push(),
                    self.pop(),
                }
            }
            fn bounded_occupancy(self) -> Bool {
                self.head.wrapping_sub(self.tail) <= 8u16
            }
        }
        model ring {
            init = State::init;
            next = State::next;
            invariants = [State::bounded_occupancy];
            deadlock = false;
        }
    "#;
    let program = spock_types::load("bv_ring.spock", source, Some("ring")).unwrap();
    for solver in solvers() {
        let p_rep =
            prove(&program, &ProveOptions { solver, no_cache: true, ..ProveOptions::default() });
        assert!(
            matches!(p_rep.outcome, ProveOutcome::Proved),
            "{solver:?}: expected Proved on 16-bit wrapping ring buffer, got {p_rep:?}"
        );
    }
}

#[test]
fn checked_operations_are_observable_only_on_evaluated_paths() {
    let source = ERRORS.replace(
        "fn test(",
        "action over(self) -> State { Self { ..self, x: self.x - 1i8 } }\n        fn test(",
    );
    let enabled =
        spock_types::load("enabled.spock", &source.replace("BODY", "enabled(self.over())"), None)
            .unwrap();
    let short_circuit = spock_types::load(
        "quant.spock",
        &ERRORS.replace("BODY", "exists i in {0u8,1u8} { 255u8 + i == 255u8 }"),
        None,
    )
    .unwrap();
    for solver in solvers() {
        let bmc = SymbolicOptions { solver, depth: 1, ..Default::default() };
        let options = ProveOptions { solver, no_cache: true, workers: 1, ..Default::default() };
        // enabled() evaluates this step even though its result isn't consumed.
        let bounded = check_symbolic(&enabled, &bmc).outcome;
        assert!(
            matches!(bounded, SymbolicOutcome::Error { ref message, .. } if message.contains("overflow")),
            "{solver:?}: {bounded:?}"
        );
        let proof = prove(&enabled, &options).outcome;
        assert!(
            matches!(proof, ProveOutcome::Failed { ref failures } if failures.iter().any(|f| f.kind == spock_smt::ObligationKind::WellDefined)),
            "{solver:?}: {proof:?}"
        );
        // The first witness terminates the quantifier before evaluating 255 + 1.
        assert_eq!(check_symbolic(&short_circuit, &bmc).outcome, SymbolicOutcome::Ok);
        assert_eq!(prove(&short_circuit, &options).outcome, ProveOutcome::Proved);
    }
}
