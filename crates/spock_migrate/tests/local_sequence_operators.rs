use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn locally_defined_head_is_not_a_sequence_projection() {
    // HostTickets uses Head(p) as a state-dependent admission predicate.
    let spec = r"---- MODULE Tickets ----
EXTENDS Naturals
VARIABLE count
Head(p) == count = p
Init == count = 0
Next == count' = IF Head(0) THEN 1 ELSE count
StillFirst == Head(0)
====";
    let built_in = r"---- MODULE Standard ----
EXTENDS Naturals, Sequences
VARIABLE count
Init == count = 0
Next == count' = IF count = 0 THEN 1 ELSE count
StillFirst == Head(<<count, 7>>) = 0
====";
    for tla in [spec, built_in] {
        for optimize in [true, false] {
            let m = migrate_str(
                tla,
                Some("INIT Init\nNEXT Next\nINVARIANT StillFirst\n"),
                &MigrateOptions { optimize, ..Default::default() },
            )
            .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            let p = spock_types::load("tickets.spock", &m.code, None).unwrap();
            let report = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(report.unchecked.is_empty());
            assert!(
                matches!(report.outcome, Outcome::InvariantViolated { trace, .. } if trace.len() == 2)
            );
        }
    }
}
