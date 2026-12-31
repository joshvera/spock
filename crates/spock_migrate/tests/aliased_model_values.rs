use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn overridden_domain_uses_configured_values_not_constant_names() {
    let src = r#"---- MODULE Group ----
CONSTANTS Left, Right, AlsoLeft, Nodes
VARIABLE node
Domain == {Left,Right,AlsoLeft}
Init == node \in Nodes
Next == node' \in Nodes
Good == Left = AlsoLeft /\ Left # Right /\ node \in {Left,Right}
===="#;
    let cfg = "CONSTANTS Nodes <- Domain\nLeft = a\nRight = b\nAlsoLeft = a\nINIT Init\nNEXT Next\nINVARIANT Good";
    for optimize in [false, true] {
        let m = migrate_str(src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(
            m.typecheck_errors.is_empty() && m.diagnostics.is_empty(),
            "{:?} {:?}\n{}",
            m.typecheck_errors,
            m.diagnostics,
            m.code
        );
        let p = spock_types::load("group.spock", &m.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(matches!(r.outcome, Outcome::Ok), "{:?}\n{}", r.outcome, m.code);
        assert_eq!(r.distinct, 2);
    }
}
