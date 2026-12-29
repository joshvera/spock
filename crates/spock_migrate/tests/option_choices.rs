use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn choices_into_optional_state_preserve_the_exact_domain_and_primed_reads() {
    let source = r"---- MODULE OptionChoice ----
EXTENDS Naturals
CONSTANT None
VARIABLES value, saved
Init == /\ value \in 1..2 /\ saved = None
Next == /\ value' \in 2..3 /\ saved' = value'
TypeOK == /\ value \in (1..3) \cup {None}
          /\ saved \in (1..3) \cup {None}
Good == /\ value # None
        /\ IF saved = None THEN value \in 1..2 ELSE saved = value /\ value \in 2..3
Bad == saved # 3
====";
    for optimize in [true, false] {
        let run = |invariant| {
            let cfg = format!(
                "CONSTANT None = None\nINIT Init\nNEXT Next\nINVARIANTS TypeOK {invariant}\n"
            );
            let m =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            let p = spock_types::load("option.spock", &m.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            r
        };
        let good = run("Good");
        assert_eq!(good.outcome, Outcome::Ok);
        assert_eq!(good.distinct, 4);
        assert!(
            matches!(run("Bad").outcome, Outcome::InvariantViolated { trace, .. } if trace.len() == 2)
        );
    }
}

#[test]
fn choosing_from_a_set_that_already_contains_none_does_not_double_wrap() {
    for choices in ["{None, 2}", "{2, None}"] {
        let source = format!(
            r"---- MODULE MixedChoice ----
EXTENDS Naturals
CONSTANT None
VARIABLE value
Init == value = 1
Next == value' \in {choices}
TypeOK == value \in (1..2) \cup {{None}}
===="
        );
        let cfg = "CONSTANT None = None\nINIT Init\nNEXT Next\nINVARIANT TypeOK\n";
        let m = migrate_str(&source, Some(cfg), &MigrateOptions::default()).unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        let p = spock_types::load("choice.spock", &m.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, ..Options::exact() });
        assert_eq!(r.outcome, Outcome::Ok);
        assert_eq!(r.distinct, 3);
        assert!(r.unchecked.is_empty());
    }
}
