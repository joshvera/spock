//! Tuple length: TLA+ `Len` of a fixed tuple is its arity.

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
    assert!(
        out.typecheck_errors.is_empty(),
        "{:?}\n{}",
        out.typecheck_errors,
        out.code
    );
    assert!(out.code.contains(".len()"), "{}", out.code);
}
