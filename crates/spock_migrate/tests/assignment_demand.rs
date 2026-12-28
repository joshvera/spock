use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn evaluate(init: &str, next: &str, expected_error: bool) {
    for optimize in [false, true] {
        let src = format!(
            r#"
---- MODULE Action ----
EXTENDS Integers
VARIABLES x, y
vars == <<x, y>>
Init == {init}
Next == {next}
====
"#
        );
        let opts = MigrateOptions { optimize, ..Default::default() };
        let r =
            migrate_str(&src, Some("INIT Init\nNEXT Next\nCHECK_DEADLOCK FALSE"), &opts).unwrap();
        assert!(r.typecheck_errors.is_empty(), "{:?}\n{}", r.typecheck_errors, r.code);
        let p = spock_types::load("action.spock", &r.code, None).unwrap();
        let result = check(&p, &Options::exact());
        if expected_error {
            assert!(
                matches!(result.outcome, Outcome::Error { .. }),
                "{:?}\n{}",
                result.outcome,
                r.code
            );
        } else {
            assert_eq!(result.outcome, Outcome::Ok, "{}", r.code);
        }
        assert!(result.unchecked.is_empty());
    }
}

const INIT: &str = r"x = 0 /\ y = 0";

#[test]
fn case_needs_a_matching_arm_only_when_evaluated() {
    for next in [r"CASE x = 1 -> UNCHANGED vars", r"y' = y /\ CASE x = 1 -> x' = 1"] {
        evaluate(INIT, next, true);
    }
    for next in [
        r"CASE x = 0 -> UNCHANGED vars",
        r"CASE x = 1 -> x' = x /\ y' = y [] OTHER -> UNCHANGED vars",
        r"x = 1 /\ CASE y = 1 -> UNCHANGED vars",
    ] {
        evaluate(INIT, next, false);
    }
}

#[test]
fn only_generated_successors_must_assign_every_variable() {
    for next in [
        r"x' = 1",
        r"x = 0",
        r"x' = x \/ UNCHANGED vars",
        r"x' \in {0, 1}",
        r"IF x = 0 THEN x' = 1 ELSE UNCHANGED vars",
    ] {
        evaluate(INIT, next, true);
    }
    for next in [
        r"UNCHANGED vars",
        r"x' = 1 /\ UNCHANGED y",
        r"x = 1 /\ x' = 1",
        r"x' \in 1..0 /\ y = 0",
        r"IF x = 1 THEN x' = 1 ELSE UNCHANGED vars",
    ] {
        evaluate(INIT, next, false);
    }
}
