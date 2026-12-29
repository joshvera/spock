use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn dynamic_tuple_except_updates_only_the_selected_path() {
    let source = r"---- MODULE TupleWrites ----
EXTENDS Integers
VARIABLES i, rows
Init == i = 1 /\ rows = <<[n |-> 10], [n |-> 20]>>
Next == /\ i' = IF i < 3 THEN i + 1 ELSE i
        /\ rows' = [rows EXCEPT ![i].n = @ + (2 \div (3 - i))]
Good == /\ rows[1].n = IF i = 1 THEN 10 ELSE 11
        /\ rows[2].n = IF i < 3 THEN 20 ELSE 22
Bad == rows[2].n = 20
====";
    for optimize in [true, false] {
        let run = |inv| {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {inv}\n");
            let m =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            let p = spock_types::load("tuple.spock", &m.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, max_distinct: Some(10), ..Options::exact() });
            assert!(r.unchecked.is_empty());
            r
        };
        let good = run("Good");
        assert_eq!(good.outcome, Outcome::Ok);
        assert_eq!(good.distinct, 3);
        assert!(
            matches!(run("Bad").outcome, Outcome::InvariantViolated { trace, .. } if trace.len() == 3)
        );
    }
}
