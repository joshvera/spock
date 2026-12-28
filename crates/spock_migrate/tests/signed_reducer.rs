//! TLC's EWD998 uses one reducer for natural pending counts and signed counters.
use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn a_shared_reducer_accepts_signed_counters_in_either_call_order() {
    let source = r#"
---- MODULE SignedReducer ----
EXTENDS Integers
VARIABLES pending, counter
Nodes == 0..1
TypeOK == pending \in [Nodes -> Nat] /\ counter \in [Nodes -> Int]
Init == pending = [i \in Nodes |-> 0] /\ counter = [i \in Nodes |-> 0]
Next == counter[0] = 0 /\ counter' = [i \in Nodes |-> IF i = 0 THEN -1 ELSE 1] /\ UNCHANGED pending
Sum(a, b) == a + b
Inv == Sum(pending[1], pending[0]) = Sum(counter[1], counter[0])
====
"#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANTS TypeOK Inv\nCHECK_DEADLOCK FALSE\n";
    for (first, second) in [("pending", "counter"), ("counter", "pending")] {
        let tla = source.replace(
            "Sum(pending[1], pending[0]) = Sum(counter[1], counter[0])",
            &format!("Sum({first}[1], {first}[0]) = Sum({second}[1], {second}[0])"),
        );
        let result = migrate_str(&tla, Some(cfg), &MigrateOptions::default()).unwrap();
        assert!(
            result.typecheck_errors.is_empty(),
            "{:?}\n{}",
            result.typecheck_errors,
            result.code
        );
        let program = spock_types::load("reduce.spock", &result.code, None).unwrap();
        let report = check(&program, &Options::exact());
        assert_eq!(report.outcome, Outcome::Ok, "{}", result.code);
        assert_eq!(report.distinct, 2);
        assert!(result.code.contains("pending: Map<Nodes, Nat>"), "{}", result.code);
    }
}

#[test]
#[ignore = "requires TLAPLUS pointing to a checkout of tlaplus/tlaplus"]
fn ewd998_reaches_the_deadlock_in_the_reference_model() {
    let root = std::path::PathBuf::from(std::env::var_os("TLAPLUS").expect("set TLAPLUS"));
    let dir = root.join("tlatools/org.lamport.tlatools/test-model/EWD998");
    let migrated = spock_migrate::migrate_file(
        &dir.join("EWD998.tla"),
        Some(&dir.join("EWD998.cfg")),
        &MigrateOptions::default(),
    )
    .unwrap();
    assert!(migrated.typecheck_errors.is_empty(), "{:?}", migrated.typecheck_errors);
    let program = spock_types::load("ewd998.spock", &migrated.code, None).unwrap();
    let report = check(&program, &Options::exact());
    assert!(matches!(report.outcome, Outcome::Deadlock { .. }), "{:?}", report.outcome);
}
