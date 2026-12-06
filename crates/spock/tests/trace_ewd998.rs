//! RFD0008 Slice 2's acceptance test: EWD998ChanTrace's log, in the implementation's own
//! terms, checked against EWD998Chan through the model's `log` action, gives TLC's answers.
//! The expected answers are TLC's, from `fixtures/ewd998_trace/tlc/compare-2026-12-06.txt`.

use std::{path::Path, process::Command};

use serde_json::Value;

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ewd998_trace");

fn lines() -> Vec<Value> {
    let text = std::fs::read_to_string(Path::new(DIR).join("ewd998_chan_trace.jsonl")).unwrap();
    text.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

/// `spock trace` on `lines`: the exit code, and the line it diverges at.
fn check(lines: &[Value]) -> (i32, Option<u32>) {
    let dir = tempfile::tempdir().unwrap();
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(dir.path().join("log.jsonl"), text).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(dir.path())
        .env("SPOCK_CACHE_DIR", dir.path().join("cache"))
        .env("NO_COLOR", "1")
        .args([
            "trace",
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../specs/ewd998_chan.spock"),
            "log.jsonl",
        ])
        .args(["--model", "trace"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let at = stdout
        .split("no behavior of trace matches line ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|n| n.parse().ok());
    (output.status.code().unwrap_or(-1), at)
}

/// The message of 0-based line `i`.
fn msg(lines: &mut [Value], i: usize) -> &mut Value {
    let line = lines[i]["line"].as_object_mut().unwrap();
    line.values_mut().next().unwrap().get_mut("msg").unwrap()
}

#[test]
fn the_implementations_log_is_accepted_as_tlc_accepts_it() {
    let lines = lines();
    assert_eq!(lines.len(), 654);
    assert_eq!(check(&lines), (0, None));
}

#[test]
fn mutated_logs_get_tlcs_answers_at_tlcs_lines() {
    // Each: a mutation, and TLC's answer: None to accept, or the line it rejects at.
    type Mutation = fn(&mut Vec<Value>);
    let cases: [(&str, Mutation, Option<u32>); 12] = [
        ("q of line 185", |l| bump_q(l, 185), Some(186)),
        ("q of line 628", |l| bump_q(l, 628), None),
        ("color of line 14", |l| flip_color(l, 14), Some(15)),
        ("color of line 413", |l| flip_color(l, 413), None),
        ("swap 16, 17", |l| l.swap(16, 17), Some(17)),
        ("swap 46, 47", |l| l.swap(46, 47), None),
        ("drop 215", |l| drop(l.remove(215)), Some(216)),
        ("drop 306", |l| drop(l.remove(306)), None),
        ("receiver of line 409", |l| shift(l, 409, "rcv", 4), Some(410)),
        ("deactivated node of line 354", |l| shift(l, 354, "node", 2), Some(355)),
        ("failure at line 115", |l| l[115] = serde_json::json!({"line": "Failed"}), Some(116)),
        ("failure at line 379", |l| l[379] = serde_json::json!({"line": "Failed"}), Some(380)),
    ];
    for (what, mutate, tlc) in cases {
        let mut lines = lines();
        mutate(&mut lines);
        let want = match tlc {
            None => (0, None),
            Some(line) => (14, Some(line)),
        };
        assert_eq!(check(&lines), want, "{what}");
    }
}

/// The token's q plus one, as `mutants.py` changed it.
fn bump_q(lines: &mut [Value], i: usize) {
    let q = &mut msg(lines, i)["LogTok"]["q"];
    *q = (q.as_i64().unwrap() + 1).into();
}

fn flip_color(lines: &mut [Value], i: usize) {
    let color = &mut msg(lines, i)["LogTok"]["color"];
    *color = if color == "White" { "Black".into() } else { "White".into() };
}

/// A node field of line `i`, moved `by` nodes on, as `mutants.py` moved it.
fn shift(lines: &mut [Value], i: usize, field: &str, by: i64) {
    let line = lines[i]["line"].as_object_mut().unwrap();
    let v = &mut line.values_mut().next().unwrap()[field];
    *v = ((v.as_i64().unwrap() + by) % 5).into();
}
