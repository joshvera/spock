use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn guarded_projection_returns_the_original_sum_payload() {
    let src = r#"---- MODULE Replies ----
CONSTANTS A,V
VARIABLES votes, msgs
None == "none"
TypeOK == votes \in [A -> V \cup {None}]
Init == /\ votes = [a \in A |-> None] /\ msgs = {}
Send(m) == msgs' = msgs \cup {m}
Next == \/ /\ Send([type |-> "ping", key |-> 1]) /\ UNCHANGED votes
        \/ \E a \in A :
            /\ Send([type |-> "ack", vote |-> votes[a]]) /\ UNCHANGED votes
        \/ \E a \in A, v \in V : /\ votes' = [votes EXCEPT ![a] = v] /\ UNCHANGED msgs
Good == \A m \in msgs: m.type = "ack" => m.vote \in V \cup {None}
===="#;
    let cfg = "CONSTANT A={a}\nCONSTANT V={x,y}\nINIT Init\nNEXT Next\nINVARIANTS TypeOK Good";
    let m = migrate_str(src, Some(cfg), &MigrateOptions { optimize: false, ..Default::default() })
        .unwrap();
    assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
    let p = spock_types::load("replies.spock", &m.code, None).unwrap();
    let r = check(&p, &Options { workers: 1, ..Options::exact() });
    assert!(matches!(r.outcome, Outcome::Ok), "{:?}\n{}", r.outcome, m.code);
    assert_eq!(r.distinct, 36);
}
