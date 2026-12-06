//! Typed trace events and the shared telemetry/log record representation used by the
//! `tracing` and `log` collectors.

use std::collections::BTreeMap;
#[cfg(any(feature = "tracing", feature = "log"))]
use std::sync::Arc;

use serde::Serialize;
use serde_json::{Map, Value};

/// A single step or observation to append to a [`crate::Trace`].
#[derive(Debug, Clone, PartialEq)]
pub enum TraceEvent {
    /// Initial state observation (the first line of a trace).
    Init { state: Value },
    /// A named action step, its arguments after `self`, and the observed post-state.
    Step { action: String, args: Vec<Value>, state: Value },
    /// An unnamed step or stutter observation (`saw`).
    Saw { state: Value },
    /// A line of the system's own log, for the model's `log` action to map to steps
    /// (RFD0008 Slice 2), with what the code sees of the state after it, if anything.
    Line { line: Value, state: Value },
    /// A pre-formatted trace JSON object (`{"action": ..., "args": ..., "state": ...}`).
    Raw(Map<String, Value>),
}

impl TraceEvent {
    /// Initial state line (`{"state": ...}`).
    pub fn init(state: impl Serialize) -> Self {
        Self::Init { state: to_json(state) }
    }

    /// Named action step (`{"action": ..., "args": [...], "state": ...}`).
    ///
    /// `args` may be `()` for no arguments, a single value for one argument, or a list/tuple.
    pub fn step(action: impl Into<String>, args: impl Serialize, state: impl Serialize) -> Self {
        let args = match to_json(args) {
            Value::Null => Vec::new(),
            Value::Array(items) => items,
            single => vec![single],
        };
        Self::Step { action: action.into(), args, state: to_json(state) }
    }

    /// Unnamed step or stutter (`{"state": ...}`).
    pub fn saw(state: impl Serialize) -> Self {
        Self::Saw { state: to_json(state) }
    }

    /// A line of the system's own log (`{"line": ...}`): a value of the type of the model's
    /// `log` action's line, as serde writes it.
    pub fn line(line: impl Serialize) -> Self {
        Self::Line { line: to_json(line), state: Value::Null }
    }

    /// Serializes this event to one NDJSON line as `spock trace` reads it.
    pub(crate) fn into_json_line(self) -> String {
        let obj = match self {
            Self::Init { state } | Self::Saw { state } => {
                let mut map = Map::new();
                if !state.is_null() {
                    map.insert("state".to_owned(), state);
                }
                map
            }
            Self::Step { action, args, state } => {
                let mut map = Map::new();
                map.insert("action".to_owned(), Value::String(action));
                map.insert("args".to_owned(), Value::Array(args));
                if !state.is_null() {
                    map.insert("state".to_owned(), state);
                }
                map
            }
            Self::Line { line, state } => {
                let mut map = Map::new();
                map.insert("line".to_owned(), line);
                if !state.is_null() {
                    map.insert("state".to_owned(), state);
                }
                map
            }
            Self::Raw(map) => map,
        };
        Value::Object(obj).to_string()
    }
}

/// Severity level of a captured `tracing` event or `log` record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

/// Fields recorded on an enclosing `tracing` span.
#[derive(Debug, Clone, PartialEq)]
pub struct CapturedSpan {
    pub name: String,
    pub target: String,
    pub fields: BTreeMap<String, Value>,
}

/// A telemetry event or log record captured by a `tracing` or `log` collector.
///
/// Passed to custom mappers (`with_mapper`) or converted via [`CapturedRecord::into_default_event`].
#[derive(Debug, Clone, PartialEq)]
pub struct CapturedRecord {
    pub target: String,
    pub level: Level,
    pub message: Option<String>,
    pub fields: BTreeMap<String, Value>,
    /// Enclosing `tracing` spans from outermost to innermost (empty for `log` records).
    pub spans: Vec<CapturedSpan>,
}

impl CapturedRecord {
    /// Looks up a field recorded on this event.
    pub fn field(&self, name: &str) -> Option<&Value> {
        self.fields.get(name)
    }

    /// Looks up a string field recorded on this event.
    pub fn field_str(&self, name: &str) -> Option<&str> {
        self.fields.get(name).and_then(Value::as_str)
    }

    /// Looks up a signed integer field recorded on this event.
    pub fn field_i64(&self, name: &str) -> Option<i64> {
        self.fields.get(name).and_then(Value::as_i64)
    }

    /// Looks up a boolean field recorded on this event.
    pub fn field_bool(&self, name: &str) -> Option<bool> {
        self.fields.get(name).and_then(Value::as_bool)
    }

    /// Looks up a field on the enclosing `tracing` spans, searching innermost to outermost.
    pub fn span_field(&self, name: &str) -> Option<&Value> {
        self.spans.iter().rev().find_map(|span| span.fields.get(name))
    }

    /// Converts this record into a [`TraceEvent`] using spock's default conventions:
    ///
    /// 1. Raw JSON line: a `spock` field (JSON object or string) or a message that parses as a
    ///    JSON object containing `"state"` or `"action"`.
    /// 2. Structured fields (or `key=value` pairs in `message` when no structured fields were
    ///    recorded):
    ///    - `action`: names the spec action (`Step`). Omit for `init` / `saw`.
    ///    - `args` (JSON array or single value), `arg` (single value), or numbered `arg0`, `arg1`,
    ///      ... for the action's arguments.
    ///    - `state`: JSON object merged with all other fields.
    ///    - Any other field becomes a field in `"state"`.
    pub fn into_default_event(&self) -> Option<TraceEvent> {
        if let Some(raw) = self.extract_raw_json() {
            return Some(TraceEvent::Raw(raw));
        }

        let mut fields = self.fields.clone();
        if fields.is_empty()
            && let Some(msg) = &self.message
        {
            parse_kv_message(msg, &mut fields);
        }

        let is_init = fields.remove("event").and_then(|v| v.as_str().map(str::to_owned)).as_deref()
            == Some("init");
        let action = fields.remove("action").and_then(|v| v.as_str().map(str::to_owned));
        let args = extract_args(&mut fields);

        let mut state = match fields.remove("state") {
            Some(Value::Object(map)) => map,
            Some(Value::String(s)) => match serde_json::from_str::<Value>(&s) {
                Ok(Value::Object(map)) => map,
                _ => Map::new(),
            },
            _ => Map::new(),
        };

        for (k, v) in fields {
            if k == "message" || k == "spock" {
                continue;
            }
            state.insert(k, v);
        }

        if is_init {
            return Some(TraceEvent::Init { state: Value::Object(state) });
        }
        if let Some(action) = action {
            let state_val = if state.is_empty() { Value::Null } else { Value::Object(state) };
            return Some(TraceEvent::Step { action, args, state: state_val });
        }
        if !state.is_empty() {
            return Some(TraceEvent::Saw { state: Value::Object(state) });
        }
        None
    }

    fn extract_raw_json(&self) -> Option<Map<String, Value>> {
        if let Some(val) = self.fields.get("spock") {
            if let Some(obj) = val.as_object() {
                return Some(obj.clone());
            }
            if let Some(s) = val.as_str()
                && let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(s.trim())
            {
                return Some(obj);
            }
        }
        if let Some(msg) = &self.message {
            let trimmed = msg.trim();
            if trimmed.starts_with('{')
                && trimmed.ends_with('}')
                && let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed)
                && (obj.contains_key("state") || obj.contains_key("action"))
            {
                return Some(obj);
            }
        }
        None
    }
}

/// Which `tracing` / `log` targets a collector inspects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetFilter {
    /// Matches `target == prefix` or `target.starts_with("{prefix}::")`.
    /// Default is `"spock"`.
    Prefix(String),
    /// Matches every target (useful with a custom mapper on existing application logs).
    All,
}

impl Default for TargetFilter {
    fn default() -> Self {
        Self::Prefix("spock".to_owned())
    }
}

impl TargetFilter {
    pub fn matches(&self, target: &str) -> bool {
        match self {
            Self::All => true,
            Self::Prefix(prefix) => {
                target == prefix
                    || (target.starts_with(prefix.as_str())
                        && target.as_bytes().get(prefix.len()..prefix.len() + 2) == Some(b"::"))
            }
        }
    }
}

/// Shared mapper closure turning a [`CapturedRecord`] into an optional [`TraceEvent`].
#[cfg(any(feature = "tracing", feature = "log"))]
pub(crate) type Mapper = Arc<dyn Fn(&CapturedRecord) -> Option<TraceEvent> + Send + Sync>;

#[cfg(any(feature = "tracing", feature = "log"))]
pub(crate) fn default_mapper() -> Mapper {
    Arc::new(CapturedRecord::into_default_event)
}

/// Parses a string field value: valid JSON arrays `[...]` and objects `{...}` become structured
/// JSON values, while plain strings (such as atom names `"a"` or `"Done"`) remain strings.
#[cfg(any(feature = "tracing", feature = "log"))]
pub(crate) fn parse_str_field(s: &str) -> Value {
    let trimmed = s.trim();
    if ((trimmed.starts_with('[') && trimmed.ends_with(']'))
        || (trimmed.starts_with('{') && trimmed.ends_with('}')))
        && let Ok(val) = serde_json::from_str::<Value>(trimmed)
    {
        return val;
    }
    Value::String(s.to_owned())
}

/// Parses a `Debug`-formatted field value (`?x` in `tracing`): valid JSON literals (`["a", "b"]`,
/// `{"k": 1}`, `42`, `true`, `null`) become structured JSON values; other values become strings.
#[cfg(feature = "tracing")]
pub(crate) fn parse_debug_field(s: &str) -> Value {
    let trimmed = s.trim();
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        return val;
    }
    Value::String(s.to_owned())
}

fn extract_args(fields: &mut BTreeMap<String, Value>) -> Vec<Value> {
    if let Some(args) = fields.remove("args") {
        return match args {
            Value::Null => Vec::new(),
            Value::Array(items) => items,
            Value::String(s) => match serde_json::from_str::<Value>(s.trim()) {
                Ok(Value::Array(items)) => items,
                Ok(Value::Null) => Vec::new(),
                _ => vec![Value::String(s)],
            },
            single => vec![single],
        };
    }
    if let Some(arg) = fields.remove("arg") {
        return match arg {
            Value::Null => Vec::new(),
            single => vec![single],
        };
    }
    let mut indexed: Vec<(usize, String)> = fields
        .keys()
        .filter_map(|k| {
            k.strip_prefix("arg").and_then(|n| n.parse::<usize>().ok()).map(|i| (i, k.clone()))
        })
        .collect();
    indexed.sort_by_key(|(i, _)| *i);
    let mut out = Vec::with_capacity(indexed.len());
    for (_, key) in indexed {
        if let Some(val) = fields.remove(&key) {
            out.push(val);
        }
    }
    out
}

/// Parses whitespace-separated `key=value` pairs from a plain text log message, keeping quoted
/// strings and bracketed JSON values (`[...]` / `{...}`) intact.
fn parse_kv_message(msg: &str, out: &mut BTreeMap<String, Value>) {
    let bytes = msg.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' || i == key_start {
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            continue;
        }
        let key = &msg[key_start..i];
        i += 1; // skip '='
        let (raw_val, next_i) = scan_kv_value(msg, i);
        i = next_i;
        if !raw_val.is_empty() {
            let val = serde_json::from_str::<Value>(raw_val)
                .unwrap_or_else(|_| Value::String(raw_val.to_owned()));
            out.insert(key.to_owned(), val);
        }
    }
}

fn scan_kv_value(msg: &str, start: usize) -> (&str, usize) {
    let bytes = msg.as_bytes();
    if start >= bytes.len() {
        return ("", start);
    }
    let mut i = start;
    let mut depth = 0usize;
    let mut in_quotes = false;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_quotes {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_quotes = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' => in_quotes = true,
            b'[' | b'{' => depth += 1,
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ if b.is_ascii_whitespace() && depth == 0 => break,
            _ => {}
        }
        i += 1;
    }
    (&msg[start..i], i)
}

pub(crate) fn to_json(value: impl Serialize) -> Value {
    serde_json::to_value(value).expect("a trace's values serialize to JSON")
}
