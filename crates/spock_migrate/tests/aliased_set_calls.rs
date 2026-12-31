use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn cardinality_helper_accepts_records_and_named_ranges() {
    let source = r"---- MODULE Votes ----
EXTENDS Integers, FiniteSets
Node == 1..3
Vote == [voter: Node]
VARIABLE votes
Majority(S) == 2 * Cardinality(S) > 3
Init == votes = {[voter |-> 1], [voter |-> 2]}
Next == UNCHANGED votes
Good == Majority(votes) /\ Majority({n \in Node : n <= 2})
Bad == Majority(votes) /\ Majority({n \in Node : n <= 1})
====";
    for optimize in [true, false] {
        for invariant in ["Good", "Bad"] {
            let out = migrate_str(
                source,
                Some(&format!("INIT Init NEXT Next INVARIANT {invariant}")),
                &MigrateOptions { optimize, ..Default::default() },
            )
            .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
            let p = spock_types::load("votes.spock", &out.code, None).unwrap();
            let verdict = check(&p, &Options::exact()).outcome;
            if invariant == "Good" {
                assert_eq!(verdict, Outcome::Ok);
            } else {
                assert!(matches!(verdict, Outcome::InvariantViolated { .. }), "{verdict:?}");
            }
        }
    }
}
