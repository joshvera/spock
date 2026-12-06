//! `spock lint`: findings with a fix, a way to verify it, and measured reductions.

use std::process::Command;

use serde_json::Value;

fn lint(args: &[&str]) -> (i32, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .args(["lint", "--json"])
        .args(args)
        .output()
        .expect("spock runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let report = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout}"));
    (output.status.code().unwrap_or(-1), report)
}

#[test]
fn an_undeclared_symmetry_is_suggested_and_measured() {
    let (code, report) =
        lint(&["specs/two_phase.spock", "--model", "three_rms", "--measure", "100000"]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["version"], 1);
    let lints = report["lints"].as_array().unwrap();
    assert_eq!(lints.len(), 1, "{report}");
    let l = &lints[0];
    assert_eq!(l["code"], "symmetry-undeclared");
    assert_eq!(l["class"], "exact");
    assert!(l["fix"].as_str().unwrap().contains("symmetry = [RM];"), "{l}");
    let m = &l["measured"];
    assert_eq!(m["complete"], true, "{m}");
    assert_eq!(m["same_answer"], true, "{m}");
    let (without, with) = (m["without"]["distinct"].as_u64(), m["with"]["distinct"].as_u64());
    assert!(with.unwrap() < without.unwrap(), "{m}");
}

#[test]
fn a_choose_that_may_break_the_symmetry_is_a_soundness_warning() {
    let (code, report) =
        lint(&["crates/spock/tests/fixtures/symmetry_choose.spock", "--model", "sym"]);
    assert_eq!(code, 0, "{report}");
    let lints = report["lints"].as_array().unwrap();
    assert_eq!(lints.len(), 1, "{report}");
    let l = &lints[0];
    assert_eq!(l["code"], "symmetry-choose");
    assert_eq!(l["class"], "soundness");
    assert_eq!(l["location"]["line"], 22);
    assert!(l["verify"].as_str().unwrap().starts_with("model plain checks"), "{l}");
}

#[test]
fn the_fixture_shows_the_symmetry_hiding_a_violation() {
    // What the warning is for: the plain model fails, the symmetric one reports ok.
    let check = |model: &str| {
        Command::new(env!("CARGO_BIN_EXE_spock"))
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
            .args(["check", "crates/spock/tests/fixtures/symmetry_choose.spock", "--no-cache"])
            .args(["--model", model])
            .output()
            .expect("spock runs")
            .status
            .code()
    };
    assert_eq!(check("plain"), Some(12));
    assert_eq!(check("sym"), Some(0));
}

#[test]
fn a_type_a_choose_may_break_isnt_suggested() {
    let (_, report) =
        lint(&["crates/spock/tests/fixtures/symmetry_choose.spock", "--model", "plain"]);
    assert_eq!(report["lints"], serde_json::json!([]), "{report}");
}
