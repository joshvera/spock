use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn override_preserves_disjoint_payloads_and_takes_the_left_on_shared_keys() {
    let source = r#"---- MODULE Overrides ----
EXTENDS Naturals, TLC
VARIABLE m
Init == m = [i \in 1..2 |-> 42] @@ [i \in 2..3 |-> "forty-two"]
Next == UNCHANGED m
Good == m[2] = 42 /\ m[3] = "forty-two"
Bad == m[3] = "wrong"
Fail == m[3] + 1 = 1
===="#;
    for optimize in [true, false] {
        for inv in ["Good", "Bad", "Fail"] {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {inv}\nCHECK_DEADLOCK FALSE\n");
            let out =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let p = spock_types::load("mixed.spock", &out.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            if inv == "Good" {
                assert_eq!(r.outcome, Outcome::Ok, "{}", out.code);
            } else if inv == "Fail" {
                assert!(
                    matches!(r.outcome, Outcome::Error { .. }),
                    "{:?}\n{}",
                    r.outcome,
                    out.code
                );
            } else {
                assert!(matches!(r.outcome, Outcome::InvariantViolated { .. }), "{:?}", r.outcome);
            }
        }
    }
}
