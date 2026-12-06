//! A system's own log, decoded on the host by a mapper and checked through the model's `log`
//! action (RFD0008 Slice 2, RFD0014): EWD998's Java log, in TLC's causal order.

use serde_json::{Map, Value, json};
use spock_trace::{Mapped, TraceEvent, try_from_json_logs};

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../spock/tests/fixtures/ewd998_trace");

/// EWD998's Java log line to a value of the spec's `Line`: a rename, with no meaning added.
fn ewd998(record: &Map<String, Value>) -> Mapped {
    if record.contains_key("N") && !record.contains_key("event") {
        return Mapped::Skip; // the header: the model binds N
    }
    if record.contains_key("failure") {
        return Mapped::Event(TraceEvent::line("Failed"));
    }
    let event = record.get("event").and_then(Value::as_str);
    if event == Some("d") {
        return Mapped::Event(TraceEvent::line(
            json!({ "Deactivate": { "node": record["node"] } }),
        ));
    }
    let pkt = &record["pkt"];
    let msg = match pkt["msg"]["type"].as_str() {
        Some("tok") => {
            let color = match pkt["msg"]["color"].as_str() {
                Some("white") => "White",
                Some("black") => "Black",
                other => return Mapped::Invalid(format!("a token's color is {other:?}")),
            };
            json!({ "LogTok": { "q": pkt["msg"]["q"], "color": color } })
        }
        Some("pl") => json!("LogPl"),
        Some("trm") => json!("LogTrm"),
        other => return Mapped::Invalid(format!("a message of type {other:?}")),
    };
    let message =
        |kind: &str| json!({ kind: { "snd": pkt["snd"], "rcv": pkt["rcv"], "msg": msg } });
    let line = match event {
        Some(">") => message("Send"),
        Some("<") => message("Recv"),
        other => return Mapped::Invalid(format!("an event {other:?}")),
    };
    Mapped::Event(TraceEvent::line(line))
}

fn spec() -> String {
    concat!(env!("CARGO_MANIFEST_DIR"), "/../../specs/ewd998_chan.spock").to_owned()
}

#[test]
fn the_log_decoded_by_a_mapper_conforms() {
    let ndjson = std::fs::read_to_string(format!("{DIR}/tlc/ordered.ndjson")).unwrap();
    let trace = try_from_json_logs(&ndjson, ewd998).unwrap();
    assert_eq!(trace.len(), 654);
    let matched = spock_trace::check(spec(), Some("trace"), &trace).unwrap();
    assert_eq!(matched.lines, 655);
}

#[test]
fn a_record_the_mapper_should_know_and_doesnt_is_an_error_not_a_skip() {
    let ndjson = std::fs::read_to_string(format!("{DIR}/tlc/ordered.ndjson")).unwrap();
    let ndjson = ndjson.replacen(r#""type":"pl""#, r#""type":"ping""#, 1);
    let err = try_from_json_logs(&ndjson, ewd998).unwrap_err();
    assert_eq!(err.message, "a message of type Some(\"ping\")");
}

#[test]
fn a_failure_in_the_log_is_rejected_at_its_line() {
    let ndjson = std::fs::read_to_string(format!("{DIR}/tlc/ordered.ndjson")).unwrap();
    let mut lines: Vec<String> = ndjson.lines().map(str::to_owned).collect();
    let mut record: Map<String, Value> = serde_json::from_str(&lines[115]).unwrap();
    record.insert("failure".into(), json!("boom"));
    lines[115] = Value::Object(record).to_string();
    let trace = try_from_json_logs(&lines.join("\n"), ewd998).unwrap();
    let rejected = spock_trace::check(spec(), Some("trace"), &trace).unwrap_err();
    assert_eq!(rejected.line, Some(116), "{rejected}");
}
