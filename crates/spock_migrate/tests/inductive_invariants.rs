use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn an_inductive_predicate_reports_its_own_failed_range_conjunct() {
    let src = r"---- MODULE Induction ----
EXTENDS Integers
VARIABLE n
TypeOK == n \in 0..2
Candidate == TypeOK /\ n # 1
Next == n' = IF n = 2 THEN 3 ELSE n
====";
    let cfg = "INIT Candidate\nNEXT Next\nINVARIANT Candidate\nCHECK_DEADLOCK FALSE";
    for optimize in [true, false] {
        for bad in [false, true] {
            let source = if bad { src.to_owned() } else { src.replace("THEN 3", "THEN 0") };
            let m =
                migrate_str(&source, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            let p = spock_types::load("induction.spock", &m.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            match r.outcome {
                Outcome::Ok if !bad => assert_eq!(r.distinct, 2),
                Outcome::InvariantViolated { name, trace } if bad => {
                    assert_eq!(name, "State::candidate");
                    assert_eq!(trace.len(), 2);
                }
                o => panic!("{o:?}\n{}", m.code),
            }
        }
    }
}
