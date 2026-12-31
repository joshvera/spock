use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn disabled_action_cannot_demand_an_existential_successor() {
    let tla = r#"---- MODULE Guarded ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Step == /\ x # 0
        /\ \E i \in {1} : x' = i \div x
Next == Step \/ x' = 1 - x
===="#;
    for optimize in [false, true] {
        let migrated = migrate_str(
            tla,
            Some("INIT Init NEXT Next"),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(
            migrated.typecheck_errors.is_empty(),
            "{:?}\n{}",
            migrated.typecheck_errors,
            migrated.code
        );
        let program = spock_types::load("guard.spock", &migrated.code, None).unwrap();
        let report = check(&program, &Options::exact());
        assert_eq!(report.outcome, Outcome::Ok, "{}", migrated.code);
        assert_eq!(report.distinct, 2);
        assert!(report.unchecked.is_empty());
    }
}
