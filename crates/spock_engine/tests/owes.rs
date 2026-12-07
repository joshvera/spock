//! What a system owes when a test gives it no input (F0009): `Session::owes`, and the marks a
//! wait on a copy of the system rewinds to.

use spock_engine::trace::{Holds, Options, Outcome, Owes, Session};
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
    action work(self) -> Jobs { any { self.start(), self.finish() } }
    action next(self) -> Jobs { any { any j: Job { self.enqueue(j) }, self.work() } }
}
model jobs {
    type Job = {a, b};
    init = Jobs::init;
    next = Jobs::next;
    driven = [Jobs::enqueue];
    fairness = [weakly_fair(|s: Jobs| s.work())];
    deadlock = false;
}
model unsaid { ..jobs; driven = []; }
model mixed { ..jobs; fairness = [weakly_fair(|s: Jobs| s.next())]; }
model inputs_fair { ..jobs; fairness = [all j: Job { weakly_fair(|s: Jobs| s.enqueue(j)) }]; }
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
    driven = [Rpc::request];
    fairness = [weakly_fair(|s: Rpc| s.deliver()), weakly_fair(|s: Rpc| s.reply())];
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
    session.owes().unwrap_or_else(|o| panic!("{o:?}"))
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
fn owes_needs_driven_and_unmixed_fairness() {
    let error = |model: &str| {
        let program = load(JOBS, model);
        let mut s = session(&program);
        push(&mut s, &program, IDLE);
        match s.owes() {
            Err(Outcome::Error { message, .. }) => message,
            other => panic!("{model}: {other:?}"),
        }
    };
    // `driven = []` says the test gives nothing: every step is the system's own, so it may be
    // asked; a model that says nothing can't be.
    let program = load(JOBS, "unsaid");
    let mut s = session(&program);
    push(&mut s, &program, IDLE);
    assert_eq!(owes(&mut s).holds, Holds::None);
    let mut plain = load(JOBS, "jobs");
    plain.model.driven = None;
    let mut s = session(&plain);
    push(&mut s, &plain, IDLE);
    assert!(
        matches!(s.owes(), Err(Outcome::Error { message, .. }) if message.contains("no `driven`"))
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
