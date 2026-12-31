use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn fold_follows_the_supplied_chooser_and_counts_each_image() {
    let source = r"---- MODULE Weights ----
EXTENDS Integers, FiniteSets, FiniteSetsExt, Folds
VARIABLE v
Init == v = 3
Next == UNCHANGED v
Total(S) == MapThenFoldSet(LAMBDA a,b: a+b, 0,LAMBDA x: v,LAMBDA T: Max(T),S)
Diff(S) == MapThenFoldSet(LAMBDA a,b: a-b, 0,LAMBDA x: x,LAMBDA T: Max(T),S)
Good == /\ Total({2,3}) = 6 /\ Diff({3,5}) = 2
        /\ Cardinality(kSubset(2, 1..4)) = 6
        /\ Quantify(1..4,LAMBDA x:x<v) = 2
        /\ Total(1..0) = 0
        /\ Cardinality(kSubset(0,{1,2})) = 1
        /\ Diff({1,3,5}) = 3
Bad == Diff({3,5}) = -2
====";
    for optimize in [true, false] {
        for inv in ["Good", "Bad"] {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {inv}");
            let out =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
            let p = spock_types::load("fold.spock", &out.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            match r.outcome {
                Outcome::Ok if inv == "Good" => assert_eq!(r.distinct, 1),
                Outcome::InvariantViolated { trace, .. } if inv == "Bad" => {
                    assert_eq!(trace.len(), 1)
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    }
}
