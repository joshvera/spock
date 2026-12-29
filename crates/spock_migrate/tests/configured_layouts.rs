use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn check_model(source: &str, cfg: &str, optimize: bool) -> Outcome {
    let import =
        migrate_str(source, Some(cfg), &MigrateOptions { optimize, ..Default::default() }).unwrap();
    assert!(import.typecheck_errors.is_empty(), "{:?}\n{}", import.typecheck_errors, import.code);
    assert!(import.diagnostics.is_empty(), "{:?}", import.diagnostics);
    let p = spock_types::load("model.spock", &import.code, None).unwrap();
    check(&p, &Options { workers: 1, ..Options::exact() }).outcome
}

#[test]
fn let_bound_ordinals_preserve_their_sum_injection() {
    let source = r#"---- MODULE Ordinal ----
EXTENDS Naturals, FiniteSets
CONSTANT Slots
VARIABLE item
Make(s,p) == [s |-> IF p = 0 THEN s ELSE p]
Init == \E s \in Slots: item = Make(s,0)
Next == LET n == Cardinality(Slots) + 1
            id == [s |-> n]
        IN item' = id
Good == item.s \in Slots \/ item.s = 2
Bad == item.s \in Slots
===="#;
    let cfg = "CONSTANT Slots = {s1}\nINIT Init\nNEXT Next\nINVARIANTS Good Bad";
    for optimize in [false, true] {
        assert!(matches!(check_model(source, cfg, optimize),
            Outcome::InvariantViolated { name, trace, .. } if name.ends_with("bad") && trace.len() == 2));
    }
}

#[test]
fn a_selected_constructor_keeps_the_original_module_for_helper_slicing() {
    let src = r#"---- MODULE Pick ----
CONSTANT Feature
VARIABLE item
Idle == IF Feature THEN [n |-> 0, detail |-> 0] ELSE [n |-> 0]
Init == item = Idle
Simple == item' = [n |-> 1]
Rich == item' = [item EXCEPT !.detail = 1]
Next == IF Feature THEN Rich ELSE Simple
Spec == Init /\ [][Next]_item
Bad == item.detail = 0
===="#;
    let cfg = "CONSTANT Feature = TRUE\nSPECIFICATION Spec\nINVARIANT Bad";
    for optimize in [false, true] {
        assert!(matches!(check_model(src,cfg,optimize),
           Outcome::InvariantViolated { name,trace,.. } if name.ends_with("bad") && trace.len()==2));
    }
    let invalid = src.replace("n |-> 1", "n |-> Unbound");
    let imp = migrate_str(&invalid, Some(cfg), &MigrateOptions::default());
    assert!(imp.is_err() || !imp.unwrap().typecheck_errors.is_empty());
}
