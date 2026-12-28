//! Regression tests for state-map domains determined by their initial function constructors.

use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn check_migrated(name: &str, code: &str) -> spock_engine::Report {
    let program = spock_types::load(name, code, None).unwrap_or_else(|err| {
        panic!("spock_types::load failed for {name}:\n{code}\nerror: {err:?}")
    });
    check(&program, &Options::exact())
}

#[test]
fn initial_map_keeps_keys_outside_its_first_indexed_domain() {
    let tla = r#"
---- MODULE WiderMapKey ----
EXTENDS Integers
VARIABLE pc

Writers == {11, 12}
Readers == {1, 2}
ProcSet == Writers \cup Readers
AllWritersIdle == \A worker \in Writers : pc[worker] = "Idle"
AllReadersIdle == \A reader \in Readers : pc[reader] = "Idle"
Init == pc = [process \in ProcSet |-> "Idle"]
Next == UNCHANGED pc
Spec == Init /\ [][Next]_pc
====
"#;
    let cfg = r#"
SPECIFICATION Spec
INVARIANT AllReadersIdle
CHECK_DEADLOCK FALSE
"#;

    let result = migrate_str(tla, Some(cfg), &MigrateOptions::default())
        .expect("WiderMapKey.tla must migrate");
    assert!(result.typecheck_errors.is_empty(), "{:?}\n{}", result.typecheck_errors, result.code);
    let report = check_migrated("wider_map_key.spock", &result.code);
    assert_eq!(report.outcome, Outcome::Ok, "{}", result.code);
    assert_eq!(report.distinct, 1);
}

#[test]
fn initial_map_keeps_peer_values_outside_its_first_membership_domain() {
    let tla = r#"
---- MODULE PeerMap ----
EXTENDS Integers
VARIABLE peers

Speakers == {1}
NoSelfPeer == \A self \in Speakers : self \notin peers[self]
Init == peers = [speaker \in Speakers |-> IF speaker = 1 THEN {2, 3} ELSE {1, 3}]
Next == UNCHANGED peers
Spec == Init /\ [][Next]_peers
====
"#;
    let cfg = r#"
SPECIFICATION Spec
INVARIANT NoSelfPeer
CHECK_DEADLOCK FALSE
"#;

    let result =
        migrate_str(tla, Some(cfg), &MigrateOptions::default()).expect("PeerMap.tla must migrate");
    assert!(result.typecheck_errors.is_empty(), "{:?}\n{}", result.typecheck_errors, result.code);
    let report = check_migrated("peer_map.spock", &result.code);
    assert_eq!(report.outcome, Outcome::Ok, "{}", result.code);
    assert_eq!(report.distinct, 1);
}
