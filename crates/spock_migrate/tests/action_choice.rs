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
