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
fn successful_witnesses_replay_with_actions_arguments_and_states() {
    use serde_json::{Value, json};
    use std::process::Command;
    let spec = concat!(env!("CARGO_MANIFEST_DIR"), "/../../specs/fair_recovery.spock");
    let check = |model: &str, flags: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_spock"))
            .args(["check", spec, "--model", model, "--no-cache"])
            .arg("--ignore-expect")
            .args(flags)
            .output()
            .unwrap()
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("witness.jsonl");
    for (model, name, kind, dest) in [
        ("ordinary", "State::can_park", "reachability", 1),
        ("fair", "State::fair_repair", "fair_reachability", 2),
    ] {
        let r = check(model, &["--json", "--gpu"]);
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        assert!(String::from_utf8_lossy(&r.stderr).contains("falling back to CPU"));
        let r: Value = serde_json::from_slice(&r.stdout).unwrap();
        assert_eq!(r["outcome"]["kind"], "ok");
        assert_eq!((&r["trace"], &r["unchecked"]), (&json!([]), &json!([])));
        let [w] = r["witnesses"].as_array().unwrap().as_slice() else { panic!("{r}") };
        assert_eq!(w["name"], name);
        assert_eq!(w["kind"], kind);
        let steps = w["trace"].as_array().unwrap();
        assert_eq!(steps.len(), 2);
        assert_eq!(
            steps[1],
            json!({"action":"State::move_to","args":[dest],"state":{"phase":dest}})
        );
        let replay = |steps: &[Value]| {
            std::fs::write(
                &path,
                steps.iter().map(Value::to_string).collect::<Vec<_>>().join("\n"),
            )
            .unwrap();
            // Same Init and Next, no graph properties: replay checks the prefix, not fairness.
            Command::new(env!("CARGO_BIN_EXE_spock"))
                .args(["trace", spec])
                .arg(&path)
                .args(["--model", "plant", "--json"])
                .output()
                .unwrap()
        };
        let replayed = replay(steps);
        assert!(replayed.status.success(), "{}", String::from_utf8_lossy(&replayed.stdout));
        let report: Value = serde_json::from_slice(&replayed.stdout).unwrap();
        assert_eq!(report["matched"], 2);
        let mut wrong = steps.clone();
        wrong[1]["args"] = json!([99]);
        assert_eq!(replay(&wrong).status.code(), Some(14));

        let human = check(model, &[]);
        assert!(human.status.success());
        let text = String::from_utf8(human.stdout).unwrap();
        assert!(text.contains(&format!("{name}: a shortest path from Init")), "{text}");
        assert_eq!(text.contains("with a fair continuation"), model == "fair");
    }
    let out = check("unfair_parking", &["--json"]);
    assert_eq!(out.status.code(), Some(13));
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["trace_kind"], "branching_prefix");
    assert!(r.get("witnesses").is_none());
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
