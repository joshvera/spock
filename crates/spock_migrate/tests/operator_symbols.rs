use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn operator_names_and_aliases_preserve_distinct_user_definitions() {
    // Use different bodies so that aliasing everything to one function, or
    // treating the local operators as standard relations, fails the check.
    let source = r"---- MODULE Symbols ----
VARIABLE x
a (+) b == a
a \ominus b == b
a \circ b == a
a % b == b
a =< b == a
a \geq b == b
a ^+ == a
a ^* == 8
-. a == a
Init == x = 3
Next == x' = x \oplus 4
Good == /\ x (-) 4 = 4
        /\ (x \o 5) = 3
        /\ x % 5 = 5
        /\ (x \leq 6) = 3
        /\ (x >= 6) = 6
        /\ x ^+ = 3
        /\ x ^* = 8
        /\ -x = 3
====";
    for optimize in [true, false] {
        let options = MigrateOptions { optimize, ..Default::default() };
        let m = migrate_str(source, Some("INIT Init NEXT Next INVARIANT Good"), &options).unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        let program = spock_types::load("symbols.spock", &m.code, None).unwrap();
        let report = check(&program, &Options::exact());
        assert_eq!(report.outcome, Outcome::Ok, "{}", m.code);
        assert_eq!(report.distinct, 1);
    }
}
