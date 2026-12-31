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

#[test]
fn passing_an_infix_operator_respects_the_formals_scope_and_arity() {
    let source = r"---- MODULE HigherOrder ----
EXTENDS Naturals
VARIABLE x
a ++ b == a * b
Foo(a, _--_) == a -- 3
Bar(a, Op(_,_)) == Op(a, 3)
Init == x = 2
Next == x' = x
Good == /\ Foo(x, *) = 6
        /\ Bar(x, +) = 5
        /\ Foo(x, ++) = 6
        /\ +(x, 3) = 5
        /\ ++(x, 3) = 6
Bad == Foo(x, *) = 5
====";
    for optimize in [false, true] {
        for invariant in ["Good", "Bad"] {
            let cfg = format!("INIT Init NEXT Next INVARIANT {invariant}");
            let opts = MigrateOptions { optimize, ..Default::default() };
            let m = migrate_str(source, Some(&cfg), &opts).unwrap();
            assert!(m.diagnostics.is_empty(), "{:?}\n{}", m.diagnostics, m.code);
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            let p = spock_types::load("symbols.spock", &m.code, None).unwrap();
            let report = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(report.unchecked.is_empty());
            if invariant == "Good" {
                assert_eq!(report.outcome, Outcome::Ok);
                assert_eq!((report.distinct, report.generated), (1, 2));
            } else {
                assert!(matches!(report.outcome, Outcome::InvariantViolated { .. }));
            }
        }
    }
}

#[test]
fn a_symbol_in_argument_or_prefix_position_does_not_declare_it() {
    for body in ["F(a, Op(_,_)) == Op(a, 1)\nX == F(7, +)", "X == +(1, 2)"] {
        let source = format!("---- MODULE Symbols ----\n{body}\n====");
        let err = spock_migrate::parse::parse_tla(&source).unwrap_err();
        assert!(err.contains("undeclared operator '+'"), "{err}");
    }
}

#[test]
fn configured_replacements_reach_prefix_and_infix_calls() {
    let source = r"---- MODULE Overrides ----
EXTENDS Naturals, Sequences
CONSTANTS _++_, Plus(_, _), Measure(_)
VARIABLE x
Pair(a, b) == <<a, b>>
Init == x = 2
Next == x' = x
Good == /\ x ++ 1 = <<2, 1>>
        /\ Plus(x, 3) = 5
        /\ (x \circ 4) = 6
        /\ Measure(<<1, 2, 3>>) = 3
Bad == (x \o 4) = 8
====";
    for optimize in [false, true] {
        for invariant in ["Good", "Bad"] {
            let cfg = format!(
                r"INIT Init NEXT Next INVARIANT {invariant}
CONSTANTS ++ <- Pair Plus <- + \o <- + Measure <- Len"
            );
            let opts = MigrateOptions { optimize, ..Default::default() };
            let m = migrate_str(source, Some(&cfg), &opts).unwrap();
            assert!(m.diagnostics.is_empty(), "{:?}\n{}", m.diagnostics, m.code);
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            let p = spock_types::load("overrides.spock", &m.code, None).unwrap();
            let report = check(&p, &Options { workers: 1, ..Options::exact() });
            if invariant == "Good" {
                assert_eq!(report.outcome, Outcome::Ok);
                assert_eq!((report.distinct, report.generated), (1, 2));
            } else {
                assert!(matches!(report.outcome, Outcome::InvariantViolated { .. }));
            }
        }
    }
    for cfg in [
        "CONSTANTS ++ <- Len",
        "CONSTANT Measure <- +",
        "CONSTANT Plus = +",
        "CONSTANTS Plus <- **",
    ] {
        assert!(migrate_str(source, Some(cfg), &MigrateOptions::default()).is_err(), "{cfg}");
    }
}

#[test]
fn unary_operator_arguments_preserve_domains_and_the_successor_state() {
    let source = r"---- MODULE Unary ----
EXTENDS Naturals
VARIABLE x
a ^+ == a + 2
Apply(F(_), v) == F(v)
Init == x = 0
Next == x' = 1
Good == /\ Apply(DOMAIN, <<x, x>>) = {1, 2}
        /\ Apply(UNION, {{x}, {2}}) = {x, 2}
        /\ Apply(^+, x) = x + 2
Same == Apply(', x) = x
NoChange == [][Same]_x
====";
    for optimize in [false, true] {
        for property in ["", "PROPERTY NoChange"] {
            let cfg = format!("INIT Init NEXT Next INVARIANT Good {property}");
            let opts = MigrateOptions { optimize, ..Default::default() };
            let m = migrate_str(source, Some(&cfg), &opts).unwrap();
            assert!(m.diagnostics.is_empty(), "{:?}\n{}", m.diagnostics, m.code);
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            let p = spock_types::load("unary.spock", &m.code, None).unwrap();
            let report = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(report.unchecked.is_empty());
            if property.is_empty() {
                assert_eq!(report.outcome, Outcome::Ok);
                assert_eq!(report.distinct, 2);
            } else {
                assert!(
                    matches!(report.outcome, Outcome::PropertyViolated { ref trace, .. } if trace.len() == 2),
                    "{:?}\n{}",
                    report.outcome,
                    m.code
                );
            }
        }
    }
}
