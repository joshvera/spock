use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

const SPEC: &str = r#"---- MODULE ModeTest ----
CONSTANT Mode
VARIABLE item
Extended == Mode = "extended"
Idle == IF Extended THEN [on |-> FALSE, plan |-> 0] ELSE [on |-> FALSE]
Init == item = Idle
Next == item' = [item EXCEPT !.on = TRUE]
Bad == ~item.on
===="#;

#[test]
fn model_flags_select_the_record_layout_and_pin_it() {
    for optimize in [true, false] {
        for (mode, check_plan) in [("extended", true), ("basic", false)] {
            let cfg = format!("CONSTANT Mode = \"{mode}\"\nINIT Init\nNEXT Next\nINVARIANT Bad\n");
            let result =
                migrate_str(SPEC, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(
                result.typecheck_errors.is_empty(),
                "{:?}\n{}",
                result.typecheck_errors,
                result.code
            );
            assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
            assert_eq!(result.code.contains("plan: Int"), check_plan);
            let run = |src: &str| {
                let p = spock_types::load("model.spock", src, None).unwrap();
                check(&p, &Options { workers: 1, ..Options::exact() })
            };
            let r = run(&result.code);
            assert!(
                matches!(r.outcome, Outcome::InvariantViolated { trace, .. } if trace.len() == 2)
            );
            let other = if check_plan { "basic" } else { "extended" };
            let changed = result
                .code
                .replace(&format!("const MODE = \"{mode}\""), &format!("const MODE = \"{other}\""));
            assert!(matches!(run(&changed).outcome, Outcome::AssumptionViolated { .. }));
        }
    }
}

#[test]
fn an_undeclared_name_in_the_inactive_layout_still_fails_import() {
    let cfg = "CONSTANT Mode = \"extended\"\nINIT Init\nNEXT Next\nINVARIANT Bad\n";
    let source = SPEC.replace("ELSE [on |-> FALSE]", "ELSE [on |-> Missing]");
    let result = migrate_str(&source, Some(cfg), &MigrateOptions::default());
    assert!(result.is_err() || !result.unwrap().typecheck_errors.is_empty());
}
