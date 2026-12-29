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
