//! Zero-instrumentation adapters from existing structured JSON logs and OpenTelemetry
//! OTLP/JSON exports into [`Trace`].
//!
//! These let you validate runs from existing production or test observability pipelines
//! (such as `tracing_subscriber::fmt().json()`, `slog-json`, or OpenTelemetry OTLP/JSON
//! trace exports) without adding any `spock_trace` calls to application code.

use serde_json::{Map, Value};

use crate::{Trace, TraceEvent};

/// A decoded OpenTelemetry span from an OTLP/JSON payload (`resourceSpans[].scopeSpans[].spans[]`).
#[derive(Debug, Clone, PartialEq)]
pub struct OtelSpan {
    pub name: String,
    pub start_time_unix_nano: u64,
    pub end_time_unix_nano: u64,
    pub attributes: Map<String, Value>,
    pub events: Vec<OtelSpanEvent>,
}

/// A decoded OpenTelemetry span event (`span.events[]`).
#[derive(Debug, Clone, PartialEq)]
pub struct OtelSpanEvent {
    pub name: String,
    pub time_unix_nano: u64,
    pub attributes: Map<String, Value>,
}

const IGNORED_META_KEYS: &[&str] = &[
    "level",
    "timestamp",
    "time",
    "ts",
    "target",
    "msg",
    "message",
    "logger",
    "service",
    "pid",
    "hostname",
    "span",
    "spans",
    "fields",
    "event",
    "action",
    "args",
    "arg",
    "state",
    "spock",
];

/// Default convention mapper for a structured JSON object (handles both flat JSON logs and
/// `tracing_subscriber::fmt().json()` records whose user fields live under `"fields"`).
pub fn default_json_mapper(obj: &Map<String, Value>) -> Option<TraceEvent> {
    // Unwrap `tracing_subscriber::fmt().json()`'s nested `"fields": { ... }` object when present.
    let merged;
    let map: &Map<String, Value> = match obj.get("fields").and_then(Value::as_object) {
        Some(fields) => {
            let mut m = obj.clone();
            for (k, v) in fields {
                m.insert(k.clone(), v.clone());
            }
            merged = m;
            &merged
        }
        None => obj,
    };

    let event = map.get("event").and_then(Value::as_str);
    let action = map.get("action").and_then(Value::as_str);
    let raw_state = map.get("state").and_then(Value::as_object).cloned();

    let args: Vec<Value> = if let Some(arr) = map.get("args").and_then(Value::as_array) {
        arr.clone()
    } else if let Some(single) = map.get("arg") {
        vec![single.clone()]
    } else {
        Vec::new()
    };

    let collect_flat_state = || -> Option<Value> {
        let mut out = Map::new();
        for (k, v) in map {
            if IGNORED_META_KEYS.contains(&k.as_str()) {
                continue;
            }
            out.insert(k.clone(), parse_embedded_json(v));
        }
        (!out.is_empty()).then_some(Value::Object(out))
    };

    if event == Some("init") {
        let state = raw_state.map(Value::Object).or_else(collect_flat_state)?;
        return Some(TraceEvent::Init { state });
    }

    if let Some(act) = action.filter(|a| !a.is_empty()) {
        let state = raw_state
            .map(Value::Object)
            .or_else(collect_flat_state)
            .unwrap_or_else(|| Value::Object(Map::new()));
        return Some(TraceEvent::Step { action: act.to_owned(), args, state });
    }

    if let Some(state) = raw_state {
        return Some(TraceEvent::Saw { state: Value::Object(state) });
    }

    None
}

/// What a mapper makes of one record of a system's log, for [`try_from_json_logs`]. RFD0014
/// asks a mapper to tell unrelated input apart from a record it should understand and can't.
#[derive(Debug, Clone, PartialEq)]
pub enum Mapped {
    /// A line of the trace: often [`TraceEvent::line`], for the model's `log` action.
    Event(TraceEvent),
    /// Several lines, in order, for one record that stands for a batch: a record that took
    /// three messages off a queue is three lines, one per message. The model's `log` action
    /// maps each on its own, so each is checked as its own step (RFD0008 slice 2).
    Events(Vec<TraceEvent>),
    /// A record that isn't one of the run's events: another component's, a heartbeat.
    Skip,
    /// A record the mapper is meant to understand and can't: an event kind it doesn't know,
    /// a field missing. Never a silent skip.
    Invalid(String),
}

/// A record [`try_from_json_logs`] couldn't map: its 1-based line, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unmapped {
    pub line: usize,
    pub message: String,
}

impl std::fmt::Display for Unmapped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for Unmapped {}

/// Parses newline-delimited JSON logs into a [`Trace`] with `mapper`, which says of each
/// record whether it is an event, unrelated, or one it can't map: the first of those is an
/// error, not a skip. A line that isn't a JSON object is unrelated output, as plain text in
/// the same stream is.
pub fn try_from_json_logs<F>(ndjson: &str, mut mapper: F) -> Result<Trace, Unmapped>
where
    F: FnMut(&Map<String, Value>) -> Mapped,
{
    let trace = Trace::new();
    for (i, line) in ndjson.lines().enumerate() {
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        match mapper(&obj) {
            Mapped::Event(event) => trace.push(event),
            Mapped::Events(events) => events.into_iter().for_each(|event| trace.push(event)),
            Mapped::Skip => {}
            Mapped::Invalid(message) => return Err(Unmapped { line: i + 1, message }),
        }
    }
    Ok(trace)
}

/// Parses newline-delimited structured JSON logs (e.g. `tracing_subscriber::fmt().json()`,
/// `slog-json`, or Pino) into a [`Trace`] using a custom `mapper`. Unparseable or unmapped
/// lines are ignored so normal application logs pass through cleanly.
pub fn from_json_logs<F>(ndjson: &str, mut mapper: F) -> Trace
where
    F: FnMut(&Map<String, Value>) -> Option<TraceEvent>,
{
    let trace = Trace::new();
    for line in ndjson.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(ev) = mapper(&obj) {
            trace.push(ev);
        }
    }
    trace
}

/// Parses newline-delimited structured JSON logs into a [`Trace`] using [`default_json_mapper`].
pub fn from_json_logs_default(ndjson: &str) -> Trace {
    from_json_logs(ndjson, default_json_mapper)
}

/// Default convention mapper for an OpenTelemetry [`OtelSpan`].
///
/// Checks explicit `event`/`action`/`state` attributes first, then falls back to
/// `spock.init` / `spock.action` / `span.name` paired with `state.*` or `spock.state.*`
/// attributes. Unrelated spans return `None`.
pub fn default_otel_span_mapper(span: &OtelSpan) -> Option<TraceEvent> {
    if let Some(ev) = default_json_mapper(&span.attributes) {
        return Some(ev);
    }
    let spock_init = span.attributes.get("spock.init").and_then(Value::as_bool) == Some(true)
        || span.name == "init";
    let spock_action = span.attributes.get("spock.action").and_then(Value::as_str);

    let mut state_map = Map::new();
    for (k, v) in &span.attributes {
        if let Some(field) = k.strip_prefix("state.").or_else(|| k.strip_prefix("spock.state.")) {
            state_map.insert(field.to_owned(), parse_embedded_json(v));
        }
    }
    let state = (!state_map.is_empty()).then_some(Value::Object(state_map));

    let args: Vec<Value> = if let Some(arr) = span
        .attributes
        .get("spock.args")
        .or_else(|| span.attributes.get("args"))
        .and_then(Value::as_array)
    {
        arr.clone()
    } else if let Some(single) = span.attributes.get("spock.arg") {
        vec![single.clone()]
    } else {
        Vec::new()
    };

    if spock_init {
        return Some(TraceEvent::Init {
            state: state.unwrap_or_else(|| Value::Object(Map::new())),
        });
    }
    if let Some(act) = spock_action {
        return Some(TraceEvent::Step {
            action: act.to_owned(),
            args,
            state: state.unwrap_or_else(|| Value::Object(Map::new())),
        });
    }
    if let Some(state) = state {
        return Some(TraceEvent::Step { action: span.name.clone(), args, state });
    }
    None
}

/// Parses an OpenTelemetry OTLP/JSON export (`resourceSpans[].scopeSpans[].spans[]`) into a
/// [`Trace`], ordering spans by `(start_time_unix_nano, end_time_unix_nano)` and mapping each
/// span through `mapper`.
pub fn from_otel_json<F>(otlp_json: &str, mut mapper: F) -> Result<Trace, serde_json::Error>
where
    F: FnMut(&OtelSpan) -> Option<TraceEvent>,
{
    let root: Value = serde_json::from_str(otlp_json)?;
    let mut spans = extract_otlp_spans(&root);
    spans.sort_by_key(|s| (s.start_time_unix_nano, s.end_time_unix_nano));
    let trace = Trace::new();
    for span in &spans {
        if let Some(ev) = mapper(span) {
            trace.push(ev);
        }
    }
    Ok(trace)
}

/// Parses an OpenTelemetry OTLP/JSON export into a [`Trace`] using [`default_otel_span_mapper`]
/// (also mapping any matching span events first).
pub fn from_otel_json_default(otlp_json: &str) -> Result<Trace, serde_json::Error> {
    let root: Value = serde_json::from_str(otlp_json)?;
    let mut spans = extract_otlp_spans(&root);
    spans.sort_by_key(|s| (s.start_time_unix_nano, s.end_time_unix_nano));
    let trace = Trace::new();
    for span in &spans {
        for ev in &span.events {
            let mut attrs = ev.attributes.clone();
            attrs.entry("event".to_owned()).or_insert_with(|| Value::String(ev.name.clone()));
            if let Some(mapped) = default_json_mapper(&attrs) {
                trace.push(mapped);
            }
        }
        if let Some(mapped) = default_otel_span_mapper(span) {
            trace.push(mapped);
        }
    }
    Ok(trace)
}

fn extract_otlp_spans(root: &Value) -> Vec<OtelSpan> {
    let mut out = Vec::new();
    let Some(resource_spans) = root.get("resourceSpans").and_then(Value::as_array) else {
        return out;
    };
    for rs in resource_spans {
        let Some(scope_spans) = rs.get("scopeSpans").and_then(Value::as_array) else {
            continue;
        };
        for ss in scope_spans {
            let Some(spans) = ss.get("spans").and_then(Value::as_array) else {
                continue;
            };
            for raw in spans {
                let Some(name) = raw.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let start = parse_otlp_u64(raw.get("startTimeUnixNano"));
                let end = parse_otlp_u64(raw.get("endTimeUnixNano"));
                let attributes = decode_otlp_attrs(raw.get("attributes"));
                let mut events = Vec::new();
                if let Some(raw_events) = raw.get("events").and_then(Value::as_array) {
                    for re in raw_events {
                        if let Some(ename) = re.get("name").and_then(Value::as_str) {
                            events.push(OtelSpanEvent {
                                name: ename.to_owned(),
                                time_unix_nano: parse_otlp_u64(re.get("timeUnixNano")),
                                attributes: decode_otlp_attrs(re.get("attributes")),
                            });
                        }
                    }
                    events.sort_by_key(|e| e.time_unix_nano);
                }
                out.push(OtelSpan {
                    name: name.to_owned(),
                    start_time_unix_nano: start,
                    end_time_unix_nano: end,
                    attributes,
                    events,
                });
            }
        }
    }
    out
}

fn parse_otlp_u64(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

fn decode_otlp_attrs(v: Option<&Value>) -> Map<String, Value> {
    let mut out = Map::new();
    let Some(arr) = v.and_then(Value::as_array) else {
        return out;
    };
    for item in arr {
        let Some(key) = item.get("key").and_then(Value::as_str) else {
            continue;
        };
        if let Some(val) = item.get("value").and_then(decode_otlp_any_value) {
            out.insert(key.to_owned(), val);
        }
    }
    out
}

fn decode_otlp_any_value(v: &Value) -> Option<Value> {
    let obj = v.as_object()?;
    if let Some(s) = obj.get("stringValue").and_then(Value::as_str) {
        return Some(parse_embedded_json(&Value::String(s.to_owned())));
    }
    if let Some(b) = obj.get("boolValue").and_then(Value::as_bool) {
        return Some(Value::Bool(b));
    }
    if let Some(i) = obj.get("intValue") {
        if let Some(n) = i.as_i64() {
            return Some(Value::Number(n.into()));
        }
        if let Some(s) = i.as_str()
            && let Ok(n) = s.parse::<i64>()
        {
            return Some(Value::Number(n.into()));
        }
    }
    if let Some(d) = obj.get("doubleValue") {
        return Some(d.clone());
    }
    if let Some(arr) = obj.get("arrayValue").and_then(|a| a.get("values")).and_then(Value::as_array)
    {
        let vals: Vec<Value> = arr.iter().filter_map(decode_otlp_any_value).collect();
        return Some(Value::Array(vals));
    }
    if let Some(kvs) =
        obj.get("kvlistValue").and_then(|k| k.get("values")).and_then(Value::as_array)
    {
        return Some(Value::Object(decode_otlp_attrs(Some(&Value::Array(kvs.clone())))));
    }
    None
}

fn parse_embedded_json(v: &Value) -> Value {
    if let Value::String(s) = v {
        let trimmed = s.trim();
        let looks_json = (trimmed.starts_with('[') && trimmed.ends_with(']'))
            || (trimmed.starts_with('{') && trimmed.ends_with('}'));
        if looks_json && let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
            return parsed;
        }
    }
    v.clone()
}
