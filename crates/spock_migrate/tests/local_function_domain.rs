use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn a_set_bound_in_a_comprehension_supplies_the_function_key_type() {
    let src = r#"---- MODULE PartialMaps ----
EXTENDS Naturals, FiniteSets
CONSTANT Keys
VARIABLE f
Partial == UNION {[S -> BOOLEAN] : S \in SUBSET Keys}
Init == f = 0
Next == UNCHANGED f
Good == Cardinality(Partial) = 9
Bad == Cardinality(Partial) = 8
===="#;
    for optimize in [true, false] {
        for property in ["Good", "Bad"] {
            let cfg = format!(
                "CONSTANT Keys = {{\"disk\", \"net\"}}\nINIT Init\nNEXT Next\nINVARIANT {property}\nCHECK_DEADLOCK FALSE\n"
            );
            let out =
                migrate_str(src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
            let program = spock_types::load("partial.spock", &out.code, None).unwrap();
            let report = check(&program, &Options::exact());
            match (property, report.outcome) {
                ("Good", Outcome::Ok) => assert_eq!(report.distinct, 1),
                ("Bad", Outcome::InvariantViolated { .. }) => (),
                other => panic!("{other:?}\n{}", out.code),
            }
        }
    }
}
