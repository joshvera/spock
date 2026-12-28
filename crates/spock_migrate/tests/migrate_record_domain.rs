//! TLA+ record keys retain their source spelling and evaluating DOMAIN demands the record.
use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

const TABLES: &str = r#"---- MODULE Tables ----
EXTENDS Integers
VARIABLE x
Table == [AddChild |-> 1, HTTPStatus |-> TRUE]
Init == x = 0
Next == UNCHANGED x
Keys == x = 0 /\ DOMAIN Table = {"AddChild", "HTTPStatus"}
Wrong == x # 0 \/ "add_child" \in DOMAIN Table
Demand == "bad" \in DOMAIN [bad |-> 1 \div x]
Lazy == x = 0 \/ Demand
====
"#;

fn run(tla: &str, invariant: &str) -> spock_engine::Report {
    let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {invariant}\n");
    let result = migrate_str(tla, Some(&cfg), &MigrateOptions::default()).unwrap();
    assert!(result.typecheck_errors.is_empty(), "{:?}\n{}", result.typecheck_errors, result.code);
    let program = spock_types::load("tables.spock", &result.code, None).unwrap();
    let report = check(&program, &Options { workers: 1, ..Options::exact() });
    assert!(report.unchecked.is_empty());
    report
}

#[test]
fn record_domain_uses_source_keys_not_generated_field_names() {
    let good = run(TABLES, "Keys");
    assert_eq!(good.outcome, Outcome::Ok);
    assert_eq!((good.distinct, good.generated), (1, 2));
    assert!(matches!(run(TABLES, "Wrong").outcome, Outcome::InvariantViolated { .. }));
}

#[test]
fn record_domain_evaluates_fields_only_when_demanded() {
    let bad = run(TABLES, "Demand");
    assert!(
        matches!(&bad.outcome, Outcome::Error { message, .. } if message.contains("zero")),
        "{bad:?}"
    );
    assert_eq!(run(TABLES, "Lazy").outcome, Outcome::Ok);
}

#[test]
fn record_parameter_gets_its_shape_from_the_call() {
    let tla = r#"---- MODULE Param ----
VARIABLE x
Dom(r) == DOMAIN r
Inv == Dom(x) = {"a"}
Init == x = [a |-> 1]
Next == UNCHANGED x
====
"#;
    assert_eq!(run(tla, "Inv").outcome, Outcome::Ok);
}

#[test]
fn domain_uses_local_record_shape() {
    let tla = r#"---- MODULE Local ----
VARIABLE x
Init == x = 1
Next == UNCHANGED x
Inv == DOMAIN (LET r == [a |-> x] IN r) = {"a"}
====
"#;
    assert_eq!(run(tla, "Inv").outcome, Outcome::Ok);
}

#[test]
fn domain_demands_local_tuple_elements() {
    let tla = r#"---- MODULE LetTuple ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == 1 \in DOMAIN (LET t == <<TRUE, 1 \div x>> IN t)
====
"#;
    let bad = run(tla, "Inv");
    assert!(
        matches!(&bad.outcome, Outcome::Error { message, .. } if message.contains("zero")),
        "{bad:?}"
    );
}
