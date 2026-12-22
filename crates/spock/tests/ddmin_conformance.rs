//! Trace-conformance test proving the production `spock_cli::ddmin` shrinker
//! conforms to its mechanized specification in `specs/ddmin.spock`.

use std::{collections::BTreeSet, fs, path::PathBuf};

use spock_cli::ddmin::{Phase, shrink_observed};
use spock_engine::trace::{Options, Outcome, Session};
use spock_report::json::TraceCoverage;

fn spec_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../specs/ddmin.spock")
}

fn validate_trace(
    model_name: &str,
    ndjson: &str,
    seen_actions: &mut BTreeSet<String>,
    seen_fields: &mut BTreeSet<String>,
) {
    let path = spec_path();
    let src = fs::read_to_string(&path).expect("read specs/ddmin.spock");
    let file = spock_syntax::parse(&src).expect("parse specs/ddmin.spock");
    let program = spock_types::lower(&file, &src, Some(model_name))
        .unwrap_or_else(|diags| panic!("lower {model_name} failed: {diags:?}"));

    let trace = spock_types::trace(&program, "<ddmin-trace>", ndjson)
        .unwrap_or_else(|diags| panic!("trace parse failed for {model_name}: {diags:?}\n{ndjson}"));
    let mut session = Session::open(&program, &Options::default()).expect("session");
    let report = session.validate(&trace);
    match &report.outcome {
        Outcome::Matches { behavior } => {
            let cov = TraceCoverage::of(&program, &trace, behavior);
            seen_actions.extend(cov.actions);
            seen_fields.extend(cov.observed_fields);
        }
        other => panic!(
            "ddmin trace violated specs/ddmin.spock ({model_name}): {other:?}\ntrace:\n{ndjson}"
        ),
    }
}

fn assert_one_minimal<T: Clone, F: FnMut(&[T]) -> bool>(best: &[T], mut fails: F) {
    assert!(!best.is_empty(), "shrunk result must be non-empty");
    assert!(fails(best), "shrunk result must still reproduce failure");
    if best.len() > 1 {
        for i in 0..best.len() {
            let mut without = Vec::with_capacity(best.len() - 1);
            without.extend_from_slice(&best[..i]);
            without.extend_from_slice(&best[i + 1..]);
            assert!(!fails(&without), "not 1-minimal: deleting index {i} still reproduces failure");
        }
    }
}

#[test]
fn ddmin_implementation_conforms_to_spec_and_guarantees_one_minimality() {
    let mut seen_actions = BTreeSet::new();
    let mut seen_fields = BTreeSet::new();

    // 1. Monotone bug requiring two spread-out elements (`{1, 6}` in `0..8`) — hits both
    //    `subset_miss` and `complement_hit` / `complement_miss`.
    {
        let initial: Vec<usize> = (0..8).collect();
        let mut lines = Vec::new();
        let outcome = shrink_observed(
            &initial,
            96,
            |cand| (cand.contains(&1) && cand.contains(&6)).then_some((cand.len(), ())),
            |act, args, snap| lines.push(snap.to_trace_json(act, args).to_string()),
        );
        assert_eq!(outcome.phase, Phase::Minimal);
        assert_eq!(outcome.best, vec![1, 6]);
        assert_one_minimal(&outcome.best, |c| c.contains(&1) && c.contains(&6));
        validate_trace("ddmin_protocol", &lines.join("\n"), &mut seen_actions, &mut seen_fields);
    }

    // 2. Non-monotone stateful stock-ledger bug (`reserve` x2 then `cancel` drops a unit)
    //    with exact failing-prefix truncation!
    {
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        enum Op {
            Reserve,
            Cancel,
        }
        let replay_ledger = |seq: &[Op]| -> Option<usize> {
            let (mut free, mut held) = (2i32, 0i32);
            for (idx, op) in seq.iter().enumerate() {
                match op {
                    Op::Reserve => {
                        if free <= 0 {
                            return None; // Precondition violated — skip
                        }
                        free -= 1;
                        held += 1;
                    }
                    Op::Cancel => {
                        if held <= 0 {
                            return None; // Precondition violated — skip
                        }
                        if free == 0 {
                            // Bug: drops credit when exhausted!
                            return Some(idx + 1);
                        }
                        free += 1;
                        held -= 1;
                    }
                }
            }
            None
        };
        let initial = vec![
            Op::Reserve,
            Op::Cancel,
            Op::Reserve,
            Op::Cancel,
            Op::Reserve,
            Op::Reserve,
            Op::Cancel,
            Op::Reserve,
        ];
        assert_eq!(initial.len(), 8);
        let mut lines = Vec::new();
        let outcome = shrink_observed(
            &initial,
            96,
            |cand| replay_ledger(cand).map(|p| (p, ())),
            |act, args, snap| lines.push(snap.to_trace_json(act, args).to_string()),
        );
        assert_eq!(outcome.phase, Phase::Minimal);
        assert_eq!(outcome.best, vec![Op::Reserve, Op::Reserve, Op::Cancel]);
        assert_one_minimal(&outcome.best, |c| replay_ledger(c).is_some());
        validate_trace("ddmin_protocol", &lines.join("\n"), &mut seen_actions, &mut seen_fields);
    }

    // 3. Single-element bug (`{5}` in `0..8`) — exercises `subset_hit` down to length 1!
    {
        let initial: Vec<usize> = (0..8).collect();
        let mut lines = Vec::new();
        let outcome = shrink_observed(
            &initial,
            96,
            |cand| cand.contains(&5).then_some((cand.len(), ())),
            |act, args, snap| lines.push(snap.to_trace_json(act, args).to_string()),
        );
        assert_eq!(outcome.phase, Phase::Minimal);
        assert_eq!(outcome.best, vec![5]);
        assert_one_minimal(&outcome.best, |c| c.contains(&5));
        validate_trace("ddmin_protocol", &lines.join("\n"), &mut seen_actions, &mut seen_fields);
    }

    // 4. Irreducible 8-element bug under tight budget (`BUDGET = 3`) — exercises
    //    `budget_exhausted` cleanly while preserving soundness & monotonicity.
    {
        let initial: Vec<usize> = (0..8).collect();
        let mut lines = Vec::new();
        let outcome = shrink_observed(
            &initial,
            3,
            |cand| (cand.len() == 8).then_some((cand.len(), ())),
            |act, args, snap| lines.push(snap.to_trace_json(act, args).to_string()),
        );
        assert_eq!(outcome.phase, Phase::Budget);
        assert_eq!(outcome.attempts, 3);
        assert_eq!(outcome.best, initial);
        validate_trace(
            "ddmin_protocol_tight",
            &lines.join("\n"),
            &mut seen_actions,
            &mut seen_fields,
        );
    }

    // 5. Singleton input (`INITIAL_LEN = 1`) — starts immediately in `Phase::Minimal`.
    {
        let initial = vec![42usize];
        let mut lines = Vec::new();
        let outcome = shrink_observed(
            &initial,
            96,
            |_| Some((1, ())),
            |act, args, snap| lines.push(snap.to_trace_json(act, args).to_string()),
        );
        assert_eq!(outcome.phase, Phase::Minimal);
        assert_eq!(outcome.attempts, 0);
        assert_eq!(outcome.best, vec![42]);
        validate_trace(
            "ddmin_protocol_singleton",
            &lines.join("\n"),
            &mut seen_actions,
            &mut seen_fields,
        );
    }

    // Verify all 5 active actions and all 6 state fields of `specs/ddmin.spock` were exercised!
    for required_action in [
        "State::subset_hit",
        "State::subset_miss",
        "State::complement_hit",
        "State::complement_miss",
        "State::budget_exhausted",
    ] {
        assert!(
            seen_actions.contains(required_action),
            "ddmin conformance suite did not exercise `{required_action}`; covered: {seen_actions:?}"
        );
    }
    for required_field in ["best_len", "n", "phase", "idx", "attempts", "verified_singles"] {
        assert!(
            seen_fields.contains(required_field),
            "ddmin conformance suite did not observe `{required_field}`; covered: {seen_fields:?}"
        );
    }
}
