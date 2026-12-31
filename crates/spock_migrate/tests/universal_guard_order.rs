use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn run(spec: &str, error_depth: Option<usize>, counts: (u64, u64)) {
    for optimize in [false, true] {
        let source = format!(
            r"---- MODULE GuardOrder ----
EXTENDS Integers
VARIABLE n
{spec}
===="
        );
        let options = MigrateOptions { optimize, ..Default::default() };
        let m = migrate_str(&source, Some("INIT Init\nNEXT Next\nCHECK_DEADLOCK FALSE"), &options)
            .unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        let program = spock_types::load("order.spock", &m.code, None).unwrap();
        let result = check(&program, &Options::exact());
        match (&result.outcome, error_depth) {
            (Outcome::Error { message, trace, .. }, Some(depth)) => {
                assert!(message.contains("zero"), "{message}\n{}", m.code);
                assert_eq!(trace.len(), depth, "{}", m.code);
            }
            (Outcome::Ok, None) => {}
            _ => panic!("{:?}\n{}", result.outcome, m.code),
        }
        assert_eq!((result.distinct, result.generated), counts, "{}", m.code);
    }
}

#[test]
fn action_visits_first_then_reverse_tail_but_values_stay_forward() {
    let body = r"\A j \in 4..7 : IF j = 7 THEN 1 \div n = 0 ELSE j # 5";
    run(&format!("Init == n = 0\nNext == ({body}) /\\ n' = 1"), Some(1), (1, 1));
    run(&format!("Init == n = 0\nNext == (({body}) = TRUE) /\\ n' = 1"), None, (1, 1));
    // The first member is still checked before the last.
    run(
        r"Init == n = 0
Next == (\A j \in 4..7 : IF j = 7 THEN 1 \div n = 0 ELSE j # 4) /\ n' = 1",
        None,
        (1, 1),
    );
    // The second-to-last member also precedes the second.
    run(
        r"Init == n = 0
Next == (\A j \in 4..7 : IF j = 6 THEN 1 \div n = 0 ELSE j # 5) /\ n' = 1",
        Some(1),
        (1, 1),
    );
}

#[test]
fn a_quantified_witness_demands_an_error_in_a_later_action_arm() {
    run(
        r"Init == n = 0
Next == n < 3 /\ (TRUE \/ (\E k \in 1..2 : \A j \in 1..3 :
            IF j = 3 THEN 1 \div (2 - n) = 0 ELSE j # 2)) /\ n' = n + 1",
        Some(3),
        (4, 4),
    );
}

#[test]
fn initial_guards_count_overlapping_choices_before_error() {
    run(
        r"VARIABLE m
Init == n \in 0..3 /\ (\A j \in 1..3 :
            IF j = 3 THEN 1 \div (3 - n) >= 0 ELSE j # 2 \/ n % 2 = 0) /\ m = 0
Next == FALSE /\ n' = n /\ m' = m",
        Some(0),
        (2, 4),
    );
}

#[test]
fn one_recursive_helper_can_serve_both_contexts() {
    run(
        r"RECURSIVE R(_)
R(k) == IF k = 0 THEN TRUE ELSE
    (\A j \in 1..3 : IF j = 3 THEN 1 \div (2 - n) = 1 ELSE j # 2) /\ R(k - 1)
Init == n = 0
Next == n < 3 /\ (R(1) = FALSE) /\ (TRUE \/ R(1)) /\ n' = n + 1",
        Some(3),
        (4, 4),
    );
}

#[test]
fn fully_assigned_initial_state_uses_forward_order_and_one_success() {
    run(
        r"Init == n \in 0..3 /\ (\A j \in 1..3 :
            IF j = 3 THEN 1 \div (3 - n) >= 0 ELSE j # 2 \/ n % 2 = 0)
Next == FALSE /\ n' = n",
        None,
        (2, 2),
    );
}

#[test]
fn fairness_checks_the_action_as_a_formula_in_forward_order() {
    // The guard would stop at 3 during successor enumeration. Fairness
    // additionally tests the formula on an actual edge and demands 2.
    let source = r"---- MODULE FairOrder ----
EXTENDS Integers
VARIABLE n
Init == n = 0
Odd == (\A j \in 1..3 : IF j = 2 THEN 1 \div n = 0 ELSE j # 3) /\ n' = 3
Step == n < 1 /\ n' = n + 1
Next == Odd \/ Step
Spec == Init /\ [][Next]_n /\ WF_n(Next)
Prop == <>(n = 1)
====";
    for optimize in [false, true] {
        let options = MigrateOptions { optimize, ..Default::default() };
        let m = migrate_str(
            source,
            Some("SPECIFICATION Spec\nPROPERTY Prop\nCHECK_DEADLOCK FALSE"),
            &options,
        )
        .unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        let program = spock_types::load("fair.spock", &m.code, None).unwrap();
        let result = check(&program, &Options::exact());
        assert!(
            matches!(&result.outcome, Outcome::Error { message, .. } if message.contains("zero")),
            "{:?}\n{}",
            result.outcome,
            m.code
        );
    }
}

#[test]
fn consecutive_integer_literals_preserve_action_order_and_value_order() {
    let body = r"\A j \in {4,5,6,7} : IF j = 6 THEN 1 \div n = 0 ELSE j # 5";
    run(&format!("Init == n = 0\nNext == ({body}) /\\ n' = 1"), Some(1), (1, 1));
    run(&format!("Init == n = 0\nNext == (({body}) = TRUE) /\\ n' = 1"), None, (1, 1));

    // The same ordering determines which existential bodies are reached.
    run(
        r"Init == n = 0
Next == (\A i \in {1,2,3}: \E j \in {1}: i # 2 /\ 1 \div (3-i) = 0) /\ n' = 1",
        Some(1),
        (1, 1),
    );
    run(
        r"Init == n = 0
Next == (\A i \in {1,2,3}: \E j \in {1}: i # 3 /\ 1 \div (2-i) = 1) /\ n' = 1",
        None,
        (1, 1),
    );
}

#[test]
fn literal_endpoints_do_not_justify_replacing_the_whole_domain() {
    run(
        r"Init == n = 0
Next == (\A i \in {1,3,4}: i # 2) /\ n' = 1",
        None,
        (2, 3),
    );
    run(
        r"Init == n = 0
Next == (\A i \in {1, 1 \div n, 3}: TRUE) /\ n' = 1",
        Some(1),
        (1, 1),
    );
}
