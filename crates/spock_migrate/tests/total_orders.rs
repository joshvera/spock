use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn strict_total_order_demands_irreflexivity_comparability_and_transitivity() {
    let src = r"---- MODULE Orders ----
EXTENDS Naturals, Relation
VARIABLE n
Init == n = 3
Next == UNCHANGED n
Before(a,b) == a < b
Cycle(a,b) == b = 1 + a % 3
Good == IsStrictlyTotallyOrderedUnder(<, 1..n)
         /\ IsStrictlyTotallyOrderedUnder(Before, 1..n)
         /\ IsStrictlyTotallyOrderedUnder(LAMBDA a,b: a > b, 1..n)
Reflexive == IsStrictlyTotallyOrderedUnder(LAMBDA a,b: a <= b, 1..n)
Partial == IsStrictlyTotallyOrderedUnder(LAMBDA a,b: a+1 < b, 1..n)
Cyclic == IsStrictlyTotallyOrderedUnder(Cycle, 1..n)
====";
    for optimize in [true, false] {
        for invariant in ["Good", "Reflexive", "Partial", "Cyclic"] {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {invariant}");
            let m =
                migrate_str(src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            let p = spock_types::load("orders.spock", &m.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            match r.outcome {
                Outcome::Ok if invariant == "Good" => assert!(r.unchecked.is_empty()),
                Outcome::InvariantViolated { trace, .. } if invariant != "Good" => {
                    assert_eq!(trace.len(), 1)
                }
                o => panic!("{invariant}: {o:?}\n{}", m.code),
            }
        }
    }
}
