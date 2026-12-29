use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn sharing_model_values_keeps_each_domain_exact() {
    // Equal and overlapping voter populations are ordinary sets of the same
    // model values. The storage type can span a larger domain than TypeOK.
    let tla = r"---- MODULE Membership ----
EXTENDS FiniteSets
CONSTANTS Voters, Leaders, Replicas, Other, Atom
VARIABLE voter
Init == voter \in Voters
Next == voter' \in Replicas
Exact == /\ Voters = Leaders
         /\ Cardinality(Voters) = 2
         /\ Cardinality(Replicas) = 2
         /\ Cardinality(Voters \cap Replicas) = 1
         /\ Cardinality(Other) = 2
         /\ Cardinality(Atom) = 1
TypeOK == voter \in Voters
====";
    for optimize in [true, false] {
        let run = |invariant| {
            let cfg = format!(
                "CONSTANTS Voters = {{s1, s2}} Leaders = {{s2, s1}} Replicas = {{s2, s3}}\n\
                 Other = {{s3, s4}} Atom = {{unrelated}}\n\
                 INIT Init\nNEXT Next\nINVARIANT {invariant}\n"
            );
            let m =
                migrate_str(tla, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            let p = spock_types::load("sets.spock", &m.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            r
        };
        let exact = run("Exact");
        assert_eq!(exact.outcome, Outcome::Ok);
        assert_eq!(exact.distinct, 3);
        assert!(
            matches!(run("TypeOK").outcome, Outcome::InvariantViolated { trace, .. } if trace.len() == 2)
        );
    }
}
