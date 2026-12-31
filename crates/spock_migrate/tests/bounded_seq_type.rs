use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn bounded_seq_preserves_the_supplied_alphabet_in_nested_domains() {
    let src = r#"---- MODULE Group ----
EXTENDS SequencesExt, Sequences
CONSTANTS Alphabet
VARIABLE entries
Logs(S) == BoundedSeq(S,2)
Init == entries \in [BOOLEAN -> BoundedSeq(Alphabet,2)]
Good == \A b \in BOOLEAN : entries[b] \in Logs(Alphabet)
Next == UNCHANGED entries
TypeOK == entries \in [BOOLEAN -> BoundedSeq(Alphabet,2)]
===="#;
    let cfg =
        "CONSTANT Alphabet = {a,b}\nINIT Init\nNEXT Next\nINVARIANTS TypeOK Good\nCHECK_DEADLOCK FALSE";
    for optimize in [false, true] {
        let m = migrate_str(src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(
            m.typecheck_errors.is_empty() && m.diagnostics.is_empty(),
            "{:?} {:?}\n{}",
            m.typecheck_errors,
            m.diagnostics,
            m.code
        );
        let p = spock_types::load("group.spock", &m.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(matches!(r.outcome, Outcome::Ok), "{:?}\n{}", r.outcome, m.code);
        assert_eq!(r.distinct, 49);
    }
}
