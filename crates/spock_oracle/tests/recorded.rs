//! A recording must supply exactly one complete answer for every selected configuration.

use std::{fs, process::Command};

use serde_json::{Value, json};

fn oracle() -> Command {
    Command::new(env!("CARGO_BIN_EXE_spock_oracle"))
}

#[test]
fn recorded_references_cannot_be_mixed_with_live_checkers_or_recording() {
    for conflict in ["--baseline", "--examples", "--java", "--record"] {
        let run = oracle().args(["--answers", "unused", conflict, "."]).output().unwrap();
        assert_eq!(run.status.code(), Some(2), "{conflict}");
        assert!(String::from_utf8_lossy(&run.stderr).contains("cannot be used with"));
    }
    let run = oracle()
        .args(["--examples", ".", "--record", "unused", "--min-compared", "1"])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(2));
}

#[test]
fn invalid_answers_fail_even_with_a_zero_minimum() {
    let file = std::env::temp_dir().join(format!("spock-answers-{}.json", std::process::id()));
    let entry = json!({
        "spock":"specs/die_hard.spock", "model":"die_hard",
        "tla":"specifications/DieHard/DieHard.tla", "cfg":"specifications/DieHard/DieHard.cfg",
        "answer":{"kind":"invariant", "trace":7}
    });
    let changed = |field: &str, value: Value| {
        let mut other = entry.clone();
        other[field] = value;
        other
    };
    let conflicting = changed("answer", json!({"kind":"ok", "depth":2, "distinct":3}));
    for (answers, expected) in [
        (vec![], "no recorded"),
        (vec![entry.clone(), entry.clone()], "duplicate"),
        (vec![entry.clone(), conflicting], "duplicate"),
        (vec![changed("action_composition", json!(true))], "no recorded"),
        (vec![changed("edits", json!(", without SYMMETRY"))], "no recorded"),
        (vec![changed("cfg", json!("Other.cfg"))], "no recorded"),
        (vec![changed("answer", json!({"kind":"error"}))], "no verdict"),
        (vec![changed("answer", json!({"kind":"not_run"}))], "no verdict"),
        (vec![changed("answer", json!({"kind":"ok"}))], "missing distinct"),
        (vec![changed("answer", json!({"kind":"invariant"}))], "missing safety"),
        (vec![changed("answer", json!({"kind":"temporal","unchecked":["p"]}))], "unchecked"),
    ] {
        let recorded = json!({"tlc":"test", "examples":"abc", "answers":answers});
        fs::write(&file, recorded.to_string()).unwrap();
        let run = oracle()
            .arg("--answers")
            .arg(&file)
            .args([
                "--filter",
                "die_hard.spock die_hard",
                "--spock",
                "unused",
                "--min-compared",
                "0",
            ])
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert_eq!(run.status.code(), Some(1), "{recorded}: {stderr}");
        assert!(stderr.contains(expected), "{recorded}: {stderr}");
    }
    fs::remove_file(file).unwrap();
}
