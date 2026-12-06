//! A record of the system's log that stands for a batch (RFD0008 slice 2): the host mapper
//! splits it into one line per item, and the model's `log` action maps each to its step.

use serde_json::{Map, Value, json};
use spock_trace::{Mapped, TraceEvent, try_from_json_logs};

/// A queue of messages 1, 2, 3, ... that a worker takes in order.
const SPEC: &str = r#"
struct State {
    taken: Int,
}

type Line = | Took { n: Int }

impl State {
    action init() -> State {
        State { taken: 0 }
    }

    action take(self) -> State {
        require self.taken < 3;
        Self { taken: self.taken + 1 }
    }

    action next(self) -> State {
        self.take()
    }

    action from_log(self, line: Line) -> State {
        match line {
            Took { n } => {
                let t = self.take();
                require t.taken == n;
                t
            }
        }
    }
}

model queue {
    init = State::init;
    next = State::next;
    log = State::from_log;
    deadlock = false;
}
"#;

/// `{"event": "take", "items": [1, 2]}` is one line per item it took.
fn mapper(record: &Map<String, Value>) -> Mapped {
    match record.get("event").and_then(Value::as_str) {
        Some("take") => match record.get("items").and_then(Value::as_array) {
            Some(items) => Mapped::Events(
                items.iter().map(|n| TraceEvent::line(json!({ "Took": { "n": n } }))).collect(),
            ),
            None => Mapped::Invalid("a take with no items".to_owned()),
        },
        Some("heartbeat") => Mapped::Skip,
        other => Mapped::Invalid(format!("an event {other:?}")),
    }
}

fn spec() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("queue.spock"), SPEC).unwrap();
    dir
}

#[test]
fn a_batch_record_is_a_line_per_item() {
    let ndjson = [
        r#"{"event":"take","items":[1,2]}"#,
        r#"{"event":"heartbeat"}"#,
        r#"{"event":"take","items":[3]}"#,
    ]
    .join("\n");
    let trace = try_from_json_logs(&ndjson, mapper).unwrap();
    assert_eq!(trace.len(), 3);
    let dir = spec();
    let matched = spock_trace::check(dir.path().join("queue.spock"), Some("queue"), &trace);
    assert_eq!(matched.unwrap().lines, 4);
}

#[test]
fn an_item_out_of_order_in_a_batch_is_rejected_at_its_line() {
    let trace = try_from_json_logs(r#"{"event":"take","items":[1,3]}"#, mapper).unwrap();
    let dir = spec();
    let rejected =
        spock_trace::check(dir.path().join("queue.spock"), Some("queue"), &trace).unwrap_err();
    assert_eq!(rejected.line, Some(2), "{rejected}");
}
