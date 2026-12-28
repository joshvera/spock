//! Symmetry (RFD0007): a state and its renamings count once, as TLC's `SYMMETRY` counts
//! them. Each model's counts are worked out by hand: its full state graph, and the classes
//! of states that a renaming of the permuted atoms takes to each other (the orbits).

mod common;

use spock_engine::{Outcome, Report, Value};
use spock_ir::Program;

use common::{check_both, load};

/// `body` with the model `m`, whose settings are `model`.
fn spec(body: &str, model: &str) -> Program {
    load(&format!("{body}\nmodel m {{ {model} }}"), "m")
}

fn counts(report: &Report) -> (u64, u32) {
    assert_eq!(report.outcome, Outcome::Ok, "{:?}", report.outcome);
    (report.distinct, report.depth)
}

/// Three processes, each idle, waiting or critical, with at most one critical: a map field
/// with a slot per process, so a renaming moves slots.
const MUTEX: &str = "type Proc;
    type Pc = | Idle | Waiting | Critical
    struct State { pc: Map<Proc, Pc> }
    impl State {
        action init() -> State { State { pc: { p -> Idle for p: Proc } } }
        action wait(self, p: Proc) -> State {
            require self.pc[p] == Idle;
            Self { ..self, pc: self.pc.update(p, Waiting) }
        }
        action enter(self, p: Proc) -> State {
            require self.pc[p] == Waiting && all q: Proc { self.pc[q] != Critical };
            Self { ..self, pc: self.pc.update(p, Critical) }
        }
        action leave(self, p: Proc) -> State {
            require self.pc[p] == Critical;
            Self { ..self, pc: self.pc.update(p, Idle) }
        }
        action next(self) -> State {
            any p: Proc { any { self.wait(p), self.enter(p), self.leave(p) } }
        }
        fn nobody_critical(self) -> Bool { all p: Proc { self.pc[p] != Critical } }
    }";

#[test]
fn renamed_states_count_once_in_a_map_with_a_slot_per_key() {
    // 3^3 = 27 assignments, less the 7 with two or more critical: 20 states. Up to renaming,
    // a state is how many processes are idle, waiting and critical: 4 with none critical
    // and 3 with one, 7 classes. The last reached is one critical and two waiting, at the
    // fifth level.
    let model = "type Proc = {a, b, c}; init = State::init; next = State::next;";
    assert_eq!(counts(&check_both(&spec(MUTEX, model))), (20, 5));
    let symmetric = format!("{model} symmetry = [Proc];");
    assert_eq!(counts(&check_both(&spec(MUTEX, &symmetric))), (7, 5));
}

#[test]
fn a_violation_under_symmetry_has_a_real_shortest_trace() {
    let model = "type Proc = {a, b, c}; init = State::init; next = State::next;
        invariants = [State::nobody_critical]; symmetry = [Proc];";
    let program = spec(MUTEX, model);
    let report = check_both(&program);
    let Outcome::InvariantViolated { name, trace } = &report.outcome else {
        panic!("not a violation: {:?}", report.outcome)
    };
    assert_eq!(name, "State::nobody_critical");
    // The first state found of each class is kept, so a waits, then a enters: a behavior.
    let steps: Vec<(String, Vec<Value>)> = trace
        .iter()
        .skip(1)
        .map(|s| {
            let action = s.action.expect("a step").index();
            (program.actions[action].name.clone(), s.args.clone())
        })
        .collect();
    let a = |name: &str| (name.to_owned(), vec![Value::Atom(spock_ir::TypeId(0), 0)]);
    assert_eq!(steps, [a("State::wait"), a("State::enter")]);
    // Idle, a's class waiting (1), then critical, before which level 2 found a's class.
    assert_eq!((report.distinct, report.depth), (3, 3));
}

#[test]
fn renamed_sets_and_constructors_are_sorted_again() {
    // waiting is a set, and holder a constructor with an atom inside. With no holder, any
    // subset of three waits: 8 states; with a holder, the other two may wait: 3 * 4 = 12.
    // Up to renaming: 4 sizes of waiting without a holder, 3 with one.
    let body = "type Proc;
        struct State { waiting: Set<Proc>, holder: Option<Proc> }
        impl State {
            action init() -> State { State { waiting: {}, holder: None } }
            action request(self, p: Proc) -> State {
                require !(p in self.waiting) && self.holder != Some(p);
                Self { ..self, waiting: self.waiting | {p} }
            }
            action grant(self, p: Proc) -> State {
                require self.holder == None && p in self.waiting;
                State { waiting: self.waiting - {p}, holder: Some(p) }
            }
            action release(self) -> State {
                require self.holder != None;
                Self { ..self, holder: None }
            }
            action next(self) -> State {
                any { any p: Proc { any { self.request(p), self.grant(p) } }, self.release() }
            }
        }";
    let model = "type Proc = {a, b, c}; init = State::init; next = State::next;";
    assert_eq!(counts(&check_both(&spec(body, model))), (20, 5));
    let symmetric = format!("{model} symmetry = [Proc];");
    assert_eq!(counts(&check_both(&spec(body, &symmetric))), (7, 5));
}

#[test]
fn two_types_are_permuted_together() {
    // Each of three processes votes once, for one of two values: 3^3 = 27 states. Up to
    // renaming both, a state is a multiset of three of none, x and y (10), with x and y
    // swappable: (10 + 2) / 2 = 6, the 2 being the multisets with as many x as y.
    let body = "type Proc;
        type Val;
        struct State { vote: Map<Proc, Option<Val>> }
        impl State {
            action init() -> State { State { vote: { p -> None for p: Proc } } }
            action cast(self, p: Proc, v: Val) -> State {
                require self.vote[p] == None;
                Self { ..self, vote: self.vote.update(p, Some(v)) }
            }
            action next(self) -> State { any p: Proc { any v: Val { self.cast(p, v) } } }
        }";
    let model = "type Proc = {a, b, c}; type Val = {x, y}; init = State::init;
        next = State::next; deadlock = false;";
    assert_eq!(counts(&check_both(&spec(body, model))), (27, 4));
    let one = format!("{model} symmetry = [Proc];");
    // Renaming processes only: a multiset of three of none, x and y: 10.
    assert_eq!(counts(&check_both(&spec(body, &one))), (10, 4));
    let both = format!("{model} symmetry = [Proc, Val];");
    assert_eq!(counts(&check_both(&spec(body, &both))), (6, 4));
}

#[test]
fn keys_that_are_tuples_of_atoms_move_together() {
    // Directed graphs without loops on three nodes: 2^6 = 64. Up to renaming the nodes,
    // there are 16 (OEIS A000273). Each step adds an edge, so the levels are 0 to 6 edges.
    let body = "type Node;
        struct State { edge: Map<(Node, Node), Bool> }
        impl State {
            action init() -> State { State { edge: { e -> false for e: (Node, Node) } } }
            action add(self, from: Node, to: Node) -> State {
                require from != to && !self.edge[(from, to)];
                Self { ..self, edge: self.edge.update((from, to), true) }
            }
            action next(self) -> State { any f: Node { any t: Node { self.add(f, t) } } }
        }";
    let model = "type Node = {a, b, c}; init = State::init; next = State::next;
        deadlock = false;";
    assert_eq!(counts(&check_both(&spec(body, model))), (64, 7));
    let symmetric = format!("{model} symmetry = [Node];");
    assert_eq!(counts(&check_both(&spec(body, &symmetric))), (16, 7));
}

#[test]
fn sequences_keep_their_order_when_renamed() {
    // Logs of up to two processes: 1 + 3 + 9 = 13. Up to renaming: the empty log, one
    // process, and two that are the same or not: 4.
    let body = "type Proc;
        struct State { log: Seq<Proc> }
        impl State {
            action init() -> State { State { log: [] } }
            action append(self, p: Proc) -> State {
                require self.log.len() < 2;
                Self { ..self, log: self.log.push(p) }
            }
            action next(self) -> State { any p: Proc { self.append(p) } }
        }";
    let model = "type Proc = {a, b, c}; init = State::init; next = State::next;
        deadlock = false;";
    assert_eq!(counts(&check_both(&spec(body, model))), (13, 3));
    let symmetric = format!("{model} symmetry = [Proc];");
    assert_eq!(counts(&check_both(&spec(body, &symmetric))), (4, 3));
}

#[test]
fn a_constant_that_a_renaming_changes_is_an_error() {
    // LEADER is a: renaming a to b changes it.
    let body = format!(
        "const LEADER: Proc;
        {MUTEX}"
    );
    let model = "type Proc = {a, b, c}; const LEADER = a; init = State::init; next = State::next;
        symmetry = [Proc];";
    let report = check_both(&spec(&body, model));
    let Outcome::Error { message, span, .. } = &report.outcome else {
        panic!("not an error: {:?}", report.outcome)
    };
    assert_eq!(
        message,
        "symmetry over Proc, but the constant LEADER isn't the same when its atoms are renamed"
    );
    assert!(span.is_some());
    // The set of every process is the same under any renaming.
    let all = format!(
        "const EVERYONE: Set<Proc> = {{ p for p: Proc }};
        {MUTEX}"
    );
    let model = "type Proc = {a, b, c}; init = State::init; next = State::next;
        symmetry = [Proc];";
    assert_eq!(counts(&check_both(&spec(&all, model))), (7, 5));
}

#[test]
fn liveness_under_symmetry_is_an_error() {
    let body = format!(
        "{}
        fn someone_enters() -> Temporal {{ eventually(fn(s: State) {{ !s.nobody_critical() }}) }}
    }}",
        MUTEX.trim_end().strip_suffix('}').expect("the impl's brace")
    );
    let model = "type Proc = {a, b, c}; init = State::init; next = State::next;
        properties = [State::someone_enters]; symmetry = [Proc];";
    let report = check_both(&spec(&body, model));
    let Outcome::Error { message, .. } = &report.outcome else {
        panic!("not an error: {:?}", report.outcome)
    };
    assert!(message.contains("liveness under symmetry"), "{message}");
}

#[test]
fn a_false_assumption_comes_before_what_the_symmetry_refuses() {
    // LEADER is a, which renaming changes, and not every process is the leader. TLC checks
    // the assumptions and never the constants' symmetry, so it reports the assumption.
    let body = format!(
        "const LEADER: Proc;
        fn everyone_leads() -> Bool {{ all p: Proc {{ p == LEADER }} }}
        fn someone_leads() -> Bool {{ exists p: Proc {{ p == LEADER }} }}
        {}
        fn someone_enters() -> Temporal {{ eventually(fn(s: State) {{ !s.nobody_critical() }}) }}
    }}",
        MUTEX.trim_end().strip_suffix('}').expect("the impl's brace")
    );
    let model = "type Proc = {a, b, c}; const LEADER = a; init = State::init;
        next = State::next; symmetry = [Proc];";
    let violated = Outcome::AssumptionViolated { name: "everyone_leads".into() };
    let false_one = format!("{model} assumptions = [someone_leads, everyone_leads];");
    assert_eq!(check_both(&spec(&body, &false_one)).outcome, violated);
    // Under liveness too, which the engine refuses under a symmetry.
    let live = format!("{false_one} properties = [State::someone_enters];");
    assert_eq!(check_both(&spec(&body, &live)).outcome, violated);
    // When the assumptions hold, the constant is still an error.
    let true_one = format!("{model} assumptions = [someone_leads];");
    let report = check_both(&spec(&body, &true_one));
    let Outcome::Error { message, .. } = &report.outcome else {
        panic!("not an error: {:?}", report.outcome)
    };
    assert!(message.contains("the constant LEADER isn't the same"), "{message}");
}

#[test]
fn a_group_too_large_to_try_is_an_error() {
    // 10! renamings.
    let model = "type Proc = {a, b, c, d, e, f, g, h, i, j}; init = State::init;
        next = State::next; symmetry = [Proc];";
    let report = check_both(&spec(MUTEX, model));
    let Outcome::Error { message, .. } = &report.outcome else {
        panic!("not an error: {:?}", report.outcome)
    };
    assert!(message.contains("more than 362880 renamings"), "{message}");
}

/// A model that isn't symmetric, so which state of a class is explored decides what is
/// found. A thousand states lead to one class, whose state from the first of them, `n` 0,
/// is owned by the first process, and whose others are owned by the second. Only the first
/// process's state goes on, to `done`.
const CHOICE: &str = "type Proc;
    struct State { n: Int, owner: Option<Proc>, phase: Int }
    impl State {
        fn first() -> Proc { choose p: Proc { true } }
        fn second() -> Proc { choose p: Proc { p != State::first() } }
        fn owner_of(n: Int) -> Option<Proc> {
            if n == 0 { Some(State::first()) } else { Some(State::second()) }
        }
        action init() -> State { State { n: 0, owner: None, phase: 0 } }
        action spread(self) -> State {
            require self.phase == 0;
            let n = one_of(0..1000);
            State { n: n, owner: None, phase: 1 }
        }
        action meet(self) -> State {
            require self.phase == 1;
            State { n: 0, owner: State::owner_of(self.n), phase: 2 }
        }
        action finish(self) -> State {
            require self.phase == 2 && self.owner == Some(State::first());
            Self { ..self, phase: 3 }
        }
        action next(self) -> State { any { self.spread(), self.meet(), self.finish() } }
        // Each of these holds of one of the class's two states and not the other.
        fn not_second(self) -> Bool { self.owner != Some(State::second()) }
        fn not_first(self) -> Bool { self.owner != Some(State::first()) }
        // The initial states of the second model: the same meeting, from the start.
        action meet_at_once() -> State {
            let n = one_of(0..1000);
            State { n: 0, owner: State::owner_of(n), phase: 2 }
        }
        // The meeting from the start, then a thousand states of their own.
        action meet_then_spread() -> State {
            let n = one_of(0..2000);
            if n < 1000 {
                State { n: 0, owner: State::owner_of(n), phase: 2 }
            } else {
                State { n: n, owner: None, phase: 1 }
            }
        }
        // A property about the first state only, which the meeting fails.
        fn starts_before_the_meeting() -> Temporal { fn(s: State) { s.phase < 2 } }
    }";

/// Checks `program` with 1 to 12 workers, a few times each, so that workers race to find
/// the same class: every report must be the one-worker report.
fn check_racing(program: &Program) -> Report {
    use spock_engine::{Options, check};
    let options = |workers| Options {
        workers,
        progress: false,
        max_distinct: Some(100_000),
        ..Options::default()
    };
    let one = check(program, &options(1));
    let summary = |r: &Report| (r.distinct, r.generated, r.depth, r.outcome.clone());
    for workers in [2, 4, 8, 12] {
        for _ in 0..3 {
            assert_eq!(summary(&one), summary(&check(program, &options(workers))), "{workers}");
        }
    }
    one
}

#[test]
fn a_model_whose_choose_breaks_the_symmetry_is_refused() {
    // `first` and `second` pick among atoms that all match, by their names: the symmetric
    // evaluator refuses such a pick, and so does the check (RFD0007).
    let model = "type Proc = {a, b}; init = State::init; next = State::next;
        deadlock = false; symmetry = [Proc];";
    let report = check_racing(&spec(CHOICE, model));
    let Outcome::Error { message, .. } = &report.outcome else {
        panic!("not an error: {:?}", report.outcome)
    };
    assert!(message.contains("this `choose` has several matches"), "{message}");
    // Without symmetry, both states of the meeting count: 1 + 1000 + 2 + 1.
    let plain = "type Proc = {a, b}; init = State::init; next = State::next; deadlock = false;";
    assert_eq!(counts(&check_both(&spec(CHOICE, plain))), (1004, 4));
}

/// A thousand states each meet, owned by either process, in one state of one class: the
/// state kept for it is the one found first, from the first of the thousand, owned by the
/// first process, with any number of workers racing to store it.
const MEET: &str = "type Proc;
    struct State { n: Int, owner: Option<Proc>, phase: Int }
    impl State {
        action init() -> State { State { n: 0, owner: None, phase: 0 } }
        action spread(self) -> State {
            require self.phase == 0;
            let n = one_of(0..1000);
            State { n: n, owner: None, phase: 1 }
        }
        action meet(self) -> State {
            require self.phase == 1;
            let p = one_of({ q for q: Proc });
            State { n: 0, owner: Some(p), phase: 2 }
        }
        action next(self) -> State { any { self.spread(), self.meet() } }
        action meet_at_once() -> State {
            let n = one_of(0..1000);
            let p = one_of({ q for q: Proc });
            State { n: n, owner: Some(p), phase: 2 }
        }
        fn before_the_meeting(self) -> Bool { self.phase < 2 }
    }";

#[test]
fn the_state_kept_for_a_class_is_the_first_found() {
    let model = "type Proc = {a, b}; init = State::init; next = State::next;
        deadlock = false; symmetry = [Proc];";
    // 1 + 1000 + the meeting's one class.
    assert_eq!(counts(&check_racing(&spec(MEET, model))), (1002, 3));
    let fails = format!("{model} invariants = [State::before_the_meeting];");
    let report = check_racing(&spec(MEET, &fails));
    let Outcome::InvariantViolated { trace, .. } = &report.outcome else {
        panic!("not a violation: {:?}", report.outcome)
    };
    assert_eq!(trace.len(), 3);
    assert_eq!(trace[1].fields[0], Value::Int(0), "the first of the thousand, n = 0");
    assert!(owned_by_first(&trace[2].fields[1]), "{:?}", trace[2].fields[1]);
}

/// Whether `owner` is `Some` of the first atom.
fn owned_by_first(owner: &Value) -> bool {
    matches!(owner, Value::Ctor(_, _, payload) if matches!(payload.as_slice(), [Value::Atom(_, 0)]))
}

#[test]
fn the_initial_state_kept_for_a_class_is_the_first_found() {
    // Two thousand initial states, a class for each n, each kept as the first process's:
    // the first of them, n = 0, fails first.
    let model = "type Proc = {a, b}; init = State::meet_at_once; next = State::next;
        deadlock = false; symmetry = [Proc]; invariants = [State::before_the_meeting];";
    let report = check_racing(&spec(MEET, model));
    let Outcome::InvariantViolated { trace, .. } = &report.outcome else {
        panic!("not a violation: {:?}", report.outcome)
    };
    assert_eq!(trace.len(), 1);
    assert_eq!(trace[0].fields[0], Value::Int(0));
    assert!(owned_by_first(&trace[0].fields[1]), "{:?}", trace[0].fields[1]);
}

/// One process gets a slot in `m`; `holds` is the invariant. Only the slot that is there can
/// be read, so a quantifier or a choice that reads every slot errors in each state with a
/// slot, but one that stops at the first element that decides it errors only when the slot
/// isn't the least atom's: `{b -> 1}` and not `{a -> 1}`.
fn one_slot(holds: &str) -> String {
    format!(
        "type P;
        struct State {{ m: Map<P, Int> }}
        impl State {{
            action init() -> State {{ State {{ m: {{}} }} }}
            action put(self, p: P) -> State {{
                require self.m.len() == 0;
                Self {{ m: self.m.update(p, 1) }}
            }}
            action next(self) -> State {{ any p: P {{ self.put(p) }} }}
            action probe(self) -> State {{ any p: P {{ self.hit(p) }} }}
            action hit(self, p: P) -> State {{
                require self.m[p] == 1;
                self
            }}
            fn holds(self) -> Bool {{ self.m.len() == 0 || {holds} }}
        }}"
    )
}

#[test]
fn whether_a_state_errors_doesnt_depend_on_the_names_of_its_atoms() {
    // The plain model reaches `{b -> 1}`, where each of these errors as it reads `m[a]`. The
    // kept state of its class under the symmetry is `{a -> 1}`, whose `m[a]` is there: the
    // loop, run to its end, still errors at `m[b]`, as it must for the check to find the
    // error the plain model does (RFD0007, "The symmetric evaluator").
    for holds in [
        "!(all p: P { self.m[p] == 0 })",
        "exists p: P { self.m[p] == 1 }",
        "(choose p: P { self.m[p] == 1 }) in self.m.keys()",
        "enabled(self.probe())",
    ] {
        let model = "type P = {a, b}; init = State::init; next = State::next;
            invariants = [State::holds]; deadlock = false;";
        for model in [model.to_string(), format!("{model} symmetry = [P];")] {
            let report = check_both(&spec(&one_slot(holds), &model));
            let Outcome::Error { message, .. } = &report.outcome else {
                panic!("{holds} with {model}: not an error: {:?}", report.outcome)
            };
            assert!(message.contains("the key isn't in the map"), "{holds}: {message}");
        }
    }
}

/// Code whose answer depends on the names of a permuted type's atoms stops the check under
/// a symmetry, where the symmetric evaluator refuses it, and is checked as before without
/// one. Each of these holds at `{a -> 1}`, the state kept for the class under the
/// symmetry, and is violated at `{b -> 1}`, which the plain model reaches: before these were
/// refused, the symmetric check said ok.
#[test]
fn code_that_reads_the_order_of_atoms_stops_a_symmetric_check() {
    let model = "type P = {a, b}; init = State::init; next = State::next;
        invariants = [State::holds]; deadlock = false;";
    for (holds, refusal) in [
        ("(choose p: P { true }) in self.m.keys()", "this `choose` has several matches"),
        ("[p for p: P].head() in self.m.keys()", "a sequence comprehension can't range"),
    ] {
        let plain = check_both(&spec(&one_slot(holds), model));
        assert!(
            matches!(plain.outcome, Outcome::InvariantViolated { .. }),
            "{holds}: {:?}",
            plain.outcome
        );
        let report = check_both(&spec(&one_slot(holds), &format!("{model} symmetry = [P];")));
        let Outcome::Error { message, .. } = &report.outcome else {
            panic!("{holds}: not an error: {:?}", report.outcome)
        };
        assert!(message.contains(refusal), "{holds}: {message}");
    }
    // Over a set of atoms too, even where its order can't change the answer.
    let holds = "[p for p in self.m.keys()].len() == 1";
    let report = check_both(&spec(&one_slot(holds), &format!("{model} symmetry = [P];")));
    assert!(matches!(report.outcome, Outcome::Error { .. }), "{:?}", report.outcome);
}

/// A sum whose positive values add up past an `Int` stops a symmetric check whatever the
/// order of its terms: `{a -> MAX, b -> -1, c -> 1}` adds up in range in the atoms' order and
/// its renaming `{a -> MAX, b -> 1, c -> -1}` doesn't. Without a symmetry a sum is a running
/// total, as before.
#[test]
fn a_sum_that_can_overflow_in_some_order_stops_a_symmetric_check() {
    let body = "type P;
        const BIG: Int = 9223372036854775807;
        struct State { m: Map<P, Int> }
        impl State {
            action init() -> State { State { m: {} } }
            action put(self, p: P, q: P) -> State {
                require self.m.len() == 0 && p != q;
                Self { m: self.m.update(p, BIG).update(q, -1) }
            }
            action next(self) -> State { any p: P { any q: P { self.put(p, q) } } }
            fn holds(self) -> Bool {
                self.m.len() == 0
                    || (sum p: P { if p in self.m.keys() { self.m[p] } else { 1 } }) > 0
            }
        }";
    let model = "type P = {a, b, c}; init = State::init; next = State::next;
        invariants = [State::holds]; deadlock = false;";
    let plain = check_both(&spec(body, model));
    let Outcome::Error { message, .. } = &plain.outcome else {
        panic!("not an error: {:?}", plain.outcome)
    };
    assert!(message.contains("integer overflow"), "{message}");
    let report = check_both(&spec(body, &format!("{model} symmetry = [P];")));
    let Outcome::Error { message, .. } = &report.outcome else {
        panic!("not an error: {:?}", report.outcome)
    };
    assert!(message.contains("this sum's positive or negative values"), "{message}");
    // A sum in range in every order is a sum.
    let small = body.replace("9223372036854775807", "5");
    assert_eq!(check_both(&spec(&small, &format!("{model} symmetry = [P];"))).outcome, Outcome::Ok);
}

#[test]
fn singleton_symmetry_types_give_exact_same_counts_as_omitting_them() {
    let body = "type Replica;
        type Write;
        type Read;
        type Command = | Put(Write) | Get(Read);
        struct State {
            holder: Option<Replica>,
            pending: Seq<Command>,
        }
        impl State {
            action init() -> State {
                State {
                    holder: None,
                    pending: [Put(choose w: Write { true }), Get(choose r: Read { true })],
                }
            }
            action claim(self, r: Replica) -> State {
                require self.holder == None && self.pending.len() > 0;
                State { holder: Some(r), pending: self.pending.tail() }
            }
            action release(self) -> State {
                require self.holder != None;
                Self { ..self, holder: None }
            }
            action next(self) -> State {
                any { any r: Replica { self.claim(r) }, self.release() }
            }
        }";
    let base = "type Replica = {s1, s2, s3}; type Write = {w1}; type Read = {r1};
        init = State::init; next = State::next; deadlock = false;";
    let with_singletons = format!("{base} symmetry = [Replica, Write, Read];");
    let replica_only = format!("{base} symmetry = [Replica];");
    let only_singletons = format!("{base} symmetry = [Write, Read];");

    let r_all = check_both(&spec(body, &with_singletons));
    let r_rep = check_both(&spec(body, &replica_only));
    assert_eq!(counts(&r_all), counts(&r_rep));
    assert_eq!(r_all.generated, r_rep.generated);

    let r_plain = check_both(&spec(body, base));
    let r_single = check_both(&spec(body, &only_singletons));
    assert_eq!(counts(&r_single), counts(&r_plain));
    assert_eq!(r_single.generated, r_plain.generated);
}

#[test]
fn static_auto_symmetry_infers_equivariant_atoms_and_rejects_symmetry_breakers() {
    // 1. Fully equivariant model with 4 nodes: 2^4 = 16 concrete states, 5 orbit classes (|S| in 0..=4).
    let sym_src = r#"
        type Node;
        struct State { active: Set<Node> }
        impl State {
            action init() -> State { State { active: {} } }
            action toggle(self, n: Node) -> State {
                State { active: if n in self.active { self.active - {n} } else { self.active | {n} } }
            }
            action next(self) -> State { any n: Node { self.toggle(n) } }
            fn ok(self) -> Bool { self.active.len() <= 4 }
        }
        model m {
            type Node = {n1, n2, n3, n4};
            init = State::init;
            next = State::next;
            invariants = [State::ok];
        }
    "#;
    let sym_prog = spock_types::load("auto_sym.spock", sym_src, None).unwrap();
    let inferred = spock_engine::infer_symmetric_atom_types(&sym_prog);
    assert_eq!(inferred.len(), 1, "Node must be inferred symmetric");

    let exact = spock_engine::check(&sym_prog, &spock_engine::Options::exact());
    let auto = spock_engine::check(
        &sym_prog,
        &spock_engine::Options { auto_symmetry: true, ..spock_engine::Options::exact() },
    );
    assert_eq!(exact.outcome, Outcome::Ok);
    assert_eq!(auto.outcome, Outcome::Ok);
    assert_eq!(exact.distinct, 16);
    assert_eq!(auto.distinct, 5, "auto-symmetry must reduce 16 concrete states to 5 orbits");

    // 2. Violation under auto-symmetry still finds a genuine concrete shortest counterexample!
    let bug_src = r#"
        type Node;
        struct State { active: Set<Node> }
        impl State {
            action init() -> State { State { active: {} } }
            action add(self, n: Node) -> State { State { active: self.active | {n} } }
            action next(self) -> State { any n: Node { self.add(n) } }
            fn at_most_two(self) -> Bool { self.active.len() <= 2 }
        }
        model m {
            type Node = {n1, n2, n3, n4};
            init = State::init;
            next = State::next;
            invariants = [State::at_most_two];
        }
    "#;
    let bug_prog = spock_types::load("auto_sym_bug.spock", bug_src, None).unwrap();
    assert_eq!(spock_engine::infer_symmetric_atom_types(&bug_prog).len(), 1);
    let r_bug = spock_engine::check(
        &bug_prog,
        &spock_engine::Options { auto_symmetry: true, ..spock_engine::Options::exact() },
    );
    match r_bug.outcome {
        Outcome::InvariantViolated { name, trace } => {
            assert_eq!(name, "State::at_most_two");
            assert_eq!(trace.len(), 4, "shortest trace: 0 -> 1 -> 2 -> 3 elements");
        }
        other => panic!("expected InvariantViolated, got {other:?}"),
    }

    // 3. Symmetry breakers (choose, const LEADER: Node, ordering <) MUST disqualify Node!
    let choose_src = r#"
        type Node;
        struct State { picked: Node }
        impl State {
            action init() -> State { State { picked: choose n: Node { true } } }
            action next(self) -> State { self }
        }
        model m { type Node = {n1, n2, n3}; init = State::init; next = State::next; }
    "#;
    let choose_prog = spock_types::load("choose_break.spock", choose_src, None).unwrap();
    assert!(
        spock_engine::infer_symmetric_atom_types(&choose_prog).is_empty(),
        "choose over Node must disqualify auto-symmetry"
    );

    let const_src = r#"
        type Node;
        const LEADER: Node;
        struct State { cur: Node }
        impl State {
            action init() -> State { State { cur: LEADER } }
            action next(self) -> State { self }
        }
        model m {
            type Node = {n1, n2, n3};
            const LEADER = n1;
            init = State::init;
            next = State::next;
        }
    "#;
    let const_prog = spock_types::load("const_break.spock", const_src, None).unwrap();
    assert!(
        spock_engine::infer_symmetric_atom_types(&const_prog).is_empty(),
        "const LEADER: Node must disqualify auto-symmetry"
    );
}

#[test]
fn auto_symmetry_preserves_errors_demanded_by_short_circuit_search() {
    use spock_engine::{Backend, Options, check_on, infer_symmetric_atom_types};

    // For p=a the first q witnesses success. For p=b the first q demands
    // fault(). Merging these states used to turn division by zero into Ok.
    let source = r#"
        type Proc;
        struct State { p: Proc, den: Int }
        impl State {
            action init() -> State { any p: Proc { State { p, den: 0 } } }
            action next(self) -> State { self }
            fn fault(self) -> Bool { 1 / self.den == 0 }
            action pick(self) -> State {
                any q: Proc {
                    require self.p == q || self.fault();
                    self
                }
            }
            action probe(self) -> State { self.pick() }
            fn safe(self) -> Bool { QUERY }
        }
        model m {
            type Proc = {a, b};
            init = State::init;
            next = State::next;
            invariants = [State::safe];
        }
    "#;
    for query in [
        "exists q: Proc { self.p == q || self.fault() }",
        "!(all q: Proc { self.p != q && self.fault() })",
        "enabled(self.probe())",
    ] {
        let source = source.replace("QUERY", query);
        let p = load(&source, "m");
        let total = load(&source.replace("1 / self.den == 0", "false"), "m");
        assert_eq!(infer_symmetric_atom_types(&total).len(), 1, "{query}");
        let exact = Options { workers: 1, ..Options::exact() };
        let auto = Options { auto_symmetry: true, ..exact };
        for backend in [Backend::Vm, Backend::MachineCode] {
            let expected = check_on(&p, &exact, backend);
            assert!(
                matches!(&expected.outcome, Outcome::Error { message, .. } if message.contains("division by zero"))
            );
            assert_eq!(check_on(&p, &auto, backend).outcome, expected.outcome, "{query}");
            assert_eq!(counts(&check_on(&total, &auto, backend)), (1, 1), "{query}");
        }
    }
}
