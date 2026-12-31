use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

const SIGNALS: &str = r#"---- MODULE Signals ----
Lights == {"EW", "NS"}
Colors == {"red", "green"}
VARIABLE light
TypeOK == light \in [Lights -> Colors]
Init == light = [EW |-> "red", NS |-> "green"]
Next == light' = [EW |-> light["NS"], NS |-> light["EW"]]
EWRed == light["EW"] = "red"
===="#;
const CONFIG: &str = "INIT Init\nNEXT Next\nINVARIANTS TypeOK EWRed\n";

fn expect_violation(src: &str, length: usize) {
    for optimize in [true, false] {
        let out =
            migrate_str(src, Some(CONFIG), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
        let model = spock_types::load("signals.spock", &out.code, None).unwrap();
        match check(&model, &Options::exact()).outcome {
            Outcome::InvariantViolated { trace, .. } => assert_eq!(trace.len(), length),
            other => panic!("expected an invariant violation, got {other:?}\n{}", out.code),
        }
    }
}

#[test]
fn record_fields_are_original_string_keys_in_a_function_space() {
    expect_violation(SIGNALS, 2);
}

#[test]
fn a_partial_record_fails_the_function_domain_invariant() {
    expect_violation(&SIGNALS.replace(r#", NS |-> "green""#, ""), 1);
}

#[test]
fn a_duplicate_record_field_is_not_silently_overwritten() {
    let src = SIGNALS.replace(r#"NS |-> "green""#, r#"EW |-> "green""#);
    let result = migrate_str(&src, Some(CONFIG), &MigrateOptions::default());
    assert!(result.is_err() || !result.unwrap().typecheck_errors.is_empty());
}
