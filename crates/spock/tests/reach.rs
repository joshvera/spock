//! `spock reach`: for each place of a replay of a behavior's inputs, a shortest behavior to a
//! state the rest of the inputs replay from; typed refusals and exit codes.

use std::process::Command;

use serde_json::{Value, json};

fn run(args: &[&str]) -> (i32, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .args(args)
        .output()
        .expect("spock runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let json = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("{e}: {stdout}{}", String::from_utf8_lossy(&output.stderr)));
    (output.status.code().unwrap_or(-1), json)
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

fn reach_in(spec: &str, inputs: &[Value], extra: &[&str]) -> (i32, Value) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("inputs.json");
    std::fs::write(&path, Value::Array(inputs.to_vec()).to_string()).unwrap();
    let mut args = vec!["reach", spec, "--json", "--inputs", path.to_str().unwrap()];
    args.extend_from_slice(extra);
    run(&args)
}

fn reach(inputs: &[Value]) -> (i32, Value) {
    reach_in("specs/two_phase.spock", inputs, &[])
}

fn long_walk() -> Vec<Value> {
    let (_, walk) =
        run(&["walk", "specs/two_phase.spock", "--json", "--seed", "3", "--steps", "1000"]);
    inputs(&walk["trace"])
}

#[test]
fn each_behavior_then_the_rest_is_a_behavior() {
    let walk = long_walk();
    let (code, report) = reach(&walk);
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["complete"], true);
    assert_eq!(report["stopped"], Value::Null);
    assert_eq!(report["replayed"], walk.len());
    let paths = report["paths"].as_array().unwrap();
    assert_eq!(paths.len(), walk.len() + 1);
    for (i, path) in paths.iter().enumerate() {
        let mut candidate = inputs(path);
        // No longer than the walk to that place, and the model takes the rest from there.
        assert!(candidate.len() <= i, "place {i}");
        candidate.extend_from_slice(&walk[i..]);
        let (code, check) = reach(&candidate);
        assert_eq!(code, 0, "place {i}: {check}");
        assert_eq!(check["replayed"], candidate.len(), "place {i}: {candidate:?}");
    }
    // The last place needs nothing: the empty behavior is enough.
    assert_eq!(paths[walk.len()].as_array().unwrap().len(), 1);
}

#[test]
fn inputs_the_model_does_not_take_are_refused_with_their_place() {
    let mut walk = long_walk();
    // Its first input again, which the model doesn't take at the end of the walk.
    walk.push(walk[0].clone());
    let (code, report) = reach(&walk);
    assert_eq!(code, 150, "{report}");
    assert_eq!(report["refused"]["kind"], "not_taken");
    assert_eq!(report["refused"]["at"], walk.len() - 1);
    let missing = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .args(["reach", "specs/two_phase.spock", "--json", "--inputs", "/nonexistent"])
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(150));
}

#[test]
fn an_input_the_model_takes_to_two_states_is_refused() {
    let flip = json!({"action": "State::flip", "args": []});
    let (code, report) = reach_in("crates/spock/tests/fixtures/walk_ambiguous.spock", &[flip], &[]);
    assert_eq!(code, 150, "{report}");
    assert_eq!(report["refused"]["kind"], "ambiguous");
    assert_eq!(report["refused"]["at"], 0);
}

#[test]
fn a_model_with_constraints_is_refused() {
    let next = json!({"action": "State::next", "args": []});
    let (code, report) =
        reach_in("crates/spock/tests/fixtures/walk_constrained.spock", &[next], &[]);
    assert_eq!(code, 150, "{report}");
    assert_eq!(report["refused"]["kind"], "constraints");
    assert_eq!(report["refused"]["at"], Value::Null);
}

#[test]
fn a_search_the_budget_stops_exits_20_and_says_so() {
    let (_, walk) = run(&["walk", "specs/barrier.spock", "--json", "--seed", "1", "--steps", "30"]);
    let walk = inputs(&walk["trace"]);
    let (code, report) = reach_in("specs/barrier.spock", &walk, &["--max-distinct", "3"]);
    assert_eq!(code, 20, "{report}");
    assert_eq!(report["complete"], false);
    assert_eq!(report["stopped"], "max_distinct");
    assert!(report["paths"].as_array().unwrap().iter().any(Value::is_null));
    // Also when the initial states alone pass the budget, before any replay.
    let (_, walk) = run(&["walk", "specs/channel.spock", "--json", "--seed", "1", "--steps", "30"]);
    let walk = inputs(&walk["trace"]);
    let (code, report) = reach_in("specs/channel.spock", &walk, &["--max-distinct", "3"]);
    assert_eq!(code, 20, "{report}");
    assert_eq!(report["stopped"], "max_distinct");
}

#[test]
fn goal_rest_is_still_accepted_and_goal_state_is_gone() {
    let walk = long_walk();
    let (_, default) = reach(&walk);
    let (code, rest) = reach_in("specs/two_phase.spock", &walk, &["--goal", "rest"]);
    assert_eq!(code, 0);
    assert_eq!(default, rest);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("inputs.json");
    std::fs::write(&path, "[]").unwrap();
    let state = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .args(["reach", "specs/two_phase.spock", "--goal", "state", "--inputs"])
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(state.status.code(), Some(2), "clap refuses an unknown --goal");
}

/// A case file (`spock check --cover F --cases DIR`, or a shrinker's) as `spock reach`'s
/// `--inputs`.
fn case_file(model: &Value, inputs: &[Value], expect: &str) -> Value {
    let inputs: Vec<Value> = inputs
        .iter()
        .map(|i| json!({"action": i["action"], "args": i["args"], "expect": expect}))
        .collect();
    json!({
        "version": 1, "spec": "specs/two_phase.spock", "model": model, "goal": "0123456789abcdef",
        "family": "guard", "action": null, "describes": null, "source": "shrunk",
        "drivable": true, "inputs": inputs,
    })
}

fn reach_file(file: &Value) -> std::process::Output {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("case.json");
    std::fs::write(&path, file.to_string()).unwrap();
    Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .args(["reach", "specs/two_phase.spock", "--json", "--inputs"])
        .arg(&path)
        .output()
        .expect("spock runs")
}

#[test]
fn a_case_file_is_read_as_its_inputs() {
    let (_, walk) =
        run(&["walk", "specs/two_phase.spock", "--json", "--seed", "3", "--steps", "1000"]);
    let steps = inputs(&walk["trace"]);
    let (code, want) = reach(&steps);
    assert_eq!(code, 0, "{want}");
    let out = reach_file(&case_file(&walk["model"], &steps, "taken"));
    let got: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(out.status.code(), Some(0), "{got}");
    assert_eq!(got["paths"], want["paths"]);
    assert_eq!(got["replayed"], steps.len());
}

#[test]
fn a_case_file_with_inputs_not_expected_taken_is_refused() {
    let (_, walk) =
        run(&["walk", "specs/two_phase.spock", "--json", "--seed", "3", "--steps", "1000"]);
    let steps = inputs(&walk["trace"]);
    for expect in ["refused", "either"] {
        let out = reach_file(&case_file(&walk["model"], &steps, expect));
        assert_eq!(out.status.code(), Some(150), "{expect}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(expect), "{expect}: {stderr}");
    }
    // Another model than the case's.
    let out = reach_file(&case_file(&json!("no_such_model"), &steps, "taken"));
    assert_eq!(out.status.code(), Some(150));
    // A field no case file has.
    let mut extra = case_file(&walk["model"], &steps, "taken");
    extra["seed"] = json!(3);
    let out = reach_file(&extra);
    assert_eq!(out.status.code(), Some(150));
    assert!(String::from_utf8_lossy(&out.stderr).contains("seed"));
}
