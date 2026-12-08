//! The JSON `spock check --json` prints, and its exit code, for one model of each kind of
//! answer: what a consumer such as a testbed harness reads. A change to it shows here as a
//! diff to review. `SPOCK_BLESS=1 cargo test -p spock-cli --test golden` writes the files
//! again. The time a check took is left out.

use std::process::Command;

use serde_json::Value;

/// Each case: its file name in `tests/golden/`, and the arguments after `spock check`.
const CASES: &[(&str, &[&str])] = &[
    ("invariant", &["specs/die_hard.spock"]),
    ("invariant_two_procs", &["specs/lost_update.spock", "--model", "two_procs"]),
    (
        "ok_cover_all_families",
        &["specs/lost_update.spock", "--model", "one_proc", "--cover", "guards,conditions,writes"],
    ),
    ("ok_cover_lock", &["specs/lock.spock", "--cover", "guards,conditions,writes"]),
    ("error_undefined", &["crates/spock/tests/fixtures/causes.spock", "--model", "undefined"]),
    ("error_limit", &["crates/spock/tests/fixtures/causes.spock", "--model", "limit"]),
    (
        "budget_stop",
        &["crates/spock/tests/fixtures/causes.spock", "--model", "budget", "--max-distinct", "5"],
    ),
];

/// `value` without the keys whose values are times.
fn timeless(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.remove("seconds");
            map.values_mut().for_each(timeless);
        }
        Value::Array(items) => items.iter_mut().for_each(timeless),
        _ => {}
    }
}

#[test]
fn check_json_matches_the_golden_files() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden");
    let bless = std::env::var_os("SPOCK_BLESS").is_some();
    let mut differ = Vec::new();
    for (name, args) in CASES {
        let out = Command::new(env!("CARGO_BIN_EXE_spock"))
            .current_dir(root)
            .arg("check")
            .args(*args)
            .args(["--json", "--no-cache", "--workers", "1", "--ignore-expect"])
            .output()
            .expect("spock runs");
        let mut report: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{name}: {e}: {}", String::from_utf8_lossy(&out.stderr)));
        timeless(&mut report);
        let got = serde_json::json!({ "exit": out.status.code(), "report": report });
        let text = serde_json::to_string_pretty(&got).expect("JSON") + "\n";
        let path = format!("{dir}/{name}.json");
        if bless {
            std::fs::write(&path, &text).expect("a golden file");
            continue;
        }
        let want = std::fs::read_to_string(&path).unwrap_or_default();
        if want != text {
            differ.push(format!("{name}: got\n{text}"));
        }
    }
    assert!(
        differ.is_empty(),
        "{} of {} differ from tests/golden (SPOCK_BLESS=1 to accept):\n{}",
        differ.len(),
        CASES.len(),
        differ.join("\n")
    );
}
