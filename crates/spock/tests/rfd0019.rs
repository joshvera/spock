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
