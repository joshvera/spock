//! `spock trace` as people and CI run it (RFD0008): its text, its JSON report (RFD0003) and
//! its exit codes, on RFD0008's counter and lossy channel, and on behaviors `spock check`
//! printed, which read back as traces.

use std::{path::Path, process::Command};

use serde_json::Value;

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

fn spock(dir: &Path, args: &[&str]) -> Run {
    let output = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(dir)
        .env("SPOCK_CACHE_DIR", dir.join("cache"))
        .env("NO_COLOR", "1")
        .args(args)
        .output()
        .expect("spock runs");
    Run {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn json(dir: &Path, args: &[&str]) -> (i32, Value) {
    let run = spock(dir, &[args, &["--json"]].concat());
    let report =
        serde_json::from_str(&run.stdout).unwrap_or_else(|e| panic!("{e}: {}", run.stdout));
    (run.code, report)
}

/// RFD0008's counter, and its lossy channel, whose system doesn't log lost messages.
const SPECS: &str = r#"
type Proc;

struct State {
    x: Int,
    done: Set<Proc>,
}

impl State {
    action init() -> State {
        State { x: 0, done: {} }
    }

    action incr(self, p: Proc) -> State {
        require !(p in self.done);
        Self { ..self, x: self.x + 1, done: self.done | {p} }
    }

    action next(self) -> State {
        any p: Proc { self.incr(p) }
    }
}

model two {
    type Proc = {a, b};
    init = State::init;
    next = State::next;
    deadlock = false;
}
"#;

const CHANNEL: &str = r#"
struct State {
    inbox: Set<Int>,
    got: Set<Int>,
}

impl State {
    action init() -> State {
        State { inbox: {}, got: {} }
    }

    action send(self, m: Int) -> State {
        require !(m in self.inbox) && !(m in self.got);
        Self { ..self, inbox: self.inbox | {m} }
    }

    action recv(self, m: Int) -> State {
        require m in self.inbox;
        Self { ..self, inbox: self.inbox - {m}, got: self.got | {m} }
    }

    action lose(self, m: Int) -> State {
        require m in self.inbox;
        Self { ..self, inbox: self.inbox - {m} }
    }

    action next(self) -> State {
        any m in 0..3 { any { self.send(m), self.recv(m), self.lose(m) } }
    }
}

model lossy {
    init = State::init;
    next = State::next;
    deadlock = false;
}

model unlogged_losses {
    init = State::init;
    next = State::next;
    deadlock = false;
    hidden = [State::lose];
}
"#;

/// A directory with the specs, and `files` in it.
fn dir(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("a temporary directory");
    std::fs::write(dir.path().join("counter.spock"), SPECS).unwrap();
    std::fs::write(dir.path().join("channel.spock"), CHANNEL).unwrap();
    for (name, text) in files {
        std::fs::write(dir.path().join(name), text).unwrap();
    }
    dir
}

const LOST_UPDATE: &str = r#"{"state":{"x":0,"done":[]}}
{"action":"incr","args":["a"],"state":{"x":1}}
{"action":"incr","args":["b"],"state":{"x":1}}
"#;

#[test]
fn a_run_the_spec_allows_matches() {
    let good = r#"{"state":{"x":0,"done":[]}}
{"action":"incr","args":["a"],"state":{"x":1}}
{"action":"incr","args":["b"],"state":{"x":2}}
"#;
    let dir = dir(&[("run.jsonl", good)]);
    let run = spock(dir.path(), &["trace", "counter.spock", "run.jsonl"]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(
        run.stdout.starts_with(
            "two: ok, a behavior matches all 3 states of run.jsonl (at most 1 candidate state, "
        ),
        "{}",
        run.stdout
    );
}

#[test]
fn a_run_no_behavior_explains_diverges_at_its_line() {
    let dir = dir(&[("run.jsonl", LOST_UPDATE)]);
    let run = spock(dir.path(), &["trace", "counter.spock", "run.jsonl"]);
    assert_eq!(run.code, 14, "{}", run.stderr);
    let expected = r#"error: no behavior of two matches line 3 of run.jsonl
 --> run.jsonl:3:1
  |
3 | {"action":"incr","args":["b"],"state":{"x":1}}
  | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
the spec's State::incr(b) gives x = 2, and the line says x = 1
a behavior that matches lines 1 to 2, 2 states:
  1  State::init  // line 1
       x = 0
       done = {}
  2  State::incr(a)  // line 2
       x = 1
       done = {a}
two: a behavior matches 2 of 3 states of run.jsonl (at most 1 candidate state, "#;
    assert!(run.stdout.starts_with(expected), "{}", run.stdout);

    let (code, report) = json(dir.path(), &["trace", "counter.spock", "run.jsonl"]);
    assert_eq!(code, 14);
    assert_eq!(report["version"], 3);
    assert_eq!(report["model"], "two");
    assert_eq!(report["trace"], "run.jsonl");
    assert_eq!((report["states"].as_u64(), report["matched"].as_u64()), (Some(3), Some(2)));
    let outcome = &report["outcome"];
    assert_eq!(outcome["kind"], "diverges");
    assert_eq!(outcome["line"], 3);
    let miss = &outcome["misses"][0];
    assert_eq!(miss["from"]["state"], serde_json::json!({"x": 1, "done": ["a"]}));
    assert_eq!(miss["why"]["kind"], "differs");
    assert_eq!(miss["why"]["step"]["args"], serde_json::json!(["b"]));
    assert_eq!(
        miss["why"]["differences"],
        serde_json::json!([{"path": "x", "seen": 1, "spec": 2}])
    );
    let lines: Vec<&Value> =
        report["behavior"].as_array().unwrap().iter().map(|s| &s["line"]).collect();
    assert_eq!(lines, [1, 2]);
    // What the lines that match cover, though the run doesn't match.
    let coverage = &report["coverage"];
    assert_eq!(coverage["actions"], serde_json::json!(["State::incr"]));
    assert_eq!(coverage["observed_fields"], serde_json::json!(["done", "x"]));
    assert_eq!(coverage["stutters"], 0);
    // The gates judge a match only: a prefix says nothing of what the rest covers.
    let args = ["trace", "counter.spock", "run.jsonl", "--require-actions", "nope"];
    let (code, report) = json(dir.path(), &args);
    assert_eq!((code, &report["outcome"]["kind"]), (14, &Value::from("diverges")));
}

#[test]
fn a_step_the_spec_takes_only_with_other_arguments_says_which() {
    let trace = "{\"state\":{\"x\":0}}\n{\"action\":\"incr\",\"args\":[\"a\"]}\n\
                 {\"action\":\"incr\",\"args\":[\"a\"]}\n";
    let dir = dir(&[("run.jsonl", trace)]);
    let run = spock(dir.path(), &["trace", "counter.spock", "run.jsonl"]);
    assert_eq!(run.code, 14);
    assert!(
        run.stdout.contains("\nthe spec takes State::incr here only as State::incr(b)\n"),
        "{}",
        run.stdout
    );
    let (_, report) = json(dir.path(), &["trace", "counter.spock", "run.jsonl"]);
    let why = &report["outcome"]["misses"][0]["why"];
    assert_eq!(why, &serde_json::json!({"kind": "arguments", "arguments": [["b"]]}));
}

#[test]
fn hidden_steps_come_between_the_lines_of_a_trace() {
    let trace = "State::init\nState::send(1)\nState::send(2)\nState::recv(2)\n  inbox = {}\n";
    let dir = dir(&[("run.trace", trace)]);
    // Without hidden steps, message 1 is still in the inbox.
    let run = spock(dir.path(), &["trace", "channel.spock", "run.trace", "--model", "lossy"]);
    assert_eq!(run.code, 14);
    assert!(
        run.stdout.contains(
            "\nthe spec's State::recv(2) gives inbox = {1}, and the line says inbox = {}\n"
        ),
        "{}",
        run.stdout
    );
    let args = ["trace", "channel.spock", "run.trace", "--model", "unlogged_losses"];
    let run = spock(dir.path(), &args);
    assert_eq!(run.code, 0, "{}", run.stdout);
    let (code, report) = json(dir.path(), &args);
    assert_eq!(code, 0);
    assert_eq!(report["outcome"]["kind"], "matches");
    let steps: Vec<(Value, Value)> = report["behavior"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["line"].clone(), s["action"].clone()))
        .collect();
    assert_eq!(
        steps,
        [
            (1.into(), Value::Null),
            (2.into(), "State::send".into()),
            (Value::Null, "State::lose".into()),
            (3.into(), "State::send".into()),
            (4.into(), "State::recv".into()),
        ]
    );
}

#[test]
fn a_bad_trace_is_an_error_in_it() {
    let dir = dir(&[("run.trace", "State::init\nState::send(1)\n  got = {x}\n")]);
    let args = ["trace", "channel.spock", "run.trace", "--model", "lossy"];
    let run = spock(dir.path(), &args);
    assert_eq!(run.code, 150);
    assert_eq!(run.stdout, "");
    let expected = "\
error: expected a value of Int, found `x`
 --> run.trace:3:10
  |
3 |   got = {x}
  |          ^
";
    assert!(run.stderr.starts_with(expected), "{}", run.stderr);
    let (code, report) = json(dir.path(), &args);
    assert_eq!(code, 150);
    assert_eq!(report["outcome"]["kind"], "error");
    assert_eq!(
        report["outcome"]["location"],
        serde_json::json!({"file": "run.trace", "line": 3, "column": 10})
    );
    let run = spock(dir.path(), &["trace", "channel.spock", "missing.trace", "--model", "lossy"]);
    assert_eq!(run.code, 150);
    assert!(run.stderr.starts_with("missing.trace: "), "{}", run.stderr);
}

/// The lines of a behavior `spock check` printed, without the report around it.
fn behavior(printed: &str) -> String {
    let lines = printed.lines().skip_while(|l| !l.starts_with("a shortest behavior"));
    let lines = lines.skip(1).take_while(|l| l.starts_with("  "));
    lines.map(|l| format!("{l}\n")).collect()
}

#[test]
fn a_behavior_spock_check_printed_reads_back_as_a_trace() {
    let specs = concat!(env!("CARGO_MANIFEST_DIR"), "/../../specs");
    let dir = dir(&[]);
    for (spec, model) in [
        ("lost_update.spock", "two_procs"),
        ("die_hard.spock", "die_hard"),
        ("hanoi.spock", "three_disks"),
        ("missionaries_and_cannibals.spock", "three_each"),
    ] {
        let path = format!("{specs}/{spec}");
        let checked = spock(dir.path(), &["check", &path, "--model", model, "--ignore-expect"]);
        assert!([11, 12, 13].contains(&checked.code), "{spec}: {}", checked.stdout);
        let printed = behavior(&checked.stdout);
        assert!(!printed.is_empty(), "{spec}: {}", checked.stdout);
        std::fs::write(dir.path().join("run.trace"), &printed).unwrap();
        let run = spock(dir.path(), &["trace", &path, "run.trace", "--model", model]);
        assert_eq!(run.code, checked.code, "{spec}: {}{}\n{printed}", run.stdout, run.stderr);

        // And its JSON steps, each a line.
        let (_, report) = json(dir.path(), &["check", &path, "--model", model]);
        let steps: Vec<String> =
            report["trace"].as_array().unwrap().iter().map(|step| format!("{step}\n")).collect();
        std::fs::write(dir.path().join("run.jsonl"), steps.concat()).unwrap();
        let run = spock(dir.path(), &["trace", &path, "run.jsonl", "--model", model]);
        assert_eq!(run.code, checked.code, "{spec}: {}{}", run.stdout, run.stderr);
    }
}

#[test]
fn a_trace_that_violates_an_invariant_or_step_property_exits_12_or_13() {
    let spec = r#"
struct State { x: Int }
impl State {
    action init() -> State { State { x: 0 } }
    action step(self, d: Int) -> State { Self { ..self, x: self.x + d } }
    action next(self) -> State { any d in {-1, 1} { self.step(d) } }
    fn small(self) -> Bool { self.x < 2 }
    fn non_decreasing(self, next: State) -> Bool { next.x >= self.x }
}
model m {
    init = State::init;
    next = State::next;
    invariants = [State::small];
    step_properties = [State::non_decreasing];
}
"#;
    let inv_trace = "{\"state\":{\"x\":0}}\n{\"state\":{\"x\":1}}\n{\"state\":{\"x\":2}}\n";
    let step_trace = "{\"state\":{\"x\":0}}\n{\"state\":{\"x\":-1}}\n";
    let d = dir(&[("s.spock", spec), ("inv.jsonl", inv_trace), ("step.jsonl", step_trace)]);

    let run = spock(d.path(), &["trace", "s.spock", "inv.jsonl"]);
    assert_eq!(run.code, 12, "{}", run.stdout);
    assert!(
        run.stdout.contains("invariant State::small is violated at line 3 of inv.jsonl"),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("a behavior to the violating state, 3 states:"), "{}", run.stdout);
    assert!(run.stdout.contains("— Spock"), "{}", run.stdout);
    let (code, report) = json(d.path(), &["trace", "s.spock", "inv.jsonl"]);
    assert_eq!(code, 12);
    assert_eq!(
        report["outcome"],
        serde_json::json!({
            "kind": "invariant",
            "name": "State::small",
            "line": 3,
            "outside_bounds": { "constraint": null, "state": null },
        })
    );

    let run = spock(d.path(), &["trace", "s.spock", "step.jsonl"]);
    assert_eq!(run.code, 13, "{}", run.stdout);
    assert!(
        run.stdout
            .contains("step property State::non_decreasing is violated at line 2 of step.jsonl"),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("— Spock"), "{}", run.stdout);
    let (code, report) = json(d.path(), &["trace", "s.spock", "step.jsonl"]);
    assert_eq!(code, 13);
    assert_eq!(
        report["outcome"],
        serde_json::json!({
            "kind": "step_property",
            "name": "State::non_decreasing",
            "line": 2,
            "outside_bounds": { "constraint": null, "state": null },
        })
    );
}

#[test]
fn trace_error_summary_reports_error_line_not_first_state() {
    let d = dir(&[(
        "bad_action.jsonl",
        "{\"action\":\"State::init\",\"state\":{\"inbox\":[],\"got\":[]}}\n{\"action\":\"State::next\"}\n",
    )]);
    let run = spock(d.path(), &["trace", "channel.spock", "bad_action.jsonl", "--model", "lossy"]);
    assert_eq!(run.code, 150, "stdout:\n{}\nstderr:\n{}", run.stdout, run.stderr);
    assert!(!run.stdout.contains("no behavior matches the first of"), "stdout:\n{}", run.stdout);
}

#[test]
fn trace_reads_from_stdin_with_dash() {
    use std::io::Write as _;
    use std::process::Stdio;

    let d = dir(&[]);
    let mut child = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(d.path())
        .env("NO_COLOR", "1")
        .args(["trace", "channel.spock", "-", "--model", "lossy", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spock spawns");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            b"{\"action\":\"State::init\",\"state\":{\"inbox\":[],\"got\":[]}}\n\
              {\"action\":\"State::send\",\"args\":[1],\"state\":{\"inbox\":[1]}}\n",
        )
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["outcome"]["kind"], "matches");
    assert_eq!(v["trace"], "<stdin>");
}

#[test]
fn trace_coverage_gates_and_json_report() {
    let d = dir(&[
        (
            "partial.jsonl",
            "{\"action\":\"State::init\",\"state\":{\"got\":[]}}\n\
             {\"action\":\"State::send\",\"args\":[1],\"state\":{\"got\":[]}}\n\
             {\"action\":\"State::recv\",\"args\":[1],\"state\":{\"got\":[1]}}\n",
        ),
        (
            "stutter.jsonl",
            "{\"action\":\"State::init\",\"state\":{\"inbox\":[],\"got\":[]}}\n\
             {\"state\":{\"inbox\":[],\"got\":[]}}\n",
        ),
    ]);

    // Plain JSON trace reports coverage summary while still exiting 0.
    let (code, v) =
        json(d.path(), &["trace", "channel.spock", "partial.jsonl", "--model", "lossy"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["outcome"]["kind"], "matches");
    assert_eq!(v["coverage"]["missing_actions"], serde_json::json!(["State::lose"]));
    assert_eq!(v["coverage"]["missing_fields"], serde_json::json!(["inbox"]));
    assert_eq!(v["coverage"]["stutters"], 0);

    // `--require-all-actions` fails with exit 16 when `State::lose` was never exercised.
    let run = spock(
        d.path(),
        &["trace", "channel.spock", "partial.jsonl", "--model", "lossy", "--require-all-actions"],
    );
    assert_eq!(run.code, 16, "stdout:\n{}\nstderr:\n{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("trace gates failed"), "{}", run.stdout);
    assert!(run.stdout.contains("State::lose"), "{}", run.stdout);

    let (code, v) = json(
        d.path(),
        &["trace", "channel.spock", "partial.jsonl", "--model", "lossy", "--require-all-actions"],
    );
    assert_eq!(code, 16, "{v}");
    assert_eq!(v["outcome"]["kind"], "gate_failed");

    // `--require-actions send,recv` and `--require-fields got` pass cleanly.
    let run = spock(
        d.path(),
        &[
            "trace",
            "channel.spock",
            "partial.jsonl",
            "--model",
            "lossy",
            "--require-actions",
            "send,recv",
            "--require-fields",
            "got",
        ],
    );
    assert_eq!(run.code, 0, "stdout:\n{}\nstderr:\n{}", run.stdout, run.stderr);

    // `--require-all-fields` fails with exit 16 when `inbox` was never observed.
    let run = spock(
        d.path(),
        &["trace", "channel.spock", "partial.jsonl", "--model", "lossy", "--require-all-fields"],
    );
    assert_eq!(run.code, 16, "stdout:\n{}\nstderr:\n{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("never observed inbox"), "{}", run.stdout);

    // `--max-stutters` catches pure-stutter observations.
    let run = spock(
        d.path(),
        &["trace", "channel.spock", "stutter.jsonl", "--model", "lossy", "--max-stutters", "0"],
    );
    assert_eq!(run.code, 16, "stdout:\n{}\nstderr:\n{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("stutters 1 exceeded --max-stutters 0"), "{}", run.stdout);

    let run = spock(
        d.path(),
        &["trace", "channel.spock", "stutter.jsonl", "--model", "lossy", "--max-stutters", "1"],
    );
    assert_eq!(run.code, 0, "stdout:\n{}\nstderr:\n{}", run.stdout, run.stderr);
}

#[test]
fn trace_coverage_uses_engine_step_actions_for_nontail_and_inline_next() {
    let spec = r#"
struct State { x: 0..=3, y: 0..=3 }
impl State {
    action init() -> State { State { x: 0, y: 0 } }
    action incr(self) -> State { require self.x < 3; State { ..self, x: self.x + 1 } }
    action bump(self) -> State { require self.y < 3; State { ..self, y: self.y + 1 } }
    action mid(self) -> State { any { self.incr(), self.bump() } }
    action direct(self) -> State { require self.x == 0; State { ..self, x: 3 } }
    action next_inline(self) -> State { any { self.mid(), self.direct(), State { ..self, y: 0 } } }
    action wrap(self) -> State {
        let s = self.incr();
        State { ..s, y: 1 }
    }
    action next_nontail(self) -> State { any { self.wrap(), State { ..self, y: 0 } } }
}
model inline { init = State::init; next = State::next_inline; deadlock = false; }
model nontail { init = State::init; next = State::next_nontail; deadlock = false; }
"#;
    let d = dir(&[
        ("p2z.spock", spec),
        (
            "nontail.jsonl",
            "{\"action\":\"State::init\",\"state\":{\"x\":0,\"y\":0}}\n\
             {\"action\":\"State::wrap\",\"state\":{\"x\":1,\"y\":1}}\n\
             {\"action\":\"State::next_nontail\",\"state\":{\"x\":1,\"y\":0}}\n",
        ),
        (
            "inline_partial.jsonl",
            "{\"action\":\"State::init\",\"state\":{\"x\":0,\"y\":0}}\n\
             {\"action\":\"State::incr\",\"state\":{\"x\":1,\"y\":0}}\n\
             {\"action\":\"State::bump\",\"state\":{\"x\":1,\"y\":1}}\n",
        ),
    ]);

    // `nontail`: step actions are `[State::wrap, State::next_nontail]`, NOT `State::incr`.
    let (code, v) = json(
        d.path(),
        &["trace", "p2z.spock", "nontail.jsonl", "--model", "nontail", "--require-all-actions"],
    );
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["outcome"]["kind"], "matches");
    assert_eq!(
        v["coverage"]["leaf_actions"],
        serde_json::json!(["State::wrap", "State::next_nontail"])
    );
    assert_eq!(v["coverage"]["missing_actions"], serde_json::json!([]));

    // `inline`: `State::next_inline` yields directly on one branch so it is a step action too.
    let (code, v) = json(
        d.path(),
        &[
            "trace",
            "p2z.spock",
            "inline_partial.jsonl",
            "--model",
            "inline",
            "--require-all-actions",
        ],
    );
    assert_eq!(code, 16, "{v}");
    assert_eq!(v["outcome"]["kind"], "gate_failed");
    assert_eq!(
        v["coverage"]["leaf_actions"],
        serde_json::json!(["State::incr", "State::bump", "State::direct", "State::next_inline"])
    );
    assert_eq!(
        v["coverage"]["missing_actions"],
        serde_json::json!(["State::direct", "State::next_inline"])
    );
}

#[test]
fn trace_coverage_tracks_nested_struct_fields_and_rejects_empty_struct() {
    let spec = r#"
struct P { a: 0..=3, b: 0..=3 }
struct State { x: 0..=3, p: P }
impl State {
    action init() -> State { State { x: 0, p: P { a: 0, b: 0 } } }
    action set(self, v: 0..=3) -> State { State { x: v, p: P { a: v, b: v } } }
    action next(self) -> State { any v in 0..=3 { self.set(v) } }
}
model m { init = State::init; next = State::next; deadlock = false; }
"#;
    let d = dir(&[
        ("p2ac.spock", spec),
        ("empty_struct.jsonl", "{\"state\":{\"x\":0,\"p\":{}}}\n"),
        (
            "partial_struct.jsonl",
            "{\"state\":{\"x\":0,\"p\":{\"a\":0}}}\n\
             {\"action\":\"State::set\",\"args\":[2],\"state\":{\"x\":2,\"p\":{\"a\":2}}}\n",
        ),
        (
            "full_struct.jsonl",
            "{\"state\":{\"x\":0,\"p\":{\"a\":0}}}\n\
             {\"action\":\"State::set\",\"args\":[2],\"state\":{\"x\":2,\"p\":{\"b\":2}}}\n",
        ),
    ]);

    // Empty `{}` for non-empty struct `P` is rejected with exit 150.
    let run =
        spock(d.path(), &["trace", "p2ac.spock", "empty_struct.jsonl", "--require-all-fields"]);
    assert_eq!(run.code, 150, "stdout:\n{}\nstderr:\n{}", run.stdout, run.stderr);
    assert!(run.stderr.contains("empty object `{}` gives no fields of P"), "{}", run.stderr);

    // Partial struct observing only `p.a` leaves `p.b` missing under `--require-all-fields`
    // and fails `--require-fields p`.
    let (code, v) =
        json(d.path(), &["trace", "p2ac.spock", "partial_struct.jsonl", "--require-all-fields"]);
    assert_eq!(code, 16, "{v}");
    assert_eq!(v["outcome"]["kind"], "gate_failed");
    assert_eq!(v["coverage"]["spec_fields"], serde_json::json!(["x", "p.a", "p.b"]));
    assert_eq!(v["coverage"]["observed_fields"], serde_json::json!(["p.a", "x"]));
    assert_eq!(v["coverage"]["missing_fields"], serde_json::json!(["p.b"]));

    let run =
        spock(d.path(), &["trace", "p2ac.spock", "partial_struct.jsonl", "--require-fields", "p"]);
    assert_eq!(run.code, 16, "stdout:\n{}\nstderr:\n{}", run.stdout, run.stderr);

    // Observing `p.a` on one line and `p.b` on another satisfies both `--require-all-fields`
    // and `--require-fields p`.
    let (code, v) = json(
        d.path(),
        &[
            "trace",
            "p2ac.spock",
            "full_struct.jsonl",
            "--require-all-fields",
            "--require-fields",
            "p",
        ],
    );
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["outcome"]["kind"], "matches");
    assert_eq!(v["coverage"]["missing_fields"], serde_json::json!([]));
}

/// A store whose `add` and `remove` each step by calling `write`: a step `next` takes is named
/// `write`, as TLC names it, and a driver calls `add`.
const WRAPPED: &str = r#"
type Key;

struct State {
    keys: Set<Key>,
}

impl State {
    action init() -> State {
        State { keys: {} }
    }

    action write(self, k: Key, present: Bool) -> State {
        Self { keys: if present { self.keys | {k} } else { self.keys - {k} } }
    }

    action add(self, k: Key) -> State {
        require !(k in self.keys);
        self.write(k, true)
    }

    action remove(self, k: Key) -> State {
        require k in self.keys;
        self.write(k, false)
    }

    action next(self) -> State {
        any k: Key { any { self.add(k), self.remove(k) } }
    }
}

model m {
    type Key = {a, b};
    init = State::init;
    next = State::next;
    deadlock = false;
}
"#;

#[test]
fn a_line_may_name_a_step_by_an_action_that_reached_it_through_tail_calls() {
    // The witness names the step write; a line may name it add, with add's arguments, as a
    // driver that called add logs it, or write, with write's.
    let lines = r#"{"state":{"keys":[]}}
{"action":"State::add","args":["a"]}
{"action":"State::write","args":["b",true]}
{"action":"State::remove","args":["a"],"state":{"keys":["b"]}}
"#;
    let d = dir(&[("store.spock", WRAPPED), ("t.jsonl", lines)]);
    let run = spock(d.path(), &["trace", "store.spock", "t.jsonl"]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    // add's arguments are add's: a line that gives write's to add names no step.
    let wrong = r#"{"state":{"keys":[]}}
{"action":"State::add","args":["a",true]}
"#;
    std::fs::write(d.path().join("t.jsonl"), wrong).unwrap();
    let run = spock(d.path(), &["trace", "store.spock", "t.jsonl"]);
    assert_eq!(run.code, 150, "{}{}", run.stdout, run.stderr);
    assert!(
        run.stderr.contains("State::add takes 1 argument after `self`, but the line gives 2"),
        "{}",
        run.stderr
    );
    // remove's guard is add's opposite: removing a key not there diverges.
    let refused = r#"{"state":{"keys":[]}}
{"action":"State::remove","args":["a"]}
"#;
    std::fs::write(d.path().join("t.jsonl"), refused).unwrap();
    let run = spock(d.path(), &["trace", "store.spock", "t.jsonl"]);
    assert_eq!(run.code, 14, "{}{}", run.stdout, run.stderr);
}

#[test]
fn strict_judges_a_refusal_named_by_an_outer_action() {
    // The harness's probe names add, which a driver calls, not write, which has no guard.
    let d = dir(&[("store.spock", WRAPPED)]);
    let check = |lines: &str| {
        std::fs::write(d.path().join("t.jsonl"), lines).unwrap();
        spock(d.path(), &["trace", "store.spock", "t.jsonl", "--strict"])
    };
    // add(a) after add(a): every state the run could be in refuses it.
    let run = check(
        r#"{"state":{"keys":[]}}
{"action":"State::add","args":["a"]}
{"refused":true,"action":"State::add","args":["a"]}
"#,
    );
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    // add(b) is enabled in every state: the refusal fails.
    let run = check(
        r#"{"state":{"keys":[]}}
{"action":"State::add","args":["a"]}
{"refused":true,"action":"State::add","args":["b"]}
"#,
    );
    assert_eq!(run.code, 14, "{}{}", run.stdout, run.stderr);
}

#[test]
fn divergent_trace_json_includes_prefix_coverage() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(
        d.path().join("counter.spock"),
        r#"
struct State { n: 0..=1 }
impl State {
    action init() -> State { State { n: 0 } }
    action inc(self) -> State { require self.n == 0; Self { n: 1 } }
    action next(self) -> State { self.inc() }
}
model m { init = State::init; next = State::next; deadlock = false; }
"#,
    )
    .unwrap();
    std::fs::write(
        d.path().join("div.jsonl"),
        "{\"state\":{\"n\":0}}\n{\"action\":\"State::inc\",\"state\":{\"n\":1}}\n{\"action\":\"State::inc\",\"state\":{\"n\":1}}\n",
    )
    .unwrap();
    let (code, v) = json(
        d.path(),
        &["trace", "--no-daemon", "counter.spock", "div.jsonl", "--require-all-actions"],
    );
    assert_eq!(code, 14, "{v}");
    assert_eq!(v["outcome"]["kind"], "diverges");
    assert_eq!(v["coverage"]["actions"], serde_json::json!(["State::inc"]));
    assert_eq!(v["coverage"]["missing_actions"], serde_json::json!([]));
    assert_eq!(v["coverage"]["observed_fields"], serde_json::json!(["n"]));
    assert_eq!(v["coverage"]["missing_fields"], serde_json::json!([]));
}

#[test]
fn nondeterministic_mismatch_lists_allowed_or_notes_multiple_candidates_issue_44() {
    let d = tempfile::tempdir().unwrap();
    // 1) Few legal outcomes (`one_of({1, 2})`): diagnostic lists all allowed values (`1 or 2`).
    std::fs::write(
        d.path().join("choices.spock"),
        r#"
struct State { result: Int }
impl State {
    action init() -> State { State { result: 0 } }
    action choose_result(self) -> State {
        require self.result == 0;
        let x = one_of({1, 2});
        Self { result: x }
    }
    fn done(self) -> Bool { self.result != 0 }
}
model choices { init = State::init; next = State::choose_result; terminal = State::done; }
"#,
    )
    .unwrap();
    std::fs::write(
        d.path().join("bad.jsonl"),
        "{\"state\":{\"result\":0}}\n{\"action\":\"choose_result\",\"args\":[],\"state\":{\"result\":3}}\n",
    )
    .unwrap();
    let run = spock(d.path(), &["trace", "--no-daemon", "choices.spock", "bad.jsonl"]);
    assert_eq!(run.code, 14, "{}", run.stdout);
    assert!(
        run.stdout.contains(
            "the spec's State::choose_result gives result = 1 or 2, and the line says result = 3"
        ),
        "{}",
        run.stdout
    );
    let (code, v) = json(d.path(), &["trace", "--no-daemon", "choices.spock", "bad.jsonl"]);
    assert_eq!(code, 14, "{v}");
    assert_eq!(v["outcome"]["misses"][0]["why"]["candidates"], serde_json::json!(2));
    assert_eq!(v["outcome"]["misses"][0]["why"]["allowed"], serde_json::json!([1, 2]));

    // 2) Many legal outcomes (`one_of(1..=12)`): falls back to noting one candidate of N.
    std::fs::write(
        d.path().join("many.spock"),
        r#"
struct State { result: Int }
impl State {
    action init() -> State { State { result: 0 } }
    action choose_result(self) -> State {
        require self.result == 0;
        let x = one_of(1..=12);
        Self { result: x }
    }
    fn done(self) -> Bool { self.result != 0 }
}
model many { init = State::init; next = State::choose_result; terminal = State::done; }
"#,
    )
    .unwrap();
    std::fs::write(
        d.path().join("bad_many.jsonl"),
        "{\"state\":{\"result\":0}}\n{\"action\":\"choose_result\",\"args\":[],\"state\":{\"result\":99}}\n",
    )
    .unwrap();
    let run = spock(d.path(), &["trace", "--no-daemon", "many.spock", "bad_many.jsonl"]);
    assert_eq!(run.code, 14, "{}", run.stdout);
    assert!(
        run.stdout.contains("one candidate of the spec's State::choose_result gives result =")
            && run.stdout.contains("(none of 12 candidates matched)"),
        "{}",
        run.stdout
    );
}

#[test]
fn finite_draws_match_only_their_support_when_requested() {
    let model = r#"
struct State { pick: Int }
impl State {
    action init() -> State { State { pick: 0 } }
    action next(self) -> State {
        any {
            { require self.pick == 0; random n in {10, 20} { State { pick: n } } },
            { require self.pick == 99; State { pick: 30 } },
        }
    }
    fn ten(self) -> Bool { self.pick == 10 }
    fn reaches_ten() -> Temporal { almost_surely(eventually(State::ten)) }
}
model app {
    init = State::init;
    next = State::next;
    properties = [State::reaches_ten];
    deadlock = false;
}
"#;
    let d = dir(&[("sample.spock", model)]);
    for pick in [10, 20, 30] {
        std::fs::write(
            d.path().join(format!("{pick}.jsonl")),
            format!("{{\"state\":{{\"pick\":0}}}}\n{{\"state\":{{\"pick\":{pick}}}}}\n"),
        )
        .unwrap();
    }
    let (code, _) = json(d.path(), &["trace", "--no-daemon", "sample.spock", "10.jsonl"]);
    assert_eq!(code, 150);
    // The probability-one property is false. Both finite draws are still possible.
    let args = [
        "trace",
        "--support-only",
        "--max-stutters",
        "0",
        "--require-fields",
        "pick",
        "--max-states",
        "6",
        "sample.spock",
    ];
    for (file, expected) in [("10.jsonl", 0), ("20.jsonl", 0), ("30.jsonl", 14)] {
        let (code, report) = json(d.path(), &[&args[..], &[file]].concat());
        assert_eq!(code, expected, "{report}");
    }
    let (code, report) = json(d.path(), &[&args[..], &["10.jsonl", "20.jsonl"]].concat());
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["traces"].as_array().unwrap().len(), 2);

    // Support checking must not drop ordinary invariant checks on the observed branch.
    let unsafe_model = model
        .replace("properties =", "invariants = [State::safe]; properties =")
        .replace("fn ten", "fn safe(self) -> Bool { self.pick != 20 } fn ten");
    std::fs::write(d.path().join("sample.spock"), unsafe_model).unwrap();
    let (code, report) = json(d.path(), &[&args[..], &["20.jsonl"]].concat());
    assert_eq!(code, 12, "{report}");
}

#[test]
fn max_hidden_bounds_hidden_steps_per_invocation() {
    let trace = "State::init\nState::send(0)\nState::send(1)\nState::send(2)\n  inbox = {0, 1, 2}\n\
                 State::recv(2)\n  inbox = {}\n";
    let d = dir(&[("two_losses.trace", trace)]);

    for limit in ["0", "1"] {
        let (code, report) = json(
            d.path(),
            &[
                "trace",
                "--no-daemon",
                "channel.spock",
                "two_losses.trace",
                "--model",
                "unlogged_losses",
                "--max-hidden",
                limit,
            ],
        );
        assert_eq!(code, 14, "limit {limit}: {report}");
        assert_eq!(report["outcome"]["kind"], "diverges");
        assert_eq!(report["outcome"]["line"], 6);
    }

    let (code, report) = json(
        d.path(),
        &[
            "trace",
            "--no-daemon",
            "channel.spock",
            "two_losses.trace",
            "--model",
            "unlogged_losses",
            "--max-hidden",
            "2",
        ],
    );
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["outcome"]["kind"], "matches");
    let hidden_count =
        report["behavior"].as_array().unwrap().iter().filter(|s| s["line"].is_null()).count();
    assert_eq!(hidden_count, 2);
}

#[test]
fn require_terminal_distinguishes_prefix_established_and_ambiguous_completion_issue_50() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(
        d.path().join("count.spock"),
        r#"
struct State { n: Int }
impl State {
    action init() -> State { Self { n: 0 } }
    action advance(self) -> State {
        require self.n < 2;
        Self { n: self.n + 1 }
    }
    fn done(self) -> Bool { self.n == 2 }
}
model count { init = State::init; next = State::advance; terminal = State::done; }
"#,
    )
    .unwrap();
    // 1) Prefix only: passes by default, fails --require-terminal with exit 16 (`none`).
    std::fs::write(
        d.path().join("prefix.jsonl"),
        "{\"state\":{\"n\":0}}\n{\"action\":\"advance\",\"args\":[],\"state\":{\"n\":1}}\n",
    )
    .unwrap();
    let (code, v) = json(
        d.path(),
        &["trace", "--no-daemon", "count.spock", "prefix.jsonl", "--model", "count"],
    );
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["coverage"]["terminal"]["kind"], "none");
    let (code, v) = json(
        d.path(),
        &[
            "trace",
            "--no-daemon",
            "count.spock",
            "prefix.jsonl",
            "--model",
            "count",
            "--require-terminal",
        ],
    );
    assert_eq!(code, 16, "{v}");
    assert_eq!(v["outcome"]["kind"], "gate_failed");
    assert_eq!(v["coverage"]["terminal"]["kind"], "none");

    // 2) Reached terminal: passes --require-terminal with exit 0 (`all`).
    std::fs::write(
        d.path().join("done.jsonl"),
        "{\"state\":{\"n\":0}}\n{\"action\":\"advance\",\"args\":[],\"state\":{\"n\":1}}\n\
         {\"action\":\"advance\",\"args\":[],\"state\":{\"n\":2}}\n",
    )
    .unwrap();
    let (code, v) = json(
        d.path(),
        &[
            "trace",
            "--no-daemon",
            "count.spock",
            "done.jsonl",
            "--model",
            "count",
            "--require-terminal",
        ],
    );
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["coverage"]["terminal"]["kind"], "all");

    // 3) Partial observation leaving both terminal (n=2) and nonterminal (n=1, stutter) candidates:
    //    must report ambiguous (`some`) and fail --require-terminal with exit 16.
    std::fs::write(
        d.path().join("ambiguous.jsonl"),
        "{\"state\":{\"n\":0}}\n{\"action\":\"advance\",\"args\":[],\"state\":{\"n\":1}}\n{\"state\":{}}\n",
    )
    .unwrap();
    let (code, v) = json(
        d.path(),
        &[
            "trace",
            "--no-daemon",
            "count.spock",
            "ambiguous.jsonl",
            "--model",
            "count",
            "--require-terminal",
        ],
    );
    assert_eq!(code, 16, "{v}");
    assert_eq!(v["coverage"]["terminal"]["kind"], "some");
    assert_eq!(v["coverage"]["terminal"]["terminal"], 1);
    assert_eq!(v["coverage"]["terminal"]["total"], 2);
}

#[test]
fn complete_flag_and_end_marker_catch_truncated_logs_issue_60() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(
        d.path().join("send.spock"),
        r#"
struct State { started: Bool, sent: 0..=2, done: Bool }
impl State {
    action init() -> State { State { started: false, sent: 0, done: false } }
    action start(self) -> State { require !self.started; Self { ..self, started: true } }
    action send(self, v: 1..=2) -> State {
        require self.started && !self.done && v == self.sent + 1;
        Self { ..self, sent: v }
    }
    action finish(self) -> State { require self.sent == 2 && !self.done; Self { ..self, done: true } }
    action next(self) -> State {
        any { self.start(), any v in 1..=2 { self.send(v) }, self.finish() }
    }
}
model m { init = State::init; next = State::next; deadlock = false; }
"#,
    )
    .unwrap();
    let body = "{\"state\":{\"started\":false,\"sent\":0,\"done\":false}}\n\
                {\"action\":\"State::start\"}\n\
                {\"action\":\"State::send\",\"args\":[1]}\n";
    std::fs::write(d.path().join("cut.jsonl"), body).unwrap();
    std::fs::write(d.path().join("full.jsonl"), format!("{body}{{\"end\":true}}\n")).unwrap();
    std::fs::write(
        d.path().join("after_end.jsonl"),
        format!("{body}{{\"end\":true}}\n{{\"action\":\"State::send\",\"args\":[2]}}\n"),
    )
    .unwrap();
    std::fs::write(d.path().join("bad_end.jsonl"), format!("{body}{{\"end\":false}}\n")).unwrap();

    // Default prefix-accepting behavior passes both cut and end-marked logs.
    let (code, _) = json(d.path(), &["trace", "--no-daemon", "send.spock", "cut.jsonl"]);
    assert_eq!(code, 0);
    let (code, v) = json(d.path(), &["trace", "--no-daemon", "send.spock", "full.jsonl"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["coverage"]["ended"], serde_json::json!(true));

    // `--complete` accepts end-marked log and rejects cut log naming the last line read (line 3).
    let (code, v) =
        json(d.path(), &["trace", "--no-daemon", "send.spock", "full.jsonl", "--complete"]);
    assert_eq!(code, 0, "{v}");
    let (code, v) =
        json(d.path(), &["trace", "--no-daemon", "send.spock", "cut.jsonl", "--complete"]);
    assert_eq!(code, 16, "{v}");
    assert_eq!(v["coverage"]["ended"], serde_json::json!(false));
    let errs = v["outcome"]["errors"].as_array().unwrap();
    assert!(errs[0].as_str().unwrap().contains("line 3:"), "{v}");

    // Trailing event after end marker and `{"end": false}` are rejected as parse errors.
    let run = spock(d.path(), &["trace", "--no-daemon", "send.spock", "after_end.jsonl"]);
    assert_eq!(run.code, 150, "{}", run.stderr);
    let run = spock(d.path(), &["trace", "--no-daemon", "send.spock", "bad_end.jsonl"]);
    assert_eq!(run.code, 150, "{}", run.stderr);
}

#[test]
fn require_fields_every_state_catches_unobserved_neighbors_issue_46() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(
        d.path().join("switch.spock"),
        r#"
struct State { left: Bool, right: Bool }
impl State {
    action init() -> State { Self { left: false, right: false } }
    action toggle(self) -> State { Self { ..self, left: !self.left } }
}
model both { init = State::init; next = State::toggle; deadlock = false; }
"#,
    )
    .unwrap();
    std::fs::write(
        d.path().join("partial.jsonl"),
        "{\"state\":{\"left\":false,\"right\":false}}\n\
         {\"action\":\"toggle\",\"args\":[],\"state\":{\"left\":true}}\n",
    )
    .unwrap();
    std::fs::write(
        d.path().join("full.jsonl"),
        "{\"state\":{\"left\":false,\"right\":false}}\n\
         {\"action\":\"toggle\",\"args\":[],\"state\":{\"left\":true,\"right\":false}}\n",
    )
    .unwrap();

    // At-least-once gate still passes on partial.jsonl.
    let (code, v) = json(
        d.path(),
        &[
            "trace",
            "--no-daemon",
            "switch.spock",
            "partial.jsonl",
            "--model",
            "both",
            "--require-all-fields",
        ],
    );
    assert_eq!(code, 0, "{v}");

    // Per-state gate fails on partial.jsonl with exit 16 and "line 2: right unobserved".
    let (code, v) = json(
        d.path(),
        &[
            "trace",
            "--no-daemon",
            "switch.spock",
            "partial.jsonl",
            "--model",
            "both",
            "--require-all-fields-every-state",
        ],
    );
    assert_eq!(code, 16, "{v}");
    assert_eq!(v["outcome"]["kind"], "gate_failed");
    let errs = v["outcome"]["errors"].as_array().unwrap();
    assert!(errs.iter().any(|e| e.as_str() == Some("line 2: right unobserved")), "{v}");
    assert_eq!(
        v["coverage"]["unobserved_by_line"],
        serde_json::json!([{ "line": 2, "fields": ["right"] }])
    );

    // Named per-state gate (`--require-fields-every-state right`) also catches it, while `left` passes.
    let (code, _) = json(
        d.path(),
        &[
            "trace",
            "--no-daemon",
            "switch.spock",
            "partial.jsonl",
            "--model",
            "both",
            "--require-fields-every-state",
            "left",
        ],
    );
    assert_eq!(code, 0);
    let (code, _) = json(
        d.path(),
        &[
            "trace",
            "--no-daemon",
            "switch.spock",
            "partial.jsonl",
            "--model",
            "both",
            "--require-fields-every-state",
            "right",
        ],
    );
    assert_eq!(code, 16);

    // Observing `right` on line 2 passes `--require-all-fields-every-state`.
    let (code, v) = json(
        d.path(),
        &[
            "trace",
            "--no-daemon",
            "switch.spock",
            "full.jsonl",
            "--model",
            "both",
            "--require-all-fields-every-state",
        ],
    );
    assert_eq!(code, 0, "{v}");
}

#[test]
fn observe_fields_projects_unchanged_trace_and_marks_projection_issue_53() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(
        d.path().join("broker.spock"),
        r#"
struct State { offset: Int, consumers: Int }
impl State {
    action init() -> State { State { offset: 0, consumers: 1 } }
    action deliver(self) -> State { Self { ..self, offset: self.offset + 1 } }
}
model broker { init = State::init; next = State::deliver; deadlock = false; }
"#,
    )
    .unwrap();
    // Captured trace has a real discrepancy on `consumers` (2 instead of 1) on line 2, while
    // `offset` matches.
    std::fs::write(
        d.path().join("capture.jsonl"),
        "{\"state\":{\"offset\":0,\"consumers\":1}}\n\
         {\"action\":\"deliver\",\"args\":[],\"state\":{\"offset\":1,\"consumers\":2}}\n",
    )
    .unwrap();

    // Full check still diverges on line 2.
    let (code, v) = json(
        d.path(),
        &["trace", "--no-daemon", "broker.spock", "capture.jsonl", "--model", "broker"],
    );
    assert_eq!(code, 14, "{v}");

    // Projected check (`--observe-fields offset`) matches the unchanged capture and explicitly
    // identifies the projection in both text and JSON.
    let (code, v) = json(
        d.path(),
        &[
            "trace",
            "--no-daemon",
            "broker.spock",
            "capture.jsonl",
            "--model",
            "broker",
            "--observe-fields",
            "offset",
            "--require-fields",
            "offset",
            "--max-stutters",
            "0",
        ],
    );
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["coverage"]["observed_fields_projection"], serde_json::json!(["offset"]));
    assert_eq!(v["coverage"]["observed_fields"], serde_json::json!(["offset"]));
    assert_eq!(v["coverage"]["missing_fields"], serde_json::json!(["consumers"]));

    let run = spock(
        d.path(),
        &[
            "trace",
            "--no-daemon",
            "broker.spock",
            "capture.jsonl",
            "--model",
            "broker",
            "--observe-fields",
            "offset",
        ],
    );
    assert_eq!(run.code, 0, "{}", run.stdout);
    assert!(run.stdout.contains("projected to observed fields: offset"), "{}", run.stdout);

    // Unknown projected field is rejected clearly.
    let run = spock(
        d.path(),
        &[
            "trace",
            "--no-daemon",
            "broker.spock",
            "capture.jsonl",
            "--model",
            "broker",
            "--observe-fields",
            "nonexistent",
        ],
    );
    assert_eq!(run.code, 150, "{}", run.stderr);
    assert!(run.stderr.contains("unknown State field `nonexistent`"), "{}", run.stderr);
}

#[test]
fn multi_file_trace_aggregates_action_coverage_across_independent_runs_issue_52() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(
        d.path().join("builder.spock"),
        r#"
struct State { result: Int }
impl State {
    action init() -> State { Self { result: 0 } }
    action finish(self) -> State { require self.result == 0; Self { result: 1 } }
    action abandon(self) -> State { require self.result == 0; Self { result: 2 } }
    action next(self) -> State { any { self.finish(), self.abandon() } }
    fn done(self) -> Bool { self.result != 0 }
}
model builder { init = State::init; next = State::next; terminal = State::done; }
"#,
    )
    .unwrap();
    std::fs::write(
        d.path().join("finish.jsonl"),
        "{\"state\":{\"result\":0}}\n{\"action\":\"finish\",\"args\":[],\"state\":{\"result\":1}}\n",
    )
    .unwrap();
    std::fs::write(
        d.path().join("abandon.jsonl"),
        "{\"state\":{\"result\":0}}\n{\"action\":\"abandon\",\"args\":[],\"state\":{\"result\":2}}\n",
    )
    .unwrap();
    std::fs::write(
        d.path().join("bad.jsonl"),
        "{\"state\":{\"result\":0}}\n{\"action\":\"finish\",\"args\":[],\"state\":{\"result\":9}}\n",
    )
    .unwrap();

    // `finish + abandon` passes `--require-all-actions --require-terminal` via union coverage!
    let (code, v) = json(
        d.path(),
        &[
            "trace",
            "--no-daemon",
            "builder.spock",
            "finish.jsonl",
            "abandon.jsonl",
            "--model",
            "builder",
            "--require-all-actions",
            "--require-terminal",
        ],
    );
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["ok"], serde_json::json!(true));
    assert_eq!(v["traces"].as_array().unwrap().len(), 2);
    assert_eq!(v["coverage"]["missing_actions"], serde_json::json!([]));

    // `finish + finish` fails with exit 16 reporting missing `State::abandon`.
    let (code, v) = json(
        d.path(),
        &[
            "trace",
            "--no-daemon",
            "builder.spock",
            "finish.jsonl",
            "finish.jsonl",
            "--model",
            "builder",
            "--require-all-actions",
        ],
    );
    assert_eq!(code, 16, "{v}");
    assert_eq!(v["ok"], serde_json::json!(false));
    assert_eq!(v["coverage"]["missing_actions"], serde_json::json!(["State::abandon"]));

    // `finish + bad` reports divergence (exit 14) naming `bad.jsonl` and line 2.
    let (code, v) = json(
        d.path(),
        &[
            "trace",
            "--no-daemon",
            "builder.spock",
            "finish.jsonl",
            "bad.jsonl",
            "--model",
            "builder",
            "--require-all-actions",
        ],
    );
    assert_eq!(code, 14, "{v}");
    assert_eq!(v["ok"], serde_json::json!(false));
    assert_eq!(v["traces"][1]["trace"], "bad.jsonl");
    assert_eq!(v["traces"][1]["outcome"]["kind"], "diverges");
    assert_eq!(v["traces"][1]["outcome"]["line"], 2);
}

#[test]
fn trace_gen_goal_witnesses_and_projection_corpus_issues_37_39() {
    let d = tempfile::tempdir().expect("temp dir");
    std::fs::write(
        d.path().join("deliver.spock"),
        r#"
struct State {
    delivered: Set<Int>,
    last: Int,
}

impl State {
    action init() -> State {
        State { delivered: {}, last: 0 }
    }

    action deliver(self, item: Int) -> State {
        require !(item in self.delivered);
        State { delivered: self.delivered | {item}, last: item }
    }

    action next(self) -> State {
        any item in 0..3 {
            self.deliver(item)
        }
    }

    fn done(self) -> Bool {
        self.delivered.len() == 3
    }

    fn final_item(self) -> Int {
        self.last
    }
}

model deliver {
    init = State::init;
    next = State::next;
    deadlock = false;
}
"#,
    )
    .expect("write spec");

    // Issue #37: enumerate all 3! = 6 distinct delivery orders reaching `done`, inputs-only.
    let (code, v) = json(
        d.path(),
        &[
            "trace",
            "gen",
            "deliver.spock",
            "--goal",
            "done",
            "--max-depth",
            "3",
            "--limit",
            "10",
            "--inputs-only",
        ],
    );
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["mode"], "goal");
    assert_eq!(v["status"], "exhausted");
    assert_eq!(v["truncated_by"], serde_json::Value::Null);
    assert_eq!(v["inputs_only"], serde_json::json!(true));
    assert_eq!(v["count"], serde_json::json!(6));
    let witnesses = v["witnesses"].as_array().unwrap();
    assert_eq!(witnesses.len(), 6);
    for w in witnesses {
        assert!(w.get("events").is_none(), "inputs_only must omit predicted state events: {w}");
        let ndjson = w["ndjson"].as_str().unwrap();
        assert!(
            !ndjson.contains("\"state\""),
            "ndjson must omit state in inputs_only mode: {ndjson}"
        );
        assert_eq!(w["inputs"].as_array().unwrap().len(), 3);
    }

    // Issue #39: collect one shortest replayable behavior per reachable value of `final_item`
    // at `done` (values 0, 1, 2 -> 3 witnesses), and verify one replays cleanly in `spock trace`.
    let out_dir = d.path().join("corpus");
    let (code, v) = json(
        d.path(),
        &[
            "trace",
            "gen",
            "deliver.spock",
            "--goal",
            "done",
            "--project",
            "final_item",
            "--max-depth",
            "3",
            "--out",
            out_dir.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["mode"], "goal_project");
    assert_eq!(v["status"], "exhausted");
    assert_eq!(v["count"], serde_json::json!(3));
    let mut projs: Vec<i64> = v["witnesses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["projection"].as_i64().unwrap())
        .collect();
    projs.sort();
    assert_eq!(projs, vec![0, 1, 2]);

    // Every written witness trace file must validate cleanly against the model.
    let (code, check) = json(
        d.path(),
        &[
            "trace",
            "--no-daemon",
            "deliver.spock",
            out_dir.join("witness-001.ndjson").to_str().unwrap(),
            out_dir.join("witness-002.ndjson").to_str().unwrap(),
            out_dir.join("witness-003.ndjson").to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "{check}");
    assert_eq!(check["ok"], serde_json::json!(true));
}

/// A counter of hidden ticks: after the first line the run could be in `ticks + 1` states.
fn ticking(ticks: u32) -> tempfile::TempDir {
    let spec = format!(
        r#"
struct State {{
    h: Int,
    x: Int,
}}

impl State {{
    action init() -> State {{
        State {{ h: 0, x: 0 }}
    }}

    action tick(self) -> State {{
        require self.h < {ticks};
        Self {{ ..self, h: self.h + 1 }}
    }}

    action set(self) -> State {{
        Self {{ ..self, x: 1 }}
    }}

    action next(self) -> State {{
        any {{ self.tick(), self.set() }}
    }}
}}

model ticking {{
    init = State::init;
    next = State::next;
    deadlock = false;
    hidden = [State::tick];
}}
"#
    );
    let ok = "{\"state\":{\"x\":0}}\n{\"action\":\"set\",\"state\":{\"x\":1}}\n";
    let bad = "{\"state\":{\"x\":0}}\n{\"action\":\"set\",\"state\":{\"x\":2}}\n";
    dir(&[("ticking.spock", &spec), ("ok.jsonl", ok), ("bad.jsonl", bad)])
}

#[test]
fn a_divergence_says_its_misses_are_a_sample() {
    let args = ["trace", "ticking.spock", "bad.jsonl", "--no-daemon"];
    for (ticks, states, misses, said) in [
        (0, 1, 1, "differs"),
        (1, 2, 2, "why, from each of the 2 states the run could be in before it:"),
        (3, 4, 3, "why, from 3 of the 4 states the run could be in before it (a sample):"),
    ] {
        let dir = ticking(ticks);
        let (code, report) = json(dir.path(), &args);
        assert_eq!(code, 14, "{report}");
        assert_eq!(report["outcome"]["states"], serde_json::json!(states), "{report}");
        assert_eq!(report["outcome"]["misses"].as_array().unwrap().len(), misses, "{report}");
        if states > 1 {
            let run = spock(dir.path(), &args);
            assert!(run.stdout.contains(said), "{}", run.stdout);
        }
    }
}

#[test]
fn a_run_past_max_states_is_out_of_budget_not_an_error_in_it() {
    let dir = ticking(3);
    let args = ["trace", "ticking.spock", "ok.jsonl", "--no-daemon", "--max-states", "1"];
    let (code, report) = json(dir.path(), &args);
    assert_eq!(code, 20, "{report}");
    assert_eq!(report["outcome"]["kind"], "error", "{report}");
    assert_eq!(report["outcome"]["cause"], "budget", "{report}");
    assert_eq!(spock(dir.path(), &args).code, 20);

    // Any other error keeps its exit and has no cause.
    std::fs::write(dir.path().join("empty.jsonl"), "").unwrap();
    let (code, report) =
        json(dir.path(), &["trace", "ticking.spock", "empty.jsonl", "--no-daemon"]);
    assert_eq!(code, 150, "{report}");
    assert!(report["outcome"].get("cause").is_none(), "{report}");
}

#[test]
fn a_stutter_past_max_states_exits_20_not_0() {
    // Line 1 leaves `x` 0 or 1. Line 2 leaves 3 states: the last by a stutter from 1, from
    // which the spec takes no step.
    let spec = r#"
struct State { x: Int }
impl State {
    action init() -> State { any x in 0..=1 { State { x } } }
    action leave(self) -> State { require self.x == 0; State { x: 2 } }
    action next(self) -> State { self.leave() }
}
model m { init = State::init; next = State::next; deadlock = false; }
"#;
    let dir = dir(&[("leave.spock", spec), ("run.jsonl", "{\"state\":{}}\n{\"state\":{}}\n")]);
    let args = ["trace", "leave.spock", "run.jsonl", "--no-daemon", "--max-states"];
    let (code, report) = json(dir.path(), &[&args[..], &["2"]].concat());
    assert_eq!(code, 20, "{report}");
    assert_eq!(report["outcome"]["cause"], "budget", "{report}");
    let (code, report) = json(dir.path(), &[&args[..], &["3"]].concat());
    assert_eq!(code, 0, "{report}");
}

#[test]
fn a_definite_failure_in_another_trace_outranks_a_spent_budget() {
    // `bad.jsonl` diverges at its first line, before the run could be in two states.
    let dir = ticking(3);
    std::fs::write(dir.path().join("first.jsonl"), "{\"state\":{\"x\":7}}\n").unwrap();
    let many = |other: &str| {
        let args = ["trace", "ticking.spock", "ok.jsonl", other, "--no-daemon"];
        json(dir.path(), &[&args[..], &["--max-states", "1"]].concat())
    };
    let (code, report) = many("ok.jsonl");
    assert_eq!(code, 20, "{report}");
    assert_eq!(report["ok"], false, "{report}");
    let (code, report) = many("first.jsonl");
    assert_eq!(code, 14, "{report}");
}
