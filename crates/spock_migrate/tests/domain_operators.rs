use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};
#[test]
fn union_domain_constrains_sequence_generator() {
    let src = r#"---- MODULE Ordered ----
EXTENDS Sequences, Naturals, FiniteSets
VARIABLE x
FiniteSeq(S) == UNION {[1..n -> S] : n \in 1..Cardinality(S)}
Init == x = 0
Next == UNCHANGED x
Good == \E s \in {<<>>} \cup FiniteSeq({"blue", "red"}) : s = <<"red">>
Bad == \A s \in {<<>>} \cup FiniteSeq({"blue", "red"}) : Len(s) < 2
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
                Outcome::Ok if inv == "Good" => assert_eq!(r.distinct, 1),
                Outcome::InvariantViolated { trace, .. } if inv == "Bad" => {
                    assert_eq!(trace.len(), 1)
                }
                other => panic!("{other:?}"),
            }
        }
    }
}
