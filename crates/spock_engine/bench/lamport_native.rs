//! MCLamportMutex (N = 3, maxClock = 6, Nat <- 0..7) compiled by hand, the way a compiler
//! with types from TypeOK would: the state packed into 11 words, the actions straight-line
//! integer code, and every worker sharing one seen set. It measures the ceiling a compiled
//! engine can reach, and must find TLC's counts: 724,274 distinct, 2,729,079 generated,
//! depth 61.
//!
//! usage: lamport_native [THREADS...]

use std::sync::{
    Barrier, Mutex, RwLock,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
};
use std::time::Instant;

use spock_engine::{
    hash,
    seen::{Inserted, SeenSet, StateId},
};

const N: usize = 3;
const MAX_CLOCK: u8 = 6;
/// `Nat <- 0..MaxNat`, so `Clock == Nat \ {0}` is 1..7.
const MAX_NAT: u8 = 7;
const WORDS: usize = 11;
const ALL: u8 = (1 << N) - 1;

/// A message: `AckMessage`, `RelMessage`, or `ReqMessage(c)` as `REQ + c`.
const ACK: u8 = 0;
const REL: u8 = 1;
const REQ: u8 = 1;

#[derive(Clone, Copy, Default)]
struct Chan {
    len: u8,
    msgs: [u8; 4],
}

impl Chan {
    fn append(&mut self, m: u8) {
        assert!(self.len < 4, "a channel longer than BoundedNetwork allows, plus one");
        self.msgs[self.len as usize] = m;
        self.len += 1;
    }

    fn tail(&mut self) {
        self.msgs.copy_within(1.., 0);
        self.msgs[3] = 0;
        self.len -= 1;
    }
}

#[derive(Clone, Copy, Default)]
struct St {
    clock: [u8; N],
    req: [[u8; N]; N],
    ack: [u8; N],
    /// `network[s][r]`: sent by s, not yet received by r.
    net: [[Chan; N]; N],
    crit: u8,
}

impl St {
    fn pack(&self) -> [u32; WORDS] {
        let mut w = [0u32; WORDS];
        for p in 0..N {
            w[0] |= u32::from(self.clock[p]) << (3 * p);
            w[0] |= u32::from(self.ack[p]) << (9 + 3 * p);
            for q in 0..N {
                w[1] |= u32::from(self.req[p][q]) << (3 * (p * N + q));
                let c = &self.net[p][q];
                let mut word = u32::from(c.len);
                for (i, m) in c.msgs.iter().enumerate() {
                    word |= u32::from(*m) << (3 + 4 * i);
                }
                w[2 + p * N + q] = word;
            }
        }
        w[0] |= u32::from(self.crit) << 18;
        w
    }

    fn unpack(w: &[u32]) -> St {
        let mut s = St::default();
        for p in 0..N {
            s.clock[p] = (w[0] >> (3 * p) & 7) as u8;
            s.ack[p] = (w[0] >> (9 + 3 * p) & 7) as u8;
            for q in 0..N {
                s.req[p][q] = (w[1] >> (3 * (p * N + q)) & 7) as u8;
                let word = w[2 + p * N + q];
                let c = &mut s.net[p][q];
                c.len = (word & 7) as u8;
                for (i, m) in c.msgs.iter_mut().enumerate() {
                    *m = (word >> (3 + 4 * i) & 15) as u8;
                }
            }
        }
        s.crit = (w[0] >> 18 & 7) as u8;
        s
    }

    fn broadcast(&mut self, s: usize, m: u8) {
        for (r, chan) in self.net[s].iter_mut().enumerate() {
            if r != s {
                chan.append(m);
            }
        }
    }

    fn beats(&self, p: usize, q: usize) -> bool {
        let r = &self.req[p];
        r[q] == 0 || r[p] < r[q] || (r[p] == r[q] && p < q)
    }

    /// Calls `emit` with each successor, in the order TLC walks `Next`.
    fn successors(&self, mut emit: impl FnMut(&St)) {
        for p in 0..N {
            // Request(p)
            if self.req[p][p] == 0 {
                let mut t = *self;
                t.req[p][p] = self.clock[p];
                t.broadcast(p, REQ + self.clock[p]);
                t.ack[p] = 1 << p;
                emit(&t);
            }
            // Enter(p)
            if self.ack[p] == ALL && (0..N).filter(|&q| q != p).all(|q| self.beats(p, q)) {
                let mut t = *self;
                t.crit |= 1 << p;
                emit(&t);
            }
            // Exit(p)
            if self.crit & (1 << p) != 0 {
                let mut t = *self;
                t.crit &= !(1 << p);
                t.broadcast(p, REL);
                t.req[p][p] = 0;
                t.ack[p] = 0;
                emit(&t);
            }
        }
        for p in 0..N {
            for q in (0..N).filter(|&q| q != p) {
                let chan = &self.net[q][p];
                if chan.len == 0 {
                    continue;
                }
                let m = chan.msgs[0];
                let mut t = *self;
                t.net[q][p].tail();
                match m {
                    // ReceiveAck(p, q)
                    ACK => t.ack[p] |= 1 << q,
                    // ReceiveRelease(p, q)
                    REL => t.req[p][q] = 0,
                    // ReceiveRequest(p, q)
                    _ => {
                        let c = m - REQ;
                        t.req[p][q] = c;
                        t.clock[p] = if c > self.clock[p] { c + 1 } else { self.clock[p] + 1 };
                        t.net[p][q].append(ACK);
                    }
                }
                emit(&t);
            }
        }
    }

    /// ClockConstraint.
    fn in_model(&self) -> bool {
        self.clock.iter().all(|&c| c <= MAX_CLOCK)
    }

    /// TypeOK, BoundedNetwork and Mutex.
    fn invariants_hold(&self) -> bool {
        let type_ok = self.clock.iter().all(|&c| (1..=MAX_NAT).contains(&c))
            && self.req.iter().flatten().all(|&r| r <= MAX_NAT)
            && self
                .net
                .iter()
                .flatten()
                .all(|c| c.msgs[..c.len as usize].iter().all(|&m| m <= REQ + MAX_NAT));
        let bounded = self.net.iter().flatten().all(|c| c.len <= 3);
        type_ok && bounded && self.crit.count_ones() <= 1
    }
}

struct Shared {
    set: SeenSet,
    frontier: RwLock<Vec<StateId>>,
    found: Vec<Mutex<Vec<StateId>>>,
    cursor: AtomicUsize,
    generated: AtomicU64,
    failed: AtomicBool,
    depth: AtomicUsize,
    /// States stored, summed from each worker's arena when it stops.
    stored: AtomicUsize,
}

/// Claims states from the frontier in chunks of this many.
const CLAIM: usize = 256;

fn worker(shared: &Shared, barrier: &Barrier, id: usize) {
    let mut writer = shared.set.writer(id);
    let mut found = Vec::new();
    loop {
        barrier.wait();
        let frontier = shared.frontier.read().unwrap();
        if frontier.is_empty() || shared.failed.load(Ordering::Relaxed) {
            shared.stored.fetch_add(writer.len(), Ordering::Relaxed);
            return;
        }
        let mut generated = 0u64;
        loop {
            let from = shared.cursor.fetch_add(CLAIM, Ordering::Relaxed);
            if from >= frontier.len() {
                break;
            }
            for &sid in &frontier[from..(from + CLAIM).min(frontier.len())] {
                // SAFETY: the frontier holds ids this set returned.
                let cur = St::unpack(unsafe { shared.set.get(sid) });
                let mut any = false;
                cur.successors(|succ| {
                    any = true;
                    generated += 1;
                    if !succ.in_model() {
                        if !succ.invariants_hold() {
                            shared.failed.store(true, Ordering::Relaxed);
                        }
                        return;
                    }
                    let words = succ.pack();
                    if let Inserted::New(new) = writer.insert(&words, hash::words(&words), 0) {
                        if !succ.invariants_hold() {
                            shared.failed.store(true, Ordering::Relaxed);
                        }
                        found.push(new);
                    }
                });
                if !any {
                    // A deadlock.
                    shared.failed.store(true, Ordering::Relaxed);
                }
            }
        }
        drop(frontier);
        shared.generated.fetch_add(generated, Ordering::Relaxed);
        shared.found[id].lock().unwrap().append(&mut found);
        if barrier.wait().is_leader() {
            let mut frontier = shared.frontier.write().unwrap();
            frontier.clear();
            for f in &shared.found {
                frontier.append(&mut f.lock().unwrap());
            }
            if !frontier.is_empty() {
                shared.depth.fetch_add(1, Ordering::Relaxed);
            }
            shared.cursor.store(0, Ordering::Relaxed);
        }
    }
}

fn main() {
    let threads: Vec<usize> = std::env::args().skip(1).map(|a| a.parse().unwrap()).collect();
    let threads = if threads.is_empty() { vec![1, 12] } else { threads };
    for t in threads {
        let started = Instant::now();
        // The initial state, `Init`.
        let init = St { clock: [1; N], ..St::default() };
        assert!(init.in_model() && init.invariants_hold());
        let shared = Shared {
            set: SeenSet::new(WORDS, 21, t + 1),
            frontier: RwLock::new(Vec::new()),
            found: (0..t).map(|_| Mutex::new(Vec::new())).collect(),
            cursor: AtomicUsize::new(0),
            generated: AtomicU64::new(1),
            failed: AtomicBool::new(false),
            depth: AtomicUsize::new(1),
            stored: AtomicUsize::new(1),
        };
        let mut boot = shared.set.writer(t);
        let words = init.pack();
        let Inserted::New(first) = boot.insert(&words, hash::words(&words), 0) else {
            unreachable!()
        };
        shared.frontier.write().unwrap().push(first);
        let barrier = Barrier::new(t);
        std::thread::scope(|s| {
            for id in 0..t {
                let (shared, barrier) = (&shared, &barrier);
                s.spawn(move || worker(shared, barrier, id));
            }
        });
        let secs = started.elapsed().as_secs_f64();
        let stored = shared.stored.load(Ordering::Relaxed);
        println!(
            "{{\"model\": \"MCLamportMutex\", \"engine\": \"hand-compiled\", \"threads\": {t}, \"distinct\": {stored}, \"generated\": {}, \"depth\": {}, \"failed\": {}, \"seconds\": {secs:.4}}}",
            shared.generated.load(Ordering::Relaxed),
            shared.depth.load(Ordering::Relaxed),
            shared.failed.load(Ordering::Relaxed)
        );
    }
}
