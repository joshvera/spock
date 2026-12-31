use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn check_initial_guard(guard: &str, fails: bool) {
    let source = format!(
        r"---- MODULE Start ----
EXTENDS Naturals
VARIABLE x
View == <<x>>
Hold == UNCHANGED x
Init == x = 0 /\ ({guard})
Next == x' = 1 - x
===="
    );
    for optimize in [false, true] {
        let opts = MigrateOptions { optimize, ..Default::default() };
        let result = migrate_str(&source, Some("INIT Init NEXT Next"), &opts).unwrap();
        let program = spock_types::load("probe.spock", &result.code, None)
            .unwrap_or_else(|e| panic!("{guard}: {e:?}\n{}", result.code));
        let report = check(&program, &Options { workers: 1, ..Options::exact() });
        if fails {
            assert!(matches!(report.outcome, Outcome::Error { .. }), "{guard}\n{}", result.code);
            assert_eq!(report.distinct, 0);
        } else {
            assert_eq!(report.outcome, Outcome::Ok, "{guard}\n{}", result.code);
            assert_eq!(report.distinct, 2);
        }
    }
}

#[test]
fn unchanged_in_init_demands_a_missing_successor() {
    for guard in ["Hold", "UNCHANGED x", "UNCHANGED <<x>>", "UNCHANGED (x+1)", "UNCHANGED View"] {
        check_initial_guard(guard, true);
    }
}

#[test]
fn constant_and_unreached_views_do_not_demand_a_successor() {
    for guard in [
        "UNCHANGED <<>>",
        "UNCHANGED 1",
        "IF x = 0 THEN TRUE ELSE Hold",
        "UNCHANGED (IF TRUE THEN 1 ELSE x)",
        r"TRUE \/ Hold",
        "ENABLED Hold",
    ] {
        check_initial_guard(guard, false);
    }
}
