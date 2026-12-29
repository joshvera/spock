use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn check_invariants(source: &str) {
    for optimize in [true, false] {
        for invariant in ["Good", "Bad"] {
            let cfg = format!("INIT Init NEXT Next INVARIANT {invariant}");
            let opts = MigrateOptions { optimize, ..Default::default() };
            let m = migrate_str(source, Some(&cfg), &opts).unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}\n{}", m.diagnostics, m.code);
            let p = spock_types::load("bags.spock", &m.code, None).unwrap();
            let report = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(report.unchecked.is_empty());
            if invariant == "Good" {
                assert_eq!(report.outcome, Outcome::Ok, "{}", m.code);
                assert_eq!(report.distinct, 2);
            } else {
                assert!(
                    matches!(report.outcome, Outcome::InvariantViolated { trace, .. } if trace.len() == 2)
                );
            }
        }
    }
}

#[test]
fn bag_algebra_preserves_multiplicities_and_omits_removed_keys() {
    check_invariants(
        r"---- MODULE BagArithmetic ----
EXTENDS Bags, Naturals
VARIABLE b
A == SetToBag({1, 2})
B == SetToBag({2, 3})
Init == b = A
Next == b' = A (+) B
Good == /\ IsABag(b)
        /\ ~IsABag([i \in {1} |-> 0])
        /\ A \sqsubseteq b
        /\ ~(A \sqsubseteq B)
        /\ ~((A \oplus B) \sqsubseteq A)
        /\ (A (+) B) (-) B = A
        /\ A \ominus (B (+) B) = SetToBag({1})
        /\ CopiesIn(2, A (+) B) = 2
        /\ (A (-) A) = (B (-) B)
        /\ EmptyBag (+) A = A
        /\ IsABag(EmptyBag)
        /\ BagToSet(EmptyBag) = {}
        /\ EmptyBag \sqsubseteq A
        /\ ~(A \sqsubseteq EmptyBag)
Bad == CopiesIn(2, b) = 1
====",
    );
}

#[test]
fn aggregate_bags_count_equal_multiplicities_and_colliding_images() {
    check_invariants(
        r"---- MODULE Aggregates ----
EXTENDS Bags, Naturals
VARIABLE b
A == SetToBag({1, 2})
B == SetToBag({2, 3})
MapOne(v) == 1
Init == b = A
Next == b' = A (+) B
Good == /\ BagCardinality(A) = 2
        /\ BagCardinality(EmptyBag) = 0
        /\ BagUnion({A, B}) = A (+) B
        /\ BagUnion({A, A}) = A
        /\ BagCardinality(BagUnion({A, B})) = 4
        /\ CopiesIn(1, BagOfAll(MapOne, b)) = BagCardinality(b)
Bad == BagCardinality(b) = 2
====",
    );
}
