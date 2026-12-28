//! The report of a trace's check (RFD0008), as `spock trace` prints it.

use spock_engine::{
    State, Value,
    trace::{Cut, Difference, LogsReport, Matched, Miss, Outcome, Part, Report, Unchecked, Why},
};
use spock_ir::{Place, Program, Seen, Trace};
use spock_syntax::{Diagnostic, Span};

use crate::{Sources, bounds::Bounds, quote, render, show};

/// What follows a trace check's summary: what a violation means for the model's bounds, and
/// the properties the check didn't decide. `line` says where an event is in the trace.
fn after_summary(
    sources: &Sources,
    outcome: &Outcome,
    unchecked: &[Unchecked],
    line: impl Fn(usize) -> String,
) -> String {
    let palette = crate::style::Palette(sources.color);
    let mut out = String::new();
    if let Some(bounds) = Bounds::of(sources.program, outcome) {
        let behavior = match outcome {
            Outcome::InvariantViolated { behavior, .. }
            | Outcome::PropertyViolated { behavior, .. } => behavior.as_slice(),
            _ => &[],
        };
        out += &palette.paint(crate::style::MUTED, bounds_note(&bounds, behavior, line));
    }
    if !unchecked.is_empty() {
        out += &palette.paint(crate::style::WARNING, unchecked_note(unchecked));
    }
    out
}

/// What a violation on a run that matches means: where `spock check` passes, the run left
/// the bounds it explored, which `bounds` says where it can (RFD0008, what a trace checks).
fn bounds_note(bounds: &Bounds, behavior: &[Matched], line: impl Fn(usize) -> String) -> String {
    let first = "note: where `spock check` passes on this model,";
    let finding = "That is a finding about the model first: widen the bound, or fix the \
                   property outside it";
    match (&bounds.constraint, bounds.state) {
        (Some(name), Some(state)) => {
            let at = match behavior.get(state).and_then(|m| m.event) {
                Some(event) => format!("state {} of the behavior ({})", state + 1, line(event)),
                None => format!("state {} of the behavior (a hidden step)", state + 1),
            };
            format!(
                "{first} it never explored this run: {at} breaks the constraint {name}. \
                 {finding}\n"
            )
        }
        _ => format!(
            "note: if `spock check` fails on this model too, this is the same finding. If it \
             passes, the run left the bounds it explored: constants smaller than this run's, \
             symmetry over atoms the spec doesn't treat alike, or a search that stopped early. \
             {finding}\n"
        ),
    }
}

/// The warning that lists the properties a trace doesn't decide, and whether `spock check`
/// does on this model: it refuses the whole model for one property it can't check there.
fn unchecked_note(unchecked: &[Unchecked]) -> String {
    let names = unchecked_names(unchecked);
    match unchecked.first().and_then(|u| u.check_refuses.as_ref()) {
        None => format!(
            "warning: a trace doesn't decide {names}; `spock check` does, on the whole \
             reachable graph\n"
        ),
        Some(refuses) => format!(
            "warning: nothing decides {names} on this model: a trace doesn't, and `spock \
             check` refuses the model, for {} with {}\n",
            refuses.property,
            refuses.setting.code()
        ),
    }
}

/// `p (liveness), q (past)`: `unchecked` for a gate's error.
pub fn unchecked_names(unchecked: &[Unchecked]) -> String {
    let names: Vec<String> =
        unchecked.iter().map(|u| format!("{} ({})", u.name, u.needs.name())).collect();
    names.join(", ")
}

/// A trace, and the file it was read from: its path, as the report names it, and its text.
pub struct TraceFile<'a> {
    pub path: &'a str,
    pub text: &'a str,
    pub trace: &'a Trace,
}

impl TraceFile<'_> {
    /// The line of the trace where its state `event` starts.
    pub fn line(&self, event: usize) -> u32 {
        self.trace.events[event].line
    }

    /// The text of that line, without its indentation.
    pub fn line_span(&self, event: usize) -> Span {
        let n = self.line(event) as usize;
        let mut at = 0;
        for (i, line) in self.text.split_inclusive('\n').enumerate() {
            if i + 1 == n {
                let body = line.trim_end();
                let indent = body.len() - body.trim_start().len();
                return Span::new(at + indent, at + body.len());
            }
            at += line.len();
        }
        Span::new(at, at)
    }
}

/// The report of checking `file`'s trace against `sources`' model, for people: nothing but
/// a summary when a behavior matches it, and otherwise where and why none does, with a
/// behavior that matches the trace up to there.
pub fn trace(
    sources: &Sources,
    file: &TraceFile,
    report: &Report,
    unchecked: &[Unchecked],
) -> String {
    Run { sources, file }.report(report, unchecked)
}

/// A trace being checked, and the spec it is checked against.
struct Run<'a> {
    sources: &'a Sources<'a>,
    file: &'a TraceFile<'a>,
}

impl Run<'_> {
    fn program(&self) -> &Program {
        self.sources.program
    }

    fn line(&self, event: usize) -> u32 {
        self.file.line(event)
    }

    /// `error: {message}`, at the trace's state `event`.
    fn error_at(&self, event: usize, message: String) -> String {
        let diagnostic = Diagnostic::new(self.file.line_span(event), message);
        render(&diagnostic, self.file.path, self.file.text, self.sources.color)
    }

    fn report(&self, report: &Report, unchecked: &[Unchecked]) -> String {
        let program = self.program();
        let model = &program.model.name;
        let mut out = match &report.outcome {
            Outcome::Matches { .. } => String::new(),
            Outcome::InvariantViolated { name, at, behavior } => {
                let line = self.line(*at);
                let where_ =
                    if behavior.last().is_some_and(|m| m.event.is_none() && m.part.is_none()) {
                        "before"
                    } else {
                        "at"
                    };
                let message = format!(
                    "invariant {name} is violated {where_} line {line} of {}",
                    self.file.path
                );
                self.error_at(*at, message) + &self.violating_behavior(behavior)
            }
            Outcome::PropertyViolated { name, at, behavior } => {
                let line = self.line(*at);
                let where_ =
                    if behavior.last().is_some_and(|m| m.event.is_none() && m.part.is_none()) {
                        "before"
                    } else {
                        "at"
                    };
                let message = format!(
                    "step property {name} is violated {where_} line {line} of {}",
                    self.file.path
                );
                self.error_at(*at, message) + &self.violating_behavior(behavior)
            }
            Outcome::Diverges { at, behavior, misses, states } => {
                let line = self.line(*at);
                let message =
                    format!("no behavior of {model} matches line {line} of {}", self.file.path);
                self.error_at(*at, message)
                    + &self.misses(*at, behavior, misses, *states)
                    + &self.behavior(behavior)
            }
            Outcome::Error { message, span, at, behavior, .. } => {
                let error = match (span, at) {
                    (Some(_), Some(at)) => {
                        let line = self.line(*at);
                        self.sources.error(message.clone(), *span)
                            + &format!("while matching line {line} of {}\n", self.file.path)
                    }
                    (None, Some(at)) => self.error_at(*at, message.clone()),
                    (_, None) => self.sources.error(message.clone(), *span),
                };
                error + &self.behavior(behavior)
            }
        };
        out += &self.summary(report);
        let line = |event: usize| format!("line {}", self.line(event));
        out += &after_summary(self.sources, &report.outcome, unchecked, line);
        if let Some(q) = quote::for_trace(model, &report.outcome) {
            out += &q;
        }
        out
    }

    /// `two: ok, a behavior matches all 3 states of run.jsonl (..) 🖖`.
    fn summary(&self, report: &Report) -> String {
        let palette = crate::style::Palette(self.sources.color);
        let model = palette.paint(crate::style::HEADING, &self.program().model.name);
        let path = self.file.path;
        let total = self.file.trace.events.len();
        // A mapped log counts its lines, and names its mapper: the state before its first
        // line is the start the log is read from, not one of its lines.
        let mapper = self.file.trace.mapped;
        let (noun, skip) = if mapper.is_some() { ("line", 1) } else { ("state", 0) };
        let total = total - skip;
        let states = |n: usize| if n == 1 { format!("1 {noun}") } else { format!("{n} {noun}s") };
        let path = match mapper {
            Some(id) => format!("{path} through {}", self.program().actions[id.index()].name),
            None => path.to_owned(),
        };
        let where_ = |behavior: &[Matched]| {
            if behavior.last().is_some_and(|m| m.event.is_none() && m.part.is_none()) {
                "before"
            } else {
                "at"
            }
        };
        let (headline, salute) = match (&report.outcome, report.matched) {
            (Outcome::Matches { .. }, _) => {
                (format!("ok, a behavior matches all {} of {path}", states(total)), " 🖖")
            }
            (Outcome::InvariantViolated { name, at, behavior }, _) => (
                format!(
                    "invariant {name} is violated {} line {} of {path}",
                    where_(behavior),
                    self.line(*at)
                ),
                "",
            ),
            (Outcome::PropertyViolated { name, at, behavior }, _) => (
                format!(
                    "step property {name} is violated {} line {} of {path}",
                    where_(behavior),
                    self.line(*at)
                ),
                "",
            ),
            (Outcome::Error { at: Some(at), .. }, _) => {
                (format!("error at line {} of {path}", self.line(*at)), "")
            }
            (Outcome::Error { at: None, .. }, _) => (format!("error checking {path}"), ""),
            (_, n) if n <= skip => {
                (format!("no behavior matches the first of {} of {path}", states(total)), "")
            }
            (_, n) => {
                (format!("a behavior matches {} of {} of {path}", n - skip, states(total)), "")
            }
        };
        let most = match report.most {
            1 => "1 candidate state".to_owned(),
            n => format!("{} candidate states", show::count(n as u64)),
        };
        let statistics = palette.paint(
            crate::style::MUTED,
            format!(
                "(at most {most}, {} generated in {})",
                show::count(report.generated),
                show::seconds(report.elapsed)
            ),
        );
        format!("{model}: {headline} {statistics}{salute}\n")
    }

    /// The behavior ending in a state or step that violated an invariant or step property.
    fn violating_behavior(&self, behavior: &[Matched]) -> String {
        if behavior.is_empty() {
            return String::new();
        }
        let states = if behavior.len() == 1 {
            "1 state".to_owned()
        } else {
            format!("{} states", behavior.len())
        };
        let trace: Vec<State> = behavior.iter().map(|m| m.state.clone()).collect();
        let note = |i: usize| match (behavior[i].event, behavior[i].part) {
            // A step of a line mapped to several: `line 4.2`, the second of line 4's.
            (_, Some(Part { event, k, .. })) => Some(format!("line {}.{k}", self.line(event))),
            // A log in the system's own terms starts at an initial state no line names.
            (Some(event), None) if self.line(event) == 0 => Some("start".to_owned()),
            (Some(event), None) => Some(format!("line {}", self.line(event))),
            (None, None) => Some("hidden".to_owned()),
        };
        format!(
            "a behavior to the violating state, {states}:\n{}",
            show::noted_in_color(self.program(), &trace, note, self.sources.color)
        )
    }

    /// The behavior that matches the trace up to where it stopped, each state noted with the
    /// line it matches, or as hidden.
    fn behavior(&self, behavior: &[Matched]) -> String {
        let lines: Vec<u32> = behavior
            .iter()
            .filter_map(|m| m.event)
            .map(|e| self.line(e))
            .filter(|&l| l > 0)
            .collect();
        let (Some(first), Some(last)) = (lines.first(), lines.last()) else {
            return String::new();
        };
        let lines = if first == last {
            format!("line {first}")
        } else {
            format!("lines {first} to {last}")
        };
        let states = if behavior.len() == 1 {
            "1 state".to_owned()
        } else {
            format!("{} states", behavior.len())
        };
        let trace: Vec<State> = behavior.iter().map(|m| m.state.clone()).collect();
        let note = |i: usize| match (behavior[i].event, behavior[i].part) {
            // A step of a line mapped to several: `line 4.2`, the second of line 4's.
            (_, Some(Part { event, k, .. })) => Some(format!("line {}.{k}", self.line(event))),
            // A log in the system's own terms starts at an initial state no line names.
            (Some(event), None) if self.line(event) == 0 => Some("start".to_owned()),
            (Some(event), None) => Some(format!("line {}", self.line(event))),
            (None, None) => Some("hidden".to_owned()),
        };
        format!(
            "a behavior that matches {lines}, {states}:\n{}",
            show::noted_in_color(self.program(), &trace, note, self.sources.color)
        )
    }

    /// Why the state `at` of the trace fails from the states the run could be in before it.
    fn misses(&self, at: usize, behavior: &[Matched], misses: &[Miss], states: usize) -> String {
        let mut out = String::new();
        if let ([miss], 1) = (misses, states) {
            for line in self.why(at, miss) {
                out += &format!("{line}\n");
            }
            return out;
        }
        out += &match states == misses.len() {
            true => {
                format!(
                    "why, from each of the {states} states the run could be in before it:
"
                )
            }
            false => format!(
                "why, from {} of the {states} states the run could be in before it (a sample):
",
                misses.len()
            ),
        };
        let last = behavior.last().map(|m| &m.state.fields);
        for miss in misses {
            let from = match &miss.from {
                Some(from) if Some(&from.fields) == last => {
                    "the last state of the behavior below".to_owned()
                }
                Some(from) => show::value(
                    self.program(),
                    &Value::Struct(self.program().state, from.fields.clone()),
                ),
                None => "the start".to_owned(),
            };
            let mut lines = self.why(at, miss).into_iter();
            out += &format!("- from {from}: {}\n", lines.next().unwrap_or_default());
            for line in lines {
                out += &format!("  {line}\n");
            }
        }
        out
    }

    /// Why the trace's state `at` fails after `miss.from`, in lines.
    fn why(&self, at: usize, miss: &Miss) -> Vec<String> {
        let program = self.program();
        let event = &self.file.trace.events[at];
        let name = |id: spock_ir::ActionId| program.actions[id.index()].name.clone();
        match &miss.why {
            Why::NotEnabled => match (&miss.from, &event.action) {
                (None, _) => vec!["the model has no initial state".to_owned()],
                (Some(_), Some((id, _))) if Some(*id) == program.model.log => {
                    vec![format!("{} maps the line to no step here", name(*id))]
                }
                (Some(_), Some((id, args))) => {
                    let args: Vec<String> = args.iter().map(|a| seen(program, a)).collect();
                    let call = if args.is_empty() {
                        name(*id)
                    } else {
                        format!("{}({})", name(*id), args.join(", "))
                    };
                    vec![format!("the spec's {call} isn't enabled")]
                }
                (Some(_), None) => vec!["no step of next is enabled".to_owned()],
            },
            Why::Arguments(lists) => {
                let action = event.action.as_ref().map_or_else(String::new, |(id, _)| name(*id));
                let calls: Vec<String> =
                    lists.iter().map(|args| show::call(program, &action, args)).collect();
                vec![format!("the spec takes {action} here only as {}", or_list(&calls))]
            }
            Why::NotNext { .. } => {
                let log = event.action.as_ref().map_or_else(String::new, |(id, _)| name(*id));
                vec![format!(
                    "{log} maps the line only to states that no step of {} reaches",
                    name(program.model.next)
                )]
            }
            Why::StepNotNext { k, of, step } => {
                let log = event.action.as_ref().map_or_else(String::new, |(id, _)| name(*id));
                let call = match &step.action {
                    Some(id) => show::call(program, &name(*id), &step.args),
                    None => "a stutter".to_owned(),
                };
                vec![format!(
                    "{log} maps the line to {of} steps, and step {k}, {call}, is no step of {} \
                     from the one before",
                    name(program.model.next)
                )]
            }
            Why::Differs { step, differences, candidates, allowed } => {
                let multiple = *candidates > 1;
                let has_explicit_subject = matches!(
                    (step, &event.action),
                    (Some(State { action: None, .. }), _)
                        | (Some(State { action: Some(_), .. }), Some(_))
                );
                let subject = match (step, &event.action) {
                    (None, _) => "the closest step is a stutter, which".to_owned(),
                    (Some(State { action: None, .. }), _) => {
                        format!("the spec's {}", name(program.model.init))
                    }
                    (Some(State { action: Some(id), args, .. }), Some(_)) => {
                        format!("the spec's {}", show::call(program, &name(*id), args))
                    }
                    (Some(State { action: Some(id), args, .. }), None) => {
                        format!("the closest step, {},", show::call(program, &name(*id), args))
                    }
                };
                let verb = if step.is_none() { "keeps" } else { "gives" };
                match differences.as_slice() {
                    [Difference { path, seen: Some(seen), spec: Some(spec) }] => {
                        let path = show::path(program, path);
                        if !allowed.is_empty() {
                            let options: Vec<String> =
                                allowed.iter().map(|v| show::value(program, v)).collect();
                            vec![format!(
                                "{subject} {verb} {path} = {}, and the line says {path} = {}",
                                or_list(&options),
                                show::value(program, seen)
                            )]
                        } else if multiple && has_explicit_subject {
                            vec![format!(
                                "one candidate of {subject} {verb} {path} = {}, and the line says \
                                 {path} = {} (none of {candidates} candidates matched)",
                                show::value(program, spec),
                                show::value(program, seen)
                            )]
                        } else {
                            vec![format!(
                                "{subject} {verb} {path} = {}, and the line says {path} = {}",
                                show::value(program, spec),
                                show::value(program, seen)
                            )]
                        }
                    }
                    _ => {
                        let header = if multiple && has_explicit_subject {
                            format!(
                                "one candidate of {subject} differs from the line \
                                 (none of {candidates} candidates matched):"
                            )
                        } else {
                            format!("{subject} differs from the line:")
                        };
                        let mut lines = vec![header];
                        lines.extend(
                            differences.iter().map(|d| format!("  {}", self.difference(d))),
                        );
                        lines
                    }
                }
            }
        }
    }

    /// `pc[a]: the line says Done, the spec gives Write`.
    fn difference(&self, d: &Difference) -> String {
        let program = self.program();
        let path = show::path(program, &d.path);
        match (&d.seen, &d.spec) {
            (Some(seen), Some(spec)) => format!(
                "{path}: the line says {}, the spec gives {}",
                show::value(program, seen),
                show::value(program, spec)
            ),
            (Some(seen), None) => format!(
                "{path}: the line says {}, and the spec has nothing there",
                show::value(program, seen)
            ),
            (None, Some(spec)) => {
                format!("{path}: the spec gives {}", show::value(program, spec))
            }
            (None, None) => {
                format!("{path}: the line sees parts of it, and the spec has nothing there")
            }
        }
    }
}

/// What a trace saw of an argument, as it would write it: `_` for what it doesn't know.
fn seen(program: &Program, seen: &Seen) -> String {
    match seen {
        Seen::Unknown => "_".to_owned(),
        Seen::Is(value) => show::value(program, value),
        Seen::Fields(parts) => {
            let parts: Vec<String> = parts.iter().map(|p| self::seen(program, p)).collect();
            format!("({})", parts.join(", "))
        }
        Seen::Keys(_) => "{..}".to_owned(),
        Seen::Items(_) => "[..]".to_owned(),
    }
}

/// `a`, `a or b`, `a, b or c`.
fn or_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} or {last}", init.join(", ")),
    }
}

/// A log read with others (RFD0008, slice 3): its name, and its file.
pub struct LogFile<'a> {
    pub name: &'a str,
    pub file: TraceFile<'a>,
}

/// The report of checking several logs of one run against `sources`' model, for people: the
/// order a matching behavior takes them in, or where every order stops and why.
pub fn logs(
    sources: &Sources,
    logs: &[LogFile],
    report: &LogsReport,
    unchecked: &[Unchecked],
) -> String {
    Logs { sources, logs, places: &report.places }.report(report, unchecked)
}

struct Logs<'a> {
    sources: &'a Sources<'a>,
    logs: &'a [LogFile<'a>],
    places: &'a [Place],
}

impl Logs<'_> {
    fn program(&self) -> &Program {
        self.sources.program
    }

    /// The log of the event `at`, and its index there.
    fn run(&self, at: usize) -> (Run<'_>, usize, &LogFile<'_>) {
        let place = self.places[at];
        let log = &self.logs[place.log as usize];
        (Run { sources: self.sources, file: &log.file }, place.event as usize, log)
    }

    /// `a line 3`: where the event `at` is.
    fn place(&self, at: usize) -> String {
        let (run, event, log) = self.run(at);
        format!("{} line {}", log.name, run.line(event))
    }

    fn report(&self, report: &LogsReport, unchecked: &[Unchecked]) -> String {
        let model = &self.program().model.name;
        let r = &report.report;
        let mut out = match &r.outcome {
            Outcome::Matches { behavior } => {
                let order: Vec<String> = behavior[1..]
                    .iter()
                    .filter_map(|m| m.event)
                    .map(|e| {
                        let (run, event, log) = self.run(e);
                        format!("{}:{}", log.name, run.line(event))
                    })
                    .collect();
                format!("in the order {}\n", order.join(" "))
            }
            Outcome::InvariantViolated { name, at, behavior }
            | Outcome::PropertyViolated { name, at, behavior } => {
                let kind = if matches!(r.outcome, Outcome::InvariantViolated { .. }) {
                    "invariant"
                } else {
                    "step property"
                };
                let (run, event, log) = self.run(*at);
                let message = format!(
                    "{kind} {name} is violated by a behavior that matches the logs up to {} line {}",
                    log.name,
                    run.line(event)
                );
                run.error_at(event, message) + &self.behavior(behavior)
            }
            Outcome::Diverges { at, behavior, states, misses } => {
                let (run, event, log) = self.run(*at);
                let message = format!(
                    "no order of the logs has a behavior of {model} that matches {} line {}",
                    log.name,
                    run.line(event)
                );
                let mut out = run.error_at(event, message);
                if !misses.is_empty() {
                    out += &run.misses(event, behavior, misses, *states);
                }
                out + &self.frontier(&report.frontier) + &self.behavior(behavior)
            }
            Outcome::Error { message, span, at, behavior, .. } => {
                let error = match at {
                    Some(at) if span.is_none() => {
                        let (run, event, _) = self.run(*at);
                        run.error_at(event, message.clone())
                    }
                    Some(at) => {
                        self.sources.error(message.clone(), *span)
                            + &format!("while matching {}\n", self.place(*at))
                    }
                    None => self.sources.error(message.clone(), *span),
                };
                error + &self.behavior(behavior)
            }
        };
        let total = self.places.len();
        let n = self.logs.len();
        let program = self.program();
        let through =
            self.logs.iter().find_map(|log| log.file.trace.mapped).map_or_else(String::new, |id| {
                format!(" through {}", program.actions[id.index()].name)
            });
        let headline = match &r.outcome {
            Outcome::Matches { .. } => {
                format!("ok, a behavior matches all {total} states of {n} logs{through}")
            }
            Outcome::Diverges { .. } => {
                format!(
                    "no order of {n} logs matches{through}: the furthest matches {} of {total} states",
                    r.matched
                )
            }
            Outcome::InvariantViolated { name, .. } => format!("invariant {name} is violated"),
            Outcome::PropertyViolated { name, .. } => format!("step property {name} is violated"),
            Outcome::Error { .. } => format!("error checking {n} logs"),
        };
        let most = match r.most {
            1 => "1 candidate".to_owned(),
            k => format!("{} candidates", show::count(k as u64)),
        };
        out += &format!(
            "{model}: {headline} (at most {most}, {} generated in {})\n",
            show::count(r.generated),
            show::seconds(r.elapsed)
        );
        out + &after_summary(self.sources, &r.outcome, unchecked, |event| self.place(event))
    }

    /// Where every order stops: each cut, with what each log has left.
    fn frontier(&self, cuts: &[Cut]) -> String {
        if cuts.is_empty() {
            return String::new();
        }
        let mut out = format!(
            "where every order stops, {}:\n",
            if cuts.len() == 1 { "1 cut".to_owned() } else { format!("{} cuts", cuts.len()) }
        );
        for cut in cuts {
            let states = if cut.states == 1 {
                "1 state".to_owned()
            } else {
                format!("{} states", cut.states)
            };
            out += &format!("- {states}:\n");
            for (log, &matched) in cut.matched.iter().enumerate() {
                let l = &self.logs[log];
                let len = l.file.trace.events.len() as u32;
                let next = if matched == len {
                    "all matched".to_owned()
                } else {
                    let line = l.file.line(matched as usize);
                    if cut.blocked.contains(&(log as u32)) {
                        format!("line {line} next, which no state takes")
                    } else if cut.waiting.contains(&(log as u32)) {
                        format!("line {line} next, after another log's events")
                    } else {
                        format!("line {line} next")
                    }
                };
                out += &format!("    {}: {matched} of {len} matched, {next}\n", l.name);
            }
        }
        out
    }

    fn behavior(&self, behavior: &[Matched]) -> String {
        if behavior.is_empty() {
            return String::new();
        }
        let states = if behavior.len() == 1 {
            "1 state".to_owned()
        } else {
            format!("{} states", behavior.len())
        };
        let trace: Vec<State> = behavior.iter().map(|m| m.state.clone()).collect();
        let note = |i: usize| match (behavior[i].event, behavior[i].part) {
            (Some(_), _) if i == 0 => Some("every log's first line".to_owned()),
            (_, Some(Part { event, k, .. })) => Some(format!("{}.{k}", self.place(event))),
            (Some(event), None) => Some(self.place(event)),
            (None, None) => Some("hidden".to_owned()),
        };
        format!(
            "a behavior that matches the logs to there, {states}:\n{}",
            show::noted(self.program(), &trace, note)
        )
    }
}
