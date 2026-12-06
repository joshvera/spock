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
