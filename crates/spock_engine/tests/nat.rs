//! Natural numbers (RFD0018): exact states and boundary errors on both CPU backends.

use spock_engine::{Backend, Options, Outcome, Report, Value, check_on, trace};
use spock_ir::{Event, Program, Seen};

const BACKENDS: [Backend; 2] = [Backend::Vm, Backend::MachineCode];

fn load(source: &str) -> Program {
    spock_types::load("nat.spock", source, None)
        .unwrap_or_else(|d| panic!("{}", d.render("nat.spock", source)))
}

fn check_both(program: &Program) -> Report {
    let options =
        Options { workers: 1, progress: false, max_distinct: None, expected_distinct: None };
    let [vm, native] = BACKENDS.map(|b| check_on(program, &options, b));
    assert_eq!(vm.outcome, native.outcome);
    assert_eq!(
        (vm.distinct, vm.generated, vm.depth),
        (native.distinct, native.generated, native.depth)
    );
    vm
}

const COUNTER: &str = r#"
    struct State { n: Nat, m: Map<Bool, Nat>, history: Seq<Nat> }
    impl State {
        action init() -> State { State { n: 0, m: {false -> 0, true -> 0}, history: [0] } }
        action tick(self) -> State {
            require self.n < 2;
            Self { n: self.n + 1, m: self.m.update(true, self.n + 1), history: self.history.push(self.n + 1) }
        }
        action next(self) -> State { self.tick() }
        fn before_two(self) -> Bool { self.n < 2 }
        fn safe(self) -> Bool {
            self.n == self.m[true] && self.history.len() == self.n + 1 &&
            self.m[false] == 0 && -self.n <= 0 && self.n - (self.n + 1) == -1
        }
    }
    model m {
        init = State::init; next = State::next;
        invariants = [State::safe, State::before_two]; deadlock = false;
    }
"#;

#[test]
fn native_and_vm_have_the_same_exact_natural_states() {
    let report = check_both(&load(COUNTER));
    let Outcome::InvariantViolated { name, trace } = report.outcome else { panic!("{report:?}") };
    assert_eq!(name, "State::before_two");
    assert_eq!((report.distinct, report.depth, trace.len()), (3, 3, 3));
    for (n, state) in trace.iter().enumerate() {
        let n = n as i64;
        assert_eq!(
            state.fields,
            vec![
                Value::Int(n),
                Value::Map(vec![
                    (Value::Bool(false), Value::Int(0)),
                    (Value::Bool(true), Value::Int(n))
                ]),
                Value::Seq((0..=n).map(Value::Int).collect()),
            ]
        );
    }
}

const BOUNDARIES: &str = r#"
    type Payload = | Count(Nat) | Empty
    struct Box { value: Nat }
    struct State { input: Int, n: Nat }
    fn natural(i: Nat) -> Bool { true }
    fn result(i: Int) -> Nat { i }
    fn recursive(i: Int) -> Nat { if i > -1 { recursive(i - 1) } else { i } }
    impl State {
        action init() -> State { State { input: -1, n: 0 } }
        action next(self) -> State { self }
        fn exercise(self) -> Bool { BODY }
    }
    model m { init = State::init; next = State::next; invariants = [State::exercise]; }
"#;

#[test]
fn negative_values_fail_at_every_nat_boundary_without_clamping_or_wrapping() {
    for body in [
        "natural(self.input)",
        "result(self.input) == 0",
        "recursive(1) == 0",
        "let n: Nat = self.input; n == 0",
        "let s: Seq<Nat> = [self.input]; s.len() == 1",
        "let s: Set<Nat> = {self.input}; s.len() == 1",
        "let m: Map<Nat, Bool> = {self.input -> true}; m.len() == 1",
        "let m: Map<Bool, Nat> = {true -> self.input}; m.len() == 1",
        "let o: Option<Nat> = Some(self.input); o != None",
        "let b = Box { value: self.input }; b.value == 0",
        "let p = Count(self.input); p != Empty",
        "let t: (Nat, Bool) = (self.input, true); t.0 == 0",
        "let m: Map<Bool, Nat> = {true -> 0}; m.update(false, self.input).len() == 2",
        "let s: Seq<Nat> = [0]; s.push(self.input).len() == 2",
        "let s: Seq<Nat> = [0]; s.update(0, self.input).len() == 1",
        "self.input.to_nat() == 0",
        // A checked boundary still evaluates when its result isn't used.
        "let _: Nat = self.input; true",
    ] {
        let source = BOUNDARIES.replace("BODY", body);
        let report = check_both(&load(&source));
        let Outcome::Error { message, span: Some(span), .. } = report.outcome else {
            panic!("{body}: {report:?}");
        };
        assert!(message.contains("-1 is not a Nat"), "{body}: {message}");
        let at = &source[span.lo as usize..span.hi as usize];
        assert!(at.contains("self.input") || at == "i", "{body}: {at}");
    }
}

#[test]
fn negative_container_values_cannot_be_laundered_into_nested_nat_types() {
    for body in [
        "let s: Set<Int> = {self.input}; let n: Set<Nat> = s; n.len() == 1",
        "let m: Map<Bool, Int> = {true -> self.input}; let n: Map<Bool, Nat> = m; n.len() == 1",
        "let o: Option<Int> = Some(self.input); let n: Option<Nat> = o; n != None",
        "let t: (Int, Bool) = (self.input, true); let n: (Nat, Bool) = t; n.0 == 0",
        "let s: Set<Map<Bool, Int>> = {{true -> self.input}}; let n: Set<Map<Bool, Nat>> = s; n.len() == 1",
    ] {
        let report = check_both(&load(&BOUNDARIES.replace("BODY", body)));
        assert!(
            matches!(report.outcome, Outcome::Error { ref message, .. }
            if message.contains("-1 is not a Nat")),
            "{body}: {report:?}"
        );
    }
}

#[test]
fn subtraction_rejects_negative_successors_even_behind_a_state_constraint() {
    let spec = r#"
        struct State { n: Nat }
        impl State {
            action init() -> State { State { n: 0 } }
            action next(self) -> State { Self { n: self.n - 1 } }
            fn in_search(self) -> Bool { self.n >= 0 }
        }
        model m { init = State::init; next = State::next; constraints = [State::in_search]; }
    "#;
    let report = check_both(&load(spec));
    assert!(
        matches!(report.outcome, Outcome::Error { ref message, ref trace, .. }
        if message.contains("-1 is not a Nat") && trace.len() == 1),
        "{report:?}"
    );
}

#[test]
fn comparisons_membership_and_int_arithmetic_do_not_cross_a_boundary() {
    let source = BOUNDARIES.replace(
        "BODY",
        r#"
        let s: Set<Nat> = {0, 1};
        let m: Map<Nat, Bool> = {0 -> true};
        let n: Nat = 1;
        let x = if n == 1 { n } else { -1 };
        let y = {n, -1};
        let z = s | {-1};
        self.input < n && n != (if true { -1 } else { 0 }) &&
        !(self.input in s) && !m.contains_key(self.input) && m.remove(self.input) == m &&
        (s - {self.input}) == s && (s & {-1, 0}) == {0} &&
        x == 1 && -1 in y && -1 in z && z.min() == -1 &&
        n - 2 == -1 && -n == -1 && 0 - 1 == -1 &&
        self.input / 2 == 0 && self.input % 2 == -1
    "#,
    );
    assert_eq!(check_both(&load(&source)).outcome, Outcome::Ok);
}

#[test]
fn native_representation_limits_are_errors_not_language_upper_bounds() {
    let max = COUNTER
        .replace("n: 0,", "n: 9223372036854775807,")
        .replace("require self.n < 2;", "")
        .replace("invariants = [State::safe, State::before_two];", "");
    let report = check_both(&load(&max));
    assert!(
        matches!(report.outcome, Outcome::Error { ref message, .. }
        if message.contains("integer overflow")),
        "{report:?}"
    );
    let bad_const = COUNTER.replace("struct State", "const N: Nat = 0 - 1;\nstruct State");
    let report = check_both(&load(&bad_const));
    assert!(
        matches!(report.outcome, Outcome::Error { ref message, .. }
        if message.contains("evaluating the constant N") && message.contains("-1 is not a Nat")),
        "{report:?}"
    );
}

#[test]
fn traces_and_public_events_reject_negative_nats() {
    let program = load(&COUNTER.replace("invariants = [State::safe, State::before_two];", ""));
    let json = r#"{"state":{"n":0}}
{"action":"tick","state":{"n":1}}
{"action":"tick","state":{"n":2}}"#;
    let text = "1  State::init\n   n = 0\n2  State::tick\n   n = 1\n3  State::tick\n   n = 2\n";
    let json = spock_types::trace(&program, "nat.jsonl", json).unwrap();
    let text = spock_types::trace(&program, "nat.txt", text).unwrap();
    for backend in BACKENDS {
        let run = |events: &[Event]| {
            let mut session =
                trace::Session::open_on(&program, &trace::Options::default(), backend).unwrap();
            for event in events {
                session.push(event).unwrap();
            }
            session.behavior().unwrap()
        };
        assert_eq!(run(&json.events), run(&text.events));
        let mut session =
            trace::Session::open_on(&program, &trace::Options::default(), backend).unwrap();
        let bad = Event {
            action: None,
            line: 1,
            stutter: false,
            derived: Seen::Unknown,
            state: Seen::Fields(vec![Seen::Is(Value::Int(-1)), Seen::Unknown, Seen::Unknown]),
        };
        let error = session.push(&bad).unwrap_err();
        assert!(
            matches!(error.outcome, trace::Outcome::Error { ref message, .. }
            if message.contains("expected a value of Nat, found -1")),
            "{error:?}"
        );
    }
}
