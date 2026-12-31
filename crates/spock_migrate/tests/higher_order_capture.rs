use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn a_higher_order_helper_does_not_capture_the_callers_free_variables() {
    let src = r#"---- MODULE Capture ----
EXTENDS Integers
Twice(Apply(_), x) == LET y == Apply(x) IN Apply(y)
Every(P(_)) == \A x \in {0, 1} : P(x)
VARIABLES x, y
Init == x = 1 /\ y = 3
Next == UNCHANGED <<x, y>>
Inv == /\ Twice(LAMBDA z : y - z, x) = x
       /\ ~Every(LAMBDA z : z = x)
===="#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Inv\n";
    for optimize in [true, false] {
        let out = migrate_str(src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
        let program = spock_types::load("capture.spock", &out.code, None).unwrap();
        let report = check(&program, &Options::exact());
        assert!(matches!(report.outcome, Outcome::Ok), "{report:?}\n{}", out.code);
        assert_eq!(report.distinct, 1);
    }
}
