use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn check_both(source: &str) {
    for optimize in [true, false] {
        let run = |invariant| {
            let cfg = format!(
                "CONSTANTS Clients = {{c1,c2}} Nil = Nil\n\
                 INIT Init\nNEXT Next\nINVARIANT {invariant}\n"
            );
            let m =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            let p = spock_types::load("optional.spock", &m.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            r
        };
        let good = run("Good");
        assert_eq!(good.outcome, Outcome::Ok);
        assert_eq!(good.distinct, 3);
        assert!(
            matches!(run("Bad").outcome, Outcome::InvariantViolated { trace, .. } if trace.len() == 2)
        );
    }
}

#[test]
fn a_local_case_uses_an_optional_result_even_if_only_other_is_absent() {
    check_both(
        r"---- MODULE MixedCase ----
CONSTANTS Clients, Nil
VARIABLE current
TypeOK == current \in Clients \cup {Nil}
Init == current = Nil
Next == current' \in Clients
Good == \A c \in Clients:
            LET owner == CASE c = current -> c [] OTHER -> Nil
                chosen == IF c = current THEN c ELSE owner
                asked == CASE c = current -> {c} [] OTHER -> {current}
            IN /\ ((chosen = Nil) <=> (current # c))
               /\ current \in asked
Bad == \A c \in Clients:
            LET owner == CASE c = current -> c [] OTHER -> Nil
            IN owner = Nil
====",
    );
}

#[test]
fn mixed_set_operators_retain_the_sentinel_only_when_present() {
    check_both(
        r"---- MODULE Mixed ----
EXTENDS FiniteSets
CONSTANTS Clients, Nil
VARIABLE current
TypeOK == current \in Clients \cup {Nil}
Init == current = Nil
Next == current' \in Clients
Optional == {current}
Good == /\ (current \in Clients) <=> (current # Nil)
        /\ Cardinality(Clients \cup Optional \cup Optional) = (IF current = Nil THEN 3 ELSE 2)
        /\ Cardinality(Optional \cup Clients) = (IF current = Nil THEN 3 ELSE 2)
        /\ Cardinality(Clients \cap Optional) = (IF current = Nil THEN 0 ELSE 1)
        /\ Cardinality(Optional \cap Clients) = (IF current = Nil THEN 0 ELSE 1)
        /\ Cardinality(Clients \ Optional) = (IF current = Nil THEN 2 ELSE 1)
        /\ Cardinality(Optional \ Clients) = (IF current = Nil THEN 1 ELSE 0)
Bad == (Clients \cap Optional) = {}
====",
    );
}

#[test]
fn a_missing_set_is_not_a_member_of_a_power_set() {
    check_both(
        r"---- MODULE OptionalSets ----
CONSTANTS Clients, Nil
VARIABLE current
Init == current = [members |-> Nil]
Next == \E c \in Clients : current' = [members |-> {c}]
Good == (current.members \notin SUBSET Clients) <=> (current.members = Nil)
Bad == current.members \notin SUBSET Clients
====",
    );
}

#[test]
fn named_initial_set_uses_the_state_tuple_payload_for_absence() {
    let source = r"---- MODULE Slots ----
CONSTANTS Workers, Values, NIL
VARIABLE slot
Empty == {<<w, NIL>> : w \in Workers}
Init == slot \in Empty
Next == \E w \in Workers, v \in Values : slot' = <<w, v>>
TypeOK == slot \in (Workers \X (Values \cup {NIL}))
Absent == slot[2] = NIL
====";
    for optimize in [true, false] {
        for inv in ["TypeOK", "Absent"] {
            let cfg = format!(
                "CONSTANTS Workers = {{w1,w2}}\nValues = {{v1,v2}}\nNIL = NIL\nINIT Init\nNEXT Next\nINVARIANT {inv}\n"
            );
            let out =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            assert!(out.diagnostics.is_empty(), "{:?}\n{}", out.diagnostics, out.code);
            let p = spock_types::load("slots.spock", &out.code, None).unwrap();
            let report = check(&p, &Options { workers: 1, ..Options::exact() });
            match (inv, report.outcome) {
                ("TypeOK", Outcome::Ok) => assert_eq!(report.distinct, 6),
                ("Absent", Outcome::InvariantViolated { trace, .. }) => assert_eq!(trace.len(), 2),
                (_, other) => panic!("{other:?}\n{}", out.code),
            }
        }
    }
}

#[test]
fn a_present_empty_collection_is_distinct_from_a_model_value() {
    for (domain, empty) in
        [("Seq(Clients)", "<<>>"), ("SUBSET Clients", "{}"), ("[Clients -> Clients]", "<<>>")]
    {
        let source = format!(
            r"---- MODULE Present ----
EXTENDS Sequences
CONSTANTS Clients, Nil
VARIABLE x
TypeOK == x \in {domain} \cup {{Nil}}
Init == x = Nil
Next == x' = {empty}
Distinct == (x = {empty}) <=> (Nil # x)
Missing == x = Nil
===="
        );
        for optimize in [true, false] {
            for inv in ["Distinct", "Missing"] {
                let cfg = format!(
                    "CONSTANTS Clients = {{c1,c2}}\nNil = Nil\nINIT Init\nNEXT Next\nINVARIANT {inv}\n"
                );
                let out = migrate_str(
                    &source,
                    Some(&cfg),
                    &MigrateOptions { optimize, ..Default::default() },
                )
                .unwrap();
                assert!(
                    out.typecheck_errors.is_empty(),
                    "{:?}\n{}",
                    out.typecheck_errors,
                    out.code
                );
                let p = spock_types::load("present.spock", &out.code, None).unwrap();
                let report = check(&p, &Options { workers: 1, ..Options::exact() });
                match (inv, report.outcome) {
                    ("Distinct", Outcome::Ok) => assert_eq!(report.distinct, 2),
                    ("Missing", Outcome::InvariantViolated { trace, .. }) => {
                        assert_eq!(trace.len(), 2)
                    }
                    (_, other) => panic!("{other:?}\n{}", out.code),
                }
            }
        }
    }
}

#[test]
fn an_optional_let_result_is_wrapped_only_once() {
    let source = r"---- MODULE Items ----
EXTENDS Sequences
CONSTANTS Clients, Nil
VARIABLE xs
TypeOK == xs \in Seq(Clients) \cup {Nil}
Build(s) == IF s = {} THEN Nil ELSE LET c == CHOOSE x \in s : TRUE IN <<c>>
Init == xs = Nil
Next == xs' = Build(Clients)
Missing == xs = Nil
====";
    let cfg = "CONSTANTS Clients = {c1,c2}\nNil = Nil\nINIT Init\nNEXT Next\nINVARIANT Missing\n";
    for optimize in [true, false] {
        let out =
            migrate_str(source, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        let p = spock_types::load("items.spock", &out.code, None).unwrap();
        let report = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(matches!(report.outcome, Outcome::InvariantViolated { .. }), "{report:?}");
    }
}
