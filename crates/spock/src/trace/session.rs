//! `spock trace --session`: a run checked a line at a time, in one process, as a driver walks
//! it (RFD0016, F0001). A driver that tries probes on copies of its system asks of each
//! whether the model would take it, without replaying the run so far: the model is loaded and
//! compiled once, and each answer costs one step of the check.
//!
//! It reads one request per line on stdin and writes one answer per line on stdout, in the
//! order asked. A request is a JSON object with one key:
//!
//! - `{"push": LINE}`: the run's next line, as a JSON-lines trace writes it (`action`, `args`,
//!   `state`), its first the initial state. Taken, the answer is `took`; refused, it is the
//!   report `spock trace --json` gives of the run so far and this line, and the session is as
//!   it was before it.
//! - `{"peek": LINE}`: `push`'s answer, after which the session is as it was either way: a
//!   probe the driver tried on a copy of the system and threw away.
//! - `{"enabled": LINE}`: whether the model enables the input LINE names (`action`, `args`)
//!   in the states the run could be in, as `--strict` judges a refused one: `holds` is `all`,
//!   `some` or `none`.
//! - `{"finish": true}`: the run's verdict, the report `spock trace --json` gives of the lines
//!   pushed, with the coverage gates asked for and the properties a trace doesn't decide
//!   (`unchecked`, and `--require-all-properties`). The session goes on.
//! - `{"reset": true}`: forgets the lines pushed, for the next run on the same model.
//! - `{"owes": true}`: what the system owes if it stays put from here (F0010), for a model
//!   with `inputs`: `holds` is `all` when every state the run could be in (closed under
//!   hidden steps) owes a step of the system's, `none` when none does, and `some` otherwise;
//!   `obligations` are the fairnesses an owing state enables, and `owing` and `candidates`
//!   count the states, `undecided` those past the search's budget (which make `holds` `some`).
//!   `{"owes": "idle"}` asks the same of a system the last line, an unnamed one, saw idle: its
//!   states are not closed under the system's hidden steps, as it takes none; after a named
//!   line it is an error.
//! - `{"mark": true}` and `{"rewind": true}`: remember where the run is, and go back to the
//!   last mark not rewound to, forgetting the lines pushed since: a branch of several lines
//!   tried on a copy of the system, as a wait for its own steps.
//! - `{"roles": true}`: each step action's role (F0011), by name, `{"giver": "test" |
//!   "system" | "environment", "seen": "logged" | "hidden"}`: which a driver gives, and which
//!   it waits for.
//!
//! The answers `took`, `enabled`, `owes`, `mark`, `rewind`, `roles` and `reset` are `{"outcome": {"kind": .., ..}}`; the rest
//! are trace reports, whose `outcome.kind` says what they are. A request the session can't
//! read is answered with an `error` and changes nothing. Lines are numbered from 1 by the
//! order pushed, the line a request asks about the next.

use std::{
    io::{BufRead as _, Write as _},
    process::ExitCode,
};

use serde_json::{Value as Json, json};
use spock_engine::trace::{Holds, Last, Mark, Options, Report, Session, Unchecked};
use spock_ir::{Event, Program, Trace};
use spock_report::{json, json::TraceCoverage};

use super::{TraceArgs, gate_errors};
use crate::{SPEC_ERROR, load};

/// What the reports name as the trace's path.
const PATH: &str = "<session>";

pub(super) fn run(args: &TraceArgs) -> ExitCode {
    let (spec, model) = (args.spec.as_str(), args.model.as_deref());
    let (_, program) = match load(spec, model) {
        Ok(loaded) => loaded,
        Err(not) => {
            println!("{}", json::trace_error(spec, model, Some(PATH), false, &not.message, None));
            eprint!("{}", not.text);
            return ExitCode::from(SPEC_ERROR);
        }
    };
    let defaults = Options::default();
    let options =
        Options { max_states: args.max_states.map_or(defaults.max_states, |n| n as usize) };
    let session = match Session::open(&program, &options) {
        Ok(session) => session,
        Err(outcome) => {
            let report = Report {
                matched: 0,
                most: 0,
                generated: 0,
                elapsed: std::time::Duration::ZERO,
                outcome,
            };
            let run = Run {
                args,
                program: &program,
                options: options.clone(),
                session: None,
                opened: 0,
                failed: false,
                events: Vec::new(),
                marks: Vec::new(),
                unchecked: Vec::new(),
            };
            println!("{}", run.report(&report, &[]));
            return ExitCode::from(SPEC_ERROR);
        }
    };
    // What the session's reports list as unchecked, and the gate judges: of the model alone.
    let unchecked = spock_engine::trace::unchecked(&program);
    let opened = session.interned();
    let mut run = Run {
        args,
        program: &program,
        options,
        session: Some(session),
        opened,
        failed: false,
        events: Vec::new(),
        marks: Vec::new(),
        unchecked,
    };
    let (stdin, stdout) = (std::io::stdin(), std::io::stdout());
    let mut out = stdout.lock();
    for request in stdin.lock().lines() {
        let Ok(request) = request else { break };
        if request.trim().is_empty() {
            continue;
        }
        let answer = run.answer(&request);
        if writeln!(out, "{answer}").and_then(|()| out.flush()).is_err() {
            break;
        }
    }
    ExitCode::SUCCESS
}

/// A session and the lines it took.
struct Run<'a> {
    args: &'a TraceArgs,
    program: &'a Program,
    options: Options,
    /// None only when the session couldn't open.
    session: Option<Session>,
    /// How many values the session's store held when it opened.
    opened: usize,
    /// Whether a request ran out of memory since the session opened: its store may be past
    /// growing, so `reset` opens a new one.
    failed: bool,
    events: Vec<Event>,
    /// The marks not yet rewound to, the last on top, with how many events there were.
    marks: Vec<(Mark, usize)>,
    /// The model's properties a trace doesn't decide.
    unchecked: Vec<Unchecked>,
}

/// What a request asks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Push,
    Peek,
    Enabled,
    Finish,
    Reset,
    /// What the system owes, after a line that saw it move or saw it idle.
    Owes(Last),
    Mark,
    Rewind,
    /// Each step action's role (F0011).
    Roles,
}

impl Op {
    const ALL: [(&str, Op); 9] = [
        ("push", Op::Push),
        ("peek", Op::Peek),
        ("enabled", Op::Enabled),
        ("finish", Op::Finish),
        ("reset", Op::Reset),
        ("owes", Op::Owes(Last::Line)),
        ("mark", Op::Mark),
        ("rewind", Op::Rewind),
        ("roles", Op::Roles),
    ];

    /// The requests, for an error that lists them.
    fn names() -> String {
        Op::ALL.map(|(name, _)| name).join(", ")
    }
}

impl Run<'_> {
    /// The answer to one request, a line of JSON.
    fn answer(&mut self, request: &str) -> String {
        match self.read(request) {
            Ok((op, line)) => {
                let asked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.ask(op, line.as_ref())
                }));
                match asked {
                    Ok(answer) => {
                        if answer.contains("out of memory") {
                            self.failed = true;
                        }
                        answer
                    }
                    // A panic, such as no memory for a chunk of the store, leaves the session
                    // unusable: it is dropped and a new one opened, as `reset` would, and the
                    // answer is an error. The process goes on serving requests.
                    Err(panic) => {
                        let why = panic
                            .downcast_ref::<String>()
                            .map(String::as_str)
                            .or_else(|| panic.downcast_ref::<&str>().copied())
                            .unwrap_or("a panic");
                        let message = format!("the session failed ({why}); it starts over");
                        self.reopen();
                        outcome(json!({"kind": "error", "message": message}))
                    }
                }
            }
            Err(message) => outcome(json!({"kind": "error", "message": message})),
        }
    }

    /// Drops the session and opens a new one on the same model, releasing every value the
    /// old one interned. Its events are forgotten, as by `reset`.
    fn reopen(&mut self) {
        self.session = None;
        self.events.clear();
        self.marks.clear();
        self.failed = false;
        if let Ok(session) = Session::open(self.program, &self.options) {
            self.opened = session.interned();
            self.session = Some(session);
        }
    }

    /// The request's op, and its line for those that take one.
    fn read(&self, request: &str) -> Result<(Op, Option<Event>), String> {
        // The line stays text: `trace_line` reads it, so it is parsed once.
        let object: std::collections::BTreeMap<String, Box<serde_json::value::RawValue>> =
            serde_json::from_str(request)
                .map_err(|e| format!("a request is a JSON object: {e}"))?;
        let mut keys = object.iter();
        let (Some((key, value)), None) = (keys.next(), keys.next()) else {
            return Err(format!("a request has one key: {}", Op::names()));
        };
        let Some(&(_, op)) = Op::ALL.iter().find(|(name, _)| name == key) else {
            return Err(format!("no request {key}: {}", Op::names()));
        };
        if op == Op::Owes(Last::Line) {
            return match value.get() {
                "true" => Ok((op, None)),
                "\"idle\"" => Ok((Op::Owes(Last::Idle), None)),
                other => Err(format!("owes is true or \"idle\", not {other}")),
            };
        }
        if matches!(op, Op::Finish | Op::Reset | Op::Mark | Op::Rewind | Op::Roles) {
            return Ok((op, None));
        }
        let first = self.events.is_empty();
        if op == Op::Enabled && first {
            return Err("enabled asks after the initial state: push it first".into());
        }
        let number = self.events.len() as u32 + 1;
        let event = spock_types::trace_line(self.program, value.get(), number, first)
            .map_err(|d| format!("line {number}: {}", d.message))?;
        Ok((op, Some(event)))
    }

    fn ask(&mut self, op: Op, line: Option<&Event>) -> String {
        let Some(session) = self.session.as_mut() else {
            // A session that failed and couldn't open again.
            let message = "the session couldn't open again after it failed";
            return outcome(json!({"kind": "error", "message": message}));
        };
        match (op, line) {
            (Op::Push | Op::Peek, Some(event)) => {
                let answer = if op == Op::Push { session.push(event) } else { session.peek(event) };
                match answer {
                    Ok(states) => {
                        if op == Op::Push {
                            self.events.push(event.clone());
                        }
                        let line = event.line;
                        outcome(json!({"kind": "took", "line": line, "states": states}))
                    }
                    Err(report) => {
                        let mut lines = self.lines();
                        lines.push(event.line);
                        self.report(&report, &lines)
                    }
                }
            }
            (Op::Enabled, Some(event)) => match session.enabled(event) {
                Ok(enabled) => outcome(json!({
                    "kind": "enabled",
                    "line": event.line,
                    "holds": holds(enabled.holds),
                    "enabled": enabled.enabled,
                    "candidates": enabled.candidates,
                })),
                Err(outcome) => {
                    let report = Report {
                        matched: session.matched(),
                        most: 0,
                        generated: 0,
                        elapsed: std::time::Duration::ZERO,
                        outcome,
                    };
                    let mut lines = self.lines();
                    lines.push(event.line);
                    self.report(&report, &lines)
                }
            },
            (Op::Finish, _) => {
                let report = session.finish();
                self.report(&report, &self.lines())
            }
            (Op::Reset, _) => {
                // A store that grew past `--session-values` values, or ran out of memory, is
                // released by a new session; otherwise the compiled model is kept.
                if self.failed || session.interned() > self.opened + self.args.session_values {
                    self.reopen();
                } else {
                    session.reset();
                    self.events.clear();
                    self.marks.clear();
                }
                outcome(json!({"kind": "reset"}))
            }
            (Op::Owes(last), _) => match session.owes(last) {
                Ok(owes) => outcome(json!({
                    "kind": "owes",
                    "holds": holds(owes.holds),
                    "owing": owes.owing,
                    "undecided": owes.undecided,
                    "candidates": owes.candidates,
                    "obligations": owes.obligations,
                })),
                Err(outcome) => {
                    let report = Report {
                        matched: session.matched(),
                        most: 0,
                        generated: 0,
                        elapsed: std::time::Duration::ZERO,
                        outcome,
                    };
                    self.report(&report, &self.lines())
                }
            },
            (Op::Mark, _) => {
                self.marks.push((session.mark(), self.events.len()));
                outcome(json!({"kind": "mark", "line": self.events.len()}))
            }
            (Op::Rewind, _) => match self.marks.pop() {
                Some((mark, events)) => {
                    session.rewind(mark);
                    self.events.truncate(events);
                    outcome(json!({"kind": "rewind", "line": events}))
                }
                None => outcome(json!({"kind": "error", "message": "rewind needs a mark"})),
            },
            (Op::Roles, _) => {
                outcome(json!({"kind": "roles", "roles": json::roles_json(self.program)}))
            }
            (Op::Push | Op::Peek | Op::Enabled, None) => unreachable!("read gives it a line"),
        }
    }

    /// The line of each event pushed.
    fn lines(&self) -> Vec<u32> {
        self.events.iter().map(|e| e.line).collect()
    }

    /// `report` as `spock trace --json` writes it, its events on `lines`: with what its
    /// behavior covers, and the coverage gates asked for when it is a match.
    fn report(&self, report: &Report, lines: &[u32]) -> String {
        let trace = Trace { events: self.events.clone(), ..Default::default() };
        let coverage = TraceCoverage::of(self.program, &trace, report.outcome.behavior());
        let errors =
            gate_errors(&report.outcome, None, &self.unchecked, Some(&coverage), self.args);
        json::trace_report(
            &self.args.spec,
            &json::Checked::Trace { path: PATH },
            false,
            self.program,
            lines,
            None,
            report,
            None,
            Some(&coverage),
            &errors,
            None,
            &self.unchecked,
        )
    }
}

/// How a `holds` reads in an answer.
fn holds(holds: Holds) -> &'static str {
    match holds {
        Holds::All => "all",
        Holds::Some => "some",
        Holds::None => "none",
    }
}

/// An answer that is only an outcome.
fn outcome(outcome: Json) -> String {
    json!({"outcome": outcome}).to_string()
}
