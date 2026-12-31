use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn run(init: &str, next: &str, verify: impl Fn(&Outcome, u64)) {
    for optimize in [true, false] {
        let spec = format!(
            r"---- MODULE ChoiceOrder ----
EXTENDS Integers
VARIABLES x, y
Init == {init}
Next == {next}
===="
        );
        let out = migrate_str(
            &spec,
            Some("INIT Init NEXT Next"),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        let p = spock_types::load("choice.spock", &out.code, None).unwrap();
        let r = check(&p, &Options::exact());
        verify(&r.outcome, r.generated);
    }
}

#[test]
fn choice_before_equality_filters_the_selected_value() {
    run(r"x = {} /\ y = {}", r"x = {} /\ x' = {1} /\ y' \in SUBSET x' /\ y' = {}", |o, n| {
        assert!(matches!(o, Outcome::Deadlock {trace} if trace.len() == 2), "{o:?}");
        assert_eq!(n, 2);
    });
}

#[test]
fn later_equality_only_runs_for_a_real_choice() {
    for (domain, empty) in [("1..0", true), ("{1}", false)] {
        run(
            r"x = 0 /\ y = 0",
            &format!(r"UNCHANGED x /\ y' \in {domain} /\ y' = 1 \div x"),
            |o, _| {
                if empty {
                    assert!(matches!(o, Outcome::Deadlock { .. }), "{o:?}");
                } else {
                    assert!(matches!(o, Outcome::Error { .. }), "{o:?}");
                }
            },
        );
    }
}

#[test]
fn membership_after_assignment_reads_all_primed_dependencies() {
    run(r"x = 0 /\ y = 0", r"x' = 1 /\ y' = 2 /\ y' \in {x'}", |o, n| {
        assert!(matches!(o, Outcome::Deadlock {trace} if trace.len() == 1), "{o:?}");
        assert_eq!(n, 1);
    });
}
