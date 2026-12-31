use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn inline_initial_bindings_win_over_unrelated_named_init() {
    let source = r"---- MODULE Inline ----
EXTENDS Naturals
VARIABLE x, y
Start == 1
Init == x = 9 /\ y = 0
Body(z) == z = Start /\ y \in {2, 3} /\ [][z' = 1 - z /\ UNCHANGED y]_<<z, y>>
Root == Body(x)
Valid == x \in 0..1 /\ y \in {2, 3}
====";
    for optimize in [true, false] {
        let options = MigrateOptions { optimize, ..Default::default() };
        let m = migrate_str(source, Some("SPECIFICATION Root INVARIANT Valid"), &options).unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        let p = spock_types::load("inline.spock", &m.code, None).unwrap();
        let report = check(&p, &Options::exact());
        assert_eq!(report.outcome, Outcome::Ok, "{}", m.code);
        assert_eq!(report.distinct, 4);
        assert_eq!(report.generated, 6);
    }
}

const ROOTS: &str = r"---- MODULE Roots ----
EXTENDS Naturals
VARIABLE x, y
OtherInit == x = 9 /\ y = 9
OtherNext == x' = 9 /\ y' = 9
Start == x = 0 /\ y \in {1, 2}
Alias == Start
Tick == x' = 1 - x /\ UNCHANGED y
Full == Start /\ [][Tick]_<<x, y>>
Wrapper == Full
Alternative == Start /\ [][Tick \/ UNCHANGED <<x, y>>]_<<x, y>>
====";

#[test]
fn state_only_specification_never_borrows_unrelated_next() {
    for name in ["Start", "Alias", "OtherInit"] {
        let cfg = format!("SPECIFICATION {name} CHECK_DEADLOCK FALSE");
        let error = migrate_str(ROOTS, Some(&cfg), &MigrateOptions::default()).unwrap_err();
        assert!(error.contains(&format!("SPECIFICATION `{name}`")), "{error}");
        assert!(error.contains("next-state"), "{error}");
    }
}

#[test]
fn explicit_specification_keeps_aliased_and_compound_actions() {
    for name in ["Full", "Wrapper", "Alternative"] {
        let cfg = format!("SPECIFICATION {name}");
        let m = migrate_str(ROOTS, Some(&cfg), &MigrateOptions::default()).unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        let p = spock_types::load("roots.spock", &m.code, None).unwrap();
        let report = check(&p, &Options::exact());
        assert_eq!(report.outcome, Outcome::Ok, "{}", m.code);
        assert_eq!(report.distinct, 4, "{}", m.code);
    }
}

#[test]
fn missing_specification_still_permits_conventional_root_discovery() {
    let source = r"---- MODULE Conventional ----
VARIABLE x
Init == x = 0
Next == x' = x
====";
    for cfg in [None, Some("INIT Init"), Some("INIT Init NEXT Next")] {
        let m = migrate_str(source, cfg, &MigrateOptions::default()).unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        let p = spock_types::load("roots.spock", &m.code, None).unwrap();
        let report = check(&p, &Options::exact());
        assert_eq!(report.outcome, Outcome::Ok, "{}", m.code);
        assert_eq!(report.distinct, 1);
    }
}
