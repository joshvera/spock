//! Member lookup: tuple length, and `Cardinality` as a set.

use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn len_of_a_tuple_constant_is_its_arity() {
    let tla = r#"
---- MODULE TupLen ----
EXTENDS Naturals, FiniteSets
CONSTANT Parts
c_Parts == <<{1}, {2, 3}>>
NumParts == Len(Parts)
VARIABLE x
Init == x = NumParts
Next == x' = x
Spec == Init /\ [][Next]_x
====
"#;
    let cfg = "SPECIFICATION Spec\nCONSTANT Parts <- c_Parts\n";
    let out = migrate_str(tla, Some(cfg), &MigrateOptions::default()).expect("migrate");
    assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
    assert!(out.code.contains(".len()"), "{}", out.code);
}

#[test]
fn cardinality_types_its_argument_as_a_set() {
    let tla = r#"
---- MODULE Card ----
EXTENDS Naturals, FiniteSets
Seqs(N) == UNION {{s \in [1..n -> N] : TRUE} : n \in 0..Cardinality(N)}
CONSTANT Server
VARIABLE x
Init == x = Cardinality(Seqs(Server))
Next == x' = x
Spec == Init /\ [][Next]_x
====
"#;
    let cfg = "SPECIFICATION Spec\nCONSTANT Server = {a, b}\n";
    let out = migrate_str(tla, Some(cfg), &MigrateOptions::default()).expect("migrate");
    assert!(out.code.contains("fn seqs(n: Set<"), "parameter stayed a non-set:\n{}", out.code);
    assert!(
        !out.typecheck_errors.iter().any(|e| e.contains("has no method len")),
        "{:?}\n{}",
        out.typecheck_errors,
        out.code
    );
}

#[test]
fn a_variant_named_state_is_qualified_beside_the_model_struct() {
    let tla = r#"
---- MODULE Clash ----
EXTENDS Naturals, FiniteSets
CONSTANTS Refs
VARIABLE inbox
Messages == [kind : {"state"}, refs : SUBSET Refs]
        \union [kind : {"diff"}, joins : SUBSET Refs, leaves : SUBSET Refs]
Init == inbox = [kind |-> "state", refs |-> {}]
Next == inbox' = [kind |-> "diff", joins |-> {}, leaves |-> {}]
Spec == Init /\ [][Next]_inbox
====
"#;
    let cfg = "SPECIFICATION Spec\nCONSTANT Refs = {r1, r2}\n";
    let out = spock_migrate::migrate_str(tla, Some(cfg), &spock_migrate::MigrateOptions::default())
        .expect("migrate");
    assert!(
        out.code.contains("Messages::State") || out.code.contains("ClientMessages::State"),
        "variant State was not qualified:\n{}",
        out.code
    );
    assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
}

#[test]
fn an_empty_tuple_constant_is_a_sequence_not_unit() {
    let tla = r#"
---- MODULE EmptyTup ----
EXTENDS Naturals
CONSTANT SETS
c_SETS == {<<<<>>, 1>>}
VARIABLE x
Init == x = 0
Next == x' = x
Spec == Init /\ [][Next]_x
====
"#;
    let cfg = "SPECIFICATION Spec\nCONSTANT SETS <- c_SETS\n";
    let out = spock_migrate::migrate_str(tla, Some(cfg), &spock_migrate::MigrateOptions::default())
        .expect("migrate");
    assert!(
        !out.code.contains("(())") && !out.code.contains("((),"),
        "emitted a unit type:\n{}",
        out.code
    );
    assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
    assert!(out.code.contains("Seq<Int>"), "{}", out.code);
}
