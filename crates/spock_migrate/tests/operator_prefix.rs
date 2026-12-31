use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn local_prefix_operators_keep_their_own_semantics() {
    let source = r"---- MODULE LocalPrefix ----
EXTENDS Integers, Sequences
VARIABLE x
IsPrefix(a, b) == Len(a) > Len(b)
IsStrictPrefix(a, b) == Len(a) = Len(b)
Init == x = <<>>
Next == x' = Append(<<>>, 2)
Good == ~IsPrefix(x, x) /\ IsStrictPrefix(x, x)
====";
    for optimize in [false, true] {
        let cfg = "INIT Init\nNEXT Next\nINVARIANT Good\n";
        let opts = MigrateOptions { optimize, ..Default::default() };
        let m = migrate_str(source, Some(cfg), &opts).unwrap();
        assert!(m.diagnostics.is_empty(), "{:?}\n{}", m.diagnostics, m.code);
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        let p = spock_types::load("prefix.spock", &m.code, None).unwrap();
        let result = check(&p, &Options::exact());
        assert_eq!(result.outcome, Outcome::Ok);
        assert_eq!(result.distinct, 2);
    }
}
