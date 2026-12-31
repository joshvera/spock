use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn an_idle_tag_extends_storage_without_becoming_an_enabled_request() {
    let src = r#"---- MODULE Queue ----
EXTENDS FiniteSets, Naturals
VARIABLE req
SetReq == [kind : {"set"}, value : BOOLEAN]
ReadReq == [kind : {"read"}, fast : BOOLEAN]
Requests == SetReq \cup ReadReq
NoReq == [kind |-> "none"]
TypeOK == req \in Requests \cup {NoReq}
Init == req = NoReq
Next == req' \in Requests
Good == /\ Cardinality(Requests) = 4
        /\ NoReq \notin Requests
        /\ (req.kind = "none") = (req = NoReq)
Bad == req.kind # "read"
===="#;
    for optimize in [true, false] {
        for property in ["Good", "Bad"] {
            let cfg = format!(
                "INIT Init\nNEXT Next\nINVARIANTS TypeOK {property}\nCHECK_DEADLOCK FALSE\n"
            );
            let out =
                migrate_str(src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let program = spock_types::load("queue.spock", &out.code, None).unwrap();
            let report = check(&program, &Options::exact());
            match (property, report.outcome) {
                ("Good", Outcome::Ok) => assert_eq!(report.distinct, 5),
                ("Bad", Outcome::InvariantViolated { trace, .. }) => assert_eq!(trace.len(), 2),
                other => panic!("{other:?}\n{}", out.code),
            }
        }
    }
}
