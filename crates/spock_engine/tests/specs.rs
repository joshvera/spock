//! The ports in `specs/`, lowered by the front end and checked with 1 and 4 workers. The
//! expected answers are TLC's (2026.11.28) on the TLA+ specs they were ported from: the
//! verdict, and the distinct states and depth of a complete run or the length of the
//! counterexample (RFD0003's parity rule). Ports that take more than a second in a debug build
//! (game_of_life, lamport_mutex, bakery, paxos_commit) are left to the oracle and the
//! benchmarks.

use spock_engine::{Options, Outcome, Report, check};

/// What TLC answers on the original spec.
enum Tlc {
    /// A complete run: distinct states and depth.
    Ok(u64, u32),
    /// An invariant violated, with a shortest counterexample of this many states.
    Invariant(&'static str, usize),
}

fn check_port(file: &str, model: &str) -> Report {
    let path = format!("{}/../../specs/{file}", env!("CARGO_MANIFEST_DIR"));
    let source = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let program = spock_types::load(&path, &source, Some(model))
        .unwrap_or_else(|d| panic!("{}", d.render(&path, &source)));
    let options = |workers| Options {
        workers,
        progress: false,
        max_distinct: Some(1_000_000),
        expected_distinct: None,
    };
    let one = check(&program, &options(1));
    let four = check(&program, &options(4));
    let summary = |r: &Report| (r.distinct, r.generated, r.depth, r.outcome.clone());
    assert_eq!(summary(&one), summary(&four), "{file}: 1 and 4 workers disagree");
    one
}

fn assert_tlc(file: &str, model: &str, tlc: Tlc) {
    let report = check_port(file, model);
    match (tlc, &report.outcome) {
        (Tlc::Ok(distinct, depth), Outcome::Ok) => {
            assert_eq!((report.distinct, report.depth), (distinct, depth), "{file}");
        }
        (Tlc::Invariant(expected, length), Outcome::InvariantViolated { name, trace }) => {
            assert!(name.ends_with(expected), "{file}: {name} isn't {expected}");
            assert_eq!(trace.len(), length, "{file}: the counterexample's length");
        }
        (_, outcome) => panic!("{file}: TLC's answer differs from {outcome:?}"),
    }
}

#[test]
fn die_hard() {
    assert_tlc("die_hard.spock", "die_hard", Tlc::Invariant("not_solved", 7));
}

#[test]
fn tcommit() {
    assert_tlc("tcommit.spock", "three_rms", Tlc::Ok(34, 7));
}

#[test]
fn two_phase() {
    assert_tlc("two_phase.spock", "three_rms", Tlc::Ok(288, 11));
}

/// The manifest says depth 10, but TLC itself (2026.11.28.004411, rev 40a7882) reports 9 on
/// EWD840.cfg, with and without its properties, as a brute-force search does. TLC finds no
/// error in its temporal properties, with the refinement's fairness, and neither does spock.
#[test]
fn ewd840() {
    assert_tlc("ewd840.spock", "ring_of_3", Tlc::Ok(302, 9));
    assert!(check_port("ewd840.spock", "ring_of_3").unchecked.is_empty());
}

#[test]
fn peterson() {
    assert_tlc("peterson.spock", "two_procs", Tlc::Ok(42, 11));
}

#[test]
fn simple_allocator() {
    assert_tlc("simple_allocator.spock", "three_clients", Tlc::Ok(400, 6));
}

#[test]
fn hanoi() {
    assert_tlc("hanoi.spock", "five_disks", Tlc::Invariant("not_solved", 32));
}

#[test]
fn queens() {
    assert_tlc("queens.spock", "four", Tlc::Invariant("no_solutions", 5));
}

#[test]
fn missionaries_and_cannibals() {
    assert_tlc("missionaries_and_cannibals.spock", "three_each", Tlc::Invariant("solution", 12));
}

#[test]
fn dining_philosophers() {
    assert_tlc("dining_philosophers.spock", "five", Tlc::Ok(58, 6));
}

#[test]
fn chang_roberts() {
    assert_tlc("chang_roberts.spock", "three", Tlc::Ok(137, 10));
}

#[test]
fn paxos() {
    assert_tlc("paxos.spock", "one_acceptor", Tlc::Ok(25, 9));
}
