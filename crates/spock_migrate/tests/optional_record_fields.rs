use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn verify(source: &str, expected_states: u64) {
    let cfg = "INIT Init\nNEXT Next\nCONSTANTS\n  Servers = {s1, s2}\n  Nil = Nil\nINVARIANTS TypeOK Good\n";
    for optimize in [false, true] {
        let m = migrate_str(source, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        let p = spock_types::load("messages.spock", &m.code, None).unwrap();
        let r = check(&p, &Options::exact());
        assert_eq!(r.outcome, Outcome::Ok, "{}", m.code);
        assert_eq!(r.distinct, expected_states);
    }
}

#[test]
fn plain_fields_and_sentinel_fields_have_one_projection_type() {
    let source = r"---- MODULE Messages ----
CONSTANTS Servers, Nil
VARIABLES msgs, dst
Plain == [src: Servers, sent: BOOLEAN]
Maybe == [src: Servers \cup {Nil}, expired: BOOLEAN]
Init == /\ msgs = {[src |-> s, sent |-> TRUE] : s \in Servers} \cup {[src |-> Nil, expired |-> FALSE]}
        /\ dst = Nil
Next == \E m \in msgs : dst' = m.src /\ UNCHANGED msgs
TypeOK == msgs \subseteq (Plain \cup Maybe) /\ dst \in Servers \cup {Nil}
Good == \E m \in msgs : m.src = dst
====";
    verify(source, 3);
}

#[test]
fn filtering_present_values_does_not_add_the_absent_element() {
    let source = r"---- MODULE Peers ----
CONSTANTS Servers, Nil
VARIABLE x
WithPeers(i) == {i} \cup {j \in Servers \ {i} : j # i}
Init == x = Nil
Next == \E s \in Servers : x' = s
TypeOK == x \in Servers \cup {Nil}
Good == (Nil \in WithPeers(x)) = (x = Nil) /\ Servers \subseteq WithPeers(x)
====";
    verify(source, 3);
}

#[test]
fn tagged_fields_keep_required_and_absent_payloads_distinct() {
    let src = r#"---- MODULE Tagged ----
CONSTANTS Servers, Nil
VARIABLES msgs, dst
Message == [kind: {"Plain"}, src: Servers]
           \cup [kind: {"Maybe"}, src: Servers \cup {Nil}]
           \cup [kind: {"Missing"}]
Init == /\ msgs = {[kind |-> "Plain", src |-> s] : s \in Servers}
                  \cup {[kind |-> "Maybe", src |-> Nil], [kind |-> "Missing"]}
        /\ dst = Nil
Next == \E m \in msgs : m.kind # "Missing" /\ dst' = m.src /\ UNCHANGED msgs
TypeOK == msgs \subseteq Message /\ dst \in Servers \cup {Nil}
Good == \E m \in msgs : m.kind # "Missing" /\ m.src = dst
===="#;
    verify(src, 3);
}

#[test]
fn split_buckets_cannot_erase_initial_messages() {
    let src = r#"---- MODULE Queue ----
CONSTANTS Servers, Nil
VARIABLES msgs, dst
Message == [kind: {"A"}, src: Servers] \cup [kind: {"B"}, dst: Servers]
Init == /\ msgs = {[kind |-> "A", src |-> s] : s \in Servers}
        /\ dst = Nil
Next == \/ \E m \in msgs : m.kind = "A" /\ dst' = m.src /\ UNCHANGED msgs
        \/ UNCHANGED <<msgs,dst>>
TypeOK == msgs \subseteq Message /\ dst \in Servers \cup {Nil}
Good == \E m \in msgs : m.kind = "A"
Bad == ~(\E m \in msgs : m.kind = "A")
===="#;
    verify(src, 3);
    let cfg =
        "INIT Init\nNEXT Next\nCONSTANTS Servers = {s1, s2} Nil = Nil\nINVARIANTS TypeOK Bad\n";
    for optimize in [false, true] {
        let m = migrate_str(src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}", m.typecheck_errors);
        let p = spock_types::load("queue.spock", &m.code, None).unwrap();
        let report = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(
            matches!(report.outcome, Outcome::InvariantViolated { trace, .. } if trace.len() == 1)
        );
    }
}

#[test]
fn helper_infers_set_elements_from_an_optional_record_field() {
    let src = r"---- MODULE Pending ----
EXTENDS FiniteSets
CONSTANTS Servers, Nil
VARIABLES m, used
Pending == [tags: SUBSET Servers]
TypeOK == /\ m \in [Servers -> Pending \cup {Nil}] /\ used \in SUBSET Servers
Init == /\ m = [s \in Servers |-> Nil] /\ used = {}
Load(s) == /\ m' = [m EXCEPT ![s] = [tags |-> {s}]] /\ UNCHANGED used
Singleton(tags) == Cardinality(tags) = 1
Read(s) == /\ m[s] # Nil /\ Singleton(m[s].tags) /\ used' = {s} /\ UNCHANGED m
Next == \E s \in Servers : Load(s) \/ Read(s)
Empty == used = {}
====";
    let cfg =
        "CONSTANTS Servers = {s1,s2}\nNil = Nil\nINIT Init\nNEXT Next\nINVARIANTS TypeOK Empty\n";
    for optimize in [true, false] {
        let out = migrate_str(src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        assert!(out.diagnostics.is_empty(), "{:?}\n{}", out.diagnostics, out.code);
        let p = spock_types::load("pending.spock", &out.code, None).unwrap();
        match check(&p, &Options { workers: 1, ..Options::exact() }).outcome {
            Outcome::InvariantViolated { trace, .. } => assert_eq!(trace.len(), 3),
            other => panic!("{other:?}\n{}", out.code),
        }
    }
}
