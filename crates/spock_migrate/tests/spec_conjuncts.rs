use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn a_configured_spec_cannot_discard_a_conjunct() {
    for optimize in [true, false] {
        for (spec, reason) in [
            // TLC 2.19 rc 0, only x=1 survives. Dropping the guard falsifies Inv.
            (r"Init /\ Only /\ [][Next]_x", "initial"),
            (r"Init /\ (x = 1) /\ [][Next]_x", "initial"),
            (r"(x = 1) /\ Init /\ [][Next]_x", "initial"),
            (r"Base /\ Only", "initial"),
            (r"Init /\ (\A n \in {1}: x = n) /\ [][Next]_x", "initial"),
            // TLC 2.19 rc 151, only one next relation is allowed.
            (r"Base /\ [][Next]_x", "next"),
        ] {
            let src = format!(
                r"---- MODULE M ----
EXTENDS Integers
VARIABLE x
Init == x \in {{0,1}}
Only == x = 1
Next == UNCHANGED x
Base == Init /\ [][Next]_x
Spec == {spec}
Inv == x = 1
===="
            );
            let cfg = "SPECIFICATION Spec\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";
            let err =
                migrate_str(&src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap_err();
            assert!(err.contains(reason), "{err}");
        }
    }
}

#[test]
fn a_configured_fairness_guard_is_not_an_initial_predicate() {
    use spock_engine::{Options, Outcome, check};
    let src = r"---- MODULE M ----
CONSTANT Flag
VARIABLE x
Init == x = FALSE
Next == x' = TRUE
Fair == Flag => WF_x(Next)
Spec == Init /\ [][Next]_x /\ Fair
Live == <>x
====";
    // TLC 2.19 rc 0 when fair, rc 13 when the initial state can stutter forever.
    for optimize in [true, false] {
        for flag in ["TRUE", "FALSE"] {
            let cfg = format!(
                "CONSTANT Flag = {flag}\nSPECIFICATION Spec\nPROPERTY Live\nCHECK_DEADLOCK FALSE\n"
            );
            let out =
                migrate_str(src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}", out.typecheck_errors);
            let p = spock_types::load("m.spock", &out.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(
                matches!(
                    (flag, &r.outcome),
                    ("TRUE", Outcome::Ok) | ("FALSE", Outcome::TemporalViolated { .. })
                ),
                "{:?}",
                r.outcome
            );
        }
    }
}
