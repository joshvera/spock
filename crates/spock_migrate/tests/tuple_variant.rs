use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};
#[test]
fn tuple_with_a_string_remains_distinct_from_a_configured_atom() {
    let src = r#"---- MODULE Links ----
EXTENDS Naturals
CONSTANT Nodes
VARIABLE cur
Absent == <<"a",0>>
Links == {<<n, i>> : n \in Nodes, i \in {0,1}}
Next == \/ \E link \in Links : cur' = link
        \/ cur' = Absent
Init == cur = Absent
Good == (cur = Absent) \/ (\E link \in Links : cur = link)
===="#;
    let cfg = "CONSTANT Nodes = {a,b}\nINIT Init\nNEXT Next\nINVARIANT Good";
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
        let p = spock_types::load("links.spock", &m.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(matches!(r.outcome, Outcome::Ok), "{:?}\n{}", r.outcome, m.code);
        assert_eq!(r.distinct, 5);
    }
}
