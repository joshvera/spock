//! With deadlock checking disabled, a disabled step passes but an undefined CASE must fail.
use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn check_case(next: &str, expected: Option<(u64, u64)>) {
    let (vars, init) =
        if next.contains("y'") { ("x, y", r"x = 0 /\ y = 0") } else { ("x", "x = 0") };
    let src = format!(
        "---- MODULE M ----\nEXTENDS Integers\nVARIABLES {vars}\nInit == {init}\nNext == {next}\n====\n"
    );
    let cfg = "INIT Init\nNEXT Next\nCHECK_DEADLOCK FALSE\n";
    for optimize in [true, false] {
        let result =
            migrate_str(&src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
        let p = spock_types::load("case.spock", &result.code, None)
            .unwrap_or_else(|e| panic!("{e:?}\n{}", result.code));
        let report = check(
            &p,
            &Options { workers: 1, max_memory_bytes: Some(200000000), ..Options::exact() },
        );
        assert!(report.unchecked.is_empty());
        let outcome = report.outcome;
        let ok = match expected {
            None => {
                matches!(&outcome, Outcome::Error { message, .. } if message.contains("choose found no element"))
            }
            Some(counts) => {
                matches!(outcome, Outcome::Ok) && (report.distinct, report.generated) == counts
            }
        };
        assert!(ok, "{next} optimize={optimize}: {outcome:?}\n{}", result.code);
    }
}

#[test]
fn reached_action_case_without_other_errors() {
    check_case("CASE x = 0 -> x' = 1", None);
}

#[test]
fn conjoined_action_case_without_other_errors() {
    check_case(r"y' = y /\ (CASE x = 0 -> x' = 1)", None);
}

#[test]
fn later_guard_cannot_hide_an_undefined_case() {
    check_case(r"(CASE x = 0 -> x' = 1) /\ x = 0", None);
}

#[test]
fn earlier_guard_and_unselected_branch_are_lazy() {
    check_case(r"x = 0 /\ (CASE x = 0 -> x' = 1)", Some((2, 2)));
    check_case("IF x = 0 THEN x' = 1 ELSE (CASE x = 1 -> x' = 1)", Some((2, 3)));
}

#[test]
fn explicit_other_allows_the_stuttering_step() {
    check_case("CASE x = 0 -> x' = 1 [] OTHER -> x' = x", Some((2, 3)));
    check_case(r"y' = y /\ (CASE x = 0 -> x' = 1 [] OTHER -> x' = x)", Some((2, 3)));
}

#[test]
fn value_case_without_other_still_errors() {
    check_case("x' = (CASE x = 0 -> 1)", None);
}

#[test]
fn later_guards_stay_after_the_selected_action() {
    for next in [
        r"LET a == 0 IN (CASE x = a -> x' = 1) /\ x = 0",
        r"(LET a == 0 IN CASE x = a -> x' = 1) /\ x = 0",
        r"(CASE x = 0 -> x' = 1) /\ (\E d \in {0} : y' = d) /\ x = 0",
        r"(CASE x = 0 -> x' = 1) /\ (y' = 0 \/ y' = 1) /\ x = 0",
        r"(CASE x = 0 -> x' = 1) /\ (IF y = 0 THEN y' = 0 ELSE y' = 1) /\ x = 0",
        r"(IF x = 0 THEN x' = 1 ELSE CASE x = 0 -> x' = 2) /\ x = 0",
    ] {
        check_case(next, None);
    }
}

#[test]
fn earlier_primed_constraints_can_disable_the_step() {
    check_case(r"y' = 0 /\ y' = 1 /\ (CASE x = 1 -> x' = 1)", Some((1, 1)));
    check_case(r"y' \in ({0} \ {0}) /\ (CASE x = 1 -> x' = 1)", Some((1, 1)));
    check_case(r"UNCHANGED y /\ y' = 1 /\ (CASE x = 1 -> x' = 1)", Some((1, 1)));
    check_case(r"(CASE x = 1 -> x' = 1) /\ y' \in ({0} \ {0})", None);
    check_case(r"y' \in {1,2} /\ (CASE x = 0 -> x' = 1 [] OTHER -> x' = 1)", Some((3, 7)));
}

#[test]
fn inline_enabled_evaluates_the_selected_arm() {
    check_case(r"ENABLED (CASE x = 1 -> x' = 1) /\ x' = 0", None);
    check_case(
        r"~ENABLED (CASE x = 0 -> FALSE /\ x' = 1 [] OTHER -> FALSE) /\ x' = 0",
        Some((1, 2)),
    );
}

#[test]
fn fairness_on_a_partial_case_distinguishes_change_stutter_and_error() {
    // Act leaves y unconstrained, so WF_x needs the exact enabled predicate.
    enum Expected {
        Error,
        Violation,
        Ok,
    }
    for (action, step, expected) in [
        ("CASE x = 0 -> x' = 1", 1, Expected::Error),
        ("CASE x = 0 -> x' = 1 [] OTHER -> FALSE", 0, Expected::Violation),
        ("CASE x = 0 -> x' = 0 [] OTHER -> FALSE", 0, Expected::Ok),
    ] {
        let src = format!(
            r"---- MODULE M ----
EXTENDS Integers
VARIABLES x,y
Init == x = 0 /\ y = 0
Next == x' = {step} /\ y' = 0
Act == {action}
Prop == WF_x(Act)
====
"
        );
        let cfg = "INIT Init\nNEXT Next\nPROPERTY Prop\nCHECK_DEADLOCK FALSE\n";
        for optimize in [true, false] {
            let result =
                migrate_str(&src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            let p = spock_types::load("case.spock", &result.code, None).unwrap();
            let report = check(
                &p,
                &Options { workers: 1, max_memory_bytes: Some(200000000), ..Options::exact() },
            );
            if matches!(expected, Expected::Error) {
                assert!(
                    matches!(&report.outcome, Outcome::Error { message, .. } if message.contains("choose found no element"))
                );
            } else {
                assert!(report.unchecked.is_empty());
                assert_eq!((report.distinct, report.generated), (1, 2));
                if matches!(expected, Expected::Ok) {
                    assert!(matches!(report.outcome, Outcome::Ok));
                } else {
                    assert!(matches!(report.outcome, Outcome::TemporalViolated { .. }));
                }
            }
        }
    }
}

#[test]
fn fairness_enabled_preserves_partial_case_errors_through_wrappers() {
    // Regression for PR #156 D1/D2/V3: partial CASE inside IF, LET, or \E under WF/SF
    // must fault when no arm matches (TLC 2.19 eval-err rc=255), never collapse to true.
    for (label, defs, prop) in [
        (
            "D1_wf_if_sub_case",
            "Sub == CASE x = 0 -> x' = 1\nAct == (IF x >= 0 THEN Sub ELSE x' = x) /\\ x >= 0",
            "WF_x(Act)",
        ),
        (
            "D2_wf_let_sub_case",
            "Sub == CASE x = 0 -> x' = 1\nAct == (LET a == 0 IN Sub) /\\ x >= 0",
            "WF_x(Act)",
        ),
        (
            "V3_sf_exists_sub_case",
            "Sub(d) == CASE x = d -> x' = 1\nAct == (\\E d \\in {0} : Sub(d)) /\\ x >= 0",
            "SF_x(Act)",
        ),
    ] {
        let src = format!(
            "---- MODULE M ----\nEXTENDS Integers\nVARIABLE x\n{defs}\n\
             Init == x = 0\nNext == (x = 0 /\\ x' = 1) \\/ UNCHANGED x\n\
             Spec == Init /\\ [][Next]_x\nP == {prop}\n====\n"
        );
        let cfg = "SPECIFICATION Spec\nPROPERTY P\nCHECK_DEADLOCK FALSE\n";
        for optimize in [true, false] {
            let result =
                migrate_str(&src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(
                result.typecheck_errors.is_empty(),
                "{label} optimize={optimize}: {:?}\n{}",
                result.typecheck_errors,
                result.code
            );
            let p = spock_types::load("case_wrap.spock", &result.code, None).unwrap();
            let report = check(
                &p,
                &Options { workers: 1, max_memory_bytes: Some(200000000), ..Options::exact() },
            );
            assert!(
                matches!(report.outcome, Outcome::Error { .. }),
                "{label} optimize={optimize}: expected runtime Error matching TLC, got {:?}\n{}",
                report.outcome,
                result.code
            );
        }
    }
}
