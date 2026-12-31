use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn named_records_are_string_keyed_functions_for_membership_and_equality() {
    let src = r#"---- MODULE Snapshots ----
EXTENDS Naturals
VARIABLE f
Names == {"From", "to"}
Before == [From |-> 2, to |-> 1]
After == [to |-> 1, From |-> 1]
Init == f = [n \in Names |-> 1]
Next == f' = [f EXCEPT !["From"] = 2]
Good == /\ f \in {Before, After}
        /\ (f = After) = (f["From"] = 1)
        /\ (Before = f) = (f["From"] = 2)
Bad == f \notin {Before, [From |-> 3, to |-> 1]}
Failing == [From |-> 1 \div (f["to"] - 1), to |-> 0]
Fault == f \in {After, Failing}
===="#;
    for optimize in [true, false] {
        for property in ["Good", "Bad", "Fault"] {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {property}\nCHECK_DEADLOCK FALSE\n");
            let out =
                migrate_str(src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let program = spock_types::load("snapshots.spock", &out.code, None).unwrap();
            let report = check(&program, &Options::exact());
            match (property, report.outcome) {
                ("Good", Outcome::Ok) => assert_eq!(report.distinct, 2),
                ("Bad", Outcome::InvariantViolated { trace, .. }) => assert_eq!(trace.len(), 2),
                ("Fault", Outcome::Error { .. }) => (),
                other => panic!("{other:?}\n{}", out.code),
            }
        }
    }
}
