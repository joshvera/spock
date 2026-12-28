//! End-to-end tests for RFD0026 actor syntax, configurable transport mailboxes, and fault injection.

use std::process::Command;

fn spock_bin() -> &'static str {
    env!("CARGO_BIN_EXE_spock")
}

fn write_temp_spock(name: &str, src: &str) -> std::path::PathBuf {
    let dir =
        std::env::temp_dir().join(format!("spock_actors_test_{}_{}", std::process::id(), name));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.spock"));
    std::fs::write(&path, src).unwrap();
    path
}

#[test]
fn two_phase_actors_all_transport_profiles() {
    let src = r#"type RM;

type TMPhase = | Collecting | Committed | Aborted
type RMPhase = | Working | Prepared | RMCommitted | RMAborted

struct TMState {
    phase: TMPhase,
    prepared: Set<RM>,
}

struct RMState {
    phase: RMPhase,
}

actor TM(TMState) {
    init() {
        TMState { phase: Collecting, prepared: {} }
    }

    done(self) {
        self.phase == Committed || self.phase == Aborted
    }

    action commit(self) {
        require all rm: RM { rm in self.prepared };
        send_all(RM, Commit);
        TMState { ..self, phase: Committed }
    }

    action abort(self) {
        send_all(RM, Abort);
        TMState { ..self, phase: Aborted }
    }

    loop(self) {
        any {
            receive {
                Prepared(rm: RM) => TMState { ..self, prepared: self.prepared | {rm} },
            },
            self.commit(),
            self.abort(),
        }
    }
}

actor ResourceManager(RMState) {
    init() {
        RMState { phase: Working }
    }

    done(self) {
        self.phase == RMCommitted || self.phase == RMAborted
    }

    loop(self) {
        if self.phase == Working {
            any {
                {
                    send(tm, Prepared(&self));
                    RMState { phase: Prepared }
                },
                RMState { phase: RMAborted },
            }
        } else {
            receive {
                Commit => RMState { phase: RMCommitted },
                Abort => RMState { phase: RMAborted },
            }
        }
    }
}

struct TwoPhase {
    tm: TM,
    rms: Map<RM, ResourceManager>,
}

impl TwoPhase {
    fn consistent(self) -> Bool {
        all r1: RM, r2: RM {
            !(self.rms[r1].phase == RMCommitted && self.rms[r2].phase == RMAborted)
        }
    }
}

model beam_process {
    type RM = { r1, r2 };
    init = TwoPhase::init;
    next = TwoPhase::next;
    invariants = [TwoPhase::consistent];
    symmetry = [RM];
}

model idempotent_fast {
    ..beam_process;
    mailbox = [Unordered, Ephemeral, Deduplicated];
}

model tcp_lossy {
    ..beam_process;
    mailbox = [Unordered, Ephemeral, RepeatsAllowed, Cap(3)];
    faults = [drop, duplicate];
    deadlock = false;
}

model volatile_crash {
    ..beam_process;
    mailbox = [Unordered, Ephemeral, Deduplicated];
    faults = [crash];
    expect = invariant(TwoPhase::consistent);
}

model durable_object_crash {
    ..beam_process;
    mailbox = [Ordered, Durable, RepeatsAllowed, Cap(3)];
    faults = [crash];
    expect = invariant(TwoPhase::consistent);
}
"#;
    let path = write_temp_spock("two_phase", src);
    let out = Command::new(spock_bin()).args(["check", path.to_str().unwrap()]).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "spock check failed:\nstdout:\n{stdout}\nstderr:\n{stderr}");
    assert!(stdout.contains("5 passed, 0 failed"), "unexpected output:\n{stdout}");

    // Formatter round-trip must be idempotent.
    let fmt1 = Command::new(spock_bin()).args(["fmt", path.to_str().unwrap()]).output().unwrap();
    assert!(fmt1.status.success(), "spock fmt failed: {}", String::from_utf8_lossy(&fmt1.stderr));
    let fmt2 = Command::new(spock_bin())
        .args(["fmt", "--check", path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        fmt2.status.success(),
        "spock fmt --check not idempotent: {}",
        String::from_utf8_lossy(&fmt2.stderr)
    );
}

#[test]
fn mailbox_axes_ordered_repeats_selective_durable() {
    // 1. RepeatsAllowed (default) vs Deduplicated:
    //    Sender sends Tick(1) three times; receiver counts delivered ticks.
    //    Under RepeatsAllowed (default), count reaches 3 (so `count < 3` is violated).
    //    Under Deduplicated + Ordered, if receiver hasn't drained yet, duplicates collapse!
    let repeats_src = r#"struct SenderState { sent: 0..=3 }
struct RecvState { count: 0..=3 }

actor Sender(SenderState) {
    init() { SenderState { sent: 0 } }
    done(self) { self.sent == 3 }
    loop(self) {
        send(recv, Tick(1));
        SenderState { sent: self.sent + 1 }
    }
}

actor Receiver(RecvState) {
    init() { RecvState { count: 0 } }
    done(self) { self.count == 3 }
    loop(self) {
        receive {
            Tick(n: 0..=1) => RecvState { count: self.count + n },
        }
    }
}

struct PingSys {
    sender: Sender,
    recv: Receiver,
}

impl PingSys {
    fn under_three(self) -> Bool { self.recv.count < 3 }
}

// Default: Ordered, RepeatsAllowed, Ephemeral -> all 3 identical Tick(1) messages are delivered!
model default_repeats {
    init = PingSys::init;
    next = PingSys::next;
    invariants = [PingSys::under_three];
    expect = invariant(PingSys::under_three);
}
"#;
    let p_rep = write_temp_spock("repeats", repeats_src);
    let out = Command::new(spock_bin()).args(["check", p_rep.to_str().unwrap()]).output().unwrap();
    assert!(
        out.status.success(),
        "repeats test failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    // 2. Ordered vs Unordered vs Selective:
    //    Sender queues Low(1), then High(2). Receiver selectively pulls High before Low.
    //    - Under Ordered (default FIFO): receiver blocks on Low(1) -> deadlock!
    //    - Under Selective: receiver pulls High(2) first, then Low(1) -> ok!
    //    - Under Unordered: receiver can also pull High(2) first -> ok!
    let selective_src = r#"struct ProdState { step: 0..=2 }
struct ConsState { got_high: Bool, got_low: Bool }

actor Producer(ProdState) {
    init() { ProdState { step: 0 } }
    done(self) { self.step == 2 }
    loop(self) {
        if self.step == 0 {
            send(cons, Low(1));
            ProdState { step: 1 }
        } else {
            send(cons, High(2));
            ProdState { step: 2 }
        }
    }
}

actor Consumer(ConsState) {
    init() { ConsState { got_high: false, got_low: false } }
    done(self) { self.got_high && self.got_low }
    loop(self) {
        if !self.got_high {
            receive {
                High(_v: 0..=2) => ConsState { ..self, got_high: true },
            }
        } else {
            receive {
                Low(_v: 0..=2) => ConsState { ..self, got_low: true },
            }
        }
    }
}

struct PrioritySys {
    prod: Producer,
    cons: Consumer,
}

// FIFO head-of-line blocks on Low(1) while waiting for High(2) -> deadlock!
model fifo_blocks {
    init = PrioritySys::init;
    next = PrioritySys::next;
    expect = deadlock;
}

// Selective receive skips Low(1) to match High(2), then processes Low(1) -> ok!
model selective_ok {
    init = PrioritySys::init;
    next = PrioritySys::next;
    mailbox = [Selective, Ephemeral, RepeatsAllowed];
}
"#;
    let p_sel = write_temp_spock("selective", selective_src);
    let out = Command::new(spock_bin()).args(["check", p_sel.to_str().unwrap()]).output().unwrap();
    assert!(
        out.status.success(),
        "selective test failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    // 3. Ephemeral vs Durable on crash (FIFO Ordered + Cap(2)):
    //    Client sends Msg(1) then Msg(2) in strict FIFO order.
    //    Worker records `got1` on Msg(1) and `got2` on Msg(2).
    //    - Under Ephemeral + crash: crashing Worker wipes its inbox, so a restarted Worker can
    //      never receive Msg(2) without having received Msg(1) first -> `in_order` holds!
    //    - Under Durable + crash: Worker consumes Msg(1), crashes while Msg(2) is still queued
    //      in the durable mailbox, restarts with `got1 == false`, and receives Msg(2) ->
    //      `in_order` is violated!
    let durable_src = r#"struct ClientState { sent: Bool }
struct WorkerState { got1: Bool, got2: Bool }

actor Client(ClientState) {
    init() { ClientState { sent: false } }
    done(self) { self.sent }
    loop(self) {
        send(worker, One);
        send(worker, Two);
        ClientState { sent: true }
    }
}

actor Worker(WorkerState) {
    init() { WorkerState { got1: false, got2: false } }
    done(self) { self.got1 && self.got2 }
    loop(self) {
        receive {
            One => WorkerState { ..self, got1: true },
            Two => WorkerState { ..self, got2: true },
        }
    }
}

struct JobSys {
    client: Client,
    worker: Worker,
}

impl JobSys {
    fn in_order(self) -> Bool {
        !(self.worker.got2 && !self.worker.got1)
    }
}

// Ephemeral inbox: crash wipes pending Two, so restarted Worker never observes Two without One.
model ephemeral_crash_in_order {
    init = JobSys::init;
    next = JobSys::next;
    mailbox = [Ordered, Ephemeral, RepeatsAllowed, Cap(2)];
    faults = [crash];
    invariants = [JobSys::in_order];
    deadlock = false;
}

// Durable inbox (Cloudflare DO): pending Two survives crash, so restarted Worker receives Two first!
model durable_crash_observes_queued_two {
    init = JobSys::init;
    next = JobSys::next;
    mailbox = [Ordered, Durable, RepeatsAllowed, Cap(2)];
    faults = [crash];
    invariants = [JobSys::in_order];
    deadlock = false;
    expect = invariant(JobSys::in_order);
}
"#;
    let p_dur = write_temp_spock("durable", durable_src);
    let out = Command::new(spock_bin()).args(["check", p_dur.to_str().unwrap()]).output().unwrap();
    assert!(
        out.status.success(),
        "durable test failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn structural_message_type_errors_are_reported() {
    let bad_msg_src = r#"struct S { x: 0..=1 }
actor A(S) {
    init() { S { x: 0 } }
    loop(self) {
        send(b, UnknownMsg);
        self
    }
}
actor B(S) {
    init() { S { x: 0 } }
    loop(self) {
        receive {
            Known => S { x: 1 },
        }
    }
}
struct Sys { a: A, b: B }
model m { init = Sys::init; next = Sys::next; }
"#;
    let p = write_temp_spock("bad_msg", bad_msg_src);
    let out = Command::new(spock_bin()).args(["check", p.to_str().unwrap()]).output().unwrap();
    assert!(!out.status.success());
    let combined =
        format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(
        combined.contains("does not handle message `UnknownMsg`") && combined.contains("Known"),
        "expected structural message error, got:\n{combined}"
    );
}
