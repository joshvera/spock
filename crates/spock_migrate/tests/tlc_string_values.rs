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
