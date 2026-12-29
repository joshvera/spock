use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn verify(source: &str, expected_states: u64) {
    let cfg = "INIT Init\nNEXT Next\nCONSTANTS\n  Servers = {s1, s2}\n  Nil = Nil\nINVARIANTS TypeOK Good\n";
    for optimize in [false, true] {
        let m = migrate_str(source, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        let p = spock_types::load("messages.spock", &m.code, None).unwrap();
        let r = check(&p, &Options::exact());
        assert_eq!(r.outcome, Outcome::Ok, "{}", m.code);
        assert_eq!(r.distinct, expected_states);
    }
}

#[test]
fn plain_fields_and_sentinel_fields_have_one_projection_type() {
    let source = r"---- MODULE Messages ----
CONSTANTS Servers, Nil
VARIABLES msgs, dst
Plain == [src: Servers, sent: BOOLEAN]
Maybe == [src: Servers \cup {Nil}, expired: BOOLEAN]
Init == /\ msgs = {[src |-> s, sent |-> TRUE] : s \in Servers} \cup {[src |-> Nil, expired |-> FALSE]}
        /\ dst = Nil
Next == \E m \in msgs : dst' = m.src /\ UNCHANGED msgs
TypeOK == msgs \subseteq (Plain \cup Maybe) /\ dst \in Servers \cup {Nil}
Good == \E m \in msgs : m.src = dst
====";
    verify(source, 3);
}

#[test]
fn filtering_present_values_does_not_add_the_absent_element() {
    let source = r"---- MODULE Peers ----
CONSTANTS Servers, Nil
VARIABLE x
WithPeers(i) == {i} \cup {j \in Servers \ {i} : j # i}
Init == x = Nil
Next == \E s \in Servers : x' = s
TypeOK == x \in Servers \cup {Nil}
Good == (Nil \in WithPeers(x)) = (x = Nil) /\ Servers \subseteq WithPeers(x)
====";
    verify(source, 3);
}
