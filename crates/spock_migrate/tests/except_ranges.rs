use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn migrate(src: &str, inv: &str, optimize: bool) -> String {
    let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {inv}\n");
    let out =
        migrate_str(src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() }).unwrap();
    assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
    assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
    out.code
}

fn outcome(code: &str) -> Outcome {
    let p = spock_types::load("update.spock", code, None).unwrap();
    check(&p, &Options { workers: 1, ..Options::exact() }).outcome
}

const UPDATE: &str = r"---- MODULE Update ----
EXTENDS Integers
VARIABLE x
Base == [i \in 1..2 |-> i]
Updated == [Base EXCEPT ![1] = 5]
Init == x = Updated
Next == UNCHANGED x
Good == x[1] = 5 /\ x[2] = 2
TypeOK == x \in [1..2 -> 1..2]
====";

#[test]
fn except_preserves_the_domain_but_can_leave_the_initial_range() {
    for optimize in [false, true] {
        let code = migrate(UPDATE, "Good", optimize);
        assert!(code.contains("fn base() -> Map<1..=2, 1..=2>"), "{code}");
        assert!(code.contains("fn updated() -> Map<1..=2, Int>"), "{code}");
        assert!(matches!(outcome(&code), Outcome::Ok), "{code}");

        let checked = migrate(UPDATE, "TypeOK", optimize);
        assert!(matches!(outcome(&checked), Outcome::InvariantViolated { .. }), "{checked}");
    }
}

#[test]
fn except_with_a_tuple_key_retains_both_domain_bounds() {
    let src = r"---- MODULE Grid ----
EXTENDS Integers
VARIABLE x
Updated == [[i \in 1..2, j \in 1..2 |-> i] EXCEPT ![1,2] = @ + 4]
Init == x = Updated
Next == UNCHANGED x
Good == x[1,2] = 5 /\ x[1,1] = 1 /\ x[2,1] = 2 /\ x[2,2] = 2
====";
    for optimize in [false, true] {
        let code = migrate(src, "Good", optimize);
        assert!(code.contains("fn updated() -> Map<(1..=2, 1..=2), Int>"), "{code}");
        assert!(matches!(outcome(&code), Outcome::Ok), "{code}");
    }
}
