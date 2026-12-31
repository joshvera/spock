use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn local_add_and_half_constructors_override_dyadic_inference() {
    let src = r"---- MODULE Terms ----
EXTENDS Integers
VARIABLE expr
Half(n) == [value |-> n]
Add(l, r) == [left |-> l, right |-> r]
Init == expr = Add(Half(1), Half(2))
Next == UNCHANGED expr
Good == expr.left.value + expr.right.value = 3
Bad == expr.right.value = 1
====";
    for optimize in [true, false] {
        for property in ["Good", "Bad"] {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {property}\nCHECK_DEADLOCK FALSE\n");
            let out =
                migrate_str(src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let program = spock_types::load("terms.spock", &out.code, None).unwrap();
            let report = check(&program, &Options::exact());
            match (property, report.outcome) {
                ("Good", Outcome::Ok) => assert_eq!(report.distinct, 1),
                ("Bad", Outcome::InvariantViolated { .. }) => (),
                other => panic!("{other:?}\n{}", out.code),
            }
        }
    }
}
