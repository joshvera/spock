use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn a_wrapped_projection_keeps_both_tuple_operands_at_the_same_arity() {
    // Only the hidden variable changes. The line length makes the formatter
    // wrap the right operand of the projection comparison in MCParReach.
    let tla = r#"
---- MODULE Project ----
EXTENDS Integers
VARIABLES coordinatorCounter, b, c, other
Init == coordinatorCounter = 0 /\ b = 0 /\ c = 0 /\ other = 0
Next == other' = 1 - other /\ UNCHANGED <<coordinatorCounter,b,c>>
Spec == Init /\ [][Next]_<<coordinatorCounter,b,c,other>>
View == <<coordinatorCounter,b,c>>
Prop == <>[][FALSE]_View
====
"#;
    for optimize in [false, true] {
        let migrated = migrate_str(
            tla,
            Some("SPECIFICATION Spec\nPROPERTY Prop\n"),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(migrated.typecheck_errors.is_empty(), "{}", migrated.code);
        let program = spock_types::load("project.spock", &migrated.code, None).unwrap();
        let report = check(&program, &Options::exact());
        assert_eq!(report.outcome, Outcome::Ok, "{}", migrated.code);
        assert_eq!(report.distinct, 2);
        assert!(report.unchecked.is_empty());
    }
}
