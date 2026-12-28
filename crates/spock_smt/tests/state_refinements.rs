//! RFD0009 state refinements are safety goals on every backend, never assumptions.
use spock_engine::{Backend, Options, Outcome, check_on};
use spock_smt::{ProveOutcome, SymbolicOptions, SymbolicOutcome, check_symbolic, prove};

const COUNTER: &str = r#"
struct State { x: Int where x >= 0, limit: Int } where self.x <= self.limit

impl State {
    action init() -> State { State { x: 0, limit: 1 } }
    action next(self) -> State { Self { ..self, x: self.x + 1 } }
}
model m { init = State::init; next = State::next; deadlock = false; }
"#;

fn violation(source: &str, expected: &str, depth: usize) {
    let p = spock_types::load("counter.spock", source, None).unwrap();
    for backend in [Backend::Vm, Backend::MachineCode] {
        let outcome = check_on(&p, &Options::exact(), backend).outcome;
        let Outcome::InvariantViolated { name, trace } = outcome else {
            panic!("{backend:?}: {outcome:?}");
        };
        assert_eq!(name, expected);
        assert_eq!(trace.len(), depth + 1);
    }
    let options = SymbolicOptions { depth, ..Default::default() };
    let outcome = check_symbolic(&p, &options).outcome;
    let SymbolicOutcome::InvariantViolated { name, trace } = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(name, expected);
    assert_eq!(trace.len(), depth + 1);
    let outcome = prove(&p, &Default::default()).outcome;
    let ProveOutcome::Failed { failures } = outcome else { panic!("{outcome:?}") };
    assert!(failures.iter().any(|f| f.target == expected), "{failures:?}");
}

#[test]
fn initial_and_successor_violations_identify_the_clause() {
    violation(&COUNTER.replace("x: 0", "x: -1"), "where State.x", 0);
    violation(COUNTER, "where State", 2);
}

#[test]
fn a_guard_can_establish_the_refinement() {
    let source = COUNTER.replace("Self {", "require self.x < self.limit; Self {");
    let p = spock_types::load("counter.spock", &source, None).unwrap();
    assert_eq!(prove(&p, &Default::default()).outcome, ProveOutcome::Proved);
    assert_eq!(check_symbolic(&p, &Default::default()).outcome, SymbolicOutcome::Ok);
}

#[test]
fn explicit_inductive_and_constraints_cannot_hide_a_bad_successor() {
    let source = COUNTER
        .replace(
            "action init",
            "fn bounded(self) -> Bool { self.x <= self.limit }
             fn bounded_step(self, next: State) -> Bool { next.x <= next.limit }
             fn nonnegative(self) -> Bool { self.x >= 0 }
             action init",
        )
        .replace("deadlock = false;", "deadlock = false; inductive = [State::nonnegative];");
    let p = spock_types::load("counter.spock", &source, None).unwrap();
    let outcome = prove(&p, &Default::default()).outcome;
    let ProveOutcome::Failed { failures } = outcome else { panic!("{outcome:?}") };
    assert!(failures.iter().any(|f| f.target == "where State"), "{failures:?}");

    let source =
        source.replace("inductive = [State::nonnegative]", "constraints = [State::bounded]");
    violation(&source, "where State", 2);
    let step = source
        .replace("constraints = [State::bounded]", "step_constraints = [State::bounded_step]");
    violation(&step, "where State", 2);
}

#[test]
fn refined_aliases_check_all_direct_uses() {
    let source = r#"
type Small = Int where self <= 1;
struct State { x: Small, y: Small }
impl State {
    action init() -> State { State { x: 0, y: 1 } }
    action next(self) -> State { Self { ..self, y: self.y + 1 } }
}
model m { init = State::init; next = State::next; deadlock = false; }
"#;
    violation(source, "where State.y (Small)", 1);
    violation(&source.replace("x: 0", "x: 2"), "where State.x (Small)", 0);
}

#[test]
fn each_refined_record_field_is_checked_even_when_another_copy_is_valid() {
    let source = r#"
struct Account { balance: Int where balance >= 0, limit: Int } where self.balance <= self.limit
struct State { left: Account, right: Account }
impl State {
    action init() -> State {
        State { left: Account { balance: 0, limit: 0 }, right: Account { balance: 0, limit: 1 } }
    }
    action next(self) -> State {
        Self { ..self, right: Account { balance: self.right.balance + 1, limit: self.right.limit } }
    }
}
model m { init = State::init; next = State::next; deadlock = false; }
"#;
    violation(source, "where State.right (Account)", 2);
    violation(
        &source.replace("balance: 0, limit: 0", "balance: -1, limit: 0"),
        "where State.left (Account.balance)",
        0,
    );
    let guarded = source.replace("Self {", "require self.right.balance < self.right.limit; Self {");
    let p = spock_types::load("account.spock", &guarded, None).unwrap();
    assert_eq!(prove(&p, &Default::default()).outcome, ProveOutcome::Proved);
}
