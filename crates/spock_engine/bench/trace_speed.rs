//! How fast the engine checks a trace (RFD0008): lines a second, on one core.
//!
//! The model is a store of three keys, where each step puts one of ten values at a key: 30
//! successors a state. The trace is a random run of `LINES` puts, each line seeing the key it
//! put and the count of puts. Named lines also give the action and its arguments, so about
//! one state matches each. Unnamed lines don't say which key changed, so the run could be in
//! up to 100 states at once. Prints one JSON object per kind of line.
//!
//! usage: trace_speed [LINES]

use std::time::Instant;

use spock_engine::{
    trace::{Options, Outcome},
    validate,
};
use spock_ir::{ActionId, Event, Seen, Trace, TypeId, Value};

const STORE: &str = r#"
type Key;
struct State { store: Map<Key, Int>, puts: Int }
impl State {
    action init() -> State { State { store: {}, puts: 0 } }
    action put(self, k: Key, v: Int) -> State {
        Self { ..self, store: self.store.update(k, v), puts: self.puts + 1 }
    }
    action next(self) -> State { any k: Key { any v in 0..10 { self.put(k, v) } } }
}
model m { type Key = {k1, k2, k3}; init = State::init; next = State::next; deadlock = false; }
"#;

fn main() {
    let lines: u32 = std::env::args().nth(1).map_or(200_000, |n| n.parse().expect("LINES"));
    let program = spock_types::load("store.spock", STORE, Some("m")).expect("the spec loads");
    let put = program.actions.iter().position(|a| a.name == "State::put").expect("put");
    let key = program.types.iter().position(|t| t.name == "Key").expect("Key");
    let (put, key) = (ActionId(put as u32), TypeId(key as u32));
    // xorshift64, so every run checks the same trace.
    let mut seed = 0x1234_5678_u64;
    let mut random = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let puts: Vec<(u32, i64)> = (0..lines).map(|_| (random(3) as u32, random(10) as i64)).collect();
    for named in [true, false] {
        let mut events = vec![Event {
            action: None,
            state: Seen::Unknown,
            line: 1,
            stutter: false,
            derived: Seen::Unknown,
        }];
        for (i, &(k, v)) in puts.iter().enumerate() {
            let at_key = Seen::Keys(vec![(Value::Atom(key, k), Seen::Is(Value::Int(v)))]);
            let state = Seen::Fields(vec![at_key, Seen::Is(Value::Int(i as i64 + 1))]);
            let args = vec![Seen::Is(Value::Atom(key, k)), Seen::Is(Value::Int(v))];
            let action = named.then_some((put, args));
            events.push(Event {
                action,
                state,
                line: i as u32 + 2,
                stutter: false,
                derived: Seen::Unknown,
            });
        }
        let trace = Trace { events, ..Default::default() };
        let started = Instant::now();
        let report = validate(&program, &trace, &Options::default());
        let seconds = started.elapsed().as_secs_f64();
        assert!(matches!(report.outcome, Outcome::Matches { .. }), "{:?}", report.outcome);
        println!(
            "{{\"named\": {named}, \"lines\": {}, \"generated\": {}, \"most\": {}, \
             \"seconds\": {seconds:.3}, \"lines_per_second\": {:.0}}}",
            lines + 1,
            report.generated,
            report.most,
            f64::from(lines + 1) / seconds
        );
    }
}
