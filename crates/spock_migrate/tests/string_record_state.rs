use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn string_sentinel_and_record_keep_distinct_identities() {
    // Deliberate difference from upstream 502c3bb8: comparing a record with a string faults
    // in TLC 2.19 (rc=76: `Attempted to check equality of record: [id |-> "none"] with
    // non-record "none"`), including in \in, sets, tuples, CASE and EXCEPT. Putting strings
    // and records in one sum type would silently turn those errors into `false`, so both the
    // direct comparison and the mode-guarded counterpart stay refused (matching main 9ff9cc3f).
    let src = r#"---- MODULE Request ----
EXTENDS Integers
CONSTANT Missing
VARIABLE request
Init == request = Missing
Next == \/ request' = [id |-> "none"]
        \/ request' = Missing
        \/ request' = "other"
Good == request = Missing \/ request = "other" \/ request.id = Missing
Bad == request.id = Missing
===="#;
    for optimize in [true, false] {
        for inv in ["Good", "Bad"] {
            let cfg =
                format!("CONSTANTS Missing = \"none\"\nINIT Init\nNEXT Next\nINVARIANT {inv}\n");
            let out =
                migrate_str(src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(
                !out.typecheck_errors.is_empty()
                    && spock_types::load("request.spock", &out.code, None).is_err(),
                "{inv} optimize={optimize}: expected refusal for mixed string/record state slot\n{}",
                out.code
            );
        }
    }

    // Mode-guarded counterpart (valid in TLC, deliberately refused here to prevent silent
    // false on incomparable string/record equality across all operators).
    let guarded = r#"---- MODULE GuardedRequest ----
EXTENDS Integers
CONSTANT Missing
VARIABLES mode, request
Init == mode = 0 /\ request = Missing
Next == \/ (mode = 0 /\ mode' = 1 /\ request' = [id |-> "none"])
        \/ (mode = 1 /\ mode' = 0 /\ request' = Missing)
Good == IF mode = 0 THEN request = Missing ELSE request.id = Missing
===="#;
    for optimize in [true, false] {
        let cfg = "CONSTANTS Missing = \"none\"\nINIT Init\nNEXT Next\nINVARIANT Good\n";
        let out =
            migrate_str(guarded, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
        assert!(
            !out.typecheck_errors.is_empty()
                && spock_types::load("guarded.spock", &out.code, None).is_err(),
            "guarded optimize={optimize}: expected refusal for mixed string/record state slot\n{}",
            out.code
        );
    }
}

#[test]
fn string_and_model_value_with_the_same_spelling_are_distinct_states() {
    let src = r#"---- MODULE Mutex ----
CONSTANT Clients
VARIABLE owner
Init == owner = "none"
Grant(c) == owner = "none" /\ owner' = c
Release(c) == owner = c /\ owner' = "none"
Next == \E c \in Clients : Grant(c) \/ Release(c)
Good == owner = "none" => \A c \in Clients : owner # c
Bad == owner = "none"
===="#;
    for optimize in [true, false] {
        for inv in ["Good", "Bad"] {
            let cfg = format!(
                "CONSTANT Clients = {{none, other}}\nINIT Init\nNEXT Next\nINVARIANT {inv}\n"
            );
            let out =
                migrate_str(src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let p = spock_types::load("owner.spock", &out.code, None).unwrap();
            let report = check(&p, &Options { workers: 1, ..Options::exact() });
            if inv == "Good" {
                assert_eq!(report.outcome, Outcome::Ok, "{}", out.code);
                assert_eq!((report.distinct, report.generated), (3, 5), "{}", out.code);
            } else {
                assert!(
                    matches!(report.outcome,Outcome::InvariantViolated { trace, .. } if trace.len() == 2)
                );
            }
        }
    }
}

#[test]
fn untyped_model_value_and_string_stay_comparable_in_sets_and_tuples() {
    // TLC 2.19 compares an untyped model value against a string as unequal without error
    // at top level, inside a set membership test, and inside a tuple.
    let src = r#"---- MODULE NestedMV ----
CONSTANT Clients
VARIABLE owner
Init == owner = "none"
Next == (\E c \in Clients : owner' = c) \/ owner' = "none"
Inv == /\ (owner = "none" => owner \notin Clients)
       /\ (owner \in Clients => owner \notin {"none", "other"})
       /\ (owner \in Clients => <<owner, 1>> # <<"none", 1>>)
===="#;
    let cfg = "CONSTANT Clients = {none, other}\nINIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";
    for optimize in [true, false] {
        let out = migrate_str(src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        let p = spock_types::load("nested_mv.spock", &out.code, None).unwrap();
        let report = check(&p, &Options { workers: 1, ..Options::exact() });
        assert_eq!(report.outcome, Outcome::Ok, "{}", out.code);
        assert_eq!(report.distinct, 3, "{}", out.code);
    }
}

#[test]
fn typed_model_values_never_join_strings_ints_or_bools_in_a_sum_type() {
    // TLC 2.19 faults (rc=75/76) on `A_1 = "other"`, `A_1 = 1`, `A_1 = FALSE`.
    // Never synthesize a sum type that would silently evaluate those comparisons to false.
    let cases = [
        (
            "state_slot_str",
            r#"---- MODULE T ----
EXTENDS Integers
CONSTANT First
VARIABLE x
Init == x = "none"
Next == x' = First
Inv == x # "other"
===="#,
        ),
        (
            "map_except_str",
            r#"---- MODULE T ----
EXTENDS Integers
CONSTANT First
VARIABLE m
Init == m = [i \in {1} |-> "none"]
Next == m' = [m EXCEPT ![1] = First]
Inv == m[1] # "other"
===="#,
        ),
        (
            "record_sum_field_bool",
            r#"---- MODULE T ----
EXTENDS Integers
CONSTANT First
VARIABLE m
Init == m = [i \in {1} |-> [f |-> TRUE, a |-> 1]]
Next == m' = [m EXCEPT ![1] = [f |-> First, b |-> 2]]
Inv == m[1].f # FALSE
===="#,
        ),
    ];
    let cfg = "CONSTANT First = A_1\nINIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";
    for (name, src) in cases {
        for optimize in [true, false] {
            let out =
                migrate_str(src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(
                !out.typecheck_errors.is_empty()
                    && spock_types::load("typed_mv_sum.spock", &out.code, None).is_err(),
                "{name} optimize={optimize}: expected refusal for typed model value sum\n{}",
                out.code
            );
        }
    }
}
