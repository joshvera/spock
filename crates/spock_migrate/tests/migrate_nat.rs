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
fn filtered_integer_membership_queries_only_its_candidate() {
    // This membership test does not enumerate Nat. Its counterexample
    // is beyond a naive small-domain fallback.
    for optimize in [true, false] {
        let inv = r"11 \notin {n \in Nat : TRUE}";
        let body = format!("Init == x = 0\nNext == UNCHANGED x\nInv == {inv}");
        assert!(matches!(outcome(&body, CFG, optimize), Outcome::InvariantViolated { .. }));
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

#[test]
fn applied_nat_functions_enforce_non_negative_domain_and_refuse_map_ops() {
    // TLC 2.19 raises a domain error (rc=75/76) on every out-of-domain application below.
    let error_cases = [
        "f[n \\in Nat] == n + 1\nInit == x = 0\nNext == UNCHANGED x\nInv == f[-1] = 0",
        "g[n \\in Nat] == IF n <= 0 THEN 1 ELSE g[n - 1]\nInit == x = 0\nNext == UNCHANGED x\nInv == g[-1] = 1",
        "g[n \\in Nat] == IF n <= 0 THEN 1 ELSE g[n - 2]\nInit == x = 0\nNext == UNCHANGED x\nInv == g[1] = 1",
        "h[n \\in Nat] == n - 2\nf[n \\in Nat] == n + 1\nInit == x = 0\nNext == UNCHANGED x\nInv == f[h[0]] = -1",
        "f[n \\in Nat] == n + 1\nInit == x = 0\nNext == IF x = 0 THEN x' = -1 ELSE UNCHANGED x\nInv == f[x] >= 0",
        "Init == x = 0\nNext == UNCHANGED x\nInv == LET g[n \\in Nat] == IF n <= 0 THEN 1 ELSE g[n - 1] IN g[-1] = 1",
        "Init == x = 0\nNext == UNCHANGED x\nInv == LET g[n \\in {k \\in Nat : k > 5}] == IF n <= 6 THEN 1 ELSE g[n - 1] IN g[0] = 1",
    ];
    for optimize in [true, false] {
        for body in error_cases {
            let r = outcome(body, CFG, optimize);
            assert!(
                matches!(r, Outcome::Error { .. }),
                "{body}, optimize={optimize}: expected Error, got {r:?}"
            );
        }
        // Unevaluated operand must stay harmless (TLC 2.19: ok, 1 distinct / 2 generated).
        let uneval = check_report(
            "f[n \\in Nat] == n + 1\nInit == x = 0\nNext == UNCHANGED x\nInv == (FALSE /\\ f[-1] = 0) \\/ (IF x = 0 THEN f[x] = 1 ELSE f[-1] = 0)",
            CFG,
            optimize,
        );
        assert_eq!(uneval.outcome, Outcome::Ok, "optimize={optimize}");
        assert_eq!(uneval.distinct, 1, "optimize={optimize}");
    }

    // Non-application uses of infinite-domain functions and non-recursive filtered Nat functions
    // must be refused at migration.
    for body in [
        "f[n \\in Nat] == n + 1\nInit == x = 0\nNext == UNCHANGED x\nInv == 0 \\in DOMAIN f",
        "f[n \\in Nat] == n + 1\nInit == x = 0\nNext == UNCHANGED x\nInv == [f EXCEPT ![0] = 9][0] = 9",
        "f[n \\in Nat] == n + 1\nInit == x = 0\nNext == UNCHANGED x\nInv == f = f",
        "f[n \\in {k \\in Nat : k > 0}] == n + 1\nInit == x = 0\nNext == UNCHANGED x\nInv == f[0] = 1",
    ] {
        refuses(body, CFG);
    }
}

#[test]
fn configured_nat_is_enforced_in_membership_subsets_records_and_recursive_functions() {
    // 1. Plain membership, subsets, record fields, filters, and Print with configured Nat holes.
    for (definition, setting) in [
        ("", "Nat = {0, 1, 2, 12}"),
        ("", "Nat = {0, 2}"),
        ("Small == {0, 1, 2, 12}", "Nat <- Small"),
        ("Small == 0..3", "Nat <- Small"),
    ] {
        let cfg = format!("{CFG}CONSTANT {setting}\n");
        for optimize in [true, false] {
            for inv in [
                r"x \in Nat",
                r"{x} \subseteq Nat",
                r"{x} \in SUBSET Nat",
                r"[n |-> x] \in [n : Nat]",
                r"x \in {n \in Nat : TRUE}",
                r"x \in Nat \ {0}",
            ] {
                let bad_val = if setting == "Nat = {0, 2}" { 1 } else { 11 };
                let body = format!(
                    "{definition}\nInit == x = {bad_val}\nNext == UNCHANGED x\nInv == {inv}"
                );
                let bad = check_report(&body, &cfg, optimize);
                assert!(
                    matches!(bad.outcome, Outcome::InvariantViolated { .. }),
                    "{setting} / {inv}, optimize={optimize}: got {:?}",
                    bad.outcome
                );
                let good =
                    format!("{definition}\nInit == x = 2\nNext == UNCHANGED x\nInv == {inv}");
                let ok = check_report(&good, &cfg, optimize);
                assert_eq!(ok.outcome, Outcome::Ok, "{setting} / {inv}, optimize={optimize}");
            }
        }
    }

    // 2. Reviewer Blocking Finding 2: recursive Nat functions with configured Nat must enforce
    //    the configured set on every recursive self-call (not just n >= 0).
    for (label, nat_cfg, body) in [
        (
            "contiguous_0_2_overflow",
            "Nat = {0, 1, 2}",
            "g[n \\in Nat] == IF n >= 2 THEN 1 ELSE g[n + 2]\nInit == x = 0\nNext == UNCHANGED x\nInv == g[1] = 1",
        ),
        (
            "hole_0_2_step_to_1",
            "Nat = {0, 2}",
            "g[n \\in Nat] == IF n <= 0 THEN 1 ELSE g[n - 1]\nInit == x = 0\nNext == UNCHANGED x\nInv == g[2] = 1",
        ),
        (
            "offset_1_2_step_to_0",
            "Nat = {1, 2}",
            "g[n \\in Nat] == IF n <= 0 THEN 1 ELSE g[n - 1]\nInit == x = 0\nNext == UNCHANGED x\nInv == g[1] = 1",
        ),
        (
            "named_hole_override",
            "Nat <- Small",
            "Small == {0, 2}\ng[n \\in Nat] == IF n <= 0 THEN 1 ELSE g[n - 1]\nInit == x = 0\nNext == UNCHANGED x\nInv == g[2] = 1",
        ),
    ] {
        let cfg = format!("{CFG}CONSTANT {nat_cfg}\n");
        for optimize in [true, false] {
            let rep = check_report(body, &cfg, optimize);
            assert!(
                matches!(rep.outcome, Outcome::Error { .. }),
                "{label} (optimize={optimize}): expected domain error, got {:?}",
                rep.outcome
            );
        }
    }

    // In-domain recursive calls on configured Nat still pass.
    let in_dom_cfg = format!("{CFG}CONSTANT Nat = {{0, 2}}\n");
    let in_dom_body = "g[n \\in Nat] == IF n <= 0 THEN 1 ELSE g[n - 2] + 1\nInit == x = 0\nNext == UNCHANGED x\nInv == g[2] = 2";
    for optimize in [true, false] {
        let rep = check_report(in_dom_body, &in_dom_cfg, optimize);
        assert_eq!(rep.outcome, Outcome::Ok, "optimize={optimize}");
        assert_eq!(rep.distinct, 1, "optimize={optimize}");
    }

    // Configured Int override must fail closed rather than treating `x \in Int` as unconditionally true.
    let int_cfg = format!("{CFG}CONSTANT Int = {{0, 1}}\n");
    refuses("Init == x = 5\nNext == UNCHANGED x\nInv == x \\in Int", &int_cfg);
}

#[test]
fn typeok_elision_honors_configured_nat_and_int() {
    let typeok_cfg = "INIT Init\nNEXT Next\nINVARIANT TypeOK\nCHECK_DEADLOCK FALSE\n";

    // TypeOK with configured Nat = {0, 2} or Int = {0, 1} must NOT be elided as enforced
    // statically when State's type admits values outside the configured set.
    for (label, setting, body) in [
        (
            "nat_hole_var",
            "CONSTANT Nat = {0, 2}\n",
            "Init == x \\in {0, 1, 2}\nNext == UNCHANGED x\nTypeOK == x \\in Nat",
        ),
        (
            "nat_hole_record",
            "CONSTANT Nat = {0, 2}\n",
            "Init == x = [a |-> 1]\nNext == UNCHANGED x\nTypeOK == x \\in [a : Nat]",
        ),
        (
            "nat_named_hole",
            "CONSTANT Nat <- Small\n",
            "Small == {0, 2}\nInit == x \\in {0, 1, 2}\nNext == UNCHANGED x\nTypeOK == x \\in Nat",
        ),
        (
            "int_cfg_var",
            "CONSTANT Int = {0, 1}\n",
            "Init == x = 5\nNext == UNCHANGED x\nTypeOK == x \\in Int",
        ),
        (
            "nat_empty",
            "CONSTANT Nat = {}\n",
            "Init == x = 0\nNext == UNCHANGED x\nTypeOK == x \\in Nat",
        ),
    ] {
        let cfg = format!("{typeok_cfg}{setting}");
        for optimize in [true, false] {
            let rep = check_report(body, &cfg, optimize);
            assert!(
                matches!(rep.outcome, Outcome::InvariantViolated { .. }),
                "{label} (optimize={optimize}): expected InvariantViolated, got {:?}",
                rep.outcome
            );
        }
    }

    // When all reachable values satisfy the configured set, TypeOK passes with exact distinct count.
    for (label, setting, body, expected_distinct) in [
        (
            "nat_hole_ok",
            "CONSTANT Nat = {0, 2}\n",
            "Init == x \\in {0, 2}\nNext == UNCHANGED x\nTypeOK == x \\in Nat",
            2u64,
        ),
        (
            "nat_contiguous_implied_ok",
            "CONSTANT Nat = {0, 1, 2}\n",
            "Init == x \\in {0, 1, 2}\nNext == UNCHANGED x\nTypeOK == x \\in Nat",
            3u64,
        ),
        (
            "int_cfg_ok",
            "CONSTANT Int = {0, 1}\n",
            "Init == x = 0\nNext == UNCHANGED x\nTypeOK == x \\in Int",
            1u64,
        ),
    ] {
        let cfg = format!("{typeok_cfg}{setting}");
        for optimize in [true, false] {
            let rep = check_report(body, &cfg, optimize);
            assert_eq!(rep.outcome, Outcome::Ok, "{label} (optimize={optimize})");
            assert_eq!(rep.distinct, expected_distinct, "{label} (optimize={optimize})");
        }
    }
}

#[test]
fn finite_nat_membership_uses_the_configured_domain_including_holes() {
    for (definition, setting) in [
        ("", "Nat = {0, 1, 2, 12}"),
        ("Small == {0, 1, 2, 12}", "Nat <- Small"),
        ("Small == 0..3", "Nat <- Small"),
    ] {
        let cfg = format!("{CFG}CONSTANT {setting}\n");
        for optimize in [true, false] {
            for inv in [
                r"x \in Nat",
                r"{x} \subseteq Nat",
                r"{x} \in SUBSET Nat",
                r"[n |-> x] \in [n : Nat]",
                r"x \in {n \in Nat : TRUE}",
                r"x \in Nat \ {0}",
            ] {
                let body =
                    format!("{definition}\nInit == x = 11\nNext == UNCHANGED x\nInv == {inv}");
                assert!(
                    matches!(outcome(&body, &cfg, optimize), Outcome::InvariantViolated { .. }),
                    "{body}, optimize={optimize}"
                );
                let good = body.replace("x = 11", "x = 2");
                assert_eq!(outcome(&good, &cfg, optimize), Outcome::Ok, "{good}");
            }
        }
    }
}

#[test]
fn finite_filters_are_evaluated_even_for_candidates_outside_the_domain() {
    let body = r"Init == x = 11
Next == UNCHANGED x
Inv == x \notin {n \in Nat : 1 \div (x - 11) = 0}";
    for optimize in [true, false] {
        let cfg = format!("{CFG}CONSTANT Nat = {{0,1,2,12}}\n");
        assert!(matches!(outcome(body, &cfg, optimize), Outcome::Error { .. }));
        let negative = body.replace("x = 11", "x = -1").replace("(x - 11)", "(x + 1)");
        assert_eq!(outcome(&negative, CFG, optimize), Outcome::Ok);
    }
}

#[test]
fn configured_integer_carrier_controls_enumeration_and_membership() {
    let cfg = format!("{CFG}CONSTANT Int <- Finite\n");
    let module = r"Finite == DOMAIN_PLACEHOLDER
Init == x \in [1..2 -> Int]
Next == UNCHANGED x
Inv == x[1] \in Int /\ 5 \notin Int";
    for optimize in [true, false] {
        for (carrier, count) in [("-1..1", 9), ("{-1,3}", 4)] {
            let src = module.replace("DOMAIN_PLACEHOLDER", carrier);
            let r = migrate_str(
                &model(&src),
                Some(&cfg),
                &MigrateOptions { optimize, ..Default::default() },
            )
            .unwrap();
            assert!(r.typecheck_errors.is_empty(), "{:?}\n{}", r.typecheck_errors, r.code);
            let p = spock_types::load("bounded.spock", &r.code, None).unwrap();
            let report = check(&p, &Options::exact());
            assert_eq!(report.outcome, Outcome::Ok, "{}", r.code);
            assert_eq!(report.distinct, count);
            assert!(matches!(
                outcome(&src.replace(r"5 \notin Int", r"5 \in Int"), &cfg, optimize),
                Outcome::InvariantViolated { .. }
            ));
        }
    }
}

#[test]
fn an_integer_override_cannot_use_the_carrier_it_replaces() {
    let source = model(
        r"Finite == {n \in Int : n >= 0}
Init == x = 0
Next == UNCHANGED x
Inv == x \in Int",
    );
    let cfg = format!("{CFG}CONSTANT Int <- Finite\n");
    let err = migrate_str(&source, Some(&cfg), &Default::default()).unwrap_err();
    assert!(err.contains("Int <- Finite"), "{err}");
}

#[test]
fn shifted_nat_sets_and_products_check_only_finite_candidates() {
    for optimize in [true, false] {
        for (pred, expected) in [
            (r"{x} \subseteq (Nat \ {1,0})", true),
            (r"{0,x} \subseteq (Nat \ {0})", false),
            (r"-1 \in (Nat \cup {-1})", true),
            (r"-3 \in (Nat \cup {-1,-2})", false),
            (r"<<TRUE,x>> \in BOOLEAN \X Nat", true),
            (r"<<FALSE,x>> \notin {TRUE} \X Nat", true),
            (r"<<x,-1>> \in Nat \X Nat", false),
        ] {
            let body = format!("Init == x = 99\nNext == UNCHANGED x\nInv == {pred}");
            let r = outcome(&body, CFG, optimize);
            assert!(
                matches!(r, Outcome::Ok) && expected
                    || matches!(r, Outcome::InvariantViolated { .. }) && !expected,
                "{pred}: {r:?}"
            );
        }
        let body = r"Init == x = 0
Next == UNCHANGED x
Inv == <<-1,x>> \in Nat \X {1 \div x}";
        assert!(matches!(outcome(body, CFG, optimize), Outcome::Error { .. }));
        let cfg = format!("{CFG}CONSTANT Nat = {{0,2,4}}\n");
        let body = r"Init == x = 3
Next == UNCHANGED x
Inv == x \notin (Nat \cup {-1}) /\ ~({x} \subseteq (Nat \ {0}))";
        assert!(matches!(outcome(body, &cfg, optimize), Outcome::Ok));
    }
}

#[test]
fn lifted_functions_demand_a_natural_key_only_at_application() {
    for optimize in [true, false] {
        for (domain, expr, fails) in [
            ("Nat", "F[-1] = 3", true),
            ("Nat", "F[x - 1] = 3", true),
            ("Nat", "IF x = 0 THEN TRUE ELSE F[-1] = 3", false),
            ("Nat", "F[0] = 3", false),
            ("Int", "F[-1] = 3", false),
        ] {
            let source = format!(
                "F == [i \\in {domain} |-> 3]\nInit == x = 0\nNext == UNCHANGED x\nInv == {expr}"
            );
            let actual = outcome(&source, CFG, optimize);
            if fails {
                assert!(matches!(actual, Outcome::Error { .. }), "{source}: {actual:?}");
            } else {
                assert_eq!(actual, Outcome::Ok, "{source}");
            }
        }
    }
}

#[test]
fn named_nat_domain_cannot_be_replaced_by_an_empty_set() {
    let body = r#"Ballot == Nat
Small == 0..20
Msg == [type : {"a"}, b : {20}]
Init == x = {}
Next == x = {} /\ x' = {[type |-> "a", b |-> 20]}
Inv == \A m \in x : {m.b} \cap Ballot = {}"#;
    refuses(body, CFG);
    for optimize in [true, false] {
        for bound in ["Ballot <- Small", "Nat <- Small", "Nat = {0, 20}"] {
            let cfg = format!("{CFG}CONSTANT {bound}\n");
            assert!(
                matches!(outcome(body, &cfg, optimize), Outcome::InvariantViolated { .. }),
                "{bound}, optimize={optimize}"
            );
        }
        let cfg = format!("{CFG}CONSTANT Nat = {{0, 18}}\n");
        assert!(matches!(outcome(body, &cfg, optimize), Outcome::Ok));
    }
}
