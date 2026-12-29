use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn inferred_message_tags_are_stable_across_hash_seeds() {
    let source = r#"---- MODULE TagOrder ----
EXTENDS Naturals
VARIABLE msgs
Init == msgs = {}
Next == \/ msgs' = msgs \cup {[kind |-> "prepared", rm |-> 1]}
        \/ msgs' = msgs \cup {[kind |-> "commit"]}
        \/ msgs' = msgs \cup {[kind |-> "abort"]}
===="#;
    let cfg = Some("INIT Init\nNEXT Next\nCHECK_DEADLOCK FALSE\n");
    let generate = || {
        let out = migrate_str(source, cfg, &MigrateOptions::default()).unwrap();
        assert!(out.typecheck_errors.is_empty(), "{}", out.code);
        assert!(out.code.contains("type Msg ="), "{}", out.code);
        out.code
    };
    let first = generate();
    for _ in 0..16 {
        assert_eq!(generate(), first);
    }
}
