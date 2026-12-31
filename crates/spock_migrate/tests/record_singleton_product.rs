use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn a_singleton_tuple_domain_preserves_its_nested_record_and_other_fields() {
    let source = r#"---- MODULE Products ----
EXTENDS Naturals, FiniteSets
VARIABLE options
Init == options = [id : 1..2, item : {<<1,"cat",[dog |-> [id2 |-> 3]]>>}]
Next == UNCHANGED options
Good == Cardinality(options) = 2 /\ \A v \in options : v.item[3].dog.id2 = 3
===="#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Good\nCHECK_DEADLOCK FALSE\n";
    for optimize in [true, false] {
        let out =
            migrate_str(source, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        let p = spock_types::load("product.spock", &out.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(r.unchecked.is_empty());
        assert_eq!(r.outcome, Outcome::Ok, "{}", out.code);
    }
}
