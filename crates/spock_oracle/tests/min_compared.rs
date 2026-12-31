//! A filter that selects nothing, or pairs for which no checker answers, cannot establish parity.

use std::process::Command;

fn oracle() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_spock_oracle"));
    cmd.current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    cmd
}

#[test]
fn an_empty_baseline_requires_explicit_opt_in() {
    let mut cmd = oracle();
    cmd.args(["--baseline", "unused", "--filter", "no-such-pair-in-this-suite"]);
    let run = cmd.output().unwrap();
    assert_eq!(run.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&run.stderr).contains("0 compared, below --min-compared 1"));
    assert!(cmd.args(["--min-compared", "0"]).output().unwrap().status.success());
}

#[test]
fn a_minimum_is_invalid_without_explicit_comparisons() {
    for mode in ["--smt-only", "--tlc-only"] {
        let run = oracle().args(["--examples", ".", mode, "--min-compared", "2"]).output().unwrap();
        assert_eq!(run.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&run.stderr).contains("--min-compared"));
    }
}

#[test]
fn skipped_pairs_do_not_satisfy_the_minimum() {
    // This pair explicitly disables TLC. Without everystate there is no reference verdict.
    // The paths satisfy CLI validation but no external executable needs to run.
    let run = oracle()
        .args([
            "--filter",
            "bcast_folklore.spock four",
            "--examples",
            ".",
            "--no-everystate",
            "--tlc",
            "Cargo.toml",
            "--class-path",
            ".",
            "--no-cache",
            "--spock",
            "unused",
            "--min-compared",
            "1",
        ])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(stdout.contains("1 skipped"), "{stdout}");
    assert!(String::from_utf8_lossy(&run.stderr).contains("0 compared, below --min-compared 1"));
}
