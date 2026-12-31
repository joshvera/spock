use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn verify(src: &str, cfg: &str, count: u64) {
    for optimize in [false, true] {
        let migrated =
            migrate_str(src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
        assert!(
            migrated.typecheck_errors.is_empty() && migrated.diagnostics.is_empty(),
            "{:?}\n{:?}\n{}",
            migrated.typecheck_errors,
            migrated.diagnostics,
            migrated.code
        );
        let program = spock_types::load("domains.spock", &migrated.code, None).unwrap();
        let report = check(&program, &Options::exact());
        assert_eq!(report.outcome, Outcome::Ok, "{:?}\n{}", report.outcome, migrated.code);
        assert_eq!(report.distinct, count);
        assert!(report.unchecked.is_empty());
    }
}

#[test]
fn absent_record_fields_do_not_expand_the_domain() {
    let src = r#"---- MODULE Fixed ----
EXTENDS Integers
VARIABLE x
Init == x = [term |-> 0, role |-> 1]
Next == \/ x' = [x EXCEPT !.missing = 4]
        \/ x' = [x EXCEPT !.missing = 2, !.term = 1]
        \/ x' = [x EXCEPT !.missing = 2, !.other = 4]
Inv == DOMAIN x = {"term","role"} /\ x.role = 1 /\ x.term \in 0..1
===="#;
    verify(src, "INIT Init NEXT Next INVARIANT Inv", 2);
}
