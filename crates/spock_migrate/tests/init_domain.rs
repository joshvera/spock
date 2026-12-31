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

#[test]
fn branches_align_choices_with_different_intervening_guards() {
    let module = r"---- MODULE Aligned ----
EXTENDS Integers
VARIABLES enabled, votes, age
Init == /\ enabled \in BOOLEAN
        /\ IF enabled
           THEN /\ votes \in 0..2
                /\ votes > 0
                /\ age \in 0..(2 \div votes)
           ELSE /\ votes = 0
                /\ age = 0
Next == UNCHANGED <<enabled, votes, age>>
Good == IF enabled THEN votes > 0 /\ age * votes <= 2 ELSE age = 0 /\ votes = 0
====";
    for optimize in [true, false] {
        let out = migrate_str(
            module,
            Some("INIT Init\nNEXT Next\nINVARIANT Good\nCHECK_DEADLOCK FALSE\n"),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        let program = spock_types::load("aligned.spock", &out.code, None).unwrap();
        let report = check(&program, &Options::exact());
        assert_eq!(report.outcome, Outcome::Ok, "{}", out.code);
        assert_eq!(report.distinct, 6);
    }
}

#[test]
fn inlined_typeok_keeps_the_helpers_used_to_enumerate_init() {
    let module = r"---- MODULE Limit ----
EXTENDS Naturals
VARIABLE x
MaxLevel == 4
TypeOK == x \in 0..MaxLevel
Safe == TypeOK /\ x # 2
Next == UNCHANGED x
====";
    for optimize in [false, true] {
        let cfg = "INIT Safe\nNEXT Next\nINVARIANT Safe\nCHECK_DEADLOCK FALSE\n";
        let out =
            migrate_str(module, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        let program = spock_types::load("limit.spock", &out.code, None).unwrap();
        let report = check(&program, &Options::exact());
        assert_eq!(report.outcome, Outcome::Ok, "{}", out.code);
        assert_eq!(report.distinct as u64, 4);
    }
}

#[test]
fn named_ranges_avoid_builtins_and_later_declarations() {
    let module = r"---- MODULE Packet ----
EXTENDS Naturals
VARIABLES a,b
Seq == 1..3
SeqRange == 4..5
Init == a \in Seq /\ b \in SeqRange
Next == UNCHANGED <<a,b>>
Good == a < b
====";
    for optimize in [true, false] {
        let cfg = "INIT Init\nNEXT Next\nINVARIANT Good\n";
        let out =
            migrate_str(module, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        let program = spock_types::load("packet.spock", &out.code, None).unwrap();
        let report = check(&program, &Options::exact());
        assert_eq!(report.outcome, Outcome::Ok, "{}", out.code);
        assert_eq!(report.distinct as u64, 6);
    }
}

#[test]
fn configured_init_can_bind_fields_through_named_conjunctions() {
    let module = r"---- MODULE Nested ----
EXTENDS Naturals, TLAPS
VARIABLES x, y
Inputs == x \in 0..2 /\ y \in 0..2
Safe == y <= x
Weak == Inputs /\ Safe
Seed == Weak
Strong == Seed /\ x # 0 /\ y < x
Step == UNCHANGED <<x,y>>
Bad == x = y
THEOREM Closed == Strong /\ Step => Strong'
    BY SMT DEF Inputs, Safe, Weak, Seed, Strong, Step
====";
    for optimize in [true, false] {
        for (root, count) in [("Strong", 3), ("Weak", 6)] {
            let cfg = format!("INIT {root}\nNEXT Step\nINVARIANT {root}\n");
            let out =
                migrate_str(module, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let program = spock_types::load("nested.spock", &out.code, None).unwrap();
            let report = check(&program, &Options::exact());
            assert_eq!(report.outcome, Outcome::Ok, "{}", out.code);
            assert_eq!(report.distinct, count);
            assert_eq!(report.generated, count * 2);
        }
        let out = migrate_str(
            module,
            Some("INIT Strong NEXT Step INVARIANT Bad"),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        let program = spock_types::load("nested.spock", &out.code, None).unwrap();
        let report = check(&program, &Options::exact());
        assert!(
            matches!(report.outcome, Outcome::InvariantViolated { trace, .. } if trace.len() == 1)
        );
    }
}
