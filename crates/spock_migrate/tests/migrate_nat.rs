//! Nat is an infinite set. Testing a number is different from enumerating the set.
//! Unsupported primes and unbounded choices must never produce placeholder values.
use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

const CFG: &str = "INIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";

fn model(body: &str) -> String {
    format!("---- MODULE Infinite ----\nEXTENDS Integers\nVARIABLE x\n{body}\n====\n")
}

fn refuses(body: &str, cfg: &str) {
    for optimize in [true, false] {
        let r = migrate_str(
            &model(body),
            Some(cfg),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(!r.typecheck_errors.is_empty(), "{body}, optimize={optimize}\n{}", r.code);
    }
}

fn check_report(body: &str, cfg: &str, optimize: bool) -> spock_engine::Report {
    let r =
        migrate_str(&model(body), Some(cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
    assert!(r.typecheck_errors.is_empty(), "{body}: {:?}\n{}", r.typecheck_errors, r.code);
    let p = spock_types::load("nat.spock", &r.code, None).unwrap();
    let report = check(&p, &Options { workers: 1, ..Options::exact() });
    assert!(report.unchecked.is_empty());
    report
}

fn outcome(body: &str, cfg: &str, optimize: bool) -> Outcome {
    check_report(body, cfg, optimize).outcome
}

#[test]
fn nonenumerable_domains_cannot_return_a_verdict() {
    for inv in [
        r"\A n \in Nat : n <= 10",
        r"11 \notin {n : n \in Nat}",
        r"11 \notin DOMAIN [n \in Nat |-> n]",
        r"LET B == Nat IN 11 \notin B",
    ] {
        refuses(&format!("Init == x = 0\nNext == UNCHANGED x\nInv == {inv}"), CFG);
    }
    refuses("Init == x = 0\nNext == \\E n \\in Nat : n = 11 /\\ x' = n\nInv == x = 0", CFG);
}

#[test]
fn filtered_nat_membership_checks_the_candidate_pointwise() {
    for optimize in [true, false] {
        let violated = check_report(
            r"Init == x = 0
Next == UNCHANGED x
Inv == 11 \notin {n \in Nat : TRUE}",
            CFG,
            optimize,
        );
        assert!(
            matches!(violated.outcome, Outcome::InvariantViolated { .. }),
            "11 \\notin {{n \\in Nat : TRUE}}, optimize={optimize}: {:?}",
            violated.outcome
        );
        for inv in [r"11 \in {n \in Nat : TRUE}", r"-1 \notin {n \in Nat : TRUE}"] {
            let report = check_report(
                &format!("Init == x = 0\nNext == UNCHANGED x\nInv == {inv}"),
                CFG,
                optimize,
            );
            assert_eq!(report.outcome, Outcome::Ok, "{inv}, optimize={optimize}");
            assert_eq!(report.distinct, 1, "{inv}, optimize={optimize}");
        }
    }
}

#[test]
fn record_fields_cannot_drop_large_members() {
    for defs in [
        r#"Ballot == Nat \ {0}
Msg == [type : {"a"}, k : {0}, b : Ballot]"#,
        r#"Msg == [type : {"a"}, k : {0}, b : {n \in Nat : n > 5}]"#,
        r#"Msg == [type : {"a"}, k : {0}, b : Nat \cup {-1}]"#,
        r#"Rec(S) == [type : {"a"}, k : {0}, b : S]
Msg == Rec(Nat)"#,
        r#"Msg == LET B == Nat IN [type : {"a"}, k : {0}, b : B]"#,
    ] {
        for inv in [r"~(x \subseteq Msg)", r"x \cap Msg = {}"] {
            let body = format!(
                r#"{defs}
Init == x = {{}}
Next == x = {{}} /\ x' = {{[type |-> "a", k |-> 0, b |-> 20]}}
Inv == x # {{}} => {inv}"#
            );
            for optimize in [true, false] {
                let r = migrate_str(
                    &model(&body),
                    Some(CFG),
                    &MigrateOptions { optimize, ..Default::default() },
                )
                .unwrap();
                if r.typecheck_errors.is_empty() {
                    assert!(
                        matches!(outcome(&body, CFG, optimize), Outcome::InvariantViolated { .. }),
                        "{body}, optimize={optimize}"
                    );
                }
            }
        }
    }
}

#[test]
fn nat_membership_checks_the_actual_integer() {
    for optimize in [true, false] {
        for (n, pass) in [(11, true), (-1, false), (0, false), (1, false)] {
            let b = format!("Init == x = {n}\nNext == UNCHANGED x\nInv == x \\in Nat \\ {{0,1}}");
            let result = outcome(&b, CFG, optimize);
            assert!(
                matches!(result, Outcome::Ok) && pass
                    || matches!(result, Outcome::InvariantViolated { .. }) && !pass,
                "{n}: {result:?}"
            );
        }
        let b = "MCNat == 0..3\nInit == x = 4\nNext == UNCHANGED x\nInv == x \\in Nat";
        assert!(matches!(
            outcome(b, &format!("{CFG}CONSTANT Nat <- MCNat\n"), optimize),
            Outcome::InvariantViolated { .. }
        ));
    }
}

#[test]
fn configured_expression_keeps_its_actual_value() {
    for optimize in [true, false] {
        let r = outcome(
            "CONSTANT C\nMCVal == IF TRUE THEN 12 ELSE 0\nInit == x = C\nNext == UNCHANGED x\nInv == x = 0",
            &format!("{CFG}CONSTANT C <- MCVal\n"),
            optimize,
        );
        assert!(matches!(r, Outcome::InvariantViolated { .. }));
    }
}

#[test]
fn unsupported_prime_is_not_false() {
    refuses(
        "CONSTANT C\nInit == x = FALSE\nNext == x' = C'\nInv == ~x",
        &format!("{CFG}CONSTANT C = TRUE\n"),
    );
}

#[test]
fn unsupported_choose_has_no_fabricated_domain() {
    refuses("Init == x = 1\nNext == UNCHANGED x\nInv == x = (CHOOSE y : y = 1)", CFG);
}
#[test]
fn negative_membership_and_configured_domains() {
    for optimize in [true, false] {
        for (n, ok) in [(-1, true), (11, false)] {
            let b = format!("Init == x = {n}\nNext == UNCHANGED x\nInv == x \\notin Nat");
            let r = outcome(&b, CFG, optimize);
            assert!(
                matches!(r, Outcome::Ok) && ok
                    || matches!(r, Outcome::InvariantViolated { .. }) && !ok,
                "{n}: {r:?}"
            );
        }
        let b = r"MCNat == 0..3
Init == x = 11
Next == UNCHANGED x
Inv == x \notin Nat /\ (\A n \in Nat : n <= 3)";
        assert_eq!(outcome(b, &format!("{CFG}CONSTANT Nat <- MCNat\n"), optimize), Outcome::Ok);
        let b = r"ASSUME 11 \in Nat \ {0,1}
Init == x = 11
Next == UNCHANGED x
Inv == x \in Nat /\ x \notin Nat \ {11}";
        assert_eq!(outcome(b, CFG, optimize), Outcome::Ok);
    }
}
