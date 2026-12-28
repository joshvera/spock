use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn union_membership_keeps_the_callers_value_outside_the_inner_binder() {
    // Reduced from WALReplica. The slot index inside Covered must not
    // capture the prefix length in the left operand of membership.
    let tla = r#"
---- MODULE Prefix ----
EXTENDS Integers
VARIABLE count
Covered(limit) == UNION {n..n : n \in 1..limit}
Fixed == UNION {n..n : n \in 1..2}
CanGrow(n) == n + 1 \in Covered(2)
Finished(n) == n + 1 \notin Fixed
Init == count = 0
Next == count' = IF CanGrow(count) THEN count + 1 ELSE count
Exact == Finished(count) = (count = 2)
Short == count < 2
====
"#;
    for optimize in [false, true] {
        let run = |invariant: &str| {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {invariant}\n");
            let opts = MigrateOptions { optimize, ..Default::default() };
            let m = migrate_str(tla, Some(&cfg), &opts).unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            let p = spock_types::load("prefix.spock", &m.code, None).unwrap();
            let report =
                check(&p, &Options { workers: 1, max_distinct: Some(10), ..Options::exact() });
            assert!(report.unchecked.is_empty());
            report
        };
        let exact = run("Exact");
        assert_eq!(exact.outcome, Outcome::Ok);
        assert_eq!(exact.distinct, 3);
        assert!(matches!(
            run("Short").outcome,
            Outcome::InvariantViolated { trace, .. } if trace.len() == 3
        ));
    }
}
