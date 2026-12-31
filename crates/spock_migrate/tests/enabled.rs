use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, MigrateResult, migrate_str};

fn translate(action: &str, optimize: bool) -> MigrateResult {
    let tla = format!(
        r#"
---- MODULE EnabledWitness ----
EXTENDS Integers, Sequences
VARIABLES x,y
Init == x = 0 /\ y = 0
Next == (ENABLED ({action}) /\ x' = 1 /\ y' = 1) \/ UNCHANGED <<x,y>>
====
"#
    );
    migrate_str(
        &tla,
        Some("INIT Init\nNEXT Next\nCHECK_DEADLOCK FALSE\n"),
        &MigrateOptions { optimize, ..Default::default() },
    )
    .unwrap()
}

fn run(action: &str, states: Option<u64>) {
    for optimize in [false, true] {
        let m = translate(action, optimize);
        assert!(m.typecheck_errors.is_empty(), "{action}: {:?}\n{}", m.typecheck_errors, m.code);
        let p = spock_types::load("enabled.spock", &m.code, None).unwrap();
        let r = check(&p, &Options::exact());
        if let Some(expected) = states {
            assert_eq!(r.outcome, Outcome::Ok, "{action}\n{}", m.code);
            assert_eq!(r.distinct, expected, "{action}\n{}", m.code);
        } else {
            assert!(
                matches!(r.outcome, Outcome::Error { .. }),
                "{action}: {:?}\n{}",
                r.outcome,
                m.code
            );
        }
    }
}

#[test]
fn enabled_demands_assignments_only_along_a_live_path() {
    run(r"x' = 1 /\ y' = 5 \div 0", None);
    run(r"x' = 1 /\ y' = 5 \div 0 /\ FALSE", None);
    run(r"FALSE /\ y' = 5 \div 0", Some(1));
    run(r"x' = 1 \/ y' = 5 \div 0", Some(2));
    run(r"CASE FALSE -> x' = 1", None);
    run(r"CASE FALSE -> y' = 5 \div 0 [] OTHER -> x' = 1", Some(2));
}

#[test]
fn enabled_searches_for_a_single_consistent_witness() {
    run(r"x' = 1 /\ x' = 2", Some(1));
    run(r"x' \in {} /\ y' = 5 \div 0", Some(1));
    run(r"y' = 1 /\ x' = y' /\ x' = 1", Some(2));
    run(r"x' \in {1,2} /\ x' = 3", Some(1));
    run(r"x' \in {1,2} /\ x' = 2", Some(2));
    run(r"(x' = 1 \/ x' = 2) /\ x' = 2", Some(2));
    run(r"(TRUE \/ (1 \div 0 = 0)) /\ FALSE", None);
    run(r"(\E i \in {1,2} : x' = i) /\ x' = 2", Some(2));
    run(r"UNCHANGED x /\ x' = 1", Some(1));
    run(r"x' = 1 /\ UNCHANGED x", Some(1));
}

#[test]
fn enabled_does_not_read_an_outer_successor() {
    for action in [r"x' = y' /\ y' = 1", r"1 = x'", r"x' # 1"] {
        run(action, None);
        run(&format!(r"FALSE /\ ({action})"), Some(1));
        run(&format!(r"TRUE \/ ({action})"), Some(2));
    }
    run(r"x' = IF x = 2 THEN y' ELSE 1", Some(2));
    run(r"x' = IF x = 1 THEN y' ELSE 1", None);
}

#[test]
fn enabled_requires_a_finitely_searchable_action() {
    for action in
        [r"\E j : x' = j", r"[](x = 0)", r"<>(x = 1)", r"(x = 0) ~> (x = 1)", r"\EE j : j' = 0"]
    {
        let m = translate(action, true);
        assert!(
            m.typecheck_errors.iter().any(|e| e.contains("ENABLED")),
            "{action}: {:?}\n{}",
            m.typecheck_errors,
            m.code
        );
    }
}

#[test]
fn enabled_quantifiers_share_the_same_successor() {
    run(r"\A i \in {1, 2} : x' = i", Some(1));
    run(r"\A i \in {1, 2} : x' \in {1, 2}", Some(2));
    run(r"(\A i \in {} : x' = i) /\ x' = 1", Some(2));
}

#[test]
fn enabled_selects_only_the_demanded_function_body() {
    run(r"[i \in {0,1} |-> x' = 1 \div i][1]", Some(2));
    run(r"[i \in {1} |-> x' = i][2]", None);
    run(r"[i \in {1}, j \in {2} |-> x' = i /\ y' = j][1,2]", Some(2));
    run(r"[<<i, j>> \in {<<1,2>>} |-> x' = i /\ y' = j][<<1,2>>]", Some(2));
}

#[test]
fn enabled_subset_choices_and_bound_strings() {
    run(r"x' \subseteq {1} /\ x' = {1}", Some(2));
    run(r"x' \subseteq {1} /\ x' = {2}", Some(1));
    run(r"x' = {} /\ x' \subseteq {1}", Some(2));
    run(r#"x' = "a" /\ x' \in STRING"#, Some(2));
}

#[test]
fn enabled_reevaluates_primed_let_aliases_in_its_own_successor() {
    for optimize in [false, true] {
        for (witness, expected) in [(r"x' = 7 /\ z = 7", true), (r"y' = 7 /\ z > 0", false)] {
            let tla = format!(
                r#"
---- MODULE EnabledAlias ----
EXTENDS Integers
VARIABLES x,y
D(arg) == LET k == arg IN LET z == k IN z >= 0 /\ ENABLED ({witness}) /\ z = 1
Init == x = 0 /\ y = 0
Next == x < 1 /\ x' = x + 1 /\ D(x') /\ y' = x
====
"#
            );
            let m = migrate_str(
                &tla,
                Some("INIT Init\nNEXT Next\nCHECK_DEADLOCK FALSE\n"),
                &MigrateOptions { optimize, ..Default::default() },
            )
            .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}{}", m.typecheck_errors, m.code);
            let p = spock_types::load("enabled.spock", &m.code, None).unwrap();
            let r = check(&p, &Options::exact());
            if expected {
                assert_eq!(r.outcome, Outcome::Ok, "{}", m.code);
                assert_eq!(r.distinct, 2, "{}", m.code);
            } else {
                assert!(matches!(r.outcome, Outcome::Error { .. }), "{:?}\\n{}", r.outcome, m.code);
            }
        }
    }
}

#[test]
fn enabled_searches_unlisted_function_spaces_left_to_right() {
    run(r"x' \in ([{1} -> {5}] \cup [{1} -> {3}]) /\ (x'[1] = 5 \/ x'[2] = 0)", Some(2));
    run(r"x' \in ([{1} -> {5}] \cup [{1} -> {3}]) /\ (x'[1] = 3 \/ x'[2] = 0)", None);
    run(r"x' \in ([{1} -> {3}] \cup [{1} -> {5}]) /\ (x'[1] = 3 \/ x'[2] = 0)", Some(2));
    run(r"x' \in ([{1} -> {5}] \cup [{1} -> {3}]) /\ x'[1] = 3", Some(2));
}

#[test]
fn primed_enabled_field_reads_the_enclosing_successor() {
    let src = r#"---- MODULE Signal ----
VARIABLES ready, seen
Init == ready = FALSE /\ seen = FALSE
Next == ~ready /\ ready' = TRUE /\ seen' = (ENABLED ready)'
Inv == ~seen
===="#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";
    for optimize in [false, true] {
        for (field, primed) in [("(ENABLED ready)'", true), ("(ENABLED ready)", false)] {
            let source = src.replace("(ENABLED ready)'", field);
            let out =
                migrate_str(&source, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let model = spock_types::load("signal.spock", &out.code, None).unwrap();
            match check(&model, &Options::exact()).outcome {
                Outcome::InvariantViolated { trace, .. } if primed => assert_eq!(trace.len(), 2),
                Outcome::Ok if !primed => (),
                other => panic!("unexpected result for {field}: {other:?}\n{}", out.code),
            }
        }
    }
}

#[test]
fn let_alias_on_the_left_of_an_enabled_assignment_binds_the_same_successor() {
    run(r"(LET a == x' IN a) = 0", Some(2));
    run(r"(LET a == x' b == a IN b) \in {0, 1} /\ x' = 1", Some(2));
    run(r"(LET a == x' IN a) = 0 /\ x' = 1", Some(1));
    run(r"x' = 1 /\ (LET a == x' IN a) = 0", Some(1));
    run(r"(LET a == x' IN a) = y'", None);
}
