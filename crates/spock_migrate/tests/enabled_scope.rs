use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn an_inline_enabled_action_is_a_state_predicate_even_at_a_deadlock() {
    for (root, formula) in [
        ("INVARIANT", r"ENABLED (x' = x /\ x' = 1)"),
        ("PROPERTY", r"[]<>(ENABLED (x' = 1 /\ x' = x))"),
    ] {
        let src = format!(
            "---- MODULE Scope ----\nVARIABLE x\nInit == x = 0\nNext == x = 1 /\\ x' = x\nP == {formula}\n====\n"
        );
        let cfg = format!("INIT Init\nNEXT Next\nCHECK_DEADLOCK FALSE\n{root} P\n");
        for optimize in [true, false] {
            let m =
                migrate_str(&src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            let p = spock_types::load("scope.spock", &m.code, None).unwrap();
            let r = check(&p, &Options::exact());
            assert!(r.unchecked.is_empty());
            assert!(
                matches!(
                    (root, &r.outcome),
                    ("INVARIANT", Outcome::InvariantViolated { .. })
                        | ("PROPERTY", Outcome::TemporalViolated { .. })
                ),
                "{:?}\n{}",
                r.outcome,
                m.code
            );
        }
    }
}
