//! `Nat` is an unbounded nonnegative SMT integer, not `0..=i64::MAX` (RFD0018).

use spock_engine::{Backend, Options, Outcome, Value, check_on};
use spock_ir::Program;
use spock_smt::{
    ProveOptions, ProveOutcome, SymbolicOptions, SymbolicOutcome, check_symbolic, prove,
};

fn load(source: &str, abstract_constants: bool) -> Program {
    load_model(source, abstract_constants, None)
}

fn load_model(source: &str, abstract_constants: bool, model: Option<&str>) -> Program {
    let result = if abstract_constants {
        spock_types::load_abstract("nat.spock", source, model)
    } else {
        spock_types::load_all("nat.spock", source, model)
    };
    result.unwrap_or_else(|ds| panic!("{ds:?}"))
}

const COUNTER: &str = r#"
    const START: Nat;
    struct State { n: Nat }
    impl State {
        action init() -> State { State { n: START } }
        action next(self) -> State { Self { n: self.n + 1 } }
        fn nonnegative(self) -> Bool { self.n >= 0 }
        fn grows(self, next: State) -> Bool { next.n > self.n }
    }
    model m {
        init = State::init; next = State::next;
        invariants = [State::nonnegative]; step_properties = [State::grows];
        deadlock = false;
    }
"#;

#[test]
fn natural_counter_proves_for_every_start_and_has_no_machine_upper_bound() {
    let p = load(COUNTER, true);
    let report = prove(&p, &ProveOptions::default());
    assert_eq!(report.outcome, ProveOutcome::Proved, "{report:#?}");
    assert_eq!(report.proved, report.obligations);
    // Starting at the native maximum and taking one more step is legal symbolically. No
    // counterexample needs decoding: we check the nonnegative invariant, not a machine bound.
    let max = COUNTER.replace("const START: Nat;", "const START: Nat = 9223372036854775807;");
    let p = load(&max, false);
    let report = check_symbolic(&p, &SymbolicOptions { depth: 2, ..SymbolicOptions::default() });
    assert_eq!(report.outcome, SymbolicOutcome::Ok, "{report:#?}");
    for backend in [Backend::Vm, Backend::MachineCode] {
        let native = check_on(
            &p,
            &Options { workers: 1, progress: false, max_distinct: None, expected_distinct: None },
            backend,
        );
        assert!(
            matches!(native.outcome, Outcome::Error { ref message, .. }
            if message.contains("integer overflow")),
            "{native:#?}"
        );
    }
}

const LEDGER: &str = r#"
    const STOCK: Nat;
    struct State { free: Nat, held: Nat }
    impl State {
        action init() -> State { State { free: STOCK, held: 0 } }
        action reserve(self) -> State {
            require self.free > 0;
            State { free: self.free - 1, held: self.held + 1 }
        }
        action cancel(self) -> State {
            require self.held > 0;
            State { free: self.free + 1, held: self.held - 1 }
        }
        action next(self) -> State { any { self.reserve(), self.cancel() } }
        fn conservation(self) -> Bool { self.free + self.held == STOCK }
        fn within_stock(self) -> Bool { self.held <= STOCK }
    }
    model m {
        init = State::init; next = State::next;
        invariants = [State::conservation, State::within_stock];
        inductive = [State::conservation]; deadlock = false;
    }
"#;

#[test]
fn natural_nonnegativity_is_an_inductive_hypothesis_not_an_upper_bound() {
    let report = prove(&load(LEDGER, true), &ProveOptions::default());
    assert_eq!(report.outcome, ProveOutcome::Proved, "{report:#?}");
    // Mutation control: Int does not imply nonnegativity; the same inductive invariant is
    // insufficient if free/held can be negative. Do not silently change Int's semantics.
    let integers = LEDGER.replace(": Nat", ": Int");
    let report = prove(&load(&integers, true), &ProveOptions::default());
    assert!(matches!(report.outcome, ProveOutcome::Failed { .. }), "{report:#?}");
}

#[test]
fn dropping_the_guard_cannot_prove_or_symbolically_pass_a_negative_nat() {
    let bad = LEDGER.replace("require self.free > 0;", "");
    let p = load(&bad, true);
    let report = prove(&p, &ProveOptions::default());
    assert!(matches!(report.outcome, ProveOutcome::Failed { .. }), "{report:#?}");
    let report = check_symbolic(&p, &SymbolicOptions { depth: 2, ..SymbolicOptions::default() });
    assert!(
        matches!(report.outcome, SymbolicOutcome::Error { ref message, .. }
        if message.contains("negative Nat")),
        "{report:#?}"
    );
}

const BOUNDARIES: &str = r#"
    const INPUT: Int = -1;
    type Payload = | Count(Nat) | Empty
    struct Box { n: Nat }
    struct State { n: Nat }
    fn parameter(n: Nat) -> Bool { true }
    fn result(n: Int) -> Nat { n }
    impl State {
        action init() -> State { State { n: 0 } }
        action next(self) -> State { self }
        fn exercise(self) -> Bool { BODY }
    }
    model m { init = State::init; next = State::next; invariants = [State::exercise]; }
"#;

#[test]
fn symbolic_nat_boundaries_are_obligations_not_assumptions() {
    for body in [
        "parameter(INPUT)",
        "result(INPUT) == 0",
        "let n: Nat = INPUT; true",
        "let b = Box { n: INPUT }; b.n == 0",
        "let p = Count(INPUT); p != Empty",
        "let s: Set<Nat> = {INPUT}; s.len() == 1",
        "let s: Seq<Nat> = [INPUT]; s.len() == 1",
        "let m: Map<Nat, Bool> = {INPUT -> true}; m.len() == 1",
        "let m: Map<Bool, Nat> = {true -> INPUT}; m.len() == 1",
        "let o: Option<Int> = Some(INPUT); let n: Option<Nat> = o; n != None",
        "let t: (Int, Bool) = (INPUT, true); let n: (Nat, Bool) = t; n.0 == 0",
        "INPUT.to_nat() == 0",
    ] {
        let p = load(&BOUNDARIES.replace("BODY", body), false);
        let report = prove(&p, &ProveOptions::default());
        assert!(matches!(report.outcome, ProveOutcome::Failed { .. }), "{body}: {report:#?}");
        let report =
            check_symbolic(&p, &SymbolicOptions { depth: 0, ..SymbolicOptions::default() });
        assert!(
            matches!(report.outcome, SymbolicOutcome::Error { ref message, .. }
            if message.contains("negative Nat")),
            "{body}: {report:#?}"
        );
    }
}

#[test]
fn short_circuiting_guards_nat_boundaries_and_comparisons_do_not_narrow() {
    let p = load(
        &BOUNDARIES.replace(
            "BODY",
            r#"
        let s: Set<Nat> = {0, 1};
        let m: Map<Nat, Bool> = {0 -> true};
        let n: Nat = 0;
        let discarded = if INPUT >= 0 { result(INPUT) } else { n };
        !(INPUT in s) && !m.contains_key(INPUT) && n != INPUT && n > INPUT &&
        (s - {INPUT}) == s && (INPUT >= 0 ==> parameter(INPUT)) &&
        (INPUT < 0 || parameter(INPUT)) && discarded == 0
    "#,
        ),
        false,
    );
    let report = prove(&p, &ProveOptions::default());
    assert_eq!(report.outcome, ProveOutcome::Proved, "{report:#?}");
    let report = check_symbolic(&p, &SymbolicOptions { depth: 1, ..SymbolicOptions::default() });
    assert_eq!(report.outcome, SymbolicOutcome::Ok, "{report:#?}");
}

#[test]
fn natural_stock_example_checks_and_proves_with_or_without_a_stock_binding() {
    let source = include_str!("../../../examples/natural_stock.spock");
    let concrete = load_model(source, false, Some("two_units"));
    let options =
        Options { workers: 1, progress: false, max_distinct: None, expected_distinct: None };
    for backend in [Backend::Vm, Backend::MachineCode] {
        let report = check_on(&concrete, &options, backend);
        assert_eq!(report.outcome, Outcome::Ok, "{report:#?}");
        assert_eq!(report.distinct, 3);
    }
    for (source, abstract_constants) in
        [(source.to_owned(), false), (source.replace("const STOCK = 2;", ""), true)]
    {
        let program = load_model(&source, abstract_constants, Some("two_units"));
        let report = prove(&program, &ProveOptions::default());
        assert_eq!(report.outcome, ProveOutcome::Proved, "{report:#?}");
    }
}

#[test]
fn natural_stock_example_loses_a_reserved_unit_in_the_shortest_named_counterexample() {
    let source = include_str!("../../../examples/natural_stock.spock");
    let broken = load_model(source, false, Some("lost_unit"));
    let options =
        Options { workers: 1, progress: false, max_distinct: None, expected_distinct: None };
    for backend in [Backend::Vm, Backend::MachineCode] {
        let report = check_on(&broken, &options, backend);
        let Outcome::InvariantViolated { name, trace } = report.outcome else {
            panic!("{report:#?}");
        };
        assert_eq!(name, "State::conservation");
        assert_eq!((report.depth, trace.len()), (3, 3));
        let actions: Vec<_> = trace
            .iter()
            .map(|s| s.action.map(|id| broken.actions[id.index()].name.as_str()))
            .collect();
        assert_eq!(
            actions,
            [None, Some("State::reserve_stock"), Some("State::drop_reserved_unit")]
        );
        let fields: Vec<_> = trace.iter().map(|s| s.fields.clone()).collect();
        assert_eq!(
            fields,
            [
                vec![Value::Int(2), Value::Int(0)],
                vec![Value::Int(1), Value::Int(1)],
                vec![Value::Int(1), Value::Int(0)],
            ]
        );
    }
    let before =
        check_symbolic(&broken, &SymbolicOptions { depth: 1, ..SymbolicOptions::default() });
    assert_eq!(before.outcome, SymbolicOutcome::Ok, "{before:#?}");
    let failure =
        check_symbolic(&broken, &SymbolicOptions { depth: 2, ..SymbolicOptions::default() });
    assert!(
        matches!(failure.outcome, SymbolicOutcome::InvariantViolated { ref name, ref trace }
        if name == "State::conservation" && trace.len() == 3),
        "{failure:#?}"
    );
}

#[test]
fn nested_natural_typeok_is_available_for_state_and_abstract_constants() {
    let source = r#"
        const N: Option<Nat>;
        struct State { values: Set<Nat>, counts: Map<Bool, Nat>, last: Option<Nat> }
        impl State {
            action init() -> State { State { values: {0}, counts: {true -> 0}, last: N } }
            action next(self) -> State { self }
            fn safe(self) -> Bool {
                (all n in self.values { n >= 0 }) &&
                (all k in self.counts.keys() { self.counts[k] >= 0 }) &&
                (match self.last { Some(n) => n >= 0, None => true })
            }
        }
        model m { init = State::init; next = State::next; invariants = [State::safe]; }
    "#;
    let program = load(source, true);
    let report = prove(&program, &ProveOptions::default());
    assert_eq!(report.outcome, ProveOutcome::Proved, "{report:#?}");
    let report =
        check_symbolic(&program, &SymbolicOptions { depth: 1, ..SymbolicOptions::default() });
    assert_eq!(report.outcome, SymbolicOutcome::Ok, "{report:#?}");
}

#[test]
fn negative_natural_constants_fail_before_assumptions() {
    let source = COUNTER.replace("const START: Nat;", "const START: Nat = 1 - 2;");
    let p = load(&source, false);
    let report = prove(&p, &ProveOptions::default());
    assert!(
        matches!(report.outcome, ProveOutcome::Error { ref message, .. }
        if message.contains("negative Nat")),
        "{report:#?}"
    );
    let report = check_symbolic(&p, &SymbolicOptions { depth: 1, ..SymbolicOptions::default() });
    assert!(
        matches!(report.outcome, SymbolicOutcome::Error { ref message, .. }
        if message.contains("negative Nat")),
        "{report:#?}"
    );
}
