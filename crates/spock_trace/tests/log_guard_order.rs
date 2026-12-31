#![cfg(feature = "log")]

use std::{sync::Barrier, thread};

use spock_trace::{Trace, log::capture};

fn record(action: &str) {
    log::info!(target: "spock", action = action; "");
}

fn expected(actions: &[&str]) -> Vec<String> {
    let trace = Trace::new();
    for action in actions {
        trace.step(action, (), ());
    }
    trace.lines()
}

#[test]
fn dropping_outer_first_keeps_inner_live_and_never_revives_outer() {
    let outer = capture();
    let a = outer.trace().clone();
    record("first");
    let inner = capture();
    let b = inner.trace().clone();

    drop(outer);
    record("middle");
    drop(inner);
    record("last");

    assert_eq!((a.lines(), b.lines()), (expected(&["first"]), expected(&["middle"])));
}

#[test]
fn dropping_inner_restores_outer() {
    let outer = capture();
    record("before");
    let inner = capture();
    let trace = inner.trace().clone();
    record("inner");
    drop(inner);
    record("after");

    assert_eq!(trace.lines(), expected(&["inner"]));
    assert_eq!(outer.trace().lines(), expected(&["before", "after"]));
}

#[test]
fn into_trace_removes_only_the_middle_guard() {
    let outer = capture();
    let middle = capture();
    record("middle");
    let inner = capture();
    let trace = middle.into_trace();
    record("inner");
    let inner_trace = inner.into_trace();
    record("outer");

    assert_eq!(trace.lines(), expected(&["middle"]));
    assert_eq!(inner_trace.lines(), expected(&["inner"]));
    assert_eq!(outer.trace().lines(), expected(&["outer"]));
}

#[test]
fn dropping_a_guard_on_another_thread_leaves_that_threads_capture_alone() {
    let guard = capture();
    let trace = guard.trace().clone();
    thread::spawn(move || {
        let local = capture();
        drop(guard);
        record("local");
        assert_eq!(local.trace().lines(), expected(&["local"]));
    })
    .join()
    .unwrap();
    record("after");
    assert!(trace.is_empty());
}

#[test]
fn overlapping_captures_are_isolated_by_thread() {
    let barrier = Barrier::new(2);
    thread::scope(|scope| {
        for action in ["left", "right"] {
            let barrier = &barrier;
            scope.spawn(move || {
                let guard = capture();
                barrier.wait();
                record(action);
                barrier.wait();
                assert_eq!(guard.trace().lines(), expected(&[action]));
            });
        }
    });
}
