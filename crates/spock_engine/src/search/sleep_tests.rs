//! Sleep sets change nothing that a search says (RFD0028): each check here runs with and without
//! them, on both backends, with 1 and 4 workers, and compares the whole report and every state's
//! mark. The marks matter: a wrong merge of masks changes only a state's parent, which no count
//! shows. The negative controls break the search, and the same comparison must catch each.

use spock_ir::{Program, Value};

use crate::{
    Backend, Options, Outcome, Report, check_on,
    code::SleepSets,
    footprint::{Decline, ValueBounds, sleep_plan},
    search::{Fault, Probe},
};

const RUNS: [(Backend, usize); 4] =
    [(Backend::MachineCode, 1), (Backend::MachineCode, 4), (Backend::Vm, 1), (Backend::Vm, 4)];

fn load(source: &str) -> Program {
    spock_types::load("test.spock", source, Some("m"))
        .unwrap_or_else(|d| panic!("{}", d.render("test.spock", source)))
}

/// What a search did.
#[derive(Debug, PartialEq)]
struct Seen {
    distinct: u64,
    generated: u64,
    depth: u32,
    outcome: Outcome,
    by_depth: Vec<u64>,
    marks: Vec<Vec<u64>>,
}

fn options(workers: usize, sleep: bool) -> Options {
    Options { workers, sleep, sleep_after: 0, ..Options::exact() }
}

/// Checks `p`, and returns what the search did and how many successors it skipped, if it used
/// sleep sets.
fn run(p: &Program, backend: Backend, options: &Options, probe: Probe) -> (Seen, Option<u64>) {
    let probe: &'static Probe = Box::leak(Box::new(probe));
    let report = check_on(p, &Options { probe: Some(probe), ..*options }, backend);
    let Report { distinct, generated, depth, outcome, distinct_by_depth: by_depth, .. } = report;
    let marks = std::mem::take(&mut *probe.marks.lock().unwrap());
    let skipped = *probe.skipped.lock().unwrap();
    (Seen { distinct, generated, depth, outcome, by_depth, marks }, skipped)
}

/// Checks that sleep sets change nothing about `p`. Returns what a plain search does, and how many
/// successors the sleep sets skip, if the model has them.
fn same(name: &str, p: &Program) -> (Seen, Option<u64>) {
    let (plain, none) = run(p, Backend::Vm, &options(1, false), Probe::default());
    assert_eq!(none, None, "{name}: sleep sets were off");
    let mut skips = Vec::new();
    for (backend, workers) in RUNS {
        let at = format!("{name}, {backend:?}, {workers} workers");
        let (off, _) = run(p, backend, &options(workers, false), Probe::default());
        assert!(off == plain, "{at}, plain: {off:#?}\nnot {plain:#?}");
        let (on, skipped) = run(p, backend, &options(workers, true), Probe::default());
        assert!(on == plain, "{at}, with sleep sets: {on:#?}\nnot {plain:#?}");
        skips.push(skipped);
    }
    skips.dedup();
    assert_eq!(skips.len(), 1, "{name}: every run skips the same successors");
    (plain, skips[0])
}

/// Fails unless the search that `edit` and `fault` break differs from the plain one, on every
/// backend and number of workers. Returns the broken search's result.
fn caught(p: &Program, edit: Option<fn(&mut SleepSets)>, fault: Option<Fault>) -> Seen {
    let (plain, _) = same("before it is broken", p);
    let mut broken = None;
    for (backend, workers) in RUNS {
        let probe = Probe { edit, fault, ..Probe::default() };
        let (seen, skipped) = run(p, backend, &options(workers, true), probe);
        assert!(skipped.is_some(), "the model has no sleep sets to break");
        assert!(seen != plain, "{fault:?} isn't caught, {backend:?}, {workers} workers");
        broken = Some(seen);
    }
    broken.expect("a run")
}

/// How many states a port may have to be searched here.
fn cap() -> u64 {
    std::env::var("SPOCK_SLEEP_STATES").map_or(3_000, |n| n.parse().expect("a number"))
}

#[test]
fn sleep_sets_change_nothing_on_the_ports() {
    let (mut slept, mut large, mut without) = (Vec::new(), Vec::new(), 0);
    for (path, source, model) in crate::footprint::tests::ports() {
        let name = format!("{}:{model}", path.rsplit('/').next().unwrap());
        let Ok(p) = spock_types::load(&path, &source, Some(&model)) else { continue };
        if sleep_plan(&p, ValueBounds::FixedPoint).is_err() {
            without += 1;
            continue;
        }
        let limited = Options { max_distinct: Some(cap()), ..options(4, false) };
        let report = check_on(&p, &limited, Backend::MachineCode);
        if matches!(&report.outcome, Outcome::Error { message, .. } if message.contains("limit")) {
            large.push(name);
            continue;
        }
        let (plain, skipped) = same(&name, &p);
        slept.push(format!("{name}: {skipped:?} of {}", plain.generated));
    }
    println!("compared with sleep sets: {slept:#?}");
    println!("too large for {} states: {large:#?}", cap());
    println!("{without} models have none");
    assert!(slept.len() >= 3, "only {} ports were compared", slept.len());
}

/// `a` needs key 1 of `m`; `c` comes later and assigns `m`. With `b`, independent of both, the model has
/// a plan.
fn assigning(assignment: &str, arms: &str) -> Program {
    load(&format!(
        "struct State {{ m: Map<0..=1, 0..=1>, other: Map<0..=1, 0..=1>, a: Bool, b: Bool, c: Bool }}
        impl State {{
            action init() -> State {{
                State {{
                    m: {{k -> 0 for k in {{0, 1}}}}, other: {{k -> 0 for k in {{0}}}},
                    a: false, b: false, c: false,
                }}
            }}
            action a(self) -> State {{
                require !self.a && self.m.contains_key(1);
                Self {{ ..self, a: true }}
            }}
            action b(self) -> State {{ require !self.b; Self {{ ..self, b: true }} }}
            action c(self) -> State {{
                require !self.c;
                Self {{ ..self, c: true, m: {assignment} }}
            }}
            action next(self) -> State {{ any {{ {arms} }} }}
        }}
        model m {{ init = State::init; next = State::next; }}"
    ))
}

const REPLACEMENTS: [&str; 3] =
    ["self.other.update(0, 1)", "{k -> self.m[k] for k in {0}}", "self.m.remove(1)"];

#[test]
fn a_deadlock_that_replacing_a_map_makes_is_found() {
    for assignment in REPLACEMENTS {
        let (plain, _) = same(assignment, &assigning(assignment, "self.a(), self.c()"));
        assert!(matches!(plain.outcome, Outcome::Deadlock { .. }), "{assignment}");
        assert_eq!((plain.depth, plain.generated), (3, 4), "{assignment}");

        let p = assigning(assignment, "self.a(), self.b(), self.c()");
        let (plain, skipped) = same(assignment, &p);
        assert!(matches!(plain.outcome, Outcome::Deadlock { .. }), "{assignment}");
        assert!(skipped.is_some_and(|n| n > 0), "{assignment}: `b` sleeps");
        // As if `c` wrote only key 0: then `a` sleeps where it isn't enabled.
        let independent = |sets: &mut SleepSets| {
            sets.dep[0] &= !(1 << 2);
            sets.dep[2] &= !1;
        };
        caught(&p, Some(independent), None);
    }
}

/// Two instances that commute, and nothing after them.
const SQUARE: &str = "struct State { a: Bool, b: Bool }
    impl State {
        action init() -> State { State { a: false, b: false } }
        action a(self) -> State { require !self.a; Self { ..self, a: true } }
        action b(self) -> State { require !self.b; Self { ..self, b: true } }
        action next(self) -> State { any { self.a(), self.b() } }
        fn done(self) -> Bool { self.a && self.b }
    }";

#[test]
fn a_state_whose_instances_all_sleep_is_not_a_deadlock() {
    let p = load(&format!(
        "{SQUARE} model m {{ init = State::init; next = State::next; terminal = State::done; }}"
    ));
    let (plain, skipped) = same("square", &p);
    assert_eq!((plain.outcome, skipped), (Outcome::Ok, Some(1)));
    assert_eq!((plain.distinct, plain.generated, plain.depth), (4, 5, 3));
    // Without its sleeper, the state `b` finds looks like a deadlock.
    let broken = caught(&p, None, Some(Fault::SleepersUncounted));
    assert!(matches!(broken.outcome, Outcome::Deadlock { .. }), "{:?}", broken.outcome);

    // And where nothing is enabled, it is one.
    let p = load(&format!("{SQUARE} model m {{ init = State::init; next = State::next; }}"));
    let (plain, skipped) = same("square, to a deadlock", &p);
    assert_eq!(skipped, Some(1));
    assert!(matches!(&plain.outcome, Outcome::Deadlock { trace } if trace.len() == 3));
}

/// Where `go` leads, `a0` sleeps before `bad` and `a1` after it.
fn stopping(bad: &str, model: &str) -> Program {
    load(&format!(
        "struct State {{ a0: Bool, a1: Bool, go: Bool, z: 0..=1, m: Map<0..2, Int> }}
        impl State {{
            action init() -> State {{
                State {{ a0: false, a1: false, go: false, z: 0, m: {{0 -> 0}} }}
            }}
            action a0(self) -> State {{ require !self.a0; Self {{ ..self, a0: true }} }}
            action bad(self) -> State {{ require self.go; {bad} }}
            action a1(self) -> State {{ require !self.a1; Self {{ ..self, a1: true }} }}
            action go(self) -> State {{ require !self.go; Self {{ ..self, go: true }} }}
            action next(self) -> State {{ any {{ self.a0(), self.bad(), self.a1(), self.go() }} }}
            fn small(self) -> Bool {{ self.m.len() == 1 || 1 / self.z > 0 }}
            fn zero(self) -> Bool {{ self.z == 0 }}
            fn fine(self) -> Bool {{ 1 / (1 - self.z) > 0 }}
        }}
        model m {{ init = State::init; next = State::next; {model} }}"
    ))
}

const OVERFLOWS: &str = "Self { ..self, m: self.m.update(2, 0) }";

#[test]
fn an_error_counts_the_sleepers_before_it_alone() {
    // Before the instance has a successor: the sleeper before it counts, and it doesn't.
    let before = stopping("require 1 / self.z > 0; self", "");
    // After: the constraint fails on a successor that overflows its map, which counts too.
    let after = stopping(OVERFLOWS, "constraints = [State::small];");
    for (p, generated) in [(&before, 9), (&after, 10)] {
        let (plain, skipped) = same("stopping", p);
        assert!(matches!(plain.outcome, Outcome::Error { .. }), "{:?}", plain.outcome);
        assert_eq!(plain.generated, generated);
        assert!(skipped.is_some());
        let broken = caught(p, None, Some(Fault::LaterSleepersCounted));
        assert_eq!(broken.generated, generated + 1, "it counts `a1` too");
    }
    let broken = caught(&after, None, Some(Fault::EnabledLate));
    assert_eq!(broken.generated, 9, "it leaves out the successor that failed");
}

#[test]
fn a_search_stops_where_a_plain_one_does() {
    let cases = [
        // An invariant's violation in a new state, and an error evaluating one.
        ("Self { ..self, z: 1 }", "invariants = [State::zero];"),
        ("Self { ..self, z: 1 }", "invariants = [State::fine];"),
        // The constraint's error on a successor in the batch.
        ("Self { ..self, z: 1 }", "constraints = [State::fine];"),
        // A violation in a state the constraints exclude.
        ("Self { ..self, z: 1 }", "constraints = [State::zero]; invariants = [State::zero];"),
        // Outside the state's types: a value, and a key without a slot.
        ("Self { ..self, z: self.z + 2 }", ""),
        (OVERFLOWS, ""),
        ("Self { ..self, z: 1 / self.z }", ""),
    ];
    for (bad, model) in cases {
        let (plain, skipped) = same(bad, &stopping(bad, model));
        assert_ne!(plain.outcome, Outcome::Ok, "{bad}, {model}");
        assert!(skipped.is_some(), "{bad}, {model}: it has a plan");
    }
}

#[test]
fn instances_with_one_successor_and_empty_choices_count_as_in_next() {
    let twice = load(
        "struct State { x: Bool, y: Bool }
        impl State {
            action init() -> State { State { x: false, y: false } }
            action x(self) -> State {
                require !self.x;
                any i in 0..2 { Self { ..self, x: true } }
            }
            action y(self) -> State { require !self.y; Self { ..self, y: true } }
            action next(self) -> State { any { self.x(), self.y() } }
        }
        model m { init = State::init; next = State::next; deadlock = false; }",
    );
    let (plain, skipped) = same("twice", &twice);
    assert_eq!((plain.distinct, plain.generated, skipped), (4, 7, Some(2)));

    let empty = load(
        "const N: Int;
        struct State { x: Bool, y: Bool, z: Int }
        impl State {
            action init() -> State { State { x: false, y: false, z: 0 } }
            action x(self) -> State { require !self.x; Self { ..self, x: true } }
            action none(self) -> State {
                require 1 / self.z > 0;
                any i in 0..N { Self { ..self, y: true } }
            }
            action next(self) -> State { any { self.x(), self.none() } }
        }
        model m { const N = 0; init = State::init; next = State::next; deadlock = false; }",
    );
    let (plain, skipped) = same("empty", &empty);
    assert!(matches!(plain.outcome, Outcome::Error { .. }));
    assert_eq!((plain.generated, skipped), (2, None), "the model has no plan");
}

#[test]
fn a_model_too_costly_to_plan_is_searched_without_sleep_sets() {
    let sequences = |n| crate::footprint::tests::doubled(n, "[$, $]");
    let (small, skipped) = same("doubled 4 times", &sequences(4));
    assert_eq!((small.distinct, small.generated, skipped), (4, 5, Some(1)));
    for n in [16, 18, 40] {
        let (large, skipped) = same(&format!("doubled {n} times"), &sequences(n));
        assert_eq!((&large, skipped), (&small, None));
    }
}

#[test]
fn vm_edge_coverage_runs_every_successor() {
    let p = load(&format!(
        "{SQUARE} model m {{ init = State::init; next = State::next; deadlock = false; }}"
    ));
    let on = options(1, true);
    assert_eq!(run(&p, Backend::Vm, &on, Probe::default()).1, Some(1));
    let probe: &'static Probe = Box::leak(Box::new(Probe::default()));
    let mut bitmap = Box::new([0; crate::cov::MAP_SIZE]);
    let report =
        crate::check_vm_with_coverage(&p, &Options { probe: Some(probe), ..on }, &mut bitmap);
    assert_eq!((report.outcome, report.generated), (Outcome::Ok, 5));
    assert_eq!(*probe.skipped.lock().unwrap(), None, "sleep sets were used");
    assert_eq!(probe.marks.lock().unwrap().len(), 3, "the probe saw the search");
}

/// A constraint that a write to one slot can leave, and a write to another come back to.
fn constrained() -> Program {
    load(
        "struct State { x: Bool, y: Bool, u: Bool }
        impl State {
            action init() -> State { State { x: false, y: false, u: false } }
            action x(self) -> State { require !self.x; Self { ..self, x: true } }
            action u(self) -> State { require !self.u; Self { ..self, u: true } }
            action y(self) -> State { require !self.y; Self { ..self, y: true } }
            action next(self) -> State { any { self.x(), self.u(), self.y() } }
            fn kept(self) -> Bool { !self.x || self.y }
        }
        model m {
            init = State::init; next = State::next; constraints = [State::kept]; deadlock = false;
        }",
    )
}

#[test]
fn a_writer_of_what_a_constraint_reads_never_sleeps() {
    let p = constrained();
    let (plain, skipped) = same("constrained", &p);
    assert!(skipped.is_some_and(|n| n > 0), "`u` sleeps");
    // `x` alone leaves the model, so `y` then `x` is the only way to both.
    let broken = caught(&p, Some(|sets| sets.can_sleep = u64::MAX), None);
    assert!(broken.distinct < plain.distinct, "states are lost");
}

#[test]
fn a_guard_that_is_not_read_loses_states() {
    let p = load(
        "struct State { x: 0..=2, y: Bool, u: Bool }
        impl State {
            action init() -> State { State { x: 0, y: false, u: false } }
            action x(self) -> State {
                require !self.u;
                Self { ..self, u: true, x: if self.y { 2 } else { 1 } }
            }
            action y(self) -> State { require !self.y; Self { ..self, y: true } }
            action z(self) -> State { require self.x == 0; Self { ..self, x: 0 } }
            action w(self) -> State { require !self.y; self }
            action next(self) -> State { any { self.x(), self.z(), self.w(), self.y() } }
        }
        model m { init = State::init; next = State::next; deadlock = false; }",
    );
    let (plain, _) = same("guard", &p);
    let broken = caught(
        &p,
        Some(|sets| {
            for (a, dep) in sets.dep.iter_mut().enumerate() {
                *dep = 1 << a;
            }
        }),
        None,
    );
    assert!(broken.distinct < plain.distinct, "states are lost");
}

/// The systems of Boolean slots that RFD0028's model found: which slots each action writes, and
/// which values it needs.
fn system(acts: &[(&str, &str)]) -> Program {
    let actions: Vec<String> = acts
        .iter()
        .enumerate()
        .map(|(i, (guard, puts))| {
            format!("action a{i}(self) -> State {{ require {guard}; Self {{ ..self, {puts} }} }}")
        })
        .collect();
    let next: Vec<String> = (0..acts.len()).map(|i| format!("self.a{i}()")).collect();
    load(&format!(
        "struct State {{ s0: Bool, s1: Bool, s2: Bool, s3: Bool }}
        impl State {{
            action init() -> State {{ State {{ s0: false, s1: false, s2: false, s3: false }} }}
            {}
            action next(self) -> State {{ any {{ {} }} }}
        }}
        model m {{ init = State::init; next = State::next; deadlock = false; }}",
        actions.join("\n"),
        next.join(", ")
    ))
}

#[test]
fn a_mask_is_the_lowest_arrivals_and_not_the_first() {
    let arrival = system(&[
        ("true", "s2: false"),
        ("true", "s0: false, s3: true"),
        ("!self.s0", "s1: true, s2: true"),
        // Never enabled, which the bounds can't tell. Without it they would show that `s0` is
        // always false, and that the last two are independent.
        ("self.s1 && !self.s1", "s0: true"),
    ]);
    let race = system(&[
        ("self.s1", "s3: true"),
        ("true", "s0: true"),
        ("true", "s1: true, s2: true"),
        ("true", "s0: true, s2: true"),
    ]);
    same("race", &race);
    // Only a mark is wrong: the counts agree, so a gate that compares them can't see it.
    let (plain, _) = same("arrival", &arrival);
    let broken = caught(&arrival, None, Some(Fault::FirstArrival));
    assert_eq!(
        (broken.distinct, broken.generated, broken.depth, broken.outcome),
        (plain.distinct, plain.generated, plain.depth, plain.outcome)
    );
}

/// `COUNT` philosophers, each of whom eats at most `rounds` times.
fn philosophers(count: i64, rounds: i64) -> Program {
    let source = include_str!("philosophers.spock");
    let mut p = load(source);
    for (name, value) in [("COUNT", count), ("ROUNDS", rounds)] {
        let k = p.consts.iter_mut().find(|k| k.name == name).expect("the constant");
        let Some(e) = &mut k.value else { panic!("{name} has no value") };
        e.kind = spock_ir::ExprKind::Int(value);
    }
    p
}

#[test]
fn philosophers_sleep_and_a_broken_one_fails_alike() {
    let (plain, skipped) = same("philosophers", &philosophers(3, 2));
    assert_eq!(plain.outcome, Outcome::Ok);
    // Exact, since a mask that forgets its parent's sleepers is sound, and only skips less.
    assert_eq!((skipped, plain.generated), (Some(1614), 2827));

    // A third meal is outside `meals`' type.
    let (plain, skipped) = same("greedy philosophers", &philosophers(3, 3));
    let Outcome::InvariantViolated { trace, .. } = &plain.outcome else {
        panic!("{:?}", plain.outcome)
    };
    assert!(skipped.is_some_and(|n| n > 0));
    let last = trace.last().expect("a state");
    let Value::Map(meals) = &last.fields[2] else { panic!("{last:?}") };
    assert!(meals.iter().any(|(_, n)| *n == Value::Int(3)));
}

/// Six counters, some of which move together, so that levels are wide enough to be shared out.
#[test]
fn many_workers_find_what_one_does() {
    let p = load(
        "type I = 0..6;
        struct State { n: Map<I, 0..=3> }
        impl State {
            action init() -> State { State { n: {i -> 0 for i: I} } }
            action up(self, i: I) -> State {
                require self.n[i] < 3;
                Self { ..self, n: self.n.update(i, self.n[i] + 1) }
            }
            action swap(self, i: I) -> State {
                require i < 5 && self.n[i] > self.n[(i + 1) % 6];
                let next = (i + 1) % 6;
                Self { ..self, n: self.n.update(i, self.n[next]).update(next, self.n[i]) }
            }
            action next(self) -> State { any i: I { self.up(i), self.swap(i) } }
        }
        model m { init = State::init; next = State::next; deadlock = false; }",
    );
    let (plain, skipped) = same("counters", &p);
    assert_eq!(plain.distinct, 4096);
    for round in 0..12 {
        let backend = if round % 4 == 0 { Backend::Vm } else { Backend::MachineCode };
        let (seen, skips) = run(&p, backend, &options(4, true), Probe::default());
        assert!(seen == plain, "round {round}");
        assert_eq!(skips, skipped, "round {round}");
    }
}

#[test]
fn sleep_sets_may_start_at_any_level() {
    let p = philosophers(3, 2);
    let (plain, all) = same("philosophers", &p);
    let mut skips = Vec::new();
    for after in [1, 50, 500, 1500, 2500, 2827, u64::MAX] {
        let mut on_each = Vec::new();
        for (backend, workers) in RUNS {
            let late = Options { sleep_after: after, ..options(workers, true) };
            let (seen, skipped) = run(&p, backend, &late, Probe::default());
            assert!(seen == plain, "after {after}, {backend:?}, {workers} workers");
            on_each.push(skipped);
        }
        on_each.dedup();
        assert_eq!(on_each.len(), 1, "after {after}: every run skips the same successors");
        skips.push(on_each[0]);
    }
    assert!(skips[0] <= all && skips.is_sorted_by(|a, b| a >= b), "{skips:?}");
    assert!(skips[2] > Some(0), "{skips:?}");
    assert_eq!(skips.last(), Some(&None), "{skips:?}");
}

#[test]
fn what_needs_every_step_turns_sleep_sets_off() {
    let square = |rest: &str| {
        load(&format!(
            "{SQUARE}
            impl State {{
                fn grows(self, next: State) -> Bool {{ self.a ==> next.a }}
                fn just_b(self) -> Bool {{ self.b }}
            }}
            model m {{ init = State::init; next = State::next; deadlock = false; {rest} }}"
        ))
    };
    let on = options(1, true);
    let skips =
        |p: &Program, options: &Options| run(p, Backend::default(), options, Probe::default()).1;
    let plain = square("");
    assert_eq!(skips(&plain, &on), Some(1));
    assert_eq!(skips(&plain, &Options { sleep: false, ..on }), None);
    assert_eq!(skips(&plain, &Options { max_distinct: Some(100), ..on }), None);
    assert_eq!(skips(&plain, &Options { max_generated: Some(100), ..on }), None);
    assert_eq!(skips(&plain, &Options { auto_symmetry: true, ..on }), None);
    for rest in ["step_constraints = [State::grows];", "view = State::just_b;"] {
        assert_eq!(skips(&square(rest), &on), None, "{rest}");
    }
    // The checks of RFD0027 walk the whole graph, whether or not the formula is a safety one.
    for formula in [
        "guarantees(always(fn(s: State) { !s.b || s.b }), always(fn(s: State) { !s.a || s.a }))",
        "exists_var h: Bool { always(fn(s: State, n: State) { h == h && after(h) == after(h) }) }",
        "forall_var h: Bool { always(fn(s: State) { h || !h }) }",
    ] {
        let p = load(&format!(
            "{SQUARE}
            fn ext() -> Temporal {{ {formula} }}
            model m {{
                init = State::init; next = State::next; deadlock = false;
                properties = [ext];
            }}"
        ));
        let (seen, skipped) = run(&p, Backend::default(), &on, Probe::default());
        assert_eq!((seen.outcome, skipped), (Outcome::Ok, None), "{formula}");
        // Nor does the planner make sleep sets for them, if a search were to ask.
        let declined = sleep_plan(&p, ValueBounds::FixedPoint).err();
        assert_eq!(declined, Some(Decline::Liveness), "{formula}");
    }
    let hiding = load(&format!(
        "struct Abs {{ a: Bool, h: Bool }}
        impl Abs {{
            action init() -> Abs {{ any h: Bool {{ Abs {{ a: false, h: h }} }} }}
            action next(self) -> Abs {{ Self {{ ..self, a: true }} }}
        }}
        spec abs {{ init = Abs::init; next = Abs::next; }}
        {SQUARE}
        impl State {{ fn as_abs(self, h: Bool) -> Abs {{ Abs {{ a: self.a, h: h }} }} }}
        model m {{
            init = State::init; next = State::next; deadlock = false;
            refines = [abs via State::as_abs hiding h: Bool];
        }}"
    ));
    let (seen, skipped) = run(&hiding, Backend::default(), &on, Probe::default());
    assert_eq!((seen.outcome, skipped), (Outcome::Ok, None));

    // The unrolled `next` doesn't note which arms it takes.
    let branches = load(
        "struct State { a: 0..=2, b: Bool }
        impl State {
            action init() -> State { State { a: 0, b: false } }
            action a(self) -> State {
                require self.a == 0;
                Self { ..self, a: if self.a == 0 { 1 } else { 2 } }
            }
            action b(self) -> State { require !self.b; Self { ..self, b: true } }
            action next(self) -> State { any { self.a(), self.b() } }
        }
        model m { init = State::init; next = State::next; deadlock = false; }",
    );
    assert_eq!(skips(&branches, &on), Some(1));
    for backend in [Backend::MachineCode, Backend::Vm] {
        let (_, arms) = crate::search::check_arms(&branches, &on, backend);
        let taken: Vec<bool> = arms.iter().map(|(_, taken)| *taken).collect();
        assert_eq!(taken, [true, false], "{backend:?}");
    }
}

#[test]
fn a_search_goes_on_without_sleep_sets_that_skip_little() {
    use crate::search::sleep::Sleeping;
    let sleeping = |skipped| Sleeping { skipped, ..Sleeping::new(0, 0) };
    assert!(sleeping(0).pays(1000), "too early to say");
    assert!(!sleeping(0).pays(1 << 20));
    assert!(!sleeping((1 << 16) - 1).pays(1 << 20));
    assert!(sleeping(1 << 16).pays(1 << 20));
    let late = Sleeping::new(0, 1 << 20);
    assert!(late.pays((1 << 20) + 1000), "what came before sleep sets doesn't count");

    // The trial starts with the sleep sets, so late ones get a chance to skip something.
    let p = philosophers(3, 2);
    let late = Options { sleep_after: 500, ..options(1, true) };
    let probe = Probe { trial: Some(500), ..Probe::default() };
    assert!(run(&p, Backend::Vm, &late, probe).1 > Some(0));

    // Nothing sleeps while `more` runs, so a search skips one successor, and then too few.
    let p = load(
        "struct State { a: Bool, b: Bool, n: Int }
        impl State {
            action init() -> State { State { a: false, b: false, n: 0 } }
            action a(self) -> State { require !self.a; Self { ..self, a: true } }
            action b(self) -> State { require !self.b; Self { ..self, b: true } }
            action more(self) -> State {
                require self.a && self.b && self.n < 60;
                Self { ..self, n: self.n + 1 }
            }
            action next(self) -> State { any { self.a(), self.b(), self.more() } }
        }
        model m { init = State::init; next = State::next; deadlock = false; }",
    );
    let (plain, _) = same("a tail", &p);
    for (backend, workers) in RUNS {
        let probe = Probe { trial: Some(4), ..Probe::default() };
        let (seen, skipped) = run(&p, backend, &options(workers, true), probe);
        assert!(seen == plain, "{backend:?}, {workers} workers");
        assert_eq!(skipped, Some(1), "{backend:?}, {workers} workers");
    }
}
