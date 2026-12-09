//! `spock check --cover F --walk-seeds A..B` and `--walk-plans`: many walks against goals
//! generated once give, walk by walk, the report `--walk-seed` gives for each alone.

use std::io::Write as _;
use std::process::{Command, Stdio};

use serde_json::Value;

const FAMILIES: &str = "guards,writes";

fn spock(args: &[&str], stdin: Option<&str>) -> (i32, Vec<Value>) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .args(["check", "--json", "--no-cache"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spock runs");
    let mut input = child.stdin.take().expect("stdin");
    input.write_all(stdin.unwrap_or("").as_bytes()).expect("stdin written");
    drop(input);
    let output = child.wait_with_output().expect("spock runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines = stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}")))
        .collect();
    (output.status.code().unwrap_or(-1), lines)
}

/// A report without its times, which no two runs share.
fn timeless(mut v: Value) -> Value {
    v.as_object_mut().map(|o| o.remove("seconds"));
    if let Some(c) = v.get_mut("coverage").and_then(Value::as_object_mut) {
        c.remove("seconds");
    }
    v
}

fn alone(spec: &str, seed: u64, extra: &[&str]) -> (i32, Value) {
    let seed = seed.to_string();
    let args = [&["--cover", FAMILIES, "--walk-seed", &seed, spec][..], extra].concat();
    let (code, mut lines) = spock(&args, None);
    assert_eq!(lines.len(), 1, "{lines:?}");
    (code, timeless(lines.remove(0)))
}

#[test]
fn a_batch_gives_each_walk_the_report_it_gets_alone() {
    let spec = "specs/two_phase.spock";
    let (code, batch) = spock(
        &["--cover", FAMILIES, "--walk-seeds", "1000..1012", "--walk-steps", "40", spec],
        None,
    );
    assert_eq!(code, 0);
    assert_eq!(batch.len(), 12);
    let mut reached = 0;
    for (k, line) in batch.into_iter().enumerate() {
        let (code, one) = alone(spec, 1000 + k as u64, &["--walk-steps", "40"]);
        assert_eq!(code, 0, "{one}");
        assert_eq!(timeless(line), one, "seed {}", 1000 + k);
        reached += one["coverage"]["guards"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|g| g["status"] == "reached")
            .count();
    }
    assert!(reached > 0, "no walk reached a guard goal");
}

#[test]
fn each_step_lists_what_the_pick_chose_among_and_the_one_taken() {
    let (code, lines) =
        spock(&["--cover", "guards", "--walk-seeds", "5..=6", "specs/two_phase.spock"], None);
    assert_eq!(code, 0);
    assert_eq!(lines.len(), 2);
    for line in &lines {
        let walk = &line["walk"];
        let steps = walk["steps"].as_array().unwrap();
        assert_eq!(walk["taken"].as_u64().unwrap() as usize, steps.len());
        assert_eq!(walk["max_steps"], 60);
        assert!(!steps.is_empty());
        for step in steps {
            let offered = step["offered"].as_array().unwrap();
            assert!(offered.iter().all(|o| o["moves"].as_u64().unwrap() >= 1), "{step}");
            assert!(offered.iter().any(|o| o["action"] == step["taken"]), "{step}");
            // Goal actions are never picked, so never offered.
            assert!(offered.iter().all(|o| !o["action"].as_str().unwrap().contains('@')), "{step}");
        }
    }
    assert_eq!(lines[0]["walk"]["seed"], 5);
    assert_eq!(lines[1]["walk"]["seed"], 6);
}

#[test]
fn plans_give_each_walk_its_own_steps_and_weights() {
    let spec = "specs/two_phase.spock";
    let plans = "{\"seed\": 3, \"steps\": 12, \"weights\": {\"tm_commit\": 9}}\n\n{\"seed\": 4}\n";
    let (code, lines) =
        spock(&["--cover", FAMILIES, "--walk-plans", "-", "--walk-steps", "20", spec], Some(plans));
    assert_eq!(code, 0);
    assert_eq!(lines.len(), 2);
    let (_, first) = alone(spec, 3, &["--walk-steps", "12", "--walk-weight", "tm_commit=9"]);
    assert_eq!(timeless(lines[0].clone()), first);
    assert_eq!(first["walk"]["weights"].as_object().unwrap().len(), 1, "{}", first["walk"]);
    let (_, second) = alone(spec, 4, &["--walk-steps", "20"]);
    assert_eq!(timeless(lines[1].clone()), second);
}

/// A misspelled key is an error, not a walk at the defaults (Dec 8 adversarial review).
#[test]
fn a_plan_with_an_unknown_key_is_refused() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .args(["check", "--json", "--no-cache", "--cover", "guards", "--walk-plans", "-"])
        .arg("specs/two_phase.spock")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spock runs");
    let plan = "{\"seed\": 3, \"weight\": {\"tm_commit\": 9}}\n";
    child.stdin.take().expect("stdin").write_all(plan.as_bytes()).expect("stdin written");
    let output = child.wait_with_output().expect("spock runs");
    assert_ne!(output.status.code(), Some(0));
    assert!(output.stdout.is_empty(), "{}", String::from_utf8_lossy(&output.stdout));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("line 1: unknown key \"weight\""), "{stderr}");
}

#[test]
fn a_model_no_walk_takes_gives_every_seed_its_refusal() {
    let spec = "crates/spock/tests/fixtures/symmetry_choose.spock";
    let (code, lines) =
        spock(&["--cover", "guards", "--model", "sym", "--walk-seeds", "0..3", spec], None);
    assert_eq!(lines.len(), 3);
    for (k, line) in lines.into_iter().enumerate() {
        let (alone_code, one) = alone(spec, k as u64, &["--model", "sym"]);
        assert_eq!(code, alone_code);
        assert_ne!(code, 0);
        assert_eq!(timeless(line), one);
    }
}

#[test]
fn walk_seeds_need_json_and_a_range() {
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_spock"))
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
            .args(args)
            .output()
            .expect("spock runs")
            .status
            .code()
    };
    let spec = "specs/two_phase.spock";
    assert_ne!(run(&["check", "--cover", "guards", "--walk-seeds", "0..3", spec]), Some(0));
    assert_ne!(
        run(&["check", "--json", "--cover", "guards", "--walk-seeds", "3..3", spec]),
        Some(0)
    );
    assert_ne!(
        run(&[
            "check",
            "--json",
            "--cover",
            "guards",
            "--walk-seed",
            "1",
            "--walk-seeds",
            "0..3",
            spec
        ]),
        Some(0)
    );
}

#[test]
fn a_brief_line_lists_the_goals_the_full_report_gives_as_reached() {
    let spec = "specs/two_phase.spock";
    let args = ["--cover", FAMILIES, "--walk-seeds", "20..24", spec];
    let (_, full) = spock(&args, None);
    let (code, brief) = spock(&[&args[..], &["--walk-brief"]].concat(), None);
    assert_eq!(code, 0);
    assert_eq!(brief.len(), 4);
    for (f, b) in full.iter().zip(&brief) {
        assert_eq!(b["walk"], f["walk"]);
        assert_eq!(b["outcome"], f["outcome"]);
        assert_eq!(b["seed"], f["walk"]["seed"]);
        let cov = &f["coverage"];
        let mut want: Vec<Value> = Vec::new();
        for key in ["guards", "writes"] {
            want.extend(
                cov[key]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|g| g["status"] == "reached")
                    .map(|g| g["id"].clone()),
            );
        }
        let mut got = b["reached"].as_array().unwrap().clone();
        let key = |v: &Value| v.as_str().unwrap().to_owned();
        got.sort_by_key(key);
        want.sort_by_key(key);
        assert_eq!(got, want);
        assert!(got.len() > 1);
    }
}

#[test]
fn gating_reached_goals_changes_no_walk() {
    // A walk skips a goal's bind once it has seen every step the bind makes (`Inst::Gate`);
    // `SPOCK_GATES=0` evaluates every goal at every state, as a walk did before.
    let run = |gates: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_spock"))
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
            .env("SPOCK_GATES", gates)
            .args(["check", "--json", "--no-cache", "--cover", FAMILIES])
            .args(["--walk-seeds", "40..56", "specs/two_phase.spock"])
            .output()
            .expect("spock runs");
        assert!(output.status.success());
        let lines: Vec<Value> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(|l| timeless(serde_json::from_str(l).expect("a JSON line")))
            .collect();
        lines
    };
    let (gated, ungated) = (run("1"), run("0"));
    assert_eq!(gated.len(), 16);
    assert_eq!(gated, ungated);
}

/// A walk checks every state it takes as a check would: an invariant it breaks, at the initial
/// state or later, or a step property, is its outcome (exit 12 or 13), never `ok` (Dec 8
/// review: `--walk-seed` walked a program whose checks were cleared).
#[test]
fn a_walk_that_breaks_a_check_says_so() {
    let spec = "crates/spock/tests/fixtures/walk_violated.spock";
    for (model, kind, name, code) in [
        ("later", "invariant", "State::small", 12),
        ("initial", "invariant", "State::start", 12),
        ("stepped", "step_property", "State::steady", 13),
        // A property's safety parts are the walk's invariants and step properties too.
        ("property_later", "invariant", "State::stays_small", 12),
        ("property_stepped", "step_property", "State::moves_steadily", 13),
    ] {
        // `stepped` takes `jump` at x = 2 on some seed: find one, then check it alone.
        let found = (0..64u64).find_map(|seed| {
            let (got, report) = alone(spec, seed, &["--model", model]);
            (report["outcome"]["kind"] != "ok").then_some((seed, got, report))
        });
        let (seed, got, report) = found.unwrap_or_else(|| panic!("{model}: every walk passed"));
        assert_eq!(got, code, "{model}: {report}");
        assert_eq!(report["outcome"]["kind"], kind, "{model}: {report}");
        assert_eq!(report["outcome"]["name"], name, "{model}: {report}");
        let s = seed.to_string();
        let (got, batch) = spock(
            &["--cover", FAMILIES, "--walk-seeds", &format!("{s}..={s}"), "--model", model, spec],
            None,
        );
        assert_eq!(got, code, "{model}");
        assert_eq!(timeless(batch[0].clone()), report, "{model}: batch and alone differ");
    }
    let (_, report) = alone(spec, 0, &["--model", "later"]);
    assert_eq!(report["walk"]["stopped"], "violated", "{report}");
    assert_eq!(report["walk"]["taken"], 5, "the walk ends at the state that breaks it");
}

#[test]
fn a_walk_lists_the_properties_it_cannot_decide() {
    // `ends` is violated (x stops at 8), but only the whole graph shows it: each walk is `ok`
    // and says so of `ends`, as `--max-distinct` does when it stops short.
    let spec = "crates/spock/tests/fixtures/walk_violated.spock";
    let (code, report) = alone(spec, 0, &["--model", "liveness"]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["outcome"]["kind"], "ok", "{report}");
    assert_eq!(report["unchecked"], serde_json::json!(["State::ends"]), "{report}");
    let (code, batch) =
        spock(&["--cover", FAMILIES, "--walk-seeds", "0..3", "--model", "liveness", spec], None);
    assert_eq!(code, 0);
    for line in batch {
        assert_eq!(line["unchecked"], serde_json::json!(["State::ends"]), "{line}");
    }
    // A branching property with model fairness: `spock check` refuses the model; a walk,
    // which decides no branching property, lists it unchecked instead.
    let (code, report) = alone(spec, 0, &["--model", "branching_fair"]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["outcome"]["kind"], "ok", "{report}");
    assert_eq!(report["unchecked"], serde_json::json!(["State::can_end"]), "{report}");
    // The search decides `ends`.
    let (code, lines) = spock(&["--model", "liveness", spec], None);
    assert_eq!(lines[0]["outcome"]["kind"], "property", "{:?}", lines[0]);
    assert_ne!(code, 0);
}
