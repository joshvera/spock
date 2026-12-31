use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn action_let_only_demands_choice_in_the_selected_case() {
    for optimize in [true, false] {
        for (set, required, expected) in
            [("1..0", "FALSE", Some(0)), ("1..1", "TRUE", Some(1)), ("1..0", "TRUE", None)]
        {
            let src = format!(
                r"---- MODULE ActionChoice ----
EXTENDS Integers
VARIABLES x, done
Init == /\ x = 0 /\ done = FALSE
Next == /\ ~done
        /\ done' = TRUE
        /\ LET picked == CHOOSE i \in {set} : TRUE
               alias == picked
           IN x' = CASE {required} -> alias [] OTHER -> 0
Good == done => x = {}
====",
                expected.unwrap_or(0)
            );
            let result = migrate_str(
                &src,
                Some("INIT Init\nNEXT Next\nINVARIANT Good\nCHECK_DEADLOCK FALSE\n"),
                &MigrateOptions { optimize, ..Default::default() },
            )
            .unwrap();
            assert!(result.typecheck_errors.is_empty(), "{}", result.code);
            let program = spock_types::load("case.spock", &result.code, None).unwrap();
            let r = check(&program, &Options::exact());
            if expected.is_some() {
                assert_eq!(r.outcome, Outcome::Ok, "{}", result.code);
                assert_eq!(r.distinct, 2);
            } else {
                assert!(matches!(r.outcome, Outcome::Error { .. }), "{:?}", r.outcome);
            }
        }
    }
}

#[test]
fn choices_feed_chains_of_successor_expressions() {
    let source = r"---- MODULE Chain ----
EXTENDS Naturals
VARIABLES x, y, z, total
Init == x = 0 /\ y = 0 /\ z = 0 /\ total = 0
Next == x' \in 1..3 /\ y' = x' + 1 /\ z' = y' + 1 /\ total' = z' + y'
Good == x = 0 \/ (y = x + 1 /\ z = y + 1 /\ total = 2*x + 3)
====";
    check_successors(source, 4);
}

#[test]
fn primed_operators_read_the_chosen_successor() {
    let source = r"---- MODULE Named ----
EXTENDS Naturals
VARIABLES x, y, z, total
Init == x = 0 /\ y = 0 /\ z = 0 /\ total = 0
Sum == x + y
At(i) == IF i = 1 THEN x ELSE y
Next == x' \in 1..2 /\ y' \in 3..4 /\ z' = At(1)' /\ total' = Sum'
Good == z = x /\ total = x + y
====";
    check_successors(source, 5);
}

fn check_successors(source: &str, states: u64) {
    for optimize in [false, true] {
        let output = migrate_str(
            source,
            Some("INIT Init NEXT Next INVARIANT Good"),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(
            output.typecheck_errors.is_empty(),
            "{:?}\n{}",
            output.typecheck_errors,
            output.code
        );
        let p = spock_types::load("choices.spock", &output.code, None).unwrap();
        let report = check(&p, &Options::exact());
        assert_eq!(report.outcome, Outcome::Ok, "{}", output.code);
        assert_eq!(report.distinct as u64, states);
        assert_eq!(report.generated as u64, 1 + states * (states - 1));
    }
}

#[test]
fn action_parameters_remain_distinct_after_case_conversion() {
    let source = r"---- MODULE Scope ----
EXTENDS Naturals
VARIABLES x, y
Init == x = 0 /\ y = 0
Reserve(S, s) == s \in S /\ x' = s /\ y' = s + 1
Next == \E t \in 1..3 : Reserve({1,2}, t)
Good == x = 0 \/ (x <= 2 /\ y = x + 1)
====";
    check_successors(source, 3);
}
