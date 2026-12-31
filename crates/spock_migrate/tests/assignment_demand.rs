use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn evaluate(init: &str, next: &str, expected_error: bool) {
    for optimize in [false, true] {
        let src = format!(
            r#"
---- MODULE Action ----
EXTENDS Integers
VARIABLES x, y
vars == <<x, y>>
Init == {init}
Next == {next}
====
"#
        );
        let opts = MigrateOptions { optimize, ..Default::default() };
        let r =
            migrate_str(&src, Some("INIT Init\nNEXT Next\nCHECK_DEADLOCK FALSE"), &opts).unwrap();
        assert!(r.typecheck_errors.is_empty(), "{:?}\n{}", r.typecheck_errors, r.code);
        let p = spock_types::load("action.spock", &r.code, None).unwrap();
        let result = check(&p, &Options::exact());
        if expected_error {
            assert!(
                matches!(result.outcome, Outcome::Error { .. }),
                "{:?}\n{}",
                result.outcome,
                r.code
            );
        } else {
            assert_eq!(result.outcome, Outcome::Ok, "{}", r.code);
        }
        assert!(result.unchecked.is_empty());
    }
}

const INIT: &str = r"x = 0 /\ y = 0";

#[test]
fn case_needs_a_matching_arm_only_when_evaluated() {
    for next in [r"CASE x = 1 -> UNCHANGED vars", r"y' = y /\ CASE x = 1 -> x' = 1"] {
        evaluate(INIT, next, true);
    }
    for next in [
        r"CASE x = 0 -> UNCHANGED vars",
        r"CASE x = 1 -> x' = x /\ y' = y [] OTHER -> UNCHANGED vars",
        r"x = 1 /\ CASE y = 1 -> UNCHANGED vars",
    ] {
        evaluate(INIT, next, false);
    }
}

#[test]
fn only_generated_successors_must_assign_every_variable() {
    for next in [
        r"x' = 1",
        r"x = 0",
        r"x' = x \/ UNCHANGED vars",
        r"x' \in {0, 1}",
        r"IF x = 0 THEN x' = 1 ELSE UNCHANGED vars",
    ] {
        evaluate(INIT, next, true);
    }
    for next in [
        r"UNCHANGED vars",
        r"x' = 1 /\ UNCHANGED y",
        r"x = 1 /\ x' = 1",
        r"x' \in 1..0 /\ y = 0",
        r"IF x = 1 THEN x' = 1 ELSE UNCHANGED vars",
    ] {
        evaluate(INIT, next, false);
    }
}

#[test]
fn binding_order_in_init_and_next_is_observable() {
    evaluate(r"x = y /\ y = 1", r"UNCHANGED vars", true);
    evaluate(r"y = 1 /\ x = y", r"UNCHANGED vars", false);
    evaluate(INIT, r"x' = y' /\ y' = 1", true);
    evaluate(INIT, r"y' = 1 /\ x' = y'", false);
    evaluate(INIT, r"UNCHANGED y /\ x' = y'", false);
    evaluate(INIT, r"x = 1 /\ x' = y' /\ y' = 1", false);
}

#[test]
fn init_guards_see_previous_bindings() {
    evaluate(r"x = 0 /\ ENABLED (x' = x) /\ y = 0", r"UNCHANGED vars", false);
    evaluate(r"x \in {0,1} /\ x = 1 /\ y = x", r"IF x = 0 THEN x' = 42 ELSE UNCHANGED vars", false);
}

#[test]
fn guards_do_not_jump_over_partial_expressions() {
    for prefix in [
        r"x' = 1 \div x /\ UNCHANGED y",
        r"UNCHANGED <<x, <<7,8>>[x], y>>",
        r"x' = x + 1 /\ UNCHANGED y /\ <<1,2>>[x' - 1] = 0",
    ] {
        evaluate(INIT, &format!(r"{prefix} /\ x > 0"), true);
        evaluate(INIT, &format!(r"x > 0 /\ {prefix}"), false);
    }
    let init = r"x = 0 /\ y = [i \in 1..2 |-> 0]";
    let expr = r"y' = [i \in 1..2 |-> 1 \div (i - 2)] /\ x' = 1";
    evaluate(init, &format!(r"{expr} /\ x > 0"), true);
    evaluate(init, &format!(r"x > 0 /\ {expr}"), false);
}

#[test]
fn primed_disjunctions_switch_to_predicates_only_after_the_last_binding() {
    evaluate(INIT, r"x' = 0 /\ y' = 0 /\ (x' = 0 \/ 1 \div 0 = 0)", false);
    evaluate(INIT, r"x' = 0 /\ (x' = 0 \/ 1 \div 0 = 0) /\ y' = 0", true);
    for (step, generated) in
        [(r"x' = 0 /\ y' = 0 /\ (x' = 0 \/ TRUE)", 2), (r"x' = 0 /\ (x' = 0 \/ TRUE) /\ y' = 0", 3)]
    {
        let src =
            format!("---- MODULE Count ----\nVARIABLES x,y\nInit == {INIT}\nNext == {step}\n====");
        for optimize in [false, true] {
            let opts = MigrateOptions { optimize, ..Default::default() };
            let r = migrate_str(&src, Some("INIT Init NEXT Next"), &opts).unwrap();
            assert!(r.typecheck_errors.is_empty(), "{:?}\n{}", r.typecheck_errors, r.code);
            let p = spock_types::load("count.spock", &r.code, None).unwrap();
            let result = check(&p, &Options::exact());
            assert_eq!(result.outcome, Outcome::Ok, "{}", r.code);
            assert_eq!(result.generated, generated, "{}", r.code);
        }
    }
}

#[test]
fn chosen_function_on_a_sequence_domain_can_be_concatenated() {
    let src = r"---- MODULE ChooseSeq ----
EXTENDS Naturals, Sequences, FiniteSets
VARIABLE row
Init == row = <<0>>
Next == /\ Len(row) = 1
        /\ LET l == CHOOSE p \in [1..2 -> {1,2}] : p[1] = 1 /\ p[2] = 2
           IN row' = row \o l
Good == Len(row) = 1 \/ (row[2] = 1 /\ row[3] = 2)
====";
    for optimize in [false, true] {
        let opts = MigrateOptions { optimize, ..Default::default() };
        let r = migrate_str(
            src,
            Some("INIT Init NEXT Next INVARIANT Good CHECK_DEADLOCK FALSE"),
            &opts,
        )
        .unwrap();
        assert!(r.typecheck_errors.is_empty(), "{:?}\n{}", r.typecheck_errors, r.code);
        let p = spock_types::load("row.spock", &r.code, None).unwrap();
        let result = check(&p, &Options::exact());
        assert_eq!(result.outcome, Outcome::Ok, "{}", r.code);
        assert_eq!(result.distinct, 2);
    }
}

#[test]
fn dynamically_indexed_rows_of_sets_preserve_the_filter() {
    let src = r"---- MODULE Rows ----
EXTENDS Naturals
CONSTANT Graphs
VARIABLE graph
Has(g,n) == 1 \in g[n]
Rows == {g \in {<<{2},a,b>> : a \in {{1},{2}}, b \in SUBSET {1}} : Has(g,2)}
Init == graph \in Graphs
Next == UNCHANGED graph
Good == Has(graph,2) /\ ~Has(graph,1)
====";
    for optimize in [false, true] {
        let opts = MigrateOptions { optimize, ..Default::default() };
        let r = migrate_str(
            src,
            Some("CONSTANT Graphs <- Rows\nINIT Init NEXT Next INVARIANT Good"),
            &opts,
        )
        .unwrap();
        assert!(r.typecheck_errors.is_empty(), "{:?}\n{}", r.typecheck_errors, r.code);
        let p = spock_types::load("rows.spock", &r.code, None).unwrap();
        let result = check(&p, &Options::exact());
        assert_eq!(result.outcome, Outcome::Ok, "{}", r.code);
        assert_eq!(result.distinct, 2);
    }
}
