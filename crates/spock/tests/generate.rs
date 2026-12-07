//! Discovery and execution are separate; no missing opportunity becomes unreachable.
use serde_json::Value;
use std::process::Command;

const SPEC: &str = r#"
struct State { x: 0..=3 }
impl State {
    action init() -> State { State { x: 0 } }
    action step(self) -> State {
        require self.x < 3;
        Self { ..self, x: self.x + 1 }
    }
    action never(self) -> State { require false; self }
    action next(self) -> State { any { self.step(), self.never() } }
    fn low(self) -> Bool { self.x <= 1 }
}
model base { init = State::init; next = State::next; deadlock = false; }
model limited { ..base; constraints = [State::low]; }
model hiding { ..base; hidden = [State::step]; }
"#;

fn call(path: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_spock"))
        .arg("generate")
        .arg(path)
        .args(args)
        .arg("--json")
        .output()
        .unwrap()
}

fn json(path: &std::path::Path, args: &[&str]) -> Value {
    let run = call(path, args);
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    serde_json::from_slice(&run.stdout).unwrap()
}

fn ids(v: &Value) -> Vec<&str> {
    v["opportunities"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()).collect()
}

#[test]
fn discovery_is_deterministic_and_does_not_search() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("counter.spock");
    std::fs::write(&path, SPEC).unwrap();
    let one = call(&path, &["--model", "base"]);
    let two = call(&path, &["--model", "base"]);
    assert!(one.status.success());
    assert_eq!(one.stdout, two.stdout);
    let v: Value = serde_json::from_slice(&one.stdout).unwrap();
    assert_eq!(v["search"]["performed"], false);
    assert!(v["search"]["model_check"].is_null());
    assert!(ids(&v).iter().any(|id| id.starts_with("State::never.action.")));
    for c in v["opportunities"].as_array().unwrap() {
        assert_eq!(c["status"], "not_searched");
        assert!(c.get("replay").is_none());
        let lo = c["source"]["start_byte"].as_u64().unwrap() as usize;
        let hi = c["source"]["end_byte"].as_u64().unwrap() as usize;
        assert_eq!(c["source"]["text"], &SPEC[lo..hi]);
    }
}

#[test]
fn search_and_budget_keep_every_id() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("counter.spock");
    std::fs::write(&path, SPEC).unwrap();
    let planned = json(&path, &["--model", "base"]);
    let full = json(&path, &["--model", "base", "--search"]);
    let capped = json(&path, &["--model", "base", "--search", "--max-distinct", "1"]);
    assert_eq!(ids(&planned), ids(&full));
    assert_eq!(ids(&planned), ids(&capped));
    assert!(
        full["opportunities"].as_array().unwrap().iter().any(|c| c["id"]
            .as_str()
            .unwrap()
            .starts_with("State::never.action.")
            && c["status"] == "unreachable")
    );
    assert!(
        capped["opportunities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["status"] == "budget_exhausted")
    );
    for c in capped["opportunities"].as_array().unwrap() {
        if c["status"] != "reached" {
            assert!(c.get("replay").is_none());
        }
    }
    let guard = ids(&planned).into_iter().find(|id| id.starts_with("State::step.guard1.")).unwrap();
    let selected = json(&path, &["--model", "base", "--test", guard]);
    assert_eq!(ids(&selected), [guard]);
    let case = &selected["opportunities"][0];
    assert_eq!(case["status"], "reached");
    assert_eq!(case["replay"]["expected"], "refused");
    for input in case["replay"]["prefix"].as_array().unwrap() {
        assert_eq!(input.as_object().unwrap().len(), 2);
        assert!(!input["action"].as_str().unwrap().contains("init"));
        assert!(input.get("state").is_none());
    }
    let other_scope = json(&path, &["--model", "limited"]);
    assert_ne!(planned["scope"], other_scope["scope"]);
    let constrained = json(&path, &["--model", "limited", "--search"]);
    assert!(
        constrained["opportunities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["status"] == "unreachable_within_constraints")
    );
}

#[test]
fn unknown_ids_and_unsupported_criteria_are_not_empty_successes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("counter.spock");
    std::fs::write(&path, SPEC).unwrap();
    let unknown = call(&path, &["--model", "base", "--test", "State::missing.action"]);
    assert_eq!(unknown.status.code(), Some(150));
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("unknown test ID"));
    let unsupported = call(&path, &["--model", "base", "--criteria", "values"]);
    assert_eq!(unsupported.status.code(), Some(2));
    let hidden = json(&path, &["--model", "hiding"]);
    assert_eq!(hidden["strict_refusal"], "unsupported_hidden_actions");
    let action = hidden["opportunities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"].as_str().unwrap().starts_with("State::step.action."))
        .unwrap();
    assert_eq!(action["status"], "unsupported");
    assert_eq!(action["reason"], "hidden_action");
    assert!(action.get("replay").is_none());
}

#[test]
fn failed_model_check_does_not_erase_inventory() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("broken.spock");
    let text =
        SPEC.replace("deadlock = false; }", "deadlock = false; invariants = [State::low]; }");
    std::fs::write(&path, text).unwrap();
    let planned = json(&path, &["--model", "base"]);
    let failed = call(&path, &["--model", "base", "--search"]);
    assert_eq!(failed.status.code(), Some(150));
    let v: Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(ids(&planned), ids(&v));
    assert!(v["opportunities"].as_array().unwrap().iter().all(|c| c["status"] == "search_failed"));
}

#[test]
fn imports_use_captured_bytes_and_goal_edits_change_identity() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("root.spock");
    let imported = dir.path().join("counter.spock");
    std::fs::write(&imported, SPEC).unwrap();
    std::fs::write(&path, "use counter; model root { init = counter::State::init; next = counter::State::next; deadlock = false; }").unwrap();
    let first = json(&path, &["--model", "root"]);
    let guard_id = ids(&first)
        .into_iter()
        .find(|id| id.starts_with("counter::State::step.guard1."))
        .unwrap()
        .to_owned();
    let guard =
        first["opportunities"].as_array().unwrap().iter().find(|c| c["id"] == guard_id).unwrap();
    assert_eq!(guard["source"]["file"], imported.to_str().unwrap());
    assert_eq!(guard["source"]["text"], "self.x < 3");
    // Editing another declaration doesn't redefine this predicate's identity.
    std::fs::write(&imported, format!("// an unrelated comment\n{SPEC}")).unwrap();
    let shifted = json(&path, &["--model", "root"]);
    assert!(ids(&shifted).contains(&guard_id.as_str()));
    assert_ne!(first["scope"], shifted["scope"]);
    std::fs::write(&imported, SPEC.replace("self.x < 3", "self.x < 2")).unwrap();
    let changed = json(&path, &["--model", "root"]);
    assert!(!ids(&changed).contains(&guard_id.as_str()));
    assert_eq!(call(&path, &["--model", "root", "--test", &guard_id]).status.code(), Some(150));
}

#[test]
fn hidden_probes_remain_listed_and_hidden_prefixes_are_not_drivable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hidden.spock");
    std::fs::write(&path, SPEC).unwrap();
    let v = json(&path, &["--model", "hiding", "--search"]);
    let goals = v["opportunities"].as_array().unwrap();
    assert!(goals.iter().any(|c| c["action"] == "State::step"
        && c["kind"] == "guard"
        && c["status"] == "unsupported"
        && c["reason"] == "hidden_action"));
    assert!(
        goals.iter().filter(|c| c["action"] == "State::step").all(|c| c.get("replay").is_none())
    );
}

#[test]
fn step_constraints_keep_inventory_but_do_not_claim_stutter_probes_were_searched() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("steps.spock");
    let source = SPEC.replace(
        "fn low(self)",
        "fn rises(self, after: State) -> Bool { after.x > self.x } fn low(self)",
    );
    std::fs::write(
        &path,
        format!("{source} model rising {{ ..base; step_constraints = [State::rises]; }}"),
    )
    .unwrap();
    let planned = json(&path, &["--model", "rising"]);
    let searched = json(&path, &["--model", "rising", "--search"]);
    assert_eq!(ids(&planned), ids(&searched));
    assert!(
        searched["opportunities"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["kind"] != "action")
            .all(|c| c["status"] == "unsupported" && c["reason"] == "step_constraints_for_probes")
    );
}

#[test]
fn non_method_actions_have_explicit_probe_scope_without_panics() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("free.spock");
    std::fs::write(
        &path,
        "
        struct State { x: Int }
        action reset() -> State { require true; State { x: 0 } }
        impl State {
            action init() -> State { State { x: 0 } }
            action next(self) -> State { reset() }
        }
        model m { init = State::init; next = State::next; deadlock = false; }
    ",
    )
    .unwrap();
    let v = json(&path, &["--model", "m", "--search"]);
    assert!(!v["unsupported_probe_actions"].as_array().unwrap().is_empty());
    assert!(v["opportunities"].as_array().unwrap().iter().all(|c| c["kind"] == "action"));
}

#[test]
fn write_candidate_truncation_is_visible_even_without_search() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wide.spock");
    let fields = (0..80).map(|i| format!("x{i}: Bool")).collect::<Vec<_>>().join(",");
    let init = (0..80).map(|i| format!("x{i}: false")).collect::<Vec<_>>().join(",");
    let update = (0..80).map(|i| format!("x{i}: !self.x{i}")).collect::<Vec<_>>().join(",");
    std::fs::write(
        &path,
        format!(
            "
        struct State {{ {fields} }}
        impl State {{
            action init() -> State {{ State {{ {init} }} }}
            action flip(self) -> State {{ Self {{ ..self, {update} }} }}
            action next(self) -> State {{ self.flip() }}
        }}
        model m {{ init = State::init; next = State::next; deadlock = false; }}
    "
        ),
    )
    .unwrap();
    let v = json(&path, &["--model", "m", "--criteria", "writes"]);
    assert_eq!(v["search"]["performed"], false);
    assert_eq!(
        v["opportunities"].as_array().unwrap().iter().filter(|c| c["kind"] == "write").count(),
        200
    );
    assert!(
        v["truncated"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["action"] == "State::flip" && t["omitted"].as_u64().unwrap() > 0)
    );
}

#[test]
fn typed_word_inputs_use_the_trace_encoding_not_rounded_json_numbers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("word.spock");
    std::fs::write(
        &path,
        "
        struct State { done: Bool }
        impl State {
            action init() -> State { State { done: false } }
            action mark(self, n: u64) -> State { require !self.done; Self { done: true } }
            action next(self) -> State { self.mark(18446744073709551615u64) }
        }
        model m { init = State::init; next = State::next; deadlock = false; }
    ",
    )
    .unwrap();
    let v = json(&path, &["--model", "m", "--criteria", "actions", "--search"]);
    let c = v["opportunities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["action"] == "State::mark")
        .unwrap();
    assert_eq!(
        c["replay"]["trigger"]["args"][0],
        serde_json::json!({"type":"u64","value":"18446744073709551615"})
    );
}

#[test]
fn unsupported_criteria_and_random_models_are_explicit_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("random.spock");
    std::fs::write(&path, SPEC).unwrap();
    assert_eq!(
        call(&path, &["--model", "base", "--criteria", "conditions"]).status.code(),
        Some(2)
    );
    std::fs::write(&path, "struct State { bit: Bool } impl State {\n        action init() -> State { State { bit: false } }\n        action next(self) -> State { random b in {false, true} { State { bit: b } } }\n    } model m { init = State::init; next = State::next; deadlock = false; }").unwrap();
    let run = call(&path, &["--model", "m"]);
    assert_eq!(run.status.code(), Some(150));
    assert!(String::from_utf8_lossy(&run.stderr).contains("does not support random models"));
}

#[test]
fn absent_write_witnesses_do_not_claim_a_mutation_was_defined_everywhere() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("same.spock");
    std::fs::write(
        &path,
        "
        struct State { x: Int }
        impl State {
            action init() -> State { State { x: 0 } }
            action keep(self) -> State { Self { ..self, x: self.x } }
            action next(self) -> State { self.keep() }
        }
        model m { init = State::init; next = State::next; deadlock = false; }
    ",
    )
    .unwrap();
    let v = json(&path, &["--model", "m", "--criteria", "writes", "--search"]);
    let writes: Vec<_> =
        v["opportunities"].as_array().unwrap().iter().filter(|c| c["kind"] == "write").collect();
    assert!(!writes.is_empty());
    assert!(
        writes.iter().all(|c| c["status"] == "no_defined_witness" && c.get("replay").is_none())
    );
}

#[derive(Default)]
struct Counter {
    x: u32,
}
impl Counter {
    fn step(&mut self, broken: bool) -> bool {
        if self.x == 3 {
            return false;
        }
        if !broken || self.x == 0 {
            self.x += 1;
        }
        true
    }
    fn observe(&self) -> Value {
        serde_json::json!({"x": self.x})
    }
}

/// Drive actual implementation operations; never use predicted state as observation.
fn run_counter_case(path: &std::path::Path, case: &Value, broken: bool) -> (bool, Option<i32>) {
    let mut counter = Counter::default();
    let mut lines = vec![serde_json::json!({"state": counter.observe()})];
    let replay = &case["replay"];
    let mut inputs = replay["prefix"].as_array().unwrap().clone();
    inputs.push(replay["trigger"].clone());
    let mut response_matches = true;
    let last = inputs.len() - 1;
    for (i, input) in inputs.iter().enumerate() {
        let before = counter.observe();
        let taken = match input["action"].as_str().unwrap() {
            "State::step" => counter.step(broken),
            "State::never" => false,
            other => panic!("unmapped operation {other}"),
        };
        let expected = i != last || replay["expected"] == "allowed";
        response_matches &= taken == expected;
        if taken {
            lines.push(serde_json::json!({"action": input["action"], "args": input["args"], "state": counter.observe()}));
        } else {
            assert_eq!(counter.observe(), before, "a refusal must have no effect");
        }
    }
    let trace = path.with_extension("jsonl");
    std::fs::write(&trace, lines.iter().map(Value::to_string).collect::<Vec<_>>().join("\n"))
        .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_spock"))
        .args(["trace", "--model", "base", "--json", "--require-all-fields"])
        .arg(path)
        .arg(trace)
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        ["matches", "diverges"].contains(&report["outcome"]["kind"].as_str().unwrap()),
        "{report}"
    );
    (response_matches, out.status.code())
}

#[test]
fn generated_inputs_catch_a_wrong_write_and_replay_after_repair() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("counter.spock");
    std::fs::write(&path, SPEC).unwrap();
    let v = json(&path, &["--model", "base", "--search"]);
    let cases: Vec<_> = v["opportunities"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["status"] == "reached")
        .collect();
    assert!(!cases.is_empty());
    let mut caught = false;
    for case in cases {
        assert_eq!(run_counter_case(&path, case, false), (true, Some(0)));
        let bad = run_counter_case(&path, case, true);
        caught |= !bad.0 || bad.1 == Some(14);
        assert_eq!(run_counter_case(&path, case, false), (true, Some(0)));
    }
    assert!(caught, "the inputs must expose the injected wrong write");
}
