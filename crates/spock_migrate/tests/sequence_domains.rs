use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn verify(module: &str, states: u64) {
    for optimize in [true, false] {
        for (property, valid) in [("Good", true), ("Bad", false)] {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {property}\nCHECK_DEADLOCK FALSE\n");
            let out =
                migrate_str(module, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let program = spock_types::load("choices.spock", &out.code, None).unwrap();
            let report = check(&program, &Options::exact());
            if valid {
                assert_eq!(report.outcome, Outcome::Ok, "{}", out.code);
                assert_eq!(report.distinct as u64, states);
            } else {
                assert!(matches!(report.outcome, Outcome::InvariantViolated { .. }), "{report:?}");
            }
        }
    }
}

#[test]
fn sequence_function_choices_use_exact_lengths_including_empty_domains() {
    verify(
        r"---- MODULE SequencesChosen ----
EXTENDS Integers, Sequences
VARIABLES n, s
Init == /\ n \in -1..2 /\ s \in [1..n -> {3,4}]
Next == /\ UNCHANGED n /\ s' \in [1..n -> {3,4}]
Good == Len(s) = (IF n < 0 THEN 0 ELSE n)
Bad == n # 2 \/ s[1] # 4 \/ s[2] # 3
====",
        8,
    );
}

#[test]
fn a_named_sequence_domain_preserves_indices_and_source_order() {
    verify(
        r"---- MODULE Copy ----
EXTENDS Integers, Sequences
VARIABLE s
Opening == <<3, 7, 2>>
Members == DOMAIN Opening
Init == s = Opening
Next == /\ s[1] = 3 /\ s' = [m \in Members |-> s[m] + m]
Good == Len(s) = 3 /\ (s[1] = 3 \/ (s[1] = 4 /\ s[2] = 9 /\ s[3] = 5))
Bad == s[1] = 3
====",
        2,
    );
}

#[test]
fn quantified_suffixes_preserve_exact_length_and_one_based_indices() {
    verify(
        r"---- MODULE Suffixes ----
EXTENDS Integers, Sequences
VARIABLE s
Init == s = <<3>>
Next == UNCHANGED s
Good == /\ \A k \in 0..2 : \A tail \in [1..k -> {1,2}] :
                Len(s \o tail) = k + 1
        /\ \E t \in [1..2 -> {1,2}] : Len(t) = 2 /\ t[1] = 2 /\ t[2] = 1
Bad == \A t \in [1..2 -> {1,2}] : Len(t) = 2 /\ t[1] = 2
====",
        1,
    );
}
