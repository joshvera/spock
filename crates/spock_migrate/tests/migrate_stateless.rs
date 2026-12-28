//! Constant modules check assumptions without inventing a transition system.
use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn constant_modules_check_assumptions_before_exploring_zero_states() {
    for (assumption, violated) in [("", false), ("ASSUME 2 = 2", false), ("ASSUME 2 = 3", true)] {
        let text = format!("---- MODULE Static ----\nEXTENDS Naturals\n{assumption}\n====");
        let migrated = migrate_str(&text, None, &MigrateOptions::default()).unwrap();
        assert!(migrated.typecheck_errors.is_empty(), "{}", migrated.code);
        let model = spock_types::load("static.spock", &migrated.code, None).unwrap();
        let result = check(&model, &Options { workers: 1, ..Options::exact() });
        if violated {
            assert!(matches!(result.outcome, Outcome::AssumptionViolated { .. }));
        } else {
            assert_eq!(result.outcome, Outcome::Ok);
        }
        assert_eq!((result.distinct, result.generated, result.depth), (0, 0, 0));
        assert!(result.unchecked.is_empty());
    }
}

#[test]
fn a_missing_configured_spec_cannot_become_an_assumption_only_check() {
    let text = "---- MODULE Static ----\nEXTENDS Naturals\nASSUME TRUE\n====";
    for cfg in ["SPECIFICATION Missing", "INVARIANT Missing", "PROPERTY Missing"] {
        let error = migrate_str(text, Some(cfg), &MigrateOptions::default()).unwrap_err();
        assert!(error.contains("Missing"), "{cfg} was ignored: {error}");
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

#[test]
fn missing_configured_override_cannot_erase_an_invariant() {
    let text =
        "---- MODULE Override ----\nVARIABLE x\nInit == x = 0\nNext == x' = 1\nInv == x = 0\n====";
    for cfg in [
        "INIT Init\nNEXT Next\nINVARIANT Missing",
        "INIT Init\nNEXT Next\nINVARIANT Inv\nCONSTANT Inv <- Missing",
    ] {
        let error = migrate_str(text, Some(cfg), &MigrateOptions::default()).unwrap_err();
        assert!(error.contains("Missing"), "{cfg}: {error}");
    }
}
