use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn validate(spec: &str, cfg: &str) -> String {
    let m = migrate_str(spec, Some(cfg), &MigrateOptions::default()).unwrap();
    assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
    let p = spock_types::load("test.spock", &m.code, None).unwrap();
    let report = check(&p, &Options { workers: 1, ..Options::exact() });
    assert_eq!(report.outcome, Outcome::Ok, "{}", m.code);
    m.code
}

#[test]
fn assigned_choices_keep_escaped_model_values_in_unions() {
    let source = r"---- MODULE Outside ----
CONSTANTS Values, first, second
any == CHOOSE v : v \notin Values
none == CHOOSE v : v \notin Values \cup {any}
MCValues == {first, second}
VARIABLE x
Init == x = any
Next == x' \in Values \cup {any,none}
Safe == x \in Values \cup {any,none} /\ any # none
====";
    let cfg = "INIT Init NEXT Next INVARIANT Safe CONSTANTS first = first second = second any = any none = none Values <- MCValues";
    let code = validate(source, cfg);
    assert!(code.contains("any_v"), "{code}");
}

#[test]
fn parameterized_overrides_retain_constants_used_only_in_their_bodies() {
    let source = r"---- MODULE Override ----
CONSTANTS Nodes, Owner(_), a, b
MCNodes == {a,b}
MCOwner(i) == a
VARIABLE x
Init == x = Owner(1)
Next == UNCHANGED x
Safe == x \in Nodes
====";
    validate(
        source,
        "INIT Init NEXT Next INVARIANT Safe CONSTANTS a = a b = b Nodes <- MCNodes Owner <- MCOwner",
    );
}

#[test]
fn fairness_can_introduce_a_fresh_witness_count_helper() {
    let source = r"---- MODULE Fair ----
EXTENDS Naturals
VARIABLE x
Init == x = 0
Move(k) == (\A a \in 1..2 : \E i \in 1..3 : i >= a) /\ x' = k
Next == \E k \in 0..1 : Move(k)
Spec == Init /\ [][Next]_x /\ WF_x((x = 0) /\ Move(1))
====";
    let code = validate(source, "SPECIFICATION Spec");
    assert!(code.contains("fairness =") && code.contains("_guard_product_"), "{code}");
}
