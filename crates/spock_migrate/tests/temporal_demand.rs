//! Differential regressions for partial state predicates inside temporal formulas.
use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn outcome(pred: &str, optimize: bool) -> Outcome {
    let tla = r#"
---- MODULE Demand ----
EXTENDS Integers, Sequences
VARIABLE x
Init == x = 0
Next == x < 2 /\ x' = x + 1
Spec == Init /\ [][Next]_x
P == Head(<<>>) = x
Q == x >= 0
Disabled == FALSE
Prop == PRED
====
"#;
    let m = migrate_str(
        &tla.replace("PRED", pred).replace(
            "Prop ==",
            if pred.contains("Empty") { "Empty == {}\nProp ==" } else { "Prop ==" },
        ),
        Some("SPECIFICATION Spec\nPROPERTY Prop\nCHECK_DEADLOCK FALSE\n"),
        &MigrateOptions { optimize, ..Default::default() },
    )
    .unwrap();
    assert!(m.typecheck_errors.is_empty(), "{pred}: {:?}\n{}", m.typecheck_errors, m.code);
    assert!(m.diagnostics.is_empty(), "{pred}: {:?}", m.diagnostics);
    let program = spock_types::load("demand.spock", &m.code, None).unwrap();
    check(&program, &Options::exact()).outcome
}

#[test]
fn constant_guards_short_circuit_only_the_unneeded_operand() {
    // FuzzTLA everystate-019, tla-rs-006 and manyan-016.
    for opt in [true, false] {
        for pred in [
            r"(\E q \in Empty : x = q) ~> P",
            r"(\E q \in {1} \ {1} : x = q) ~> P",
            r"(\E q \in {1} : FALSE) ~> P",
            "(IF 1 = 2 THEN x = 1 ELSE FALSE) ~> P",
            r"<>(TRUE \/ []P)",
            "FALSE => []P",
            r"<>(\/ TRUE
           \/ []P)",
        ] {
            assert_eq!(outcome(pred, opt), Outcome::Ok, "{pred}");
        }
        assert!(matches!(outcome(r"<>(FALSE /\ []P)", opt), Outcome::TemporalViolated { .. }));
        assert!(matches!(
            outcome(
                r"<>(/\ FALSE
           /\ []P)",
                opt
            ),
            Outcome::TemporalViolated { .. }
        ));
        for pred in [
            r"<>([]P /\ FALSE)",
            r"(\E q \in {1} \ {2} : x = q) ~> P",
            r"(\E q \in {1 \div x} : FALSE) ~> P",
            r"(\E q \in {1 \div x} \ {1 \div x} : x = q) ~> P",
            "(IF x = 1 THEN TRUE ELSE FALSE) ~> P",
        ] {
            assert!(matches!(outcome(pred, opt), Outcome::Error { .. }), "{pred}");
        }
    }
}

#[test]
fn a_boxed_trigger_guards_only_states_on_the_response_suffix() {
    // FuzzTLA irontla-040 and manyan-017. In the third case, x = 2
    // eventually holds forever. P would fail on the earlier states.
    for opt in [true, false] {
        for pred in [
            "[](x > 5) ~> P",
            "[](x > 5) => <>P",
            r"[](x = 2) ~> [](x = 2 \/ P)",
            "TRUE ~> ([](x > 5) ~> P)",
            "[](x > 5) ~> (IF P THEN []P ELSE <>P)",
            r"\A q \in {1, 2} : [](x = q) ~> [](x = q \/ P)",
        ] {
            assert_eq!(outcome(pred, opt), Outcome::Ok, "{pred}");
        }
        for pred in [
            r"[](x = 0) ~> [](x = 2 \/ P)",
            "[](x = 1) => <>P",
            "[](x = 2) ~> P",
            r"(x = 0) ~> (x = 1 /\ P)",
            "(x > 5) ~> P",
            "<>(x > 5) ~> P",
        ] {
            assert!(matches!(outcome(pred, opt), Outcome::Error { .. }), "{pred}");
        }
        assert!(matches!(outcome("[](x = 2) ~> (x = 0)", opt), Outcome::TemporalViolated { .. }));
    }
}

#[test]
fn a_deferred_trigger_can_wait_for_a_suffix_without_a_response() {
    // FuzzTLA tlx-028 and irontla-040. Check that the response is still
    // evaluated in its original scope, including under a temporal binder.
    for opt in [true, false] {
        for pred in [
            "<>P ~> Q",
            "[]<>P ~> Q",
            "((x = 1) ~> P) ~> Q",
            "[](P => <>FALSE) ~> Q",
            "(P ~> FALSE) ~> Q",
            r"(\A q \in {1, 2} : <>P ~> Q) ~> Q",
            r"\A q \in {0, 1} : <>P ~> (x >= q - 1)",
        ] {
            assert_eq!(outcome(pred, opt), Outcome::Ok, "{pred}");
        }
        for pred in [
            "P ~> Q",
            "[]P ~> Q",
            "<>P ~> (x < 2)",
            "([]Q /\\ P) ~> Q",
            "(P ~> FALSE) ~> (x < 2)",
            r"\A q \in {1, 2} : <>P ~> (x < q)",
        ] {
            assert!(matches!(outcome(pred, opt), Outcome::Error { .. }), "{pred}");
        }
        for pred in ["<>(x = 2) ~> (x < 2)", "(<>(x = 1) ~> (x = 2)) ~> (x < 2)"] {
            assert!(matches!(outcome(pred, opt), Outcome::TemporalViolated { .. }), "{pred}");
        }
    }
}

#[test]
fn strong_fairness_checks_its_independent_step_projection() {
    // FuzzTLA tla-rs-008-v7. Weak fairness can short-circuit on
    // disabled actions. Strong fairness also checks the taken edges.
    for opt in [true, false] {
        for view in ["Head(<<>>)", "<<10, 20>>[x + 3]"] {
            for action in [
                "FALSE",
                "Disabled",
                "x > 8",
                r"x > 8 /\ x' = x",
                r"x > 8 /\ UNCHANGED x",
                r"FALSE /\ UNCHANGED x",
            ] {
                let property = format!("_({view})({action})");
                assert_eq!(outcome(&format!("WF{property}"), opt), Outcome::Ok, "{property}");
                assert!(
                    matches!(outcome(&format!("SF{property}"), opt), Outcome::Error { .. }),
                    "{property}"
                );
            }
        }
        let projected = r"_(1 \div x)(x = 2 /\ x' = 2)";
        assert_eq!(outcome(&format!("WF{projected}"), opt), Outcome::Ok);
        assert!(matches!(outcome(&format!("SF{projected}"), opt), Outcome::Error { .. }));
        // Named `A == FALSE` must also work rather than being treated as a `State` action.
        for (kind, expect_err) in [("WF", false), ("SF", true)] {
            let tla = format!(
                "---- MODULE Demand ----\nEXTENDS Integers, Sequences\nVARIABLE x\n\
                 Init == x = 0\nNext == x < 2 /\\ x' = x + 1\nA == FALSE\n\
                 Spec == Init /\\ [][Next]_x\nProp == {kind}_(Head(<<>>))(A)\n====\n"
            );
            let m = migrate_str(
                &tla,
                Some("SPECIFICATION Spec\nPROPERTY Prop\nCHECK_DEADLOCK FALSE\n"),
                &MigrateOptions { optimize: opt, ..Default::default() },
            )
            .unwrap();
            assert!(
                m.typecheck_errors.is_empty(),
                "{kind} A==FALSE (opt={opt}): {:?}\n{}",
                m.typecheck_errors,
                m.code
            );
            let program = spock_types::load("demand.spock", &m.code, None).unwrap();
            let out = check(&program, &Options::exact()).outcome;
            if expect_err {
                assert!(matches!(out, Outcome::Error { .. }), "{kind} A==FALSE: {out:?}");
            } else {
                assert_eq!(out, Outcome::Ok, "{kind} A==FALSE");
            }
        }
        assert_eq!(outcome("SF_(x)(FALSE)", opt), Outcome::Ok);
    }
}

#[test]
fn constant_liveness_arms_and_state_dependent_arms_have_different_demand() {
    for opt in [true, false] {
        for pred in [
            "<>(IF x > 5 THEN Head(<<>>) = 1 ELSE x = 0)",
            r"<>(IF x >= 0 THEN x = 0 ELSE 1 \div 0 = 1)",
            "<>(IF x = 1 THEN P ELSE x = 2)",
        ] {
            assert!(matches!(outcome(pred, opt), Outcome::Error { .. }), "{pred}");
        }
        for pred in [
            "<>(IF x > 5 THEN Head(<<>>) = x ELSE x = 0)",
            "<>(IF FALSE THEN Head(<<>>) = 1 ELSE x = 0)",
            "IF 1 = 2 THEN []P ELSE <>Q",
            r"<>(IF FALSE /\ x = 0 THEN Head(<<>>) = 1 ELSE x = 0)",
            r"\A q \in {0} : <>(IF q = 1 THEN Head(<<>>) = 1 ELSE x = 0)",
            "<>(IF x > 5 THEN 1 = 2 ELSE x = 0)",
        ] {
            assert_eq!(outcome(pred, opt), Outcome::Ok, "{pred}");
        }
    }
}

#[test]
fn local_values_inside_a_temporal_formula_are_substituted_lexically() {
    for opt in [true, false] {
        assert_eq!(outcome(r"~(LET n == 3 IN <>(x = n))", opt), Outcome::Ok);
        assert!(matches!(
            outcome(r"~(LET n == 1 m == n + 1 IN <>(x = m))", opt),
            Outcome::TemporalViolated { .. }
        ));
    }
}

#[test]
fn false_action_fairness_never_rules_out_a_behavior() {
    for kind in ["WF", "SF"] {
        let src = format!(
            r"---- MODULE FalseAction ----
EXTENDS Integers
VARIABLE x
Init == x = 1
Next == x' = 1
Spec == Init /\ [][Next]_x /\ {kind}_(x + 2)(FALSE)
Bad == <>(x = 2)
===="
        );
        let out =
            migrate_str(&src, Some("SPECIFICATION Spec PROPERTY Bad"), &MigrateOptions::default())
                .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
        let p = spock_types::load("fair.spock", &out.code, None).unwrap();
        assert!(matches!(check(&p, &Options::exact()).outcome, Outcome::TemporalViolated { .. }));
    }
}
