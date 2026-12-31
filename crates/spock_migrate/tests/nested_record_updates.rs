use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn nested_except_preserves_the_absence_of_a_record_field() {
    let src = r#"---- MODULE Handshake ----
EXTENDS Naturals
VARIABLE peers
Offline == [id |-> 0]
Blank == [session |-> Offline]
Init == peers = [i \in 1..2 |-> Blank]
Open(i) == /\ peers[i].session.id = 0
           /\ peers' = [peers EXCEPT ![i].session = [id |-> i, ready |-> FALSE]]
Confirm(i) == /\ peers[i].session.id # 0
              /\ ~peers[i].session.ready
              /\ peers' = [peers EXCEPT ![i].session.ready = TRUE]
Next == \E i \in 1..2 : Open(i) \/ Confirm(i)
Shape == \A i \in 1..2 : LET s == peers[i].session IN
          IF s.id = 0 THEN "ready" \notin DOMAIN s ELSE s.id = i /\ "ready" \in DOMAIN s
NoReady == \A i \in 1..2 : peers[i].session.id # 0 => ~peers[i].session.ready
===="#;
    for optimize in [true, false] {
        for invariant in ["Shape", "NoReady"] {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {invariant}\nCHECK_DEADLOCK FALSE");
            let m =
                migrate_str(src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            let p = spock_types::load("handshake.spock", &m.code, None).unwrap();
            let r = check(&p, &Options::exact());
            assert!(r.unchecked.is_empty());
            match r.outcome {
                Outcome::Ok if invariant == "Shape" => {
                    assert_eq!((r.distinct, r.generated), (9, 13))
                }
                Outcome::InvariantViolated { trace, .. } if invariant == "NoReady" => {
                    assert_eq!(trace.len(), 3)
                }
                o => panic!("{invariant}: {o:?}\n{}", m.code),
            }
        }
    }
}
