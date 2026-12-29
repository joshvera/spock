use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn verify(source: &str, inv: &str, expected: fn(&Outcome) -> bool, count: u64) {
    for optimize in [true, false] {
        let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {inv}\n");
        let m = migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
        let p = spock_types::load("domain.spock", &m.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, max_distinct: Some(10), ..Options::exact() });
        assert!(r.unchecked.is_empty());
        assert!(expected(&r.outcome), "{r:?}\n{}", m.code);
        assert_eq!(r.distinct, count);
    }
}

#[test]
fn a_sequence_can_be_constrained_by_its_own_domain() {
    let source = r"---- MODULE Inbox ----
EXTENDS Integers, Sequences
VARIABLE x
Init == x = <<>>
Next == x' = IF Len(x) = 0 THEN Append(x, 1)
             ELSE IF Len(x) = 1 THEN Append(x, -1) ELSE x
TypeOK == x \in [DOMAIN x -> Nat]
Keys == x \in [DOMAIN x -> Int]
====";
    verify(source, "Keys", |o| matches!(o, Outcome::Ok), 3);
    verify(
        source,
        "TypeOK",
        |o| matches!(o, Outcome::InvariantViolated { trace, .. } if trace.len() == 3),
        3,
    );
}

#[test]
fn matching_cardinality_does_not_imply_matching_keys() {
    let source = r"---- MODULE DomainShape ----
EXTENDS Naturals, Sequences
VARIABLE x
Init == x = <<1>>
Next == x' = IF Len(x) = 1 THEN Append(x, 2) ELSE x
TypeOK == x \in [DOMAIN x -> Nat]
Different == x \notin [{0, 1} -> Nat]
Wrong == x \in [DOMAIN <<1>> -> Nat]
====";
    verify(source, "Different", |o| matches!(o, Outcome::Ok), 2);
    verify(
        source,
        "Wrong",
        |o| matches!(o, Outcome::InvariantViolated { trace, .. } if trace.len() == 2),
        2,
    );
}

#[test]
fn a_non_sequence_function_keeps_its_actual_domain() {
    let source = r"---- MODULE Table ----
EXTENDS Integers
VARIABLE x
Init == x = [i \in {-1, 0} |-> 0]
Next == x' = [x EXCEPT ![0] = -1]
TypeOK == x \in [DOMAIN x -> Nat]
Keys == DOMAIN x = {-1, 0}
====";
    verify(source, "Keys", |o| matches!(o, Outcome::Ok), 2);
    verify(
        source,
        "TypeOK",
        |o| matches!(o, Outcome::InvariantViolated { trace, .. } if trace.len() == 2),
        2,
    );
}
