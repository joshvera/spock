use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn inline_initial_bindings_win_over_unrelated_named_init() {
    let source = r"---- MODULE Inline ----
EXTENDS Naturals
VARIABLE x, y
Start == 1
Init == x = 9 /\ y = 0
Body(z) == z = Start /\ y \in {2, 3} /\ [][z' = 1 - z /\ UNCHANGED y]_<<z, y>>
Root == Body(x)
Valid == x \in 0..1 /\ y \in {2, 3}
====";
    for optimize in [true, false] {
        let options = MigrateOptions { optimize, ..Default::default() };
        let m = migrate_str(source, Some("SPECIFICATION Root INVARIANT Valid"), &options).unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        let p = spock_types::load("inline.spock", &m.code, None).unwrap();
        let report = check(&p, &Options::exact());
        assert_eq!(report.outcome, Outcome::Ok, "{}", m.code);
        assert_eq!(report.distinct, 4);
        assert_eq!(report.generated, 6);
    }
}
