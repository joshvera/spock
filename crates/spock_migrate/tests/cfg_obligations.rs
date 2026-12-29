//! A successful migration must account for the obligations named by the TLC model.
use spock_migrate::{MigrateOptions, cfg::parse_cfg, migrate_str};

const MODEL: &str = r#"
---- MODULE Obligations ----
VARIABLE x
Init == x = FALSE
Next == x' = ~x
Spec == Init /\ [][Next]_x
Safe == x \/ ~x
HasArg(y) == y
Post == FALSE
====
"#;

#[test]
fn unresolved_configuration_operators_do_not_fall_back_to_a_weaker_model() {
    for clause in [
        "SPECIFICATION Missing",
        "INIT Missing\nNEXT Next",
        "INIT Init\nNEXT Missing",
        "SPECIFICATION Spec\nINVARIANTS Safe Missing",
        "SPECIFICATION Spec\nPROPERTY Missing",
        "SPECIFICATION Spec\nCONSTRAINT Missing",
        "SPECIFICATION Spec\nACTION_CONSTRAINT Missing",
        "SPECIFICATION Spec\nVIEW Missing",
        "SPECIFICATION Spec\nSYMMETRY Missing",
    ] {
        let err = migrate_str(MODEL, Some(clause), &MigrateOptions::default()).unwrap_err();
        assert!(err.contains("Missing"), "{clause}: {err}");
    }
    let cfg = "SPECIFICATION Spec\nINVARIANT HasArg";
    let err = migrate_str(MODEL, Some(cfg), &MigrateOptions::default()).unwrap_err();
    assert!(err.contains("HasArg"), "{err}");
}

#[test]
fn postcondition_cannot_vanish_behind_a_passing_invariant() {
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Safe\nPOSTCONDITION Post\nCHECK_DEADLOCK FALSE";
    assert_eq!(parse_cfg(cfg).unwrap().postcondition.as_deref(), Some("Post"));
    let err = migrate_str(MODEL, Some(cfg), &MigrateOptions::default()).unwrap_err();
    assert!(err.contains("POSTCONDITION") && err.contains("Post"), "{err}");
}

#[test]
fn invalid_config_cannot_swallow_a_later_obligation() {
    for cfg in [
        "INIT Init NEXT Next (* unfinished INVARIANT Broken",
        "INIT Init NEXT Next CONSTANT C = \"unfinished PROPERTY Broken",
        "INIT Init NEXT Next CONSTANT C = {A, B INVARIANT Broken",
        "INIT Init NEXT Next INVARIANT Safe _POSSIBLE Low Never",
        "INIT Init NEXT Next INVARIANT Safe CHECK_DEADLOCK",
        "INIT Init NEXT Next VIEW PROPERTY",
        "INIT Init NEXT Next VIEW A VIEW B",
        "INIT Init INIT Init NEXT Next",
        "INIT Init NEXT Next SPECIFICATION Spec",
        "INIT Init NEXT Next CHECK_DEADLOCK TRUE CHECK_DEADLOCK FALSE",
        "INIT Init NEXT Next INVARIANT PROPERTY Good",
    ] {
        assert!(parse_cfg(cfg).is_err(), "accepted malformed input {cfg}");
    }
}

#[test]
fn comments_preserve_token_boundaries_and_do_not_start_inside_strings() {
    let cfg = parse_cfg(
        r#"CONSTANT Label = "(*literal*)"
        INIT(*outer (*nested*)*)Init NEXT Next
        INVARIANT Safe(*gap*)Other \* PROPERTY Ignored
        PROPERTY Live"#,
    )
    .unwrap();
    assert_eq!(cfg.init.as_deref(), Some("Init"));
    assert_eq!(cfg.invariants, ["Safe", "Other"]);
    assert_eq!(cfg.properties, ["Live"]);
    let spock_migrate::cfg::AssignKind::Value(spock_migrate::cfg::CfgVal::Str(s)) =
        &cfg.constants[0].kind
    else {
        panic!("expected a string")
    };
    assert_eq!(s, "(*literal*)");
}

#[test]
fn an_invalid_scope_cannot_become_a_global_assignment() {
    for assignment in ["F <- [] G", "F <- [N G", "F = [] 2", "F = [N 2"] {
        let cfg = format!("CONSTANT {assignment} INIT Init NEXT Next");
        assert!(parse_cfg(&cfg).is_err(), "{assignment}");
    }
}

#[test]
fn false_constant_hooks_are_configuration_errors_even_when_aliased() {
    let src =
        MODEL.replace("Post == FALSE", "Post == FALSE\nAlias == Post\nOk == TRUE\nBad == x /\\ ~x");
    for kind in ["INVARIANT", "PROPERTY", "CONSTRAINT", "ACTION_CONSTRAINT"] {
        for hook in ["Post", "Alias"] {
            let cfg = format!("INIT Init NEXT Next {kind} {hook}");
            let err = migrate_str(&src, Some(&cfg), &Default::default()).unwrap_err();
            assert!(err.contains(kind) && err.contains(hook) && err.contains("FALSE"), "{err}");
        }
        // True constants and state predicates that happen to be false are
        // legal. Their meaning belongs to the configured check.
        for hook in ["Ok", "Bad"] {
            let cfg = format!("INIT Init NEXT Next {kind} {hook}");
            migrate_str(&src, Some(&cfg), &Default::default()).unwrap();
        }
    }
}

#[test]
fn named_theorem_requires_the_configured_specification_as_its_premise() {
    let source = MODEL.replace(
        "Post == FALSE",
        r"Other == Spec
THEOREM Plain == [](x = FALSE)
THEOREM Foreign == Other => [](x = FALSE)
THEOREM T == Spec => [](x = FALSE)",
    );
    for config in [
        "SPECIFICATION Spec INVARIANT T",
        "SPECIFICATION Spec PROPERTY Plain",
        "SPECIFICATION Spec PROPERTY Foreign",
        "INIT Init NEXT Next PROPERTY T",
    ] {
        let err = migrate_str(&source, Some(config), &Default::default()).unwrap_err();
        assert!(err.contains("theorem"), "{config}: {err}");
    }
    for optimize in [false, true] {
        for (next, holds) in [("~x", false), ("x", true)] {
            let m = migrate_str(
                &source.replace("~x", next),
                Some("SPECIFICATION Spec PROPERTY T"),
                &MigrateOptions { optimize, ..Default::default() },
            )
            .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            let p = spock_types::load("theorem.spock", &m.code, None).unwrap();
            let report = spock_engine::check(&p, &spock_engine::Options::exact());
            if holds {
                assert!(matches!(report.outcome, spock_engine::Outcome::Ok), "{report:?}");
            } else {
                assert!(
                    matches!(report.outcome, spock_engine::Outcome::InvariantViolated { ref name, ref trace } if name == "State::t" && trace.len() == 2),
                    "{report:?}"
                );
            }
        }
    }
}
