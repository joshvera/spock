use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn unchanged_constrains_explicit_assignments_and_choices() {
    for (update, enabled) in
        [("x' = 1", false), ("x' = 0", true), (r"x' \in {1, 2}", false), (r"x' \in {0, 1}", true)]
    {
        for optimize in [true, false] {
            let src = format!(
                r#"
---- MODULE Fixed ----
EXTENDS Integers
VARIABLES x, y
Init == x = 0 /\ y = 1
Next == {update} /\ UNCHANGED <<x, y>>
====
"#
            );
            let opts = MigrateOptions { optimize, ..Default::default() };
            let result = migrate_str(&src, Some("INIT Init\nNEXT Next\n"), &opts).unwrap();
            assert!(
                result.typecheck_errors.is_empty(),
                "{:?}\n{}",
                result.typecheck_errors,
                result.code
            );
            let program = spock_types::load("fixed.spock", &result.code, None).unwrap();
            let report = check(&program, &Options::exact());
            assert_eq!(report.distinct, 1, "{}", result.code);
            assert_eq!(
                report.outcome == Outcome::Ok,
                enabled,
                "{:?}\n{}",
                report.outcome,
                result.code
            );
            if !enabled {
                assert!(matches!(report.outcome, Outcome::Deadlock { .. }));
            }
        }
    }
}
