use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn map_sentinels_preserve_model_values_and_parameter_domains() {
    for sentinel in [r#""n1""#, "0"] {
        check_map_sentinel(sentinel);
    }
}

fn check_map_sentinel(sentinel: &str) {
    let src = r#"---- MODULE Owner ----
CONSTANT Nodes
VARIABLE owner, seen
Init == /\ owner = [p \in Nodes |-> "n1"]
        /\ seen = {}
Vote(p) == /\ owner[p] \in {"n1", p}
           /\ owner' = [owner EXCEPT ![p] = p]
           /\ seen' = seen \cup {p}
Next == \E p \in Nodes : Vote(p)
Good == /\ seen \subseteq Nodes
        /\ \A p \in Nodes : owner[p] = IF p \in seen THEN p ELSE "n1"
        /\ \A p \in Nodes : (owner[p] = "n1") <=> (p \notin seen)
Initial == \A p \in Nodes : owner[p] = "n1"
===="#
        .replace(r#""n1""#, sentinel);
    for optimize in [true, false] {
        for invariant in ["Good", "Initial"] {
            let cfg =
                format!("CONSTANT Nodes = {{n1, n2}}\nINIT Init\nNEXT Next\nINVARIANT {invariant}");
            let m =
                migrate_str(&src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            let p = spock_types::load("owner.spock", &m.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            match r.outcome {
                Outcome::Ok if invariant == "Good" => {
                    assert!(r.unchecked.is_empty());
                    assert_eq!((r.distinct, r.generated), (4, 9));
                }
                Outcome::InvariantViolated { trace, .. } if invariant == "Initial" => {
                    assert_eq!(trace.len(), 2)
                }
                o => panic!("{invariant}: {o:?}\n{}", m.code),
            }
        }
    }
}
