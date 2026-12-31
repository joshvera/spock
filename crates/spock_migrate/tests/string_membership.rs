use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn named_string_sets_preserve_member_case_and_negated_membership() {
    let src = r#"---- MODULE Domain ----
CONSTANT C
VARIABLE x
Modes == {"fast", "slow"}
Init == x = 0
Next == UNCHANGED x
Member == C \in Modes
Outside == C \notin Modes
===="#;
    for optimize in [true, false] {
        for (value, member) in [("fast", true), ("Fast", false), ("other", false)] {
            for (inv, hold) in [("Member", member), ("Outside", !member)] {
                let cfg =
                    format!("CONSTANT C = \"{value}\"\nINIT Init\nNEXT Next\nINVARIANT {inv}");
                let m = migrate_str(
                    src,
                    Some(&cfg),
                    &MigrateOptions { optimize, ..Default::default() },
                )
                .unwrap();
                assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
                let p = spock_types::load("domain.spock", &m.code, None).unwrap();
                let r = check(&p, &Options { workers: 1, ..Options::exact() });
                match r.outcome {
                    Outcome::Ok if hold => assert!(r.unchecked.is_empty()),
                    Outcome::InvariantViolated { trace, .. } if !hold => assert_eq!(trace.len(), 1),
                    o => panic!("{inv} {value} {o:?}\n{}", m.code),
                }
            }
        }
    }
}
