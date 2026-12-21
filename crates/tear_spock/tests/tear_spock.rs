use serde_json::json;
use tear_spock::{Coverage, FailureKind, Spec, SpockProperty, SpockTrial, ValidationMode};

const LEDGER: Spec<'static> = Spec::new(
    concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/stock_ledger.spock"),
    Some("conserved"),
);
const LOST_UNIT: Spec<'static> = Spec::new(
    concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/stock_ledger.spock"),
    Some("lost_unit"),
);

#[test]
fn trial_tracks_boot_steps_resets_and_concurrent_rounds() {
    let mut trial = SpockTrial::new(LEDGER);

    // Trial 1: boot + reserve + cancel.
    assert!(trial.check_step(0, json!({ "free": 2, "held": 0 })).unwrap().is_some());
    trial.record_action(1, "reserve", ()).unwrap();
    assert!(trial.check_step(1, json!({ "free": 1, "held": 1 })).unwrap().is_some());
    trial.record_action(2, "cancel", ()).unwrap();
    let m = trial.check_step(2, json!({ "free": 2, "held": 0 })).unwrap().unwrap();
    assert_eq!(m.lines, 3);

    // Trial 2 starts automatically at step 0 without carrying over Trial 1's lines.
    assert!(trial.check_step(0, json!({ "free": 2, "held": 0 })).unwrap().is_some());
    assert_eq!(trial.trace().lines().len(), 1);

    // Concurrent round (2 actions on step 1) omits single-action label so Spock still matches.
    trial.record_action(1, "reserve", ()).unwrap();
    trial.record_action(1, "reserve", ()).unwrap();
    let m2 = trial.check_step(1, json!({ "free": 1, "held": 1 })).unwrap().unwrap();
    assert_eq!(m2.lines, 2);
}

#[test]
fn trial_reports_structured_tear_assertion_failure_on_divergence() {
    let mut trial = SpockTrial::new(LEDGER);
    trial.check_step(0, json!({ "free": 2, "held": 0 })).unwrap();
    trial.record_action(1, "reserve", ()).unwrap();
    trial.check_step(1, json!({ "free": 1, "held": 1 })).unwrap();
    trial.record_action(2, "cancel", ()).unwrap();

    // Planted bug: cancel drops the returned unit.
    let err = trial
        .check_step(2, json!({ "free": 1, "held": 0 }))
        .expect_err("dropped credit must diverge");
    assert!(err.is_assertion());
    assert_eq!(err.kind, FailureKind::Diverges);
    assert_eq!(err.name, "spock.diverges");
    assert_eq!(err.line, Some(3));
    assert_eq!(
        err.observed,
        Some(json!({ "action": "cancel", "args": [], "state": { "free": 1, "held": 0 } }))
    );

    let wire = err.to_failure_wire();
    assert_eq!(wire["name"], "spock.diverges");
    assert_eq!(wire["observed"]["state"], json!({ "free": 1, "held": 0 }));
}

#[test]
fn trial_at_step_mode_and_coverage_gate() {
    let mut trial = SpockTrial::new(LEDGER)
        .validation_mode(ValidationMode::AtStep(2))
        .coverage(Coverage::new().require_all_actions().require_all_fields());

    assert!(trial.check_step(0, json!({ "free": 2, "held": 0 })).unwrap().is_none());
    trial.record_action(1, "reserve", ()).unwrap();
    assert!(trial.check_step(1, json!({ "free": 1, "held": 1 })).unwrap().is_none());

    // Step 2 only reserves again -> misses `cancel`, so coverage gate fails cleanly.
    trial.record_action(2, "reserve", ()).unwrap();
    let cov_err = trial.check_step(2, json!({ "free": 0, "held": 2 })).unwrap_err();
    assert_eq!(cov_err.kind, FailureKind::Coverage);
    assert_eq!(cov_err.name, "spock.coverage");
    assert!(cov_err.is_assertion());
}

#[test]
fn lost_unit_expect_never_waives_invariant_violation_and_missing_spec_is_setup_error() {
    let prop = SpockProperty::new(LOST_UNIT);
    prop.init(json!({ "free": 2, "held": 0 }))
        .step("reserve", (), json!({ "free": 1, "held": 1 }))
        .step("cancel", (), json!({ "free": 1, "held": 0 }));
    let err = prop.check().expect_err("lost_unit must reject invariant violation");
    assert!(err.is_assertion());
    assert_eq!(err.kind, FailureKind::Invariant);
    assert_eq!(err.name, "spock.invariant");

    let missing = SpockProperty::new(Spec::only("does/not/exist.spock"));
    missing.init(json!({ "free": 2, "held": 0 }));
    let setup = missing.check().expect_err("missing spec must fail");
    assert!(!setup.is_assertion(), "missing spec is a test defect, not an app assertion");
    assert_eq!(setup.kind, FailureKind::SetupError);
}

#[test]
fn property_runner_verifies_random_command_sequences() {
    fn prop(ops: Vec<bool>) -> bool {
        let (mut free, mut held) = (2_i64, 0_i64);
        let p = SpockProperty::new(LEDGER);
        p.init(json!({ "free": free, "held": held }));
        for reserve in ops {
            if reserve && free > 0 {
                free -= 1;
                held += 1;
                p.step("reserve", (), json!({ "free": free, "held": held }));
            } else if !reserve && held > 0 {
                held -= 1;
                free += 1;
                p.step("cancel", (), json!({ "free": free, "held": held }));
            }
        }
        p.check().is_ok()
    }
    quickcheck::QuickCheck::new().tests(40).quickcheck(prop as fn(Vec<bool>) -> bool);
}
