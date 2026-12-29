use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn a_difference_excludes_every_operand_of_a_nested_union() {
    // CutCOW2's CopyStart guard must exclude chunks still being saved.
    let tla = r#"
---- MODULE CopyGuard ----
VARIABLE started
Init == started = FALSE
Next == \/ /\ 1 \in {1,2} \ ({2} \cup {3} \cup {SAVING})
           /\ started' = TRUE
        \/ started' = started
NotStarted == ~started
====
"#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT NotStarted\n";
    for optimize in [false, true] {
        let check_copy = |saving: &str| {
            let opts = MigrateOptions { optimize, ..Default::default() };
            let m = migrate_str(&tla.replace("SAVING", saving), Some(cfg), &opts).unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            let program = spock_types::load("copy.spock", &m.code, None).unwrap();
            let report = check(&program, &Options::exact());
            assert!(report.unchecked.is_empty());
            report.outcome
        };
        assert_eq!(check_copy("1"), Outcome::Ok);
        assert!(matches!(
            check_copy("2"), Outcome::InvariantViolated { trace, .. } if trace.len() == 2
        ));
    }
}
