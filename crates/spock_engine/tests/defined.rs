//! `Builtin::Defined`, which `--cover` wraps each goal in: its argument, or false where
//! evaluating the argument is undefined. A limit is still an error. The undefined error may
//! happen in calls and loops the region began, which end with it: a recursive call's saved
//! registers come back, and the code after the region runs as if they had returned. Both
//! backends agree.
//!
//! No spec writes it, so each test wraps the body of each function named `defined_*` in it.

mod common;

use spock_engine::{Backend, ErrorKind, Options, Outcome, Report, check_on};
use spock_ir::{Builtin, Expr, ExprKind, Program};

use common::load;

/// `source`'s `model`, with the body of each function named `defined_*` wrapped in
/// `Builtin::Defined`.
fn wrapped(source: &str, model: &str) -> Program {
    let mut program = load(source, model);
    for f in &mut program.fns {
        if f.name.contains("defined_") {
            let (ty, span) = (f.body.ty, f.body.span);
            let body =
                std::mem::replace(&mut f.body, Expr { kind: ExprKind::Bool(false), ty, span });
            f.body = Expr { kind: ExprKind::Builtin(Builtin::Defined, vec![body]), ty, span };
        }
    }
    program
}

/// The report of both backends, with 1 and 4 workers, which must agree.
fn check(program: &Program) -> Report {
    let options = |workers| Options {
        workers,
        progress: false,
        max_distinct: Some(10_000),
        expected_distinct: None,
    };
    let reports: Vec<Report> = [Backend::MachineCode, Backend::Vm]
        .into_iter()
        .flat_map(|b| [1, 4].map(|w| check_on(program, &options(w), b)))
        .collect();
    let summary = |r: &Report| (r.distinct, r.generated, r.depth, r.outcome.clone());
    for r in &reports[1..] {
        assert_eq!(summary(r), summary(&reports[0]), "the backends or workers disagree");
    }
    reports.into_iter().next().expect("a report")
}

/// The state counts `n` up to 4 over a map with only the key 0. Each `defined_*` function is
/// undefined somewhere, and the invariant says where it is false.
const UNDEFINED: &str = "
// Undefined at the bottom of the recursion when `k` isn't a key.
fn look(m: Map<Int, Int>, k: Int, n: Int) -> Int { if n == 0 { m[k] } else { look(m, k, n - 1) } }

// `x` is set before the recursive call that fails, so the region's end must put back the
// interrupted call's `x`: f(1) = 10, f(2) = 21, f(3) = 31.
fn f(n: Int, m: Map<Int, Int>) -> Int {
    let x = n * 10;
    if n == 0 { m[7] } else { x + (if defined_g(n, m) { 1 } else { 0 }) }
}
fn defined_g(n: Int, m: Map<Int, Int>) -> Bool { f(n - 1, m) >= 0 }

fn defined_inner(m: Map<Int, Int>, k: Int) -> Bool { m[k] == 5 }

struct State { n: Int, m: Map<Int, Int> }

impl State {
    action init() -> State { State { n: 0, m: { 0 -> 5 } } }
    action next(self) -> State { Self { ..self, n: if self.n < 4 { self.n + 1 } else { 4 } } }
    // Branches of an action: an undefined branch yields nothing, whichever comes first.
    action bad_first(self) -> State { any { Self { ..self, n: self.m[9] }, self } }
    action bad_last(self) -> State { any { self, Self { ..self, n: self.m[9] } } }
    action all_bad(self) -> State { any { Self { ..self, n: self.m[9] }, Self { ..self, n: self.m[8] } } }
    action choice(self) -> State { any k in 0..=2 { Self { ..self, n: self.m[2 - k] } } }
    action no_choice(self) -> State { any k in 1..=2 { Self { ..self, n: self.m[k] } } }
    // A bound action whose branch the rest of this one runs in: the region it is in ends
    // when `enabled` finds the successor.
    action bound(self) -> State {
        let t = self.bad_first();
        Self { ..t, n: t.n }
    }
    fn defined_bad_first(self) -> Bool { enabled(self.bad_first()) }
    fn defined_bad_last(self) -> Bool { enabled(self.bad_last()) }
    fn defined_all_bad(self) -> Bool { enabled(self.all_bad()) }
    fn defined_choice(self) -> Bool { enabled(self.choice()) }
    fn defined_no_choice(self) -> Bool { enabled(self.no_choice()) }
    fn defined_bound(self) -> Bool { enabled(self.bound()) }
    fn branches(self) -> Bool {
        self.defined_bad_first() && self.defined_bad_last() && !self.defined_all_bad()
            && self.defined_choice() && !self.defined_no_choice()
            && self.defined_bound() && self.defined_bound() && self.defined_key() == (self.n == 0)
    }
    fn defined_key(self) -> Bool { self.m[self.n] == 5 }
    fn defined_deep(self) -> Bool { look(self.m, self.n, 3) == 5 }
    fn defined_loop(self) -> Bool { all k in 0..=self.n { self.m[k] == 5 } }
    fn defined_choose(self) -> Bool { (choose k in 1..=self.n { k > 0 }) > 0 }
    // A region in a region: the inner one catches, and the outer one goes on.
    fn defined_outer(self) -> Bool { !defined_inner(self.m, self.n) || self.n == 0 }
    fn holds(self) -> Bool {
        self.defined_key() == (self.n == 0)
            && self.defined_deep() == (self.n == 0)
            && self.defined_loop() == (self.n == 0)
            && self.defined_choose() == (self.n > 0)
            && self.defined_outer()
            && f(1, self.m) == 10
            && f(2, self.m) == 21
            && f(3, self.m) == 31
            && look(self.m, 0, 3) == 5
            && self.branches()
    }
}

model counts {
    init = State::init;
    next = State::next;
    invariants = [State::holds];
}
";

#[test]
fn defined_is_false_where_its_argument_is_undefined() {
    let report = check(&wrapped(UNDEFINED, "counts"));
    assert_eq!(report.outcome, Outcome::Ok);
    assert_eq!(report.distinct, 5);
}

#[test]
fn enabled_outside_defined_is_strict() {
    let source =
        UNDEFINED.replace("invariants = [State::holds]", "invariants = [State::strict]").replace(
            "fn defined_key(self)",
            "fn strict(self) -> Bool { enabled(self.bad_first()) }\n    fn defined_key(self)",
        );
    let report = check(&wrapped(&source, "counts"));
    let Outcome::Error { kind, .. } = &report.outcome else {
        panic!("expected an error, got {:?}", report.outcome);
    };
    assert_eq!(*kind, ErrorKind::Undefined);
}

/// After `enabled` leaves the regions of a bound action's branch by finding a successor, an
/// undefined value is an error again.
#[test]
fn regions_end_when_enabled_finds_a_successor() {
    let source = UNDEFINED.replace("invariants = [State::holds]", "invariants = [State::after]")
        .replace(
            "fn defined_key(self)",
            "fn after(self) -> Bool { self.defined_bound() && self.m[9] == 0 }\n    fn defined_key(self)",
        );
    let report = check(&wrapped(&source, "counts"));
    let Outcome::Error { kind, .. } = &report.outcome else {
        panic!("expected an error, got {:?}", report.outcome);
    };
    assert_eq!(*kind, ErrorKind::Undefined);
}

#[test]
fn an_undefined_value_outside_defined_is_an_undefined_error() {
    let report = check(&load(UNDEFINED, "counts"));
    let Outcome::Error { message, kind, .. } = &report.outcome else {
        panic!("expected an error, got {:?}", report.outcome);
    };
    assert_eq!(*kind, ErrorKind::Undefined, "{message}");
}

const LIMIT: &str = "
fn deep(n: Int) -> Int { if n == 0 { 0 } else { 1 + deep(n - 1) } }

struct State { n: Int }

impl State {
    action init() -> State { State { n: 0 } }
    action next(self) -> State {
        require self.n < 1;
        Self { n: self.n + 1 }
    }
    fn defined_deep(self) -> Bool { deep(200000) == 200000 }
    fn defined_big(self) -> Bool { (0..=100000000).len() > 0 }
    fn holds(self) -> Bool { self.defined_deep() }
    fn builds(self) -> Bool { self.defined_big() }
}

model recursion {
    init = State::init;
    next = State::next;
    invariants = [State::holds];
}

model range {
    init = State::init;
    next = State::next;
    invariants = [State::builds];
}
";

#[test]
fn defined_does_not_catch_a_limit() {
    for model in ["recursion", "range"] {
        let report = check(&wrapped(LIMIT, model));
        let Outcome::Error { message, kind, .. } = &report.outcome else {
            panic!("{model}: expected an error, got {:?}", report.outcome);
        };
        assert_eq!(*kind, ErrorKind::Limit, "{model}: {message}");
    }
}
