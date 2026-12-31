use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn guard(expr: &str, expected: Option<u64>) {
    let source = format!(
        r"---- MODULE Guard ----
EXTENDS Integers
VARIABLE x
P == x >= 0 \/ x <= 1
Local(z) == LET b == 1 IN IF x < b THEN (z = 0 \/ z <= b) ELSE z = 0
Allowed(z) == CASE z = 0 -> (TRUE \/ TRUE) /\ (TRUE \/ TRUE)
                  [] z = 1 -> TRUE
                  [] OTHER -> 1 \div 0 = z
Witness(z) == \E i \in {{1,2}} : i >= z
Init == x = 0
Next == /\ {expr}
        /\ x' = 1
===="
    );
    for optimize in [true, false] {
        let output = migrate_str(
            &source,
            Some("INIT Init\nNEXT Next\n"),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(
            output.typecheck_errors.is_empty(),
            "{:?}\n{}",
            output.typecheck_errors,
            output.code
        );
        let program = spock_types::load("case.spock", &output.code, None).unwrap();
        let result = check(&program, &Options::exact());
        if let Some(generated) = expected {
            assert_eq!(result.outcome, Outcome::Ok, "{expr}\n{}", output.code);
            assert_eq!(result.distinct, 2);
            assert_eq!(result.generated, generated, "{expr}\n{}", output.code);
        } else {
            assert!(
                matches!(result.outcome, Outcome::Error { ref message, .. } if message.contains("zero")),
                "{:?}\n{}",
                result.outcome,
                output.code
            );
        }
    }
}

#[test]
fn existential_action_guards_enumerate_satisfying_witnesses() {
    guard(r"(\E i \in {1,2}: i >= x)", Some(5));
    guard(r"Witness(x)", Some(5));
    guard(r"((\E i \in {1,2}: i >= x) = TRUE)", Some(3));
    guard(r"(\E i \in {1,2}: TRUE \/ TRUE)", Some(9));
}

#[test]
fn a_later_action_witness_can_demand_an_error() {
    guard(r"(\E i \in {1,2}: i = 1 \/ 1 \div (2-i) = 1)", None);
    guard(r"((\E i \in {1,2}: i = 1 \/ 1 \div (2-i) = 1) = TRUE)", Some(3));
}

#[test]
fn universally_quantified_alternatives_multiply_only_overlaps() {
    guard(r"(\A i \in {1,2}: TRUE \/ TRUE)", Some(9));
    guard(r"(\A i \in {1,2}: i = 1 \/ TRUE)", Some(5));
    guard(r"(\A i \in {1,2}: i = 1 \/ i = 2)", Some(3));
    guard(r"(TRUE \/ (\A i \in {1,2}: TRUE \/ TRUE))", Some(11));
    guard(r"((\A i \in {1,2}: TRUE \/ TRUE) = TRUE)", Some(3));
    guard(r"(\A i \in 1..0: TRUE \/ TRUE)", Some(3));
}

#[test]
fn universal_guards_demand_alternatives_only_on_reachable_paths() {
    guard(r"(\A i \in {1,2}: TRUE \/ 1 \div 0 = i)", None);
    guard(r"(IF x >= 0 THEN TRUE ELSE (\A i \in {1,2}: TRUE \/ 1 \div 0 = i))", Some(3));
    guard(r"(TRUE \/ (\A i \in 1..2: FALSE \/ 1 \div (i-2) = 5))", Some(3));
}

#[test]
fn nested_action_choices_preserve_boolean_contexts_and_multiplicity() {
    guard(r"(TRUE \/ (P /\ P))", Some(11));
    guard(r"((P /\ P) \/ FALSE)", Some(9));
    guard(r"(x = 1 => P)", Some(4));
    guard(r"(P => TRUE)", Some(3));
    guard(r"(IF P THEN TRUE ELSE (TRUE \/ TRUE))", Some(3));
    guard(r"(IF P THEN P ELSE FALSE)", Some(5));
    guard(r"(IF x=0 THEN P ELSE (P /\ P))", Some(7));
    guard(r"(IF x>=0 THEN P ELSE (1 \div 0 = x \/ TRUE))", Some(5));
    guard(r"((x=1 => P) = TRUE)", Some(3));
}

#[test]
fn universal_alternatives_only_branch_when_the_premise_holds() {
    guard(r"(TRUE => \A i \in {1,2}: i = 1 => TRUE \/ TRUE)", Some(5));
    guard(r"(FALSE => \A i \in {1 \div 0}: TRUE \/ TRUE)", Some(3));
    guard(r"(\A i \in {1,2}: i = 2 => TRUE \/ 1 \div (i-1) = 1)", Some(5));
    guard(r"(\A i \in {1,2}: i = 1 => TRUE \/ 1 \div (i-1) = 1)", None);
}

#[test]
fn a_guarded_disjunct_demands_only_the_selected_witness_domain() {
    guard(r"(TRUE \/ (TRUE /\ (\E i \in {1,2}: i > 0)))", Some(7));
    guard(r"(TRUE \/ (FALSE /\ (\E i \in {1 \div 0}: i = 1)))", Some(3));
    guard(r"(TRUE \/ (TRUE /\ (\E i \in {1 \div 0}: i = 1)))", None);
}

#[test]
fn named_guards_keep_local_bindings_in_each_selected_path() {
    guard("Local(0)", Some(4));
    guard("Local(0) = TRUE", Some(3));
}

#[test]
fn selected_case_guard_counts_overlapping_arms_only_in_action_position() {
    // Four paths from x=0, one from x=1, and the initial state.
    guard("Allowed(x)", Some(6));
    guard("Allowed(x) = TRUE", Some(3));
    guard(r"(CASE FALSE -> 1 \div 0 = 1 [] OTHER -> TRUE \/ TRUE)", Some(5));
    guard(r"(CASE TRUE -> TRUE \/ (1 \div 0 = 1) [] OTHER -> TRUE)", None);
}

#[test]
fn importing_integers_does_not_make_a_set_parameter_infinite() {
    for (test, generated) in [(r"i >= x", Some(5)), (r"1 \div (2 - i) = 1", None)] {
        let source = format!(
            r"---- MODULE Finite ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Advance(S) == /\ \E i \in S : {test}
              /\ x' = 1
Next == Advance({{1, 2}})
===="
        );
        for optimize in [true, false] {
            let output = migrate_str(
                &source,
                Some("INIT Init\nNEXT Next\n"),
                &MigrateOptions { optimize, ..Default::default() },
            )
            .unwrap();
            assert!(output.typecheck_errors.is_empty(), "{}", output.code);
            let program = spock_types::load("parameter.spock", &output.code, None).unwrap();
            let result = check(&program, &Options::exact());
            if let Some(count) = generated {
                assert_eq!((result.distinct, result.generated), (2, count), "{}", output.code);
                assert_eq!(result.outcome, Outcome::Ok);
            } else {
                assert!(
                    matches!(result.outcome, Outcome::Error { ref message, .. } if message.contains("zero")),
                    "{:?}",
                    result.outcome
                );
            }
        }
    }
}

#[test]
fn universal_witnesses_count_independent_choices_per_key() {
    guard(r"(\A i \in {1,2}: \E j \in 1..i: j > 0)", Some(5));
    guard(r"(\A i \in {1,2}: Witness(0))", Some(9));
    guard(r"(\A i \in {1,2}: \E j \in {0}: j = 0 \/ TRUE)", Some(9));
    guard(r"(\A i \in {1,2}: i = 1 => Witness(0))", Some(5));
    guard(r"(\A i \in 1..0: Witness(0))", Some(3));
    guard(r"((\A i \in {1,2}: Witness(0)) = TRUE)", Some(3));
    guard(r"(\A i \in {1,2,3}: \E j \in 1..i : j <= i)", Some(13));
}

#[test]
fn a_disabled_witness_domain_is_never_evaluated() {
    guard(r"(FALSE => \A i \in {1,2}: \E j \in {1 \div 0}: j = i)", Some(3));
    guard(r"(\A i \in {1,2}: i = 2 => \E j \in {1 \div (i-1)}: j = 1)", Some(3));
    guard(r"(\A i \in {1,2}: \E j \in {1,2}: 1 \div (2-j) = 1)", None);
}

#[test]
fn existential_witnesses_inside_let_stay_choices_in_action_position() {
    guard(r"(LET S == {1, 2} IN \E i \in S: i >= x)", Some(5));
    guard(r"(LET S == {1, 2} IN (\E i \in S: i >= x) = TRUE)", Some(3));
}

#[test]
fn action_frames_filter_successors_and_test_already_bound_values() {
    let source = r"---- MODULE Frames ----
EXTENDS Integers
VARIABLES x, y
Init == x = 0 /\ y = 0
Set == x' = 1 /\ y' = 0
Next == \/ <<Set>>_x
        \/ <<Set>>_y /\ 1 \div 0 = 1
        \/ /\ x' = 1 /\ y' = 0
           /\ IF [FALSE]_y THEN TRUE ELSE 1 \div 0 = 1
           /\ IF <<Set>>_x THEN x = 0 ELSE x = 1
           /\ IF [UNCHANGED x]_x THEN x = 1 ELSE x = 0
====";
    for optimize in [true, false] {
        for failing in [false, true] {
            let source =
                if failing { source.replace("<<Set>>_y", "<<Set>>_x") } else { source.to_owned() };
            let out = migrate_str(
                &source,
                Some("INIT Init\nNEXT Next\n"),
                &MigrateOptions { optimize, ..Default::default() },
            )
            .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let p = spock_types::load("frames.spock", &out.code, None).unwrap();
            let result = check(&p, &Options::exact());
            assert!(result.unchecked.is_empty());
            if failing {
                assert!(
                    matches!(result.outcome, Outcome::Error { .. }),
                    "{result:?}\n{}",
                    out.code
                );
            } else {
                assert_eq!(result.outcome, Outcome::Ok, "{}", out.code);
                assert_eq!((result.distinct, result.generated), (2, 4), "{}", out.code);
            }
        }
    }
}

#[test]
fn nested_witness_choices_keep_the_entire_tuple_and_demand_the_last_value() {
    guard(r"(\A i \in {1,2}: \E j \in {1,2}: \E k \in {1,2}: TRUE)", Some(33));
    guard(r"(\A i \in {1,2}: \E j \in {1,2}: \E k \in 1..j: k <= j)", Some(19));
    guard(r"(\A i \in {1,2}: \E j \in {1,2}: \E k \in {1,2}: 1 \div (2-k) = 1)", None);
    guard(r"(\A i \in {1,2}: \E j \in {1}: LET T == TRUE IN T \/ 1 \div 0 = j)", None);
    guard(r"(\A i \in {1,2}: \E j \in {1}: LET T == TRUE IN (T \/ 1 \div 0 = j) = TRUE)", Some(3));
}

#[test]
fn indexed_frame_predicates_observe_the_successor() {
    let source = r"---- MODULE Index ----
EXTENDS Integers
VARIABLE x
Init == x = [i \in 1..3 |-> i]
Next == \/ /\ UNCHANGED x
           /\ \A i \in 1..3 : UNCHANGED x[i]
        \/ /\ x' = [x EXCEPT ![1] = 7]
           /\ IF UNCHANGED x[1] THEN FALSE ELSE TRUE
====";
    for optimize in [true, false] {
        let out = migrate_str(
            source,
            Some("INIT Init\nNEXT Next\n"),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        let p = spock_types::load("index.spock", &out.code, None).unwrap();
        let r = check(&p, &Options::exact());
        assert_eq!(r.outcome, Outcome::Ok);
        assert_eq!((r.distinct, r.generated), (2, 4), "{}", out.code);
    }
}

#[test]
fn positive_action_guards_count_each_product_witness() {
    guard(r"(\E i, j \in {1,2} : i # j)", Some(5));
    guard(r"(\E i \in {1,2}, j \in {2,3} : i < j)", Some(7));
    guard(r"((\E i, j \in {1,2} : i # j) = TRUE)", Some(3));
    guard(r"(\E i, j \in {1,2} : 1 \div (4-i-j) >= 0)", None);
}

#[test]
fn selected_paths_preserve_named_and_product_witnesses() {
    guard(r"(FALSE \/ Witness(x))", Some(5));
    guard(r"(x = 0 => Witness(x))", Some(4));
    guard(r"(IF x = 0 THEN Witness(0) ELSE Witness(2))", Some(4));
    guard(r"(IF x = 0 THEN (\E a,b \in {1,2}: a # b) ELSE TRUE)", Some(4));
    guard(r"(IF TRUE THEN Witness(0) ELSE (\E a \in 1..(1 \div 0): TRUE))", Some(5));
    guard(r"(IF FALSE THEN (\E a \in 1..(1 \div 0): TRUE) ELSE Witness(2))", Some(3));
    guard(r"(FALSE => (\E a \in 1..(1 \div 0): TRUE))", Some(3));
}

#[test]
fn nested_universal_alternatives_count_each_action_witness_only() {
    let source = r#"---- MODULE Ready ----
CONSTANT Nodes
VARIABLE status
Ready == \A i \in Nodes : status[i] \in {"prepared"} \/ \E j \in Nodes : status[j] \in {"committed"}
Overlap == \A i \in Nodes : status[i] = "committed" \/ \E j \in Nodes : status[j] = "committed"
Init == status = [i \in Nodes |-> "committed"]
Next == Ready /\ UNCHANGED status
===="#;
    for optimize in [true, false] {
        for (guard, generated) in [
            // Per key there are two witnesses, plus a third path when
            // the left arm is also true. Include the initial state.
            ("Ready", 5),
            ("Overlap", 10),
            ("Overlap = TRUE", 2),
            ("Ready = TRUE", 2),
            ("IF Ready THEN TRUE ELSE FALSE", 2),
            ("Ready => TRUE", 2),
        ] {
            let output = migrate_str(
                &source.replace("Next == Ready", &format!("Next == ({guard})")),
                Some("CONSTANT Nodes = {n1, n2}\nINIT Init\nNEXT Next"),
                &MigrateOptions { optimize, ..Default::default() },
            )
            .unwrap();
            assert!(
                output.typecheck_errors.is_empty(),
                "{:?}\n{}",
                output.typecheck_errors,
                output.code
            );
            let program = spock_types::load("ready.spock", &output.code, None).unwrap();
            let result = check(&program, &Options::exact());
            assert_eq!(result.outcome, Outcome::Ok, "{}", output.code);
            assert_eq!(
                (result.distinct, result.generated),
                (1, generated),
                "{guard}\n{}",
                output.code
            );
        }
    }
}
