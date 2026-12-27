//! FuzzTLA ttla-008 and ttla-016. Preserve the truth value while warning about vacuity.

use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn an_empty_domain_must_decide_the_whole_property_to_warn() {
    let tla = r#"
---- MODULE Vacuous ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == x' = 1 - x
Spec == Init /\ [][Next]_x
Prop == PRED
====
"#;
    for optimize in [true, false] {
        let options = MigrateOptions { optimize, ..Default::default() };
        let run = |pred: &str, vacuous| {
            let m = migrate_str(
                &tla.replace("PRED", pred),
                Some("SPECIFICATION Spec\nPROPERTY Prop\n"),
                &options,
            )
            .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{pred}: {:?}", m.typecheck_errors);
            if vacuous {
                assert_eq!(m.diagnostics.len(), 1, "{pred}: {:?}", m.diagnostics);
                let warning = &m.diagnostics[0];
                assert!(
                    warning.message.contains("Prop") && warning.message.contains("vacuously true")
                );
                assert!(warning.span.is_some());
            } else {
                assert!(m.diagnostics.is_empty(), "{pred}: {:?}", m.diagnostics);
            }
            let program = spock_types::load("vacuous.spock", &m.code, None).unwrap();
            check(&program, &Options::exact()).outcome
        };
        for pred in [
            r"\A q \in {} : x > 5",
            // FuzzTLA everystate-019-v7. TLC reports a tautology.
            r"(\E q \in {} : x = q) => <>FALSE",
            r"\A q \in {1} \ {1} : x > 5",
            r"\A q \in {} : []FALSE",
            r"lbl :: (\A q \in {} : <>(x > 5))",
            r"\A q \in [Nat -> {}] : <>FALSE",
        ] {
            assert_eq!(run(pred, true), Outcome::Ok, "{pred}");
        }
        for pred in [
            r"\A q \in {1} : <>(x = 2)",
            r"\E q \in {} : []TRUE",
            r"(\A q \in {} : x = q) => <>FALSE",
            r"(\E q \in {0} : x = q) => <>FALSE",
            r"(\A q \in {} : []FALSE) /\ <>(x = 2)",
        ] {
            assert!(matches!(run(pred, false), Outcome::TemporalViolated { .. }), "{pred}");
        }
    }
}
