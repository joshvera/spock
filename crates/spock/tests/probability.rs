use std::process::Command;

use serde_json::{Value, json};

const SPEC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../specs/retrying_delivery.spock");

fn run(cmd: &str, model: &str, args: &[&str]) -> (bool, Value, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_spock"))
        .args([cmd, SPEC, "--model", model, "--json", "--ignore-expect"])
        .args(args)
        .output()
        .unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    let report = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {stderr}"));
    (out.status.success(), report, stderr)
}

#[test]
fn a_probability_verdict_is_not_a_single_violating_run() {
    let (ok, report, _) = run("check", "retry", &["--no-cache"]);
    assert!(ok && report["outcome"]["kind"] == "ok", "{report}");
    let (ok, report, stderr) = run("check", "may_park", &["--gpu", "--no-cache"]);
    assert!(!ok && stderr.contains("falling back to CPU"), "{stderr}");
    assert_eq!(report["outcome"], json!({"kind":"property","name":"State::has_a_chance"}));
    assert_eq!(report["trace_kind"], "probability_initial");
    assert_eq!(report["trace"].as_array().unwrap().len(), 1);
    assert!(report["back_to"].is_null());
    let (_, leaking, _) = run("check", "may_lose", &["--no-cache"]);
    assert_eq!(leaking["outcome"]["name"], "State::arrives");
    assert_eq!(leaking["unchecked"], json!([]));
}

#[test]
fn smt_refuses_random_models_instead_of_proving_a_probability() {
    for (cmd, extra) in [("prove", &[][..]), ("check", &["--symbolic"][..])] {
        let (ok, report, _) = run(cmd, "retry", extra);
        assert!(!ok, "{report}");
        assert_eq!(report["outcome"]["kind"], "error", "{report}");
        assert_eq!(report["unchecked"], json!(["State::arrives", "State::has_a_chance"]));
    }
}

#[test]
fn a_probability_check_reads_a_seen_set_that_packs_its_states() {
    let spec = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/packed_probability.spock");
    for pack in ["1", "0"] {
        let out = Command::new(env!("CARGO_BIN_EXE_spock"))
            .args(["check", spec, "--json", "--no-cache"])
            .env("SPOCK_PACK", pack)
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)));
        assert!(out.status.success(), "SPOCK_PACK={pack}: {report}");
        assert_eq!(report["outcome"]["kind"], "ok", "SPOCK_PACK={pack}: {report}");
    }
}
