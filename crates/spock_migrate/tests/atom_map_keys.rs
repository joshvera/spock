use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn a_process_carrier_does_not_widen_a_transaction_identifier() {
    let src = r#"---- MODULE Clients ----
CONSTANT Values
VARIABLES pc, seen
Clients == Values
All == {"router"} \cup Clients
Init == /\ pc = [p \in All |-> FALSE]
        /\ seen = [p \in Clients |-> {}]
Visit(p) == /\ ~pc[p]
            /\ pc' = [pc EXCEPT ![p] = TRUE]
            /\ seen' = [seen EXCEPT ![p] = {p}]
Next == (\E p \in Clients: Visit(p)) \/ UNCHANGED <<pc, seen>>
Good == /\ ~pc["router"]
        /\ DOMAIN seen = Clients
        /\ \A p \in Clients: seen[p] = IF pc[p] THEN {p} ELSE {}
Bad == \A p \in Clients : ~pc[p]
===="#;
    for optimize in [true, false] {
        for inv in ["Good", "Bad"] {
            let cfg =
                format!("CONSTANT Values = {{c1, c2}}\nINIT Init\nNEXT Next\nINVARIANT {inv}");
            let m =
                migrate_str(src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            assert!(m.code.contains("seen: Map<Values, Set<Values>>"), "{}", m.code);
            let p = spock_types::load("clients.spock", &m.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            match r.outcome {
                Outcome::Ok if inv == "Good" => {
                    assert!(r.unchecked.is_empty());
                    assert_eq!(r.distinct, 4);
                }
                Outcome::InvariantViolated { trace, .. } if inv == "Bad" => {
                    assert_eq!(trace.len(), 2)
                }
                o => panic!("{inv}: {o:?}\n{}", m.code),
            }
        }
    }
}
