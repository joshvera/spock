use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn computed_index_preserves_mixed_and_empty_row_lengths() {
    let src = r#"---- MODULE Table ----
EXTENDS Naturals, Sequences
VARIABLE i
Rows == << <<1,2,3>>, <<1,2>>, <<1>>, <<>> >>
Raw(k) == Rows[k]
Init == i \in 1..4
Next == UNCHANGED i
Good == /\ Len(Raw(i)) = 4 - i
        /\ \A j \in 1..Len(Raw(i)): Raw(i)[j] = j
===="#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Good\nCHECK_DEADLOCK FALSE";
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
        let p = spock_types::load("table.spock", &m.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(matches!(r.outcome, Outcome::Ok), "{:?}\n{}", r.outcome, m.code);
        assert_eq!(r.distinct, 4);
    }
}
