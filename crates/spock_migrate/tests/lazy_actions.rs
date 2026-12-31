use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn translate(assumption: &str, predicate: &str, optimize: bool) -> spock_migrate::MigrateResult {
    let source = format!(
        r"---- MODULE Demand ----
EXTENDS Integers
VARIABLE x
Accept(v) == TRUE
Reject(v) == FALSE
ASSUME {assumption}
Init == x = 0
Next == UNCHANGED x
Good == ENABLED ({predicate})
===="
    );
    migrate_str(
        &source,
        Some("INIT Init NEXT Next INVARIANT Good"),
        &MigrateOptions { optimize, ..Default::default() },
    )
    .unwrap()
}

fn check_model(assumption: &str, predicate: &str, optimize: bool) -> Outcome {
    let out = translate(assumption, predicate, optimize);
    assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
    assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
    let p = spock_types::load("demand.spock", &out.code, None).unwrap();
    check(&p, &Options::exact()).outcome
}

#[test]
fn an_unused_state_argument_is_scoped_but_undefined_names_still_fail() {
    for opt in [true, false] {
        assert_eq!(check_model("Accept(x)", "TRUE", opt), Outcome::Ok);
        assert!(matches!(
            check_model("Reject(x)", "TRUE", opt),
            Outcome::AssumptionViolated { .. }
        ));
        let bad = translate("Accept(missing)", "TRUE", opt);
        assert!(!bad.typecheck_errors.is_empty() || !bad.diagnostics.is_empty(), "{}", bad.code);
    }
}

#[test]
fn negated_step_tests_on_constant_views_preserve_action_errors() {
    for opt in [true, false] {
        assert_eq!(check_model("TRUE", "~(<<TRUE>>_FALSE)", opt), Outcome::Ok);
        assert!(matches!(
            check_model("TRUE", "~([FALSE]_TRUE)", opt),
            Outcome::InvariantViolated { .. }
        ));
        assert!(matches!(
            check_model("TRUE", r"~(<<(1 \div x = 1)>>_FALSE)", opt),
            Outcome::Error { .. }
        ));
    }
}
