use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};
#[test]
fn a_sentinel_does_not_nest_each_time_an_empty_domain_is_inferred() {
    let source = r"---- MODULE Domain ----
CONSTANTS Value, Nil, Nodes
VARIABLE entry
LogEntry == [value: Value \cup {Nil}, nodes: SUBSET Nodes]
MkAppend(v) == [value |-> v, nodes |-> {}]
Init == entry = [value |-> Nil, nodes |-> Nodes]
Next == \/ \E v \in Value: entry' = MkAppend(v)
        \/ UNCHANGED entry
TypeOK == entry \in LogEntry
Good == entry.value = Nil
====";
    let cfg = "CONSTANTS Nil = Nil Value = {} Nodes = {n1,n2}\nINIT Init NEXT Next INVARIANTS TypeOK Good";
    for optimize in [true, false] {
        let out =
            migrate_str(source, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        assert!(!out.code.contains("Option<Option<"), "{}", out.code);
        let p = spock_types::load("domain.spock", &out.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, ..Options::exact() });
        assert_eq!(r.outcome, Outcome::Ok, "{}", out.code);
        assert_eq!((r.distinct, r.generated), (1, 2));
    }
}
