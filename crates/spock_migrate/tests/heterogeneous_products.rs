use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn verify(source: &str, inv: &str, expected: fn(&Outcome) -> bool, count: u64) {
    for optimize in [true, false] {
        let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {inv}\n");
        let m = migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        assert!(m.diagnostics.is_empty(), "{:?}\n{}", m.diagnostics, m.code);
        let p = spock_types::load("replay.spock", &m.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, max_distinct: Some(25), ..Options::exact() });
        assert!(r.unchecked.is_empty());
        assert!(expected(&r.outcome), "{r:?}\n{}", m.code);
        assert_eq!(r.distinct, count);
    }
}

#[test]
fn updating_a_record_inside_a_sum_does_not_enumerate_its_payload() {
    let source = r#"---- MODULE RecordUpdate ----
EXTENDS Integers
VARIABLE x
Fresh == [n |-> 0]
Box(b) == IF b THEN Fresh ELSE FALSE
Init == x = [Box(TRUE) EXCEPT !.n = 1]
Next == x' = Box(FALSE)
Good == x = FALSE \/ x.n = 1
Bad == x # FALSE
===="#;
    verify(source, "Good", |o| matches!(o, Outcome::Ok), 2);
    verify(source, "Bad", |o| matches!(o, Outcome::InvariantViolated { .. }), 2);
}

#[test]
fn map_keys_distinguish_string_and_integer_payloads() {
    let source = r#"---- MODULE Keys ----
EXTENDS Integers, FiniteSets
VARIABLE x
Names == {"0", "x"}
Slots == 0..1
Keys == {<<"key", n>> : n \in Names} \cup {<<"key", n>> : n \in Slots}
Init == x = [k \in Keys |-> 0]
Next == x' = [x EXCEPT ![<<"key", 2 % 2>>] = 1]
Good == Cardinality(DOMAIN x) = 4 /\ x[<<"key","0">>] = 0
Bad == x[<<"key",0>>] = 0
===="#;
    verify(source, "Good", |o| matches!(o, Outcome::Ok), 2);
    verify(source, "Bad", |o| matches!(o, Outcome::InvariantViolated { .. }), 2);
}

#[test]
fn a_map_can_store_integers_and_records_without_synthesizing_zero() {
    let source = r#"---- MODULE MixedValues ----
EXTENDS Integers
VARIABLE x
Empty == [n |-> 0]
Init == x = [k \in 0..1 |-> IF k = 0 THEN 0 ELSE Empty]
Next == x' = [x EXCEPT ![0] = 1 + 1, ![1].n = 3]
Good == IF x[0] = 0 THEN x[1].n = 0 ELSE x[0] = 2 /\ x[1].n = 3
Bad == x[0] = 0
Wrong == x[1] + 1 = 1
===="#;
    verify(source, "Good", |o| matches!(o, Outcome::Ok), 2);
    verify(source, "Bad", |o| matches!(o, Outcome::InvariantViolated { .. }), 2);
    verify(source, "Wrong", |o| matches!(o, Outcome::Error { .. }), 1);
}

#[test]
fn filtered_keys_and_selected_payloads_use_their_result_types() {
    let source = r#"---- MODULE Filtered ----
EXTENDS Integers, FiniteSets
VARIABLE x
Names == {"x","y"}
Slots == 0..1
Keys == {<<"e", l>> : l \in Names} \cup {<<"r", s>> : s \in Slots}
Empty == [n |-> 0]
Init == x = [k \in Keys |-> IF k[1] = "e" THEN 0 ELSE Empty]
Next == x' = [x EXCEPT ![<<"r",0>>].n = 2]
Torn == {s \in Slots: x[<<"r",s>>].n > 0}
Valid == {k \in Keys : k[1] = "r" /\ k[2] \in Torn}
Value(b) == (IF b THEN x[<<"e","x">>] ELSE x[<<"e","y">>]) + 1
Good == Cardinality(Valid) = Cardinality(Torn) /\ Value(TRUE) = 1
Bad == Valid = {}
===="#;
    verify(source, "Good", |o| matches!(o, Outcome::Ok), 2);
    verify(source, "Bad", |o| matches!(o, Outcome::InvariantViolated { .. }), 2);
}

#[test]
fn procedure_frames_share_a_stack_without_inventing_missing_locals() {
    let source = r#"---- MODULE Calls ----
EXTENDS Integers, Sequences
VARIABLE stack
Init == stack = [i \in 1..1 |-> <<>>]
Push(f) == stack' = [stack EXCEPT ![1] = <<f>> \o stack[1]]
Next == IF Len(stack[1]) = 0
        THEN Push([procedure |-> "outer", pc |-> "back"])
        ELSE IF Len(stack[1]) = 1
             THEN Push([procedure |-> "inner", pc |-> "more", arg |-> 7])
             ELSE UNCHANGED stack
Good == Len(stack[1]) = 0 \/
        (IF Head(stack[1]).procedure = "outer" THEN Head(stack[1]).pc = "back"
         ELSE Head(stack[1]).arg = 7 /\ Head(Tail(stack[1])).pc = "back")
Bad == Len(stack[1]) < 2
Missing == Len(stack[1]) = 0 \/ Head(stack[1]).arg = 0
===="#;
    verify(source, "Good", |o| matches!(o, Outcome::Ok), 3);
    verify(source, "Bad", |o| matches!(o, Outcome::InvariantViolated { .. }), 3);
    verify(source, "Missing", |o| matches!(o, Outcome::Error { .. }), 2);
}

#[test]
fn model_values_keep_their_identity_in_conditional_payloads() {
    let source = r"---- MODULE Mixed ----
EXTENDS Integers
CONSTANTS Slots
VARIABLE phase
Steps == 0..1
Beyond == -1
Init == phase = 0
Next == phase' = 1
Position(s,p) == IF p = 0 THEN s ELSE p
High(s,p) == IF p = 1 THEN [e |-> p] ELSE s
Good == \A s \in Slots:
          /\ phase \in (Steps \cup {Beyond})
          /\ ((Position(s,phase) = s) <=> (phase = 0))
          /\ ((High(s,phase) = s) <=> (phase = 0))
          /\ (phase = 1 => High(s,phase).e = 1)
Bad == \A s \in Slots: Position(s,phase) = s
Absent == \A s \in Slots: High(s,phase).e = 1
====";
    for optimize in [true, false] {
        let run = |inv| {
            let cfg =
                format!("CONSTANT Slots = {{s1,s2}}\nINIT Init\nNEXT Next\nINVARIANT {inv}\n");
            let m =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            let p = spock_types::load("position.spock", &m.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            r
        };
        let good = run("Good");
        assert_eq!(good.outcome, Outcome::Ok);
        assert_eq!(good.distinct, 2);
        assert!(
            matches!(run("Bad").outcome, Outcome::InvariantViolated { trace, .. } if trace.len() == 2)
        );
        assert!(matches!(run("Absent").outcome, Outcome::Error { .. }));
    }
}

#[test]
fn let_bound_arithmetic_is_injected_into_the_integer_variant() {
    let source = r"---- MODULE Ordinal ----
EXTENDS Naturals, FiniteSets
CONSTANT Slots
VARIABLE item
Make(s,p) == [s |-> IF p = 0 THEN s ELSE p]
Init == \E s \in Slots: item = Make(s,0)
Next == LET n == Cardinality(Slots) + 1
            id == [s |-> n]
        IN item' = id
Good == item.s \in Slots \/ item.s = 2
Bad == item.s \in Slots
====";
    for optimize in [true, false] {
        let run = |inv| {
            let cfg = format!("CONSTANT Slots = {{s1}}\nINIT Init\nNEXT Next\nINVARIANT {inv}\n");
            let m =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            let p = spock_types::load("ordinal.spock", &m.code, None).unwrap();
            check(&p, &Options { workers: 1, ..Options::exact() })
        };
        let good = run("Good");
        assert_eq!(good.outcome, Outcome::Ok);
        assert_eq!(good.distinct, 2);
        assert!(
            matches!(run("Bad").outcome,Outcome::InvariantViolated{trace,..} if trace.len()==2)
        );
    }
}

#[test]
fn absent_nested_record_projections_fail_only_when_demanded() {
    let src = r#"---- MODULE Echo ----
EXTENDS Naturals
VARIABLE kid
NoMsg == [t |-> "none"]
Link(i) == [pe |-> i, pid |-> 1]
Start(i) == [kind |-> "go", echo |-> Link(i)]
Init == kid = [pending |-> TRUE, echo |-> NoMsg]
Next == LET m == Start(2)
        IN kid' = [kid EXCEPT !.pending = FALSE, !.echo = m.echo]
Good == kid.pending \/ kid.echo.pe = 2
Bad == kid.pending \/ kid.echo.pe = 0
Missing == kid.echo.pe = 0
===="#;
    verify(src, "Good", |o| matches!(o, Outcome::Ok), 2);
    verify(src, "Bad", |o| matches!(o, Outcome::InvariantViolated { .. }), 2);
    verify(src, "Missing", |o| matches!(o, Outcome::Error { .. }), 1);
}
