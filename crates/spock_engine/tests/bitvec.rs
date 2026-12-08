mod common;

use spock_engine::{Backend, Options, Outcome, Report, Value, check_on, trace};
use spock_ir::{Event, Program, Seen};

const BACKENDS: [Backend; 2] = [Backend::Vm, Backend::MachineCode];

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

fn value(source: &str) -> Value {
    Value::BitVec(source.parse().unwrap())
}

const COUNTER: &str = r#"
    struct State { x: u64, s: i8, m: Map<u64, i8> }
    impl State {
        action init() -> State {
            State { x: 18446744073709551615u64, s: -128i8,
                    m: {18446744073709551615u64 -> -128i8, 0u64 -> 1i8} }
        }
        action advance(self) -> State {
            require self.x != 0u64;
            Self { ..self, x: self.x.wrapping_add(1u64), s: self.s >> 1i8 }
        }
        action next(self) -> State { self.advance() }
        fn safe(self) -> Bool {
            let keys = self.m.keys();
            let lo = choose n in keys { true };
            let first = choose n in {1i8, self.s, -1i8} { true };
            lo == 0u64 && first == self.s && self.s < -1i8 &&
                self.x in keys && self.m[self.x] == (if self.x == 0u64 { 1i8 } else { -128i8 }) &&
                self.x.saturating_add(1u64) != 0u64 &&
                self.s.wrapping_shr(-7i8) < 0i8 &&
                (self.x == 18446744073709551615u64 || self.x + 1u64 == 1u64) &&
                (self.s.to_i16()).to_int() < 0 &&
                (match self.x { 0u64 => self.s == -64i8, _ => self.s == -128i8, })
        }
        fn reached_initial(self) -> Bool { self.x != 0u64 }
    }
    model m {
        init = State::init;
        next = State::next;
        invariants = [State::reached_initial];
        deadlock = false;
    }
"#;

#[test]
fn fixed_width_state_map_keys_and_signed_choice() {
    // Test the safe invariant on both states, then retain the shortest failing state report.
    let source =
        COUNTER.replace("[State::reached_initial]", "[State::safe, State::reached_initial]");
    let program = common::load(&source, "m");
    let report = check_both(&program);
    let Outcome::InvariantViolated { name, trace } = report.outcome else { panic!("{report:?}") };
    assert_eq!(name, "State::reached_initial");
    assert_eq!(trace.len(), 2);
    let max = value("18446744073709551615u64");
    let min = value("-128i8");
    let zero = value("0u64");
    let map = Value::Map(vec![(zero.clone(), value("1i8")), (max.clone(), min.clone())]);
    assert_eq!(trace[0].fields, [max, min, map.clone()]);
    assert_eq!(trace[1].fields, [zero, value("-64i8"), map]);
}

const ERRORS: &str = r#"
    struct State { x: i8, u: u64 }
    impl State {
        action init() -> State { State { x: -128i8, u: 18446744073709551615u64 } }
        action next(self) -> State { self }
        fn test(self) -> Bool { BODY }
    }
    model m { init = State::init; next = State::next; invariants = [State::test]; }
"#;

#[test]
fn runtime_operator_results_are_exact() {
    let source = ERRORS.replace(
        "BODY",
        r#"
        let n = self.x + 121i8;
        let p = self.u.wrapping_add(8u64);
        n / 3i8 == -2i8 && n % 3i8 == -1i8 && -n == 7i8 &&
            (self.u & p) == 7u64 && (p | 8u64) == 15u64 && (p ^ 1u64) == 6u64 &&
            !self.u == 0u64 && (self.u << 1u64) == 18446744073709551614u64 &&
            (self.u >> 63u64) == 1u64 && p.wrapping_shl(self.u) == 9223372036854775808u64 &&
            self.x.saturating_sub(1i8) == -128i8 && self.x.saturating_mul(-1i8) == 127i8 &&
            self.u.saturating_mul(self.u) == self.u && self.u.wrapping_mul(self.u) == 1u64 &&
            p >= 7u64 && self.u > p && n <= -7i8 && p.to_int().to_u16() == 7u16
        "#,
    );
    assert_eq!(check_both(&common::load(&source, "m")).outcome, Outcome::Ok);
}

#[test]
fn runtime_errors_have_the_same_spans_on_vm_and_jit() {
    for (body, expected) in [
        ("self.x / -1i8 == 0i8", "overflow"),
        ("self.x % -1i8 == 0i8", "overflow"),
        ("self.x / 0i8 == 0i8", "division by zero"),
        ("self.x - 1i8 == 0i8", "overflow"),
        ("self.u * self.u == 0u64", "overflow"),
        ("self.x >> -1i8 == 0i8", "shift count -1"),
        ("self.u << 64u64 == 0u64", "shift count 64"),
        ("self.u.to_int() == 0", "does not fit in Int"),
        ("self.u.to_i8() == 0i8", "does not fit in i8"),
    ] {
        let source = ERRORS.replace("BODY", body);
        let report = check_both(&common::load(&source, "m"));
        let Outcome::Error { message, span: Some(span), .. } = report.outcome else {
            panic!("{body}: {report:?}");
        };
        assert!(message.contains(expected), "{body}: {message}");
        let error_at = &source[span.lo as usize..span.hi as usize];
        assert!(error_at.starts_with("self."), "{body}: {error_at:?}");
    }
}

#[test]
fn text_json_and_public_events_preserve_exact_types() {
    let source = COUNTER.replace("invariants = [State::reached_initial];", "");
    let program = common::load(&source, "m");
    let json = r#"{"state":{"x":{"type":"u64","value":"18446744073709551615"},"s":{"type":"i8","value":"-128"}}}
{"action":"advance","state":{"x":{"type":"u64","value":"0"},"s":{"type":"i8","value":"-64"}}}"#;
    let text = "1  State::init\n   x = 18446744073709551615u64\n   s = -128i8\n2  State::advance\n   x = 0u64\n   s = -64i8\n";
    let json = spock_types::trace(&program, "bits.jsonl", json).unwrap();
    let text = spock_types::trace(&program, "bits.txt", text).unwrap();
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
        for wrong in [value("0u32"), value("0i64"), Value::Int(0)] {
            let mut session =
                trace::Session::open_on(&program, &trace::Options::default(), backend).unwrap();
            let bad = Event {
                action: None,
                line: 1,
                state: Seen::Fields(vec![Seen::Is(wrong), Seen::Unknown, Seen::Unknown]),
                stutter: false,
                derived: Seen::Unknown,
            };
            let error = session.push(&bad).unwrap_err();
            assert!(
                matches!(error.outcome, trace::Outcome::Error { message, .. } if message.contains("expected a value of u64"))
            );
        }
    }
}
