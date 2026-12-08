//! A trace of a system's run, as the front end reads it, for the engine to check against the
//! model: does some behavior of the spec match it? (RFD0008)

use serde::{Deserialize, Serialize};

use crate::{ActionId, Value};

/// What a trace saw of a value. What it leaves out is unknown: any value matches it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Seen {
    /// Nothing: any value.
    #[default]
    Unknown,
    /// All of it.
    Is(Value),
    /// A struct's fields, the state's too, or a tuple's components, in order: `s.f = v`,
    /// `t.0 = v`.
    Fields(Vec<Seen>),
    /// Some keys of a map, each once: `pc[a] = Done`. A key not listed is unknown, there or
    /// not.
    Keys(Vec<(Value, Seen)>),
    /// Some positions of a sequence, counted from 0, each once: `log[2] = v`. A position not
    /// listed is unknown, and so is the length beyond the largest listed.
    Items(Vec<(u32, Seen)>),
}

impl Seen {
    pub fn unknown() -> Seen {
        Seen::Unknown
    }

    pub fn is_unknown(&self) -> bool {
        matches!(self, Seen::Unknown)
    }
}

/// One state of a trace: what the system saw after one step of its run, or of its start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// The action the trace names, and what it saw of each argument after `self`. None: any
    /// step of `next`, or a stutter; for the first event, any initial state. The first event
    /// names the model's `init` or nothing.
    pub action: Option<(ActionId, Vec<Seen>)>,
    /// What it saw of the state: [`Seen::Fields`] of the state struct, or [`Seen::Unknown`].
    pub state: Seen,
    /// What it saw of the state's derived fields (F0012): a [`Seen`] of the state's observed
    /// type ([`crate::Derived::observed`]), or [`Seen::Unknown`].
    #[serde(default = "Seen::unknown", skip_serializing_if = "Seen::is_unknown")]
    pub derived: Seen,
    /// The 1-based line of the trace the event starts at, for errors.
    pub line: u32,
    /// The line matches only a stutter (`{"stutter": true, ..}`, F0004): the state before
    /// and after is the same. Never with `action`.
    #[serde(default)]
    pub stutter: bool,
}

/// A trace: the first event is the initial state, and each later one a step.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trace {
    pub events: Vec<Event>,
    /// Whether the first event is an initial state no line names: a log in the system's own
    /// terms starts there, as its first line is already a step (RFD0008, slice 2). Its
    /// `line` is 0, which only reports read.
    #[serde(default)]
    pub unnamed_start: bool,
    /// The model's `log` action, when lines of the trace are the system's own
    /// (`{"line": ..}`), each read as a step of it: a match is then of what the mapper makes
    /// of them (RFD0008, slice 2).
    #[serde(default)]
    pub mapped: Option<ActionId>,
}

/// Several logs of one run, each in its own order, with what is known of the order between
/// them (RFD0008, slice 3). A behavior matches them when it matches some interleaving of
/// their events that keeps each log's order and every edge.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Logs {
    pub logs: Vec<Log>,
    /// Orderings between events of different logs, or within one log beyond its own order.
    /// Each log's own order is implied: an event comes after the one before it in its log.
    pub edges: Vec<Edge>,
    /// Refused inputs (`spock trace --strict`, F0004), each after an event that every
    /// event of every other log comes before.
    #[serde(default)]
    pub probes: Vec<LogProbe>,
}

/// One log: a process's, a node's, a service's. Its first event is what it saw of the
/// initial state, as a trace's is; each later one a step it took.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Log {
    /// The name its events' clocks and the report use: a file's, or one given.
    pub name: String,
    pub trace: Trace,
}

/// An event of one of the logs: `logs[log].trace.events[event]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Place {
    pub log: u32,
    pub event: u32,
}

/// `from` happens before `to`, for the reason `why`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edge {
    pub from: Place,
    pub to: Place,
    pub why: Order,
}

/// What an edge between two logs rests on. The engine treats every edge alike; the reason is
/// for the report, which says what a rejection depends on.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Order {
    /// `to`'s vector clock says it saw `from`.
    Clock,
    /// `from` sent the id that `to` received: a message, a delivery, a request.
    Join(String),
    /// Given as is, by whoever wrote the logs.
    Given,
}

/// A refused input in a log (F0004): judged in the states the run could be in after event
/// `after` of `log`, where every other log is done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogProbe {
    pub log: u32,
    pub after: u32,
    pub event: Event,
}
