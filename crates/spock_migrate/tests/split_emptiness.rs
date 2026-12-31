use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn split_set_emptiness_considers_every_variant() {
    let spec = r#"---- MODULE Split ----
Message == [type : {"A"}, v : {0}] \cup [type : {"B"}, n : {1}] \cup [type : {"C"}]
VARIABLE msgs
TypeOK == msgs \subseteq Message
Start == msgs = {}
Init == Start
Next == msgs' = msgs \cup {MESSAGE}
StillEmpty == ({} = msgs) /\ ~(msgs # {})
===="#;
    for optimize in [true, false] {
        for msg in [r#"[type |-> "A", v |-> 0]"#, r#"[type |-> "B", n |-> 1]"#, r#"[type |-> "C"]"#]
        {
            let opts = MigrateOptions { optimize, ..Default::default() };
            let m = migrate_str(
                &spec.replace("MESSAGE", msg),
                Some("INIT Init NEXT Next INVARIANTS TypeOK StillEmpty"),
                &opts,
            )
            .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert_eq!(m.code.contains("msgs_a:"), optimize, "{}", m.code);
            let p = spock_types::load("split.spock", &m.code, None).unwrap();
            let report = check(&p, &Options::exact());
            assert!(
                matches!(report.outcome,Outcome::InvariantViolated { trace,.. } if trace.len()==2),
                "{}",
                m.code
            );
        }
    }
}
