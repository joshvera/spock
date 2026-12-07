//! `spock walk`: a seeded random walk through a model, printed as a behavior.

use std::process::Command;

use serde_json::Value;

fn walk(args: &[&str]) -> (i32, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .args(["walk", "specs/two_phase.spock", "--json"])
        .args(args)
        .output()
        .expect("spock runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let report = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout}"));
    (output.status.code().unwrap_or(-1), report)
}

#[test]
fn the_same_seed_gives_the_same_walk() {
    let (code, a) = walk(&["--seed", "7", "--steps", "6"]);
    assert_eq!(code, 0, "{a}");
    let (_, b) = walk(&["--seed", "7", "--steps", "6"]);
    assert_eq!(a, b);
    assert_eq!(a["taken"], 6);
    assert_eq!(a["stopped"], "limit");
    assert_eq!(a["trace"].as_array().unwrap().len(), 7);
    let seeds: std::collections::HashSet<String> = (0..8)
        .map(|s| walk(&["--seed", &s.to_string(), "--steps", "6"]).1["trace"].to_string())
        .collect();
    assert!(seeds.len() > 1, "eight seeds gave one walk");
}

#[test]
fn each_step_lists_the_actions_it_picked_among() {
    let (code, report) = walk(&["--seed", "3", "--steps", "1000"]);
    assert_eq!(code, 0, "{report}");
    let trace = report["trace"].as_array().unwrap();
    let offered = report["offered"].as_array().unwrap();
    // One list per step, and each step's action is one of its list.
    assert_eq!(offered.len(), trace.len() - 1);
    for (step, actions) in trace[1..].iter().zip(offered) {
        let actions = actions.as_array().unwrap();
        assert!(!actions.is_empty());
        assert!(actions.contains(&step["action"]), "{step} not in {actions:?}");
    }
    // A weight of 0 never picks an action while another is offered.
    let (_, weighted) = walk(&["--seed", "3", "--steps", "1000", "--weight", "State::tm_commit=0"]);
    let trace = weighted["trace"].as_array().unwrap();
    for (step, actions) in trace[1..].iter().zip(weighted["offered"].as_array().unwrap()) {
        if actions.as_array().unwrap().len() > 1 {
            assert_ne!(step["action"], "State::tm_commit");
        }
    }
}

#[test]
fn a_walk_stops_where_only_stutters_are_left_and_is_a_behavior() {
    let (code, report) = walk(&["--seed", "3", "--steps", "1000"]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["stopped"], "no_moves");
    let trace = report["trace"].as_array().unwrap();
    assert_eq!(report["taken"], trace.len() - 1);
    // Every step changes the state, and `spock trace` accepts the walk.
    for pair in trace.windows(2) {
        assert_ne!(pair[0]["state"], pair[1]["state"]);
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("walk.jsonl");
    let lines: String = trace.iter().map(|step| format!("{step}\n")).collect();
    std::fs::write(&path, lines).unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .args(["trace", "specs/two_phase.spock"])
        .arg(&path)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
}

fn walk_of(spec: &str, args: &[&str]) -> (i32, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .args(["walk", spec, "--json"])
        .args(args)
        .output()
        .expect("spock runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let report = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout}"));
    (output.status.code().unwrap_or(-1), report)
}

const AMBIGUOUS: &str = "crates/spock/tests/fixtures/walk_ambiguous.spock";

#[test]
fn steps_a_replay_cannot_pin_are_marked_ambiguous() {
    let (code, report) = walk_of(AMBIGUOUS, &["--seed", "1", "--steps", "40"]);
    assert_eq!(code, 0, "{report}");
    let trace = report["trace"].as_array().unwrap();
    let ambiguous: Vec<usize> = report["ambiguous"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i.as_u64().unwrap() as usize)
        .collect();
    assert!(!ambiguous.is_empty(), "{report}");
    for (i, step) in trace.iter().enumerate().skip(1) {
        let flip = step["action"] == "State::flip";
        assert_eq!(ambiguous.contains(&i), flip, "step {i}: {step}");
    }
    // A model with no nondeterminism under one input has none.
    let (_, plain) = walk(&["--seed", "7", "--steps", "6"]);
    assert_eq!(plain["ambiguous"], serde_json::json!([]));
}

#[test]
fn a_walk_picks_an_action_before_its_arguments() {
    // `wide` has up to nine moves and `one` one; picking among moves alone would take `one`
    // about once in eleven steps where both are enabled, picking an action first once in three.
    let (mut one, mut total) = (0, 0);
    for seed in 0..5 {
        let (_, report) = walk_of(AMBIGUOUS, &["--seed", &seed.to_string(), "--steps", "200"]);
        for step in report["trace"].as_array().unwrap().iter().skip(1) {
            total += 1;
            one += usize::from(step["action"] == "State::one");
        }
    }
    assert!(one * 5 > total, "one took {one} of {total} steps");
}

#[test]
fn a_model_with_constraints_is_refused() {
    let (code, report) =
        walk_of("crates/spock/tests/fixtures/walk_constrained.spock", &["--seed", "1"]);
    assert_eq!(code, 150, "{report}");
    assert_eq!(report["refused"]["kind"], "constraints");
}
