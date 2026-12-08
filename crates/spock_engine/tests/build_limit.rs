//! A comprehension builds no more than the runtime builds of anything else: a set or a map of
//! more than 2^24 elements is an error where it is evaluated, as a range of as many is, and
//! what its loops collect meanwhile stays bounded (the audit's P2-AY: a comprehension over a
//! range looped over it without building it, and so without the range's check).
//!
//! The limit is on the set, not on the loops: a filter or a value that leaves fewer elements
//! passes, however many times the loops run. A comprehension over a set or a map that exists
//! has no more elements than it, and is never refused.
//!
//! Machine code pushes a word itself while its builder has room, and calls the function the
//! VM's loop runs otherwise, so both are checked. A debug build takes seconds to loop 2^24
//! times on the VM, or to sort as many words, so those tests are ignored in one:
//! `cargo gc test --release -p spock_engine --test build_limit` runs them all.

mod common;

use spock_engine::{Backend, Options, Outcome, Report, check_on};

use common::load;

/// 2^24, the most elements of a set or a map the runtime builds.
const MAX: i64 = 1 << 24;

/// One step to a state whose invariant is `holds`, which reads `self.n`.
fn check(n: i64, holds: &str, backend: Backend) -> Report {
    let source = format!(
        "struct State {{ done: Bool, n: Int }}
        impl State {{
            action init() -> State {{ State {{ done: false, n: {n} }} }}
            action next(self) -> State {{ require !self.done; Self {{ ..self, done: true }} }}
            fn holds(self) -> Bool {{ !self.done || {holds} }}
        }}
        model m {{
            init = State::init; next = State::next; invariants = [State::holds];
            deadlock = false;
        }}"
    );
    let options =
        Options { workers: 1, progress: false, max_distinct: Some(10), expected_distinct: None };
    check_on(&load(&source, "m"), &options, backend)
}

fn passes(n: i64, holds: &str, backend: Backend) {
    let report = check(n, holds, backend);
    assert_eq!(report.outcome, Outcome::Ok, "{holds} with n = {n} on {backend:?}");
    assert_eq!(report.distinct, 2);
}

fn fails(n: i64, holds: &str, backend: Backend) -> String {
    match check(n, holds, backend).outcome {
        Outcome::Error { message, .. } => message,
        outcome => panic!("{holds} with n = {n} on {backend:?}: not an error: {outcome:?}"),
    }
}

const SET: &str = "evaluating State::holds: this set has more elements than spock builds";
const MAP: &str = "evaluating State::holds: this map has more keys than spock builds";

fn a_set_over_a_range(backend: Backend) {
    // As many elements as a range may have, and one more: `1..=n` has `n`.
    passes(MAX, "{ y for y in 1..=self.n }.len() == self.n", backend);
    assert_eq!(fails(MAX + 1, "{ y for y in 1..=self.n }.len() == self.n", backend), SET);
    assert_eq!(fails(MAX + 1, "{ y for y in 0..self.n }.len() == self.n", backend), SET);
    // The range itself says which set it is.
    let range = "evaluating State::holds: the set 1..=16777217 has more elements than spock builds";
    assert_eq!(fails(MAX + 1, "(1..=self.n).len() == self.n", backend), range);
}

fn a_map_over_a_range(backend: Backend) {
    passes(MAX, "{ k -> 0 for k in 1..=self.n }.len() == self.n", backend);
    assert_eq!(fails(MAX + 1, "{ k -> 0 for k in 1..=self.n }.len() == self.n", backend), MAP);
}

/// A filter: 2^24 + 1 iterations, two elements.
fn a_filter_leaves_fewer_elements_than_the_loop_ran(backend: Backend) {
    passes(MAX + 1, "{ y for y in 1..=self.n if y % 16777216 == 1 } == {1, 16777217}", backend);
}

fn a_value_leaves_fewer_elements_than_the_loops_ran(backend: Backend) {
    // 2^25 + 1 iterations fill the builder, which drops its duplicates and goes on.
    passes(2 * MAX + 1, "{ y % 3 for y in 1..=self.n } == {0, 1, 2}", backend);
    // Several binders: 4,097^2 pairs are over 2^24, their sums are 8,193.
    passes(4096, "{ a + b for a in 0..=self.n, b in 0..=self.n }.len() == 8193", backend);
}

fn a_set_of_several_binders(backend: Backend) {
    // 4,097^2 distinct sums of a and 4,097 times b: one over 2^24, plus 8,192.
    let pairs = "{ a * 4097 + b for a in 0..=self.n, b in 0..=self.n }.len() > 0";
    assert_eq!(fails(4096, pairs, backend), SET);
    // 4,096^2 are 2^24 exactly.
    passes(
        4095,
        "{ a * 4096 + b for a in 0..=self.n, b in 0..=self.n }.len() == 16777216",
        backend,
    );
}

/// A range is counted by its bounds, not built to be counted: a loop that counted one each
/// time round kept every set it built until the check ended, 128 MB each at 2^24 elements
/// (the audit's residual of P2-AY). It has as many elements as the set would, and one too
/// large to build is still the error it was.
fn a_range_is_counted_by_its_bounds(backend: Backend) {
    passes(MAX, "(1..=self.n).len() == self.n && (0..self.n).len() == self.n", backend);
    passes(
        5,
        "(self.n..=5).len() == 1 && (self.n..=4).len() == 0 && (self.n..5).len() == 0",
        backend,
    );
    passes(
        -3,
        "(self.n..=3).len() == 7 && (self.n..3).len() == 6 && (3..=self.n).len() == 0",
        backend,
    );
    let inclusive =
        "evaluating State::holds: the set 1..=16777217 has more elements than spock builds";
    assert_eq!(fails(MAX + 1, "(1..=self.n).len() == self.n", backend), inclusive);
    let exclusive =
        "evaluating State::holds: the set 0..16777217 has more elements than spock builds";
    assert_eq!(fails(MAX + 1, "(0..self.n).len() == self.n", backend), exclusive);
    // The bounds are evaluated first, in order, as when the set was built.
    let zero = "evaluating State::holds: division by zero";
    assert_eq!(fails(0, "((1 / self.n)..=99999999).len() == 0", backend), zero);
}

#[test]
fn both_backends_count_a_range_by_its_bounds() {
    a_range_is_counted_by_its_bounds(Backend::MachineCode);
    a_range_is_counted_by_its_bounds(Backend::Vm);
}

#[test]
fn machine_code_builds_a_set_over_a_range_within_the_limit() {
    a_set_over_a_range(Backend::MachineCode);
}

#[test]
fn machine_code_builds_a_map_over_a_range_within_the_limit() {
    a_map_over_a_range(Backend::MachineCode);
}

#[test]
fn machine_code_counts_the_elements_a_filter_leaves() {
    a_filter_leaves_fewer_elements_than_the_loop_ran(Backend::MachineCode);
}

#[test]
#[cfg_attr(debug_assertions, ignore = "sorts 2^25 words: seconds in a debug build")]
fn machine_code_counts_the_elements_a_value_leaves() {
    a_value_leaves_fewer_elements_than_the_loops_ran(Backend::MachineCode);
}

#[test]
#[cfg_attr(debug_assertions, ignore = "sorts 2^24 words twice: seconds in a debug build")]
fn machine_code_builds_a_set_of_several_binders_within_the_limit() {
    a_set_of_several_binders(Backend::MachineCode);
}

#[test]
#[cfg_attr(debug_assertions, ignore = "2^24 iterations of the VM's loop: seconds in a debug build")]
fn the_loop_builds_a_set_over_a_range_within_the_limit() {
    a_set_over_a_range(Backend::Vm);
}

#[test]
#[cfg_attr(debug_assertions, ignore = "2^24 iterations of the VM's loop: seconds in a debug build")]
fn the_loop_builds_a_map_over_a_range_within_the_limit() {
    a_map_over_a_range(Backend::Vm);
}

#[test]
#[cfg_attr(debug_assertions, ignore = "2^24 iterations of the VM's loop: seconds in a debug build")]
fn the_loop_counts_the_elements_a_filter_leaves() {
    a_filter_leaves_fewer_elements_than_the_loop_ran(Backend::Vm);
}

#[test]
#[cfg_attr(debug_assertions, ignore = "2^25 iterations of the VM's loop: seconds in a debug build")]
fn the_loop_counts_the_elements_a_value_leaves() {
    a_value_leaves_fewer_elements_than_the_loops_ran(Backend::Vm);
}

#[test]
#[cfg_attr(debug_assertions, ignore = "2^24 iterations of the VM's loop: seconds in a debug build")]
fn the_loop_builds_a_set_of_several_binders_within_the_limit() {
    a_set_of_several_binders(Backend::Vm);
}

/// A comprehension over a collection that exists is as big as it at most, so it is never
/// refused, and the code that hoists statements out of loops may move it (`Hoist::can_fail`).
#[test]
fn a_comprehension_over_a_set_that_exists_is_never_refused() {
    for backend in [Backend::MachineCode, Backend::Vm] {
        passes(1000, "{ y + 1 for y in { x for x in 1..=self.n } }.len() == self.n", backend);
        passes(1000, "{ k -> k for k in { x for x in 1..=self.n } }.len() == self.n", backend);
    }
}
