use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn primed_formals_in_conditions_and_enabled_use_the_callers_state_variable() {
    let src = r"---- MODULE Calls ----
EXTENDS Integers
VARIABLES x,y
AtTwo(z) == z' = 2
CanChange(z) == ENABLED (x' = x /\ z' = x + 1)
Init == x = 1 /\ y = 0
Next == x' = 2 /\ y' = y /\ IF AtTwo(x) THEN TRUE ELSE FALSE
Good == ~CanChange(x) /\ CanChange(y) /\ (LET A == x IN ~CanChange(A))
====";
    for optimize in [true, false] {
        let opts = MigrateOptions { optimize, ..Default::default() };
        for (arg, states) in [("x", 2), ("y", 1)] {
            let out = migrate_str(
                &src.replace("AtTwo(x)", &format!("AtTwo({arg})")),
                Some("INIT Init NEXT Next INVARIANT Good CHECK_DEADLOCK FALSE"),
                &opts,
            )
            .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let p = spock_types::load("calls.spock", &out.code, None).unwrap();
            let r = check(&p, &Options::exact());
            assert_eq!(r.outcome, Outcome::Ok, "{}", out.code);
            assert_eq!(r.distinct, states, "{}", out.code);
        }
    }
}

#[test]
fn recursive_calls_consume_the_next_value_without_unrolling() {
    let src = r"---- MODULE Walk ----
EXTENDS Naturals
VARIABLES x, y
RECURSIVE Sum(_)
Sum(n) == IF n = 0 THEN 0 ELSE n + Sum(n - 1)
Init == x = 0 /\ y = 0
Next == x' \in 1..3 /\ y' = Sum(x')
Good == y = (x * (x + 1)) \div 2
====";
    for optimize in [true, false] {
        let out = migrate_str(
            src,
            Some("INIT Init NEXT Next INVARIANT Good"),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
        let p = spock_types::load("walk.spock", &out.code, None).unwrap();
        let r = check(&p, &Options::exact());
        assert_eq!(r.outcome, Outcome::Ok, "{}", out.code);
        assert_eq!(r.distinct, 4, "{}", out.code);
        assert!(r.unchecked.is_empty());
    }
}

#[test]
fn repeated_tuple_equality_is_checked_without_materializing_the_tuple_type() {
    let mut src = String::from(
        r"---- MODULE Repeat ----
EXTENDS Naturals
VARIABLE x
Same0(a) == a' = a
",
    );
    for n in 1..=22 {
        src.push_str(&format!("Same{n}(a) == Same{}(<<a, a>>)\n", n - 1));
    }
    src.push_str(
        r"Init == x = 2
Next == x' \in 0..3 /\ (Same22(x) \/ x < 2)
====",
    );
    for optimize in [true, false] {
        let out = migrate_str(
            &src,
            Some("INIT Init NEXT Next"),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
        let p = spock_types::load("repeat.spock", &out.code, None).unwrap();
        let r = check(&p, &Options::exact());
        assert_eq!(r.outcome, Outcome::Ok, "{}", out.code);
        assert_eq!(r.distinct, 1, "{}", out.code);
        assert!(r.unchecked.is_empty());
    }
}
