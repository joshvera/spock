//! Several logs of one run checked together (RFD0008, slice 3): whether some behavior of the
//! model matches some interleaving of the logs' events that keeps each log's order and every
//! edge between them.
//!
//! The logs aren't merged into one order first. Every order the edges allow is searched, so
//! the answer is as exact as slice 1's: a rejection means no order the edges allow has a
//! matching behavior, not that the order a sort picked has none. The search is over pairs of a
//! state and a cut, how many events of each log are matched, as linearizability checkers search
//! pairs of a state and the operations linearized (Lowe; Porcupine). Two orders that reach
//! the same state at the same cut are one from there on, so each pair is kept once.
//!
//! An event is ready at a cut when the cut covers every event that must come before it: its
//! required cut, from the edges and each log's order, closed transitively. Comparing cuts
//! rather than looking up a clock's predecessor tolerates hidden steps and gaps in a clock.
//!
//! Breadth first goes cut layer by cut layer, a layer being every cut with the same number of
//! events matched. With one log it is slice 1's search. Depth first keeps one set of the pairs
//! it has seen and stops at the first behavior that matches every event: it finds one
//! quickly when the events say little, as CCF's trace checking did (RFD0008, Drawbacks), but
//! it checks invariants and properties only on the states it visits.

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use spock_ir::{Logs, Place};

use super::{Check, Machines, Model, Options, Outcome, Progress, Report, Session, Stop, failure};
use crate::{Backend, clock::Instant, search::panic_message, word::Word};

/// How to search the orders of several logs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Search {
    /// Every state at every cut, layer by layer. A rejection names the furthest cuts any order
    /// reached, with the states the run could be in there.
    #[default]
    Breadth,
    /// One order at a time, keeping every (state, cut) seen. Stops at the first behavior that
    /// matches every event.
    Depth,
}

/// What checking several logs found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogsReport {
    /// As a trace's, with events indexes into `places`, the logs' events in a row: the first
    /// log's, then the second's, and so on. `matched` is the most events any order matched;
    /// `most`, for depth first, the (state, cut) pairs seen.
    pub report: Report,
    /// Where each event is.
    pub places: Vec<Place>,
    /// When no behavior matches: the furthest cuts reached, each with the logs whose next
    /// event no state there could take.
    pub frontier: Vec<Cut>,
}

/// How far an order of the logs got, and where it stopped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cut {
    /// The events matched of each log, its first included.
    pub matched: Vec<u32>,
    /// The states the run could be in there.
    pub states: usize,
    /// The logs whose next event could come next, by the edges, and that no state there takes.
    pub blocked: Vec<u32>,
    /// The logs whose next event must wait for an event of another log not matched yet.
    pub waiting: Vec<u32>,
}

/// Checks the logs against `program`'s model.
pub(crate) fn validate_logs(
    program: &spock_ir::Program,
    logs: &Logs,
    options: &Options,
    search: Search,
    backend: Backend,
) -> LogsReport {
    let started = Instant::now();
    let places = places(logs);
    let joined = crate::threads::on_big_stack(|| {
        run(program, logs, &places, options, search, started, backend)
    });
    let (report, frontier) = joined.unwrap_or_else(|panic| {
        let message = panic_message(&*panic);
        let outcome = Outcome::Error { message, span: None, at: None, behavior: Vec::new() };
        (failure(started, outcome), Vec::new())
    });
    LogsReport { report, places, frontier }
}

fn places(logs: &Logs) -> Vec<Place> {
    let mut places = Vec::new();
    for (log, l) in logs.logs.iter().enumerate() {
        for event in 0..l.trace.events.len() {
            places.push(Place { log: log as u32, event: event as u32 });
        }
    }
    places
}

/// The logs' shape: where each log's events start among all of them, and each event's
/// required cut.
struct Shape {
    /// Where each log's events start, and one past the last log's.
    starts: Vec<usize>,
    /// For each event, the events of each log that must be matched before it.
    required: Vec<Vec<u32>>,
}

impl Shape {
    fn of(logs: &Logs) -> Result<Shape, String> {
        let n = logs.logs.len();
        let mut starts = vec![0];
        for (i, log) in logs.logs.iter().enumerate() {
            if log.trace.events.is_empty() {
                return Err(format!("the log {} has no events", name(logs, i)));
            }
            starts.push(starts[i] + log.trace.events.len());
        }
        let total = starts[n];
        let index = |p: Place| -> Result<usize, String> {
            let log = logs
                .logs
                .get(p.log as usize)
                .ok_or_else(|| format!("an edge names log {}, and there are {n}", p.log))?;
            if p.event as usize >= log.trace.events.len() {
                let name = &log.name;
                return Err(format!("an edge names event {} of {name}, which has fewer", p.event));
            }
            Ok(starts[p.log as usize] + p.event as usize)
        };
        // Each event's predecessors: the one before it in its log, and the edges into it.
        let mut preds: Vec<Vec<usize>> = vec![Vec::new(); total];
        let mut succs: Vec<Vec<usize>> = vec![Vec::new(); total];
        for log in 0..n {
            for e in starts[log] + 1..starts[log + 1] {
                preds[e].push(e - 1);
                succs[e - 1].push(e);
            }
        }
        for edge in &logs.edges {
            let (from, to) = (index(edge.from)?, index(edge.to)?);
            if edge.to.event == 0 {
                return Err(format!(
                    "an edge ends at the first event of {}, its initial state, which comes \
                     before every step",
                    logs.logs[edge.to.log as usize].name
                ));
            }
            preds[to].push(from);
            succs[from].push(to);
        }
        // Kahn's order: an event after all its predecessors.
        let mut waiting: Vec<usize> = preds.iter().map(Vec::len).collect();
        let mut ready: Vec<usize> = (0..total).filter(|&e| waiting[e] == 0).collect();
        let mut order = Vec::with_capacity(total);
        while let Some(e) = ready.pop() {
            order.push(e);
            for &s in &succs[e] {
                waiting[s] -= 1;
                if waiting[s] == 0 {
                    ready.push(s);
                }
            }
        }
        if order.len() < total {
            let stuck = (0..total).find(|&e| waiting[e] > 0).expect("an event in a cycle");
            let log = starts.partition_point(|&s| s <= stuck) - 1;
            return Err(format!(
                "the edges order event {} of {} before itself: they contradict each other or a \
                 log's own order",
                stuck - starts[log],
                logs.logs[log].name
            ));
        }
        let log_of = |e: usize| starts.partition_point(|&s| s <= e) - 1;
        let mut required = vec![vec![0u32; n]; total];
        for &e in &order {
            let mut cut = vec![0u32; n];
            for &p in &preds[e] {
                let pl = log_of(p);
                for (c, r) in cut.iter_mut().zip(&required[p]) {
                    *c = (*c).max(*r);
                }
                cut[pl] = cut[pl].max((p - starts[pl]) as u32 + 1);
            }
            required[e] = cut;
        }
        Ok(Shape { starts, required })
    }

    fn logs(&self) -> usize {
        self.starts.len() - 1
    }

    fn len(&self, log: usize) -> u32 {
        (self.starts[log + 1] - self.starts[log]) as u32
    }

    /// The event the cut would match next of `log`, if it has one left.
    fn head(&self, cut: &[u32], log: usize) -> Option<usize> {
        (cut[log] < self.len(log)).then(|| self.starts[log] + cut[log] as usize)
    }

    /// Whether the cut covers every event that must come before `event`.
    fn ready(&self, cut: &[u32], event: usize) -> bool {
        self.required[event].iter().zip(cut).all(|(r, c)| c >= r)
    }

    /// The logs whose next event could come next at the cut, and those whose next must wait.
    fn heads(&self, cut: &[u32]) -> (Vec<(usize, usize)>, Vec<u32>) {
        let (mut ready, mut waiting) = (Vec::new(), Vec::new());
        for log in 0..self.logs() {
            if let Some(e) = self.head(cut, log) {
                if self.ready(cut, e) {
                    ready.push((log, e));
                } else {
                    waiting.push(log as u32);
                }
            }
        }
        (ready, waiting)
    }

    fn done(&self, cut: &[u32]) -> bool {
        (0..self.logs()).all(|log| cut[log] == self.len(log))
    }
}

fn name(logs: &Logs, i: usize) -> &str {
    &logs.logs[i].name
}

fn run(
    program: &spock_ir::Program,
    logs: &Logs,
    places: &[Place],
    options: &Options,
    search: Search,
    started: Instant,
    backend: Backend,
) -> (Report, Vec<Cut>) {
    let error = |message: String, at: Option<usize>| {
        failure(started, Outcome::Error { message, span: None, at, behavior: Vec::new() })
    };
    if logs.logs.is_empty() {
        return (error("there are no logs".into(), None), Vec::new());
    }
    let shape = match Shape::of(logs) {
        Ok(shape) => shape,
        Err(message) => return (error(message, None), Vec::new()),
    };
    let (model, progress) = &mut match Session::open_here(program, options, backend) {
        Ok(opened) => opened,
        Err(outcome) => return (failure(started, outcome), Vec::new()),
    };
    let mut machines = Machines::new(model);
    for (i, place) in places.iter().enumerate() {
        let event = &logs.logs[place.log as usize].trace.events[place.event as usize];
        if let Err(message) = progress.read_as(model, &mut machines.heap, event, place.event == 0) {
            let message = format!("{}: {message}", name(logs, place.log as usize));
            return (error(message, Some(i)), Vec::new());
        }
    }
    match search {
        Search::Breadth => breadth(model, progress, &mut machines, &shape, started),
        Search::Depth => depth(model, progress, &mut machines, &shape, started),
    }
}

/// The first event of each log.
fn firsts(shape: &Shape) -> Vec<usize> {
    shape.starts[..shape.logs()].to_vec()
}

/// The initial states that match every log's first event, or the outcome of why there are
/// none.
fn initial<'m>(
    check: &mut Check<'_, 'm>,
    machines: &mut Machines<'m>,
    shape: &Shape,
) -> Result<Vec<u32>, Outcome> {
    let Machines { heap, vm, checks } = machines;
    match check.initial_of(heap, vm, checks, &firsts(shape)) {
        Ok(states) if states.is_empty() => {
            // Say why against the first log whose first event no initial state matches alone.
            for (log, &first) in firsts(shape).iter().enumerate() {
                match check.initial_of(heap, vm, checks, &[first]) {
                    Ok(alone) if alone.is_empty() => {
                        let mut outcome = check.diverges_at_start(heap, vm, first);
                        if let Outcome::Diverges { at, .. } = &mut outcome {
                            *at = shape.starts[log];
                        }
                        return Err(outcome);
                    }
                    Ok(_) => {}
                    Err(stop) => return Err(check.stopped(first, stop)),
                }
            }
            // Each matches some initial state, and none all of them.
            Err(Outcome::Diverges {
                at: shape.starts[shape.logs() - 1],
                behavior: Vec::new(),
                misses: Vec::new(),
            })
        }
        Ok(states) => Ok(states),
        Err(stop) => Err(check.stopped(0, stop)),
    }
}

/// The event a state at the last cut came after: the last of its behavior's.
fn last_event(check: &Check, id: u32) -> usize {
    check.behavior(id).iter().rev().find_map(|m| m.event).unwrap_or(0)
}

fn plus(cut: &[u32], log: usize) -> Box<[u32]> {
    let mut next: Box<[u32]> = cut.into();
    next[log] += 1;
    next
}

/// A cut of the next layer: where it is in the layer, and the states it has.
type Reached = (usize, rustc_hash::FxHashSet<Box<[Word]>>);

fn breadth<'m>(
    model: &'m Model,
    progress: &mut Progress,
    machines: &mut Machines<'m>,
    shape: &Shape,
    started: Instant,
) -> (Report, Vec<Cut>) {
    let (events, lines) = (&progress.events[..], &progress.lines[..]);
    let mut check = model.check(events, lines, &mut progress.nodes, &mut progress.hits, 0, 0);
    let report = |check: &Check, matched: usize, outcome| Report {
        matched,
        most: check.most,
        generated: check.generated,
        elapsed: started.elapsed(),
        outcome,
        goal: None,
    };
    let initial = match initial(&mut check, machines, shape) {
        Ok(states) => states,
        Err(outcome) => return (report(&check, 0, outcome), Vec::new()),
    };
    // A layer: each cut, in the order first reached, with the states the run could be in.
    let mut layer: Vec<(Box<[u32]>, Vec<u32>)> = vec![(vec![1; shape.logs()].into(), initial)];
    let mut matched = shape.logs();
    loop {
        if let Some((_, states)) = layer.iter().find(|(cut, _)| shape.done(cut)) {
            let Machines { heap, vm, checks } = machines;
            if let Err(outcome) =
                check.close(heap, vm, checks, last_event(&check, states[0]), states)
            {
                return (report(&check, matched, outcome), Vec::new());
            }
            let behavior = check.behavior(states[0]);
            return (report(&check, matched, Outcome::Matches { behavior }), Vec::new());
        }
        let mut next: Vec<(Box<[u32]>, Vec<u32>)> = Vec::new();
        let mut at: FxHashMap<Box<[u32]>, Reached> = FxHashMap::default();
        let mut cuts = Vec::new();
        // The first stuck head's event, with the states before it, for the misses.
        let mut stuck: Option<(usize, Vec<u32>)> = None;
        let mut width = 0;
        for (cut, states) in &layer {
            let (ready, waiting) = shape.heads(cut);
            let heads: Vec<usize> = ready.iter().map(|&(_, e)| e).collect();
            let Machines { heap, vm, checks } = machines;
            let (closure, after) = match check.step_many(heap, vm, checks, &heads, states) {
                Ok(stepped) => stepped,
                Err(stop) => {
                    let i = heads.first().copied().unwrap_or(0);
                    let outcome = check.stopped(i, stop);
                    return (report(&check, matched, outcome), Vec::new());
                }
            };
            let mut blocked = Vec::new();
            for (&(log, e), after) in ready.iter().zip(after) {
                if after.is_empty() {
                    blocked.push(log as u32);
                    if stuck.is_none() {
                        stuck = Some((e, closure.clone()));
                    }
                    continue;
                }
                let to = plus(cut, log);
                let (k, seen) = at.entry(to.clone()).or_insert_with(|| {
                    next.push((to, Vec::new()));
                    (next.len() - 1, Default::default())
                });
                for id in after {
                    let slots = check.nodes.slots(id);
                    if !seen.contains(slots) {
                        seen.insert(Box::from(slots));
                        next[*k].1.push(id);
                        width += 1;
                    }
                }
            }
            cuts.push(Cut { matched: cut.to_vec(), states: closure.len(), blocked, waiting });
        }
        check.most = check.most.max(width);
        if width > check.m.max_states {
            let i = next.first().and_then(|(cut, _)| {
                (0..shape.logs()).find(|&l| cut[l] > 0).map(|l| shape.starts[l])
            });
            let outcome = check.stopped(i.unwrap_or(0), Stop::TooMany { from: None });
            return (report(&check, matched, outcome), Vec::new());
        }
        if next.is_empty() {
            let (i, before) = stuck.expect("a cut short of the end has a ready event");
            let Machines { heap, vm, .. } = machines;
            let outcome = check.diverges(heap, vm, i, &before);
            return (report(&check, matched, outcome), cuts);
        }
        matched += 1;
        layer = next;
    }
}

fn depth<'m>(
    model: &'m Model,
    progress: &mut Progress,
    machines: &mut Machines<'m>,
    shape: &Shape,
    started: Instant,
) -> (Report, Vec<Cut>) {
    let (events, lines) = (&progress.events[..], &progress.lines[..]);
    let mut check = model.check(events, lines, &mut progress.nodes, &mut progress.hits, 0, 0);
    let report = |check: &Check, matched: usize, most: usize, outcome| Report {
        matched,
        most,
        generated: check.generated,
        elapsed: started.elapsed(),
        outcome,
        goal: None,
    };
    let initial = match initial(&mut check, machines, shape) {
        Ok(states) => states,
        Err(outcome) => return (report(&check, 0, 0, outcome), Vec::new()),
    };
    let start: Box<[u32]> = vec![1; shape.logs()].into();
    let mut seen = rustc_hash::FxHashSet::<(Box<[Word]>, Box<[u32]>)>::default();
    let mut stack: Vec<(u32, Box<[u32]>)> = Vec::new();
    for &id in initial.iter().rev() {
        seen.insert((Box::from(check.nodes.slots(id)), start.clone()));
        stack.push((id, start.clone()));
    }
    // The furthest any order got: the events matched, and a state there with its cut.
    let mut deepest: Option<(usize, u32, Box<[u32]>)> = None;
    let mut frontier: FxHashMap<Box<[u32]>, Cut> = FxHashMap::default();
    let mut order: Vec<Box<[u32]>> = Vec::new();
    while let Some((id, cut)) = stack.pop() {
        let matched: usize = cut.iter().map(|&c| c as usize).sum();
        if shape.done(&cut) {
            let Machines { heap, vm, checks } = machines;
            if let Err(outcome) = check.close(heap, vm, checks, last_event(&check, id), &[id]) {
                return (report(&check, matched, seen.len(), outcome), Vec::new());
            }
            let behavior = check.behavior(id);
            return (
                report(&check, matched, seen.len(), Outcome::Matches { behavior }),
                Vec::new(),
            );
        }
        let (ready, waiting) = shape.heads(&cut);
        let heads: Vec<usize> = ready.iter().map(|&(_, e)| e).collect();
        let Machines { heap, vm, checks } = machines;
        let (closure, after) = match check.step_many(heap, vm, checks, &heads, &[id]) {
            Ok(stepped) => stepped,
            Err(stop) => {
                let i = heads.first().copied().unwrap_or(0);
                let outcome = check.stopped(i, stop);
                return (report(&check, matched, seen.len(), outcome), Vec::new());
            }
        };
        let mut blocked = Vec::new();
        // Pushed last log first, so the first log's step is tried first.
        for (&(log, _), after) in ready.iter().zip(after).rev() {
            if after.is_empty() {
                blocked.push(log as u32);
            }
            let to = plus(&cut, log);
            for id in after.into_iter().rev() {
                let key = (Box::from(check.nodes.slots(id)), to.clone());
                if !seen.contains(&key) {
                    seen.insert(key);
                    stack.push((id, to.clone()));
                }
            }
        }
        if seen.len() > check.m.max_states {
            let outcome = check
                .stopped(heads.first().copied().unwrap_or(0), Stop::TooMany { from: Some(id) });
            return (report(&check, matched, seen.len(), outcome), Vec::new());
        }
        blocked.reverse();
        if deepest.as_ref().is_none_or(|(m, _, _)| matched > *m) {
            deepest = Some((matched, id, cut.clone()));
            frontier.clear();
            order.clear();
        }
        if deepest.as_ref().is_some_and(|(m, _, _)| matched == *m) {
            let entry = frontier.entry(cut.clone()).or_insert_with(|| {
                order.push(cut.clone());
                Cut { matched: cut.to_vec(), states: 0, blocked: Vec::new(), waiting }
            });
            entry.states += closure.len();
            for log in blocked {
                if !entry.blocked.contains(&log) {
                    entry.blocked.push(log);
                }
            }
        }
    }
    let (matched, id, cut) = deepest.expect("an initial state");
    let cuts: Vec<Cut> = order.into_iter().filter_map(|c| frontier.remove(&c)).collect();
    // Why the deepest order stops: the first event that could come next there.
    let (ready, _) = shape.heads(&cut);
    let i = ready.first().map_or(0, |&(_, e)| e);
    let Machines { heap, vm, .. } = machines;
    let outcome = check.diverges(heap, vm, i, &[id]);
    (report(&check, matched, seen.len(), outcome), cuts)
}
