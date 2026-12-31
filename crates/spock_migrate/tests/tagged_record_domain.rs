use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn tagged_records_keep_the_tag_in_domain_and_project_only_demanded_payloads() {
    let src = r#"---- MODULE Packets ----
EXTENDS Naturals
VARIABLE m
Init == m \in {[t |-> "pair", key |-> <<3,5>>], [t |-> "data", item |-> [amount |-> 7]], [t |-> "stop"]}
Next == UNCHANGED m
Good == CASE m.t = "pair" -> DOMAIN m = {"t","key"} /\ m.key[2] = 5
          [] m.t = "data" -> DOMAIN m = {"t","item"} /\ m.item.amount = 7
          [] OTHER -> DOMAIN m = {"t"}
Bad == "key" \in DOMAIN m
Fault == m.item.amount = 7
===="#;
    for optimize in [true, false] {
        for property in ["Good", "Bad", "Fault"] {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {property}\nCHECK_DEADLOCK FALSE\n");
            let out =
                migrate_str(src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let program = spock_types::load("packets.spock", &out.code, None).unwrap();
            let report = check(&program, &Options::exact());
            match (property, report.outcome) {
                ("Good", Outcome::Ok) => assert_eq!(report.distinct, 3),
                ("Bad", Outcome::InvariantViolated { .. }) | ("Fault", Outcome::Error { .. }) => (),
                other => panic!("{other:?}\n{}", out.code),
            }
        }
    }
}
