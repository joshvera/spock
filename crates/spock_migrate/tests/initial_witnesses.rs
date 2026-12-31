use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn witnesses_after_initial_bindings_are_short_circuiting_predicates() {
    let source = r"---- MODULE Witnesses ----
EXTENDS Integers
VARIABLE x
Init == x = 1 /\ (\E i \in {x, x+1}: PRED)
Next == UNCHANGED x
====";
    for optimize in [true, false] {
        for (body, states) in [("TRUE", 1), ("FALSE", 0), (r"1 \div (2-i) = 1", 1)] {
            let opts = MigrateOptions { optimize, ..Default::default() };
            let m = migrate_str(&source.replace("PRED", body), Some("INIT Init NEXT Next"), &opts)
                .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            let p = spock_types::load("witness.spock", &m.code, None).unwrap();
            let r = check(&p, &Options::exact());
            assert_eq!(r.outcome, Outcome::Ok, "{}", m.code);
            assert_eq!(r.distinct, states);
            assert_eq!(r.generated, states * 2);
        }
    }
}
