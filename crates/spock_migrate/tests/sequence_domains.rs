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
