use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn verify(src: &str, cfg: &str, count: u64) {
    for optimize in [false, true] {
        let migrated =
            migrate_str(src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
        assert!(
            migrated.typecheck_errors.is_empty() && migrated.diagnostics.is_empty(),
            "{:?}\n{:?}\n{}",
            migrated.typecheck_errors,
            migrated.diagnostics,
            migrated.code
        );
        let program = spock_types::load("domains.spock", &migrated.code, None).unwrap();
        let report = check(&program, &Options::exact());
        assert_eq!(report.outcome, Outcome::Ok, "{:?}\n{}", report.outcome, migrated.code);
        assert_eq!(report.distinct, count);
        assert!(report.unchecked.is_empty());
    }
}

#[test]
fn unbounded_message_domains_are_predicates_when_checking_an_instance() {
    let tla = r#"---- MODULE Traffic ----
EXTENDS Integers
VARIABLE msgs
SeqNums == Nat
Data == [type : {"data"}, n : SeqNums]
Ack == [type : {"ack"}, n : SeqNums]
Message == Data \cup Ack
Init == msgs = {}
Next == msgs' = msgs \cup {[type |-> "data", n |-> 1]}
TypeOK == \A m \in msgs: m \in Message
===="#;
    verify(tla, "INIT Init NEXT Next INVARIANT TypeOK", 2);
}

#[test]
fn a_string_outside_the_atom_domain_is_distinct_from_its_members() {
    let tla = r#"---- MODULE Leaders ----
EXTENDS Integers
CONSTANT Servers
ASSUME "none" \notin Servers
VARIABLE x
Leaders == {r \in [leader: Servers, term: 1..2] : r.term = 1}
Empty == [leader |-> "none", term |-> 0]
Init == x = Empty
Next == \E r \in Leaders: x' = r
TypeOK == x \in Leaders \cup {Empty}
Good == (x.leader \in Servers) = (x.term = 1)
===="#;
    verify(tla, "CONSTANT Servers={a,b} INIT Init NEXT Next INVARIANTS TypeOK Good", 3);
}

#[test]
fn absent_record_fields_do_not_expand_the_domain() {
    let src = r#"---- MODULE Fixed ----
EXTENDS Integers
VARIABLE x
Init == x = [term |-> 0, role |-> 1]
Next == \/ x' = [x EXCEPT !.missing = 4]
        \/ x' = [x EXCEPT !.missing = 2, !.term = 1]
        \/ x' = [x EXCEPT !.missing = 2, !.other = 4]
Inv == DOMAIN x = {"term","role"} /\ x.role = 1 /\ x.term \in 0..1
===="#;
    verify(src, "INIT Init NEXT Next INVARIANT Inv", 2);
}

#[test]
fn matching_storage_layouts_keep_distinct_membership_predicates() {
    let src = r#"---- MODULE Roles ----
EXTENDS Integers
VARIABLES x, y
Left == [phase : {"none","sent"}, id : 0..1]
Right == [phase : {"none","seen"}, id : 0..1]
Blank == [phase |-> "none", id |-> 0]
Init == x = Blank /\ y = Blank
Next == x' = [x EXCEPT !.phase = "sent"] /\ y' = [y EXCEPT !.phase = "seen"]
TypeOK == x \in Left /\ y \in Right
Inv == (x \in Right) = (x.phase = "none") /\ (y \in Left) = (y.phase = "none")
===="#;
    verify(src, "INIT Init NEXT Next INVARIANTS TypeOK Inv", 2);
}

#[test]
fn a_whole_set_read_includes_payload_free_variants() {
    let src = r#"---- MODULE Acknowledged ----
EXTENDS Integers, FiniteSets
VARIABLE msgs
Message == [type : {"data"}, n : {0}] \cup [type : {"ack"}]
Init == msgs = {}
Next == msgs' = msgs \cup {[type |-> "ack"]}
TypeOK == msgs \subseteq Message
Inv == Cardinality(msgs) = IF msgs = {} THEN 0 ELSE 1
===="#;
    verify(src, "INIT Init NEXT Next INVARIANTS TypeOK Inv", 2);
}
