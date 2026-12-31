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

#[test]
fn constant_operators_do_not_evaluate_their_arguments() {
    let src = r#"---- MODULE Demand ----
EXTENDS Integers, Sequences
VARIABLE x
Skip(a) == TRUE
Init == x = 0
Next == x' = x
Inv == Skip(<<1>>[x + 2])
===="#;
    for optimize in [true, false] {
        for (body, valid) in [("TRUE", true), ("a = 0", false)] {
            let module = src.replace("== TRUE", &format!("== {body}"));
            let cfg = "INIT Init\nNEXT Next\nINVARIANT Inv\n";
            let out =
                migrate_str(&module, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let program = spock_types::load("skip.spock", &out.code, None).unwrap();
            match check(&program, &Options::exact()).outcome {
                Outcome::Ok if valid => (),
                Outcome::Error { .. } if !valid => (),
                other => panic!("unexpected result for {body}: {other:?}"),
            }
        }
    }
}

#[test]
fn names_in_unused_arguments_must_still_be_declared() {
    let src = r#"---- MODULE Unknown ----
Skip(a) == TRUE
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == Skip(Missing)
===="#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Inv\n";
    let result = migrate_str(src, Some(cfg), &MigrateOptions::default());
    assert!(result.is_err() || !result.unwrap().typecheck_errors.is_empty());
}
