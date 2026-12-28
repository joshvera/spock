//! Regression tests for inferred state domains that are wider than their first use.

use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn check_migrated(name: &str, code: &str) -> spock_engine::Report {
    let program = spock_types::load(name, code, None).unwrap_or_else(|err| {
        panic!("spock_types::load failed for {name}:\n{code}\nerror: {err:?}")
    });
    check(&program, &Options::exact())
}

#[test]
fn record_fields_keep_their_own_string_domains() {
    let tla = r#"
---- MODULE RecordDomains ----
VARIABLE s

Contexts == [endpoint : {"absent", "valid", "invalid"},
             session : {"valid", "invalid"},
             identity : {"valid", "invalid"}]
Init == s \in Contexts
Next == UNCHANGED s
Spec == Init /\ [][Next]_s
SessionNeverAbsent == s.session # "absent"
====
"#;
    let cfg = r#"
SPECIFICATION Spec
INVARIANT SessionNeverAbsent
CHECK_DEADLOCK FALSE
"#;

    let result = migrate_str(tla, Some(cfg), &MigrateOptions::default())
        .expect("RecordDomains.tla must migrate");
    assert!(
        result.typecheck_errors.is_empty(),
        "typecheck errors: {:?}\n{}",
        result.typecheck_errors,
        result.code
    );
    let report = check_migrated("record_domains.spock", &result.code);
    assert_eq!(report.outcome, Outcome::Ok, "session must exclude `absent`:\n{}", result.code);
    assert_eq!(report.distinct, 12, "three endpoint values times two session and identity values");
}

#[test]
fn state_field_rebinds_to_a_later_wider_checked_range() {
    let tla = r#"
---- MODULE WiderRecordField ----
EXTENDS Integers
VARIABLE s

Init == s \in [counter : {0}]
Next == /\ s.counter < 1
        /\ s' = [s EXCEPT !.counter = @ + 1]
Spec == Init /\ [][Next]_s
TypeOK == s.counter \in 0..1
====
"#;
    let cfg = r#"
SPECIFICATION Spec
INVARIANT TypeOK
CHECK_DEADLOCK FALSE
"#;

    let result = migrate_str(tla, Some(cfg), &MigrateOptions::default())
        .expect("WiderRecordField.tla must migrate");
    assert!(
        result.typecheck_errors.is_empty(),
        "typecheck errors: {:?}\n{}",
        result.typecheck_errors,
        result.code
    );
    let report = check_migrated("wider_record_field.spock", &result.code);
    assert_eq!(
        report.outcome,
        Outcome::Ok,
        "the checked range must include the transition to one:\n{}",
        result.code
    );
    assert_eq!(report.distinct, 2);
}

#[test]
fn conditional_record_domain_does_not_include_the_sentinel() {
    let tla = r#"
---- MODULE ConditionalDomain ----
VARIABLE chosen
Patches == {"a", "b"}
Plans == [patch : Patches, base : {0, 1}]
Empty == [patch |-> "none", base |-> 0]
Init == chosen = Empty
Next == \E p \in (IF chosen = Empty THEN Plans ELSE {chosen}) : chosen' = p
Safe == chosen = Empty \/ chosen.patch \in Patches
====
"#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Safe\nCHECK_DEADLOCK FALSE\n";
    let result = migrate_str(tla, Some(cfg), &MigrateOptions::default()).unwrap();
    assert!(result.typecheck_errors.is_empty(), "{:?}\n{}", result.typecheck_errors, result.code);
    let report = check_migrated("conditional.spock", &result.code);
    assert_eq!(report.outcome, Outcome::Ok, "{}", result.code);
    assert_eq!(report.distinct, 5);
}
