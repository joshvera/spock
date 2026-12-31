use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn unused_sets_in_tuples_do_not_force_an_enumeration() {
    let source = r#"---- MODULE LazyTuple ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == x' = 1
Good == /\ <<x + 1, {1, "a"}>>[1] * 2 = 2 * x + 2
        /\ <<UNION {Int, {1}}, x>>[2] = x
Bad == <<x, {1, "a"}>>[1] = 0
Demanded == <<x, {1 \div x}>>[1] = 0
===="#;
    for optimize in [true, false] {
        for inv in ["Good", "Bad", "Demanded"] {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {inv}");
            let out =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
            let p = spock_types::load("lazy.spock", &out.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            match r.outcome {
                Outcome::Ok if inv == "Good" => assert_eq!(r.distinct, 2),
                Outcome::InvariantViolated { trace, .. } if inv == "Bad" => {
                    assert_eq!(trace.len(), 2)
                }
                Outcome::Error { .. } if inv == "Demanded" => {}
                other => panic!("unexpected {other:?}"),
            }
        }
    }
}
