//! Integer arithmetic on literals and constants, a set, sequence, tuple, struct or constructor
//! of them, or a range between them, is built once when compiling. These check that each such
//! value is the one written and the same word as the value built while checking, and that
//! arithmetic that fails, or a range too large to build when compiling, is still an error only
//! where it is evaluated. Every value is by hand.

mod common;

use spock_engine::{Outcome, Value};

use common::{check_both, load};

/// One step from `z = 0` sets `a` to `literal` and `b` to `built`, which reads the state, both
/// of type `ty`. The invariant `differ` fails on the step if the two are the same word; then
/// this returns what the trace shows for `a`.
fn same(ty: &str, literal: &str, built: &str) -> Value {
    let source = format!(
        "type Color = | Red | Green | Blue
        type Shape = | Dot | Line {{ len: Int }}
        struct Point {{ x: Int, y: Int }}
        const N: Int;
        const M: Int;
        struct State {{ done: Bool, z: Int, a: Option<{ty}>, b: Option<{ty}> }}
        impl State {{
            action init() -> State {{ State {{ done: false, z: 0, a: None, b: None }} }}
            action next(self) -> State {{
                require !self.done;
                Self {{ ..self, done: true, a: Some({literal}), b: Some({built}) }}
            }}
            fn differ(self) -> Bool {{ !self.done || self.a != self.b }}
        }}
        model m {{
            const N = 3;
            const M = 5;
            init = State::init;
            next = State::next;
            invariants = [State::differ];
        }}"
    );
    let report = check_both(&load(&source, "m"));
    let Outcome::InvariantViolated { name, trace } = &report.outcome else {
        panic!("{literal}: not the same as {built}: {:?}", report.outcome);
    };
    assert_eq!(name, "State::differ", "{literal}");
    let Value::Ctor(_, 1, payload) = &trace[1].fields[2] else {
        panic!("{literal}: not Some: {:?}", trace[1].fields[2]);
    };
    payload[0].clone()
}

fn ints(ns: &[i64]) -> Vec<Value> {
    ns.iter().map(|n| Value::Int(*n)).collect()
}

#[test]
fn sets_are_sorted_without_duplicates() {
    let v = same("Set<Int>", "{3, 1, 3, 2}", "{3 + self.z, 1, 3, 2}");
    assert_eq!(v, Value::Set(ints(&[1, 2, 3])));
    assert_eq!(same("Set<Int>", "{}", "{self.z} - {0}"), Value::Set(vec![]));
    let big = "{9223372036854775807, N}";
    let v = same("Set<Int>", big, "{9223372036854775806 + 1 + self.z, N}");
    assert_eq!(v, Value::Set(ints(&[3, 9223372036854775807])));
    // Shorter sets first, then element by element.
    let v = same("Set<Set<Int>>", "{{1, 2}, {2}, {1}}", "{{1, 2}, {2 + self.z}, {1}}");
    let sets = [ints(&[1]), ints(&[2]), ints(&[1, 2])];
    assert_eq!(v, Value::Set(sets.into_iter().map(Value::Set).collect()));
}

#[test]
fn sequences_keep_their_order_and_duplicates() {
    let v = same("Seq<Int>", "[2, 1, 2, N]", "[2, 1 + self.z, 2, N]");
    assert_eq!(v, Value::Seq(ints(&[2, 1, 2, 3])));
    assert_eq!(same("Seq<Int>", "[]", "[self.z].tail()"), Value::Seq(vec![]));
}

#[test]
fn tuples_structs_and_constructors() {
    let v = same("(Int, Bool, Color)", "(N, true, Blue)", "(N + self.z, true, Blue)");
    let Value::Tuple(fields) = v else { panic!("not a tuple: {v:?}") };
    assert_eq!(fields[..2], [Value::Int(3), Value::Bool(true)]);
    assert!(matches!(fields[2], Value::Ctor(_, 2, ref payload) if payload.is_empty()));
    let v = same("Point", "Point { x: 1, y: N }", "Point { x: 1, y: N + self.z }");
    assert!(matches!(v, Value::Struct(_, ref fields) if *fields == ints(&[1, 3])), "{v:?}");
    let v = same("Shape", "Line { len: N }", "Line { len: N + self.z }");
    assert!(matches!(v, Value::Ctor(_, 1, ref payload) if *payload == ints(&[3])), "{v:?}");
    let v = same("Set<Shape>", "{Line { len: 2 }, Dot}", "{Line { len: 2 + self.z }, Dot}");
    let Value::Set(shapes) = v else { panic!("not a set: {v:?}") };
    assert!(matches!(&shapes[..], [Value::Ctor(_, 0, _), Value::Ctor(_, 1, _)]), "{shapes:?}");
}

#[test]
fn ranges_between_literals_and_constants() {
    let v = same("Set<Int>", "1..=N", "(1 + self.z)..=N");
    assert_eq!(v, Value::Set(ints(&[1, 2, 3])));
    assert_eq!(same("Set<Int>", "0..N", "self.z..N"), Value::Set(ints(&[0, 1, 2])));
    assert_eq!(same("Set<Int>", "5..=4", "(5 + self.z)..=4"), Value::Set(vec![]));
    assert_eq!(
        same("Set<Int>", "(1..=N) - {2}", "(1..=N) - {2 + self.z}"),
        Value::Set(ints(&[1, 3]))
    );
    // Ranges of 4,096 integers are built when compiling, longer ones when checking.
    assert_eq!(same("Int", "(0..=4095).len()", "(self.z..=4095).len()"), Value::Int(4096));
    assert_eq!(same("Int", "(0..=4096).len()", "(self.z..=4096).len()"), Value::Int(4097));
}

#[test]
fn arithmetic_on_literals_and_constants() {
    // `/` rounds toward zero, and `%` takes the dividend's sign.
    let e = "N * 4 - 7 / 2 + -7 % N";
    assert_eq!(same("Int", e, &format!("{e} + self.z")), Value::Int(8));
    let v = same("Set<Int>", "{N - 1, -M, M}", "{N - 1 + self.z, -M, M}");
    assert_eq!(v, Value::Set(ints(&[-5, 2, 5])));
    // Comparisons aren't arithmetic: they are compiled as they were.
    assert_eq!(same("Bool", "N - 1 == 2", "N - 1 == 2 + self.z"), Value::Bool(true));
    assert_eq!(same("Bool", "M < N", "M < N + self.z"), Value::Bool(false));
    assert_eq!(same("Set<Int>", "1..N - 1", "(1 + self.z)..N - 1"), Value::Set(ints(&[1])));
    let v = same("Int", "9223372036854775806 + 1", "9223372036854775806 + 1 + self.z");
    assert_eq!(v, Value::Int(9223372036854775807));
}

#[test]
fn remainder_by_a_constant_power_of_two_keeps_the_dividends_sign() {
    for (x, d, expected) in [
        (-9i64, 8i64, -1i64),
        (-8, 8, 0),
        (-7, 8, -7),
        (-1, -8, -1),
        (9, -8, 1),
        (-7, 1, 0),
        (-(1 << 55), -1, 0),
        (-(1 << 55) + 1, -(1 << 55), -(1 << 55) + 1),
        (i64::MAX, 8, 7),
        (i64::MIN, 8, 0),
    ] {
        let built = format!("(self.z + ({x})) % ({d})");
        assert_eq!(same("Int", &expected.to_string(), &built), Value::Int(expected), "{built}");
    }
    assert_eq!(fails("n: (self.n + (-9223372036854775807 - 1)) % -1"), "integer overflow");
    assert_eq!(fails("n: self.n % 0"), "division by zero");
}

/// Arithmetic that overflows or divides by zero is an error only where it is evaluated.
#[test]
fn arithmetic_that_fails_fails_only_when_evaluated() {
    for e in ["9223372036854775807 + 1", "7 / (N - 3)", "N % 0", "(-9223372036854775807 - 1) / -1"]
    {
        let not_taken = format!("if self.z == 1 {{ {e} }} else {{ 7 }}");
        assert_eq!(same("Int", &not_taken, "7 + self.z"), Value::Int(7), "{e}");
    }
    for (e, message) in [
        ("9223372036854775807 + 1", "integer overflow"),
        ("7 / (N - 3)", "division by zero"),
        ("N % 0", "division by zero"),
        ("(-9223372036854775807 - 1) / -1", "integer overflow"),
    ] {
        assert_eq!(fails(&format!("n: {e}")), message, "{e}");
    }
}

#[test]
fn membership_in_a_literal_set() {
    let v = same("Bool", "Blue in {Red, Blue}", "self.z == 0");
    assert_eq!(v, Value::Bool(true));
    let v = same("Bool", "Green in {Red, Blue}", "self.z != 0");
    assert_eq!(v, Value::Bool(false));
}

/// The error of the step from the initial state that makes `update`, without its prefix.
fn fails(update: &str) -> String {
    let source = format!(
        "const N: Int;
        struct State {{ done: Bool, n: Int }}
        impl State {{
            action init() -> State {{ State {{ done: false, n: 0 }} }}
            action next(self) -> State {{
                require !self.done;
                Self {{ ..self, done: true, {update} }}
            }}
        }}
        model m {{ const N = 3; init = State::init; next = State::next; }}"
    );
    let report = check_both(&load(&source, "m"));
    let Outcome::Error { message, trace, .. } = report.outcome else {
        panic!("{update}: not an error: {:?}", report.outcome);
    };
    assert_eq!(trace.len(), 1, "{update}");
    let prefix = "computing the successors of a state: ";
    message.strip_prefix(prefix).unwrap_or_else(|| panic!("{update}: {message}")).to_string()
}

/// A range too large to build is an error only where it is evaluated.
#[test]
fn a_range_too_large_to_build_fails_only_when_evaluated() {
    let not_taken = "if self.z == 1 { (0..=99999999).len() } else { 7 }";
    assert_eq!(same("Int", not_taken, "7 + self.z"), Value::Int(7));
    let many = "the set 0..=99999999 has more elements than spock builds";
    assert_eq!(fails("n: (0..=99999999).len()"), many);
}
