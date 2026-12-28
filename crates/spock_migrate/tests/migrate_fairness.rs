//! Regression tests for fairness lowering from TLA+ specifications.

use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn check_migrated(name: &str, code: &str) -> spock_engine::Report {
    let program = spock_types::load(name, code, None).unwrap_or_else(|err| {
        panic!("spock_types::load failed for {name}:\n{code}\nerror: {err:?}")
    });
    check(&program, &Options::exact())
}

#[test]
fn fairness_action_keeps_its_outer_binder_when_an_inlined_helper_reuses_the_name() {
    // BlockingQueue's `NotifyOther` binds `t`, which must not capture the outer `t` in the
    // fairness formula after `Get` and `NotifyOther` are inlined. The progress property needs
    // fairness to remove `Target`, while a run can otherwise remove and re-add only `Head`.
    let tla = r#"
---- MODULE FairBinder ----
CONSTANTS Producers, Consumers, Head, Target
VARIABLE waiting
vars == <<waiting>>
Init == waiting = Producers
NotifyOther == \E t \in waiting : waiting' = waiting \ {t}
Get(p) == NotifyOther
ReAdd == waiting' = waiting \cup {Head}
Next == \/ \E p \in Consumers : Get(p)
        \/ ReAdd
Fairness == \A t \in Producers : SF_vars(\E p \in Consumers : Get(p) /\ t \notin waiting')
Spec == Init /\ [][Next]_vars /\ Fairness
Progress == <> (Target \notin waiting)
====
"#;
    let cfg = "CONSTANT Producers = {p1, p2}\nCONSTANT Consumers = {c}\nCONSTANT Head = p1\nCONSTANT Target = p2\nSPECIFICATION Spec\nPROPERTY Progress\n";
    let result = migrate_str(tla, Some(cfg), &MigrateOptions::default()).expect("must migrate");
    assert!(result.typecheck_errors.is_empty(), "{:?}\n{}", result.typecheck_errors, result.code);
    let report = check_migrated("fair_binder.spock", &result.code);
    assert!(report.unchecked.is_empty(), "{}", result.code);
    assert_eq!(report.outcome, Outcome::Ok, "{}", result.code);
}

#[test]
fn nested_quantified_fairness_from_a_named_formula_is_emitted() {
    // Presence5 names its fairness conjunction, then quantifies a delivery obligation per link.
    // Both quantifiers must be retained when unpacking `SPECIFICATION Spec`.
    let tla = r#"
---- MODULE FairLinks ----
CONSTANT Nodes
VARIABLE delivered
vars == <<delivered>>
Init == delivered = [n \in Nodes |-> FALSE]
DeliverOn(s, d) == /\ s # d
                   /\ ~delivered[d]
                   /\ delivered' = [delivered EXCEPT ![d] = TRUE]
Peers(s) == Nodes \ {s}
Tick == UNCHANGED vars
Next == \/ \E s \in Nodes : \E d \in Peers(s) : DeliverOn(s, d)
        \/ Tick
Fairness == /\ \A s \in Nodes : \A d \in Peers(s) : SF_vars(DeliverOn(s, d))
Spec == Init /\ [][Next]_vars /\ Fairness
Progress == <> (\A d \in Nodes : delivered[d])
====
"#;
    let cfg = "CONSTANT Nodes = {n1, n2}\nSPECIFICATION Spec\nPROPERTY Progress\n";
    let result = migrate_str(tla, Some(cfg), &MigrateOptions::default()).expect("must migrate");
    assert!(result.typecheck_errors.is_empty(), "{:?}\n{}", result.typecheck_errors, result.code);
    let report = check_migrated("fair_links.spock", &result.code);
    assert!(report.unchecked.is_empty(), "{}", result.code);
    assert_eq!(report.outcome, Outcome::Ok, "{}", result.code);
}
