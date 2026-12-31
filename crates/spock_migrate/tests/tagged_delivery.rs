use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn received_record_preserves_the_boolean_tag_of_an_empty_slot() {
    let src = r#"---- MODULE Delivery ----
EXTENDS Sequences, TLC
CONSTANTS Nodes, Ping, Pong, Reorder
VARIABLES inbox, current
Sym == Permutations(Nodes)
Empty == IF Reorder THEN {} ELSE <<>>
Init == /\ current = [n \in Nodes |-> [kind |-> FALSE]]
        /\ inbox = [n \in Nodes |-> Empty]
Recv(n) == /\ inbox[n] # Empty
           /\ IF Reorder THEN \E v \in inbox[n] :
                    /\ current' = [current EXCEPT ![n] = v]
                    /\ inbox' = [inbox EXCEPT ![n] = @ \ {v}]
              ELSE /\ current' = [current EXCEPT ![n] = Head(inbox[n])]
                   /\ inbox' = [inbox EXCEPT ![n] = Tail(@)]
Send(n) == /\ inbox[n] = Empty
           /\ IF Reorder THEN inbox' = [inbox EXCEPT ![n] = @ \cup {[kind |-> Ping, from |-> n]}]
              ELSE inbox' = [inbox EXCEPT ![n] = Append(@, [kind |-> Ping, from |-> n])]
           /\ UNCHANGED current
Next == \E n \in Nodes : Recv(n) \/ Send(n)
Spec == Init /\ [][Next]_<<inbox,current>>
Valid == \A n \in Nodes : current[n].kind # Pong /\ (current[n].kind = Ping => current[n].from = n)
NoPing == \A n \in Nodes : current[n].kind # Ping
===="#;
    for optimize in [true, false] {
        for inv in ["Valid", "NoPing"] {
            let cfg = format!(
                "CONSTANTS Nodes = {{n1, n2}} Ping = Ping Pong = Pong Reorder = TRUE\nSPECIFICATION Spec\nINVARIANT {inv}\nSYMMETRY Sym"
            );
            let m =
                migrate_str(src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            let p = spock_types::load("delivery.spock", &m.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            match r.outcome {
                Outcome::Ok if inv == "Valid" => assert_eq!((r.distinct, r.generated), (10, 21)),
                Outcome::InvariantViolated { trace, .. } if inv == "NoPing" => {
                    assert_eq!(trace.len(), 3)
                }
                o => panic!("{inv}: {o:?}\n{}", m.code),
            }
        }
    }
}
