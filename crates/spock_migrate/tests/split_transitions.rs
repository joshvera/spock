use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn replacing_the_entire_message_set_preserves_the_counterexample() {
    let src = r#"---- MODULE Replace ----
CONSTANT Servers
VARIABLE msgs
Message == [kind: {"A"}, src: Servers] \cup [kind: {"B"}, dst: Servers]
Init == msgs = {}
Next == \E s \in Servers : msgs' = {[kind |-> "A", src |-> s]}
TypeOK == msgs \subseteq Message
Bad == ~(\E m \in msgs : m.kind = "A")
===="#;
    let cfg = "INIT Init\nNEXT Next\nCONSTANT Servers = {s1,s2}\nINVARIANTS TypeOK Bad\n";
    for optimize in [false, true] {
        let m = migrate_str(src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        let p = spock_types::load("replace.spock", &m.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(
            matches!(r.outcome, Outcome::InvariantViolated { ref trace, .. } if trace.len() == 2),
            "{:?}\n{}",
            r.outcome,
            m.code
        );
    }
}
