use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn alternate_action_witnesses_are_independent_and_keep_value_contexts_lazy() {
    for (guard, expected) in [
        (r"TRUE \/ (\E i \in {1,2}: TRUE)", Some(7)),
        (r"(\E i \in {1,2}: i = x) \/ TRUE", Some(4)),
        (r"(\E i \in {1,2}: TRUE) \/ (\E j \in {1,2}: j > 1)", Some(7)),
        (r"\E q \in {1,2}: LET S == {q, q+1} IN q=1 \/ (\E i \in S: i >= q)", Some(11)),
        (r"TRUE \/ (\E i \in {1,2}: 1 \div (2-i) = 1)", None),
        (r"TRUE \/ ((\E i \in {1,2}: 1 \div (2-i) = 1) = TRUE)", Some(5)),
    ] {
        let src = format!(
            r"---- MODULE ActionBranches ----
EXTENDS Integers
VARIABLE x
Init == x=0
Next == ({guard}) /\ x' = 1
===="
        );
        for optimize in [true, false] {
            let out = migrate_str(
                &src,
                Some("INIT Init NEXT Next"),
                &MigrateOptions { optimize, ..Default::default() },
            )
            .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let p = spock_types::load("guards.spock", &out.code, None).unwrap();
            let r = check(&p, &Options::exact());
            match expected {
                Some(n) => {
                    assert_eq!(r.outcome, Outcome::Ok, "{guard}\n{}", out.code);
                    assert_eq!(r.generated, n, "{guard}\n{}", out.code);
                }
                None => assert!(
                    matches!(r.outcome, Outcome::Error { .. }),
                    "{guard}: {:?}\n{}",
                    r.outcome,
                    out.code
                ),
            }
        }
    }
}
