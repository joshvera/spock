use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn check_expr(expr: &str, error: bool) {
    for optimize in [true, false] {
        let src = format!(
            r#"
---- MODULE Arithmetic ----
EXTENDS Integers, TLC
VARIABLE x
Records == [a:1..3, b:{{TRUE,FALSE}}]
Init == x = 0
Next == x' = 1 - x
Safe == {expr}
====
"#
        );
        let opts = MigrateOptions { optimize, ..Default::default() };
        let migrated =
            migrate_str(&src, Some("INIT Init\nNEXT Next\nINVARIANT Safe"), &opts).unwrap();
        assert!(
            migrated.typecheck_errors.is_empty(),
            "{expr}: {:?}\n{}",
            migrated.typecheck_errors,
            migrated.code
        );
        let program = spock_types::load("arithmetic.spock", &migrated.code, None).unwrap();
        let report = check(&program, &Options::exact());
        if error {
            assert!(
                matches!(report.outcome, Outcome::Error { .. }),
                "{expr}: {:?}\n{}",
                report.outcome,
                migrated.code
            );
        } else {
            assert_eq!(report.outcome, Outcome::Ok, "{expr}\n{}", migrated.code);
            assert_eq!(report.distinct, 2);
            assert!(report.unchecked.is_empty());
        }
    }
}

#[test]
fn invalid_arithmetic_fails_only_if_evaluated() {
    for value in ["2 ^ (x - 1)", "x ^ x", "1 % (2 * x - 1)", "5 % x", r"5 \div x"] {
        check_expr(&format!("PrintT({value})"), true);
        check_expr(&format!(r"x = 0 \/ PrintT({value})"), false);
    }
}

#[test]
fn signed_division_and_modulus_match_tlc() {
    for expr in [
        r"4 \div (-3) = -2",
        r"(-4) \div (-3) = 1",
        r"(-4) \div 3 = -2",
        r"6 \div (-3) = -2",
        r"(-4) % 3 = 2",
        r"-(x - 2) = 2 - x",
        r"(1 % 9223372036854775807) = 1",
    ] {
        check_expr(expr, false);
    }
}

#[test]
fn powers_are_exact_beyond_tlc_integer_width() {
    for expr in
        ["2 ^ 31 = 2147483648", "1 ^ 1000000 = 1", "(-3) ^ 3 = -27", "2 ^ x = x + 1", "0 ^ 1 = 0"]
    {
        check_expr(expr, false);
    }
}

#[test]
fn integer_comparisons_and_record_fields_check_their_value_types_on_demand() {
    for comparison in [
        r#""a" < "b""#,
        r#"[a |-> "q"] \in [a:Nat]"#,
        r#"[b |-> 1, a |-> TRUE] \in [a:1..3,b:{TRUE,FALSE}]"#,
        r#"[b |-> 1, a |-> TRUE] \in Records"#,
        r#"[a |-> 1 \div x] \in [a:Int]"#,
    ] {
        check_expr(&format!("PrintT({comparison})"), true);
        check_expr(&format!(r"x >= 0 \/ PrintT({comparison})"), false);
    }
    for comparison in [
        r#"[a |-> x + 1, b |-> TRUE] \in Records"#,
        r#"[a |-> x - 2] \notin [a:Nat]"#,
        r#"[a |-> "q"] \notin [b:Nat]"#,
        r#"[a |-> 2, b |-> "q"] \notin [b:Nat,a:0..1]"#,
    ] {
        check_expr(comparison, false);
    }
}

#[test]
fn small_positive_literal_moduli_need_no_dynamic_domain_check() {
    let src = "---- MODULE Literal ----\nEXTENDS Integers\nVARIABLE x\nInit == x = -1\nNext == x' = x % 6\nGood == x = -1 \\/ x = 5\n====\n";
    let m = spock_migrate::migrate_str(
        src,
        Some("INIT Init\nNEXT Next\nINVARIANT Good\n"),
        &Default::default(),
    )
    .unwrap();
    assert!(!m.code.contains("_positive_modulus"), "{}", m.code);
    let p = spock_types::load("literal.spock", &m.code, None).unwrap();
    let r = spock_engine::check(&p, &spock_engine::Options::exact());
    assert_eq!(r.outcome, spock_engine::Outcome::Ok);
    assert_eq!(r.distinct, 2);
}

#[test]
fn nat_differences_test_members_without_enumerating_nat() {
    for predicate in [
        r"x + 2 \in Nat \ {0,1}",
        r"x \notin Nat \ {0,1}",
        r"x \in Nat \ {}",
        r"x - 2 \notin Nat",
        r"x - 2 \notin Nat \ {0,2}",
        r"x + 2 \in Nat \ {0,1,1,5}",
        r"x \notin Nat \ {2,x}",
        r"x + 1 \in Nat \ {x}",
        r"x + 3 \in Nat \ (0..2)",
    ] {
        check_expr(predicate, false);
    }
}

#[test]
fn nat_differences_preserve_demanded_errors() {
    for expr in [r"(1 \div x) \in Nat \ {0,1}", r"(x-2) \in Nat \ {1 \div x}"] {
        check_expr(expr, true);
        check_expr(&format!(r"x = 0 \/ ({expr}) \/ x = 1"), false);
    }
}

#[test]
fn nat_membership_respects_a_finite_cfg_override() {
    let source = r#"---- MODULE Limited ----
EXTENDS Integers
VARIABLE x
Limit == 0..2
Init == x = 3
Next == UNCHANGED x
Inv == x \notin Nat /\ x \notin Nat \ {0,1} /\ 2 \in Nat \ {0,1}
====
"#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Inv\nCONSTANT Nat <- Limit\n";
    for optimize in [false, true] {
        let m = migrate_str(source, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        let p = spock_types::load("limited.spock", &m.code, None).unwrap();
        let r = check(&p, &Options::exact());
        assert_eq!(r.outcome, Outcome::Ok, "{}", m.code);
        assert!(r.unchecked.is_empty());
    }
}
