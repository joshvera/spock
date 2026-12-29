use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn constant_constraints_are_still_state_predicates() {
    let spec = r"---- MODULE Filter ----
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == x' = 1 - x
Keep == PRED
====";
    for optimize in [true, false] {
        for (pred, states) in [("TRUE", 2), ("FALSE", 0), ("x = 0", 1)] {
            let opts = MigrateOptions { optimize, ..Default::default() };
            let m = migrate_str(
                &spec.replace("PRED", pred),
                Some("INIT Init NEXT Next CONSTRAINT Keep CHECK_DEADLOCK FALSE"),
                &opts,
            )
            .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            let p = spock_types::load("filter.spock", &m.code, None).unwrap();
            assert_eq!(p.model.constraints.len(), 1);
            let report = check(&p, &Options::exact());
            assert_eq!(report.outcome, Outcome::Ok);
            assert_eq!(report.distinct, states, "{pred}: {}", m.code);
        }
    }
}
