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

#[test]
fn optional_record_updates_bind_each_previous_field_and_demand_the_record() {
    let src = r"---- MODULE Pending ----
EXTENDS Naturals
CONSTANT NIL
VARIABLES m, x
Init == /\ m = [i \in 1..1 |-> NIL] /\ x = [a |-> 0, b |-> 0]
Load == /\ m[1] = NIL /\ m' = [m EXCEPT ![1] = x] /\ UNCHANGED x
Update == LET n == [m[1] EXCEPT !.a = @ + 1, !.b = @ + 2]
          IN /\ x' = n /\ m' = [m EXCEPT ![1] = n]
Next == Load \/ (m[1] # NIL /\ Update)
First == x.a = 0
====";
    for optimize in [true, false] {
        for next in ["Next", "Update"] {
            let cfg = format!("CONSTANT NIL = NIL\nINIT Init\nNEXT {next}\nINVARIANT First\n");
            let out =
                migrate_str(src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let p = spock_types::load("pending.spock", &out.code, None).unwrap();
            let report = check(&p, &Options { workers: 1, ..Options::exact() });
            match (next, report.outcome) {
                ("Next", Outcome::InvariantViolated { trace, .. }) => assert_eq!(trace.len(), 3),
                ("Update", Outcome::Error { .. }) => {}
                (_, other) => panic!("{other:?}\n{}", out.code),
            }
        }
    }
}

#[test]
fn nested_record_updates_distinguish_a_missing_key_from_an_absent_record() {
    let source = r"---- MODULE Slots ----
EXTENDS Naturals
CONSTANT NIL
VARIABLE slots
Init == slots = [i \in 1..1 |-> NIL]
Load == slots' = [slots EXCEPT ![1] = [value |-> 0]]
Write == slots' = [slots EXCEPT ![1].value = @ + 1]
Skip == slots' = [slots EXCEPT ![2].value = @ + 1]
Next == IF slots[1] = NIL THEN Load ELSE Write
Zero == slots[1] = NIL \/ slots[1].value = 0
====";
    for optimize in [true, false] {
        for action in ["Next", "Write", "Skip"] {
            let cfg = format!(
                "CONSTANT NIL = NIL\nINIT Init\nNEXT {action}\nINVARIANT Zero\nCHECK_DEADLOCK FALSE\n"
            );
            let out =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let p = spock_types::load("slots.spock", &out.code, None).unwrap();
            let report = check(&p, &Options { workers: 1, ..Options::exact() });
            match (action, report.outcome) {
                ("Next", Outcome::InvariantViolated { trace, .. }) => assert_eq!(trace.len(), 3),
                ("Write", Outcome::Error { .. }) => {}
                ("Skip", Outcome::Ok) => assert_eq!(report.distinct, 1),
                (_, other) => panic!("{other:?}\n{}", out.code),
            }
        }
    }
}

#[test]
fn append_to_an_optional_record_supplies_the_empty_fields_element_type() {
    let source = r"---- MODULE History ----
EXTENDS Naturals, Sequences
CONSTANTS NIL, Events
VARIABLE slots
Init == slots = [i \in 1..1 |-> NIL]
Next == IF slots[1] = NIL
        THEN slots' = [slots EXCEPT ![1] = [events |-> <<>>]]
        ELSE \E e \in Events : slots' = [slots EXCEPT ![1].events = Append(@,e)]
Empty == slots[1] = NIL \/ Len(slots[1].events) = 0
====";
    let cfg = "CONSTANTS NIL = NIL\nEvents = {e1,e2}\nINIT Init\nNEXT Next\nINVARIANT Empty\n";
    for optimize in [true, false] {
        let out =
            migrate_str(source, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        assert!(out.diagnostics.is_empty(), "{:?}\n{}", out.diagnostics, out.code);
        let p = spock_types::load("history.spock", &out.code, None).unwrap();
        match check(&p, &Options { workers: 1, ..Options::exact() }).outcome {
            Outcome::InvariantViolated { trace, .. } => assert_eq!(trace.len(), 3),
            other => panic!("{other:?}\n{}", out.code),
        }
    }
}
