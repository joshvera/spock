use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn dynamic_set_field_reads_use_the_nonempty_domain() {
    let src = r#"---- MODULE Lookup ----
EXTENDS FiniteSets
VARIABLE k
Edges == [left |-> {}, right |-> {"left"}]
Init == k = "left"
Next == k' = "right"
Good == Edges[k] = (IF k = "left" THEN {} ELSE {"left"})
Bad == Cardinality(Edges[k]) = 0
===="#;
    for optimize in [true, false] {
        for inv in ["Good", "Bad"] {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {inv}");
            let out =
                migrate_str(src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            assert!(out.diagnostics.is_empty(), "{:?}\n{}", out.diagnostics, out.code);
            let p = spock_types::load("probe.spock", &out.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            match r.outcome {
                Outcome::Ok if inv == "Good" => assert_eq!(r.distinct, 2),
                Outcome::InvariantViolated { trace, .. } if inv == "Bad" => {
                    assert_eq!(trace.len(), 2)
                }
                other => panic!("{other:?}"),
            }
        }
    }
}
