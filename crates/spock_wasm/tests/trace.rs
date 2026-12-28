//! `trace`, natively: the report `spock trace --json` prints, and what `spock trace` prints,
//! by the same code.

mod common;

use common::timeless;
use serde_json::Value;
use spock_wasm::{TraceOptions, options_of, trace_report};

/// RFD0008's counter.
const COUNTER: &str = r#"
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

fn trace(text: &str, options: &str) -> Value {
    let options: TraceOptions = options_of(options).expect("the options");
    serde_json::from_str(&trace_report(COUNTER, text, &options)).expect("a report is JSON")
}

#[test]
fn a_run_the_spec_allows_matches_and_says_what_it_covers() {
    let run = r#"{"state":{"x":0,"done":[]}}
{"action":"incr","args":["a"],"state":{"x":1}}
{"action":"incr","args":["b"],"state":{"x":2}}
"#;
    let report = trace(run, r#"{"tracePath": "run.jsonl"}"#);
    assert_eq!(report["outcome"]["kind"], "matches");
    assert_eq!(report["trace"], "run.jsonl");
    assert_eq!((report["states"].as_u64(), report["matched"].as_u64()), (Some(3), Some(3)));
    assert_eq!(report["coverage"]["actions"], serde_json::json!(["State::incr"]));
    assert_eq!(report.get("text"), None, "text only when asked");
    let report = trace(run, r#"{"tracePath": "run.jsonl", "text": true}"#);
    let text = "two: ok, a behavior matches all 3 states of run.jsonl \
                (at most 1 candidate state, 4 generated in T s) 🖖\n";
    assert_eq!(timeless(report["text"].as_str().expect("the text")), text);
}

/// A run whose second increment was lost: its third line, the state after it, has `x` at 1.
const LOST: &str = r#"{"state":{"x":0,"done":[]}}
{"action":"incr","args":["a"],"state":{"x":1}}
{"action":"incr","args":["b"],"state":{"x":1}}
"#;

#[test]
fn a_lost_update_diverges_at_its_line() {
    let report = trace(LOST, "{}");
    assert_eq!(report["outcome"]["kind"], "diverges");
    assert_eq!(report["outcome"]["line"], 3);
    assert_eq!(report["matched"], 2);
}

#[test]
fn the_text_is_what_spock_trace_prints() {
    let report = trace(LOST, r#"{"tracePath": "lost.jsonl", "text": true}"#);
    let line = LOST.lines().nth(2).expect("a third line");
    let carets = "^".repeat(line.len());
    let text = format!(
        "error: no behavior of two matches line 3 of lost.jsonl\n --> lost.jsonl:3:1\n  |\n\
         3 | {line}\n  | {carets}\n\
         the spec's State::incr(b) gives x = 2, and the line says x = 1\n\
         a behavior that matches lines 1 to 2, 2 states:\n\
         \x20 1  State::init  // line 1\n       x = 0\n       done = {{}}\n\
         \x20 2  State::incr(a)  // line 2\n       x = 1\n       done = {{a}}\n\
         two: a behavior matches 2 of 3 states of lost.jsonl \
         (at most 1 candidate state, 4 generated in T s)\n\
         🖖 \"It is curious how often reality fails to obey a logical specification.\" — Spock\n"
    );
    assert_eq!(timeless(report["text"].as_str().expect("the text")), text);
}

#[test]
fn a_trace_that_isnt_json_is_located_in_the_trace() {
    let report = trace("{\"state\":{\"x\":0,\"done\":[]}}\nnot json\n", "{}");
    assert_eq!(report["outcome"]["kind"], "error");
    assert_eq!(report["outcome"]["location"]["file"], "trace.jsonl");
    assert_eq!(report["outcome"]["location"]["line"], 2);
    let report = trace("{\"state\":{\"x\":0,\"done\":[]}}\nnot json\n", r#"{"text": true}"#);
    let text = "error: expected a JSON object on each line: expected ident at line 1 column 2\n \
                --> trace.jsonl:2:1\n  |\n2 | not json\n  | ^^^^^^^^\n";
    assert_eq!(report["text"], text);
}

#[test]
fn trace_session_pushes_rolls_back_snapshots_frontier_and_reopens_issue_28() {
    use spock_wasm::TraceSession;

    let opts: TraceOptions = options_of("{}").expect("options");
    let mut session = TraceSession::open_native(COUNTER, &opts).expect("open session");
    let r0: Value =
        serde_json::from_str(&session.push_line(r#"{"state":{"x":0,"done":[]}}"#)).unwrap();
    assert_eq!(r0["ok"], true);
    assert_eq!(r0["states"], 1);
    assert_eq!(r0["matched"], 1);

    let r1: Value = serde_json::from_str(
        &session.push_line(r#"{"action":"incr","args":["a"],"state":{"x":1}}"#),
    )
    .unwrap();
    assert_eq!(r1["ok"], true);
    assert_eq!(r1["matched"], 2);

    // Refused bad step rolls back cleanly without changing matched count or frontier.
    let bad: Value = serde_json::from_str(
        &session.push_line(r#"{"action":"incr","args":["b"],"state":{"x":99}}"#),
    )
    .unwrap();
    assert_eq!(bad["ok"], false);
    assert_eq!(bad["report"]["outcome"]["kind"], "diverges");
    assert_eq!(session.matched_count(), 2);

    // Persist frontier snapshot (simulating DO eviction) and reopen a fresh TraceSession.
    let snap_json = session.frontier_json();
    let snap: Value = serde_json::from_str(&snap_json).unwrap();
    assert_eq!(snap["version"], 1);
    assert_eq!(snap["matched"], 2);
    assert_eq!(snap["frontier"].as_array().unwrap().len(), 1);
    assert_eq!(snap["frontier"][0]["x"], 1);

    let mut reopened =
        TraceSession::reopen_native(COUNTER, &snap_json, &opts).expect("reopen from frontier");
    assert_eq!(reopened.matched_count(), 2);

    // Bad step after reopen is still rejected and leaves frontier intact.
    let bad2: Value = serde_json::from_str(
        &reopened.push_line(r#"{"action":"incr","args":["a"],"state":{"x":2}}"#),
    )
    .unwrap();
    assert_eq!(bad2["ok"], false);
    assert_eq!(reopened.matched_count(), 2);

    // Valid next step after reopen succeeds seamlessly!
    let r2: Value = serde_json::from_str(
        &reopened.push_line(r#"{"action":"incr","args":["b"],"state":{"x":2}}"#),
    )
    .unwrap();
    assert_eq!(r2["ok"], true);
    assert_eq!(r2["states"], 1);
    assert_eq!(r2["matched"], 3);

    let beh: Value = serde_json::from_str(&reopened.behavior_json()).unwrap();
    assert_eq!(beh["ok"], true);
    assert_eq!(beh["matched"], 3);
    assert_eq!(beh["behavior"].as_array().unwrap().len(), 2);

    // Reset clears session back to initial state.
    reopened.reset_native();
    assert_eq!(reopened.matched_count(), 0);
}
