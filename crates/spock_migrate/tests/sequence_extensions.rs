use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn sequence_positions_are_one_based_and_keep_duplicates() {
    let source = r"---- MODULE Positions ----
EXTENDS Naturals, Sequences, SequencesExt
VARIABLE v
Init == v = <<2,1,2>>
Next == UNCHANGED v
Good == /\ SelectInSeq(v,LAMBDA x: x=2) = 1
        /\ SelectInSeq(v,LAMBDA x: x=7) = 0
        /\ SelectLastInSeq(v,LAMBDA x: x=2) = 3
        /\ SelectLastInSeq(v,LAMBDA x: x=7) = 0
        /\ InsertAt(v, 2, 4) = <<2,4,1,2>>
        /\ InsertAt(v, 4, 8) = Snoc(8,v)
        /\ InsertAt(v, 1, 8) = Cons(8,v)
        /\ Last(Front(v)) = 1
        /\ Contains(v,1) /\ ~Contains(v,4)
        /\ Reverse(Front(v)) = <<1,2>>
        /\ IsSuffix(<<1,2>>,v) /\ ~IsSuffix(<<2,1>>,v)
        /\ SelectInSeq(v,LAMBDA x: x=1) = 2
        /\ IsSuffix(Front(<<2>>),v)
        /\ Len(Front(<<>>)) = 0
        /\ Len(Reverse(<<>>)) = 0
Bad == SelectInSeq(v,LAMBDA x: x=2) = 3
====";
    for optimize in [true, false] {
        for inv in ["Good", "Bad"] {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {inv}");
            let out =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
            let p = spock_types::load("pos.spock", &out.code, None).unwrap();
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
