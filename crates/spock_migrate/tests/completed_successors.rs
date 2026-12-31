use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn check_guard(next: &str, expected: Option<(u64, u64)>) {
    let source = format!(
        r"---- MODULE Completed ----
EXTENDS Integers
VARIABLES x, y
vars == <<x, y>>
Init == x = 0 /\ y = 0
Next == {next}
===="
    );
    for optimize in [true, false] {
        let output = migrate_str(
            &source,
            Some("INIT Init\nNEXT Next\n"),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(
            output.typecheck_errors.is_empty(),
            "{:?}\n{}",
            output.typecheck_errors,
            output.code
        );
        let program = spock_types::load("case.spock", &output.code, None).unwrap();
        let result = check(&program, &Options::exact());
        if let Some(counts) = expected {
            assert_eq!(result.outcome, Outcome::Ok, "{next}\n{}", output.code);
            assert_eq!((result.distinct, result.generated), counts, "{next}\n{}", output.code);
        } else {
            assert!(
                matches!(result.outcome, Outcome::Error { ref message, .. } if message.contains("zero")),
                "{:?}\n{}",
                result.outcome,
                output.code
            );
        }
    }
}

#[test]
fn completed_successors_use_predicate_semantics() {
    check_guard(r"UNCHANGED vars /\ (TRUE \/ TRUE)", Some((1, 2)));
    check_guard(r"UNCHANGED y /\ x' = 1 /\ (\E i \in {1, 2}: TRUE)", Some((2, 3)));
    check_guard(r"UNCHANGED y /\ x' \in {0,1} /\ (TRUE \/ TRUE)", Some((2, 5)));
    check_guard(r"x' = 1 /\ y' = 1 /\ (TRUE \/ 1 \div 0 = 1)", Some((2, 3)));
    check_guard(r"UNCHANGED vars /\ (\A i \in {1,2}: TRUE \/ TRUE)", Some((1, 2)));
}

#[test]
fn only_earlier_bindings_count_and_their_errors_remain_demanded() {
    check_guard(r"x' = 1 /\ (TRUE \/ TRUE) /\ UNCHANGED y", Some((2, 5)));
    check_guard(r"x' = 1 /\ x' = 1 /\ (TRUE \/ TRUE) /\ UNCHANGED y", Some((2, 5)));
    check_guard(r"x' = 1 /\ (TRUE \/ 1 \div 0 = 1) /\ UNCHANGED y", None);
    check_guard(r"x' = 1 \div 0 /\ UNCHANGED y /\ FALSE", None);
}

#[test]
fn postcondition_witnesses_use_the_completed_successor() {
    check_guard(r"UNCHANGED y /\ x' = 2 /\ (\E i \in 1..x': i <= x')", Some((2, 3)));
    check_guard(
        r"x' = 2 /\ UNCHANGED y /\ (\E i \in 1..x': i = 1 \/ x' \div (2-i) = 1)",
        Some((2, 3)),
    );
    check_guard(r"x' = 2 /\ UNCHANGED y /\ (\E i \in 1..x': i = 0 \/ x' \div (2-i) = 1)", None);
    check_guard(r"(\E i \in 1..2: x' = i) /\ UNCHANGED y", Some((3, 7)));
}
