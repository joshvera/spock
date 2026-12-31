use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn check_invariant(predicate: &str, expect: fn(&Outcome) -> bool) {
    let spec = format!(
        r"---- MODULE EmptyValues ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == {predicate}
===="
    );
    for optimize in [true, false] {
        let out = migrate_str(
            &spec,
            Some("INIT Init NEXT Next INVARIANT Inv"),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        let p = spock_types::load("empty.spock", &out.code, None).unwrap();
        let r = check(&p, &Options::exact());
        assert!(expect(&r.outcome), "{:?}\n{}", r.outcome, out.code);
    }
}

#[test]
fn empty_domains_keep_their_extensional_values() {
    check_invariant(
        r"LET A == {} B == A F[i \in B] == 1 \div x
                      IN /\ F = <<>>
                         /\ <<>> = [i \in {} |-> i]
                         /\ {<<>>} = [B -> {0}]
                         /\ SUBSET A = {B}
                         /\ B = {}",
        |o| matches!(o, Outcome::Ok),
    );
    check_invariant(r"[{} -> {}] # {<<>>}", |o| matches!(o, Outcome::InvariantViolated { .. }));
}

#[test]
fn partial_domain_expressions_are_still_demanded() {
    check_invariant(r"[i \in {1 \div x} |-> 0] = <<>>", |o| matches!(o, Outcome::Error { .. }));
}
