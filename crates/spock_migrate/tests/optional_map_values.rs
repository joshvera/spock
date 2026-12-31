use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn optional_map_values_reach_the_narrower_invariant() {
    let src = r#"---- MODULE Label ----
CONSTANTS Nodes, Nil
VARIABLES parent, root
TypeOK == /\ parent \in [Nodes -> Nodes \cup {Nil}]
          /\ root \in [Nodes -> Nodes]
Init == /\ parent = [n \in Nodes |-> Nil]
        /\ root = [n \in Nodes |-> n]
Relabel(top, value) == [n \in Nodes |-> IF n = top THEN value ELSE root[n]]
Next == \E n \in Nodes : /\ root' = Relabel(n, parent[n])
                          /\ UNCHANGED parent
===="#;
    let cfg = "CONSTANTS Nodes = {n1, n2} Nil = Nil\nINIT Init\nNEXT Next\nINVARIANT TypeOK\n";
    for optimize in [true, false] {
        for (replacement, valid) in [("n", true), ("Nil", false)] {
            let module = src.replace("|-> Nil]", &format!("|-> {replacement}]"));
            let out =
                migrate_str(&module, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
            let program = spock_types::load("label.spock", &out.code, None).unwrap();
            match check(&program, &Options::exact()).outcome {
                Outcome::Ok if valid => (),
                Outcome::InvariantViolated { trace, .. } if !valid => assert_eq!(trace.len(), 2),
                other => panic!("unexpected result for {replacement}: {other:?}"),
            }
        }
    }
}
