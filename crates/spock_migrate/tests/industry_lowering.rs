use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn verify(src: &str, states: u64) {
    for optimize in [true, false] {
        let output = migrate_str(
            src,
            Some("INIT Init\nNEXT Next\nINVARIANT Good\nCHECK_DEADLOCK FALSE\n"),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(
            output.typecheck_errors.is_empty(),
            "{:?}\n{}",
            output.typecheck_errors,
            output.code
        );
        assert!(!output.code.contains("TODO"), "{}", output.code);
        let p = spock_types::load("case.spock", &output.code, None).unwrap();
        let r = check(&p, &Options::exact());
        assert_eq!(r.outcome, Outcome::Ok, "{}", output.code);
        assert!(r.unchecked.is_empty());
        assert_eq!(r.distinct, states, "{}", output.code);
    }
}

#[test]
fn init_let_scopes_can_bind_fields_in_a_larger_conjunction() {
    verify(
        r"---- MODULE InitBlocks ----
EXTENDS Integers
VARIABLES x,y,z
Init == /\ LET a == 1
               b == a + 1
               unused == 1 \div 0
           IN /\ x = b
              /\ y = b + a
        /\ z = 9
Next == UNCHANGED <<x,y,z>>
Good == x = 2 /\ y = 3 /\ z = 9
====",
        1,
    );
}

#[test]
fn inline_record_conditions_are_not_parsed_as_blocks() {
    verify(
        r"---- MODULE Conditional ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == x' = IF [a |-> x] = [a |-> 0] THEN 1 ELSE 0
Good == x \in {0,1}
====",
        2,
    );
}

#[test]
fn case_and_action_guards_can_construct_records() {
    verify(
        r"---- MODULE BracedGuard ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == IF [a |-> x].a = 0 THEN x' = 1 ELSE x' = 0
Good == CASE [a |-> x].a = 0 -> TRUE [] OTHER -> x = 1
====",
        2,
    );
}

#[test]
fn a_sum_variant_can_have_a_set_field() {
    verify(
        r"---- MODULE SetProjection ----
EXTENDS Integers
VARIABLE x
A == [items: SUBSET {1}]
B == [done: BOOLEAN]
Choices == A \cup B
Init == x \in Choices
Next == UNCHANGED x
Good == x \in B \/ x.items \subseteq {1}
====",
        4,
    );
}

#[test]
fn deterministic_aliases_can_depend_on_earlier_initial_choices() {
    verify(
        r"---- MODULE Dependent ----
EXTENDS Integers
VARIABLES z, high, low, x
Init == /\ x \in 0..2
        /\ low = x
        /\ high = low + 1
        /\ IF x = 0 THEN z = low ELSE z \in low..high
Next == UNCHANGED <<x, low, high, z>>
Good == /\ low = x
        /\ high = x + 1
        /\ IF x = 0 THEN z = 0 ELSE z \in x..(x+1)
====",
        5,
    );
}

#[test]
fn repeated_primed_equalities_before_an_action_if_are_constraints() {
    // Only x = 1 can meet both constraints. Rebinding x' to 2 lets the
    // second step reach (2, 2) even though its first equality is false.
    verify(
        r"---- MODULE RepeatedPrime ----
EXTENDS Integers
VARIABLES x, y
Init == x = 1 /\ y = 0
Next == /\ x' = x + 1
        /\ x' = 2
        /\ IF x' = 2 THEN y' = x ELSE y' = 0
Good == y <= 1
====",
        2,
    );
}

#[test]
fn primed_if_binding_keeps_outer_quantifier_visible() {
    verify(
        r"---- MODULE PrimedName ----
EXTENDS Integers
VARIABLES x, y
Init == x = 1 /\ y = 0
Next == \E x_next \in {3} :
            /\ x' = 2
            /\ IF x' = 2 THEN y' = x_next ELSE y' = 0
Good == y = 0 \/ y = 3
====",
        2,
    );
}

#[test]
fn direct_disjunctive_guards_enumerate_but_boolean_values_short_circuit() {
    for optimize in [true, false] {
        for (guard, generated, error) in [
            (r"x = 1 \/ x > 0", 3, false),
            (r"IF x = 1 THEN x = 1 \/ x > 0 ELSE 1 \div 0 = 5", 3, false),
            (r"IF x = 2 THEN 1 \div 0 = 5 ELSE x = 1 \/ x > 0", 3, false),
            (r"IF x = 1 THEN x = 1 \/ 1 \div 0 = 5 ELSE TRUE", 0, true),
            (r"x = 1 \/ x > 0 \/ x < 2", 4, false),
            (r"x = 1 \/ 1 \div 0 = 5", 0, true),
            (r"(x = 1 \/ 1 \div 0 = 5) = TRUE", 2, false),
            (r"x = 2 /\ (x = 1 \/ 1 \div 0 = 5)", 1, false),
        ] {
            let src = format!(
                r"---- MODULE Guard ----
EXTENDS Integers
VARIABLE x
Init == x = 1
Next == /\ ({guard})
        /\ x' = 1
===="
            );
            let output = migrate_str(
                &src,
                Some("INIT Init\nNEXT Next\nCHECK_DEADLOCK FALSE\n"),
                &MigrateOptions { optimize, ..Default::default() },
            )
            .unwrap();
            assert!(output.typecheck_errors.is_empty(), "{}", output.code);
            let program = spock_types::load("guard.spock", &output.code, None).unwrap();
            let r = check(&program, &Options::exact());
            if error {
                assert!(matches!(r.outcome, Outcome::Error { .. }), "{}", output.code);
            } else {
                assert_eq!(r.outcome, Outcome::Ok, "{}", output.code);
                assert_eq!(r.generated, generated, "{}", output.code);
                assert_eq!(r.distinct, 1);
            }
        }
    }
}

#[test]
fn inlined_helpers_use_each_callers_element_type_without_a_phantom_default() {
    let source = r"---- MODULE InlineDomain ----
EXTENDS Integers
VARIABLE x
Copy(f) == [i \in {1} |-> f[i]]
Init == x = 0
Next == x' = x
Good == Copy([i \in {1} |-> TRUE])[1] /\ Copy([i \in {1} |-> 3])[1] = 3
====";
    verify(source, 1);
    for optimize in [true, false] {
        let cfg = "INIT Init\nNEXT Next\nINVARIANT Good\n";
        let result =
            migrate_str(source, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    }
}

#[test]
fn product_keys_remain_length_sensitive_with_a_longer_sequence_sentinel() {
    let source = r"---- MODULE ProductKeys ----
EXTENDS Integers, Sequences
VARIABLES lock, seen
Keys == {1, 2} \X {1}
Empty == <<1, 1, 1>>
Init == lock = Empty /\ seen = {}
Next == \E key \in Keys :
    /\ lock' = key
    /\ seen' = seen \cup {key}
Good == /\ lock \in Keys \cup {Empty}
        /\ (Len(lock) = 3) = (lock = Empty)
        /\ Empty \notin seen
        /\ seen \subseteq Keys
====";
    verify(source, 5);
}

#[test]
fn named_guard_calls_preserve_branches_and_boolean_context() {
    let src = r"---- MODULE Named ----
EXTENDS Integers
VARIABLE x
P(i) == i >= 0 \/ i <= 1
Q == x >= 0 /\ P(x)
Init == x = 0
Next == Q /\ (P(x) \/ P(x)) /\ x' = 1
====";
    for optimize in [true, false] {
        for (step, generated) in
            [("Q", 5), ("P(x) = TRUE", 3), ("P(x) \\/ P(x)", 9), ("Q /\\ (P(x) \\/ P(x))", 17)]
        {
            let m = migrate_str(
                &src.replace("Q /\\ (P(x) \\/ P(x))", &format!("({step})")),
                Some("INIT Init\nNEXT Next\n"),
                &MigrateOptions { optimize, ..Default::default() },
            )
            .unwrap();
            let p = spock_types::load("named.spock", &m.code, None).unwrap();
            let result = check(&p, &Options::exact());
            assert_eq!(result.outcome, Outcome::Ok);
            assert_eq!(result.distinct, 2);
            assert_eq!(result.generated, generated, "{step}\n{}", m.code);
        }
    }
}

#[test]
fn configured_models_only_diagnose_signatures_that_can_be_used() {
    let src = r"---- MODULE Unused ----
VARIABLE x
Empty == {}
Same(a, b) == a = b
Wrapper == Same(Empty, {})
Init == x = 0
Next == x' = 1
Good == x = 0 \/ x = 1
====";
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Good\nCHECK_DEADLOCK FALSE\n";
    for optimize in [true, false] {
        let opts = MigrateOptions { optimize, ..Default::default() };
        let unused = migrate_str(src, Some(cfg), &opts).unwrap();
        assert!(unused.diagnostics.is_empty(), "{:?}", unused.diagnostics);
        let unconfigured = migrate_str(src, None, &opts).unwrap();
        assert!(unconfigured.diagnostics.iter().any(|d| d.message.contains("Same")));
        for use_site in ["Empty = {}", "TRUE \\/ Wrapper"] {
            let used = src.replace("x = 0 \\/ x = 1", use_site);
            let configured = migrate_str(&used, Some(cfg), &opts).unwrap();
            assert!(configured.diagnostics.iter().any(|d| d.message.contains("Empty")));
        }
    }
    verify(src, 2);
}
