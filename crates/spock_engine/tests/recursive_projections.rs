//! Recursive helpers in invariants must agree in the interpreter and native code.
use spock_engine::{Backend, Options, Outcome, check_on};

fn assert_outcome(source: &str, expected: Outcome) {
    let program = spock_types::load("recursive.spock", source, None)
        .unwrap_or_else(|e| panic!("{}", e.render("recursive.spock", source)));
    for backend in [Backend::Vm, Backend::MachineCode] {
        let report = check_on(&program, &Options { workers: 1, ..Options::exact() }, backend);
        assert_eq!(report.outcome, expected);
    }
}

#[test]
fn tail_arguments_read_the_old_parameters_together() {
    assert_outcome(
        r#"
fn exchange(a: Int, b: Int, n: Int) -> Int {
    if n == 0 { a } else { exchange(b, a, n - 1) }
}
fn rotate(a: Int, b: Int, c: Int, n: Int) -> Int {
    if n == 0 { 100*a + 10*b + c } else { rotate(b, c, a, n - 1) }
}
struct State { k: Int }
impl State {
    action init() -> State { State { k: 2 } }
    action next(self) -> State { self }
    fn ok(self) -> Bool {
        exchange(1, 2, self.k) == 1 && rotate(1, 2, 3, self.k) == 312
    }
}
model test {
    init = State::init;
    next = State::next;
    invariants = [State::ok];
}
"#,
        Outcome::Ok,
    );
}

#[test]
fn repeated_map_reads_respect_the_key_and_each_call_frame() {
    assert_outcome(
        r#"
struct Row { pc: Int, points: Seq<Int> }
struct State { rows: Map<Int, Row>, start: Int }
impl State {
    action init() -> State {
        State {
            rows: { 1 -> Row { pc: 2, points: [4] }, 2 -> Row { pc: 1, points: [7] } },
            start: 1,
        }
    }
    action next(self) -> State { self }
    fn total(self, p: Int, k: Int) -> Int {
        if k == 0 { 0 } else if self.rows[p].pc == 1 || self.rows[p].pc == 2 {
            self.total(self.rows[p].pc, k - 1) + self.rows[p].points[0]
        } else { 0 }
    }
    fn ok(self) -> Bool {
        self.total(self.start, 3) == 15 && self.rows[2].points[0] == 7
    }
}
model test {
    init = State::init;
    next = State::next;
    invariants = [State::ok];
}
"#,
        Outcome::Ok,
    );
}

#[test]
fn a_skipped_read_does_not_initialize_a_later_projection() {
    let source = r#"
struct State { values: Seq<Int>, skip: Bool }
impl State {
    action init() -> State { State { values: [0], skip: true } }
    action next(self) -> State { self }
    fn ok(self) -> Bool {
        if self.skip || self.values[1] == 0 { self.values[1] == 0 } else { false }
    }
}
model test {
    init = State::init;
    next = State::next;
    invariants = [State::ok];
}
"#;
    let program = spock_types::load("skipped.spock", source, None)
        .unwrap_or_else(|e| panic!("{}", e.render("skipped.spock", source)));
    for backend in [Backend::Vm, Backend::MachineCode] {
        let report = check_on(&program, &Options { workers: 1, ..Options::exact() }, backend);
        assert!(matches!(report.outcome, Outcome::Error { .. }), "{:?}", report.outcome);
    }
}

#[test]
fn recursive_method_on_a_new_state_receives_its_own_fields() {
    assert_outcome(
        r#"
struct State { x: Int }
impl State {
    action init() -> State { State { x: 3 } }
    action next(self) -> State { self }
    fn bump(self, n: Int) -> Int {
        if n == 0 { self.x } else {
            let other = State { x: self.x + 1 };
            other.bump(n - 1)
        }
    }
    fn ok(self) -> Bool { self.bump(2) == 5 && self.x == 3 }
}
model test {
    init = State::init;
    next = State::next;
    invariants = [State::ok];
}
"#,
        Outcome::Ok,
    );
}

#[test]
fn a_field_only_read_by_a_recursive_method_still_invalidates_the_invariant() {
    let source = r#"
struct State { n: Int, x: Int }
impl State {
    action init() -> State { State { n: 2, x: 0 } }
    action next(self) -> State { Self { ..self, x: 1 } }
    fn at_end(self, left: Int) -> Int {
        if left == 0 { self.x } else { self.at_end(left - 1) }
    }
    fn ok(self) -> Bool { self.at_end(self.n) == 0 }
}
model test {
    init = State::init;
    next = State::next;
    invariants = [State::ok];
}
"#;
    let program = spock_types::load("dependencies.spock", source, None)
        .unwrap_or_else(|e| panic!("{}", e.render("dependencies.spock", source)));
    for backend in [Backend::Vm, Backend::MachineCode] {
        let report = check_on(&program, &Options { workers: 1, ..Options::exact() }, backend);
        let Outcome::InvariantViolated { trace, .. } = report.outcome else {
            panic!("{:?}", report.outcome)
        };
        assert_eq!(trace.len(), 2);
    }
}

#[test]
fn a_tail_loop_keeps_the_receiver_only_when_every_arm_forwards_it() {
    assert_outcome(
        r#"
struct State { x: Int }
impl State {
    action init() -> State { State { x: 4 } }
    action next(self) -> State { self }
    fn swap(self, a: Int, b: Int, left: Int) -> Int {
        if left == 0 { self.x + a } else { self.swap(b, a, left - 1) }
    }
    fn switch(self, left: Int) -> Int {
        if left == 0 { self.x } else if left == 1 {
            let other = State { x: self.x + 1 };
            other.switch(0)
        } else {
            self.switch(left - 1)
        }
    }
    fn ok(self) -> Bool { self.swap(1, 2, self.x) == 5 && self.switch(self.x) == 5 }
}
model test {
    init = State::init;
    next = State::next;
    invariants = [State::ok];
}
"#,
        Outcome::Ok,
    );
}
