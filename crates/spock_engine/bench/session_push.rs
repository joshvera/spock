//! How long a trace session takes to push an event (RFD0008, RFD0011): a system that checks
//! its own steps pushes one for each step it takes, and waits for the answer.
//!
//! The model is a counter whose events see the action and the state. In `counter`, a state
//! has no invariant, so a push costs what the session itself does; in `invariant`, each state
//! is checked against an invariant of 1,000 terms, as a spec with real properties would be.
//! A run opens a session, pushes `WARMUP` events unmeasured, then `EVENTS` more, each timed
//! on its own with the monotonic clock, and prints one JSON object: the pushes per second, the
//! latency's p50, p95, p99 and max in microseconds, and two correctness counters, the pushes
//! that answered one state as they should, and the events the session matched.
//!
//! In `sessions`, as a system that keeps a session for each of many objects does, a run opens
//! `SESSIONS` counters' sessions, pushes three events to each, drops them, and prints how long
//! an open and a drop took, and the process's address space and resident memory before, with
//! the sessions open, and after they were dropped, from `ps`: each, per session, from before.
//!
//! usage: session_push counter|invariant [EVENTS] [WARMUP]
//!        session_push sessions [SESSIONS]

use std::time::Instant;

use spock_engine::trace::{Options, Session};
use spock_ir::{ActionId, Event, Program, Seen, Value};

/// The counter, with `terms` terms in its invariant: all false but the last, so a check reads
/// every one.
fn spec(terms: usize) -> String {
    let invariant = match terms {
        0 => String::new(),
        n => {
            let mut terms: Vec<String> = (1..n).map(|i| format!("self.x == -{i}")).collect();
            terms.push("self.x >= 0".into());
            format!("    fn inv(self) -> Bool {{ {} }}\n", terms.join(" || "))
        }
    };
    let invariants = if terms == 0 { "" } else { " invariants = [State::inv];" };
    format!(
        "struct State {{ x: Int }}
impl State {{
    action init() -> State {{ State {{ x: 0 }} }}
    action tick(self) -> State {{ Self {{ x: self.x + 1 }} }}
    action next(self) -> State {{ self.tick() }}
{invariant}}}
model m {{ init = State::init; next = State::next; deadlock = false;{invariants} }}
"
    )
}

/// The `i`th event of the counter's trace: its initial state, or a tick to `i`.
fn event(tick: ActionId, i: u32) -> Event {
    Event {
        action: (i > 0).then(|| (tick, Vec::new())),
        state: Seen::Fields(vec![Seen::Is(Value::Int(i64::from(i)))]),
        line: i + 1,
        stutter: false,
        derived: Seen::Unknown,
    }
}

/// The process's address space and resident memory, in KiB, from `ps`.
fn memory() -> (u64, u64) {
    let pid = std::process::id().to_string();
    let ps = std::process::Command::new("ps").args(["-o", "vsz=,rss=", "-p", &pid]).output();
    let text = String::from_utf8(ps.expect("ps").stdout).expect("ps's output");
    let mut sizes = text.split_whitespace().map(|size| size.parse().expect("a size in KiB"));
    (sizes.next().expect("vsz"), sizes.next().expect("rss"))
}

/// The `sessions` workload: `n` sessions open at once.
fn sessions(program: &Program, tick: ActionId, n: u32) {
    let (vsz, rss) = memory();
    let started = Instant::now();
    let mut sessions: Vec<Session> =
        (0..n).map(|_| Session::open(program, &Options::default()).expect("a session")).collect();
    let open_ms = started.elapsed().as_secs_f64() * 1e3 / f64::from(n);
    let mut answered = 0u32;
    for i in 0..3 {
        for session in &mut sessions {
            answered += u32::from(session.push(&event(tick, i)) == Ok(1));
        }
    }
    let (vsz_open, rss_open) = memory();
    let matched: usize = sessions.iter().map(Session::matched).sum();
    let started = Instant::now();
    drop(sessions);
    let drop_ms = started.elapsed().as_secs_f64() * 1e3 / f64::from(n);
    let (vsz_dropped, rss_dropped) = memory();
    let each = |before: u64, after: u64| (after as f64 - before as f64) / f64::from(n);
    println!(
        "{{\"workload\":\"sessions\",\"sessions\":{n},\"events_each\":3,\"open_ms\":{open_ms:.3},\
\"drop_ms\":{drop_ms:.3},\
\"vsz_kib\":{{\"before\":{vsz},\"open\":{vsz_open},\"dropped\":{vsz_dropped},\"each\":{:.1},\
\"each_dropped\":{:.1}}},\
\"rss_kib\":{{\"before\":{rss},\"open\":{rss_open},\"dropped\":{rss_dropped},\"each\":{:.1},\
\"each_dropped\":{:.1}}},\
\"answered_one_state\":{answered},\"matched\":{matched}}}",
        each(vsz, vsz_open),
        each(vsz, vsz_dropped),
        each(rss, rss_open),
        each(rss, rss_dropped),
    );
}

/// The `q`th quantile of `sorted`.
fn quantile(sorted: &[f64], q: f64) -> f64 {
    sorted[((sorted.len() - 1) as f64 * q).round() as usize]
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let workload = args.first().map_or("counter", String::as_str);
    let events: u32 = args.get(1).map_or(100_000, |a| a.parse().expect("EVENTS"));
    let warmup: u32 = args.get(2).map_or(1_000, |a| a.parse().expect("WARMUP"));
    let terms = match workload {
        "counter" | "sessions" => 0,
        "invariant" => 1_000,
        other => panic!("no workload {other}: counter, invariant or sessions"),
    };
    let program = spock_types::load("counter.spock", &spec(terms), Some("m")).expect("the spec");
    let found = program.actions.iter().position(|a| a.name == "State::tick");
    let tick = ActionId(found.expect("State::tick") as u32);
    if workload == "sessions" {
        let n = args.get(1).map_or(1_000, |a| a.parse().expect("SESSIONS"));
        return sessions(&program, tick, n);
    }
    let mut session = Session::open(&program, &Options::default()).expect("a session");
    let mut answered = 0u32;
    for i in 0..warmup {
        answered += u32::from(session.push(&event(tick, i)) == Ok(1));
    }
    let mut micros = Vec::with_capacity(events as usize);
    let started = Instant::now();
    for i in warmup..warmup + events {
        let event = event(tick, i);
        let pushed = Instant::now();
        let answer = session.push(&event);
        micros.push(pushed.elapsed().as_secs_f64() * 1e6);
        answered += u32::from(answer == Ok(1));
    }
    let seconds = started.elapsed().as_secs_f64();
    micros.sort_by(f64::total_cmp);
    let mean = micros.iter().sum::<f64>() / micros.len() as f64;
    println!(
        "{{\"workload\":\"{workload}\",\"terms\":{terms},\"warmup\":{warmup},\"events\":{events},\
\"seconds\":{seconds:.6},\"pushes_per_s\":{:.0},\"us\":{{\"mean\":{mean:.3},\"p50\":{:.3},\
\"p95\":{:.3},\"p99\":{:.3},\"max\":{:.3}}},\"answered_one_state\":{answered},\"matched\":{}}}",
        f64::from(events) / seconds,
        quantile(&micros, 0.50),
        quantile(&micros, 0.95),
        quantile(&micros, 0.99),
        micros[micros.len() - 1],
        session.matched(),
    );
}
