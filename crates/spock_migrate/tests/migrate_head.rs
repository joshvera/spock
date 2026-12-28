//! A source definition of Head is an operator, even when applied to a sequence.
use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn run(tla: &str, invariant: &str) -> spock_engine::Report {
    let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {invariant}\n");
    let result = migrate_str(tla, Some(&cfg), &MigrateOptions::default()).unwrap();
    assert!(result.typecheck_errors.is_empty(), "{:?}\n{}", result.typecheck_errors, result.code);
    let program = spock_types::load("head.spock", &result.code, None).unwrap();
    let report = check(&program, &Options { workers: 1, ..Options::exact() });
    assert!(report.unchecked.is_empty());
    report
}

#[test]
fn stateful_head_controls_the_transition() {
    let tla = r#"---- MODULE LocalHead ----
EXTENDS Integers
VARIABLE x
Head(p) == p = x
Init == x = 0
Next == IF Head(0) THEN x' = 1 ELSE UNCHANGED x
Inv == x = 0
====
"#;
    let report = run(tla, "Inv");
    assert!(matches!(report.outcome, Outcome::InvariantViolated { .. }), "{report:?}");
}

#[test]
fn declared_head_can_select_a_different_element() {
    let tla = r#"---- MODULE CustomHead ----
VARIABLE x
Head(s) == s[2]
Init == x = <<TRUE, FALSE>>
Next == UNCHANGED x
Inv == Head(x)
====
"#;
    let report = run(tla, "Inv");
    assert!(matches!(report.outcome, Outcome::InvariantViolated { .. }), "{report:?}");
}

#[test]
fn sequences_head_still_selects_first() {
    let tla = r#"---- MODULE StdHead ----
EXTENDS Sequences
VARIABLE x
Init == x = <<TRUE, FALSE>>
Next == UNCHANGED x
Inv == Head(x)
====
"#;
    let report = run(tla, "Inv");
    assert_eq!(report.outcome, Outcome::Ok);
}
