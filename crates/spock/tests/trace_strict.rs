//! `spock trace --strict` (RFD0016): the inputs a system refused, judged in F, the states the
//! run could be in where each comes, closed under hidden steps. A refusal fails if the input
//! is enabled in all of F, passes if in none, and is inconclusive if in some.

use std::path::Path;
use std::process::Command;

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

/// A channel whose system doesn't log losses (`lose` is hidden), and `poison`, whose step
/// breaks the invariant.
const SPEC: &str = r#"
struct State {
    inbox: Set<Int>,
    got: Set<Int>,
    bad: Bool,
}

impl State {
    action init() -> State {
        State { inbox: {}, got: {}, bad: false }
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

    action poison(self) -> State {
        Self { ..self, bad: true }
    }

    action next(self) -> State {
        any {
            any m in 0..3 { any { self.send(m), self.recv(m), self.lose(m) } },
            self.poison(),
        }
    }

    fn ok(self) -> Bool { !self.bad }
}

model m {
    init = State::init;
    next = State::next;
    invariants = [State::ok];
    hidden = [State::lose];
    deadlock = false;
}
"#;

const INIT: &str = r#"{"state": {"inbox": [], "got": [], "bad": false}}"#;
const SEND1: &str = r#"{"action": "State::send", "args": [1]}"#;

fn refused(action: &str, args: &str) -> String {
    format!(r#"{{"refused": true, "action": "State::{action}", "args": [{args}]}}"#)
}

/// A directory with the spec and the trace of `lines`, as t.jsonl.
fn setup(lines: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("a temp dir");
    std::fs::write(dir.path().join("chan.spock"), SPEC).unwrap();
    std::fs::write(dir.path().join("t.jsonl"), lines.join("\n") + "\n").unwrap();
    dir
}

fn strict(dir: &Path, extra: &[&str]) -> (Run, Value) {
    let args = [&["trace", "chan.spock", "t.jsonl", "--strict"][..], extra].concat();
    let run = spock(dir, &args);
    let json = spock(dir, &[&args[..], &["--json"]].concat());
    assert_eq!(json.code, run.code, "the text and JSON runs exit alike");
    let report =
        serde_json::from_str(&json.stdout).unwrap_or_else(|e| panic!("{e}: {}", json.stdout));
    (run, report)
}

#[test]
fn a_refusal_the_model_also_refuses_everywhere_passes() {
    // 2 was never sent: no state of F can receive it.
    let d = setup(&[INIT, SEND1, &refused("recv", "2")]);
    let (run, v) = strict(d.path(), &[]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("strict: 1 refused inputs: 1 passed, 0 inconclusive, 0 failed"));
    assert_eq!(v["outcome"]["kind"], "matches", "{v}");
    let probe = &v["strict"]["probes"][0];
    assert_eq!(probe["line"], 3);
    assert_eq!(probe["action"], "State::recv");
    assert_eq!(probe["args"], serde_json::json!([2]));
    // F: {1} right after the send, and {} after its loss.
    assert_eq!((probe["enabled"].clone(), probe["candidates"].clone()), (0.into(), 2.into()));
    assert_eq!(probe["verdict"], "passed");
    assert_eq!(v["strict"]["passed"], 1);
}

#[test]
fn a_refusal_of_an_input_enabled_everywhere_diverges() {
    // Sending 2 is enabled in every state of F, so no behavior refuses it.
    let d =
        setup(&[INIT, SEND1, &refused("send", "2"), r#"{"action": "State::recv", "args": [1]}"#]);
    let (run, v) = strict(d.path(), &[]);
    assert_eq!(run.code, 14, "{}{}", run.stdout, run.stderr);
    assert!(
        run.stdout.contains(
            "strict: line 3 refuses State::send(2), enabled in 2 of 2 states the run could be \
             in: no behavior refuses it"
        ),
        "{}",
        run.stdout
    );
    assert_eq!(v["outcome"]["kind"], "diverges", "{v}");
    assert_eq!(v["outcome"]["line"], 3, "{v}");
    assert_eq!(v["outcome"]["refused"]["verdict"], "failed", "{v}");
    assert_eq!(v["outcome"]["misses"], serde_json::json!([]));
    // The check stops at the failed refusal: the line after it isn't matched.
    assert_eq!(v["matched"], 2, "{v}");
}

#[test]
fn an_input_whose_step_breaks_an_invariant_is_still_enabled() {
    // poison's step breaks the invariant, but it exists: refusing poison is wrong.
    let d = setup(&[INIT, &refused("poison", "")]);
    let (run, v) = strict(d.path(), &[]);
    assert_eq!(run.code, 14, "{}{}", run.stdout, run.stderr);
    assert_eq!(v["outcome"]["refused"]["action"], "State::poison", "{v}");
}

#[test]
fn a_refusal_a_hidden_step_may_explain_is_inconclusive() {
    // Receiving 1 is enabled where 1 is in flight, and not where it was lost, unlogged.
    let d = setup(&[INIT, SEND1, &refused("recv", "1")]);
    let (run, v) = strict(d.path(), &[]);
    assert_eq!(run.code, 18, "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("enabled in 1 of 2 states"), "{}", run.stdout);
    assert!(run.stdout.contains("inconclusive: observe more"), "{}", run.stdout);
    assert_eq!(v["outcome"], serde_json::json!({"kind": "inconclusive", "count": 1, "max": 0}));
    assert_eq!(v["strict"]["inconclusive"], 1);
    // Allowed one, it passes the gate.
    let (run, v) = strict(d.path(), &["--max-inconclusive", "1"]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert_eq!(v["outcome"]["kind"], "matches");
    assert_eq!(v["strict"]["max_inconclusive"], 1);
}

#[test]
fn a_line_that_fails_before_a_refusal_is_the_verdict() {
    // recv(2) diverges at line 2; the refusal after it is never judged.
    let d = setup(&[INIT, r#"{"action": "State::recv", "args": [2]}"#, &refused("send", "1")]);
    let (run, v) = strict(d.path(), &[]);
    assert_eq!(run.code, 14, "{}{}", run.stdout, run.stderr);
    assert_eq!(v["outcome"]["kind"], "diverges");
    assert_eq!(v["outcome"]["line"], 2);
    assert!(v["outcome"].get("refused").is_none(), "{v}");
    assert_eq!(v["strict"]["probes"], serde_json::json!([]));
}

#[test]
fn refused_lines_need_strict_and_are_inputs_only() {
    // Without --strict a refused line is no line of a trace.
    let d = setup(&[INIT, &refused("recv", "2")]);
    let run = spock(d.path(), &["trace", "chan.spock", "t.jsonl"]);
    assert_eq!(run.code, 150, "{}{}", run.stdout, run.stderr);
    // A refused input names an action, sees no state, and comes after the initial state.
    for (bad, says) in [
        (r#"{"refused": true, "args": [1]}"#, "names its `action`"),
        (
            r#"{"refused": true, "action": "State::recv", "args": [1], "state": {"bad": true}}"#,
            "not `state`",
        ),
        (r#"{"refused": false, "action": "State::recv", "args": [1]}"#, "`refused` is `true`"),
    ] {
        let d = setup(&[INIT, bad]);
        let run = spock(d.path(), &["trace", "chan.spock", "t.jsonl", "--strict"]);
        assert_eq!(run.code, 150, "{bad}: {}{}", run.stdout, run.stderr);
        assert!(run.stderr.contains(says), "{bad}: {}", run.stderr);
    }
    let d = setup(&[&refused("recv", "1"), INIT]);
    let run = spock(d.path(), &["trace", "chan.spock", "t.jsonl", "--strict"]);
    assert_eq!(run.code, 150);
    assert!(run.stderr.contains("comes after the initial state"), "{}", run.stderr);
}

#[test]
fn strict_is_one_trace_searched_breadth_first() {
    let d = setup(&[INIT, SEND1]);
    for extra in [&["--depth-first"][..], &[]] {
        let args = if extra.is_empty() {
            vec!["trace", "chan.spock", "--log", "a=t.jsonl", "--strict"]
        } else {
            [&["trace", "chan.spock", "t.jsonl", "--strict"][..], extra].concat()
        };
        let run = spock(d.path(), &args);
        assert_eq!(run.code, 150, "{args:?}: {}{}", run.stdout, run.stderr);
        assert!(run.stderr.contains("--strict is checked on one trace"), "{}", run.stderr);
    }
}
