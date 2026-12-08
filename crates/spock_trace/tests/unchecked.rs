//! A match says nothing of the properties a trace doesn't decide: `Matched::unchecked` lists
//! them, and `Coverage::require_all_properties` fails on any (RFD0008, what a trace checks).

use serde_json::json;
use spock_trace::{Coverage, CoverageSuite, Trace, check};

const SPEC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../specs/shipping_history.spock");
const LIVE: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/../spock/tests/fixtures/unchecked.spock");

/// A run that skips sign-off: it refutes the model's past property on its own.
fn skips_signoff() -> Trace {
    let trace = Trace::new();
    trace.init(json!({ "stage": "Open" }));
    for stage in ["Ready", "Shipped"] {
        trace.saw(json!({ "stage": stage }));
    }
    trace
}

/// The check doesn't monitor past formulas, so it refuses a model with one rather than call a
/// run that refutes it a match.
#[test]
fn a_past_property_is_refused_not_matched() {
    let err = check(SPEC, Some("missing_signoff"), &skips_signoff()).unwrap_err();
    assert!(err.to_string().contains("does not check past properties"), "{err}");
}

#[test]
fn a_match_lists_the_liveness_property_it_does_not_decide() {
    let trace = Trace::new();
    trace.init(json!({ "x": 0, "y": 0 }));
    trace.saw(json!({ "x": 1, "y": 0 }));
    let matched = check(LIVE, Some("live"), &trace).unwrap();
    let names: Vec<(&str, &str)> =
        matched.unchecked.iter().map(|u| (u.name.as_str(), u.needs.name())).collect();
    assert_eq!(names, [("State::live", "liveness")]);
    assert!(matched.check_coverage(&Coverage::new()).is_ok());
    let err = matched.check_coverage(&Coverage::new().require_all_properties()).unwrap_err();
    assert_eq!(err.unchecked, matched.unchecked);
    assert!(err.to_string().contains("State::live (liveness)"), "{err}");

    let mut suite = CoverageSuite::new();
    suite.record(&matched);
    suite.record(&matched);
    assert_eq!(suite.unchecked, matched.unchecked, "recorded once");
    assert!(suite.check_coverage(&Coverage::new().require_all_properties()).is_err());
}
