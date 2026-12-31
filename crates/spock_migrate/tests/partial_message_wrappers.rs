use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn wrappers_of_partial_sends_keep_the_concrete_tags() {
    let source = r#"---- MODULE Wrapped ----
VARIABLES msgs, done
Message == [type: {"INV"}, sender: {1}] \cup [type: {"ACK"}, sender: {1}]
Init == msgs = {} /\ done = FALSE
Send(m) == msgs' = msgs \cup {m}
Wrap(t) == /\ Send([type |-> t, sender |-> 1])
Forward(t) == Wrap(t)
Step == /\ Forward("INV")
        /\ done' = TRUE
Next == Step
TypeOK == msgs \subseteq Message /\ done \in BOOLEAN
Seen == done = (\E m \in msgs : m.type = "INV")
===="#;
    for optimize in [false, true] {
        let migrated = migrate_str(
            source,
            Some("INIT Init NEXT Next INVARIANTS TypeOK Seen"),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(
            migrated.typecheck_errors.is_empty(),
            "{:?}\n{}",
            migrated.typecheck_errors,
            migrated.code
        );
        assert_eq!(migrated.code.contains("msgs_inv:"), optimize, "{}", migrated.code);
        let program = spock_types::load("wrapped.spock", &migrated.code, None).unwrap();
        let report = check(&program, &Options::exact());
        assert_eq!(report.outcome, Outcome::Ok, "{}", migrated.code);
        assert_eq!(report.distinct, 2);
        assert!(report.unchecked.is_empty());
    }
}
