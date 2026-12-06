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
    assert_eq!(report["version"], 1);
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
        let checked = spock(dir.path(), &["check", &path, "--model", model]);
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
            "kind": "invariant", "name": "State::small", "line": 3, "states": 1, "of": 1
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
        serde_json::json!({ "kind": "step_property", "name": "State::non_decreasing", "line": 2 })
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
    assert!(run.stdout.contains("trace coverage failed"), "{}", run.stdout);
    assert!(run.stdout.contains("State::lose"), "{}", run.stdout);

    let (code, v) = json(
        d.path(),
        &["trace", "channel.spock", "partial.jsonl", "--model", "lossy", "--require-all-actions"],
    );
    assert_eq!(code, 16, "{v}");
    assert_eq!(v["outcome"]["kind"], "coverage");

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
    assert_eq!(v["outcome"]["kind"], "coverage");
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
    assert_eq!(v["outcome"]["kind"], "coverage");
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

/// A channel whose system doesn't log losses, and a seek model whose search invariant's
/// violation is the goal: message 1 in flight.
const SEEK: &str = r#"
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

    fn no_one_in_flight(self) -> Bool { !(1 in self.inbox) }
}

model checked {
    init = State::init;
    next = State::next;
    deadlock = false;
    hidden = [State::lose];
}

model seek_one_in_flight {
    ..checked;
    invariants = [State::no_one_in_flight];
    expect = invariant(State::no_one_in_flight);
}
"#;

const SENT: &str = "State::init\n  inbox = {}\n  got = {}\nState::send(1)\n";

fn seek_dir() -> tempfile::TempDir {
    let received = format!("{SENT}State::recv(1)\n");
    let unsure = format!("{SENT}State::send(2)\n");
    let wrong = format!("{SENT}State::recv(2)\n");
    dir(&[
        ("seek.spock", SEEK),
        ("sent.trace", SENT),
        ("received.trace", &received),
        ("unsure.trace", &unsure),
        ("wrong.trace", &wrong),
    ])
}

fn goal_args<'a>(trace: &'a str, goal: &'a str) -> [&'a str; 7] {
    ["trace", "seek.spock", trace, "--model", "checked", "--goal", goal]
}

#[test]
fn a_goal_that_holds_in_every_candidate_state_passes() {
    let d = seek_dir();
    for goal in ["seek_one_in_flight", "State::no_one_in_flight", "no_one_in_flight"] {
        let run = spock(d.path(), &goal_args("sent.trace", goal));
        assert_eq!(run.code, 0, "{goal}: {}{}", run.stdout, run.stderr);
        assert!(
            run.stdout.contains(&format!("\ngoal {goal}: holds in all 1 candidate state\n")),
            "{}",
            run.stdout
        );
        let (code, v) = json(d.path(), &goal_args("sent.trace", goal));
        assert_eq!(code, 0, "{v}");
        assert_eq!(v["version"], 1);
        assert_eq!(v["outcome"]["kind"], "matches");
        // Right after the last line 1 is in flight; a loss since may have taken it.
        let closed = serde_json::json!({"holds": "some", "count": 1, "candidates": 2});
        assert_eq!(
            v["goal"],
            serde_json::json!({"name": "State::no_one_in_flight", "holds": "all", "holding": 1,
                               "candidates": 1, "closed": closed})
        );
        assert!(v.get("gates").is_none(), "{v}");
    }
    // Without --goal, the report has no goal.
    let (code, v) = json(d.path(), &["trace", "seek.spock", "sent.trace", "--model", "checked"]);
    assert_eq!(code, 0);
    assert!(v.get("goal").is_none() && v.get("gates").is_none(), "{v}");
}

#[test]
fn a_goal_a_hidden_step_may_have_undone_is_inconclusive_and_exits_16() {
    let d = seek_dir();
    // Message 1 may have been lost, unlogged, before 2 was sent.
    let args = goal_args("unsure.trace", "seek_one_in_flight");
    let run = spock(d.path(), &args);
    assert_eq!(run.code, 16, "{}{}", run.stdout, run.stderr);
    let line = "goal seek_one_in_flight: holds in 1 of 2 candidate states (inconclusive: observe \
                more fields or stop hiding actions)";
    assert!(run.stdout.contains(&format!("\n{line}\n")), "{}", run.stdout);
    assert!(!run.stdout.contains("trace coverage failed"), "{}", run.stdout);
    let (code, v) = json(d.path(), &args);
    assert_eq!(code, 16, "{v}");
    assert_eq!(v["version"], 1);
    assert_eq!(v["outcome"]["kind"], "coverage");
    assert_eq!(v["outcome"]["errors"], serde_json::json!([line]));
    assert_eq!(v["goal"]["holds"], "some");
    assert_eq!(
        v["gates"],
        serde_json::json!([{"kind": "goal", "name": "State::no_one_in_flight", "holds": "some",
                            "holding": 1, "candidates": 2}])
    );
    // A matching trace's behavior is still reported.
    assert_eq!(v["matched"], 3);
}

#[test]
fn a_goal_the_run_went_past_exits_16_with_none() {
    let d = seek_dir();
    let args = goal_args("received.trace", "State::no_one_in_flight");
    let run = spock(d.path(), &args);
    assert_eq!(run.code, 16, "{}{}", run.stdout, run.stderr);
    assert!(
        run.stdout.contains(
            "\ngoal State::no_one_in_flight: holds in none of 1 candidate state (the run took a \
             branch away from the goal; retry with another seed)\n"
        ),
        "{}",
        run.stdout
    );
    let (code, v) = json(d.path(), &args);
    assert_eq!(code, 16, "{v}");
    assert_eq!(v["outcome"]["kind"], "coverage");
    assert_eq!(v["gates"][0]["holds"], "none");
    assert_eq!(v["gates"][0]["candidates"], 1);
    // With another gate failing too, both are listed, the goal's last.
    let args = [&args[..], &["--require-actions", "lose"]].concat();
    let (code, v) = json(d.path(), &args);
    assert_eq!(code, 16, "{v}");
    let errors = v["outcome"]["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 2, "{v}");
    assert!(errors[1].as_str().unwrap().starts_with("goal State::no_one_in_flight: holds in none"));
}

#[test]
fn a_mismatch_or_an_error_comes_before_the_goal() {
    let d = seek_dir();
    // No behavior receives 2, which was never sent.
    let (code, v) = json(d.path(), &goal_args("wrong.trace", "seek_one_in_flight"));
    assert_eq!(code, 14, "{v}");
    assert_eq!(v["outcome"]["kind"], "diverges");
    assert!(v.get("goal").is_none() && v.get("gates").is_none(), "{v}");
    // Checked against the seek model itself, the search invariant fails: 12, not a goal.
    let args = ["trace", "seek.spock", "sent.trace", "--model", "seek_one_in_flight"];
    let (code, v) = json(d.path(), &[&args[..], &["--goal", "seek_one_in_flight"]].concat());
    assert_eq!(code, 12, "{v}");
    assert_eq!(v["outcome"]["kind"], "invariant");
    assert!(v.get("goal").is_none(), "{v}");
    // A goal that names nothing, or a model that has no search invariant, is an error.
    for (goal, says) in [
        ("missing", "the goal missing names no function"),
        ("checked", "--goal checked: a seek model names its search invariant"),
    ] {
        let run = spock(d.path(), &goal_args("sent.trace", goal));
        assert_eq!(run.code, 150, "{goal}: {}{}", run.stdout, run.stderr);
        let (code, v) = json(d.path(), &goal_args("sent.trace", goal));
        assert_eq!(code, 150, "{v}");
        assert_eq!(v["outcome"]["kind"], "error");
        assert!(v["outcome"]["message"].as_str().unwrap().starts_with(says), "{v}");
    }
}

/// With a hidden action the run may or may not have taken, the invariant fails in only some of
/// the states it could be in after the line: the report says how many (exit stays 12).
#[test]
fn an_invariant_violated_under_partial_observation_says_in_how_many_states() {
    let spec = r#"
struct State { x: Int, bumped: Bool }
impl State {
    action init() -> State { State { x: 0, bumped: false } }
    action step(self) -> State { Self { ..self, x: self.x + 1 } }
    action bump(self) -> State {
        require !self.bumped;
        Self { x: self.x + 2, bumped: true }
    }
    action next(self) -> State { any { self.step(), self.bump() } }
    fn small(self) -> Bool { self.x <= 1 }
    fn zero(self) -> Bool { self.x == 0 }
}
model some {
    init = State::init;
    next = State::next;
    hidden = [State::bump];
    invariants = [State::small];
}
model every {
    init = State::init;
    next = State::next;
    hidden = [State::bump];
    invariants = [State::zero];
}
"#;
    let trace = "{\"state\":{\"x\":0,\"bumped\":false}}\n{\"action\":\"step\"}\n";
    let d = dir(&[("h.spock", spec), ("h.jsonl", trace)]);

    // After line 2 the run is at x = 1, at x = 3 (bump, then step), or at x = 2 (the bump taken
    // before line 2 and no step yet): `small` fails in 2 of the 3.
    let args = ["trace", "h.spock", "h.jsonl", "--model", "some"];
    let run = spock(d.path(), &args);
    assert_eq!(run.code, 12, "{}", run.stdout);
    assert!(
        run.stdout.contains(
            "invariant State::small is violated before line 2 of h.jsonl in 2 of 3 states the run could be in"
        ),
        "{}",
        run.stdout
    );
    let (code, report) = json(d.path(), &args);
    assert_eq!(code, 12);
    assert_eq!(
        report["outcome"],
        serde_json::json!({
            "kind": "invariant", "name": "State::small", "line": 2, "states": 2, "of": 3
        })
    );

    let args = ["trace", "h.spock", "h.jsonl", "--model", "every"];
    let run = spock(d.path(), &args);
    assert_eq!(run.code, 12, "{}", run.stdout);
    assert!(
        run.stdout.contains("is violated at line 2 of h.jsonl in all 3 states the run could be in"),
        "{}",
        run.stdout
    );
    let (_, report) = json(d.path(), &args);
    assert_eq!((&report["outcome"]["states"], &report["outcome"]["of"]), (&3.into(), &3.into()));
}

/// Six hidden actions, each setting `y`, from which the run may have taken any one before
/// line 2: 13 states it could be in after it, 12 of them with `y` set.
const SIX_HIDDEN: &str = r#"
struct State { y: Int, x: Int }
impl State {
    action init() -> State { State { y: 0, x: 0 } }
    action step(self) -> State { Self { ..self, x: self.x + 1 } }
    action h1(self) -> State { require self.y == 0; Self { ..self, y: 1 } }
    action h2(self) -> State { require self.y == 0; Self { ..self, y: 2 } }
    action h3(self) -> State { require self.y == 0; Self { ..self, y: 3 } }
    action h4(self) -> State { require self.y == 0; Self { ..self, y: 4 } }
    action h5(self) -> State { require self.y == 0; Self { ..self, y: 5 } }
    action h6(self) -> State { require self.y == 0; Self { ..self, y: 6 } }
    action next(self) -> State {
        any { self.step(), self.h1(), self.h2(), self.h3(), self.h4(), self.h5(), self.h6() }
    }
    fn unset(self) -> Bool { self.y == 0 }
    // Undefined at y = 3, which the census reaches after h1's state has violated it.
    fn clean(self) -> Bool { self.y == 0 || 10 / (self.y - 3) > 100 }
}
model w {
    init = State::init;
    next = State::next;
    hidden = [State::h1, State::h2, State::h3, State::h4, State::h5, State::h6];
    invariants = [State::unset];
}
model divides {
    ..w;
    invariants = [State::clean];
}
"#;

const SIX_TRACE: &str = "{\"state\":{\"y\":0,\"x\":0}}\n{\"action\":\"step\"}\n";

/// A census cut short by --max-states is not reported as if it were all of them: the verdict
/// stands, uncounted.
#[test]
fn a_census_cut_short_by_max_states_is_left_out() {
    let d = dir(&[("six.spock", SIX_HIDDEN), ("six.jsonl", SIX_TRACE)]);
    let args = ["trace", "six.spock", "six.jsonl", "--model", "w"];
    let (code, report) = json(d.path(), &args);
    assert_eq!(code, 12, "{report}");
    assert_eq!((&report["outcome"]["states"], &report["outcome"]["of"]), (&12.into(), &13.into()));
    for most in ["2", "4"] {
        let (code, report) = json(d.path(), &[&args[..], &["--max-states", most]].concat());
        assert_eq!(code, 12, "--max-states {most}: {report}");
        assert_eq!(report["outcome"]["kind"], "invariant", "{report}");
        assert!(report["outcome"].get("states").is_none(), "--max-states {most}: {report}");
        assert!(report["outcome"].get("of").is_none(), "--max-states {most}: {report}");
        let run = spock(d.path(), &[&args[..], &["--max-states", most]].concat());
        assert!(!run.stdout.contains("states the run could be in"), "{}", run.stdout);
    }
}

/// An invariant that fails to evaluate in a state the census counts after the violation was
/// found leaves the violation standing: the first violation wins, uncounted.
#[test]
fn an_error_while_counting_keeps_the_violation() {
    let d = dir(&[("six.spock", SIX_HIDDEN), ("six.jsonl", SIX_TRACE)]);
    let args = ["trace", "six.spock", "six.jsonl", "--model", "divides"];
    let (code, report) = json(d.path(), &args);
    assert_eq!(code, 12, "{report}");
    assert_eq!(report["outcome"]["kind"], "invariant", "{report}");
    assert_eq!(report["outcome"]["name"], "State::clean", "{report}");
    assert!(report["outcome"].get("of").is_none(), "{report}");
}
