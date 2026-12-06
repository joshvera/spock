//! `spock reach`: the shortest behaviors to the states a replay of a behavior's inputs goes
//! through (`--goal state`), or to states the rest of its inputs replay from (`--goal rest`).

use std::process::Command;

use serde_json::{Value, json};

fn spock(args: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .args(args)
        .output()
        .expect("spock runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("{e}: {stdout}{}", String::from_utf8_lossy(&output.stderr)))
}

/// The inputs of a trace: each step's action and arguments.
fn inputs(trace: &Value) -> Vec<Value> {
    trace
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| !s["action"].is_null())
        .map(|s| json!({"action": s["action"], "args": s["args"]}))
        .collect()
}

fn reach(inputs: &[Value], goal: &str) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("inputs.json");
    std::fs::write(&path, Value::Array(inputs.to_vec()).to_string()).unwrap();
    spock(&[
        "reach",
        "specs/two_phase.spock",
        "--json",
        "--goal",
        goal,
        "--inputs",
        path.to_str().unwrap(),
    ])
}

fn long_walk() -> (Vec<Value>, Vec<Value>) {
    let walk =
        spock(&["walk", "specs/two_phase.spock", "--json", "--seed", "3", "--steps", "1000"]);
    let states = walk["trace"].as_array().unwrap().iter().map(|s| s["state"].clone()).collect();
    (inputs(&walk["trace"]), states)
}

#[test]
fn each_place_gets_a_shortest_behavior_to_its_state() {
    let (walk, states) = long_walk();
    let report = reach(&walk, "state");
    assert_eq!(report["replayed"], walk.len(), "{report}");
    assert_eq!(report["complete"], true);
    let paths = report["paths"].as_array().unwrap();
    assert_eq!(paths.len(), walk.len() + 1);
    for (i, path) in paths.iter().enumerate() {
        let path = path.as_array().unwrap();
        // No longer than the walk to it, and ending in the walk's state there.
        assert!(path.len() <= i + 1, "place {i}: {} steps", path.len() - 1);
        assert_eq!(path.last().unwrap()["state"], states[i], "place {i}");
    }
    // A shortest behavior to a state is its own shortest behavior.
    let last = inputs(&paths[walk.len()]);
    let again = reach(&last, "state");
    assert_eq!(again["paths"][last.len()].as_array().unwrap().len(), last.len() + 1);
}

#[test]
fn with_goal_rest_each_behavior_then_the_rest_is_a_behavior() {
    let (walk, _) = long_walk();
    let report = reach(&walk, "rest");
    assert_eq!(report["complete"], true, "{report}");
    let paths = report["paths"].as_array().unwrap();
    for (i, path) in paths.iter().enumerate() {
        let mut candidate = inputs(path);
        // At most as long as the state goal's, and the model takes the rest from there.
        assert!(candidate.len() <= i, "place {i}");
        candidate.extend_from_slice(&walk[i..]);
        let check = reach(&candidate, "state");
        assert_eq!(check["replayed"], candidate.len(), "place {i}: {candidate:?}");
    }
    // The last place needs nothing: the empty behavior is enough.
    assert_eq!(paths[walk.len()].as_array().unwrap().len(), 1);
}

#[test]
fn inputs_the_model_does_not_take_are_counted() {
    let (mut walk, _) = long_walk();
    let first = walk[0].clone();
    walk.push(first);
    // Its first input again, which the model doesn't take at the end of the walk.
    let report = reach(&walk, "state");
    assert_eq!(report["replayed"], walk.len() - 1, "{report}");
    let rest = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .args([
            "reach",
            "specs/two_phase.spock",
            "--json",
            "--goal",
            "rest",
            "--inputs",
            "/nonexistent",
        ])
        .output()
        .unwrap();
    assert_eq!(rest.status.code(), Some(150));
}

#[test]
fn the_default_goal_is_rest() {
    let (walk, _) = long_walk();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("inputs.json");
    std::fs::write(&path, Value::Array(walk.clone()).to_string()).unwrap();
    let default = spock(&[
        "reach",
        "specs/two_phase.spock",
        "--json",
        "--inputs",
        path.to_str().unwrap(),
    ]);
    assert_eq!(default, reach(&walk, "rest"));
}
