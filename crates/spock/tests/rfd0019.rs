//! RFD0019's two changes to `spock trace`: a line that matches only a stutter, and refused
//! inputs judged under `--log` after every other log (`--strict`). The files are the RFD's
//! worked example (`docs/rfds/rfd0019-example/`): two lanes of a bank store and a `last` log.

use std::path::{Path, PathBuf};
use std::process::Command;

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/rfd0019")
}

/// `spock trace bank.spock --model two_accounts ARGS`, run in the test files' directory: its
/// exit code and stdout.
fn trace(args: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(dir())
        .args(["trace", "bank.spock", "--model", "two_accounts"])
        .args(args)
        .output()
        .expect("spock runs");
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    (out.status.code().expect("an exit code"), text)
}

#[test]
fn an_unnamed_barrier_absorbs_a_step_and_a_stutter_line_does_not() {
    let logs = ["--log", "a=absorb_a.jsonl", "--log", "b=absorb_b.jsonl"];
    // The false pass the RFD describes: the unnamed barrier line takes b's lost deposit.
    let (unnamed, text) =
        trace(&[&logs[..], &["--log", "last=absorb_last_unnamed.jsonl"]].concat());
    assert_eq!(unnamed, 0, "{text}");
    let (stutter, text) = trace(&[&logs[..], &["--log", "last=absorb_last.jsonl"]].concat());
    assert_eq!(stutter, 14, "{text}");
}

#[test]
fn a_stutter_line_matches_a_stutter_and_no_step() {
    assert_eq!(trace(&["one_trace_stutter.jsonl"]).0, 0);
    let (code, text) = trace(&["one_trace_step.jsonl"]);
    assert_eq!(code, 14, "{text}");
}

#[test]
fn a_stutter_line_is_never_first_and_names_no_action() {
    let (code, text) = trace(&["stutter_first.jsonl"]);
    assert_eq!(code, 150);
    assert!(text.contains("a stutter line can't be the first"), "{text}");
    let (code, text) = trace(&["stutter_action.jsonl"]);
    assert_eq!(code, 150);
    assert!(text.contains("has no `action` or `args`"), "{text}");
}

#[test]
fn refusals_after_every_other_log_are_judged_under_log() {
    let args = [
        "--log",
        "a=a.jsonl",
        "--log",
        "b=b.jsonl",
        "--log",
        "last=probe_last.jsonl",
        "--strict",
        "--max-inconclusive",
        "2",
        "--json",
    ];
    let (code, text) = trace(&args);
    assert_eq!(code, 14, "{text}");
    let json: serde_json::Value = serde_json::from_str(&text).expect("JSON");
    let probes = json["strict"]["probes"].as_array().expect("probes");
    let verdicts: Vec<_> = probes.iter().map(|p| p["verdict"].as_str().unwrap()).collect();
    assert_eq!(verdicts, ["passed", "failed"]);
    assert!(probes.iter().all(|p| p["log"] == "last"));
    assert_eq!(json["outcome"]["refused"]["line"], 5);
}

#[test]
fn a_refusal_some_log_may_still_follow_is_an_error() {
    let args = [
        "--log",
        "a=misplaced_a.jsonl",
        "--log",
        "b=b.jsonl",
        "--log",
        "last=last.jsonl",
        "--strict",
    ];
    let (code, text) = trace(&args);
    assert_eq!(code, 150, "{text}");
    assert!(text.contains("must come after every event of every other log"), "{text}");
}

#[test]
fn strict_under_log_stays_breadth_first() {
    let args = [
        "--log",
        "a=a.jsonl",
        "--log",
        "b=b.jsonl",
        "--log",
        "last=probe_last.jsonl",
        "--strict",
        "--depth-first",
    ];
    assert_eq!(trace(&args).0, 150);
}

/// `spock types --lanes` on the example's model.
fn types(args: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(dir())
        .args(["types", "bank.spock", "--model", "two_accounts"])
        .args(args)
        .output()
        .expect("spock runs");
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    (out.status.code().expect("an exit code"), text)
}

#[test]
fn types_lanes_adds_a_shared_step_trait_beside_the_driver() {
    let (code, rust) = types(&["--lang", "rust", "--lanes"]);
    assert_eq!(code, 0, "{rust}");
    for want in [
        "pub enum Stepped {",
        "Took(Shown),",
        "pub fn bal_at(self, key: &Account, value: &i64) -> Self {",
        "pub trait Lanes: Sync {",
        "fn deposit(&self, a: Account, n: i64) -> Result<Stepped, DriverError>;",
        "fn deposit(&mut self, a: Account, n: i64) -> Result<Applied, DriverError>;",
        "pub fn dispatch_lanes<L: Lanes>(lanes: &L, action: &Action)",
    ] {
        assert!(rust.contains(want), "no {want:?} in\n{rust}");
    }
    assert!(!types(&["--lang", "rust"]).1.contains("trait Lanes"));
    let (code, ts) = types(&["--driver", "--lanes"]);
    assert_eq!(code, 0, "{ts}");
    for want in
        ["export type Stepped =", "export interface Lanes {", "export function dispatchLanes("]
    {
        assert!(ts.contains(want), "no {want:?} in\n{ts}");
    }
    let (code, text) = types(&["--lanes"]);
    assert_eq!(code, 2, "{text}");
    assert!(text.contains("needs --driver"), "{text}");
}

#[test]
fn a_lane_with_only_its_initial_line_precedes_every_refusal() {
    let args = ["--log", "a=empty_lane.jsonl", "--log", "last=empty_last.jsonl", "--strict"];
    let (code, text) = trace(&args);
    assert_eq!(code, 0, "{text}");
}
