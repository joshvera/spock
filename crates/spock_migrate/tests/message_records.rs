use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn verify(source: &str, invariant: &str, expected: fn(&Outcome) -> bool, count: Option<u64>) {
    for optimize in [true, false] {
        let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {invariant}\n");
        let m = migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        assert!(m.diagnostics.is_empty(), "{:?}\n{}", m.diagnostics, m.code);
        let p = spock_types::load("messages.spock", &m.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, max_distinct: Some(64), ..Options::exact() });
        assert!(r.unchecked.is_empty());
        assert!(expected(&r.outcome), "{r:?}\n{}", m.code);
        if let Some(n) = count {
            assert_eq!(r.distinct, n);
        }
    }
}

#[test]
fn an_early_consumer_does_not_take_field_types_from_an_unrelated_record() {
    let source = r#"---- MODULE FieldOrder ----
VARIABLES pending, meta
Init == pending = {} /\ meta = [owner |-> [num |-> 1]]
Receive == \E m \in pending :
              /\ m.owner = "A"
              /\ pending' = pending \ {m}
              /\ UNCHANGED meta
Send == /\ pending' = pending \cup {[owner |-> "A", counter |-> 2]}
        /\ UNCHANGED meta
Next == Receive \/ Send
Good == meta.owner.num = 1 /\ \A m \in pending : m.counter = 2
Bad == pending = {}
===="#;
    verify(source, "Good", |o| matches!(o, Outcome::Ok), Some(2));
    verify(
        source,
        "Bad",
        |o| matches!(o,Outcome::InvariantViolated { trace,.. } if trace.len()==2),
        Some(2),
    );
}

#[test]
fn untagged_record_set_preserves_every_producer_and_requires_fields_only_when_read() {
    let source = r#"---- MODULE Mixed ----
EXTENDS Naturals
VARIABLE q
Init == q = {}
PushA == q' = q \cup {[packet |-> "a", count |-> 1]}
PushB == q' = q \cup {[packet |-> "b", count |-> 2, confirmed |-> TRUE]}
PushC == q' = q \cup {[packet |-> "c", text |-> "ok"]}
PushD == q' = q \cup {[packet |-> "d", ready |-> TRUE]}
Next == PushA \/ PushB \/ PushC \/ PushD
Good == \A m \in q :
            IF m.packet = "a" THEN m.count = 1
            ELSE IF m.packet = "b" THEN m.confirmed /\ m.count = 2
            ELSE IF m.packet = "c" THEN m.text = "ok" ELSE m.ready
Bad == \A m \in q : m.packet # "b"
Missing == \A m \in q : m.count > 0
===="#;
    verify(source, "Good", |o| matches!(o, Outcome::Ok), Some(16));
    verify(
        source,
        "Bad",
        |o| matches!(o, Outcome::InvariantViolated { trace, .. } if trace.len() == 2),
        None,
    );
    verify(source, "Missing", |o| matches!(o, Outcome::Error { .. }), None);
}

#[test]
fn dynamically_indexed_projection_keeps_the_source_tuple() {
    let source = r#"---- MODULE Smoke ----
EXTENDS Naturals, Sequences
VARIABLE snap
Entry == [obs |-> << <<"a">>, <<"b">> >>, ready |-> TRUE]
Summary(v) == [obs |-> v.obs]
Init == snap = Summary(Entry)
Next == UNCHANGED snap
Good == \A i \in 1..2 : snap.obs[i][1] = (IF i = 1 THEN "a" ELSE "b")
Bad == \A i \in 1..2 : snap.obs[i][1] = "a"
===="#;
    verify(source, "Good", |o| matches!(o, Outcome::Ok), Some(1));
    verify(
        source,
        "Bad",
        |o| matches!(o, Outcome::InvariantViolated { trace, .. } if trace.len() == 1),
        Some(1),
    );
}

#[test]
fn membership_of_a_message_value_uses_the_complete_tagged_set() {
    let source = r#"---- MODULE Inbox ----
EXTENDS Naturals
VARIABLES msgs
Packets == [kind : {"read"}, key : 1..2] \cup [kind : {"write"}, key : 1..2, val : 1..2]
TypeOK == msgs \subseteq Packets
Init == msgs = {}
Send(m) == /\ m.key = 1
           /\ msgs' = msgs \cup {m}
Next == Send([kind |-> "read", key |-> 1]) \/ Send([kind |-> "write", key |-> 1, val |-> 2])
Present(m) == m \in msgs
Good == TypeOK /\ \A m \in msgs : Present(m)
Bad == \A m \in Packets : ~Present(m)
===="#;
    verify(source, "Good", |o| matches!(o, Outcome::Ok), Some(4));
    verify(
        source,
        "Bad",
        |o| matches!(o,Outcome::InvariantViolated{trace,..} if trace.len()==2),
        None,
    );
}
