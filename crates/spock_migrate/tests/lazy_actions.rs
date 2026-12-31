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

#[test]
fn action_let_demands_a_partial_map_read_only_in_the_selected_branch() {
    let source = r"---- MODULE Read ----
EXTENDS Naturals
CONSTANT Guard
VARIABLES m, key
Init == /\ m = [i \in 1..1 |-> 2] /\ key = 0
Next == LET val == m[key]
            advanced == val + 1
        IN /\ key' = IF Guard /\ key = 0 THEN 1 ELSE advanced
           /\ UNCHANGED m
Bound == key < 3
====";
    for optimize in [true, false] {
        for guard in ["TRUE", "FALSE"] {
            let cfg = format!("CONSTANT Guard = {guard}\nINIT Init\nNEXT Next\nINVARIANT Bound\n");
            let out =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let p = spock_types::load("read.spock", &out.code, None).unwrap();
            match (guard, check(&p, &Options { workers: 1, ..Options::exact() }).outcome) {
                ("TRUE", Outcome::InvariantViolated { trace, .. }) => assert_eq!(trace.len(), 3),
                ("FALSE", Outcome::Error { .. }) => {}
                (_, other) => panic!("{other:?}\n{}", out.code),
            }
        }
    }
}

#[test]
fn a_previously_demanded_state_lookup_stays_shared_through_action_lets() {
    let source = r#"---- MODULE Shared ----
EXTENDS Naturals
VARIABLES m, key
Init == m = [i \in 1..1 |-> [n |-> 1]] /\ key = 1
Next == /\ m[key].n # 0
        /\ LET res == m[key]
               a == res.n + res.n
               b == a + a
               c == b + b
           IN /\ key' = c + c
              /\ UNCHANGED m
Bound == key < 16
===="#;
    for optimize in [false, true] {
        let cfg = "INIT Init\nNEXT Next\nINVARIANT Bound";
        let opts = MigrateOptions { optimize, ..Default::default() };
        let out = migrate_str(source, Some(cfg), &opts).unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}", out.typecheck_errors);
        assert_eq!(out.code.matches("self.m[self.key]").count(), 2, "{}", out.code);
        let p = spock_types::load("shared.spock", &out.code, None).unwrap();
        assert!(matches!(check(&p, &Options::exact()).outcome,
            Outcome::InvariantViolated {trace,..} if trace.len()==2));

        let guarded = source
            .replace("key = 1", "key = 0")
            .replace("m[key].n # 0", "(IF key = 1 THEN m[key].n # 0 ELSE TRUE)")
            .replace("key' = c + c", "key' = IF key = 0 THEN 1 ELSE c + c");
        let out = migrate_str(&guarded, Some(cfg), &opts).unwrap();
        let p = spock_types::load("guarded.spock", &out.code, None).unwrap();
        assert!(matches!(check(&p, &Options::exact()).outcome,
            Outcome::InvariantViolated {trace,..} if trace.len()==3));
    }
}
