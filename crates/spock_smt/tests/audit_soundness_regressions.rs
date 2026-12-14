//! Regression tests for all 6 soundness audit findings (3896c05):
//! 1. EPR universal witness counting under concrete universal quantifiers (`epr.rs`)
//! 2. COI range-parameter soundness (`coi.rs`)
//! 3. Ghost COI fairness preservation (`coi.rs`) + lasso closing-edge replay (`search.rs`)
//! 4. POR disabled-arm closure preserving error dependencies through `#ghost` fields (`por.rs`)
//! 5. SMT `replace_ident` skipping quoted string literals (`prove.rs`)
//! 6. SMT `choose` over `Map` matching RFD0001 `(key, value)` pair ordering (`encode.rs`)

use spock_engine::{
    Ending, Options as EngineOptions, Outcome as EngineOutcome, check as engine_check,
};
use spock_ir::Program;
use spock_smt::{ProveOptions, ProveOutcome, SymbolicOptions, SymbolicOutcome, check_symbolic, prove};

fn load(source: &str, model: &str) -> Program {
    spock_types::load_all("audit.spock", source, Some(model))
        .unwrap_or_else(|e| panic!("load failed: {e:#?}"))
}

fn load_abstract(source: &str, model: &str) -> Program {
    spock_types::load_abstract("audit.spock", source, Some(model))
        .unwrap_or_else(|e| panic!("load_abstract failed: {e:#?}"))
}

#[test]
fn audit_1_epr_counts_existential_witnesses_per_concrete_universal_instantiation() {
    let src = r#"
type Node;
struct State { seen: Set<Node>, bad: Bool }
impl State {
  action init() -> State { any n: Node { State { seen: {n}, bad: false } } }
  action next(self) -> State {
    require all flag: Bool { exists n: Node { (n in self.seen) == flag } };
    State { ..self, bad: true }
  }
  fn safe(self) -> Bool { !self.bad }
}
model every {
  init = State::init;
  next = State::next;
  invariants = [State::safe];
  deadlock = false;
}
model two {
  ..every;
  type Node = {a, b};
}
"#;
    // Concrete model `two` violates `safe` in 1 step.
    let concrete = load(src, "two");
    let c_rep = engine_check(&concrete, &EngineOptions::exact());
    assert!(
        matches!(c_rep.outcome, EngineOutcome::InvariantViolated { .. }),
        "expected concrete violation, got {c_rep:?}"
    );

    // Abstract model `every` MUST NOT falsely prove `safe`!
    let abs = load_abstract(src, "every");
    let p_rep = prove(&abs, &ProveOptions::default());
    assert_ne!(
        p_rep.outcome,
        ProveOutcome::Proved,
        "EPR falsely proved universal safety on 1-node cutoff: {p_rep:#?}"
    );
}

#[test]
fn audit_2_coi_does_not_trust_unchecked_range_parameters() {
    let src = r#"
type Bit = 0..=1;
struct State { failed: Bool, bit: Bit }
impl State {
  action init() -> State { State { failed: false, bit: 0 } }
  action set(self, v: Bit) -> State { State { ..self, bit: v } }
  action next(self) -> State { self.set(2) }
  fn ok(self) -> Bool { !self.failed }
}
model m {
  init = State::init;
  next = State::next;
  invariants = [State::ok];
  deadlock = false;
}
"#;
    let p = load(src, "m");
    let exact = engine_check(&p, &EngineOptions::exact());
    let default = engine_check(&p, &EngineOptions::default());
    assert!(
        matches!(exact.outcome, EngineOutcome::InvariantViolated { .. }),
        "exact should catch out-of-range State.bit = 2, got {exact:?}"
    );
    assert!(
        matches!(default.outcome, EngineOutcome::InvariantViolated { .. }),
        "default COI must also catch out-of-range State.bit = 2, got {default:?}"
    );
    let p_rep = prove(&p, &ProveOptions::default());
    assert_ne!(
        p_rep.outcome,
        ProveOutcome::Proved,
        "prove must not falsely prove with COI dropping bit: {p_rep:#?}"
    );
}

#[test]
fn audit_3a_ghost_coi_preserves_weakly_fair_verdict() {
    let src = r#"
struct State { done: Bool, #bit: Bool }
impl State {
  action init() -> State { State { done: false, #bit: false } }
  action spin(self) -> State { State { done: false, #bit: !self.#bit } }
  action finish(self) -> State { State { ..self, done: true } }
  action next(self) -> State { any { self.spin(), self.finish() } }
  fn is_done(self) -> Bool { self.done }
}
model m {
  init = State::init;
  next = State::next;
  fairness = [weakly_fair(State::next)];
  properties = [eventually(State::is_done)];
  deadlock = false;
}
"#;
    let p = load(src, "m");
    let exact = engine_check(&p, &EngineOptions::exact());
    let default = engine_check(&p, &EngineOptions::default());
    assert!(
        matches!(exact.outcome, EngineOutcome::TemporalViolated { .. }),
        "exact should violate eventually(done), got {exact:?}"
    );
    assert!(
        matches!(default.outcome, EngineOutcome::TemporalViolated { .. }),
        "COI must preserve TemporalViolated under weakly_fair, got {default:?}"
    );
}

#[test]
fn audit_3b_coi_lasso_replay_closes_full_concrete_cycle() {
    let src = r#"
struct State { lit: Bool, #bit: Bool }
impl State {
  action init() -> State { State { lit: false, #bit: false } }
  action next(self) -> State {
    State {
      lit: !self.lit,
      #bit: if self.lit { !self.#bit } else { self.#bit },
    }
  }
  fn never_done(self) -> Bool { false }
}
model m {
  init = State::init;
  next = State::next;
  fairness = [weakly_fair(State::next)];
  properties = [eventually(State::never_done)];
  deadlock = false;
}
"#;
    let p = load(src, "m");
    // Confirm COI actually projects `#bit` out (since `lit: !self.lit` provably changes),
    // exercising `replay_coi_trace`'s closing-edge unrolling.
    let coi = spock_ir::coi::project_dead_fields(&p);
    assert!(coi.is_some(), "expected ghost-only COI to project #bit");
    let default = engine_check(&p, &EngineOptions::default());
    let EngineOutcome::TemporalViolated { trace, ending: Ending::Back { to, step }, .. } =
        default.outcome
    else {
        panic!("expected TemporalViolated with Ending::Back, got {:?}", default.outcome);
    };
    // Concrete cycle is (false,false) -> (true,false) -> (false,true) -> (true,true) -> (false,false):
    // 4 distinct states, closing edge fields MUST equal trace[to].fields!
    assert_eq!(trace.len(), 4, "concrete lasso must unroll to 4 states, got {trace:#?}");
    assert_eq!(
        step.fields, trace[to].fields,
        "closing edge must match trace[{to}] in ALL fields (including #bit)"
    );
}

#[test]
fn audit_4_por_preserves_ghost_error_dependencies() {
    let src = r#"
struct State { locked: Bool, #d: 0..=1 }
impl State {
  action init() -> State { State { locked: false, #d: 1 } }
  action clear(self) -> State { State { ..self, #d: 0 } }
  action lock(self) -> State { State { ..self, locked: true } }
  action test(self) -> State {
    require !self.locked;
    let n = 1 / self.#d;
    require false;
    State { ..self, #d: n }
  }
  action next(self) -> State { any { self.clear(), self.lock(), self.test() } }
  fn ok(self) -> Bool { true }
}
model m {
  init = State::init;
  next = State::next;
  invariants = [State::ok];
  deadlock = false;
}
"#;
    let p = load(src, "m");
    let no_por = engine_check(&p, &EngineOptions { por: false, ..EngineOptions::default() });
    let with_por = engine_check(&p, &EngineOptions::default());
    assert!(
        matches!(no_por.outcome, EngineOutcome::Error { .. }),
        "no-por should catch division by zero, got {no_por:?}"
    );
    assert!(
        matches!(with_por.outcome, EngineOutcome::Error { .. }),
        "POR must preserve ghost error dependency and catch division by zero, got {with_por:?}"
    );
}

#[test]
fn audit_5_smt_replace_ident_does_not_rewrite_quoted_strings() {
    let src1 = r#"
struct State { s: String }
impl State {
  action init() -> State { State { s: "s_next" } }
  action next(self) -> State { self }
  fn bad_inv(self) -> Bool { self.s == "s_cur" && self.s.len() > 0 }
}
model m {
  init = State::init;
  next = State::next;
  invariants = [State::bad_inv];
  deadlock = false;
}
"#;
    let p1 = load(src1, "m");
    let p1_rep = prove(&p1, &ProveOptions::default());
    assert_ne!(
        p1_rep.outcome,
        ProveOutcome::Proved,
        "prove must not rewrite \"s_next\" / \"s_cur\" inside quoted strings: {p1_rep:#?}"
    );

    let src2 = r#"
struct State { s: String }
impl State {
  action init() -> State { State { s: "start" } }
  action next(self) -> State { State { s: "s_cur" } }
  fn not_scur(self) -> Bool { self.s != "s_cur" }
}
model m {
  init = State::init;
  next = State::next;
  invariants = [State::not_scur];
  deadlock = false;
}
"#;
    let p2 = load(src2, "m");
    let sym = check_symbolic(&p2, &SymbolicOptions { depth: 1, ..SymbolicOptions::default() });
    assert!(
        matches!(sym.outcome, SymbolicOutcome::InvariantViolated { .. }),
        "symbolic depth 1 must detect State.s == \"s_cur\", got {sym:#?}"
    );
}

#[test]
fn audit_6_smt_choose_over_map_matches_cpu_pair_order() {
    let src = r#"
struct State { m: Map<0..=2, Bool> }
impl State {
  action init() -> State {
    let m = choose m: Map<0..=2, Bool> {
      m == {0 -> true, 1 -> false} || m == {0 -> false, 2 -> false}
    };
    State { m }
  }
  action next(self) -> State { self }
  fn expects_first_map(self) -> Bool { self.m == {0 -> true, 1 -> false} }
  fn expects_least_map(self) -> Bool { self.m == {0 -> false, 2 -> false} }
}
model wrong_inv {
  init = State::init;
  next = State::next;
  invariants = [State::expects_first_map];
  deadlock = false;
}
model right_inv {
  init = State::init;
  next = State::next;
  invariants = [State::expects_least_map];
  deadlock = false;
}
"#;
    let wrong = load(src, "wrong_inv");
    assert!(matches!(
        engine_check(&wrong, &EngineOptions::exact()).outcome,
        EngineOutcome::InvariantViolated { .. }
    ));
    let p_wrong = prove(&wrong, &ProveOptions::default());
    assert_ne!(
        p_wrong.outcome,
        ProveOutcome::Proved,
        "prove must agree with CPU Map order and NOT prove wrong_inv: {p_wrong:#?}"
    );
    let sym_wrong =
        check_symbolic(&wrong, &SymbolicOptions { depth: 0, ..SymbolicOptions::default() });
    assert!(
        matches!(sym_wrong.outcome, SymbolicOutcome::InvariantViolated { .. }),
        "symbolic must agree with CPU Map order and refute wrong_inv: {sym_wrong:#?}"
    );

    let right = load(src, "right_inv");
    assert_eq!(engine_check(&right, &EngineOptions::exact()).outcome, EngineOutcome::Ok);
    let p_right = prove(&right, &ProveOptions::default());
    assert_eq!(
        p_right.outcome,
        ProveOutcome::Proved,
        "prove should prove right_inv (least Map in RFD0001 order): {p_right:#?}"
    );
}
