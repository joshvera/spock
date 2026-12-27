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
