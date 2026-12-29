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
