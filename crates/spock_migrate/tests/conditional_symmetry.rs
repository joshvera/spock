use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn only_the_selected_symmetry_branch_applies() {
    // TLC 2.19 rc 0, 3/6 without symmetry, 1/4 with it.
    for optimize in [true, false] {
        for (atoms, expr, expected) in [
            ("{a,b,c}", "IF FALSE THEN Permutations(S) ELSE {}", Some((3, 6))),
            ("{a,b,c}", "Pick(S, FALSE)", Some((3, 6))),
            ("{a,b,c}", "Pick(S, Enabled)", Some((3, 6))),
            ("{a,b,c}", "Pick(S, TRUE)", Some((1, 4))),
            // TLC 2.19 rc 0, 3/6. Cardinality is outside the supported flag expressions.
            ("{a,b,c}", "Pick(S, Cardinality(S) = 2)", None),
            // TLC 2.19 rc 0. For two atoms the outer operator arity matters.
            ("{a,b}", "Permutations(S)", Some((1, 3))),
            ("{a,b}", "Pick(S, TRUE)", Some((2, 4))),
            ("{a,b}", "IF TRUE THEN Permutations(S) ELSE {}", Some((2, 4))),
        ] {
            let src = format!(
                r"---- MODULE M ----
EXTENDS TLC, FiniteSets
CONSTANT S, Enabled
VARIABLE x
Init == x \in S
Next == x' = x
Pick(T, flag) == IF flag THEN Permutations(T) ELSE {{}}
Sym == {expr}
===="
            );
            let cfg = format!(
                "CONSTANT S = {atoms}\nCONSTANT Enabled = FALSE\nINIT Init\nNEXT Next\nSYMMETRY Sym\nCHECK_DEADLOCK FALSE\n"
            );
            let out =
                migrate_str(&src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            let Some(expected) = expected else {
                assert!(
                    out.typecheck_errors.iter().any(|e| e.contains("cannot resolve SYMMETRY")),
                    "{:?}",
                    out.typecheck_errors
                );
                continue;
            };
            assert!(out.typecheck_errors.is_empty(), "{:?}", out.typecheck_errors);
            let p = spock_types::load("m.spock", &out.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(matches!(r.outcome, Outcome::Ok));
            assert_eq!((r.distinct, r.generated), expected, "{expr}");
        }
    }
}
