use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn run(init: &str, expected: fn(&Outcome) -> bool) {
    let module = format!(
        r#"---- MODULE Project ----
EXTENDS Integers
a <: b == a
Last(a, b) == b
VARIABLE x
Init == x = {init}
Next == UNCHANGED x
Seen == x = 2
===="#
    );
    for optimize in [true, false] {
        let cfg = "INIT Init\nNEXT Next\nINVARIANT Seen\nCHECK_DEADLOCK FALSE\n";
        let out =
            migrate_str(&module, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        let p = spock_types::load("project.spock", &out.code, None).unwrap();
        let r = check(&p, &Options::exact());
        assert!(r.unchecked.is_empty());
        assert!(expected(&r.outcome), "{r:?}\n{}", out.code);
    }
}

#[test]
fn projection_ignores_only_unused_arguments() {
    run("2 <: {STRING}", |o| matches!(o, Outcome::Ok));
    run("Last(1 \\div 0, 2)", |o| matches!(o, Outcome::Ok));
    run("Last(2, 1 \\div 0)", |o| matches!(o, Outcome::Error { .. }));
    run("Last(2, 1 + 2) * 2 - 4", |o| matches!(o, Outcome::Ok));
}

#[test]
fn annotated_empty_set_reaches_the_full_set() {
    let src = r#"---- MODULE SetAdd ----
EXTENDS FiniteSets
a <: b == a
VARIABLE set
Values == {"v0", "v1", "v2"}
Init == set = {} <: {STRING}
Next == \E x \in (Values \ set) : set' = set \union {x}
Inv == set /= Values
===="#;
    let out =
        migrate_str(src, Some("INIT Init\nNEXT Next\nINVARIANT Inv\n"), &MigrateOptions::default())
            .unwrap();
    assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
    let p = spock_types::load("set.spock", &out.code, None).unwrap();
    let report = check(&p, &Options::exact());
    assert_eq!(report.distinct, 8);
    assert!(matches!(report.outcome,Outcome::InvariantViolated { trace,.. } if trace.len()==4));
}
