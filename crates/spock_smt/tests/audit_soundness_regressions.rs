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
use spock_smt::{
    CtiReachability, ProveOptions, ProveOutcome, SymbolicOptions, SymbolicOutcome, TriageOptions,
    check_symbolic, prove, triage_failure_ctis,
};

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

fn load_err(src: &str, model: &str) -> String {
    let errs = spock_types::load_all("audit.spock", src, Some(model))
        .expect_err("expected lowering error, but spec lowered cleanly");
    errs.into_iter().map(|d| d.message).collect::<Vec<_>>().join("\n")
}

#[test]
fn audit2_1a_ghost_steps_to_noninterference_rejected() {
    let src = r#"
struct State {
    locked: Bool,
    failed: Bool,
    #d: 0..=1,
}

impl State {
    action init() -> State {
        State { locked: false, failed: false, #d: 1 }
    }
    action lock(self) -> State {
        Self { ..self, locked: true }
    }
    action clear(self) -> State {
        Self { ..self, #d: 0 }
    }
    action test(self) -> State {
        require !self.locked;
        require steps_to(self.clear(), self);
        Self { ..self, failed: true }
    }
    action next(self) -> State {
        any {
            self.lock(),
            self.test(),
            self.clear(),
        }
    }
    fn inv(self) -> Bool { !self.failed }
}

model m {
    init = State::init;
    next = State::next;
    invariants = [State::inv];
    deadlock = false;
}
"#;
    let msg = load_err(src, "m");
    assert!(
        msg.to_lowercase().contains("ghost"),
        "expected ghost non-interference error for steps_to on ghost state, got: {msg}"
    );
}

#[test]
fn audit2_1b_coi_fn_return_range_not_trusted() {
    let src = r#"
type Bit = 0..=1;

struct State {
    x: Bit,
}

impl State {
    action init() -> State {
        State { x: 0 }
    }
    fn bad(self) -> Bit {
        2
    }
    action next(self) -> State {
        let v = self.bad();
        Self { x: v }
    }
    fn ok(self) -> Bool {
        true
    }
}

model m {
    init = State::init;
    next = State::next;
    invariants = [State::ok];
    deadlock = false;
}
"#;
    let prog = load(src, "m");
    let no_coi = engine_check(&prog, &EngineOptions { coi: false, ..EngineOptions::default() });
    let with_coi = engine_check(&prog, &EngineOptions { coi: true, ..EngineOptions::default() });
    assert!(
        matches!(
            no_coi.outcome,
            EngineOutcome::InvariantViolated { .. } | EngineOutcome::Error { .. }
        ),
        "expected failure without COI, got: {:?}",
        no_coi.outcome
    );
    assert!(
        matches!(
            with_coi.outcome,
            EngineOutcome::InvariantViolated { .. } | EngineOutcome::Error { .. }
        ),
        "expected failure with COI (fn return Range type must not be trusted), got: {:?}",
        with_coi.outcome
    );
}

#[test]
fn audit2_2a_epr_rejects_duplicate_bool_keys_in_init_map() {
    let src = r#"
type Node;

struct State {
    m: Map<Bool, Bool>,
    seen: Set<Node>,
}

impl State {
    action init() -> State {
        State { m: { true -> true, true -> false }, seen: {} }
    }
    action next(self) -> State {
        self
    }
    fn inv(self) -> Bool {
        true
    }
}

model m {
    init = State::init;
    next = State::next;
    invariants = [State::inv];
    deadlock = false;
}
"#;
    let prog = load_abstract(src, "m");
    let res = prove(&prog, &ProveOptions::default());
    assert_ne!(
        res.outcome,
        ProveOutcome::Proved,
        "EPR must not prove a model with duplicate Bool keys in init map: {res:#?}"
    );
}

#[test]
fn audit2_2b_epr_rejects_negative_nat_in_state_constraint() {
    let src = r#"
type Node;

struct State {
    seen: Set<Node>,
}

impl State {
    action init() -> State {
        State { seen: {} }
    }
    action next(self) -> State {
        self
    }
    fn bad_cons(self) -> Bool {
        let z = 0;
        let x: Nat = z - 1;
        x >= 0
    }
    fn inv(self) -> Bool {
        true
    }
}

model m {
    init = State::init;
    next = State::next;
    constraints = [State::bad_cons];
    invariants = [State::inv];
    deadlock = false;
}
"#;
    let prog = load_abstract(src, "m");
    let res = prove(&prog, &ProveOptions::default());
    assert_ne!(
        res.outcome,
        ProveOutcome::Proved,
        "EPR must not prove a model with negative Nat coercion in state constraint: {res:#?}"
    );
}

#[test]
fn audit2_2c_epr_rejects_missing_key_index_in_step_property() {
    let src = r#"
type Node;

struct State {
    m: Map<Node, Bool>,
    tick: Bool,
}

impl State {
    action init() -> State {
        State { m: {}, tick: false }
    }
    action next(self) -> State {
        Self { ..self, tick: !self.tick }
    }
    fn step_ok(self, next: State) -> Bool {
        all n: Node { next.m[n] == self.m[n] }
    }
}

model m {
    init = State::init;
    next = State::next;
    step_properties = [State::step_ok];
    deadlock = false;
}
"#;
    let prog = load_abstract(src, "m");
    let res = prove(&prog, &ProveOptions::default());
    assert_ne!(
        res.outcome,
        ProveOutcome::Proved,
        "EPR must not prove a model whose step property indexes a missing map key: {res:#?}"
    );
}

#[test]
fn audit2_3_empty_choose_followed_by_guard_fails_prove_and_symbolic() {
    let src = r#"
struct State {
    x: 0..=1,
}

impl State {
    action init() -> State {
        State { x: 0 }
    }
    action next(self) -> State {
        let k = choose i: 0..=1 { i > 2 };
        require k == 0;
        Self { x: 1 }
    }
    fn inv(self) -> Bool {
        self.x <= 1
    }
}

model m {
    init = State::init;
    next = State::next;
    invariants = [State::inv];
    deadlock = false;
}
"#;
    let prog = load(src, "m");
    let exact = engine_check(&prog, &EngineOptions::default());
    assert!(
        matches!(exact.outcome, EngineOutcome::Error { .. }),
        "exact check should error on empty choose: {:?}",
        exact.outcome
    );
    let p = prove(&prog, &ProveOptions::default());
    assert_ne!(
        p.outcome,
        ProveOutcome::Proved,
        "prove must NOT prove empty choose followed by a guard: {p:#?}"
    );
    let sym = check_symbolic(&prog, &SymbolicOptions { depth: 3, ..SymbolicOptions::default() });
    assert!(
        matches!(sym.outcome, SymbolicOutcome::Error { .. }),
        "symbolic check must report Error on empty choose followed by guard, got: {:?}",
        sym.outcome
    );
}

#[test]
fn audit2_4_cti_triage_abstract_next_needing_two_atoms_is_reachable() {
    let src = r#"
type Node;

struct State {
    flag: Bool,
}

impl State {
    action init() -> State {
        State { flag: false }
    }
    action next(self) -> State {
        any a: Node {
            any b: Node {
                require a != b;
                Self { flag: true }
            }
        }
    }
    fn inv(self) -> Bool {
        !self.flag
    }
}

model m {
    init = State::init;
    next = State::next;
    invariants = [State::inv];
    deadlock = false;
}
"#;
    let prog = load_abstract(src, "m");
    let res = prove(&prog, &ProveOptions::default());
    assert!(matches!(res.outcome, ProveOutcome::Failed { .. }), "invariant must fail: {res:#?}");
    let triaged = triage_failure_ctis(
        &prog,
        &res,
        &TriageOptions { max_depth: 6, ..TriageOptions::default() },
    );
    assert!(
        triaged.iter().any(|r| matches!(r, Some(CtiReachability::Reachable { .. }))),
        "CTI triage must find Reachable when next needs 2 abstract atoms absent from fields/args, got: {triaged:?}"
    );
}

#[test]
fn audit2_5_smt_int_rem_and_div_minus_one_no_i64_overflow() {
    let src = r#"
struct State {
    x: Int,
}

impl State {
    action init() -> State {
        State { x: 0 }
    }
    action next(self) -> State {
        let r = self.x % -1;
        let q = self.x / -1;
        Self { x: r + q - q }
    }
    fn inv(self) -> Bool {
        true
    }
}

model m {
    init = State::init;
    next = State::next;
    invariants = [State::inv];
    deadlock = false;
}
"#;
    let prog = load(src, "m");
    let res = prove(&prog, &ProveOptions::default());
    assert_eq!(
        res.outcome,
        ProveOutcome::Proved,
        "unbounded SMT Int must not enforce i64::MIN / -1 or % -1 overflow: {res:#?}"
    );
}

#[test]
fn audit2_6_hof_and_defunc_coerce_nat_arguments() {
    let src_all = r#"
fn negative(x: Nat) -> Bool { x < 0 }

struct State {
    n: Nat,
}

impl State {
    action init() -> State { State { n: 0 } }
    action next(self) -> State { self }
    fn inv(self) -> Bool {
        {self.n - 1}.all(negative)
    }
}

model m {
    init = State::init;
    next = State::next;
    invariants = [State::inv];
    deadlock = false;
}
"#;
    let prog_all = load(src_all, "m");
    let exact_all = engine_check(&prog_all, &EngineOptions::default());
    assert!(
        matches!(exact_all.outcome, EngineOutcome::Error { .. }),
        "expected negative Nat error in {{self.n - 1}}.all(negative), got: {:?}",
        exact_all.outcome
    );
    let prove_all = prove(&prog_all, &ProveOptions::default());
    assert_ne!(
        prove_all.outcome,
        ProveOutcome::Proved,
        "prove must not prove {{self.n - 1}}.all(negative): {prove_all:#?}"
    );

    let src_map = r#"
fn id_nat(x: Nat) -> Nat { x }

struct State {
    n: Nat,
}

impl State {
    action init() -> State {
        State { n: {-1}.map(id_nat).min() }
    }
    action next(self) -> State { self }
    fn inv(self) -> Bool { self.n >= 0 }
}

model m {
    init = State::init;
    next = State::next;
    invariants = [State::inv];
    deadlock = false;
}
"#;
    let prog_map = load(src_map, "m");
    let exact_map = engine_check(&prog_map, &EngineOptions::default());
    assert!(
        matches!(exact_map.outcome, EngineOutcome::Error { .. }),
        "expected negative Nat error in {{-1}}.map(id_nat).min(), got: {:?}",
        exact_map.outcome
    );

    let src_closure = r#"
struct State {
    n: Nat,
}

impl State {
    action init() -> State { State { n: 0 } }
    action next(self) -> State { self }
    fn inv(self) -> Bool {
        {self.n - 1}.all(fn(x: Nat) { x < 0 })
    }
}

model m {
    init = State::init;
    next = State::next;
    invariants = [State::inv];
    deadlock = false;
}
"#;
    let prog_closure = load(src_closure, "m");
    let exact_closure = engine_check(&prog_closure, &EngineOptions::default());
    assert!(
        matches!(exact_closure.outcome, EngineOutcome::Error { .. }),
        "expected negative Nat error in beta-reduced closure fn(x: Nat), got: {:?}",
        exact_closure.outcome
    );
}

#[test]
fn audit2_7_relation_join_option_nat_and_option_int_matches() {
    let src = r#"
struct State {
    ok: Bool,
}

impl State {
    action init() -> State {
        let k1: Option<Nat> = Some(1);
        let k2: Option<Int> = Some(1);
        let r1 = {(1, k1)};
        let r2 = {(k2, 2)};
        let joined = r1.join(r2);
        State { ok: joined == {(1, 2)} }
    }
    action next(self) -> State { self }
    fn inv(self) -> Bool { self.ok }
}

model m {
    init = State::init;
    next = State::next;
    invariants = [State::inv];
    deadlock = false;
}
"#;
    let prog = load(src, "m");
    let rep = engine_check(&prog, &EngineOptions::default());
    assert!(
        matches!(rep.outcome, EngineOutcome::Ok),
        "join of Option<Nat> and Option<Int> keys must match Some(1), got: {:?}",
        rep.outcome
    );
}

#[test]
fn audit2_8_temporal_formula_lexical_scope_and_no_ignored_stmts() {
    let src_scope = r#"
const K: Int = 1;

struct State {
    x: 0..=2,
}

impl State {
    action init() -> State { State { x: 1 } }
    action next(self) -> State { self }
    fn target_is_global() -> Temporal {
        always(fn(s: State) { s.x == K })
    }
    fn wrapped() -> Temporal {
        all K in 0..=2 { State::target_is_global() }
    }
}

model m {
    init = State::init;
    next = State::next;
    properties = [State::wrapped];
    deadlock = false;
}
"#;
    let prog = load(src_scope, "m");
    let rep = engine_check(&prog, &EngineOptions::default());
    assert!(
        matches!(rep.outcome, EngineOutcome::Ok),
        "named Temporal fn must resolve global K (= 1), not caller quantifier binder K: {:?}",
        rep.outcome
    );

    let src_stmt = r#"
struct State { x: 0..=1 }
impl State {
    action init() -> State { State { x: 0 } }
    action next(self) -> State { self }
    fn prop() -> Temporal {
        let X = 1;
        eventually(fn(s: State) { s.x == 0 })
    }
}
model m {
    init = State::init;
    next = State::next;
    properties = [State::prop];
    deadlock = false;
}
"#;
    let msg = load_err(src_stmt, "m");
    assert!(
        msg.contains("statement"),
        "statements before temporal formula tail must be rejected, got: {msg}"
    );
}

#[test]
fn audit2_9_empty_set_and_seq_rejected_for_bool_and_int() {
    let req_seq = r#"
struct State { x: 0..=1 }
impl State {
    action init() -> State { State { x: 0 } }
    action next(self) -> State { require []; Self { x: 1 } }
}
model m { init = State::init; next = State::next; deadlock = false; }
"#;
    let msg1 = load_err(req_seq, "m");
    assert!(msg1.contains("sequence"), "require [] must fail typecheck: {msg1}");

    let req_set = r#"
struct State { x: 0..=1 }
impl State {
    action init() -> State { State { x: 0 } }
    action next(self) -> State { require {}; Self { x: 1 } }
}
model m { init = State::init; next = State::next; deadlock = false; }
"#;
    let msg2 = load_err(req_set, "m");
    assert!(msg2.contains("set"), "require {{}} must fail typecheck: {msg2}");

    let seq_as_int = r#"
struct State { x: Int }
impl State {
    action init() -> State { let v: Int = []; State { x: v } }
    action next(self) -> State { self }
}
model m { init = State::init; next = State::next; deadlock = false; }
"#;
    let msg3 = load_err(seq_as_int, "m");
    assert!(msg3.contains("sequence"), "let v: Int = [] must fail typecheck: {msg3}");
}

#[test]
fn audit2_10_qualified_ctor_does_not_resolve_to_local_variant() {
    let dir = std::env::temp_dir().join(format!("spock_audit2_10_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(dir.join("lib.spock"), "type Status = Online | Offline;\n").unwrap();
    let main_src = r#"
use lib;

type Here = Red | Blue;

struct State {
    h: Here,
}

impl State {
    action init() -> State {
        State { h: lib::Red }
    }
    action next(self) -> State { self }
}

model m {
    init = State::init;
    next = State::next;
    deadlock = false;
}
"#;
    let main_path = dir.join("main.spock");
    std::fs::write(&main_path, main_src).unwrap();
    let errs = spock_types::load_all(main_path.to_str().unwrap(), main_src, Some("m"))
        .expect_err("lib::Red must NOT resolve to local Here::Red");
    let _ = std::fs::remove_dir_all(&dir);
    let msg = errs.into_iter().map(|d| d.message).collect::<Vec<_>>().join("\n");
    assert!(msg.contains("lib::Red"), "expected unknown lib::Red diagnostic, got: {msg}");
}

#[test]
fn audit3_1_seq_map_filter_flat_map_builder_matches_vm_and_jit() {
    let elems = (0..4096).map(|i| i.to_string()).collect::<Vec<_>>().join(", ");
    let src = format!(
        r#"
struct State {{
    mapped_len: Int,
    filtered_len: Int,
    flat_len: Int,
    sample_ok: Bool,
}}

impl State {{
    action init() -> State {{
        let xs = [{elems}];
        let mapped = xs.map(fn(x: Int) {{ x + 1 }});
        let filtered = xs.filter(fn(x: Int) {{ x % 2 == 0 }});
        let flat = filtered.slice(0, 64).flat_map(fn(x: Int) {{ [x, x + 1] }});
        State {{
            mapped_len: mapped.len(),
            filtered_len: filtered.len(),
            flat_len: flat.len(),
            sample_ok: mapped[0] == 1 && mapped[4095] == 4096 && filtered[10] == 20 && flat[3] == 3,
        }}
    }}
    action next(self) -> State {{ self }}
    fn inv(self) -> Bool {{
        self.mapped_len == 4096
            && self.filtered_len == 2048
            && self.flat_len == 128
            && self.sample_ok
    }}
}}

model m {{
    init = State::init;
    next = State::next;
    invariants = [State::inv];
    deadlock = false;
}}
"#
    );
    let prog = load(&src, "m");
    let vm = spock_engine::check_on(&prog, &EngineOptions::default(), spock_engine::Backend::Vm);
    assert!(matches!(vm.outcome, EngineOutcome::Ok), "VM seq HOF builder failed: {:?}", vm.outcome);
    let jit = spock_engine::check_on(
        &prog,
        &EngineOptions::default(),
        spock_engine::Backend::MachineCode,
    );
    assert!(
        matches!(jit.outcome, EngineOutcome::Ok),
        "MachineCode JIT seq HOF builder failed: {:?}",
        jit.outcome
    );
}

#[test]
fn audit3_2_max_distinct_cuts_off_large_initial_space_early() {
    let src = r#"
struct State {
    a: 0..=99,
    b: 0..=99,
}

impl State {
    action init() -> State {
        any x in 0..=99 {
            any y in 0..=99 {
                State { a: x, b: y }
            }
        }
    }
    action next(self) -> State { self }
    fn inv(self) -> Bool { true }
}

model m {
    init = State::init;
    next = State::next;
    invariants = [State::inv];
    deadlock = false;
}
"#;
    let prog = load(src, "m");
    let rep = engine_check(
        &prog,
        &EngineOptions { workers: 1, max_distinct: Some(1), ..EngineOptions::default() },
    );
    assert!(
        matches!(rep.outcome, EngineOutcome::Error { ref message, .. } if message.contains("limit 1")),
        "expected max-distinct limit 1 stop, got: {:?}",
        rep.outcome
    );
    assert!(
        rep.distinct <= 2,
        "expected early cutoff at <= 2 distinct states instead of 10,000, got {}",
        rep.distinct
    );
}
