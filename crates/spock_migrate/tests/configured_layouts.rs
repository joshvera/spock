use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn check_model(source: &str, cfg: &str, optimize: bool) -> Outcome {
    let import =
        migrate_str(source, Some(cfg), &MigrateOptions { optimize, ..Default::default() }).unwrap();
    assert!(import.typecheck_errors.is_empty(), "{:?}\n{}", import.typecheck_errors, import.code);
    assert!(import.diagnostics.is_empty(), "{:?}", import.diagnostics);
    let p = spock_types::load("model.spock", &import.code, None).unwrap();
    let result = check(&p, &Options { workers: 1, ..Options::exact() });
    assert!(result.unchecked.is_empty());
    result.outcome
}

#[test]
fn let_bound_ordinals_preserve_their_sum_injection() {
    let source = r#"---- MODULE Ordinal ----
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
===="#;
    let cfg = "CONSTANT Slots = {s1}\nINIT Init\nNEXT Next\nINVARIANTS Good Bad";
    for optimize in [false, true] {
        assert!(matches!(check_model(source, cfg, optimize),
            Outcome::InvariantViolated { name, trace, .. } if name.ends_with("bad") && trace.len() == 2));
    }
}

#[test]
fn a_selected_constructor_keeps_the_original_module_for_helper_slicing() {
    let src = r#"---- MODULE Pick ----
CONSTANT Feature
VARIABLE item
Idle == IF Feature THEN [n |-> 0, detail |-> 0] ELSE [n |-> 0]
Init == item = Idle
Simple == item' = [n |-> 1]
Rich == item' = [item EXCEPT !.detail = 1]
Next == IF Feature THEN Rich ELSE Simple
Spec == Init /\ [][Next]_item
Bad == item.detail = 0
===="#;
    let cfg = "CONSTANT Feature = TRUE\nSPECIFICATION Spec\nINVARIANT Bad";
    for optimize in [false, true] {
        assert!(matches!(check_model(src,cfg,optimize),
           Outcome::InvariantViolated { name,trace,.. } if name.ends_with("bad") && trace.len()==2));
    }
    let invalid = src.replace("n |-> 1", "n |-> Unbound");
    let imp = migrate_str(&invalid, Some(cfg), &MigrateOptions::default());
    assert!(imp.is_err() || !imp.unwrap().typecheck_errors.is_empty());
}

#[test]
fn wire_payloads_keep_distinct_model_values_ordinals_and_records() {
    let src = r#"---- MODULE Transfer ----
EXTENDS Naturals
CONSTANT Slots, Packed
VARIABLE item
Make(s,p) == [s |-> IF p = 0 THEN s ELSE p]
High == [e : 1..2, n : 1..2]
Wire(id) == IF id.s = 1 THEN [pid |-> [e |-> 2, n |-> id.s]] ELSE [pid |-> id.s]
Send(id) == IF Packed THEN [payload |-> Wire(id), seq |-> 0] ELSE [payload |-> id]
Read(m) == IF m.pid \in High THEN m.pid.e ELSE 0
Init == \E s \in Slots: item = Make(s,0)
Next == \E s \in Slots: item' = Make(s,1)
Spec == Init /\ [][Next]_item
Good == Read(Send(item).payload) = (IF item.s = 1 THEN 2 ELSE 0)
Bad == Read(Send(item).payload) = 0
===="#;
    let cfg = "CONSTANTS Slots = {s1} Packed = TRUE\nSPECIFICATION Spec\nINVARIANTS Good Bad";
    for optimize in [false, true] {
        let outcome = check_model(src, cfg, optimize);
        assert!(
            matches!(&outcome, Outcome::InvariantViolated { name, trace, .. }
                  if name.ends_with("bad") && trace.len() == 2),
            "{outcome:?}"
        );
    }
}

#[test]
fn a_guarded_projection_distinguishes_the_record_before_and_after_except() {
    let src = r#"---- MODULE EchoQ ----
EXTENDS Naturals
CONSTANT Packed
VARIABLE kid
None == [label |-> "none", empty |-> TRUE]
Link(i) == [pe |-> i, pid |-> 1]
Pack(i) == IF Packed THEN [echo |-> Link(i), seq |-> i] ELSE [seq |-> i]
Init == kid = [pending |-> TRUE, echo |-> None]
Next == LET m == Pack(2)
        IN kid' = [kid EXCEPT !.pending = FALSE, !.echo = m.echo]
Spec == Init /\ [][Next]_kid
Good == kid.pending \/ kid.echo.pe = 2
Bad == kid.pending
===="#;
    let cfg = "CONSTANT Packed = TRUE\nSPECIFICATION Spec\nINVARIANTS Good Bad";
    for optimize in [false, true] {
        let outcome = check_model(src, cfg, optimize);
        assert!(
            matches!(&outcome, Outcome::InvariantViolated { name, trace, .. }
                  if name.ends_with("bad") && trace.len() == 2),
            "{outcome:?}"
        );
        let demanded = src.replace(r"kid.pending \/ kid.echo.pe", "kid.echo.pe");
        let outcome = check_model(&demanded, cfg, optimize);
        assert!(matches!(outcome, Outcome::Error { message, .. } if message.contains("initial")));
    }
}

#[test]
fn shared_field_except_dispatches_on_the_current_record() {
    let src = r#"---- MODULE Queue ----
EXTENDS Naturals
VARIABLE q
Start(i) == [t |-> "start", c |-> i, token |-> 1]
Cancel(i) == [t |-> "cancel", c |-> i, flag |-> TRUE]
Init == q = {}
Next == \/ q' = q \cup {Start(1)}
        \/ q' = q \cup {Cancel(1)}
        \/ \E m \in q: /\ m.c = 1
                      /\ q' = q \cup {[m EXCEPT !.c = @ + 1]}
Good == \A m \in q : IF m.t = "cancel" THEN m.flag ELSE m.token = 1
Bad == Start(2) \notin q \/ Cancel(2) \notin q
===="#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANTS Good Bad";
    for optimize in [false, true] {
        let outcome = check_model(src, cfg, optimize);
        assert!(
            matches!(&outcome, Outcome::InvariantViolated { name, trace, .. }
                  if name.ends_with("bad") && trace.len() == 5),
            "{outcome:?}"
        );
    }
}

#[test]
fn record_union_predicate_keeps_sentinel_and_correlated_fields() {
    let src = r#"---- MODULE Pack ----
CONSTANT Packed
VARIABLE item
Id(k,n) == [k |-> k, n |-> n]
None == Id("none", 0)
Allowed == IF Packed THEN [k : {"data"}, n : {1}] \cup [k : {"stop"}, n : {2}] ELSE [k : {"data"}, n : {1}]
Idle == IF Packed THEN [child |-> None, extra |-> 0] ELSE [child |-> None]
Init == item = Idle
Simple == item' = [child |-> None]
Rich == item' = [item EXCEPT !.child = IF @ = None THEN Id("data", 1)
          ELSE IF @.k = "data" THEN Id("stop", 2) ELSE Id("data", 2)]
Next == IF Packed THEN Rich ELSE Simple
Spec == Init /\ [][Next]_item
Bad == item.child = None \/ item.child \in Allowed
===="#;
    let cfg = "CONSTANT Packed = TRUE\nSPECIFICATION Spec\nINVARIANT Bad";
    for optimize in [false, true] {
        let outcome = check_model(src, cfg, optimize);
        // None -> (data,1) -> (stop,2) are legal, (data,2) is not.
        assert!(
            matches!(&outcome, Outcome::InvariantViolated { name, trace, .. }
                  if name.ends_with("bad") && trace.len() == 4),
            "{outcome:?}"
        );
    }
}

#[test]
fn configured_retry_keeps_properties_and_their_fairness() {
    let src = r#"---- MODULE Temporal ----
CONSTANT Feature
VARIABLE item
Idle == IF Feature THEN [n |-> 0, detail |-> 0] ELSE [n |-> 0]
Init == item = Idle
Simple == item' = [n |-> 1]
Rich == item' = [item EXCEPT !.detail = 1]
Advance == IF Feature THEN Rich ELSE Simple
Next == Advance \/ UNCHANGED item
Spec == Init /\ [][Next]_item /\ WF_item(Advance)
Done == <>(item.detail = 1)
===="#;
    let cfg = "CONSTANT Feature = TRUE\nSPECIFICATION Spec\nPROPERTY Done";
    let unfair = src.replace(r" /\ WF_item(Advance)", "");
    for optimize in [false, true] {
        assert!(matches!(check_model(src, cfg, optimize), Outcome::Ok));
        let outcome = check_model(&unfair, cfg, optimize);
        assert!(
            matches!(&outcome, Outcome::TemporalViolated { name, .. } if name.ends_with("done")),
            "{outcome:?}"
        );
    }
}

#[test]
fn later_type_invariant_cannot_preempt_an_earlier_configured_failure() {
    let source = r#"---- MODULE OrderedBounds ----
EXTENDS Integers
VARIABLE balance
Init == balance = [b \in 1..2 |-> 1]
Next == balance' = [balance EXCEPT ![1] = @ + 1]
Refund == balance[1] <= 1
TypeOK == balance \in [1..2 -> 0..1]
====
"#;
    for optimize in [false, true] {
        let cfg = "INIT Init\nNEXT Next\nINVARIANTS Refund TypeOK";
        let outcome = check_model(source, cfg, optimize);
        assert!(
            matches!(&outcome, Outcome::InvariantViolated {name, trace, ..} if name.ends_with("refund") && trace.len()==2),
            "{outcome:?}"
        );
        let source = source.replace("balance[1] <= 1", "balance[1] <= 5");
        let outcome = check_model(&source, cfg, optimize);
        assert!(
            matches!(&outcome, Outcome::InvariantViolated {name, trace, ..} if name.ends_with("type_ok") && trace.len()==2),
            "{outcome:?}"
        );
    }
}
