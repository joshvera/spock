use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn sequence_union_preserves_the_bound_length_and_alphabet() {
    for (domain, count) in
        [(r#"[1..n -> {2,3}] : n \in {0,2,4}"#, 21), (r#"[1..n -> {n}] : n \in 0..3"#, 4)]
    {
        let src = r#"---- MODULE Logs ----
EXTENDS Naturals, Sequences
VARIABLE log
Logs == UNION { DOMAIN_EXPR }
Init == log \in Logs
Next == UNCHANGED log
Good == Len(log) # 1 \/ log[1] = 1
===="#
            .replace("DOMAIN_EXPR", domain);
        for optimize in [false, true] {
            let m = migrate_str(
                &src,
                Some("INIT Init\nNEXT Next\nINVARIANT Good\nCHECK_DEADLOCK FALSE"),
                &MigrateOptions { optimize, ..Default::default() },
            )
            .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            let p = spock_types::load("logs.spock", &m.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(matches!(r.outcome, Outcome::Ok), "{:?}\n{}", r.outcome, m.code);
            assert_eq!(r.distinct, count);
        }
    }
}
