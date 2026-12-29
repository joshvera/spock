use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn check_states(init: &str, expected: u64) {
    let module = format!(
        r"---- MODULE Window ----
EXTENDS Integers
VARIABLES armed, age
Init == {init}
Next == UNCHANGED <<armed, age>>
Good == IF armed THEN age \in 0..2 ELSE age = 0
===="
    );
    for optimize in [false, true] {
        let cfg = "INIT Init\nNEXT Next\nINVARIANT Good\nCHECK_DEADLOCK FALSE\n";
        let out =
            migrate_str(&module, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        let program = spock_types::load("window.spock", &out.code, None).unwrap();
        let report = check(&program, &Options::exact());
        assert_eq!(report.outcome, Outcome::Ok, "{}", out.code);
        assert_eq!(report.distinct as u64, expected, "{}", out.code);
    }
}

#[test]
fn initial_conditional_selects_a_domain_or_singleton() {
    check_states(r"armed \in BOOLEAN /\ IF armed THEN age \in 0..2 ELSE age = 0", 4);
    check_states(
        r"armed \in BOOLEAN /\ armed /\ IF armed THEN age \in 0..2 ELSE age = 1 \div 0",
        3,
    );
}

#[test]
fn conditional_on_a_bound_value_remains_a_filter() {
    check_states(
        r"armed \in BOOLEAN /\ age \in 0..1 /\ IF armed THEN age \in 0..2 ELSE age = 0",
        3,
    );
}
