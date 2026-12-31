use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};
#[test]
fn map_codomains_keep_the_alias_arm_in_the_union() {
    let src = r#"---- MODULE Votes ----
CONSTANTS A, V
VARIABLE voted
None == "none"
TypeOK == voted \in [A -> V \cup {None}]
Init == voted = [a \in A |-> None]
Next == \E a \in A, v \in V : voted' = [voted EXCEPT ![a] = v]
OnlyValues == voted \in [A -> V]
===="#;
    for optimize in [true, false] {
        let cfg = "CONSTANT A={a,b}\nCONSTANT V={x,y}\nINIT Init\nNEXT Next\nINVARIANT TypeOK";
        let m = migrate_str(src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        let p = spock_types::load("votes.spock", &m.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(matches!(r.outcome, Outcome::Ok), "{:?}\n{}", r.outcome, m.code);
        assert_eq!(r.distinct, 9);
    }
}
