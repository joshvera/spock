//! A driver of the real seen set: worker threads insert a fixed queue of states into a
//! `PackedSeen` of 8 slots, parking and growing it mid-run as the search's rendezvous does,
//! and a scheduler picks which thread takes each step at the set's yield points
//! (`drive::step`). Every schedule ends with each state stored once and findable. Each step
//! is also logged as a line naming its action, its worker and the accesses it made with what
//! they returned (`{"action", "args", "ops"}`), so a model of the set's protocol written over
//! table, arena and spill operations can judge the runs with `spock trace`.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    rc::Rc,
    sync::{Arc, Condvar, Mutex},
};

use super::{
    EntryHash, PackedSeen, Seen, StateId, as_u32,
    drive::{Ev, HOOK, Hook},
    raw::{INDEX_BITS, TAG_SHIFT},
    tests::packable,
};
use crate::pack::Codec;

const QUEUE: [i64; 9] = [1, 4, 2, 5, 1, 4, 3, 6, 5];
const NAMES: [&str; 3] = ["a", "b", "c"];

fn h(k: i64) -> u64 {
    match k {
        1 | 4 | 5 => 3,
        2 | 6 => 6,
        _ => 7,
    }
}

fn esc(k: i64) -> bool {
    k >= 4
}

/// The model's state for k: its own number packs, an escape is out of the codec's range.
fn state(k: i64) -> Vec<u64> {
    packable(if esc(k) { 100 * (k - 3) } else { k }, 0)
}

fn k_of(words: &[u32]) -> i64 {
    (1..=6).find(|&k| as_u32(&state(k)) == words).expect("a state of the workload")
}

/// Where a claim sent the worker.
enum Claimed {
    Insert(i64),
    Parked(u64),
    Grow { then_done: bool },
    Done,
}

#[derive(Default)]
struct Wl {
    claim: usize,
    count: usize,
    requested: bool,
    active: usize,
    parked: usize,
    epoch: u64,
}

struct Me {
    k: i64,
    cap: usize,
    growing: bool,
}

struct S {
    turn: Option<usize>,
    /// Workers waiting for a turn, and the generation a parked one waits to change.
    waiting: BTreeMap<usize, Option<u64>>,
    live: usize,
    wl: Wl,
    me: Vec<Me>,
    rng: u64,
    lines: Vec<String>,
    /// The packed entry of each state, to read entries back as the model's numbers.
    keys: Vec<(Vec<u32>, i64)>,
    stuck: bool,
}

struct Sched {
    m: Mutex<S>,
    cv: Condvar,
}

impl S {
    fn next_rand(&mut self) -> u64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng
    }

    /// Once every live worker waits, the turn goes to one that can step.
    fn pick(&mut self) {
        if self.turn.is_some() || self.waiting.len() < self.live || self.live == 0 {
            return;
        }
        let epoch = self.wl.epoch;
        let can: Vec<usize> = (self.waiting.iter())
            .filter(|(_, w)| w.is_none_or(|g| g != epoch))
            .map(|(x, _)| *x)
            .collect();
        if can.is_empty() {
            self.stuck = true;
            return;
        }
        let at = (self.next_rand() % can.len() as u64) as usize;
        self.turn = Some(can[at]);
    }

    fn entry(&self, words: &[u32]) -> i64 {
        (self.keys.iter()).find(|(w, _)| w == words).map_or(-1, |(_, k)| *k)
    }
}

fn slot(raw: u64) -> String {
    if raw == 0 {
        return r#""Empty""#.to_owned();
    }
    let id = StateId(raw & ((1 << TAG_SHIFT) - 1));
    format!(r#"{{"Id": ["{}", {}]}}"#, NAMES[id.worker()], id.index())
}

fn worker_of(id: u64) -> (&'static str, u64) {
    (NAMES[(id >> INDEX_BITS) as usize], id & ((1 << INDEX_BITS) - 1))
}

impl Sched {
    fn wait_turn(&self, x: usize, parked: Option<u64>) -> std::sync::MutexGuard<'_, S> {
        let mut s = self.m.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        s.waiting.insert(x, parked);
        s.pick();
        self.cv.notify_all();
        while s.turn != Some(x) {
            assert!(!s.stuck, "no worker can step, or one failed");
            s = self.cv.wait(s).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        s.waiting.remove(&x);
        s
    }

    fn release(&self, mut s: std::sync::MutexGuard<'_, S>, line: String) {
        s.lines.push(line);
        s.turn = None;
        s.pick();
        self.cv.notify_all();
    }

    fn claim(&self, x: usize) -> Claimed {
        let mut s = self.wait_turn(x, None);
        let wl = &mut s.wl;
        let out = if wl.requested {
            if wl.parked + 1 == wl.active {
                Claimed::Grow { then_done: false }
            } else {
                wl.parked += 1;
                Claimed::Parked(wl.epoch)
            }
        } else if wl.claim >= QUEUE.len() {
            wl.active -= 1;
            Claimed::Done
        } else {
            wl.claim += 1;
            Claimed::Insert(QUEUE[wl.claim - 1])
        };
        match out {
            Claimed::Insert(k) => s.me[x].k = k,
            Claimed::Grow { .. } => s.me[x].growing = true,
            Claimed::Done => s.live -= 1,
            Claimed::Parked(_) => {}
        }
        self.release(s, format!(r#"{{"action": "State::claim", "args": ["{}"]}}"#, NAMES[x]));
        out
    }

    fn wake(&self, x: usize, epoch: u64) {
        let s = self.wait_turn(x, Some(epoch));
        self.release(s, format!(r#"{{"action": "State::wake", "args": ["{}"]}}"#, NAMES[x]));
    }

    fn line(&self, s: &mut S, x: usize, ev: Ev) -> String {
        let me = NAMES[x];
        let growing = s.me[x].growing;
        let (action, args, ops) = match ev {
            Ev::Cap(c) => {
                s.me[x].cap = c;
                ("start", String::new(), format!(r#"{{"op": "Table.cap", "res": {c}}}"#))
            }
            Ev::Load(i, raw) => (
                "probe",
                String::new(),
                format!(r#"{{"op": "Table.load", "args": [{i}], "res": {}}}"#, slot(raw)),
            ),
            Ev::Append(id) => {
                let k = s.me[x].k;
                let e = if esc(k) { 0 } else { k };
                let (w, i) = worker_of(id);
                (
                    "append",
                    String::new(),
                    format!(r#"{{"op": "Arena.append", "on": "{w}", "args": [{e}], "res": {i}}}"#),
                )
            }
            Ev::SpillPut(id, words) => {
                let (w, i) = worker_of(id);
                let k = k_of(&words);
                ("spill_put", String::new(), format!(r#"{{"op": "Spill.put", "args": ["{w}", {i}, {k}]}}"#))
            }
            Ev::Cas(i, new, was) => (
                "cas",
                String::new(),
                format!(
                    r#"{{"op": "Table.cas", "args": [{i}, {}], "res": {}}}"#,
                    slot(new),
                    slot(was)
                ),
            ),
            Ev::Publish => {
                let wl = &mut s.wl;
                wl.count += 1;
                wl.requested |= 2 * wl.count > s.me[x].cap;
                ("publish", String::new(), format!(r#"{{"op": "Arena.publish", "on": "{me}"}}"#))
            }
            Ev::Read(id, words) => {
                let (w, i) = worker_of(id);
                let e = s.entry(&words);
                (
                    if growing { "grow_read" } else { "compare" },
                    String::new(),
                    format!(r#"{{"op": "Arena.read", "on": "{w}", "args": [{i}], "res": {e}}}"#),
                )
            }
            Ev::SpillGet(id, kept) => {
                let (w, i) = worker_of(id);
                let k = kept.map_or(-1, |words| k_of(&words));
                (
                    if growing { "grow_spill" } else { "check_spill" },
                    String::new(),
                    format!(r#"{{"op": "Spill.get", "args": ["{w}", {i}], "res": {k}}}"#),
                )
            }
            Ev::BeginGrow => ("grow_begin", String::new(), r#"{"op": "Table.begin_grow"}"#.to_owned()),
            Ev::Len(y, n) => (
                "grow_len",
                format!(r#", "{}""#, NAMES[y]),
                format!(r#"{{"op": "Arena.len", "on": "{}", "res": {n}}}"#, NAMES[y]),
            ),
            Ev::Put(hash, raw) => (
                "grow_put",
                String::new(),
                format!(r#"{{"op": "Table.put_rehashed", "args": [{hash}, {}]}}"#, slot(raw)),
            ),
            Ev::EndGrow => {
                let wl = &mut s.wl;
                wl.requested = false;
                wl.parked = 0;
                wl.epoch += 1;
                s.me[x].growing = false;
                ("grow_end", String::new(), r#"{"op": "Table.end_grow"}"#.to_owned())
            }
        };
        format!(r#"{{"action": "State::{action}", "args": ["{me}"{args}], "ops": [{ops}]}}"#)
    }
}

struct Ctx {
    sched: Arc<Sched>,
    x: usize,
}

impl Hook for Ctx {
    fn before(&self) {
        // The guard is dropped: `after` takes the lock again, still holding the turn.
        drop(self.sched.wait_turn(self.x, None));
    }

    fn after(&self, ev: Ev) {
        let mut s = self.sched.m.lock().unwrap();
        let line = self.sched.line(&mut s, self.x, ev);
        self.sched.release(s, line);
    }

    fn hash(&self, words: &[u32]) -> u64 {
        // An escape entry's state, or a packed entry.
        if let Some(k) = (1..=6).find(|&k| as_u32(&state(k)) == words) {
            return h(k);
        }
        let s = self.sched.m.lock().unwrap();
        h(s.keys.iter().find(|(w, _)| w == words).expect("a packed entry").1)
    }
}

/// One scheduled run.
pub struct Run {
    /// One line a step, up to where a worker panicked if one did.
    pub log: String,
    pub panicked: bool,
    /// Each state of the queue is in the set once, and found.
    pub stored_once: bool,
}

/// One run: `workers` threads, scheduled by `seed`.
pub fn run(workers: usize, seed: u64) -> Run {
    let set = PackedSeen::new(14, crate::pack::tests::codec(), 3, workers);
    let mut keys = Vec::new();
    for k in 1..=6 {
        let mut buf = Vec::new();
        let key = set.key(as_u32(&state(k)), &mut buf).to_vec();
        assert_eq!(Codec::escaped(super::as_u64(&key)), esc(k), "state {k}");
        keys.push((key, if esc(k) { 0 } else { k }));
    }
    let sched = Arc::new(Sched {
        m: Mutex::new(S {
            turn: None,
            waiting: BTreeMap::new(),
            live: workers,
            wl: Wl { active: workers, ..Wl::default() },
            me: (0..workers).map(|_| Me { k: 0, cap: 0, growing: false }).collect(),
            rng: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
            lines: vec![r#"{"action": "State::init"}"#.to_owned()],
            keys,
            stuck: false,
        }),
        cv: Condvar::new(),
    });
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| std::thread::scope(|scope| {
        for x in 0..workers {
            let (sched, set) = (sched.clone(), &set);
            scope.spawn(move || {
                HOOK.with(|hk| *hk.borrow_mut() = Some(Rc::new(Ctx { sched: sched.clone(), x })));
                // A worker that fails stops the others, which would wait for it forever.
                struct Fails<'a>(&'a Sched);
                impl Drop for Fails<'_> {
                    fn drop(&mut self) {
                        if std::thread::panicking() {
                            let mut s = self.0.m.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                            s.stuck = true;
                            self.0.cv.notify_all();
                        }
                    }
                }
                let _fails = Fails(&sched);
                let mut w = set.writer(x);
                loop {
                    match sched.claim(x) {
                        Claimed::Insert(k) => {
                            let st = state(k);
                            let mut buf = Vec::new();
                            let key = set.key(as_u32(&st), &mut buf).to_vec();
                            w.insert_key(&key, as_u32(&st), EntryHash(h(k)), 0);
                        }
                        Claimed::Parked(epoch) => sched.wake(x, epoch),
                        Claimed::Grow { then_done } => {
                            // SAFETY: every other worker is parked or done.
                            unsafe { set.grow(1) };
                            if then_done {
                                break;
                            }
                        }
                        Claimed::Done => break,
                    }
                }
                HOOK.with(|hk| *hk.borrow_mut() = None);
            });
        }
    })))
    .is_err();
    let s = sched.m.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut log = String::new();
    for l in &s.lines {
        writeln!(log, "{l}").unwrap();
    }
    let stored_once = !failed
        && set.len() == 6
        && (1..=6).all(|k| {
            let st = state(k);
            let mut buf = Vec::new();
            let key = set.key(as_u32(&st), &mut buf);
            set.find_key(key, as_u32(&st), EntryHash(h(k))).is_some()
        });
    Run { log, panicked: failed, stored_once }
}

#[test]
fn every_schedule_stores_each_state_once() {
    for workers in [2, 3] {
        for seed in 0..100 {
            let run = run(workers, seed);
            assert!(!run.panicked && run.stored_once, "{workers} workers, seed {seed}:\n{}", run.log);
        }
    }
}

/// `DRIVE_OUT=dir DRIVE_RUNS=n DRIVE_WORKERS=w cargo test -p spock_engine driven -- --ignored`
#[test]
#[ignore = "writes logs for spock trace"]
fn driven_logs() {
    let dir = std::env::var("DRIVE_OUT").unwrap_or_else(|_| "/tmp/driven".to_owned());
    let runs: u64 = std::env::var("DRIVE_RUNS").map_or(20, |v| v.parse().unwrap());
    let workers: usize = std::env::var("DRIVE_WORKERS").map_or(2, |v| v.parse().unwrap());
    std::fs::create_dir_all(&dir).unwrap();
    for seed in 0..runs {
        let run = run(workers, seed);
        let end = if run.panicked { "panic.jsonl" } else { "jsonl" };
        std::fs::write(format!("{dir}/w{workers}-{seed}.{end}"), run.log).unwrap();
    }
}
