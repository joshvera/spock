//! Differential and end-to-end tests for the built-in pure-Rust CDCL(T) solver (`Solver::Native`).
//!
//! Cross-checks `Solver::Native` against `Solver::Z3` on:
//! 1. Real `.spock` specs via `prove` (inductive proofs + CTI decoding) and `check_symbolic` (BMC)
//! 2. Seeded random Spock specs spanning LIA, LRA/Rational, Arrays/Maps/Sets, and ADTs

use std::time::Duration;

use spock_ir::Program;
use spock_smt::{
    ProveOptions, ProveOutcome, Solver, SymbolicOptions, SymbolicOutcome, check_symbolic, prove,
};

fn load_inline(src: &str, model: Option<&str>) -> Program {
    spock_types::load_all("test.spock", src, model)
        .unwrap_or_else(|e| panic!("failed to load inline spec: {e:?}"))
}

#[test]
fn native_proves_and_refutes_real_spock_lia_adt_specs_matching_z3() {
    // 1. Inductive counter spec (LIA + State struct ADT): PROVED!
    let proved_spec = r#"
struct State {
    x: Int,
    y: Int,
}

impl State {
    action init() -> State {
        State { x: 0, y: 10 }
    }

    action next(self) -> State {
        if self.x < 10 {
            State { x: self.x + 1, y: self.y - 1 }
        } else {
            self
        }
    }

    fn sum_const(self) -> Bool {
        self.x + self.y == 10
    }

    fn bounds(self) -> Bool {
        0 <= self.x && self.x <= 10
    }
}

model Counter {
    init = State::init;
    next = State::next;
    inductive = [State::sum_const, State::bounds];
}
"#;
    let prog = load_inline(proved_spec, Some("Counter"));
    let nat = prove(
        &prog,
        &ProveOptions {
            solver: Solver::Native,
            dump_smt: true, // bypass EPR to exercise native CDCL(T) directly
            no_cache: true,
            ..ProveOptions::default()
        },
    );
    let z3 = prove(
        &prog,
        &ProveOptions {
            solver: Solver::Z3,
            dump_smt: true,
            no_cache: true,
            ..ProveOptions::default()
        },
    );
    assert_eq!(nat.outcome, ProveOutcome::Proved, "native prove failed: {nat:#?}");
    assert_eq!(z3.outcome, ProveOutcome::Proved, "z3 prove failed: {z3:#?}");

    // 2. Broken invariant (non-inductive): FAILED with decoded CTI!
    let broken_spec = r#"
struct State {
    x: Int,
    flag: Bool,
}

impl State {
    action init() -> State {
        State { x: 0, flag: false }
    }

    action next(self) -> State {
        State { x: self.x + 1, flag: self.flag }
    }

    fn bounded(self) -> Bool {
        self.x <= 5
    }
}

model Broken {
    init = State::init;
    next = State::next;
    invariants = [State::bounded];
    inductive = [State::bounded];
}
"#;
    let bprog = load_inline(broken_spec, Some("Broken"));
    let nat_b = prove(
        &bprog,
        &ProveOptions {
            solver: Solver::Native,
            dump_smt: true,
            no_cache: true,
            ..ProveOptions::default()
        },
    );
    let z3_b = prove(
        &bprog,
        &ProveOptions {
            solver: Solver::Z3,
            dump_smt: true,
            no_cache: true,
            ..ProveOptions::default()
        },
    );
    assert!(
        matches!(nat_b.outcome, ProveOutcome::Failed { .. }),
        "native expected Failed CTI, got: {nat_b:#?}"
    );
    assert!(matches!(z3_b.outcome, ProveOutcome::Failed { .. }));

    // 3. Bounded symbolic model checking (BMC) finds exact shortest violation trace!
    let nat_bmc = check_symbolic(
        &bprog,
        &SymbolicOptions { solver: Solver::Native, depth: 8, ..SymbolicOptions::default() },
    );
    let z3_bmc = check_symbolic(
        &bprog,
        &SymbolicOptions { solver: Solver::Z3, depth: 8, ..SymbolicOptions::default() },
    );
    let SymbolicOutcome::InvariantViolated { name: n_name, trace: n_trace } = nat_bmc.outcome
    else {
        panic!("native BMC expected InvariantViolated, got: {nat_bmc:#?}");
    };
    let SymbolicOutcome::InvariantViolated { name: z_name, trace: z_trace } = z3_bmc.outcome
    else {
        panic!("z3 BMC expected InvariantViolated, got: {z3_bmc:#?}");
    };
    assert_eq!(n_name, z_name);
    assert_eq!(n_trace.len(), z_trace.len(), "native vs z3 shortest trace length mismatch");
}

#[test]
fn native_proves_spock_enum_match_rational_and_map_specs_matching_z3() {
    // Enum + match + Rational conservation + floor/ceil/trunc/round/is_int + Map/Option!
    let spec = r#"
const FEE_RATE: Rational = Rational::new(3, 100);

type Phase =
    | Idle
    | Active
    | Done

struct State {
    phase: Phase,
    gross: Rational,
    fee: Rational,
    net: Rational,
    owners: Map<Int, Int>,
}

impl State {
    action init() -> State {
        let g: Rational = 0.0;
        State {
            phase: Idle,
            gross: g,
            fee: g,
            net: g,
            owners: { 1 -> 10 },
        }
    }

    action next(self) -> State {
        match self.phase {
            Idle => {
                any deposit in 1..=5 {
                    let d = deposit.to_rational();
                    let f = d * FEE_RATE;
                    let n = d - f;
                    State {
                        phase: Active,
                        gross: self.gross + d,
                        fee: self.fee + f,
                        net: self.net + n,
                        owners: self.owners.update(2, 20),
                    }
                }
            }
            Active => State { ..self, phase: Done },
            Done => self,
        }
    }

    fn conserved(self) -> Bool {
        let third = Rational::new(1, 3);
        self.fee + self.net == self.gross
            && self.gross >= 0.0
            && third + third + third == 1.0
            && Rational::new(-3, 2).floor() == -2
            && Rational::new(-3, 2).ceil() == -1
            && Rational::new(-3, 2).trunc() == -1
            && Rational::new(5, 2).round() == 3
            && Rational::from_int(4).is_int()
    }

    fn key1_preserved(self) -> Bool {
        self.owners[1] == 10
    }
}

model Protocol {
    init = State::init;
    next = State::next;
    inductive = [State::conserved, State::key1_preserved];
}
"#;
    let prog = load_inline(spec, Some("Protocol"));
    let nat = prove(
        &prog,
        &ProveOptions {
            solver: Solver::Native,
            dump_smt: true,
            no_cache: true,
            ..ProveOptions::default()
        },
    );
    let z3 = prove(
        &prog,
        &ProveOptions {
            solver: Solver::Z3,
            dump_smt: true,
            no_cache: true,
            ..ProveOptions::default()
        },
    );
    assert_eq!(nat.outcome, ProveOutcome::Proved, "native prove failed: {nat:#?}");
    assert_eq!(z3.outcome, ProveOutcome::Proved, "z3 prove failed: {z3:#?}");
}

/// Deterministic xorshift64 PRNG for seeded differential fuzzing.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn range(&mut self, n: usize) -> usize {
        (self.next() as usize) % n
    }
    fn i64_range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next() % ((hi - lo + 1) as u64)) as i64
    }
}

#[test]
fn seeded_differential_fuzz_lia_euf_arrays_against_z3() {
    let mut rng = Rng(0x5EED_C0DE_1234_5678);
    let mut sat_count = 0usize;
    let mut unsat_count = 0usize;

    for case in 0..80 {
        let vars = ["self.a", "self.b", "self.c"];
        let mut guard_parts = Vec::new();
        let num_clauses = 2 + rng.range(4);
        for _ in 0..num_clauses {
            let v1 = vars[rng.range(3)];
            let v2 = vars[rng.range(3)];
            let k1 = rng.i64_range(-3, 3);
            let k2 = rng.i64_range(-3, 3);
            let rhs = rng.i64_range(-5, 5);
            let op = match rng.range(5) {
                0 => "<=",
                1 => "<",
                2 => ">=",
                3 => ">",
                _ => "==",
            };
            guard_parts.push(format!("({k1} * {v1} + {k2} * {v2} {op} {rhs})"));
        }
        let guard = guard_parts.join(" && ");
        let k_write = rng.i64_range(0, 2);
        let k_read = rng.i64_range(0, 2);
        let inv_rhs = rng.i64_range(-1, 3);
        let da = rng.i64_range(0, 2);
        let db = rng.i64_range(-1, 2);

        let src = format!(
            r#"
struct State {{
    a: Int,
    b: Int,
    c: Int,
    m: Map<Int, Int>,
}}

impl State {{
    action init() -> State {{
        State {{ a: 0, b: 0, c: 0, m: {{ 0 -> 0, 1 -> 0, 2 -> 0 }} }}
    }}

    action next(self) -> State {{
        require {guard};
        State {{
            a: self.a + {da},
            b: self.b + {db},
            c: self.c + 1,
            m: self.m.update({k_write}, self.a + 1),
        }}
    }}

    fn p(self) -> Bool {{
        self.a + self.b <= {inv_rhs} && self.m[{k_read}] <= 2
    }}
}}

model Fuzz {{
    init = State::init;
    next = State::next;
    invariants = [State::p];
}}
"#
        );

        let prog = load_inline(&src, Some("Fuzz"));
        let nat = check_symbolic(
            &prog,
            &SymbolicOptions {
                solver: Solver::Native,
                depth: 3,
                timeout: Duration::from_secs(5),
                ..SymbolicOptions::default()
            },
        );
        let z3 = check_symbolic(
            &prog,
            &SymbolicOptions {
                solver: Solver::Z3,
                depth: 3,
                timeout: Duration::from_secs(5),
                ..SymbolicOptions::default()
            },
        );
        let nat_viol = matches!(nat.outcome, SymbolicOutcome::InvariantViolated { .. });
        let z3_viol = matches!(z3.outcome, SymbolicOutcome::InvariantViolated { .. });
        assert!(
            !matches!(nat.outcome, SymbolicOutcome::Unknown { .. } | SymbolicOutcome::Error { .. }),
            "fuzz case {case}: native returned Unknown/Error: {nat:#?}\nspec:\n{src}"
        );
        assert_eq!(
            nat_viol, z3_viol,
            "fuzz case {case}: native vs z3 disagreement!\nnative: {nat:#?}\nz3: {z3:#?}\nspec:\n{src}"
        );
        if nat_viol {
            sat_count += 1;
        } else {
            unsat_count += 1;
        }
    }
    assert!(
        sat_count > 5 && unsat_count > 5,
        "fuzz distribution too skewed: sat={sat_count} unsat={unsat_count}"
    );
}

#[test]
fn native_proves_quantified_tcommit_two_phase_and_bounded_int_quantifiers_without_epr() {
    // 1. Unbounded abstract `type RM` Two-Phase Commit (bypassing EPR via dump_smt = true!)
    let two_phase = r#"
type RM;

type RMState =
    | Working
    | Prepared
    | Committed
    | Aborted

type TMState =
    | Init
    | Done { committed: Bool }

struct State {
    rm_state: Map<RM, RMState>,
    tm_state: TMState,
    tm_prepared: Set<RM>,
}

impl State {
    action init() -> State {
        State {
            rm_state: { rm -> Working for rm: RM },
            tm_state: Init,
            tm_prepared: {},
        }
    }

    action rm_prepare(self, rm: RM) -> State {
        require self.rm_state[rm] == Working;
        Self {
            ..self,
            rm_state: self.rm_state.update(rm, Prepared),
        }
    }

    action tm_rcv_prepared(self, rm: RM) -> State {
        require self.tm_state == Init && self.rm_state[rm] == Prepared;
        Self {
            ..self,
            tm_prepared: self.tm_prepared | {rm},
        }
    }

    action tm_commit(self) -> State {
        require self.tm_state == Init
            && all rm: RM { rm in self.tm_prepared };
        Self {
            ..self,
            tm_state: Done { committed: true },
        }
    }

    action rm_commit(self, rm: RM) -> State {
        require self.tm_state == Done { committed: true };
        Self {
            ..self,
            rm_state: self.rm_state.update(rm, Committed),
        }
    }

    action rm_abort(self, rm: RM) -> State {
        require self.rm_state[rm] == Working;
        Self {
            ..self,
            rm_state: self.rm_state.update(rm, Aborted),
        }
    }

    action next(self) -> State {
        any {
            self.tm_commit(),
            any rm: RM {
                self.rm_prepare(rm),
                self.tm_rcv_prepared(rm),
                self.rm_commit(rm),
                self.rm_abort(rm),
            },
        }
    }

    fn consistent(self) -> Bool {
        all rm1: RM, rm2: RM {
            !(self.rm_state[rm1] == Aborted && self.rm_state[rm2] == Committed)
        }
    }

    fn inv_prepared(self) -> Bool {
        all rm: RM {
            !(rm in self.tm_prepared) || (self.rm_state[rm] != Working && self.rm_state[rm] != Aborted)
        }
    }

    fn inv_tm_committed(self) -> Bool {
        !(self.tm_state == Done { committed: true }) || all rm: RM { rm in self.tm_prepared }
    }

    fn inv_rm_committed(self) -> Bool {
        all rm: RM {
            !(self.rm_state[rm] == Committed) || (self.tm_state == Done { committed: true })
        }
    }
}

model TwoPhase {
    init = State::init;
    next = State::next;
    inductive = [
        State::consistent,
        State::inv_prepared,
        State::inv_tm_committed,
        State::inv_rm_committed,
    ];
}
"#;
    let prog = spock_types::load_abstract("two_phase.spock", two_phase, Some("TwoPhase"))
        .expect("valid abstract spec");
    let nat = prove(
        &prog,
        &ProveOptions {
            solver: Solver::Native,
            dump_smt: true, // bypass EPR to test native E-matching + MBQI directly!
            no_cache: true,
            ..ProveOptions::default()
        },
    );
    let z3 = prove(
        &prog,
        &ProveOptions {
            solver: Solver::Z3,
            dump_smt: true,
            no_cache: true,
            ..ProveOptions::default()
        },
    );
    assert_eq!(nat.outcome, ProveOutcome::Proved, "native two-phase failed: {nat:#?}");
    assert_eq!(z3.outcome, ProveOutcome::Proved, "z3 two-phase failed: {z3:#?}");

    // 2. Bounded integer quantifier (`all i in 0..=4`) + Set operations!
    let bounded_spec = r#"
struct State {
    scores: Map<Int, Int>,
}

impl State {
    action init() -> State {
        State { scores: { 0 -> 1, 1 -> 1, 2 -> 1, 3 -> 1, 4 -> 1 } }
    }

    action next(self) -> State {
        any k in 0..=4 {
            State { scores: self.scores.update(k, self.scores[k] + 1) }
        }
    }

    fn all_positive(self) -> Bool {
        all i in 0..=4 { self.scores[i] >= 1 }
    }
}

model Bounded {
    init = State::init;
    next = State::next;
    inductive = [State::all_positive];
}
"#;
    let bprog = load_inline(bounded_spec, Some("Bounded"));
    let nat_b = prove(
        &bprog,
        &ProveOptions {
            solver: Solver::Native,
            dump_smt: true,
            no_cache: true,
            ..ProveOptions::default()
        },
    );
    assert_eq!(nat_b.outcome, ProveOutcome::Proved, "native bounded quant failed: {nat_b:#?}");
}
