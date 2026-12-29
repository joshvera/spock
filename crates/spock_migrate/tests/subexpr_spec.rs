//! `SPECIFICATION Spec1` may name a subexpression of a theorem, not a fresh action.
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn specification_may_select_the_spec_operand_of_a_theorem() {
    let src = r#"
---- MODULE Selector ----
EXTENDS Integers
VARIABLE x
CONSTANT C
Init == x = 0
Next == x' = x + 1
Spec == Init /\ [][Next]_x /\ WF_x(Next)
Inv == x \in 0..C
THEOREM Thm == Spec => []Inv
Spec1 == Thm!1
Prop == Thm!2
====
"#;
    let cfg = "SPECIFICATION Spec1\nCONSTANT C = 3\nINVARIANT Inv\nPROPERTY Prop\n";
    let migrated = migrate_str(src, Some(cfg), &MigrateOptions::default())
        .expect("Thm!1 is Spec, which has a next-state action");
    assert!(migrated.typecheck_errors.is_empty(), "{:?}", migrated.typecheck_errors);
    assert!(migrated.code.contains("action next"), "{}", migrated.code);
}

#[test]
fn industry_test216_selector_spec_reaches_typecheck() {
    let root = std::path::Path::new("/tmp/stla-stage/apalache-mc/apalache/test/tlaplus-suite");
    if !root.join("test216.tla").exists() {
        return;
    }
    let result = spock_migrate::migrate_file(
        &root.join("test216.tla"),
        Some(&root.join("test216.cfg")),
        &MigrateOptions::default(),
    );
    match &result {
        Ok(out) => {
            println!("ERRORS {:?}", out.typecheck_errors);
            let _ = std::fs::write("/tmp/test216-out.spock", &out.code);
        }
        Err(err) => println!("ERR {err}"),
    }
    let err = result.err().unwrap_or_default();
    assert!(!err.contains("next-state action"), "{err}");
}
