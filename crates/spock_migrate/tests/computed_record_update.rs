use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn only_a_present_field_demands_the_record_update() {
    let module = r#"---- MODULE Compute ----
EXTENDS Integers
VARIABLES r, done
TypeOK == r \in [ask : 1..2, bid : 2..3]
Init == /\ r = [ask |-> 2, bid |-> 3] /\ done = FALSE
Apply(k) == r' = [r EXCEPT ![k] = @ + (IF k = "none" THEN 1 \div 0 ELSE 1)]
Next == /\ ~done /\ done' = TRUE
        /\ \E k \in {"ask", "bid", "none"} : Apply(k)
Good == r.ask + r.bid \in 5..6
Bad == ~done \/ r.ask # 2 \/ r.bid # 4
===="#;
    for optimize in [true, false] {
        for (property, valid) in [("Good", true), ("Bad", false)] {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {property}\nCHECK_DEADLOCK FALSE\n");
            let out =
                migrate_str(module, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let program = spock_types::load("fields.spock", &out.code, None).unwrap();
            let report = check(&program, &Options::exact());
            if valid {
                assert_eq!(report.outcome, Outcome::Ok, "{}", out.code);
                assert_eq!(report.distinct, 4);
            } else {
                assert!(matches!(report.outcome, Outcome::InvariantViolated { .. }));
            }
        }
    }
}
