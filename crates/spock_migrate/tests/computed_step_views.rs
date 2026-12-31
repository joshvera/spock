use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn step_views_compare_the_results_of_the_predicate_on_both_states() {
    let source = r"---- MODULE Views ----
EXTENDS Integers
VARIABLE x
Init == x = 1
Next == x < 3 /\ x' = x + 1
Good == [][x' = x]_(x > 100)
AlsoGood == [][(x > 100)' = FALSE /\ UNCHANGED (x > 100)]_x
Bad == [][x' = x]_(x > 1)
AlsoBad == [][(x > 1)' = FALSE /\ UNCHANGED (x > 1)]_x
====";
    for optimize in [true, false] {
        for inv in ["Good", "Bad", "AlsoGood", "AlsoBad"] {
            let cfg = format!("INIT Init\nNEXT Next\nPROPERTY {inv}\nCHECK_DEADLOCK FALSE");
            let out =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
            let p = spock_types::load("view.spock", &out.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            match r.outcome {
                Outcome::Ok if inv.ends_with("Good") => assert_eq!(r.distinct, 3),
                Outcome::PropertyViolated { trace, .. } if inv.ends_with("Bad") => {
                    assert_eq!(trace.len(), 2)
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    }
}
