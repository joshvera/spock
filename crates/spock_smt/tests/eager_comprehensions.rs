//! Projecting a tuple into a comprehension must preserve evaluation of
//! the binder domains, even for elements absent from the membership query.
use spock_smt::{
    ObligationKind, ProveOptions, ProveOutcome, SymbolicOptions, SymbolicOutcome,
    check_symbolic_with_cache, prove,
};

fn check(predicate: &str) -> (SymbolicOutcome, ProveOutcome) {
    let mut source = r#"
struct State { x: Int }
impl State {
    action init() -> State { State { x: 0 } }
    action next(self) -> State { self }
    fn ok(self) -> Bool { PREDICATE }
}
model m { init = State::init; next = State::next; deadlock = false; invariants = [State::ok]; }
"#
    .replace("PREDICATE", predicate);
    if predicate.contains("guarded") {
        source.push_str("fn guarded(n: Int) -> Int requires n == 0 { n }");
    }
    let p = spock_types::load("eager.spock", &source, None).unwrap();
    let opts = SymbolicOptions { depth: 1, ..Default::default() };
    let bounded = check_symbolic_with_cache(&p, &opts, true, None).outcome;
    let opts = ProveOptions { no_cache: true, workers: 1, ..Default::default() };
    (bounded, prove(&p, &opts).outcome)
}

#[test]
fn later_domains_evaluate_for_every_admitted_prefix() {
    for predicate in [
        "!((1,0) in { (a,b) for a in {0}, b in {guarded(self.x+1)} })",
        "(0,0) in { (a,b) for a in {0,1}, b in {guarded(a)} }",
    ] {
        let (bounded, proof) = check(predicate);
        assert!(
            matches!(bounded, SymbolicOutcome::ContractViolated { ref name, post: false, .. } if name == "guarded"),
            "{bounded:?}"
        );
        assert!(
            matches!(proof, ProveOutcome::Failed { ref failures } if failures.iter().any(|f| f.kind == ObligationKind::WellDefined && f.target == "requires guarded")),
            "{proof:?}"
        );
    }
}

#[test]
fn partial_operations_are_not_skipped_when_the_query_misses() {
    let (bounded, proof) = check("!((1,0) in { (a,b) for a in {0}, b in {1/self.x} })");
    assert!(
        matches!(bounded, SymbolicOutcome::Error { ref message, .. } if message.contains("division by zero")),
        "{bounded:?}"
    );
    assert!(
        matches!(proof, ProveOutcome::Failed { ref failures } if failures.iter().any(|f| f.kind == ObligationKind::WellDefined)),
        "{proof:?}"
    );
}

#[test]
fn an_empty_prefix_does_not_evaluate_the_later_domain() {
    let (bounded, proof) =
        check("!((1,0) in { (a,b) for a in {0} - {0}, b in {guarded(self.x+1)} })");
    assert_eq!(bounded, SymbolicOutcome::Ok);
    assert_eq!(proof, ProveOutcome::Proved);
}
