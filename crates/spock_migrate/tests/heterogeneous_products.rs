use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn verify(source: &str, inv: &str, expected: fn(&Outcome) -> bool, count: u64) {
    for optimize in [true, false] {
        let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {inv}\n");
        let m = migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        assert!(m.diagnostics.is_empty(), "{:?}\n{}", m.diagnostics, m.code);
        let p = spock_types::load("replay.spock", &m.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, max_distinct: Some(25), ..Options::exact() });
        assert!(r.unchecked.is_empty());
        assert!(expected(&r.outcome), "{r:?}\n{}", m.code);
        assert_eq!(r.distinct, count);
    }
}

#[test]
fn updating_a_record_inside_a_sum_does_not_enumerate_its_payload() {
    let source = r#"---- MODULE RecordUpdate ----
EXTENDS Integers
VARIABLE x
Fresh == [n |-> 0]
Box(b) == IF b THEN Fresh ELSE FALSE
Init == x = [Box(TRUE) EXCEPT !.n = 1]
Next == x' = Box(FALSE)
Good == x = FALSE \/ x.n = 1
Bad == x # FALSE
===="#;
    verify(source, "Good", |o| matches!(o, Outcome::Ok), 2);
    verify(source, "Bad", |o| matches!(o, Outcome::InvariantViolated { .. }), 2);
}

#[test]
fn map_keys_distinguish_string_and_integer_payloads() {
    let source = r#"---- MODULE Keys ----
EXTENDS Integers, FiniteSets
VARIABLE x
Names == {"0", "x"}
Slots == 0..1
Keys == {<<"key", n>> : n \in Names} \cup {<<"key", n>> : n \in Slots}
Init == x = [k \in Keys |-> 0]
Next == x' = [x EXCEPT ![<<"key", 2 % 2>>] = 1]
Good == Cardinality(DOMAIN x) = 4 /\ x[<<"key","0">>] = 0
Bad == x[<<"key",0>>] = 0
===="#;
    verify(source, "Good", |o| matches!(o, Outcome::Ok), 2);
    verify(source, "Bad", |o| matches!(o, Outcome::InvariantViolated { .. }), 2);
}
