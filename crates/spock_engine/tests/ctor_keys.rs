//! Sets and maps keyed by constructors with integer payloads, negative ones among them
//! (leostera/spock#90). A constructor with a payload of at most 34 bits is one word, whose raw
//! bits put a negative payload after the others, while spock's order puts it first. A search
//! by the raw bits missed such a key: a union added it twice, and an update left the old value
//! in sight. A constructor with a wider payload is in the store, so sets here hold both.

mod common;

use spock_engine::{Backend, Options, Outcome, check_on};

use common::load;

/// The least and the greatest payload a constructor's word holds.
const LO: i64 = -(1 << 33);
const HI: i64 = (1 << 33) - 1;

/// Checks that each claim holds, on both backends. A claim may read `self.neg` (-1),
/// `self.lo` ([`LO`]) and `self.hi` ([`HI`]), which keep it from being worked out before the
/// check.
fn holds(claims: &[String]) {
    let fns: String = claims
        .iter()
        .enumerate()
        .map(|(i, claim)| format!("fn c{i}(self) -> Bool {{ {claim} }}\n"))
        .collect();
    let names: Vec<String> = (0..claims.len()).map(|i| format!("State::c{i}")).collect();
    let source = format!(
        "type Key = K(Int) | L(Int);
        struct State {{ neg: Int, lo: Int, hi: Int }}
        impl State {{
            action init() -> State {{ State {{ neg: -1, lo: {LO}, hi: {HI} }} }}
            action next(self) -> State {{ self }}
            {fns}
        }}
        model m {{ init = State::init; next = State::next; invariants = [{}]; }}",
        names.join(", ")
    );
    let program = load(&source, "m");
    let options = Options { workers: 1, progress: false, ..Options::default() };
    for backend in [Backend::MachineCode, Backend::Vm] {
        let report = check_on(&program, &options, backend);
        if let Outcome::InvariantViolated { name, .. } = &report.outcome {
            let failed = names.iter().position(|n| name.ends_with(n.as_str()));
            panic!("{backend:?}: false: {}", failed.map_or(name.as_str(), |i| &claims[i]));
        }
        assert_eq!(report.outcome, Outcome::Ok, "{backend:?}");
    }
}

fn claims(claims: &[&str]) -> Vec<String> {
    claims.iter().map(|c| c.to_string()).collect()
}

#[test]
fn a_singleton_is_not_added_twice() {
    holds(&claims(&[
        "({Key::K(self.neg), Key::K(0)} | {Key::K(self.neg)}).len() == 2",
        "({Key::K(0)} | {Key::K(self.neg)}) == {Key::K(self.neg), Key::K(0)}",
        "({Key::K(self.neg), Key::K(0)} - {Key::K(self.neg)}) == {Key::K(0)}",
        "({Key::K(0), Key::L(self.neg)} | {Key::L(self.neg)}).len() == 2",
    ]));
}

#[test]
fn members_are_found_among_more_than_are_scanned() {
    // A set is scanned up to 32 elements by the runtime and 128 by machine code, a map up to
    // 128 pairs, and searched in order past that.
    for (from, to) in [(-1, 32), (-100, 100), (-200, 200)] {
        let set = format!("{{Key::K(i) for i in ({from} + self.neg + 1)..{to}}}");
        let map = format!("{{k -> 7 for k in {set}}}");
        holds(&[
            format!("all i in {from}..{to} {{ Key::K(i) in {set} }}"),
            format!("!(Key::K({to}) in {set}) && !(Key::K({from} - 1) in {set})"),
            format!("all i in {from}..{to} {{ ({set} | {{Key::K(i)}}).len() == {set}.len() }}"),
            format!("all i in {from}..{to} {{ {map}[Key::K(i)] == 7 }}"),
            format!("all i in {from}..{to} {{ {map}.update(Key::K(i), 9).len() == {set}.len() }}"),
        ]);
    }
}

#[test]
fn a_map_update_replaces_the_value() {
    let m = "{Key::K(self.neg) -> 1, Key::K(0) -> 2}.update(Key::K(self.neg), 9)";
    holds(&[
        format!("{m}.len() == 2"),
        format!("{m}[Key::K(self.neg)] == 9"),
        format!("{m}[Key::K(0)] == 2"),
        format!("{m} == {{Key::K(0) -> 2, Key::K(self.neg) -> 9}}"),
    ]);
}

#[test]
fn the_least_and_greatest_payloads_keep_their_order() {
    // In spock's order, with the first and the last too wide for a word.
    let keys = [
        "Key::K(self.lo - 1)",
        "Key::K(self.lo)",
        "Key::K(self.neg)",
        "Key::K(0)",
        "Key::K(self.hi)",
        "Key::K(self.hi + 1)",
        "Key::L(self.lo)",
        "Key::L(self.neg)",
        "Key::L(0)",
    ];
    let set = format!("{{{}}}", keys.join(", "));
    let map = format!("{{k -> 0 for k in {set}}}");
    let mut all = vec![format!("{set}.len() == {}", keys.len())];
    for key in keys {
        all.push(format!("{key} in {set}"));
        all.push(format!("({set} | {{{key}}}) == {set}"));
        all.push(format!("({set} - {{{key}}} | {{{key}}}) == {set}"));
        all.push(format!("{map}.update({key}, 9).len() == {}", keys.len()));
        all.push(format!("{map}.update({key}, 9)[{key}] == 9"));
    }
    holds(&all);
}
