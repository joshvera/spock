use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

const MODEL: &str = r#"
---- MODULE Constrained ----
EXTENDS Naturals
VARIABLE x
Init == x = 0
Add(i) == x' = (x + i) % 4
Next == Add(1) \/ Add(2)
One == x' # 2
AtStart == x = 0
ForbidTwo == ~Add(2)
NotACondition == x + 1
BadTemporal == [](x < 4)
====
"#;

#[test]
fn action_constraints_see_the_source_and_destination_and_retain_generated_edges() {
    for (constraints, distinct, generated) in
        [("One AtStart", 2, 5), ("ForbidTwo", 4, 9), ("One", 3, 7)]
    {
        let cfg = format!("INIT Init\nNEXT Next\nACTION_CONSTRAINT {constraints}\n");
        for optimize in [false, true] {
            let result =
                migrate_str(MODEL, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(
                result.typecheck_errors.is_empty(),
                "{:?}\n{}",
                result.typecheck_errors,
                result.code
            );
            assert!(result.code.contains("step_constraints ="), "{}", result.code);
            assert!(!result.code.contains("deadlock = false"), "{}", result.code);
            let model = spock_types::load_all("constraint.spock", &result.code, None).unwrap();
            let report = check(&model, &Options::exact());
            assert!(matches!(report.outcome, Outcome::Ok), "{:?}\n{}", report.outcome, result.code);
            assert_eq!(
                (report.distinct, report.generated),
                (distinct, generated),
                "{}",
                result.code
            );
        }
    }
}

#[test]
fn reject_temporal_and_non_boolean_step_constraints() {
    for invalid in ["NotACondition", "BadTemporal"] {
        let cfg = format!("INIT Init\nNEXT Next\nACTION_CONSTRAINT {invalid}");
        let result = migrate_str(MODEL, Some(&cfg), &Default::default()).unwrap();
        assert!(!result.typecheck_errors.is_empty(), "{invalid}\n{}", result.code);
    }
}
