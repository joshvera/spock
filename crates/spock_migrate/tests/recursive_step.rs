use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn independent_choices_in_a_recursive_step_keep_their_own_scope() {
    let source = r#"---- MODULE Bounded ----
EXTENDS Integers
CONSTANT Width, Target
VARIABLE x
Init == x = 0
Next == x' = Target
RECURSIVE Build(_, _)
Build(n, v) == IF n = 0 THEN x' = v
    ELSE \E bit \in {0,1}: Build(n-1, 2*v + bit)
Allowed == \E n \in 0..Width-1: Build(n, 0)
Prop == [][Allowed]_x
===="#;
    for (width, target, valid) in [
        (3, 2, true),
        (2, 2, false),
        (8, 65, true),
        (10, 300, true),
        (10, 512, false),
        (1, 1, false),
    ] {
        for optimize in [false, true] {
            let cfg = format!(
                "INIT Init NEXT Next PROPERTY Prop CONSTANTS Width = {width} Target = {target}"
            );
            let m =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            let prog = spock_types::load("step.spock", &m.code, None).unwrap();
            let r = check(&prog, &Options::exact());
            assert_eq!(matches!(r.outcome, Outcome::Ok), valid, "{:?}\n{}", r.outcome, m.code);
            assert!(r.unchecked.is_empty());
            if !valid {
                assert!(matches!(r.outcome, Outcome::PropertyViolated { .. }), "{:?}", r.outcome);
            }
        }
    }
}

#[test]
fn invalid_or_excessive_countdowns_never_emit_a_partial_predicate() {
    let source = r#"---- MODULE RefusePartial ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == x' = 1
RECURSIVE Build(_, _)
Build(n,v) == IF n=0 THEN x'=v ELSE \E bit \in {0,1}: Build(n-1,2*v + bit)
Allowed == \E n \in 1..99: Build(n,0)
Prop == [][Allowed]_x
===="#;
    for rejected in [source.to_string(), source.replace("99", "2").replace("n-1", "n+1")] {
        let m = migrate_str(
            &rejected,
            Some("INIT Init NEXT Next PROPERTY Prop"),
            &MigrateOptions::default(),
        )
        .unwrap();
        assert!(
            m.typecheck_errors.iter().any(|e| e.contains("exact finite countdown")),
            "{:?}\n{}",
            m.typecheck_errors,
            m.code
        );
    }
}
