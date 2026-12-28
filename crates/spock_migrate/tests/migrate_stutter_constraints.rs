//! Repeated-variable action constraints must remain relational conjuncts.

use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn check_model(tla: &str, cfg: &str) -> spock_engine::Report {
    let result = migrate_str(tla, Some(cfg), &MigrateOptions::default()).expect("migration");
    assert!(result.typecheck_errors.is_empty(), "{:?}\n{}", result.typecheck_errors, result.code);
    let program = spock_types::load("stutter-constraints.spock", &result.code, None)
        .unwrap_or_else(|errors| panic!("{errors:?}\n{}", result.code));
    check(&program, &Options { workers: 1, ..Options::exact() })
}

#[test]
fn stuttering_actions_cannot_update_the_same_variable_in_conflict() {
    let tla = r#"
---- MODULE Clock ----
VARIABLES hr, now
Init == hr = 1 /\ now = 0
Tick == now = 0 /\ hr = 1 /\ now' = 1 /\ UNCHANGED hr
Hour == hr = 1 /\ now = 0 /\ hr' = 2
Next == [Tick]_now /\ [Hour]_hr
Separate == ~(hr = 2 /\ now = 1)
Frozen == hr = 1 /\ now = 0
====
"#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Separate\n";
    let safe = check_model(tla, cfg);
    assert_eq!(safe.outcome, Outcome::Ok, "{safe:?}");
    assert_eq!((safe.distinct, safe.generated), (3, 6), "{safe:?}");
    assert!(safe.unchecked.is_empty());
    let negative = check_model(tla, &cfg.replace("Separate", "Frozen"));
    assert!(matches!(negative.outcome, Outcome::InvariantViolated { .. }), "{negative:?}");
}

#[test]
fn stuttering_constrains_both_assignments_and_choices_in_either_order() {
    for constraint in ["x' = 1", "x' \\in {1, 2}"] {
        for next in
            [format!("UNCHANGED x /\\ {constraint}"), format!("{constraint} /\\ UNCHANGED x")]
        {
            let tla =
                format!("---- MODULE Same ----\nVARIABLE x\nInit == x = 0\nNext == {next}\n====\n");
            let cfg = "INIT Init\nNEXT Next\nCHECK_DEADLOCK FALSE\n";
            let disabled = check_model(&tla, cfg);
            assert_eq!(disabled.outcome, Outcome::Ok, "{disabled:?}");
            assert_eq!((disabled.distinct, disabled.generated), (1, 1), "{disabled:?}");
            let enabled = check_model(&tla.replace("Init == x = 0", "Init == x = 1"), cfg);
            assert_eq!(enabled.outcome, Outcome::Ok, "{enabled:?}");
            assert_eq!((enabled.distinct, enabled.generated), (1, 2), "{enabled:?}");
        }
    }
}
