use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn nested_except_restores_the_outer_value_for_a_helper_argument() {
    // Both record types have a px field, so field names alone cannot tell
    // which sequence Count accepts. Its only argument is the outer @.
    let src = r#"---- MODULE Queues ----
EXTENDS Naturals, Sequences, FiniteSets
VARIABLES q, aux
TypeOK == /\ q \in [1..1 -> Seq([px : 1..2])]
          /\ aux \in [px : 1..2, another : BOOLEAN]
Init == /\ aux = [px |-> 1, another |-> TRUE]
        /\ q = [i \in 1..1 |-> <<[px |-> 1]>>]
Count(xs) == Cardinality({i \in 1..Len(xs): xs[i].px = 1})
Next == /\ UNCHANGED aux
        /\ q' = [q EXCEPT ![1] = IF [@ EXCEPT ![1].px = @ + 1][1].px = 2 /\ Count(@) = 1
                                  THEN Tail(@) ELSE @]
Inv == Len(q[1]) > 0
===="#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANTS TypeOK Inv\n";
    for optimize in [false, true] {
        let out = migrate_str(src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
        let program = spock_types::load("queues.spock", &out.code, None).unwrap();
        match check(&program, &Options::exact()).outcome {
            Outcome::InvariantViolated { trace, .. } => assert_eq!(trace.len(), 2),
            other => panic!("expected the queue to become empty, got {other:?}"),
        }
    }
}
