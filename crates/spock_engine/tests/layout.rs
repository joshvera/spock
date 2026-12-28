//! A map field of the state whose key type is small and finite has a slot for each key
//! (RFD0004, slice 4): reads and updates of a key go to its slot. A key outside the slots
//! puts the state outside its types, and the search reports it as it reports any state
//! outside its types: after the constraints, which decide whether it counts. Every count
//! and trace here is by hand.

mod common;

use spock_engine::{Outcome, Report, Value};
use spock_ir::{Program, TypeId};

use common::{check_capped, load};

/// `m` gains the key `m.len()` at each step: 1, then 2, which is outside `0..2`.
fn growing(extra: &str, model: &str) -> Report {
    let source = format!(
        "struct State {{ m: Map<0..2, Int> }}
        impl State {{
            action init() -> State {{ State {{ m: {{0 -> 0}} }} }}
            action next(self) -> State {{ Self {{ ..self, m: self.m.update(self.m.len(), 1) }} }}
            {extra}
        }}
        {model}"
    );
    check_capped(&load(&source, "m"), 1_000)
}

fn map(pairs: &[(i64, i64)]) -> Value {
    Value::Map(pairs.iter().map(|(k, v)| (Value::Int(*k), Value::Int(*v))).collect())
}

#[test]
fn a_key_outside_the_slots_is_reported_with_the_whole_map() {
    let report = growing("", "model m { init = State::init; next = State::next; }");
    let Outcome::InvariantViolated { name, trace } = &report.outcome else {
        panic!("not a violation: {:?}", report.outcome)
    };
    assert_eq!(name, "State.m: Map<0..=1, Int>");
    let states: Vec<_> = trace.iter().map(|s| s.fields.clone()).collect();
    assert_eq!(
        states,
        [vec![map(&[(0, 0)])], vec![map(&[(0, 0), (1, 1)])], vec![map(&[(0, 0), (1, 1), (2, 1)])]]
    );
    // The state outside its types counts, as a new state that breaks an invariant does.
    assert_eq!((report.distinct, report.generated, report.depth), (3, 3, 3));
}

#[test]
fn the_constraints_decide_whether_a_state_outside_its_types_counts() {
    let counts = |constraint: &str, kind: &str| {
        let report = growing(
            &format!("fn c(self, next: State) -> Bool {{ {constraint} }}"),
            &format!("model m {{ init = State::init; next = State::next; {kind} = [State::c]; }}"),
        );
        let Outcome::InvariantViolated { name, trace } = &report.outcome else {
            panic!("not a violation: {:?}", report.outcome)
        };
        assert_eq!((name.as_str(), trace.len()), ("State.m: Map<0..=1, Int>", 3));
        (report.distinct, report.depth)
    };
    // The step constraints read the next state's map whole: {0 -> 0, 1 -> 1, 2 -> 1}.
    assert_eq!(counts("next.m.len() < 3", "step_constraints"), (2, 2), "excluded");
    assert_eq!(counts("!next.m.contains_key(2)", "step_constraints"), (2, 2), "excluded");
    assert_eq!(counts("next.m.len() < 3 || next.m[2] == 1", "step_constraints"), (3, 3));
    assert_eq!(counts("next.m.len() < 3 || next.m[2] == 0", "step_constraints"), (2, 2));
}

#[test]
fn a_state_constraint_reads_a_state_outside_its_types_whole() {
    let counts = |constraint: &str| {
        let report = growing(
            &format!("fn c(self) -> Bool {{ {constraint} }}"),
            "model m { init = State::init; next = State::next; constraints = [State::c]; }",
        );
        assert!(matches!(report.outcome, Outcome::InvariantViolated { .. }), "{report:?}");
        (report.distinct, report.depth)
    };
    assert_eq!(counts("self.m.len() < 3"), (2, 2), "excluded");
    assert_eq!(counts("!self.m.contains_key(2)"), (2, 2), "excluded");
    assert_eq!(counts("self.m.len() < 3 || self.m[2] == 1"), (3, 3));
    assert_eq!(counts("self.m.keys() == {0, 1} || self.m.keys() == {0}"), (2, 2), "excluded");
}

#[test]
fn a_field_held_whole_is_read_whole_not_from_its_slots() {
    // The step puts the key 2, outside 0..2, and then 0: the field is held whole from the
    // first put on, so its slot for 0 keeps the old 0, and a read of m[0] must see 7.
    let counts = |check: &str, kind: &str| {
        let source = format!(
            "struct State {{ m: Map<0..2, Int> }}
            impl State {{
                action init() -> State {{ State {{ m: {{0 -> 0}} }} }}
                action next(self) -> State {{
                    require self.m.len() == 1;
                    Self {{ ..self, m: self.m.update(2, 5).update(0, 7) }}
                }}
                {check}
            }}
            model m {{ init = State::init; next = State::next; {kind} = [State::c]; }}"
        );
        let report = check_capped(&load(&source, "m"), 1_000);
        let Outcome::InvariantViolated { name, trace } = &report.outcome else {
            panic!("not a violation: {:?}", report.outcome)
        };
        assert_eq!(name, "State.m: Map<0..=1, Int>");
        assert_eq!(trace.last().map(|s| s.fields.clone()), Some(vec![map(&[(0, 7), (2, 5)])]));
        report.distinct
    };
    // The successor counts only if the constraint sees m[0] as 7, with m[1] still missing.
    let step = "fn c(self, next: State) -> Bool { next.m[0] == 7 && !next.m.contains_key(1) }";
    assert_eq!(counts(step, "step_constraints"), 2);
    let state = "fn c(self) -> Bool { self.m.len() == 1 || self.m[0] == 7 }";
    assert_eq!(counts(state, "constraints"), 2);
}

#[test]
fn an_error_in_a_constraint_comes_before_the_types() {
    // RFD0001: the constraints are evaluated first; m[5] is missing in the third state.
    let report = growing(
        "fn c(self) -> Bool { self.m.len() < 3 || self.m[5] == 0 }",
        "model m { init = State::init; next = State::next; constraints = [State::c]; }",
    );
    let Outcome::Error { message, .. } = &report.outcome else {
        panic!("not an error: {:?}", report.outcome)
    };
    assert!(message.contains("the key isn't in the map"), "{message}");
}

fn type_id(program: &Program, name: &str) -> TypeId {
    TypeId(program.types.iter().position(|t| t.name == name).expect("the type") as u32)
}

#[test]
fn updates_through_slots() {
    let program = load(
        "type K = 0..3;
        struct Cell { x: Int, y: Int }
        struct State { cells: Map<K, Cell>, grid: Map<K, Map<K, Int>>, n: Int }
        impl State {
            action init() -> State {
                State { cells: { k -> Cell { x: 0, y: 0 } for k: K }, grid: { k -> {0 -> 0} for k: K }, n: 0 }
            }
            action next(self) -> State {
                if self.n == 0 {
                    Self { ..self, cells: self.cells.update(1, Cell { ..self.cells[1], x: 5 }), n: 1 }
                } else if self.n == 1 {
                    Self { ..self, grid: self.grid.update(2, self.grid[2].update(0, 7)), n: 2 }
                } else if self.n == 2 {
                    Self {
                        ..self,
                        cells: self.cells
                            .update(0, Cell { x: 1, y: 1 })
                            .update(2, Cell { ..self.cells[2], y: self.cells[1].x }),
                        n: 3,
                    }
                } else if self.n == 3 {
                    Self { ..self, cells: self.cells.remove(0), n: 4 }
                } else {
                    require !self.cells.contains_key(0) && self.cells.contains_key(1);
                    Self {
                        ..self,
                        cells: { k -> Cell { x: 2, y: 2 } for k: K }.update(0, Cell { x: 9, y: 9 }),
                        n: 5,
                    }
                }
            }
            fn short(self) -> Bool { self.n < 5 }
        }
        model m { init = State::init; next = State::next; invariants = [State::short]; }",
        "m",
    );
    let report = check_capped(&program, 1_000);
    let Outcome::InvariantViolated { trace, .. } = &report.outcome else {
        panic!("not a violation: {:?}", report.outcome)
    };
    let cell_ty = type_id(&program, "Cell");
    let cell = |x, y| Value::Struct(cell_ty, vec![Value::Int(x), Value::Int(y)]);
    let cells = |cs: Vec<(i64, Value)>| {
        Value::Map(cs.into_iter().map(|(k, c)| (Value::Int(k), c)).collect())
    };
    let grid = |g: [i64; 3]| {
        Value::Map((0..3).map(|k| (Value::Int(k), map(&[(0, g[k as usize])]))).collect())
    };
    let removed = vec![(1, cell(5, 0)), (2, cell(0, 5))];
    // After the remove, key 0 is missing: its slot is absent, and the map lacks it.
    assert_eq!(trace[4].fields, [cells(removed), grid([0, 0, 7]), Value::Int(4)]);
    // A map made whole and then updated at a key: the update applies to the new map.
    let last = vec![(0, cell(9, 9)), (1, cell(2, 2)), (2, cell(2, 2))];
    assert_eq!(trace[5].fields, [cells(last), grid([0, 0, 7]), Value::Int(5)]);
    assert_eq!((trace.len(), report.distinct, report.depth), (6, 6, 6));
}

#[test]
fn an_update_through_a_missing_key_is_an_error() {
    let program = load(
        "struct Cell { x: Int }
        struct State { cells: Map<0..2, Cell> }
        impl State {
            action init() -> State { State { cells: {0 -> Cell { x: 0 }} } }
            action next(self) -> State { Self { ..self, cells: self.cells.update(1, Cell { ..self.cells[1], x: 1 }) } }
        }
        model m { init = State::init; next = State::next; }",
        "m",
    );
    let report = check_capped(&program, 1_000);
    let Outcome::Error { message, .. } = &report.outcome else {
        panic!("not an error: {:?}", report.outcome)
    };
    assert!(message.contains("the key isn't in the map"), "{message}");
}

#[test]
fn maps_keyed_by_tuples_variants_atoms_and_bools_have_slots() {
    // Each step sets any key still at 0 to 1: with n keys, 2^n states, the deepest with
    // every key set, which has no successor.
    let check = |key: &str| {
        let source = format!(
            "type Q = | A | B | C
            type P;
            struct State {{ m: Map<{key}, Int> }}
            impl State {{
                action init() -> State {{ State {{ m: {{ k -> 0 for k: {key} }} }} }}
                action next(self) -> State {{
                    any k: {key} {{ require self.m[k] == 0; Self {{ ..self, m: self.m.update(k, 1) }} }}
                }}
            }}
            model m {{ type P = {{a, b}}; init = State::init; next = State::next; }}"
        );
        let report = check_capped(&load(&source, "m"), 1_000);
        (report.distinct, report.depth, matches!(report.outcome, Outcome::Deadlock { .. }))
    };
    assert_eq!(check("(0..2, Bool)"), (16, 5, true));
    assert_eq!(check("Q"), (8, 4, true));
    assert_eq!(check("P"), (4, 3, true));
    assert_eq!(check("Bool"), (4, 3, true));
}

#[test]
fn a_step_property_reads_both_states_slots() {
    let program = load(
        "struct State { m: Map<0..2, Int> }
        impl State {
            action init() -> State { State { m: {0 -> 0, 1 -> 0} } }
            action next(self) -> State {
                if self.m[0] < 2 { Self { ..self, m: self.m.update(0, self.m[0] + 1) } } else { Self { ..self, m: self.m.update(0, 0).update(1, 1) } }
            }
            fn rises(self, next: State) -> Bool { next.m[0] >= self.m[0] }
        }
        model m { init = State::init; next = State::next; step_properties = [State::rises]; }",
        "m",
    );
    let report = check_capped(&program, 1_000);
    let Outcome::PropertyViolated { name, trace } = &report.outcome else {
        panic!("not a property violation: {:?}", report.outcome)
    };
    // m[0] goes 0, 1, 2, then back to 0.
    assert_eq!((name.as_str(), trace.len()), ("State::rises", 4));
    assert_eq!(trace[3].fields, [map(&[(0, 0), (1, 1)])]);
}

#[test]
fn each_key_has_its_own_slot() {
    let program = load(
        "type R = -1..=1;
        struct State { t: Map<(0..2, Bool), Int>, r: Map<R, Int>, n: Int }
        impl State {
            action init() -> State {
                State { t: { k -> 0 for k: (0..2, Bool) }, r: { k -> 0 for k: R }, n: 0 }
            }
            action next(self) -> State {
                if self.n == 0 {
                    Self { ..self, t: self.t.update((1, false), 5), r: self.r.update(-1, 7), n: 1 }
                } else {
                    Self { ..self, t: self.t.update((0, true), self.t[(1, false)] + 1), r: self.r.update(1, self.r[-1] + 1), n: 2 }
                }
            }
            fn short(self) -> Bool { self.n < 2 }
        }
        model m { init = State::init; next = State::next; invariants = [State::short]; }",
        "m",
    );
    let report = check_capped(&program, 1_000);
    let Outcome::InvariantViolated { trace, .. } = &report.outcome else {
        panic!("not a violation: {:?}", report.outcome)
    };
    let key = |i, b| Value::Tuple(vec![Value::Int(i), Value::Bool(b)]);
    let t = Value::Map(vec![
        (key(0, false), Value::Int(0)),
        (key(0, true), Value::Int(6)),
        (key(1, false), Value::Int(5)),
        (key(1, true), Value::Int(0)),
    ]);
    assert_eq!(trace[2].fields, [t, map(&[(-1, 7), (0, 0), (1, 8)]), Value::Int(2)]);
}

#[test]
fn an_initial_state_outside_its_types_counts_unless_a_constraint_excludes_it() {
    let check = |constraints: &str| {
        let source = format!(
            "struct State {{ m: Map<0..2, Int> }}
            impl State {{
                action init() -> State {{ State {{ m: {{ k -> k for k in {{0, 1, 2}} }} }} }}
                action next(self) -> State {{ self }}
                fn small(self) -> Bool {{ self.m.len() < 3 }}
                fn has_two(self) -> Bool {{ self.m[2] == 2 }}
            }}
            model m {{ init = State::init; next = State::next; constraints = [{constraints}]; }}"
        );
        let report = check_capped(&load(&source, "m"), 1_000);
        let Outcome::InvariantViolated { name, trace } = &report.outcome else {
            panic!("not a violation: {:?}", report.outcome)
        };
        assert_eq!(name, "State.m: Map<0..=1, Int>");
        assert_eq!(trace[0].fields, [map(&[(0, 0), (1, 1), (2, 2)])]);
        (report.distinct, report.generated, report.depth)
    };
    assert_eq!(check(""), (1, 1, 1));
    assert_eq!(check("State::has_two"), (1, 1, 1));
    assert_eq!(check("State::small"), (0, 1, 0), "excluded");
}

#[test]
fn maps_compare_in_slots_as_they_do_whole() {
    // Exercises `Inst::MapEq` on both backends (JIT inline unrolled, JIT inline loop for
    // >8 slots, JIT helper, and VM): equal maps, differing values (including last slot),
    // absent keys, empty maps, chained puts (later put wins), put of a missing key, key
    // outside domain, tuple keys, and `x in m.keys()`.
    let source = "type Big = 0..12;
        type Pair = (0..2, Bool);
        struct State {
            m: Map<0..3, Int>,
            big: Map<Big, Int>,
            t: Map<Pair, Int>,
            step: Int,
        }
        impl State {
            action init() -> State {
                State {
                    m: {},
                    big: { k -> 0 for k: Big },
                    t: { k -> 0 for k: Pair },
                    step: 0,
                }
            }
            action next(self) -> State {
                if self.step == 0 {
                    // Empty == empty, then populate key 0.
                    Self { ..self, m: self.m.update(0, 10), step: 1 }
                } else if self.step == 1 {
                    // Add missing key 1 and overwrite key 0 via chained updates; also flip last Big slot.
                    Self {
                        ..self,
                        m: self.m.update(1, 20).update(0, 30),
                        big: self.big.update(11, 9),
                        t: self.t.update((1, true), 5),
                        step: 2,
                    }
                } else if self.step == 2 {
                    // Remove key 0 (ABSENT) and check equality with absent slots.
                    Self { ..self, m: self.m.remove(0), step: 3 }
                } else {
                    self
                }
            }
            fn check_step(self, next: State) -> Bool {
                if self.step == 0 {
                    // Empty maps, missing key put, out-of-domain put, and `in keys()`.
                    self.m == {}
                    && self.m == self.m
                    && !(next.m == self.m)
                    && next.m != self.m
                    && next.m == self.m.update(0, 10)
                    && self.m.update(0, 10) == next.m
                    && !(next.m == self.m.update(0, 10).update(99, 1))
                    && !(next.m == self.m.update(99, 1))
                    && !(next.m == self.m.update(4294967296, 10))
                    && (next.big, next.t) == (self.big, self.t)
                    && 0 in next.m.keys()
                    && !(0 in self.m.keys())
                    && !(1 in next.m.keys())
                    && !(4294967296 in next.m.keys())
                } else if self.step == 1 {
                    // Chained puts where later put wins, last-slot difference in Big (>8 slots),
                    // and tuple-keyed slot map comparison.
                    next.m == self.m.update(0, 999).update(1, 20).update(0, 30)
                    && !(next.m == self.m.update(0, 30).update(1, 20).update(0, 999))
                    && !(next.big == self.big)
                    && next.big == self.big.update(11, 9)
                    && !(next.t == self.t)
                    && next.t == self.t.update((1, true), 5)
                    && (1, true) in next.t.keys()
                } else if self.step == 2 {
                    // Absent vs present, absent == absent, slot vs materialized map.
                    !(next.m == self.m)
                    && next.m == { 1 -> 20 }
                    && { 1 -> 20 } == next.m
                    && !(next.m == { 0 -> 30, 1 -> 20 })
                    && next.m.update(0, 30) == self.m
                    && next.big == self.big
                    && next.t == self.t
                } else {
                    next.m == self.m && next.big == self.big && next.t == self.t
                }
            }
        }
        model m {
            init = State::init;
            next = State::next;
            deadlock = false;
            step_properties = [State::check_step];
        }";
    let report = common::check_both(&load(source, "m"));
    assert_eq!(report.outcome, Outcome::Ok, "{report:?}");
    assert_eq!((report.distinct, report.depth), (4, 4));

    // Overflow on `next` side: `next.m` has key 2 (outside `0..2`), so `next.m == self.m.update(2, 1)`
    // must be `true` in `step_constraints` and `next.m == self.m` must be `false`.
    let ov_next = growing(
        "fn c(self, next: State) -> Bool {
            next.m.len() < 3 || (next.m == self.m.update(2, 1) && !(next.m == self.m))
        }",
        "model m { init = State::init; next = State::next; step_constraints = [State::c]; }",
    );
    assert!(matches!(ov_next.outcome, Outcome::InvariantViolated { .. }), "{ov_next:?}");
    assert_eq!((ov_next.distinct, ov_next.depth), (3, 3));

    // Overflow on `cur` side via initial state outside its types, compared in `constraints`.
    let ov_cur_src = "struct State { m: Map<0..2, Int> }
        impl State {
            action init() -> State { State { m: {0 -> 0, 2 -> 5} } }
            action next(self) -> State { self }
            fn c(self) -> Bool { self.m == {0 -> 0, 2 -> 5} && !(self.m == {0 -> 0}) }
        }
        model m { init = State::init; next = State::next; constraints = [State::c]; }";
    let ov_cur = common::check_both(&load(ov_cur_src, "m"));
    assert!(matches!(ov_cur.outcome, Outcome::InvariantViolated { .. }), "{ov_cur:?}");
    assert_eq!((ov_cur.distinct, ov_cur.depth), (1, 1));
}

#[test]
fn an_update_that_fails_still_fails_inside_a_comparison() {
    // Even though `next.m` already differs from `self.m` at key 1, the fallible update value
    // `1 / 0` must still be evaluated before comparing.
    let source = "struct State { m: Map<0..2, Int> }
        impl State {
            action init() -> State { State { m: {0 -> 0, 1 -> 0} } }
            action next(self) -> State { Self { ..self, m: self.m.update(1, 1) } }
            fn p(self, next: State) -> Bool { next.m == self.m.update(0, 1 / 0) }
        }
        model m { init = State::init; next = State::next; step_properties = [State::p]; }";
    let report = common::check_both(&load(source, "m"));
    let Outcome::Error { message, .. } = &report.outcome else {
        panic!("expected division by zero error, got {:?}", report.outcome);
    };
    assert!(message.contains("division by zero"), "{message}");
}

#[test]
fn a_constant_tuple_key_reads_its_slot() {
    // Keys (0, 0), (0, 1), (1, 0) and (1, 1), of which (1, 1) is missing.
    let check = |holds: &str| {
        let source = format!(
            "struct State {{ m: Map<(0..2, 0..2), Int>, done: Bool }}
            impl State {{
                action init() -> State {{
                    State {{ m: {{ (0, 0) -> 1, (0, 1) -> 2, (1, 0) -> 3 }}, done: false }}
                }}
                action next(self) -> State {{ Self {{ ..self, done: true }} }}
                fn holds(self) -> Bool {{ !self.done || ({holds}) }}
            }}
            model m {{ init = State::init; next = State::next; invariants = [State::holds]; }}"
        );
        check_capped(&load(&source, "m"), 1_000).outcome
    };
    let missing = |holds: &str| match check(holds) {
        Outcome::Error { message, .. } => {
            assert_eq!(message, "evaluating State::holds: the key isn't in the map", "{holds}")
        }
        outcome => panic!("{holds}: not an error: {outcome:?}"),
    };
    // Present, each in its own slot.
    assert_eq!(
        check("self.m[(0, 0)] == 1 && self.m[(0, 1)] == 2 && self.m[(1, 0)] == 3"),
        Outcome::Ok
    );
    assert_eq!(check("self.m.contains_key((1, 0)) && !self.m.contains_key((1, 1))"), Outcome::Ok);
    // Absent, and outside the slots.
    missing("self.m[(1, 1)] == 0");
    missing("self.m[(2, 0)] == 0");
    missing("self.m[(0, 2)] == 3");
    missing("self.m[(0, -1)] == 0");
    assert_eq!(check("!self.m.contains_key((2, 0)) && !self.m.contains_key((0, 2))"), Outcome::Ok);

    // The key (2, 0) puts the state outside its types: the map is held whole, and the slot of
    // (0, 1) keeps what it had.
    let program = load(
        "struct State { m: Map<(0..2, 0..2), Int> }
        impl State {
            action init() -> State { State { m: { (0, 1) -> 2 } } }
            action next(self) -> State {
                require self.m.len() == 1;
                Self { m: self.m.update((2, 0), 5).update((0, 1), 7) }
            }
            fn c(self, next: State) -> Bool {
                next.m[(0, 1)] == 7 && next.m[(2, 0)] == 5 && !next.m.contains_key((1, 0))
            }
        }
        model m { init = State::init; next = State::next; step_constraints = [State::c]; }",
        "m",
    );
    let report = check_capped(&program, 1_000);
    assert!(matches!(report.outcome, Outcome::InvariantViolated { .. }), "{report:?}");
    assert_eq!(report.distinct, 2);
}

#[test]
fn dynamic_tuple_slots_check_membership_before_reading_or_writing() {
    use spock_engine::{Backend, Options, check_on};
    let source = r#"
struct State { counts:Map<(0..2,Bool),Int>, n:Int }
impl State {
    action init()->State { State {counts:{ k -> 0 for k:(0..2,Bool) },n:0} }
    action next(self)->State {
        if self.n==4 { self } else {
            let k = (self.n / 2,self.n % 2 == 1);
            require self.counts.contains_key(k);
            Self { ..self, counts:self.counts.update(k,self.counts[k]+1),n:self.n+1 }
        }
    }
    fn valid(self)->Bool {
        self.n!=4 || (self.counts[(0,false)]==1 && self.counts[(0,true)]==1
            && self.counts[(1,false)]==1 && self.counts[(1,true)]==1)
    }
}
model m { init=State::init;next=State::next;invariants=[State::valid]; }
"#;
    let check = |src: &str| {
        let p = load(src, "m");
        let opts = Options { workers: 1, sleep: false, ..Options::exact() };
        let reference = check_on(&p, &opts, Backend::Vm);
        let got = check_on(&p, &opts, Backend::default());
        assert_eq!(got.outcome, reference.outcome);
        assert_eq!(got.distinct_by_depth, reference.distinct_by_depth);
        assert_eq!(got.generated, reference.generated);
        got
    };
    let ok = check(source);
    assert_eq!(ok.outcome, Outcome::Ok);
    assert_eq!((ok.distinct, ok.generated), (5, 6));
    let missing = source.replace("self.n==4", "self.n==5");
    assert!(matches!(check(&missing).outcome, Outcome::Deadlock { .. }));
    let read = missing.replace("require self.counts.contains_key(k);", "");
    assert!(matches!(check(&read).outcome, Outcome::Error { .. }));
    let write = read.replace("self.counts[k]+1", "1");
    assert!(matches!(check(&write).outcome, Outcome::InvariantViolated { .. }));

    // A state field forces a dynamic lookup even for an already interned
    // tuple outside the domain. It must miss, never alias the last key.
    let before = source
        .replace("struct State {", "const PRIOR: (Int,Bool); struct State { prior:(Int,Bool),")
        .replace("State {counts:", "State {prior:PRIOR, counts:")
        .replace("let k = (self.n / 2,self.n % 2 == 1);", "let k = self.prior;")
        .replace("model m {", "model m { const PRIOR=(-1,false);");
    assert!(matches!(check(&before).outcome, Outcome::Deadlock { .. }));
    let nested = source
        .replace("(0..2,Bool)", "((0..2,Bool),Bool)")
        .replace("self.n % 2 == 1);", "self.n % 2 == 1); let k2=(k,true);")
        .replace("contains_key(k)", "contains_key(k2)")
        .replace(".update(k,", ".update(k2,")
        .replace("counts[k]", "counts[k2]")
        .replace("counts[(", "counts[((")
        .replace(")]==1", "),true)]==1");
    let r = check(&nested);
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!((r.distinct, r.generated), (5, 6));
}
