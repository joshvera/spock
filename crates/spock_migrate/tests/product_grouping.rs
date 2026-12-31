use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn products_flatten_chains_but_preserve_grouped_factors() {
    let module = r"---- MODULE Grouping ----
EXTENDS Integers, FiniteSets
VARIABLE x
Init == \E <<a, b, c>> \in {1} \X ({2, 3} \X {4}) \X {5} :
          x = a + b[1] + b[2] + c
Next == UNCHANGED x
Good == /\ x \in 12..13
        /\ \A <<a, b>> \in ({1} \X {2}) \X {3} : a[1] + a[2] = b
        /\ \A <<a, b, c>> \in {1} \X {2} \X {3} : a + b = c
        /\ IsFiniteSet({1} \X (Nat \X {}))
Bad == x = 12
====";
    for optimize in [true, false] {
        for (property, valid) in [("Good", true), ("Bad", false)] {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {property}\nCHECK_DEADLOCK FALSE\n");
            let out =
                migrate_str(module, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let program = spock_types::load("groups.spock", &out.code, None).unwrap();
            let report = check(&program, &Options::exact());
            if valid {
                assert_eq!(report.outcome, Outcome::Ok, "{}", out.code);
                assert_eq!(report.distinct, 2);
            } else {
                assert!(matches!(report.outcome, Outcome::InvariantViolated { .. }));
            }
        }
    }
}
