//! RFD0009. A call-site obligation is local to the evaluated path. A pure
//! function guarantee also quantifies over arguments the model never uses.
use spock_smt::{
    ObligationKind, ProveOptions, ProveOutcome, Solver, SymbolicOptions, SymbolicOutcome,
    check_symbolic_with_cache, prove,
};

fn load(src: &str) -> spock_ir::Program {
    spock_types::load("contract.spock", src, None)
        .unwrap_or_else(|d| panic!("{}\n{src}", d.render("contract.spock", src)))
}

fn proof(src: &str) -> ProveOutcome {
    let opts = ProveOptions { no_cache: true, workers: 1, ..Default::default() };
    prove(&load(src), &opts).outcome
}

fn bounded(src: &str) -> SymbolicOutcome {
    let opts = SymbolicOptions { depth: 3, ..Default::default() };
    check_symbolic_with_cache(&load(src), &opts, true, None).outcome
}

fn failed(src: &str, target: &str) {
    let outcome = proof(src);
    let ProveOutcome::Failed { failures } = outcome else { panic!("{outcome:?}") };
    assert!(
        failures.iter().any(|f| f.kind == ObligationKind::WellDefined
            && f.target == target
            && f.target_span.is_some_and(|span| src[span.lo as usize..span.hi as usize]
                .starts_with(target.split_whitespace().next().unwrap()))),
        "{failures:?}"
    );
}

fn violation(src: &str, owner: &str, post: bool) {
    let outcome = bounded(src);
    let SymbolicOutcome::ContractViolated { name, post: clause, span: Some(at), .. } = outcome
    else {
        panic!("{outcome:?}")
    };
    assert_eq!(name, owner);
    assert_eq!(post, clause);
    let kind = if post { "ensures" } else { "requires" };
    assert!(src[at.lo as usize..at.hi as usize].starts_with(kind));
    failed(src, &format!("{kind} {owner}"));
}

const MODEL: &str = r#"
struct State { x: Int }
impl State {
    action init() -> State { State { x: 0 } }
    action next(self) -> State { self }
    fn ok(self) -> Bool { self.x >= 0 }
}
model m { init = State::init; next = State::next; deadlock = false; invariants = [State::ok]; }
"#;

#[test]
fn postconditions_are_universal_and_requirements_limit_the_domain() {
    let source =
        format!("fn inc(n: Int) -> Int requires n >= 0 ensures result > 0 {{ n + 1 }}\n{MODEL}");
    assert_eq!(proof(&source), ProveOutcome::Proved);
    let unused = source.replace("n + 1", "n");
    assert_eq!(bounded(&unused), SymbolicOutcome::Ok);
    failed(&unused, "ensures inc");
    let weakened = source.replace("requires n >= 0", "");
    failed(&weakened, "ensures inc");
    // The function body must also satisfy the contracts of its callees.
    let nested = format!("fn outer(n: Int) -> Int ensures result > n {{ inc(n) }}\n{source}");
    failed(&nested, "requires inc");
    let typed = source.replace("n: Int", "n: Nat").replace("requires n >= 0", "");
    assert_eq!(proof(&typed), ProveOutcome::Proved);
}

#[test]
fn a_contradictory_requirement_cannot_prove_an_unused_guarantee() {
    let source =
        format!("fn f(n: Int) -> Int requires n < 0 requires n > 0 ensures false {{ n }}\n{MODEL}");
    let outcome = proof(&source);
    let ProveOutcome::Failed { failures } = outcome else { panic!("{outcome:?}") };
    assert!(
        failures.iter().any(|f| f.kind == ObligationKind::Vacuity && f.target == "f"),
        "{failures:?}"
    );
    let opts = ProveOptions {
        solver: Solver::Native,
        no_cache: true,
        check_vacuity: false,
        ..Default::default()
    };
    assert_eq!(prove(&load(&source), &opts).outcome, ProveOutcome::Proved);
}

#[test]
fn guarded_function_calls_and_multiple_clauses_keep_their_scope() {
    let source = format!(
        "fn half(n: Int) -> Int requires n > 0 ensures result >= 0 ensures result <= n {{ n / 2 }}\n{MODEL}"
    );
    let bad = source.replace("{ self.x >= 0 }", "{ half(self.x) >= 0 }");
    violation(&bad, "half", false);
    let safe = bad.replace("half(self.x) >= 0", "self.x <= 0 || half(self.x) >= 0");
    assert_eq!(bounded(&safe), SymbolicOutcome::Ok);
    assert_eq!(proof(&safe), ProveOutcome::Proved);
    let post = source.replace("result <= n", "result > n").replace("x: 0", "x: half(2)");
    violation(&post, "half", true);
}

#[test]
fn action_entry_is_checked_even_if_the_body_does_not_yield() {
    let source = MODEL.replace(
        "action next(self) -> State { self }",
        r#"
    action step(self, n: Int) -> State requires n > self.x ensures result.x == n {
        require false;
        Self { x: n }
    }
    action next(self) -> State { self.step(self.x) }
"#,
    );
    violation(&source, "State::step", false);
    // Entering an action is enough to evaluate requires, but a disabled
    // action has no result against which to evaluate ensures.
    let no_yield = source.replace("n > self.x", "n == self.x").replace("result.x == n", "false");
    assert_eq!(bounded(&no_yield), SymbolicOutcome::Ok);
    assert_eq!(proof(&no_yield), ProveOutcome::Proved);
    let safe = source.replace("self.step(self.x)", "require false; self.step(self.x)");
    assert_eq!(bounded(&safe), SymbolicOutcome::Ok);
    assert_eq!(proof(&safe), ProveOutcome::Proved);
}

#[test]
fn a_postcondition_checks_each_yield_before_the_callers_guard() {
    let source = MODEL.replace(
        "action next(self) -> State { self }",
        r#"
    action step(self, n: Int) -> State ensures result.x == n {
        any { Self { x: n }, Self { x: n + 1 } }
    }
    action next(self) -> State {
        let tmp = self.step(self.x);
        require tmp.x == self.x;
        tmp
    }
"#,
    );
    violation(&source, "State::step", true);
    let init = MODEL.replace("init() -> State", "init() -> State ensures result.x != 0");
    violation(&init, "State::init", true);
}

#[test]
fn boolean_contracts_cannot_be_projected_away_by_the_epr_fast_path() {
    let source = r#"
fn flip(b: Bool) -> Bool ensures result == b { !b }
struct State { done: Bool }
impl State {
    action init() -> State { State { done: false } }
    action next(self) -> State { self }
    fn ok(self) -> Bool { true }
}
model m { init = State::init; next = State::next; invariants = [State::ok]; }
"#;
    failed(source, "ensures flip");
}

#[test]
fn enabled_reports_the_inner_contract_and_its_source_location() {
    let source = MODEL.replace(
        "fn ok(self) -> Bool { self.x >= 0 }",
        r#"
    action probe(self) -> State requires self.x > 0 { self }
    fn ok(self) -> Bool { enabled(self.probe()) }
"#,
    );
    violation(&source, "State::probe", false);
}

#[test]
fn constants_report_their_nested_contract() {
    let source = format!(
        "fn abs(n: Int) -> Int requires n >= 0 {{ n }}\nconst BAD: Int = abs(-1);\n{MODEL}"
    );
    violation(&source, "abs", false);
}

#[test]
fn proof_reports_the_failing_argument_even_without_a_call_site() {
    let source =
        format!("fn dbl(n: Int) -> Int requires n == 7 ensures result != 14 {{ n + n }}\n{MODEL}");
    let outcome = proof(&source);
    let ProveOutcome::Failed { failures } = outcome else { panic!("{outcome:?}") };
    assert!(
        failures.iter().any(|f| f.target == "ensures dbl" && f.label.contains("n = 7")),
        "{failures:?}"
    );
}

#[test]
fn vacuity_checks_types_and_model_assumptions_together() {
    let source = format!(
        r#"
const N: Int;
fn limit() -> Bool {{ N <= 0 }}
fn inc(n: Nat) -> Int requires n < N ensures false {{ n + 1 }}
{MODEL}"#
    )
    .replace("model m {", "model m { assumptions = [limit];");
    let program = spock_types::load_abstract("contract.spock", &source, None).unwrap();
    let options = ProveOptions { no_cache: true, workers: 1, ..Default::default() };
    let outcome = prove(&program, &options).outcome;
    let ProveOutcome::Failed { failures } = outcome else { panic!("{outcome:?}") };
    assert!(
        failures.iter().any(|f| f.kind == ObligationKind::Vacuity && f.target == "inc"),
        "{failures:?}"
    );
}

#[test]
fn earlier_requirements_guard_later_partial_expressions() {
    let source = format!(
        "fn f(n: Int) -> Int requires n != 0 requires 2 / n > 0 ensures result > 0 {{ 2 / n }}\n{MODEL}"
    );
    assert_eq!(proof(&source), ProveOutcome::Proved);
    let bad = source.replace("requires n != 0 ", "");
    let outcome = proof(&bad);
    assert!(matches!(outcome, ProveOutcome::Failed { .. }), "{outcome:?}");
}

#[test]
fn a_failing_call_in_a_constraint_keeps_the_trace_to_the_first_bad_state() {
    let source = format!("fn allowed(n: Int) -> Bool requires n < 2 {{ n < 2 }}\n{MODEL}")
        .replace("next(self) -> State { self }", "next(self) -> State { Self { x: self.x + 1 } }")
        .replace("fn ok(", "fn keep(self) -> Bool { allowed(self.x) }\n    fn ok(")
        .replace("deadlock = false;", "deadlock = false; constraints = [State::keep];");
    let outcome = bounded(&source);
    let SymbolicOutcome::ContractViolated { name, post: false, trace, .. } = outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(name, "allowed");
    assert_eq!(trace.len(), 3);
    assert_eq!(trace[2].fields, [spock_ir::Value::Int(2)]);
    failed(&source, "requires allowed");
}

#[test]
fn enabled_stops_after_the_first_satisfying_yield() {
    let source = MODEL.replace(
        "fn ok(self) -> Bool { self.x >= 0 }",
        r#"
    action probe(self) -> State ensures result.x == 0 {
        any { Self { x: 0 }, Self { x: 1 } }
    }
    fn ok(self) -> Bool { enabled(self.probe()) }
"#,
    );
    assert_eq!(bounded(&source), SymbolicOutcome::Ok);
    assert_eq!(proof(&source), ProveOutcome::Proved);
}

#[test]
fn bound_refinements_are_checked_but_abstract_constants_are_assumptions() {
    let source = format!("type Pos = Int where self > 0;\nconst SIZE: Pos = 0;\n{MODEL}");
    let outcome = bounded(&source);
    assert!(
        matches!(outcome, SymbolicOutcome::ContractViolated { ref name, post: true, .. } if name == "where const SIZE"),
        "{outcome:?}"
    );
    let outcome = proof(&source);
    assert!(
        matches!(outcome, ProveOutcome::Failed { ref failures } if failures.len() == 1 && failures[0].target == "ensures where const SIZE"),
        "{outcome:?}"
    );
    let valid = source.replace("Pos = 0", "Pos = 1");
    let options = ProveOptions { no_cache: true, workers: 1, ..Default::default() };
    let proven = prove(&load(&valid), &options);
    assert_eq!(proven.outcome, ProveOutcome::Proved);
    // The synthetic zero-argument initializer is already evaluated by
    // constant validation, so it must not add a second proof task.
    assert_eq!(proven.obligations, prove(&load(MODEL), &options).obligations);

    let source = source.replace("Pos = 0", "Pos").replace("self.x >= 0", "SIZE > 0");
    let program = spock_types::load_abstract("contract.spock", &source, None).unwrap();
    assert_eq!(prove(&program, &options).outcome, ProveOutcome::Proved);
    let symbolic = SymbolicOptions { depth: 2, ..Default::default() };
    assert_eq!(
        check_symbolic_with_cache(&program, &symbolic, true, None).outcome,
        SymbolicOutcome::Ok
    );
    let source = source.replace("self > 0", "self > 0 && self < 0");
    let program = spock_types::load_abstract("contract.spock", &source, None).unwrap();
    assert!(matches!(
        check_symbolic_with_cache(&program, &symbolic, true, None).outcome,
        SymbolicOutcome::AssumptionViolated { .. }
    ));
    let outcome = prove(&program, &options).outcome;
    assert!(
        matches!(outcome, ProveOutcome::Failed { ref failures } if failures.iter().any(|f| f.kind == ObligationKind::Vacuity)),
        "{outcome:?}"
    );
}

#[test]
fn refined_signatures_constrain_universal_inputs_and_check_all_results() {
    let source =
        format!("type Pos = Int where self > 0;\nfn dec(x: Pos) -> Pos {{ x - 1 }}\n{MODEL}");
    let outcome = proof(&source);
    let ProveOutcome::Failed { failures } = outcome else { panic!("{outcome:?}") };
    assert!(
        failures.iter().any(|f| f.target == "ensures dec" && f.label.contains("x = 1")),
        "{failures:?}"
    );
    let safe = source.replace("-> Pos {", "-> Pos requires x > 1 {");
    assert_eq!(proof(&safe), ProveOutcome::Proved);
    let identity = source.replace("x - 1", "x");
    assert_eq!(proof(&identity), ProveOutcome::Proved);
    let bad_call = identity.replace("x: 0", "x: dec(0)");
    assert!(
        matches!(bounded(&bad_call), SymbolicOutcome::ContractViolated { name, post: false, .. } if name == "dec")
    );
    let empty = safe.replace("requires x > 1", "requires x <= 0");
    let outcome = proof(&empty);
    assert!(
        matches!(outcome, ProveOutcome::Failed { ref failures } if failures.iter().any(|f| f.target == "dec" && f.kind == ObligationKind::Vacuity)),
        "{outcome:?}"
    );
}
