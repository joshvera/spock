use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn conditional_set_union_keeps_variable_length_sequences() {
    let module = r"---- MODULE Plans ----
EXTENDS Integers, Sequences, FiniteSets
VARIABLE work
Plans == { <<1>> } \cup (IF TRUE THEN {<<1,1>>} ELSE {})
Init == work \in Plans
Next == UNCHANGED work
Good == Len(work) \in 1..2 /\ work[1] = 1
Bad == Len(work) = 1
====";
    for optimize in [true, false] {
        for (property, valid) in [("Good", true), ("Bad", false)] {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {property}\nCHECK_DEADLOCK FALSE\n");
            let out =
                migrate_str(module, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let program = spock_types::load("plans.spock", &out.code, None).unwrap();
            let report = check(&program, &Options::exact());
            if valid {
                assert_eq!(report.outcome, Outcome::Ok, "{}", out.code);
                assert_eq!(report.distinct, 2);
            } else {
                assert!(matches!(report.outcome, Outcome::InvariantViolated { .. }));
            }
        }
    }
}
