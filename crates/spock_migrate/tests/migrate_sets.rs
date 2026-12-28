//! Set expressions must preserve both the grouping and the domain of the source.
use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn outcome(source: &str, invariant: &str) -> Outcome {
    let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {invariant}\nCHECK_DEADLOCK FALSE\n");
    let result = migrate_str(source, Some(&cfg), &MigrateOptions::default()).expect("parse model");
    assert!(result.typecheck_errors.is_empty(), "{:?}\n{}", result.typecheck_errors, result.code);
    let program = spock_types::load("sets.spock", &result.code, None)
        .unwrap_or_else(|err| panic!("{err:?}\n{}", result.code));
    let report = check(&program, &Options::exact());
    assert!(report.unchecked.is_empty(), "{}", result.code);
    report.outcome
}

#[test]
fn difference_subtracts_the_entire_union_even_when_its_left_operand_is_grouped() {
    let source = r#"
---- MODULE SetDifference ----
VARIABLES remaining, done, pending, busy
Init == /\ remaining = {1,2,3,4}
        /\ done = {1}
        /\ pending = {2}
        /\ busy = {3}
Next == UNCHANGED <<remaining, done, pending, busy>>
Free == remaining \ (done \cup pending \cup busy)
Safe == 3 \notin Free
TooStrong == 4 \notin Free
====
"#;
    assert_eq!(outcome(source, "Safe"), Outcome::Ok);
    assert!(matches!(outcome(source, "TooStrong"), Outcome::InvariantViolated { .. }));
}

#[test]
fn projection_skips_only_the_unused_argument() {
    let source = r#"
---- MODULE Projection ----
a <: b == a
VARIABLE seen
Values == {"A", "B"}
Init == seen = {} <: {STRING}
Next == \E x \in Values : seen' = seen \cup {x}
Safe == seen \subseteq Values
TooStrong == seen # Values
====
"#;
    assert_eq!(outcome(source, "Safe"), Outcome::Ok);
    assert!(matches!(outcome(source, "TooStrong"), Outcome::InvariantViolated { .. }));
    let right = source
        .replace("a <: b == a", "a <: b == b")
        .replace("{} <: {STRING}", "Values <: {}")
        .replace("seen' = seen \\cup {x}", "seen' = seen");
    assert_eq!(outcome(&right, "TooStrong"), Outcome::Ok);
}
