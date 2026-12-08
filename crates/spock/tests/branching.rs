use std::process::{Command, Output};

const SPEC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../specs/recovery_choices.spock");

fn spock(command: &str, model: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_spock"))
        .env("NO_COLOR", "1")
        .args([command, SPEC, "--model", model])
        .arg("--ignore-expect")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn recovery_is_a_branching_question_even_when_a_gpu_is_requested() {
    let out = spock("check", "recoverable", &["--json", "--no-cache", "--gpu"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["outcome"]["kind"], "ok");
    assert_eq!(json["unchecked"], serde_json::json!([]));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("branching-time") && stderr.contains("falling back to CPU"),
        "{stderr}"
    );

    let out = spock("check", "no_rollback", &["--no-cache"]);
    assert!(!out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("branching-time property State::both_exits is violated"), "{stdout}");
    assert!(!stdout.contains("a behavior that violates it"));
    let out = spock("check", "no_rollback", &["--no-cache", "--json"]);
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["outcome"]["kind"], "property");
    assert_eq!(json["outcome"]["name"], "State::both_exits");
    assert_eq!(json["trace_kind"], "branching_prefix");
    assert!(json["back_to"].is_null());
}

#[test]
fn smt_does_not_claim_a_branching_result() {
    if !Command::new("z3").arg("--version").output().is_ok_and(|o| o.status.success()) {
        return;
    }
    for (cmd, args) in [("prove", vec!["--json"]), ("check", vec!["--symbolic", "--json"])] {
        let out = spock(cmd, "no_rollback", &args);
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            json["unchecked"],
            serde_json::json!(["State::both_exits", "State::can_settle_in_one"]),
            "{json}"
        );
    }
}
