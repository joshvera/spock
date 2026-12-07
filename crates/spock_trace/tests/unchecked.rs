//! A match says nothing of the properties a trace doesn't decide: `Matched::unchecked` lists
//! them, and `Coverage::require_all_properties` fails on any (RFD0008, what a trace checks).

use serde_json::json;
use spock_trace::{Coverage, CoverageSuite, Trace, check};

const SPEC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../specs/shipping_history.spock");

/// A run that skips sign-off: no trace check decides the past property it breaks.
fn skips_signoff() -> Trace {
    let trace = Trace::new();
    trace.init(json!({ "stage": "Open" }));
    for stage in ["Ready", "Shipped"] {
        trace.saw(json!({ "stage": stage }));
    }
    trace
}

#[test]
fn a_match_lists_the_past_property_it_does_not_decide() {
    let matched = check(SPEC, Some("missing_signoff"), &skips_signoff()).unwrap();
    let names: Vec<(&str, &str)> =
        matched.unchecked.iter().map(|u| (u.name.as_str(), u.needs.name())).collect();
    assert_eq!(names, [("State::signed_before_shipping", "past")]);
    assert!(matched.check_coverage(&Coverage::new()).is_ok());
    let err = matched.check_coverage(&Coverage::new().require_all_properties()).unwrap_err();
    assert_eq!(err.unchecked, matched.unchecked);
    assert!(err.to_string().contains("State::signed_before_shipping (past)"), "{err}");

    let mut suite = CoverageSuite::new();
    suite.record(&matched);
    suite.record(&matched);
    assert_eq!(suite.unchecked, matched.unchecked, "recorded once");
    assert!(suite.check_coverage(&Coverage::new().require_all_properties()).is_err());
}
