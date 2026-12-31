use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn model(inv: &str) -> String {
    format!(
        r#"---- MODULE Decimal ----
EXTENDS Integers, TLC, FiniteSets, Sequences
VARIABLE x
Init == x = 0
Next == x' = 1 - x
Label(n) == "agent-" \o ToString(n)
Inv == {inv}
===="#
    )
}

fn run(inv: &str, ok: bool) {
    for optimize in [true, false] {
        let out = migrate_str(
            &model(inv),
            Some("INIT Init NEXT Next INVARIANT Inv"),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        let p = spock_types::load("decimal.spock", &out.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, ..Options::exact() });
        if ok {
            assert_eq!(r.outcome, Outcome::Ok, "{inv}\n{}", out.code);
            assert_eq!(r.distinct, 2);
        } else {
            assert!(
                matches!(r.outcome, Outcome::InvariantViolated { .. }),
                "{:?}\n{}",
                r.outcome,
                out.code
            );
        }
    }
}

#[test]
fn converted_values_are_distinct_state_data() {
    run(
        r#"Cardinality({Label(i) : i \in 1..12}) = 12 /\ Label(x) \in {"agent-0","agent-1"}"#,
        true,
    );
    run(r#"ToString(x) = ToString(0)"#, false);
    run(
        r#"ToString(-12340) = "-12340" /\ ToString(9223372036854775807) = "9223372036854775807" /\ ToString(-9223372036854775807 - 1) = "-9223372036854775808""#,
        true,
    );
    run(r#"ToString(TRUE) = "TRUE" /\ ToString(FALSE) = "FALSE""#, true);
}

#[test]
fn unsupported_renderings_never_collapse_to_empty_text() {
    let out = migrate_str(
        &model(r#"ToString({1,2}) = """#),
        Some("INIT Init NEXT Next INVARIANT Inv"),
        &MigrateOptions::default(),
    )
    .unwrap();
    assert!(!out.typecheck_errors.is_empty(), "{}", out.code);
}

#[test]
fn printed_renderings_still_demand_their_inputs() {
    let src = model(r#"Print("id:" \o ToString(1 \div (1-x)), TRUE)"#);
    let out =
        migrate_str(&src, Some("INIT Init NEXT Next INVARIANT Inv"), &MigrateOptions::default())
            .unwrap();
    assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
    let p = spock_types::load("print.spock", &out.code, None).unwrap();
    let report = check(&p, &Options { workers: 1, ..Options::exact() });
    assert!(
        matches!(&report.outcome, Outcome::Error {message,..} if message.contains("zero")),
        "{:?}\n{}",
        report.outcome,
        out.code
    );
}

#[test]
fn tostring_values_inside_print_conditions_helpers_let_and_recursion() {
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";

    // Reviewer Blocking Finding 3: ToString inside Print condition, recursive helper, LET, and helper op.
    for tla in [
        // 1. Recursive helper inside PrintT
        r#"---- MODULE RecToStr ----
EXTENDS Integers, TLC
VARIABLE x
RECURSIVE Rec(_)
Rec(n) == IF n <= 0 THEN (IF ToString(1) = "1" THEN 1 \div n ELSE 1) ELSE Rec(n - 1)
Init == x = 0
Next == UNCHANGED x
Inv == PrintT(Rec(x))
===="#,
        // 2. Non-recursive ToString in Print condition
        r#"---- MODULE CondToStr ----
EXTENDS Integers, TLC
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == PrintT(IF ToString(1) = "1" THEN 1 \div x ELSE 1)
===="#,
        // 3. Outside Print condition
        r#"---- MODULE OutToStr ----
EXTENDS Integers, TLC
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == IF ToString(1) = "1" THEN 1 \div x = 0 ELSE TRUE
===="#,
        // 4. Through LET inside PrintT
        r#"---- MODULE LetToStr ----
EXTENDS Integers, TLC
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == PrintT(LET s == ToString(1) IN IF s = "1" THEN 1 \div x ELSE 1)
===="#,
        // 5. Through helper operator inside PrintT
        r#"---- MODULE HelperToStr ----
EXTENDS Integers, TLC
VARIABLE x
H(v) == ToString(v)
Init == x = 0
Next == UNCHANGED x
Inv == PrintT(IF H(1) = "1" THEN 1 \div x ELSE 1)
===="#,
    ] {
        for optimize in [true, false] {
            let out =
                migrate_str(tla, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let p = spock_types::load("tostr.spock", &out.code, None).unwrap();
            let rep = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(
                matches!(&rep.outcome, Outcome::Error { message, .. } if message.contains("zero")),
                "optimize={optimize}: {:?}\n{}",
                rep.outcome,
                out.code
            );
        }
    }

    // Recursive helper returning ToString(1) = "1" must pass (not false violation).
    let ok_tla = r#"---- MODULE RecToStrOk ----
EXTENDS Integers, TLC
VARIABLE x
RECURSIVE Rec(_)
Rec(n) == IF n <= 0 THEN (ToString(1) = "1") ELSE Rec(n - 1)
Init == x = 0
Next == UNCHANGED x
Inv == PrintT(Rec(x)) /\ Rec(x)
===="#;
    let out = migrate_str(ok_tla, Some(cfg), &MigrateOptions::default()).unwrap();
    assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
    let p = spock_types::load("rec_tostr_ok.spock", &out.code, None).unwrap();
    let rep = check(&p, &Options { workers: 1, ..Options::exact() });
    assert_eq!(rep.outcome, Outcome::Ok);
    assert_eq!(rep.distinct, 1);

    // Strings and other unsupported types passed to ToString where value is used must be refused.
    for bad_inv in [
        r#"ToString("abc") = "abc""#,
        r#"ToString(<<1, 2>>) = "<<1, 2>>""#,
        r#"PrintT(IF ToString("abc") = "" THEN 1 ELSE 0)"#,
    ] {
        let out = migrate_str(&model(bad_inv), Some(cfg), &MigrateOptions::default()).unwrap();
        assert!(!out.typecheck_errors.is_empty(), "expected refusal for {bad_inv}:\n{}", out.code);
    }
}
