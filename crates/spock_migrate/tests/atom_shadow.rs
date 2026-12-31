use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn a_configured_atom_cannot_shadow_a_state_field() {
    let source = r"---- MODULE Registry ----
CONSTANT Addresses
VARIABLES a, seen
Init == /\ a \in Addresses /\ seen = {}
Next == /\ seen' = seen \cup {a} /\ UNCHANGED a
Good == \A x \in seen : x = a
Bad == seen = {}
====";
    for optimize in [true, false] {
        for inv in ["Good", "Bad"] {
            let cfg =
                format!("CONSTANT Addresses = {{a, b}}\nINIT Init\nNEXT Next\nINVARIANT {inv}");
            let m =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            let p = spock_types::load("registry.spock", &m.code, None).unwrap();
            let result = check(&p, &Options::exact());
            if inv == "Good" {
                assert_eq!(result.outcome, Outcome::Ok);
                assert_eq!(result.distinct, 4);
            } else {
                assert!(matches!(result.outcome, Outcome::InvariantViolated { .. }));
            }
        }
    }
}
