//! Reading several logs of one run into [`Logs`] (RFD0008, slice 3): each log as a trace is
//! read, and the order between them from what their lines say of it. The engine never reads
//! a time: only the edges this makes.
//!
//! A JSON line of a log may say, besides its event:
//!
//! - **`"clock": {"a": 3, "b": 1}`**, a vector clock: the line comes after every line of `b`
//!   whose own clock entry is at most 1, and so on for each log named. A log's lines that carry
//!   no entry of their own count their steps, from 1. The line's own entry is its own count.
//!   A clock that counts events a log doesn't write down still works: a line follows the
//!   last line of the other log that its entry covers.
//! - **`"sends": ["d-17"]`** and **`"receives": ["d-17"]`**, ids that join a line that sent a
//!   message, a delivery, a request, to the lines that received it: each receive comes after
//!   the send. An id is sent once. A line logs a send before the id leaves its process, and a
//!   receive after the id arrives, or the edge says something the run didn't do.
//!
//! Nothing else orders the logs. A timestamp doesn't: clocks of different machines disagree,
//! and a sort by them picks one order where the run may have taken another (RFD0014).

use std::collections::BTreeMap;

use spock_ir::{Edge, Logs, Order, Place, Program};
use spock_syntax::{Diagnostic, Span};

use crate::trace::{ORDER_KEYS, lines, read_trace};

/// A log to read: its name, which clocks and the report use, the path of its file, and its
/// text.
pub struct LogFile<'a> {
    pub name: &'a str,
    pub path: &'a str,
    pub text: &'a str,
}

/// What a line of a log says of its order.
#[derive(Default)]
struct Said {
    clock: Vec<(String, u64, Span)>,
    sends: Vec<(String, Span)>,
    receives: Vec<(String, Span)>,
}

/// The logs `files`, read against `program`'s model, with the edges their clocks and ids give,
/// and warnings: ids received that no log sent.
pub fn logs(
    program: &Program,
    files: &[LogFile],
) -> Result<(Logs, Vec<Diagnostic>), Vec<Diagnostic>> {
    let mut errors = Vec::new();
    let mut out = Logs::default();
    let mut said: Vec<Vec<Said>> = Vec::new();
    for (i, file) in files.iter().enumerate() {
        if files[..i].iter().any(|f| f.name == file.name) {
            let message = format!("two logs are named {}: name them apart", file.name);
            errors.push(Diagnostic::new(Span::new(0, 0), message).in_file(file.path));
            continue;
        }
        match read_trace(program, file.path, file.text, true) {
            Ok(trace) => {
                match order_of(file) {
                    // A log in the system's own terms starts at an initial state no line
                    // names (line 0): its lines are its events from the second on.
                    Ok(mut these) if trace.events.first().is_some_and(|e| e.line == 0) => {
                        if !these.is_empty() {
                            these.insert(0, Said::default());
                        }
                        said.push(these);
                    }
                    Ok(these) => said.push(these),
                    Err(mut e) => {
                        errors.append(&mut e);
                        said.push(Vec::new());
                    }
                }
                out.logs.push(spock_ir::Log { name: file.name.to_owned(), trace });
            }
            Err(mut e) => errors.append(&mut e),
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let mut warnings = Vec::new();
    let index: BTreeMap<&str, usize> = files.iter().enumerate().map(|(i, f)| (f.name, i)).collect();
    // Each log's own clock at each event: its entry, or its count of steps.
    let own: Vec<Vec<u64>> = said
        .iter()
        .enumerate()
        .map(|(log, lines)| {
            let name = files[log].name;
            let n = out.logs[log].trace.events.len();
            (0..n)
                .map(|e| {
                    let entry = lines.get(e).and_then(|s| s.clock.iter().find(|(k, ..)| k == name));
                    entry.map_or(e as u64, |(_, v, _)| *v)
                })
                .collect()
        })
        .collect();
    for (log, lines) in said.iter().enumerate() {
        let file = &files[log];
        let mut last = 0;
        for (e, s) in lines.iter().enumerate() {
            if own[log][e] < last {
                let span = s.clock.first().map_or(Span::new(0, 0), |c| c.2);
                let message = format!("{}'s own clock goes back, from {last}", file.name);
                errors.push(Diagnostic::new(span, message).in_file(file.path));
            }
            last = own[log][e];
            for (name, v, span) in &s.clock {
                let Some(&other) = index.get(name.as_str()) else {
                    let message = format!("the clock names {name}, which is no log's name");
                    errors.push(Diagnostic::new(*span, message).in_file(file.path));
                    continue;
                };
                if other == log || *v == 0 {
                    continue;
                }
                // The last step of the other log whose own clock the entry covers.
                let covered = own[other].iter().skip(1).take_while(|c| *c <= v).count();
                if covered == 0 {
                    continue;
                }
                if e == 0 {
                    let message = format!(
                        "the first line of {} is the initial state, which comes before every \
                         step, and its clock says it follows {name}'s",
                        file.name
                    );
                    errors.push(Diagnostic::new(*span, message).in_file(file.path));
                    continue;
                }
                out.edges.push(Edge {
                    from: Place { log: other as u32, event: covered as u32 },
                    to: Place { log: log as u32, event: e as u32 },
                    why: Order::Clock,
                });
            }
        }
    }
    // The joins: each id's send, then its receives.
    let mut sent: BTreeMap<&str, (Place, Span, usize)> = BTreeMap::new();
    for (log, lines) in said.iter().enumerate() {
        for (e, s) in lines.iter().enumerate() {
            for (id, span) in &s.sends {
                let place = Place { log: log as u32, event: e as u32 };
                if let Some((before, ..)) = sent.insert(id, (place, *span, log)) {
                    let message = format!(
                        "{id} is sent twice, here and at event {} of {}: a receive can't tell \
                         which send it follows",
                        before.event, files[before.log as usize].name
                    );
                    errors.push(Diagnostic::new(*span, message).in_file(files[log].path));
                }
            }
        }
    }
    for (log, lines) in said.iter().enumerate() {
        for (e, s) in lines.iter().enumerate() {
            for (id, span) in &s.receives {
                let to = Place { log: log as u32, event: e as u32 };
                match sent.get(id.as_str()) {
                    Some(_) if e == 0 => {
                        let message = format!(
                            "the first line of {} is the initial state, which comes before \
                             every step, and it receives {id}",
                            files[log].name
                        );
                        errors.push(Diagnostic::new(*span, message).in_file(files[log].path));
                    }
                    Some(&(from, ..)) => {
                        out.edges.push(Edge { from, to, why: Order::Join(id.clone()) })
                    }
                    None => {
                        let message = format!(
                            "no log sends {id}: this receive is ordered by its own log alone"
                        );
                        warnings.push(Diagnostic::new(*span, message).in_file(files[log].path));
                    }
                }
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok((out, warnings))
}

/// What each line of a log's file that is an event says of its order: nothing, in a log as
/// spock writes one.
fn order_of(file: &LogFile) -> Result<Vec<Said>, Vec<Diagnostic>> {
    let lines = lines(file.text);
    let events: Vec<_> = lines.iter().filter(|l| !l.ignored()).collect();
    if !events.first().is_some_and(|l| l.text.starts_with('{')) {
        return Ok(Vec::new());
    }
    let mut errors = Vec::new();
    let mut out = Vec::new();
    for line in events {
        let span = line.span();
        let fail = |m: String| Diagnostic::new(span, m).in_file(file.path);
        // The trace reader has read the line already: it is an object.
        let object: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(line.text).unwrap_or_default();
        let mut said = Said::default();
        for key in ORDER_KEYS {
            let Some(value) = object.get(key) else { continue };
            match (key, value) {
                ("clock", serde_json::Value::Object(entries)) => {
                    for (name, v) in entries {
                        match v.as_u64() {
                            Some(v) => said.clock.push((name.clone(), v, span)),
                            None => errors.push(fail(format!(
                                "`clock` gives each log a count, a whole number, and {name} \
                                 has {v}"
                            ))),
                        }
                    }
                }
                ("clock", _) => {
                    errors.push(fail("`clock` is an object from log names to counts".into()))
                }
                (_, value) => {
                    let ids = match value {
                        serde_json::Value::String(id) => vec![id.clone()],
                        serde_json::Value::Array(ids)
                            if ids.iter().all(serde_json::Value::is_string) =>
                        {
                            ids.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()
                        }
                        _ => {
                            errors.push(fail(format!("`{key}` is an id or a list of ids")));
                            continue;
                        }
                    };
                    let list = if key == "sends" { &mut said.sends } else { &mut said.receives };
                    list.extend(ids.into_iter().map(|id| (id, span)));
                }
            }
        }
        out.push(said);
    }
    if errors.is_empty() { Ok(out) } else { Err(errors) }
}
