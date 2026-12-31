use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn empty_tuple_and_domain_allow_a_sparse_map_of_sequences() {
    let tla = r#"---- MODULE Logs ----
EXTENDS Integers, Sequences
VARIABLE led
Init == led = <<>>
Put(t, l) == [u \in DOMAIN led \cup {t} |-> IF u = t THEN l ELSE led[u]]
Next == \E t \in {2,4} : led' = Put(t, Append(<<>>,t))
Inv == /\ 1 \notin DOMAIN led
       /\ \A t \in DOMAIN led: Len(led[t]) = 1 /\ led[t][1] = t
===="#;
    for optimize in [false, true] {
        let migrated = migrate_str(
            tla,
            Some("INIT Init NEXT Next INVARIANT Inv"),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(
            migrated.typecheck_errors.is_empty(),
            "{:?}\n{}",
            migrated.typecheck_errors,
            migrated.code
        );
        let program = spock_types::load("logs.spock", &migrated.code, None).unwrap();
        let report = check(&program, &Options::exact());
        assert_eq!(report.outcome, Outcome::Ok, "{}", migrated.code);
        assert_eq!(report.distinct, 4);
        assert!(report.unchecked.is_empty());
    }
}
