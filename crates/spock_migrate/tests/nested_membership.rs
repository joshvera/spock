use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn verify(tla: &str, invariant: &str, valid: bool) {
    for optimize in [false, true] {
        let opts = MigrateOptions { optimize, keep_typeok: true, ..Default::default() };
        let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {invariant}\nCHECK_DEADLOCK FALSE\n");
        let output = migrate_str(tla, Some(&cfg), &opts).unwrap();
        assert!(
            output.typecheck_errors.is_empty(),
            "{:?}\n{}",
            output.typecheck_errors,
            output.code
        );
        let program = spock_types::load("nested.spock", &output.code, None).unwrap();
        let report = check(&program, &Options::exact());
        assert!(report.unchecked.is_empty());
        if valid {
            assert_eq!(report.outcome, Outcome::Ok, "{}", output.code);
        } else {
            assert!(
                matches!(report.outcome, Outcome::InvariantViolated { .. }),
                "{report:?}\n{}",
                output.code
            );
        }
    }
}

#[test]
fn nested_function_membership_uses_each_key_once() {
    // VSR checks a map by view and then replica, with different domains.
    let src = r"---- MODULE DifferentKeys ----
EXTENDS Integers
VARIABLE table
Init == table = [i \in 0..1 |-> [j \in 2..3 |-> i+j]]
Next == UNCHANGED table
Good == table \in [0..1 -> [2..3 -> 2..4]]
Bad == table \in [0..1 -> [2..3 -> 2..3]]
====";
    verify(src, "Good", true);
    verify(src, "Bad", false);
}

#[test]
fn off_diagonal_violation_is_reachable() {
    let src = r"---- MODULE SameKeys ----
EXTENDS Integers
VARIABLE table
Init == table = [i \in 1..2 |-> [j \in 1..2 |-> IF i = j THEN 0 ELSE 1]]
Next == UNCHANGED table
Bad == table \in [1..2 -> [1..2 -> {0}]]
====";
    verify(src, "Bad", false);
}
