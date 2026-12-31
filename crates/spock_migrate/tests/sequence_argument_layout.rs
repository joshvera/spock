use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn inferred_log_sequences_and_their_readers_agree_on_integer_storage() {
    let tla = r#"
---- MODULE Logs ----
EXTENDS Integers, Sequences
CONSTANT Servers
VARIABLE log
TypeOK == log \in [Servers -> Seq(Nat)]
Empty(s) == Len(s) = 0
Init == log = [i \in Servers |-> <<>>]
Next == \E i \in Servers : Empty(log[i]) /\ log' = [log EXCEPT ![i] = Append(@, 1)]
Spec == Init /\ [][Next]_log
Inv == \A i \in Servers : Empty(log[i]) \/ log[i][1] = 1
====
"#;
    for optimize in [false, true] {
        let migrated = migrate_str(
            tla,
            Some("CONSTANT Servers = {s1, s2}\nSPECIFICATION Spec\nCHECK_DEADLOCK FALSE\nINVARIANT Inv\n"),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(
            migrated.typecheck_errors.is_empty(),
            "{:?}\n{}",
            migrated.typecheck_errors,
            migrated.code
        );
        let program = spock_types::load("logs.spock", &migrated.code, None).unwrap();
        let report = check(&program, &Options::exact());
        assert_eq!(report.outcome, Outcome::Ok, "{}", migrated.code);
        assert_eq!(report.distinct, 4);
        assert!(report.unchecked.is_empty());
    }
}
