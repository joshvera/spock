//! `spock trace --log`: several logs of one run, each in its own order, ordered between them
//! only by their `clock`s and the ids they send and receive (RFD0008, slice 3).

use std::{path::Path, process::Command};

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

/// Deliveries one service admits and another takes and handles, each once.
const INBOX: &str = r#"
type Id;

struct State {
    admitted: Set<Id>,
    taken: Set<Id>,
    handled: Set<Id>,
}

impl State {
    action init() -> State {
        State { admitted: {}, taken: {}, handled: {} }
    }

    action admit(self, d: Id) -> State {
        require !(d in self.admitted);
        Self { ..self, admitted: self.admitted | {d} }
    }

    action take(self, d: Id) -> State {
        require d in self.admitted && !(d in self.taken);
        Self { ..self, taken: self.taken | {d} }
    }

    action handle(self, d: Id) -> State {
        require d in self.taken && !(d in self.handled);
        Self { ..self, handled: self.handled | {d} }
    }

    action next(self) -> State {
        any d: Id { any { self.admit(d), self.take(d), self.handle(d) } }
    }
}

model two {
    type Id = {d1, d2};
    init = State::init;
    next = State::next;
    deadlock = false;
}
"#;

const TRUSTED: &str = r#"{"state": {"admitted": []}}
{"action": "State::admit", "args": ["d1"], "sends": "d1"}
{"action": "State::admit", "args": ["d2"], "sends": "d2"}
"#;

fn dir(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("a temp dir");
    for (name, text) in files {
        std::fs::write(dir.path().join(name), text).expect("a file");
    }
    dir
}

const LOGS: [&str; 5] = ["trace", "inbox.spock", "--log", "trusted=trusted.jsonl", "--log"];

#[test]
fn logs_match_in_an_order_their_ids_allow() {
    let orchestrator = r#"{"state": {"taken": [], "handled": []}}
{"action": "State::take", "args": ["d2"], "receives": "d2"}
{"action": "State::handle", "args": ["d2"]}
{"action": "State::take", "args": ["d1"], "receives": "d1"}
"#;
    let d = dir(&[("inbox.spock", INBOX), ("trusted.jsonl", TRUSTED), ("o.jsonl", orchestrator)]);
    let run = spock(d.path(), &[&LOGS[..], &["orchestrator=o.jsonl"]].concat());
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("ok, a behavior matches all 7 states of 2 logs"), "{}", run.stdout);
}

#[test]
fn a_second_take_diverges_in_every_order() {
    let orchestrator = r#"{"state": {"taken": [], "handled": []}}
{"action": "State::take", "args": ["d1"], "receives": "d1"}
{"action": "State::take", "args": ["d1"]}
"#;
    let d = dir(&[("inbox.spock", INBOX), ("trusted.jsonl", TRUSTED), ("o.jsonl", orchestrator)]);
    for depth in [false, true] {
        let mut args = [&LOGS[..], &["orchestrator=o.jsonl"]].concat();
        if depth {
            args.push("--depth-first");
        }
        let run = spock(d.path(), &args);
        assert_eq!(run.code, 14, "{}{}", run.stdout, run.stderr);
        assert!(
            run.stdout.contains(
                "no order of the logs has a behavior of two that matches orchestrator line 3"
            ),
            "{}",
            run.stdout
        );
        assert!(
            run.stdout.contains("orchestrator: 2 of 3 matched, line 3 next, which no state takes"),
            "{}",
            run.stdout
        );
    }
}

#[test]
fn a_receive_before_its_send_in_one_log_is_an_error() {
    let looped = r#"{"state": {}}
{"action": "State::take", "args": ["d1"], "receives": "d1"}
{"action": "State::admit", "args": ["d1"], "sends": "d1"}
"#;
    let d = dir(&[("inbox.spock", INBOX), ("trusted.jsonl", TRUSTED), ("l.jsonl", looped)]);
    let run = spock(d.path(), &["trace", "inbox.spock", "--log", "l=l.jsonl"]);
    assert_eq!(run.code, 150, "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("before itself"), "{}", run.stdout);
}

#[test]
fn an_id_no_log_sends_is_a_warning() {
    let orchestrator = r#"{"state": {}}
{"action": "State::take", "args": ["d1"], "receives": "d7"}
"#;
    let d = dir(&[("inbox.spock", INBOX), ("trusted.jsonl", TRUSTED), ("o.jsonl", orchestrator)]);
    let run = spock(d.path(), &[&LOGS[..], &["o=o.jsonl"]].concat());
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(run.stderr.contains("no log sends d7"), "{}", run.stderr);
}

#[test]
fn a_clock_orders_lines_across_logs() {
    // o's take of d1 saw t's first step: the admit of d1. Without the clock, the order
    // admit, admit... is also possible; with a clock naming a log that doesn't exist, it's an
    // error.
    let t = r#"{"state": {}}
{"action": "State::admit", "args": ["d1"], "clock": {"t": 1}}
"#;
    let o = r#"{"state": {}}
{"action": "State::take", "args": ["d1"], "clock": {"t": 1, "o": 1}}
"#;
    let bad = r#"{"state": {}}
{"action": "State::take", "args": ["d1"], "clock": {"x": 1}}
"#;
    let d = dir(&[("inbox.spock", INBOX), ("t.jsonl", t), ("o.jsonl", o), ("bad.jsonl", bad)]);
    let run =
        spock(d.path(), &["trace", "inbox.spock", "--log", "t=t.jsonl", "--log", "o=o.jsonl"]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("in the order t:2 o:2"), "{}", run.stdout);
    let run =
        spock(d.path(), &["trace", "inbox.spock", "--log", "t=t.jsonl", "--log", "o=bad.jsonl"]);
    assert_eq!(run.code, 150, "{}{}", run.stdout, run.stderr);
    assert!(run.stderr.contains("the clock names x, which is no log's name"), "{}", run.stderr);
}

#[test]
fn trace_has_no_goal_or_stats_flag() {
    // --goal and --stats left the CLI (5/5 plan, Phase 4): the parser refuses them.
    let d = dir(&[("inbox.spock", INBOX), ("t.jsonl", TRUSTED)]);
    for flag in [&["--goal", "no_x"][..], &["--stats"][..]] {
        let args = [&["trace", "inbox.spock", "t.jsonl"][..], flag].concat();
        let run = spock(d.path(), &args);
        assert_eq!(run.code, 2, "{flag:?}: {}{}", run.stdout, run.stderr);
        assert!(run.stderr.contains("unexpected argument"), "{}", run.stderr);
    }
}

#[test]
fn several_logs_or_depth_first_refuse_the_coverage_gates() {
    // The gates are checked on one trace searched breadth first. Under --log or
    // --depth-first they used to pass silently (review finding); now they are refused.
    let orchestrator = r#"{"state": {"taken": [], "handled": []}}
{"action": "State::take", "args": ["d1"], "receives": "d1"}
"#;
    let d = dir(&[
        ("inbox.spock", INBOX),
        ("trusted.jsonl", TRUSTED),
        ("o.jsonl", orchestrator),
        ("t.jsonl", TRUSTED),
    ]);
    let several = [&LOGS[..], &["orchestrator=o.jsonl"]].concat();
    let depth = ["trace", "inbox.spock", "t.jsonl", "--depth-first"].to_vec();
    let gates: [&[&str]; 5] = [
        &["--require-all-actions"],
        &["--require-actions", "State::handle"],
        &["--require-all-fields"],
        &["--require-fields", "handled"],
        &["--max-stutters", "0"],
    ];
    for (base, mode) in [(&several, "--log"), (&depth, "--depth-first")] {
        for gate in gates {
            let args = [&base[..], gate].concat();
            let run = spock(d.path(), &args);
            assert_eq!(run.code, 150, "{args:?}: {}{}", run.stdout, run.stderr);
            let says = format!("{} is checked on one trace searched breadth first", gate[0]);
            assert!(run.stderr.contains(&says), "{}", run.stderr);
            assert!(run.stderr.contains(&format!("{mode} can't check it")), "{}", run.stderr);
            let json = spock(d.path(), &[&args[..], &["--json"]].concat());
            assert_eq!(json.code, 150);
            let v: serde_json::Value = serde_json::from_str(json.stdout.trim()).expect("JSON");
            assert_eq!(v["outcome"]["kind"], "error", "{v}");
            let message = v["outcome"]["message"].as_str().unwrap();
            assert!(message.starts_with(gate[0]), "{v}");
        }
    }
}

#[test]
fn several_logs_or_depth_first_say_how_they_searched() {
    let orchestrator = r#"{"state": {"taken": [], "handled": []}}
{"action": "State::take", "args": ["d1"], "receives": "d1"}
"#;
    let d = dir(&[("inbox.spock", INBOX), ("trusted.jsonl", TRUSTED), ("o.jsonl", orchestrator)]);
    for (depth, name) in [(false, "breadth_first"), (true, "depth_first")] {
        let mut args = [&LOGS[..], &["orchestrator=o.jsonl"]].concat();
        if depth {
            args.push("--depth-first");
        }
        let run = spock(d.path(), &args);
        assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
        let line = format!("search: {}\n", name.replace('_', " "));
        assert!(run.stdout.starts_with(&line), "{}", run.stdout);
        let json = spock(d.path(), &[&args[..], &["--json"]].concat());
        let v: serde_json::Value = serde_json::from_str(json.stdout.trim()).expect("JSON");
        assert_eq!(v["search"], name, "{v}");
    }
}
