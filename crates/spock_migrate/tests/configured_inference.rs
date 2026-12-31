use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn unused_operators_do_not_change_the_configured_state_type() {
    let source = r#"---- MODULE Configured ----
VARIABLE x
Dead == x = 0
Allowed == TRUE
ASSUME Allowed
Init == x = {"a"}
Next == x' = x \cup {"b"}
Spec == Init /\ [][Next]_x
Keep == "a" \in x
Reject == x = {"a"}
Property == []Keep
TooStrong == []Reject
===="#;
    let invalid = source.replace("Allowed == TRUE", "Allowed == FALSE");
    let cfg = "SPECIFICATION Spec\nPROPERTY Property\n";
    let m = migrate_str(&invalid, Some(cfg), &MigrateOptions::default()).unwrap();
    assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
    let p = spock_types::load("configured.spock", &m.code, None).unwrap();
    let report = check(&p, &Options::exact());
    assert!(matches!(report.outcome, Outcome::AssumptionViolated { .. }), "{report:?}");
    for optimize in [true, false] {
        for root in
            ["INVARIANT Reject", "PROPERTY TooStrong", "CONSTRAINT Reject", "INVARIANT Keep"]
        {
            let cfg =
                format!("SPECIFICATION Spec\nPROPERTY Property\n{root}\nCHECK_DEADLOCK FALSE\n");
            let m =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.diagnostics.is_empty(), "{:?}\n{}", m.diagnostics, m.code);
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            let p = spock_types::load("configured.spock", &m.code, None).unwrap();
            let report = check(&p, &Options::exact());
            assert!(report.unchecked.is_empty());
            match (root, &report.outcome) {
                ("INVARIANT Reject", Outcome::InvariantViolated { trace, .. }) => {
                    assert_eq!(trace.len(), 2)
                }
                ("PROPERTY TooStrong", Outcome::InvariantViolated { name, trace }) => {
                    assert!(name.ends_with("too_strong"));
                    assert_eq!(trace.len(), 2);
                }
                ("CONSTRAINT Reject", Outcome::Ok) => assert_eq!(report.distinct, 1),
                ("INVARIANT Keep", Outcome::Ok) => assert_eq!(report.distinct, 2),
                _ => panic!("{root}\n{report:?}\n{}", m.code),
            }
        }
    }
}
