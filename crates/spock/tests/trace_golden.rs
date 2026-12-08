//! Golden reports of `spock trace --json`: one for each outcome kind in each mode (one trace,
//! `--depth-first`, `--log`s), with the exit code each gives (RFD0008, the report). A change
//! to the schema shows up here as a diff to review. `seconds` is zeroed.
//!
//! To rewrite the files after an intended change:
//! `cargo test -p spock-cli --test trace_golden -- --ignored bless`.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/trace")
}

/// Each case: its name, `spock trace`'s arguments after the spec, and the exit code.
const CASES: &[(&str, &[&str], i32)] = &[
    ("matches", &["matches.jsonl", "--model", "checked"], 0),
    ("gate_failed", &["matches.jsonl", "--model", "checked", "--require-all-actions"], 16),
    ("invariant", &["invariant.jsonl", "--model", "checked"], 12),
    ("step_property", &["step_property.jsonl", "--model", "checked"], 13),
    ("diverges", &["diverges.jsonl", "--model", "checked"], 14),
    ("mapping_error", &["mapping_error.jsonl", "--model", "mapped"], 17),
    ("strict_inconclusive", &["strict.jsonl", "--model", "m", "--strict"], 18),
    ("strict_matches", &["strict.jsonl", "--model", "m", "--strict", "--max-inconclusive", "1"], 0),
    ("strict_diverges", &["strict_fails.jsonl", "--model", "m", "--strict"], 14),
    ("error", &["error.jsonl", "--model", "checked"], 150),
    (
        "error_flag",
        &["matches.jsonl", "--model", "checked", "--depth-first", "--max-stutters", "0"],
        150,
    ),
    ("depth_first_matches", &["matches.jsonl", "--model", "checked", "--depth-first"], 0),
    ("depth_first_invariant", &["invariant.jsonl", "--model", "checked", "--depth-first"], 12),
    ("depth_first_diverges", &["diverges.jsonl", "--model", "checked", "--depth-first"], 14),
    ("logs_matches", &["--model", "checked", "--log", "a=a.jsonl", "--log", "b=b.jsonl"], 0),
    (
        "logs_diverges",
        &["--model", "checked", "--log", "a=a.jsonl", "--log", "b=b_diverges.jsonl"],
        14,
    ),
    ("logs_error", &["--model", "checked", "--log", "a=a.jsonl", "--log", "b=missing.jsonl"], 150),
    // A liveness part is listed under `unchecked`; past and branching properties are refused.
    ("unchecked_matches", &["matches.jsonl", "--model", "props"], 0),
    (
        "unchecked_gate_failed",
        &["matches.jsonl", "--model", "props", "--require-all-properties"],
        16,
    ),
    (
        "logs_unchecked_gate_failed",
        &[
            "--model",
            "props",
            "--log",
            "a=a.jsonl",
            "--log",
            "b=b.jsonl",
            "--require-all-properties",
        ],
        16,
    ),
    ("unchecked_invariant", &["invariant.jsonl", "--model", "props"], 12),
    // A gate says nothing on a run that fails first: the failure's exit and kind stand.
    ("unchecked_diverges", &["diverges.jsonl", "--model", "props", "--require-all-properties"], 14),
    (
        "unchecked_strict_inconclusive",
        &["strict.jsonl", "--model", "m_props", "--strict", "--require-all-properties"],
        18,
    ),
    (
        "unchecked_strict_diverges",
        &["strict_fails.jsonl", "--model", "m_props", "--strict", "--require-all-properties"],
        14,
    ),
    (
        "depth_first_unchecked_gate_failed",
        &["matches.jsonl", "--model", "props", "--depth-first", "--require-all-properties"],
        16,
    ),
    // The run leaves the constraint `spock check` explores `bounded` within.
    ("bounded_invariant", &["invariant.jsonl", "--model", "bounded"], 12),
    // A run can refute a past property or a branching one's `always` part, and the check
    // monitors neither, so both are refused rather than listed under `unchecked`.
    ("past_props_error", &["matches.jsonl", "--model", "past_props"], 150),
    ("branching_props_error", &["matches.jsonl", "--model", "branching_props"], 150),
];

/// The case's exit code and report, `seconds` zeroed.
fn run(args: &[&str]) -> (i32, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(dir())
        .env("SPOCK_CACHE_DIR", std::env::temp_dir().join("spock-trace-golden-cache"))
        .env("NO_COLOR", "1")
        .args([&["trace", "golden.spock", "--json"][..], args].concat())
        .output()
        .expect("spock runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut report: Value =
        serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{args:?}: {e}: {stdout}"));
    if report.get("seconds").is_some() {
        report["seconds"] = Value::from(0.0);
    }
    (output.status.code().unwrap_or(-1), report)
}

fn golden(name: &str) -> PathBuf {
    dir().join(format!("{name}.json"))
}

#[test]
fn every_outcome_and_mode_matches_its_golden_report() {
    for &(name, args, exit) in CASES {
        let (code, report) = run(args);
        assert_eq!(code, exit, "{name}: {report}");
        assert_eq!(report["version"], 3, "{name}");
        assert_eq!(report["outcome"]["kind"], kind(name), "{name}");
        let text = std::fs::read_to_string(golden(name))
            .unwrap_or_else(|e| panic!("{name}: {e}; bless the goldens"));
        let expected: Value = serde_json::from_str(&text).expect("a golden is JSON");
        assert_eq!(report, expected, "{name}: the report differs from {name}.json");
    }
}

/// The outcome kind a case's name ends with.
fn kind(name: &str) -> &'static str {
    [
        "matches",
        "gate_failed",
        "invariant",
        "step_property",
        "diverges",
        "mapping_error",
        "inconclusive",
        "error",
    ]
    .into_iter()
    .find(|k| name.ends_with(k) || name.ends_with(&format!("{k}_flag")))
    .unwrap_or_else(|| panic!("{name} names no kind"))
}

#[test]
fn the_modes_say_what_they_are() {
    let mode = |args: &[&str]| {
        let (_, v) = run(args);
        (v["mode"].as_str().unwrap().to_owned(), v["search"].as_str().unwrap().to_owned())
    };
    let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
    assert_eq!(mode(CASES[0].1), pair("trace", "breadth_first"));
    assert_eq!(mode(CASES[11].1), pair("trace", "depth_first"));
    assert_eq!(mode(CASES[14].1), pair("logs", "breadth_first"));
}

#[test]
#[ignore = "rewrites the golden files"]
fn bless() {
    for &(name, args, _) in CASES {
        let (_, report) = run(args);
        let text = serde_json::to_string_pretty(&report).expect("JSON") + "\n";
        std::fs::write(golden(name), text).expect("a golden");
    }
}
