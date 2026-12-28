//! Public diagnostics and expectation grading for RFD0009.
use serde_json::{Value, json};
use std::{fs, process::Command};

const SPEC: &str = r#"fn bump(n: Int) -> Int requires n >= 0 ensures result > n { n }
struct State { x: Int }
impl State {
    action init() -> State { State { x: 0 } }
    action next(self) -> State { State { x: bump(self.x) } }
}
model m { init = State::init; next = State::next; deadlock = false; expect = contract(bump); }
"#;

fn run(source: &str, args: &[&str], code: i32) -> Value {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("demo.spock"), source).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(root.path())
        .args(args)
        .args(["demo.spock", "--no-cache", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn failed_contract_keeps_its_trace_and_arguments_even_on_gpu_fallback() {
    let report = run(SPEC, &["check", "--ignore-expect", "--gpu"], 12);
    let failure = &report["outcome"];
    assert_eq!(failure["kind"], "contract");
    assert_eq!(failure["name"], "bump");
    assert_eq!(failure["clause"], "ensures");
    assert_eq!(failure["args"], json!([0]));
    assert_eq!(failure["result"], 0);
    assert_eq!(failure["location"]["line"], 1);
    assert_eq!(report["trace"][0]["state"], json!({"x":0}));
    assert_eq!(run(SPEC, &["check"], 0)["expectation_matched"], true);
}

fn solver() -> bool {
    Command::new("z3").arg("-version").output().is_ok_and(|r| r.status.success())
}

#[test]
fn named_expectations_apply_to_bounded_contract_checks() {
    if !solver() {
        return;
    }
    let report = run(SPEC, &["check", "--symbolic", "--depth", "3"], 0);
    assert_eq!(report["expectation_matched"], true);
    assert_eq!(report["outcome"]["clause"], "ensures");
    assert_eq!(report["outcome"]["location"]["column"], 40);
    assert_eq!(report["trace"][0]["state"]["x"], 0);
    let wrong = SPEC
        .replace("next(self) -> State", "next(self) -> State requires true")
        .replace("contract(bump)", "contract(State::next)");
    assert_eq!(run(&wrong, &["check", "--symbolic"], 1)["expectation_matched"], false);
}

#[test]
fn proof_checks_the_function_and_its_caller() {
    if !solver() {
        return;
    }
    let report = run(SPEC, &["prove", "--ignore-expect"], 12);
    let failures = report["failures"].as_array().unwrap();
    assert!(failures.iter().any(|f| f["target"] == "ensures bump" && f["action"].is_null()));
    assert!(
        failures.iter().any(|f| f["target"] == "requires bump" && f["action"] == "State::next")
    );
    let valid = SPEC
        .replace("{ n }", "{ n + 1 }")
        .replace("requires n >= 0", "requires true")
        .replace("expect = contract(bump);", "");
    let report = run(&valid, &["prove"], 0);
    assert!(report["proved"].as_u64().unwrap() > 0);
    assert_eq!(report["proved"], report["obligations"]);
}
