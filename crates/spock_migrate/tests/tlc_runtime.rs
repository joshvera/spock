use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn runtime_values_and_infinite_domains_are_not_constants() {
    for (rhs, reason) in [
        ("RandomElement(0..1)", "RandomElement"),
        ("TLCGet(1)", "TLCGet"),
        (r#"TLCGet("config").depth"#, "TLCGet"),
        ("IF TLCSet(0,1) THEN 1 ELSE 0", "TLCSet"),
        ("CHOOSE i \\in Nat : i > 10", "Nat"),
    ] {
        let src = format!(
            r#"
---- MODULE Independent ----
EXTENDS Integers, TLC
VARIABLES x, y
Init == x = 0 /\ y = 0
Next == x' = {rhs} /\ y' = {rhs}
Together == x = y
====
"#
        );
        for optimize in [true, false] {
            let opts = MigrateOptions { optimize, ..Default::default() };
            let result =
                migrate_str(&src, Some("INIT Init\nNEXT Next\nINVARIANT Together\n"), &opts)
                    .unwrap();
            assert!(
                result.typecheck_errors.iter().any(|e| e.contains(reason)),
                "{rhs}: {:?}\n{}",
                result.typecheck_errors,
                result.code
            );
            assert!(spock_types::load("independent.spock", &result.code, None).is_err());
        }
    }
}

#[test]
fn print_evaluates_its_message_only_when_demanded() {
    use spock_engine::{Options, Outcome, check};
    for call in [r"PrintT(1 \div x)", r"Print(1 \div x, TRUE)", r"Log(1 \div x)"] {
        for optimize in [true, false] {
            for guarded in [false, true] {
                let guard = if guarded { "x = 0 \\/ " } else { "" };
                let src = format!(
                    r#"
---- MODULE Observe ----
EXTENDS Integers, TLC
VARIABLE x
Init == x = 0
Next == x' = 1 - x
Log(a) == Print(a, TRUE)
Safe == {guard}{call}
====
"#
                );
                let opts = MigrateOptions { optimize, ..Default::default() };
                let result =
                    migrate_str(&src, Some("INIT Init\nNEXT Next\nINVARIANT Safe\n"), &opts)
                        .unwrap();
                assert!(
                    result.typecheck_errors.is_empty(),
                    "{:?}\n{}",
                    result.typecheck_errors,
                    result.code
                );
                let program = spock_types::load("observe.spock", &result.code, None).unwrap();
                let report = check(&program, &Options::exact());
                if guarded {
                    assert_eq!(report.outcome, Outcome::Ok, "{}", result.code);
                } else {
                    assert!(
                        matches!(report.outcome, Outcome::Error { .. }),
                        "{:?}\n{}",
                        report.outcome,
                        result.code
                    );
                }
            }
        }
    }
}

#[test]
fn integer_membership_demands_its_operand() {
    use spock_engine::{Options, Outcome, check};
    for (test, error) in
        [(r"(1 \div x) \in Int", true), (r"{1 \div x} \subseteq Int", true), (r"x \in Int", false)]
    {
        let src = format!(
            r#"
---- MODULE Numbers ----
EXTENDS Integers, TLC
VARIABLE x
Init == x = 0
Next == x' = x
Valid == Print({test}, TRUE)
====
"#
        );
        let res =
            migrate_str(&src, Some("INIT Init\nNEXT Next\nINVARIANT Valid\n"), &Default::default())
                .unwrap();
        assert!(res.typecheck_errors.is_empty(), "{:?}\n{}", res.typecheck_errors, res.code);
        let program = spock_types::load("nums.spock", &res.code, None).unwrap();
        let report = check(&program, &Options::exact());
        if error {
            assert!(
                matches!(report.outcome, Outcome::Error { .. }),
                "{:?}\n{}",
                report.outcome,
                res.code
            );
        } else {
            assert_eq!(report.outcome, Outcome::Ok);
        }
    }
    let bad = r#"
---- MODULE Strings ----
EXTENDS Integers, TLC
VARIABLE x
Init == x = "a" /\ Print(x \in Int, TRUE)
Next == x' = x
====
"#;
    let result = migrate_str(bad, Some("INIT Init\nNEXT Next\n"), &Default::default()).unwrap();
    assert!(!result.typecheck_errors.is_empty(), "{}", result.code);
}

#[test]
fn local_min_and_max_can_return_sets() {
    for op in ["Min", "Max"] {
        let src = format!(
            r#"
---- MODULE Local ----
EXTENDS Integers
VARIABLE x
{op}(s) == {{i \in s : i > 0}}
Init == x = 2
Next == x' = x
Valid == {op}({{0,x}}) = {{x}}
====
"#
        );
        let result =
            migrate_str(&src, Some("INIT Init\nNEXT Next\nINVARIANT Valid\n"), &Default::default())
                .unwrap();
        assert!(
            result.typecheck_errors.is_empty(),
            "{:?}\n{}",
            result.typecheck_errors,
            result.code
        );
        let program = spock_types::load("local.spock", &result.code, None).unwrap();
        assert_eq!(
            spock_engine::check(&program, &spock_engine::Options::exact()).outcome,
            spock_engine::Outcome::Ok
        );
    }
}
