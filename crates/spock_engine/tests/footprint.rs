//! The footprints of action instances (RFD0028): which slots each may read and write, which of
//! them are independent, and which models are declined. The answers on whole ports are checked
//! against the engine in `src/footprint/tests.rs`.

mod common;

use spock_engine::footprint::{
    Decline, Footprints, Instance, SleepPlan, ValueBounds, analyze, sleep_plan,
};
use spock_ir::{Program, Value};

use common::load;

fn footprints(p: &Program, mode: ValueBounds) -> Footprints {
    analyze(p, mode).unwrap_or_else(|why| panic!("declined: {why}"))
}

fn instance<'f>(f: &'f Footprints, name: &str) -> &'f Instance {
    f.instances
        .iter()
        .find(|a| a.name.contains(name))
        .unwrap_or_else(|| panic!("no instance {name}"))
}

/// The slot of key `key` of field `field`.
fn slot(f: &Footprints, field: usize, key: i64) -> usize {
    f.slot(field, Some(&Value::Int(key))).expect("the key has a slot")
}

/// `m` starts with keys 0 and 1, and `other` with `other_keys`. `a` reads key 1 of `m`, `b` key 0,
/// and `c` assigns `m`.
fn assigning(assignment: &str, other_keys: &str) -> Program {
    load(
        &format!(
            "struct State {{ m: Map<0..=1, 0..=1>, other: Map<0..=1, 0..=1>, a: Bool, b: Bool, c: Bool }}
            impl State {{
                action init() -> State {{
                    State {{
                        m: {{k -> 0 for k in {{0, 1}}}},
                        other: {{k -> 0 for k in {other_keys}}},
                        a: false, b: false, c: false,
                    }}
                }}
                action a(self) -> State {{
                    require !self.a && self.m.contains_key(1);
                    Self {{ ..self, a: true }}
                }}
                action b(self) -> State {{
                    require !self.b && self.m.contains_key(0);
                    Self {{ ..self, b: true }}
                }}
                action c(self) -> State {{
                    require !self.c;
                    Self {{ ..self, c: true, m: {assignment} }}
                }}
                action next(self) -> State {{ any {{ self.a(), self.b(), self.c() }} }}
            }}
            model m {{ init = State::init; next = State::next; }}"
        ),
        "m",
    )
}

#[test]
fn an_update_of_another_map_writes_every_slot() {
    let p = assigning("self.other.update(0, 1)", "{0}");
    for mode in [ValueBounds::Unbounded, ValueBounds::FixedPoint] {
        let f = footprints(&p, mode);
        let [a, b, c] = ["a(", "b(", "c("].map(|name| instance(&f, name));
        assert!(c.writes.contains(slot(&f, 0, 0)), "key 0 is assigned");
        assert!(c.writes.contains(slot(&f, 0, 1)), "key 1 is taken from `other`, or removed");
        assert!(a.reads.contains(slot(&f, 0, 1)));
        assert!(a.depends_on(c) && c.depends_on(a), "`c` can turn `a` off");
        assert!(!a.depends_on(b));
    }
}

#[test]
fn an_update_of_the_same_map_writes_one_slot() {
    let f = footprints(&assigning("self.m.update(0, 1)", "{0}"), ValueBounds::Unbounded);
    let [a, b, c] = ["a(", "b(", "c("].map(|name| instance(&f, name));
    assert!(c.writes.contains(slot(&f, 0, 0)));
    assert!(!c.writes.contains(slot(&f, 0, 1)));
    assert!(!a.depends_on(c), "`a` reads only key 1");
    assert!(b.depends_on(c), "`b` reads key 0");
}

#[test]
fn a_removed_key_is_written() {
    let f = footprints(&assigning("self.m.remove(1)", "{0}"), ValueBounds::Unbounded);
    let [a, b, c] = ["a(", "b(", "c("].map(|name| instance(&f, name));
    assert!(c.writes.contains(slot(&f, 0, 1)));
    assert!(!c.writes.contains(slot(&f, 0, 0)));
    assert!(a.depends_on(c));
    assert!(!b.depends_on(c));
}

#[test]
fn a_key_a_comprehension_omits_is_written() {
    let p = assigning("{k -> self.m[k] for k in {0}}", "{0}");

    // Nothing says key 0 is present, so copying it can fail: it is read, and not written.
    let f = footprints(&p, ValueBounds::Unbounded);
    let [a, b, c] = ["a(", "b(", "c("].map(|name| instance(&f, name));
    assert!(c.writes.contains(slot(&f, 0, 1)), "key 1 is removed");
    assert!(!c.writes.contains(slot(&f, 0, 0)), "key 0 is copied");
    assert!(c.reads.contains(slot(&f, 0, 0)), "the copy fails if key 0 is absent");
    assert!(a.depends_on(c), "`a` needs key 1");
    assert!(!b.depends_on(c), "both only read key 0");

    // The bounds prove that key 0 is always there, and that key 1 may not be.
    let f = footprints(&p, ValueBounds::FixedPoint);
    let [a, c] = ["a(", "c("].map(|name| instance(&f, name));
    assert_eq!(f.bound(slot(&f, 0, 0)).map(|(absent, _)| absent), Some(false));
    assert_eq!(f.bound(slot(&f, 0, 1)).map(|(absent, _)| absent), Some(true));
    assert!(!c.reads.contains(slot(&f, 0, 0)), "the copy can't fail");
    assert!(c.writes.contains(slot(&f, 0, 1)));
    assert!(a.depends_on(c));
}

#[test]
fn a_whole_map_from_another_field_writes_every_slot() {
    let f = footprints(&assigning("self.other", "{0}"), ValueBounds::FixedPoint);
    let c = instance(&f, "c(");
    assert!((0..=1).all(|k| c.writes.contains(slot(&f, 0, k))));
    assert!(!c.writes.contains(slot(&f, 1, 0)), "`other` is only read");
}

#[test]
fn a_key_outside_the_layout_takes_the_whole_field_and_never_sleeps() {
    let p = assigning("self.m.update(2, 1)", "{0}");
    let plan = sleep_plan(&p, ValueBounds::FixedPoint).expect("`a` and `b` are independent");
    let f = &plan.footprints;
    let c = instance(f, "c(");
    assert!(c.overflow);
    assert!((0..=1).all(|k| c.writes.contains(slot(f, 0, k)) && c.reads.contains(slot(f, 0, k))));
    assert_eq!(plan.can_sleep, 0b011);
}

fn philosophers(n: i64, fields: [&str; 3]) -> Program {
    // The fields' names are the caller's: the analysis can't know the model by them.
    let [phase, owner, meals] = fields;
    load(
        &format!(
            "const N: Int;
            type Seat = 0..=N - 1;
            type Phase = | Thinking | Hungry | Eating
            struct State {{ {phase}: Map<Seat, Phase>, {owner}: Map<Seat, 0..=N>, {meals}: Map<Seat, 0..=2> }}
            impl State {{
                action init() -> State {{
                    State {{
                        {phase}: {{s -> Thinking for s: Seat}},
                        {owner}: {{f -> N for f: Seat}},
                        {meals}: {{s -> 0 for s: Seat}},
                    }}
                }}
                action hunger(self, seat: Seat) -> State {{
                    require self.{phase}[seat] == Thinking;
                    require self.{meals}[seat] < 2;
                    Self {{ ..self, {phase}: self.{phase}.update(seat, Hungry) }}
                }}
                action pick(self, seat: Seat, fork: Seat) -> State {{
                    require self.{phase}[seat] == Hungry;
                    require self.{owner}[fork] == N;
                    Self {{ ..self, {owner}: self.{owner}.update(fork, seat) }}
                }}
                action eat(self, seat: Seat) -> State {{
                    require self.{phase}[seat] == Hungry;
                    require self.{owner}[seat] == seat && self.{owner}[(seat + 1) % N] == seat;
                    Self {{
                        ..self,
                        {phase}: self.{phase}.update(seat, Eating),
                        {meals}: self.{meals}.update(seat, self.{meals}[seat] + 1),
                    }}
                }}
                action finish(self, seat: Seat) -> State {{
                    require self.{phase}[seat] == Eating;
                    Self {{
                        ..self,
                        {phase}: self.{phase}.update(seat, Thinking),
                        {owner}: {{f -> if self.{owner}[f] == seat {{ N }} else {{ self.{owner}[f] }} for f: Seat}},
                    }}
                }}
                action next(self) -> State {{
                    any seat: Seat {{
                        any {{
                            self.hunger(seat),
                            any fork in {{seat, (seat + 1) % N}} {{ self.pick(seat, fork) }},
                            self.eat(seat),
                            self.finish(seat),
                        }}
                    }}
                }}
            }}
            model m {{ const N = {n}; init = State::init; next = State::next; }}"
        ),
        "m",
    )
}

fn owners(f: &Footprints, set: impl Fn(usize) -> bool) -> Vec<i64> {
    (0..7).filter(|k| set(slot(f, 1, *k))).collect()
}

#[test]
fn seven_philosophers_finish_touching_only_their_own_forks() {
    for names in [["phase", "owner", "meals"], ["u", "v", "w"]] {
        let p = philosophers(7, names);
        let plan = sleep_plan(&p, ValueBounds::FixedPoint).expect("the model has a plan");
        let SleepPlan { footprints: f, dep, can_sleep } = &plan;
        assert_eq!(f.instances.len(), 35);
        assert_eq!(*can_sleep, (1 << 35) - 1, "there is no constraint");

        // Fork 3 is only ever free, or held by one of its neighbors.
        let held = [2, 3, 7].map(Value::Int).to_vec();
        assert_eq!(f.bound(slot(f, 1, 3)), Some((false, Some(held))));

        for seat in 0..7i64 {
            let own = {
                let mut own = vec![seat, (seat + 1) % 7];
                own.sort();
                own
            };
            let finish = instance(f, &format!("finish(seat = {seat})"));
            assert_eq!(owners(f, |s| finish.writes.contains(s)), own, "seat {seat}");
            assert_eq!(owners(f, |s| finish.reads.contains(s)), own, "seat {seat}");
        }

        // An instance depends on the others of its seat, and on a neighbor's that touch their
        // shared fork.
        let seat = |i: usize| i as i64 / 5;
        for (a, row) in dep.iter().enumerate() {
            assert_eq!(row >> a & 1, 1, "an instance depends on itself");
            for b in 0..35 {
                assert_eq!(row >> b & 1, dep[b] >> a & 1, "dependence is symmetric");
                let apart = (seat(a) - seat(b)).rem_euclid(7);
                if (2..=5).contains(&apart) {
                    assert_eq!(row >> b & 1, 0, "seats {} and {} share nothing", seat(a), seat(b));
                }
            }
        }
    }
}

#[test]
fn without_value_bounds_finishing_touches_every_fork() {
    let p = philosophers(7, ["phase", "owner", "meals"]);
    let f = footprints(&p, ValueBounds::Unbounded);
    let finish = instance(&f, "finish(seat = 0)");
    assert_eq!(owners(&f, |s| finish.writes.contains(s)), (0..7).collect::<Vec<_>>());
    assert!(finish.depends_on(instance(&f, "pick(seat = 3, fork = 4)")));
    assert!(!finish.depends_on(instance(&f, "hunger(seat = 3)")));
}

#[test]
fn an_instance_that_writes_what_a_constraint_reads_never_sleeps() {
    let p = load(
        "struct State { x: Int, y: 0..=1, z: 0..=1 }
        impl State {
            action init() -> State { State { x: 0, y: 0, z: 0 } }
            action up(self) -> State { Self { ..self, x: self.x + 1 } }
            action flip(self) -> State { Self { ..self, y: 1 - self.y } }
            action flop(self) -> State { Self { ..self, z: 1 - self.z } }
            action next(self) -> State { any { self.up(), self.flip(), self.flop() } }
            fn small(self) -> Bool { self.x < 3 }
        }
        model m { init = State::init; next = State::next; constraints = [State::small]; }",
        "m",
    );
    let plan = sleep_plan(&p, ValueBounds::FixedPoint).expect("the model has a plan");
    assert_eq!(plan.can_sleep, 0b110, "`up` can leave the model");
    assert_eq!(&*plan.dep, [0b001, 0b010, 0b100], "others may still sleep across it");
}

/// A model with `x`, `z` and `s`, whose `next` is `next`, with `settings`.
fn small(next: &str, settings: &str) -> Program {
    load(
        &format!(
            "const N: Int;
            struct State {{ x: Bool, z: 0..=3, s: Set<0..=2> }}
            impl State {{
                action init() -> State {{ State {{ x: false, z: 0, s: {{0}} }} }}
                action set(self, i: 0..=9) -> State {{ require i < 9; Self {{ ..self, x: true }} }}
                action next(self) -> State {{ {next} }}
                fn sum(self) -> Int {{ self.z }}
                fn step(self, next: State) -> Bool {{ self.z <= next.z }}
            }}
            model m {{ const N = 0; init = State::init; next = State::next; {settings} }}"
        ),
        "m",
    )
}

fn declined(next: &str) -> Option<Decline> {
    analyze(&small(next, ""), ValueBounds::FixedPoint).err()
}

#[test]
fn a_gate_that_may_emit_twice_is_declined() {
    let next = "any i in self.s { Self { ..self, z: i } }";
    assert_eq!(declined(next), Some(Decline::MultipleEmissions));
    // The same successor twice is two emissions, each with its own instance.
    let f = footprints(
        &small("any i in 0..2 { Self { ..self, x: true } }", ""),
        ValueBounds::FixedPoint,
    );
    assert_eq!(f.instances.len(), 2);
}

#[test]
fn fallible_work_before_an_empty_choice_is_declined() {
    let empty = "any i in 0..N { Self { ..self, z: i } }";
    let fallible = format!("any {{ self.set(1), {{ require 1 / self.z > 0; {empty} }} }}");
    assert_eq!(declined(&fallible), Some(Decline::FalliblePrefix));
    // It is dropped if it can't fail.
    let safe = format!("any {{ self.set(1), {{ require self.z > 0; {empty} }} }}");
    assert_eq!(footprints(&small(&safe, ""), ValueBounds::FixedPoint).instances.len(), 1);
    // Each instance repeats the work before a choice that isn't empty, and what it reads.
    let f = footprints(
        &small("require 1 / self.z > 0; any i in 0..2 { Self { ..self, x: true } }", ""),
        ValueBounds::Unbounded,
    );
    let z = f.slot(1, None).expect("`z` has a slot");
    assert!(f.instances.iter().all(|a| a.reads.contains(z)));
}

#[test]
fn an_empty_choice_in_one_branch_keeps_its_error() {
    let next = "if self.x { require 1 / self.z > 0; any i in 0..N { Self { ..self, z: i } } }
        else { any i in 0..2 { Self { ..self, x: true } } }";
    assert_eq!(declined(next), Some(Decline::FalliblePrefix));
}

#[test]
fn at_most_64_instances_are_taken() {
    let of = |n| format!("any i in 0..{n} {{ Self {{ ..self, x: i == 0 }} }}");
    assert_eq!(footprints(&small(&of(64), ""), ValueBounds::FixedPoint).instances.len(), 64);
    assert_eq!(declined(&of(65)), Some(Decline::TooManyInstances));
}

#[test]
fn an_error_nothing_uses_is_still_read() {
    let f = footprints(
        &small("let unused = 1 / self.z; Self { ..self, x: true }", ""),
        ValueBounds::Unbounded,
    );
    let z = f.slot(1, None).expect("`z` has a slot");
    assert!(f.instances[0].reads.contains(z), "it decides whether the step fails");
}

#[test]
fn models_that_need_every_step_have_no_plan() {
    let two = "any { self.set(1), Self { ..self, z: 1 } }";
    let plan = |settings: &str| sleep_plan(&small(two, settings), ValueBounds::FixedPoint);
    assert!(plan("").is_ok());
    let cases = [
        ("step_properties = [State::step];", Decline::StepProperties),
        ("step_constraints = [State::step];", Decline::StepConstraints),
        ("view = State::sum;", Decline::View),
    ];
    for (settings, why) in cases {
        assert_eq!(plan(settings).err(), Some(why), "{settings}");
    }
    let one = small("Self { ..self, z: 1 }", "");
    let why = sleep_plan(&one, ValueBounds::FixedPoint).err();
    assert_eq!(why, Some(Decline::NoIndependentPair));
}

#[test]
fn code_nested_thousands_deep_is_declined() {
    let requires = "require self.z < 3; ".repeat(3000);
    let next = format!("{requires} Self {{ ..self, x: true }}");
    assert_eq!(declined(&next), Some(Decline::TooComplex));
    let sum = vec!["self.z"; 3000].join(" + ");
    assert_eq!(declined(&format!("require {sum} == 0; self.set(1)")), Some(Decline::TooComplex));
}
