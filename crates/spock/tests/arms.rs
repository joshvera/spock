//! `spock check --arms`, `spock walk --arms` and `spock trace --arms`: which arms of a model's
//! decisions a search, a walk or a trace's candidate steps take. The fixture has a decision of each kind the compiler lowers, in an action
//! and in functions, inlined and recursive (`tests/fixtures/arms.spock`).

use std::{collections::BTreeMap, process::Command};

use serde_json::Value;

const SPEC: &str = "crates/spock/tests/fixtures/arms.spock";

fn spock(args: &[&str], vm: bool) -> Value {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_spock"));
    cmd.current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    if vm {
        cmd.env("SPOCK_VM", "1");
    }
    let output = cmd.args(args).args(["--json"]).output().expect("spock runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout}"))
}

fn check(extra: &[&str], vm: bool) -> Value {
    spock(&[&["check", SPEC, "--arms", "--no-cache"], extra].concat(), vm)
}

/// Each arm by `decision#arm`, with its status.
fn statuses(report: &Value) -> BTreeMap<String, String> {
    report["arms"]
        .as_array()
        .expect("arms")
        .iter()
        .map(|a| {
            let key = format!("{}#{}", a["decision"].as_str().unwrap(), a["arm"]);
            (key, a["status"].as_str().unwrap().to_string())
        })
        .collect()
}

#[test]
fn each_kind_of_decision_has_its_arms_and_a_require_has_none() {
    let report = check(&[], false);
    let got = statuses(&report);
    let want: BTreeMap<String, String> = [
        // Step::If in an action.
        ("self.x == 0#0", "taken"),
        ("self.x == 0#1", "taken"),
        // ExprKind::If in a function inlined in two places: one decision.
        ("x < 3#0", "taken"),
        ("x < 3#1", "unreachable"),
        // Its `else if`: a decision of its own, never evaluated.
        ("x == 3#0", "unreachable"),
        ("x == 3#1", "unreachable"),
        ("x >= 2#0", "taken"),
        ("x >= 2#1", "taken"),
        // A recursive function's, compiled once as a subroutine.
        ("n <= 0#0", "taken"),
        ("n <= 0#1", "taken"),
        // Step::Match, and ExprKind::Match with an arm no value takes.
        ("self.k#0", "taken"),
        ("self.k#1", "taken"),
        ("x#0", "unreachable"),
        ("x#1", "taken"),
        // Nothing of the invariant `small`'s `if` (a check, not a step), nor of the recursive
        // `down` only it calls, nor of `init`'s.
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    assert_eq!(got, want, "{report}");
    let arms = report["arms"].as_array().unwrap();
    assert!(arms.iter().all(|a| a["id"].as_str().is_some_and(|id| id.len() == 12)), "{report}");
    let mut ids: Vec<&str> = arms.iter().map(|a| a["id"].as_str().unwrap()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), arms.len(), "every arm has its own id");
}

#[test]
fn the_vm_and_machine_code_and_any_worker_count_take_the_same_arms() {
    let native = statuses(&check(&["--workers", "4"], false));
    assert_eq!(statuses(&check(&["--workers", "4"], true)), native, "the VM's loop");
    assert_eq!(statuses(&check(&["--workers", "1"], false)), native, "one worker");
}

#[test]
fn a_search_the_budget_stops_says_an_arm_is_not_reached_not_unreachable() {
    let report = check(&["--max-distinct", "2"], false);
    let got = statuses(&report);
    assert!(got.values().all(|s| s == "taken" || s == "not_reached"), "{report}");
    assert!(got.values().any(|s| s == "not_reached"), "{report}");
}

#[test]
fn layout_inside_a_decision_keeps_its_arms_ids() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/arms.spock"),
    )
    .unwrap();
    let relaid = source
        .replace("if x < 3 {", "if (x  <\n 3) {")
        .replace("match self.k {", "match self /* the kind */ . k {");
    assert_ne!(relaid, source);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arms.spock");
    std::fs::write(&path, relaid).unwrap();
    let ids = |report: &Value| -> Vec<String> {
        report["arms"].as_array().unwrap().iter().map(|a| a["id"].to_string()).collect()
    };
    let before = check(&[], false);
    let after = spock(&["check", path.to_str().unwrap(), "--arms", "--no-cache"], false);
    assert_eq!(ids(&after), ids(&before));
}

#[test]
fn a_walk_takes_a_subset_of_the_arms_the_search_takes() {
    let searched = statuses(&check(&[], false));
    let walked = spock(&["walk", SPEC, "--seed", "1", "--steps", "3", "--arms"], false);
    let walked = statuses(&walked);
    assert_eq!(walked.keys().collect::<Vec<_>>(), searched.keys().collect::<Vec<_>>());
    for (arm, status) in &walked {
        assert!(status == "taken" || status == "not_walked", "{arm}: {status}");
        if status == "taken" {
            assert_eq!(searched[arm], "taken", "{arm}");
        }
    }
}

#[test]
fn a_trace_says_exactly_which_arms_no_candidate_step_took() {
    // A walk's behavior, as a trace: three `step`s, so `k` stays `Low`.
    let walked = spock(&["walk", SPEC, "--seed", "1", "--steps", "3"], false);
    let lines: Vec<String> = walked["trace"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            serde_json::json!({ "action": s["action"], "args": s["args"], "state": s["state"] })
                .to_string()
        })
        .collect();
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("arms_trace.jsonl");
    std::fs::write(&path, lines.join("\n") + "\n").unwrap();
    let report = spock(&["trace", SPEC, path.to_str().unwrap(), "--arms"], false);
    assert_eq!(report["outcome"]["kind"], "matches", "{report}");
    let traced = statuses(&report);
    let searched = statuses(&check(&[], false));
    assert_eq!(traced.keys().collect::<Vec<_>>(), searched.keys().collect::<Vec<_>>());
    for (arm, status) in &traced {
        assert!(status == "taken" || status == "not_taken", "{arm}: {status}");
        if status == "taken" {
            assert_eq!(searched[arm], "taken", "{arm}");
        }
    }
    // No state the run could be in has `k == High`, so no step went through that arm.
    assert_eq!(traced["self.k#1"], "not_taken", "{report}");
}
