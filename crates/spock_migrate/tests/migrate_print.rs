//! TLC evaluates the printed value even if the result is constant.
use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn printing_invalid_primitive_membership_cannot_produce_a_clean_model() {
    for (value, set) in [(r#""a""#, "Int"), ("1", "STRING"), (r#""a""#, "Nat")] {
        let tla = format!(
            r#"---- MODULE Logging ----
EXTENDS TLC, Integers
VARIABLE x
Init == x = {value} /\ Print(x \in {set}, TRUE)
Next == x' = x
===="#
        );
        let result = migrate_str(&tla, Some("INIT Init\nNEXT Next\n"), &MigrateOptions::default());
        let result = result.expect("parse valid TLC module");
        assert!(!result.typecheck_errors.is_empty(), "{tla}\n{}", result.code);
        assert!(spock_types::load("logging.spock", &result.code, None).is_err());
    }
}

fn run(definitions: &str) -> Outcome {
    let tla = format!(
        "---- MODULE Logging ----\nEXTENDS TLC, Integers\nVARIABLE x\nInit == x = 0\nNext == UNCHANGED x\n{definitions}\n===="
    );
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Safe\nCHECK_DEADLOCK FALSE\n";
    let result = migrate_str(&tla, Some(cfg), &MigrateOptions::default()).unwrap();
    let program = spock_types::load("logging.spock", &result.code, None)
        .unwrap_or_else(|d| panic!("{d:?}\n{}", result.code));
    check(&program, &Options { workers: 1, ..Options::exact() }).outcome
}

#[test]
fn demanded_print_arguments_are_evaluated() {
    for defs in [
        r"Safe == Print(1 \div x, TRUE)",
        r"Safe == PrintT(1 \div x)",
        r"Safe == Print((1 \div x) \in Int, TRUE)",
        "Log(y) == Print(<<y>>, TRUE)\nSafe == Log(1 \\div x)",
    ] {
        let outcome = run(defs);
        assert!(
            matches!(&outcome, Outcome::Error { message, .. } if message.contains("zero")),
            "{defs}: {outcome:?}"
        );
    }
}

#[test]
fn print_preserves_short_circuiting_and_returns_the_second_argument() {
    assert_eq!(run(r"Safe == x = 0 \/ Print(1 \div x, FALSE)"), Outcome::Ok);
    assert_eq!(run(r"Safe == Print(IF x = 0 THEN 1 ELSE 1 \div x, TRUE)"), Outcome::Ok);
    assert!(matches!(run("Safe == Print(x, x # 0)"), Outcome::InvariantViolated { .. }));
}

#[test]
fn print_refuses_values_that_would_be_replaced_with_placeholders() {
    for arg in ["Nat", r#"Assert(FALSE, "error")"#] {
        let tla = format!(
            "---- MODULE Logging ----\nEXTENDS TLC, Integers\nVARIABLE x\nInit == x = 0 /\\ Print({arg}, TRUE)\nNext == UNCHANGED x\n===="
        );
        let result =
            migrate_str(&tla, Some("INIT Init\nNEXT Next\n"), &MigrateOptions::default()).unwrap();
        assert!(result.typecheck_errors.iter().any(|e| e.contains("Print")), "{arg}: {result:?}");
        assert!(spock_types::load("logging.spock", &result.code, None).is_err());
    }
}

#[test]
fn helpers_preserve_demand_at_the_call_site() {
    for defs in [
        "Log(v) == PrintT(v)\nSafe == Log((1 \\div x) \\in Int)",
        "Log(v) == Print(v, TRUE)\nOuter(v) == Log(v)\nSafe == Outer((1 \\div x) \\in Int)",
        "Bad == (1 \\div x) \\in Int\nSafe == Print(Bad, TRUE)",
        "Bad(v) == (1 \\div v) \\in Int\nSafe == Print(Bad(x), TRUE)",
    ] {
        let outcome = run(defs);
        assert!(
            matches!(&outcome, Outcome::Error { message, .. } if message.contains("zero")),
            "{defs}: {outcome:?}"
        );
    }
    assert_eq!(
        run("Log(c, v) == IF c THEN Print(v, TRUE) ELSE TRUE\nSafe == Log(x > 0, 1 \\div x)"),
        Outcome::Ok
    );
}

#[test]
fn a_printed_helper_uses_the_configured_definition() {
    let tla = r#"---- MODULE Logging ----
EXTENDS TLC, Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Value == 1
Replacement == 1 \div x
Safe == Print(Value, TRUE)
===="#;
    let cfg = "INIT Init\nNEXT Next\nCONSTANT Value <- Replacement\nINVARIANT Safe\n";
    let result = migrate_str(tla, Some(cfg), &MigrateOptions::default()).unwrap();
    let program = spock_types::load("logging.spock", &result.code, None)
        .unwrap_or_else(|d| panic!("{d:?}\n{}", result.code));
    let report = check(&program, &Options { workers: 1, ..Options::exact() });
    assert!(
        matches!(&report.outcome, Outcome::Error { message, .. } if message.contains("zero")),
        "{report:?}\n{}",
        result.code
    );
}

#[test]
fn pure_recursive_helper_inside_print_emits_call_while_unsafe_recursive_helper_is_refused() {
    let ok_tla = r#"---- MODULE RecPrint ----
EXTENDS Integers, FiniteSets, TLC
VARIABLE x
RECURSIVE Sum(_)
Sum(S) == IF S = {} THEN 0 ELSE LET m == CHOOSE m \in S : \A n \in S : m <= n IN m + Sum(S \ {m})
Init == x = 0
Next == UNCHANGED x
Safe == PrintT(<<x, Sum({1, 2, 3})>>)
===="#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Safe\nCHECK_DEADLOCK FALSE\n";
    let res = migrate_str(ok_tla, Some(cfg), &MigrateOptions::default()).unwrap();
    assert!(res.typecheck_errors.is_empty(), "{:?}\n{}", res.typecheck_errors, res.code);
    let program = spock_types::load("rec_print.spock", &res.code, None).unwrap();
    let report = check(&program, &Options { workers: 1, ..Options::exact() });
    assert_eq!(report.outcome, Outcome::Ok);
    assert_eq!(report.distinct, 1);

    let bad_tla = r#"---- MODULE BadRecPrint ----
EXTENDS Integers, TLC
VARIABLE x
RECURSIVE Bad(_)
Bad(n) == IF n <= 0 THEN (1 \div n) \in Int ELSE Bad(n - 1)
Init == x = 0
Next == UNCHANGED x
Safe == PrintT(Bad(x))
===="#;
    let bad = migrate_str(bad_tla, Some(cfg), &MigrateOptions::default()).unwrap();
    assert!(!bad.typecheck_errors.is_empty(), "{}", bad.code);
}
