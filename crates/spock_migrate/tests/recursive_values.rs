use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn recursive_let_function_can_be_returned_with_captured_parameters() {
    let source = r"---- MODULE Table ----
EXTENDS Naturals
VARIABLE v
Table(base) == LET cost[n \in 1..4] == IF n = 1 THEN base ELSE cost[n - 1] + 2 IN cost
Init == v = 1
Next == v' = 3
Good == Table(v)[4] = v + 6 /\ DOMAIN Table(v) = 1..4
Bad == Table(v)[4] = 7
====";
    for optimize in [true, false] {
        for inv in ["Good", "Bad"] {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {inv}");
            let out =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
            let p = spock_types::load("table.spock", &out.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            match r.outcome {
                Outcome::Ok if inv == "Good" => assert_eq!(r.distinct, 2),
                Outcome::InvariantViolated { trace, .. } if inv == "Bad" => {
                    assert_eq!(trace.len(), 2)
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    }
}

#[test]
fn indexing_a_recursive_function_does_not_enumerate_the_domain() {
    let source = r"---- MODULE Point ----
EXTENDS Naturals
VARIABLE v
Init == v = 3
Next == UNCHANGED v
Good == LET f[n \in Nat] == IF n = 0 THEN 0 ELSE 1 + f[n - 1] IN f[v] = 3
====";
    let out =
        migrate_str(source, Some("INIT Init NEXT Next INVARIANT Good"), &MigrateOptions::default())
            .unwrap();
    assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
    assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
    let p = spock_types::load("point.spock", &out.code, None).unwrap();
    assert_eq!(check(&p, &Options::exact()).outcome, Outcome::Ok);
}
