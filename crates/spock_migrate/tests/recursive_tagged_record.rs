use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn recursive_constructor_fields_refer_to_the_promoted_tagged_type() {
    let src = r#"---- MODULE RecursiveTree ----
EXTENDS Naturals
VARIABLE tree
Leaf(v) == [op |-> "leaf", value |-> v]
Node(child) == [op |-> "node", child |-> child]
RECURSIVE Depth(_)
Depth(t) == IF t.op = "leaf" THEN 0 ELSE 1 + Depth(t.child)
Init == tree \in {Leaf(TRUE), Node(Leaf(FALSE)), Node(Node(Leaf(TRUE)))}
Next == UNCHANGED tree
Good == Depth(tree) \in 0..2
Bad == Depth(tree) < 2
===="#;
    let parsed = spock_migrate::parse::parse_tla(src).unwrap();
    let env = spock_migrate::infer::infer_module(&parsed, &Default::default(), &Default::default());
    assert!(!env.vars["tree"].is_finite_type(&env));
    for optimize in [true, false] {
        for property in ["Good", "Bad"] {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {property}\nCHECK_DEADLOCK FALSE\n");
            let out =
                migrate_str(src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let program = spock_types::load("tree.spock", &out.code, None).unwrap();
            let report = check(&program, &Options::exact());
            match (property, report.outcome) {
                ("Good", Outcome::Ok) => assert_eq!(report.distinct, 3),
                ("Bad", Outcome::InvariantViolated { .. }) => (),
                other => panic!("{other:?}\n{}", out.code),
            }
        }
    }
}
