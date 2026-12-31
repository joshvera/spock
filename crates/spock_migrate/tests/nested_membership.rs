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

#[test]
fn record_membership_checks_each_sum_variant_structurally() {
    // VSR's PrepareOK and GetState have identical fields but different op_num domains.
    let src = r"---- MODULE RecordFamily ----
EXTENDS Naturals
VARIABLES accepts, requests
Pos == [view: 0..2, op_num: 1..1, src: 1..3]
All == [view: 0..2, op_num: 0..1, src: 1..3]
Init == /\ accepts = {} /\ requests = {}
Next == /\ accepts' = accepts \cup {[view |-> 0, op_num |-> 1, src |-> 2]}
        /\ requests' = requests \cup {[view |-> 0, op_num |-> 0, src |-> 3]}
TypeOK == /\ accepts \in SUBSET Pos /\ requests \in SUBSET All
====";
    verify(src, "TypeOK", true);
    verify(&src.replace("op_num |-> 1", "op_num |-> 0"), "TypeOK", false);
}

#[test]
fn record_membership_rejects_different_field_sets() {
    let src = r"---- MODULE RecordKeys ----
EXTENDS Naturals
VARIABLE msg
Init == msg = [src |-> 1, view |-> 0]
Next == UNCHANGED msg
Extra == msg \in [src: 1..2]
Missing == msg \in [src: 1..2, view: 0..1, dst: 1..2]
Wrong == msg \in [src: 1..2, dst: 1..2]
====";
    for invariant in ["Extra", "Missing", "Wrong"] {
        verify(src, invariant, false);
    }
}

#[test]
fn a_disjoint_record_arm_keeps_the_following_union_alternative() {
    let src = r"---- MODULE Shapes ----
EXTENDS Naturals
VARIABLE m
Init == m = [a |-> 1]
Next == m' = [b |-> 2, c |-> 3]
Safe == m \in [a: {1}] \cup [b: {2}, c: {3}]
====";
    verify(src, "Safe", true);
    verify(&src.replace("c |-> 3", "c |-> 4"), "Safe", false);
}
