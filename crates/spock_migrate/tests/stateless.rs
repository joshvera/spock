use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn assumptions_run_even_when_there_is_no_behavior_to_explore() {
    for optimize in [true, false] {
        for holds in [true, false] {
            let condition = if holds { "TRUE" } else { "FALSE" };
            let output = migrate_str(
                &format!("---- MODULE NoBehavior ----\nASSUME {condition}\n===="),
                Some(""),
                &MigrateOptions { optimize, ..Default::default() },
            )
            .unwrap();
            assert!(output.typecheck_errors.is_empty(), "{}", output.code);
            let program = spock_types::load("case.spock", &output.code, None).unwrap();
            let result = check(&program, &Options::exact());
            assert_eq!((result.distinct, result.generated, result.depth), (0, 0, 0));
            if holds {
                assert_eq!(result.outcome, Outcome::Ok);
            } else {
                assert!(
                    matches!(result.outcome, Outcome::AssumptionViolated { .. }),
                    "{:?}",
                    result.outcome
                );
            }
        }
    }
}

#[test]
fn configured_checks_cannot_vanish_in_a_variable_free_model() {
    for (body, cfg) in [
        ("Init == TRUE\nNext == TRUE\nInv == FALSE", "INIT Init\nNEXT Next\nINVARIANT Inv"),
        ("Inv == FALSE", "INVARIANT Inv"),
        ("Spec == FALSE", "SPECIFICATION Spec"),
    ] {
        let text = format!("---- MODULE Static ----\n{body}\n====");
        let error = migrate_str(&text, Some(cfg), &MigrateOptions::default()).unwrap_err();
        assert!(error.contains("variable-free"), "{cfg}: {error}");
    }
    let temporal = "---- MODULE Static ----\nSpec == <>FALSE\n====";
    let error = migrate_str(temporal, None, &MigrateOptions::default()).unwrap_err();
    assert!(error.contains("variable-free"), "{error}");
}
