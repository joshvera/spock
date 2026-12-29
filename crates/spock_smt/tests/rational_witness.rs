//! Exact rational witnesses for symbolic checks and inductive proofs (issue #107).
use spock_ir::Program;
use spock_smt::{
    ProveOptions, ProveOutcome, Solver, SymbolicOptions, SymbolicOutcome, check_symbolic, prove,
};

fn load(source: &str) -> Program {
    spock_types::load("witness.spock", source, Some("m"))
        .unwrap_or_else(|e| panic!("{}", e.render("witness.spock", source)))
}

fn solvers() -> [Solver; 2] {
    [Solver::Native, Solver::Z3]
}

#[test]
fn rational_i64_min_witness_decodes_in_symbolic_and_prove() {
    let src = r#"
const HALF_MIN: Rational = Rational::from_int(-4611686018427387904);
struct State { q: Rational }
impl State {
    action init() -> State { State { q: HALF_MIN } }
    action next(self) -> State { State { q: self.q + HALF_MIN } }
    fn at_half_min(self) -> Bool { self.q == HALF_MIN }
}
model m { init = State::init; next = State::next; invariants = [State::at_half_min]; deadlock = false; }
"#;
    let p = load(src);
    let expected_min = spock_ir::Value::Rational(spock_ir::Rational::from_i64(i64::MIN));
    for solver in solvers() {
        let sym =
            check_symbolic(&p, &SymbolicOptions { depth: 2, solver, ..SymbolicOptions::default() });
        assert_eq!(sym.trace_decode_error, None);
        let SymbolicOutcome::InvariantViolated { name, trace } = sym.outcome else {
            panic!("{solver:?}: expected InvariantViolated, got {sym:?}");
        };
        assert_eq!(name, "State::at_half_min");
        assert_eq!(trace.len(), 2, "{solver:?}: expected 2-state trace reaching i64::MIN");
        assert_eq!(trace[1].fields, vec![expected_min.clone()], "{solver:?}");

        let pr = prove(
            &p,
            &ProveOptions { solver, workers: 1, no_cache: true, ..ProveOptions::default() },
        );
        let ProveOutcome::Failed { failures } = pr.outcome else {
            panic!("{solver:?}: expected ProveOutcome::Failed, got {pr:?}");
        };
        assert_eq!(failures.len(), 1, "{solver:?}");
        let cti = &failures[0].cti;
        assert_eq!(cti.decode_error, None);
        assert!(cti.pre.is_some(), "{solver:?}: expected decoded pre-state");
        assert_eq!(
            cti.post.as_ref().map(|s| &s.fields),
            Some(&vec![expected_min.clone()]),
            "{solver:?}: expected post-state decoded as exact i64::MIN"
        );
    }
}

#[test]
fn unrepresentable_rational_witness_preserves_prefix_and_reports_decode_error() {
    // 63 halvings from 1 produces q = 1 / 2^63, whose reduced denominator 9223372036854775808
    // exceeds i64::MAX. Symbolic check must preserve the 63 representable states (0..=62) and
    // record the exact witness that failed to decode at depth 63.
    let sym_src = r#"
struct State { step: Int, q: Rational }
impl State {
    action init() -> State { State { step: 0, q: Rational::from_int(1) } }
    action next(self) -> State {
        State { step: self.step + 1, q: self.q / Rational::from_int(2) }
    }
    fn before_63(self) -> Bool { self.step < 63 }
}
model m { init = State::init; next = State::next; invariants = [State::before_63]; deadlock = false; }
"#;
    let p_sym = load(sym_src);
    let q_62 = spock_ir::Value::Rational(spock_ir::Rational::new(1, 1i128 << 62).unwrap());
    for solver in solvers() {
        let sym = check_symbolic(
            &p_sym,
            &SymbolicOptions { depth: 63, solver, ..SymbolicOptions::default() },
        );
        let SymbolicOutcome::InvariantViolated { name, trace } = &sym.outcome else {
            panic!("{solver:?}: expected InvariantViolated, got {sym:?}");
        };
        assert_eq!(name, "State::before_63");
        assert_eq!(trace.len(), 63, "{solver:?}: expected representable prefix of states 0..=62");
        assert_eq!(trace[62].fields[1], q_62, "{solver:?}: last decoded state should be 1/2^62");
        let err =
            sym.trace_decode_error.as_deref().expect("expected trace_decode_error at depth 63");
        assert!(err.contains("state at depth 63"), "{solver:?}: {err}");
        assert!(err.contains("field `q`"), "{solver:?}: {err}");
        assert!(err.contains("1/9223372036854775808"), "{solver:?}: {err}");
    }

    // Inductive CTI whose pre-state is uniquely 1/2^62 (representable) and post-state is 1/2^63
    // (exceeds 64-bit Rational): `prove` preserves `pre` and reports `post-state` decode error.
    let prove_src = r#"
const LAST_FIT: Rational = Rational::new(1, 4611686018427387904);
struct State { q: Rational }
impl State {
    action init() -> State { State { q: LAST_FIT } }
    action next(self) -> State { State { q: self.q / Rational::from_int(2) } }
    fn fits(self) -> Bool { self.q == LAST_FIT }
}
model m { init = State::init; next = State::next; invariants = [State::fits]; deadlock = false; }
"#;
    let p_prove = load(prove_src);
    for solver in solvers() {
        let pr = prove(
            &p_prove,
            &ProveOptions { solver, workers: 1, no_cache: true, ..ProveOptions::default() },
        );
        let ProveOutcome::Failed { failures } = pr.outcome else {
            panic!("{solver:?}: expected ProveOutcome::Failed, got {pr:?}");
        };
        assert_eq!(failures.len(), 1, "{solver:?}");
        let cti = &failures[0].cti;
        assert_eq!(
            cti.pre.as_ref().map(|s| &s.fields),
            Some(&vec![q_62.clone()]),
            "{solver:?}: representable pre-state should be preserved"
        );
        assert!(cti.post.is_none(), "{solver:?}: unrepresentable post-state should be None");
        let err = cti.decode_error.as_deref().expect("expected CTI decode_error for post-state");
        assert!(err.contains("post-state"), "{solver:?}: {err}");
        assert!(err.contains("field `q`"), "{solver:?}: {err}");
        assert!(err.contains("1/9223372036854775808"), "{solver:?}: {err}");
    }
}
