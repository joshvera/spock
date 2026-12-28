//! What a system owes when a test gives it no input (F0010): `Session::owes`, and the marks a
//! wait on a copy of the system rewinds to.

use spock_engine::trace::{Holds, Last, Options, Outcome, Owes, Session};
use spock_ir::Program;

/// A queue with one worker: `enqueue` is the test's, the rest the worker's own.
const JOBS: &str = r#"
type Job;
struct Jobs { queue: Set<Job>, running: Option<Job>, done: Set<Job> }
impl Jobs {
    action init() -> Jobs { Jobs { queue: {}, running: None, done: {} } }
    action enqueue(self, j: Job) -> Jobs {
        require !(j in self.queue) && !(j in self.done) && self.running != Some(j);
        Jobs { ..self, queue: self.queue | {j} }
    }
    action start(self) -> Jobs {
        require self.running == None && !self.queue.is_empty();
        let j = choose j: Job { j in self.queue };
        Jobs { ..self, queue: self.queue - {j}, running: Some(j) }
    }
    action finish(self) -> Jobs {
        require let Some(j) = self.running;
        Jobs { ..self, running: None, done: self.done | {j} }
    }
    action finish_of(self, j: Job) -> Jobs {
        require self.running == Some(j);
        Jobs { ..self, running: None, done: self.done | {j} }
    }
    action work(self) -> Jobs { any { self.start(), self.finish() } }
    action next(self) -> Jobs { any { any j: Job { self.enqueue(j) }, self.work() } }
}
model jobs {
    type Job = {a, b};
    init = Jobs::init;
    next = Jobs::next;
    inputs = [Jobs::enqueue];
    fairness = [weakly_fair(fn(s: Jobs) { s.work() })];
    deadlock = false;
}
model no_inputs { ..jobs; inputs = []; }
model mixed { ..jobs; fairness = [weakly_fair(fn(s: Jobs) { s.next() })]; }
model inputs_fair { ..jobs; fairness = [all j: Job { weakly_fair(fn(s: Jobs) { s.enqueue(j) }) }]; }
model strong { ..jobs; fairness = [strongly_fair(fn(s: Jobs) { s.work() })]; }
model each { ..jobs; fairness = [all j: Job { weakly_fair(fn(s: Jobs) { s.finish_of(j) }) }]; }
"#;

/// A request crosses a network to a server: `request` is the test's, `deliver` the network's
/// (hidden, and fair: the network eventually delivers), `reply` the server's own.
const RPC: &str = r#"
struct Rpc { sent: Bool, arrived: Bool, replied: Bool }
impl Rpc {
    action init() -> Rpc { Rpc { sent: false, arrived: false, replied: false } }
    action request(self) -> Rpc { require !self.sent; Rpc { ..self, sent: true } }
    action deliver(self) -> Rpc {
        require self.sent && !self.arrived;
        Rpc { ..self, arrived: true }
    }
    action reply(self) -> Rpc {
        require self.arrived && !self.replied;
        Rpc { ..self, replied: true }
    }
    action next(self) -> Rpc { any { self.request(), self.deliver(), self.reply() } }
}
model rpc {
    init = Rpc::init;
    next = Rpc::next;
    hidden = [Rpc::deliver];
    inputs = [Rpc::request];
    fairness = [weakly_fair(fn(s: Rpc) { s.deliver() }), weakly_fair(fn(s: Rpc) { s.reply() })];
    deadlock = false;
}
// The delivery is the server's own internal step (a queue inside it), not the network's.
model internal { ..rpc; environment = []; }
"#;

fn load(spec: &str, model: &str) -> Program {
    spock_types::load("owes.spock", spec, Some(model)).expect("the spec")
}

fn session(program: &Program) -> Session {
    Session::open(program, &Options::default()).expect("a session")
}

fn push(session: &mut Session, program: &Program, line: &str) {
    let number = session.matched() as u32 + 1;
    let event = spock_types::trace_line(program, line, number, number == 1).expect("a line");
    session.push(&event).unwrap_or_else(|r| panic!("{line}: {:?}", r.outcome));
}

fn owes(session: &mut Session) -> Owes {
    session.owes(Last::Line).unwrap_or_else(|o| panic!("{o:?}"))
}

fn names(owes: &Owes) -> Vec<&str> {
    owes.obligations.iter().map(|o| o.action.as_str()).collect()
}

const IDLE: &str = r#"{"action":null,"args":[],"state":{"queue":[],"running":null,"done":[]}}"#;
const QUEUED: &str =
    r#"{"action":"Jobs::enqueue","args":["a"],"state":{"queue":["a"],"running":null,"done":[]}}"#;
const RUNNING: &str =
    r#"{"action":"Jobs::start","args":[],"state":{"queue":[],"running":"a","done":[]}}"#;
const DONE: &str =
    r#"{"action":"Jobs::finish","args":[],"state":{"queue":[],"running":null,"done":["a"]}}"#;

#[test]
fn a_worker_owes_a_step_while_work_is_queued_or_running() {
    let program = load(JOBS, "jobs");
    let mut s = session(&program);
    push(&mut s, &program, IDLE);
    let idle = owes(&mut s);
    assert_eq!((idle.holds, idle.owing, idle.candidates), (Holds::None, 0, 1));
    assert!(idle.obligations.is_empty());
    for line in [QUEUED, RUNNING] {
        push(&mut s, &program, line);
        let owed = owes(&mut s);
        assert_eq!(owed.holds, Holds::All, "after {line}");
        assert_eq!(names(&owed), ["Jobs::work"], "after {line}");
    }
    push(&mut s, &program, DONE);
    assert_eq!(owes(&mut s).holds, Holds::None);
}

#[test]
fn a_rewind_forgets_the_lines_since_its_mark() {
    let program = load(JOBS, "jobs");
    let mut s = session(&program);
    push(&mut s, &program, IDLE);
    push(&mut s, &program, QUEUED);
    let mark = s.mark();
    push(&mut s, &program, RUNNING);
    push(&mut s, &program, DONE);
    assert_eq!(owes(&mut s).holds, Holds::None);
    s.rewind(mark);
    assert_eq!(s.matched(), 2);
    assert_eq!(owes(&mut s).holds, Holds::All);
    // The run goes on from the mark as if the branch never happened.
    push(&mut s, &program, RUNNING);
    assert_eq!(s.matched(), 3);
}

#[test]
fn owes_needs_inputs_and_unmixed_fairness() {
    let error = |model: &str| {
        let program = load(JOBS, model);
        let mut s = session(&program);
        push(&mut s, &program, IDLE);
        match s.owes(Last::Line) {
            Err(Outcome::Error { message, .. }) => message,
            other => panic!("{model}: {other:?}"),
        }
    };
    // `inputs = []` says the test gives nothing: every step is the system's own, so it may be
    // asked; a model that says nothing can't be.
    let program = load(JOBS, "no_inputs");
    let mut s = session(&program);
    push(&mut s, &program, IDLE);
    assert_eq!(owes(&mut s).holds, Holds::None);
    let mut plain = load(JOBS, "jobs");
    plain.model.inputs = None;
    let mut s = session(&plain);
    push(&mut s, &plain, IDLE);
    assert!(
        matches!(s.owes(Last::Line), Err(Outcome::Error { message, .. }) if message.contains("no `inputs`"))
    );
    assert!(error("mixed").contains("split it"), "{}", error("mixed"));
    // A fairness of the test's own inputs is assumed, not owed.
    let program = load(JOBS, "inputs_fair");
    let mut s = session(&program);
    push(&mut s, &program, IDLE);
    assert_eq!(owes(&mut s).holds, Holds::None);
}

#[test]
fn the_environments_fairness_is_not_the_systems() {
    let sent = r#"{"action":"Rpc::request","args":[],"state":{"sent":true,"arrived":false,"replied":false}}"#;
    let init =
        r#"{"action":null,"args":[],"state":{"sent":false,"arrived":false,"replied":false}}"#;
    // The network still holds the request in one candidate state and has delivered it in the
    // other: the server owes a reply only in the second.
    let program = load(RPC, "rpc");
    let mut s = session(&program);
    push(&mut s, &program, init);
    push(&mut s, &program, sent);
    let owed = owes(&mut s);
    assert_eq!((owed.holds, owed.owing, owed.candidates), (Holds::Some, 1, 2));
    assert_eq!(names(&owed), ["Rpc::reply"]);
    // When the delivery is the server's own, it owes it.
    let program = load(RPC, "internal");
    let mut s = session(&program);
    push(&mut s, &program, init);
    push(&mut s, &program, sent);
    let owed = owes(&mut s);
    assert_eq!((owed.holds, owed.owing, owed.candidates), (Holds::All, 2, 2));
    assert_eq!(names(&owed), ["Rpc::deliver", "Rpc::reply"]);
}

/// Small models where the environment moves while the system stays put (F0010 review).
const MOVES: &str = r#"
struct S { on: Bool, x: Bool, n: Int, done: Bool }
impl S {
    action init() -> S { S { on: false, x: false, n: 0, done: false } }
    action go(self) -> S { require !self.on; S { ..self, on: true } }
    // The system's `tick` and the environment's `flip` are the same transition.
    action tick(self) -> S { require self.on; S { ..self, x: !self.x } }
    action flip(self) -> S { require self.on; S { ..self, x: !self.x } }
    // The environment drifts `n` up to 2; the system's `act` is enabled while n < 2.
    action drift(self) -> S { require self.on && self.n < 2; S { ..self, n: self.n + 1 } }
    action act(self) -> S { require self.on && self.n < 2 && !self.done; S { ..self, done: true } }
    // `poke` is the test's, and the only way `a` happens.
    action a(self) -> S { require !self.done; S { ..self, done: true } }
    action poke(self) -> S { self.a() }
    action step(self) -> S { self.poke() }
    action next(self) -> S { any { self.go(), self.tick(), self.flip(), self.drift(), self.act() } }
}
model flip {
    init = S::init;
    next = S::next;
    hidden = [S::flip, S::drift];
    inputs = [S::go];
    fairness = [weakly_fair(fn(s: S) { s.tick() })];
    deadlock = false;
}
model chain { ..flip; fairness = [weakly_fair(fn(s: S) { s.act() })]; }
// The environment flips `x` forever, which is no step of `act`.
model spin { ..flip; hidden = [S::flip]; fairness = [weakly_fair(fn(s: S) { s.act() })]; }
model chain_internal { ..chain; environment = []; }
model wrapped {
    init = S::init;
    next = S::step;
    inputs = [S::poke];
    fairness = [weakly_fair(fn(s: S) { s.a() })];
    deadlock = false;
}
"#;

const S_INIT: &str =
    r#"{"action":null,"args":[],"state":{"on":false,"x":false,"n":0,"done":false}}"#;
const S_GO: &str =
    r#"{"action":"S::go","args":[],"state":{"on":true,"x":false,"n":0,"done":false}}"#;

fn after_go(model: &str) -> Owes {
    let program = load(MOVES, model);
    let mut s = session(&program);
    push(&mut s, &program, S_INIT);
    push(&mut s, &program, S_GO);
    owes(&mut s)
}

#[test]
fn an_environment_step_that_is_a_fair_step_meets_its_fairness() {
    // `flip` forever is a `tick` step forever: WF(tick) holds while the system stays put.
    assert_eq!(after_go("flip").holds, Holds::None);
    // A cycle of the environment's that takes no step of `act` leaves it owed.
    let owed = after_go("spin");
    assert_eq!((owed.holds, owed.candidates), (Holds::All, 2));
    assert_eq!(names(&owed), ["S::act"]);
}

#[test]
fn an_environment_chain_to_a_free_state_frees_the_system() {
    // The environment may drift to n = 2, where `act` is disabled: staying put is fair.
    let owed = after_go("chain");
    assert_eq!((owed.holds, owed.owing), (Holds::None, 0));
    // When the drift is the system's own, it is no excuse: the states it hasn't drifted to
    // n = 2 in owe `act`, and the run can't tell which it is in.
    let owed = after_go("chain_internal");
    assert_eq!(owed.holds, Holds::Some);
    assert_eq!(names(&owed), ["S::act"]);
}

#[test]
fn a_fairness_only_an_input_takes_is_not_owed() {
    let program = load(MOVES, "wrapped");
    let mut s = session(&program);
    push(&mut s, &program, S_INIT);
    assert_eq!(owes(&mut s).holds, Holds::None);
}

#[test]
fn strong_fairness_and_binders_are_owed_too() {
    let program = load(JOBS, "strong");
    let mut s = session(&program);
    push(&mut s, &program, IDLE);
    push(&mut s, &program, QUEUED);
    assert_eq!(owes(&mut s).holds, Holds::All);
    // One obligation per binder value; only the running job's is owed.
    let program = load(JOBS, "each");
    let mut s = session(&program);
    push(&mut s, &program, IDLE);
    push(&mut s, &program, QUEUED);
    assert_eq!(owes(&mut s).holds, Holds::None);
    push(&mut s, &program, RUNNING);
    let owed = owes(&mut s);
    assert_eq!(owed.holds, Holds::All);
    assert_eq!(owed.obligations.len(), 1);
    assert_eq!(owed.obligations[0].args.len(), 1);
}

/// A request the network may lose (`lose`, the environment's) or the server may take in
/// (`deliver`, hidden, the server's own, with no fairness), then answer (`reply`, fair). The
/// log shows `arrived` but not `lost`.
const LOSSY: &str = r#"
struct Rpc { sent: Bool, lost: Bool, arrived: Bool, replied: Bool }
impl Rpc {
    action init() -> Rpc { Rpc { sent: false, lost: false, arrived: false, replied: false } }
    action request(self) -> Rpc { require !self.sent; Rpc { ..self, sent: true } }
    action lose(self) -> Rpc {
        require self.sent && !self.lost && !self.arrived;
        Rpc { ..self, lost: true }
    }
    action deliver(self) -> Rpc {
        require self.sent && !self.lost && !self.arrived;
        Rpc { ..self, arrived: true }
    }
    action reply(self) -> Rpc {
        require self.arrived && !self.replied;
        Rpc { ..self, replied: true }
    }
    action next(self) -> Rpc {
        any { self.request(), self.lose(), self.deliver(), self.reply() }
    }
}
model lossy {
    init = Rpc::init;
    next = Rpc::next;
    hidden = [Rpc::lose, Rpc::deliver];
    environment = [Rpc::lose];
    inputs = [Rpc::request];
    fairness = [weakly_fair(fn(s: Rpc) { s.reply() })];
    deadlock = false;
}
"#;

/// After a line that saw the system idle, its own hidden steps don't run again: the server
/// that the line saw with nothing arrived owes nothing, whether the request is in flight or
/// lost. After a line that may be followed by its unseen steps, it may have taken the request
/// in, and that state owes a reply.
#[test]
fn an_idle_line_stops_the_systems_hidden_steps() {
    let program = load(LOSSY, "lossy");
    let lines = [
        r#"{"action":"Rpc::init","args":[],"state":{"sent":false,"arrived":false,"replied":false}}"#,
        r#"{"action":"Rpc::request","args":[],"state":{"sent":true,"arrived":false,"replied":false}}"#,
        r#"{"action":null,"args":[],"state":{"sent":true,"arrived":false,"replied":false}}"#,
    ];
    let mut s = session(&program);
    for line in lines {
        push(&mut s, &program, line);
    }
    let idle = s.owes(Last::Idle).unwrap_or_else(|o| panic!("{o:?}"));
    assert_eq!((idle.holds, idle.owing, idle.candidates), (Holds::None, 0, 2), "{idle:?}");
    let line = owes(&mut s);
    assert_eq!((line.holds, line.owing, line.candidates), (Holds::Some, 1, 3), "{line:?}");
    assert_eq!(names(&line), ["Rpc::reply"]);
}

/// `{"owes": "idle"}` after a named line would skip the hidden steps the system may have taken
/// after it: refused.
#[test]
fn idle_is_refused_after_a_named_line() {
    let program = load(LOSSY, "lossy");
    let mut s = session(&program);
    push(
        &mut s,
        &program,
        r#"{"action":"Rpc::init","args":[],"state":{"sent":false,"arrived":false,"replied":false}}"#,
    );
    push(
        &mut s,
        &program,
        r#"{"action":"Rpc::request","args":[],"state":{"sent":true,"arrived":false,"replied":false}}"#,
    );
    let refused = s.owes(Last::Idle);
    assert!(
        matches!(&refused, Err(Outcome::Error { message, .. }) if message.contains("unnamed")),
        "{refused:?}"
    );
}

/// A counter the environment may keep raising, past the search's budget, while the system owes
/// `work`: undecided, so `some`, never `none` (nor `all`).
const COUNTER: &str = r#"
struct C { n: 0..=10200, worked: Bool }
impl C {
    action init() -> C { C { n: 0, worked: false } }
    action poke(self) -> C { self }
    action tick(self) -> C { require self.n < 10200; C { ..self, n: self.n + 1 } }
    action work(self) -> C { require !self.worked; C { ..self, worked: true } }
    action next(self) -> C { any { self.poke(), self.tick(), self.work() } }
}
model counter {
    init = C::init;
    next = C::next;
    hidden = [C::tick];
    environment = [C::tick];
    inputs = [C::poke];
    fairness = [weakly_fair(fn(s: C) { s.work() })];
    deadlock = false;
}
"#;

#[test]
fn past_the_budget_a_state_is_undecided() {
    let program = load(COUNTER, "counter");
    let mut s = session(&program);
    push(&mut s, &program, r#"{"action":"C::init","args":[],"state":{"n":0,"worked":false}}"#);
    push(&mut s, &program, r#"{"action":null,"args":[],"state":{"n":0,"worked":false}}"#);
    let o = s.owes(Last::Idle).unwrap_or_else(|o| panic!("{o:?}"));
    assert_eq!((o.holds, o.owing, o.undecided, o.candidates), (Holds::Some, 0, 1, 1), "{o:?}");
}
