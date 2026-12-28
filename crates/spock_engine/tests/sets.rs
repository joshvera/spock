//! A set with one element more or less, `s | {x}`, `{x} | s` and `s - {x}`, is built without
//! building `{x}`. These check what each gives, that `{x} - s` stays a difference, and that the
//! operands are still evaluated in order: each spec errs in both, and the first one's error is
//! the one reported. Every value is by hand.

mod common;

use spock_engine::{Outcome, Report, Value};

use common::{check_both, load};

/// One step from `s = {1, 3}`, `z = 0` and `n = 99999999`, setting `out` to `value`; the
/// invariant fails on the step, so the trace shows `out`.
fn check(value: &str) -> Report {
    let source = format!(
        "struct State {{ done: Bool, s: Set<Int>, out: Set<Int>, z: Int, n: Int }}
        impl State {{
            action init() -> State {{
                State {{ done: false, s: {{1, 3}}, out: {{}}, z: 0, n: 99999999 }}
            }}
            action next(self) -> State {{
                require !self.done;
                Self {{ ..self, done: true, out: {value} }}
            }}
            fn waiting(self) -> Bool {{ !self.done }}
        }}
        model m {{ init = State::init; next = State::next; invariants = [State::waiting]; }}"
    );
    check_both(&load(&source, "m"))
}

fn out(value: &str) -> Vec<i64> {
    let report = check(value);
    let Outcome::InvariantViolated { trace, .. } = &report.outcome else {
        panic!("{value}: not a violation: {:?}", report.outcome);
    };
    let Value::Set(elements) = &trace[1].fields[2] else {
        panic!("{value}: not a set: {:?}", trace[1].fields[2]);
    };
    elements
        .iter()
        .map(|e| match e {
            Value::Int(n) => *n,
            other => panic!("{value}: not an integer: {other:?}"),
        })
        .collect()
}

fn error(value: &str) -> String {
    match check(value).outcome {
        Outcome::Error { message, .. } => message,
        outcome => panic!("{value}: not an error: {outcome:?}"),
    }
}

#[test]
fn a_set_with_one_element_more_or_less() {
    assert_eq!(out("self.s | {2}"), [1, 2, 3]);
    assert_eq!(out("{2} | self.s"), [1, 2, 3]);
    assert_eq!(out("self.s | {3}"), [1, 3]);
    assert_eq!(out("{0} | {5}"), [0, 5]);
    assert_eq!(out("self.s - {3}"), [1]);
    assert_eq!(out("self.s - {2}"), [1, 3]);
}

#[test]
fn one_element_without_a_set_is_still_a_difference() {
    assert_eq!(out("{3} - self.s"), Vec::<i64>::new());
    assert_eq!(out("{2} - self.s"), [2]);
}

#[test]
fn the_operands_are_still_evaluated_in_order() {
    let zero = "computing the successors of a state: division by zero";
    let many = "computing the successors of a state: the set 0..=99999999 has more elements than spock builds";
    assert_eq!(error("{10 / self.z} | (0..=self.n)"), zero);
    assert_eq!(error("(0..=self.n) | {10 / self.z}"), many);
    assert_eq!(error("(0..=self.n) - {10 / self.z}"), many);
}

#[test]
fn streamed_maps_and_subsets_match_on_both_backends_and_preserve_order() {
    // Exercises:
    // - streamed `maps(K, V)` in split `init` with `StoreMapAt` (exact domain AND subset domain)
    // - streamed `S.subsets()` in `next`, `choose` (canonical shorter-first order), `all`, `exists`
    // - fused `m in maps(K, V)`, `maps(K, V).len()`, `S.subsets().len()`
    let source = "
        type K = 0..3;
        struct State {
            full: Map<K, 0..3>,
            partial: Map<K, 0..2>,
            picked: Set<Int>,
        }
        impl State {
            action init() -> State {
                any full in maps(0..3, 0..3),
                    partial in maps(0..2, 0..2) {
                    State { full, partial, picked: {} }
                }
            }
            action next(self) -> State {
                require self.picked == {};
                let first_two = choose s in {0, 1, 2, 3}.subsets() {
                    s.len() >= 2 && 2 in s
                };
                any sub in {0, 1, 2}.subsets() {
                    require sub.len() == 2;
                    Self { ..self, picked: first_two | sub }
                }
            }
            fn inv(self) -> Bool {
                self.full in maps(0..3, 0..3)
                    && !(self.partial in maps(0..3, 0..2))
                    && self.partial in maps(0..2, 0..2)
                    && maps(0..3, 0..3).len() == 27
                    && {0, 1, 2, 3}.subsets().len() == 16
                    && (self.picked == {} || (0 in self.picked && 2 in self.picked))
                    && all m in maps(0..2, 0..2) { m[0] < 2 && m[1] < 2 }
                    && exists s in {0, 1, 2}.subsets() { s == {0, 2} }
            }
        }
        model m {
            init = State::init;
            next = State::next;
            invariants = [State::inv];
            deadlock = false;
        }
    ";
    let program = load(source, "m");
    let report = check_both(&program);
    assert_eq!(report.outcome, Outcome::Ok);
    // 27 * 4 = 108 initial states; from each, 3 subsets of size 2 of {0,1,2} union {0,2}
    // produce {0,1,2}, {0,2}, {0,1,2} -> 2 distinct picked sets ({0,2} and {0,1,2}) -> 108 * 3 = 324.
    assert_eq!(report.distinct, 324);

    // Multi-worker batched Splitter matches single-worker exact counts.
    let multi = spock_engine::check(
        &program,
        &spock_engine::Options { workers: 4, progress: false, ..spock_engine::Options::default() },
    );
    assert_eq!(multi.outcome, Outcome::Ok);
    assert_eq!(multi.distinct, report.distinct);
}

#[test]
fn successors_in_a_relation_are_the_filtered_vertices() {
    use spock_engine::{Backend, Options, check_on};

    let source = r#"
        type N;
        const N1: N;
        const N2: N;
        fn children(
            vs: Set<Option<(N, Int)>>,
            es: Set<(Option<(N, Int)>, Option<(N, Int)>)>,
            v: Option<(N, Int)>
        ) -> Set<Option<(N, Int)>> {
            { c for c in vs if (v, c) in es }
        }
        fn multi_children(
            vs: Set<Option<(N, Int)>>,
            es: Set<(Option<(N, Int)>, Option<(N, Int)>)>,
            from: Set<Option<(N, Int)>>
        ) -> Set<Option<(N, Int)>> {
            { c for c in vs if exists v in from { (v, c) in es } }
        }
        fn parents(
            vs: Set<Option<(N, Int)>>,
            es: Set<(Option<(N, Int)>, Option<(N, Int)>)>,
            v: Option<(N, Int)>
        ) -> Set<Option<(N, Int)>> {
            // Mirrored `(c, v)` must be declined by RelImage and stay exact.
            { c for c in vs if (c, v) in es }
        }
        struct State {
            vs: Set<Option<(N, Int)>>,
            es: Set<(Option<(N, Int)>, Option<(N, Int)>)>,
            step: Int,
        }
        impl State {
            action init() -> State {
                let n0: Option<(N, Int)> = None;
                let a1: Option<(N, Int)> = Some((N1, 1));
                let b1: Option<(N, Int)> = Some((N2, 1));
                let a2: Option<(N, Int)> = Some((N1, 2));
                let dangling: Option<(N, Int)> = Some((N2, 9));
                State {
                    vs: {n0, a1, b1, a2},
                    es: {
                        (a1, n0),
                        (b1, n0),
                        (a2, a1),
                        (a2, b1),
                        (a2, a2),       // self-loop
                        (a2, dangling), // dangling edge outside `vs`
                        (a1, dangling), // dangling edge outside `vs`
                    },
                    step: 0,
                }
            }
            action next(self) -> State {
                require self.step == 0;
                Self { ..self, step: 1 }
            }
            fn ok(self) -> Bool {
                let n0: Option<(N, Int)> = None;
                let a1: Option<(N, Int)> = Some((N1, 1));
                let b1: Option<(N, Int)> = Some((N2, 1));
                let a2: Option<(N, Int)> = Some((N1, 2));
                let empty_v: Set<Option<(N, Int)>> = {};
                let empty_e: Set<(Option<(N, Int)>, Option<(N, Int)>)> = {};

                // Single-source: dangling edge excluded, self-loop included.
                children(self.vs, self.es, a2) == {a1, b1, a2}
                    && children(self.vs, self.es, a1) == {n0}
                    && children(self.vs, self.es, n0) == empty_v
                    // Empty V and empty E.
                    && children(empty_v, self.es, a2) == empty_v
                    && children(self.vs, empty_e, a2) == empty_v
                    // Multi-source: empty from, singleton from, shared successor dedupe.
                    && multi_children(self.vs, self.es, empty_v) == empty_v
                    && multi_children(self.vs, self.es, {a1}) == {n0}
                    && multi_children(self.vs, self.es, {a1, b1}) == {n0}
                    && multi_children(self.vs, self.es, {a1, a2}) == {n0, a1, b1, a2}
                    && multi_children(empty_v, self.es, {a1, a2}) == empty_v
                    && multi_children(self.vs, empty_e, {a1, a2}) == empty_v
                    // Mirrored `(c, v)`.
                    && parents(self.vs, self.es, n0) == {a1, b1}
                    // Inside `all` (exercises `nest_unordered`).
                    && all c in children(self.vs, self.es, a2) { c in self.vs }
                    && all c in { c for c in self.vs if (a2, c) in self.es } { c != n0 }
                    // Direct membership in `SetOf`.
                    && (a1 in { c for c in self.vs if (a2, c) in self.es })
                    && !(n0 in { c for c in self.vs if (a2, c) in self.es })
                    && (n0 in { c for c in self.vs if exists v in {a1, b1} { (v, c) in self.es } })
            }
        }
        model m {
            type N = {n1, n2};
            const N1 = n1;
            const N2 = n2;
            init = State::init;
            next = State::next;
            invariants = [State::ok];
            deadlock = false;
        }
    "#;
    let program = load(source, "m");
    for rewrites in [false, true] {
        let opts = Options { workers: 1, progress: false, rewrites, ..Options::exact() };
        for backend in [Backend::MachineCode, Backend::Vm] {
            let report = check_on(&program, &opts, backend);
            assert_eq!(
                report.outcome,
                Outcome::Ok,
                "failed for rewrites={rewrites}, backend={backend:?}"
            );
            assert_eq!(report.distinct, 2);
        }
    }
}

#[test]
fn an_error_in_the_edges_isnt_raised_for_no_vertices() {
    use spock_engine::{Backend, Options, check_on};

    // When `V` is empty, the original comprehension `{ c for c in V if (v, c) in E }` never
    // evaluates `E`, `v`, or `vs`. The matcher must decline fallible `E`/`v`/`vs` so no
    // spurious error is raised when `V` is empty, while still raising the error when `V` is
    // non-empty.
    let ok_source = r#"
        fn bad_edges(z: Int) -> Set<(Int, Int)> {
            { (1, 10 / z) }
        }
        struct State { vs: Set<Int>, z: Int }
        impl State {
            action init() -> State { State { vs: {}, z: 0 } }
            action next(self) -> State { self }
            fn ok(self) -> Bool {
                let s1 = { c for c in self.vs if (1, c) in bad_edges(self.z) };
                let s2 = { c for c in self.vs if (10 / self.z, c) in {(1, 2)} };
                let s3 = { c for c in self.vs if exists v in {10 / self.z} { (v, c) in {(1, 2)} } };
                s1 == {} && s2 == {} && s3 == {}
            }
        }
        model m { init = State::init; next = State::next; invariants = [State::ok]; }
    "#;
    let ok_program = load(ok_source, "m");
    for rewrites in [false, true] {
        let opts = Options { workers: 1, progress: false, rewrites, ..Options::exact() };
        for backend in [Backend::MachineCode, Backend::Vm] {
            let report = check_on(&ok_program, &opts, backend);
            assert_eq!(
                report.outcome,
                Outcome::Ok,
                "spurious error for empty V with rewrites={rewrites}, backend={backend:?}"
            );
        }
    }

    let err_source = ok_source.replace("vs: {}", "vs: {1}");
    let err_program = load(&err_source, "m");
    let baseline = check_on(
        &err_program,
        &Options { workers: 1, progress: false, rewrites: false, ..Options::exact() },
        Backend::MachineCode,
    );
    assert!(
        matches!(baseline.outcome, Outcome::Error { .. }),
        "expected error: {:?}",
        baseline.outcome
    );
    for (rewrites, backend) in
        [(true, Backend::MachineCode), (false, Backend::Vm), (true, Backend::Vm)]
    {
        let opts = Options { workers: 1, progress: false, rewrites, ..Options::exact() };
        let report = check_on(&err_program, &opts, backend);
        assert_eq!(
            report.outcome, baseline.outcome,
            "error mismatch for rewrites={rewrites}, backend={backend:?}"
        );
    }
}
