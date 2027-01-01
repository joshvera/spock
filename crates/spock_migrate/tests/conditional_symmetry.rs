use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn only_the_selected_symmetry_branch_applies() {
    // TLC 2.19 rc 0, 3/6 without symmetry, 1/4 with it.
    for optimize in [true, false] {
        for (atoms, expr, expected, disabled_notice) in [
            ("{a,b,c}", "IF FALSE THEN Permutations(S) ELSE {}", (3, 6), false),
            ("{a,b,c}", "Pick(S, FALSE)", (3, 6), false),
            ("{a,b,c}", "Pick(S, Enabled)", (3, 6), false),
            ("{a,b,c}", "Pick(S, TRUE)", (1, 4), false),
            // TLC 2.19 rc 0, 3/6. Cardinality is outside the supported flag expressions,
            // so Spock disables SYMMETRY with a notice and explores the full state space.
            ("{a,b,c}", "Pick(S, Cardinality(S) = 2)", (3, 6), true),
            // TLC 2.19 rc 0. For two atoms the outer operator arity matters.
            ("{a,b}", "Permutations(S)", (1, 3), false),
            ("{a,b}", "Pick(S, TRUE)", (2, 4), false),
            ("{a,b}", "IF TRUE THEN Permutations(S) ELSE {}", (2, 4), false),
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
            assert!(out.typecheck_errors.is_empty(), "{:?}", out.typecheck_errors);
            let notices: Vec<_> = out
                .diagnostics
                .iter()
                .filter(|d| d.message.contains("SYMMETRY Sym disabled:"))
                .collect();
            if disabled_notice {
                assert!(
                    !out.code.contains("symmetry ="),
                    "unsupported symmetry must not emit symmetry:\n{}",
                    out.code
                );
                assert_eq!(notices.len(), 1, "{:?}", out.diagnostics);
                assert!(
                    notices[0].message.contains("exploring unreduced states"),
                    "{:?}",
                    notices[0].message
                );
            } else {
                assert!(notices.is_empty(), "{:?}", out.diagnostics);
            }
            let p = spock_types::load("m.spock", &out.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(matches!(r.outcome, Outcome::Ok));
            assert_eq!((r.distinct, r.generated), expected, "{expr}");
        }
    }
}
