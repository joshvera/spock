use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn mc_named_actions_preserve_all_reachable_helpers() {
    let src = r"---- MODULE Wrappers ----
EXTENDS Naturals
VARIABLE n
Init == n = 0
Increment(i) == n = i /\ n' = i + 1
MCNext == \E j \in {0,1}: Increment(j)
MCSpec == Init /\ [][MCNext]_n
MCUnused == UnknownOperator(n)
Bad == n < 2
====";
    let cfg = "SPECIFICATION MCSpec\nINVARIANT Bad\nCHECK_DEADLOCK FALSE\n";
    for optimize in [true, false] {
        let m = migrate_str(src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
        let p = spock_types::load("probe.spock", &m.code, None).unwrap();
        let report = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(
            matches!(report.outcome, Outcome::InvariantViolated { trace, .. } if trace.len() == 3)
        );
    }
}
