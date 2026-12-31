use spock_engine::{Options, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn verify(body: &str, cfg: &str, expected: Result<(i32, u64, u64), &str>) {
    let src = format!("---- MODULE M ----\nEXTENDS Integers, TLC\n{body}\n====");
    let cfg = format!("{cfg}\nINIT Init\nNEXT Next\nCHECK_DEADLOCK FALSE");
    for optimize in [true, false] {
        let out = migrate_str(&src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        let (rc, d, g) = match expected {
            Ok(e) => e,
            Err(msg) => {
                assert!(
                    out.typecheck_errors.iter().any(|e| e.contains(msg)),
                    "{:?}\n{}",
                    out.typecheck_errors,
                    out.code
                );
                continue;
            }
        };
        assert!(out.typecheck_errors.is_empty(), "{src}\n{:?}\n{}", out.typecheck_errors, out.code);
        let p = spock_types::load("m.spock", &out.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(r.unchecked.is_empty());
        assert_eq!(
            (r.outcome.exit_code(), r.distinct, r.generated),
            (rc, d, g),
            "{src}\n{:?}\n{}",
            r.outcome,
            out.code
        );
    }
}

#[test]
fn group_arity() {
    // TLC 2.19 rc=0. IF has arity three, Pick has four.
    for (a, expr, d, g) in [
        ("{a1}", "IF TRUE THEN P(A,B) ELSE {}", 2, 4),
        ("{a1,a2}", "IF TRUE THEN P(A,B) ELSE {}", 1, 5),
        ("{a1}", "Pick(A,B,1,2)", 2, 4),
        ("{a1,a2}", "Pick(A,B,1,2)", 4, 8),
    ] {
        verify(
            &format!(
                r"CONSTANT A,B
VARIABLE x,y
P(U,V) == Permutations(U) \cup Permutations(V)
Pick(U,V,p,q) == P(U,V)
Init == x \in A /\ y \in B
Next == x' = x /\ y' = y
Sym == {expr}"
            ),
            &format!("CONSTANTS A = {a} B = {{b1,b2}}\nSYMMETRY Sym"),
            Ok((0, d, g)),
        );
    }
}

#[test]
fn symmetry_aliases() {
    // TLC 2.19 rc=0, 1/5 for the whole set; without SYMMETRY, 4/8 for S = {a0,a1,a2,a3}.
    verify(
        r"CONSTANT S,a0,a1
VARIABLE x
Sub == S
Sym == Permutations(Sub)
Init == x \in S
Next == x' = x",
        "CONSTANTS S = {a0,a1,a2,a3} a0 = a0 a1 = a1\nSYMMETRY Sym",
        Ok((0, 1, 5)),
    );
    for alias in [r"S \ {a0}", "{a0,a1}"] {
        let src = format!(
            "---- MODULE M ----\nEXTENDS Integers, TLC\nCONSTANT S,a0,a1\nVARIABLE x\nSub == {alias}\nSym == Permutations(Sub)\nInit == x \\in S\nNext == x' = x\n===="
        );
        let cfg = "CONSTANTS S = {a0,a1,a2,a3} a0 = a0 a1 = a1\nSYMMETRY Sym\nINIT Init\nNEXT Next\nCHECK_DEADLOCK FALSE";
        for optimize in [true, false] {
            let out =
                migrate_str(&src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            assert!(!out.code.contains("symmetry ="), "{}", out.code);
            let notices: Vec<_> = out
                .diagnostics
                .iter()
                .filter(|d| d.message.contains("SYMMETRY Sym disabled:"))
                .collect();
            assert_eq!(notices.len(), 1, "{:?}", out.diagnostics);
            assert!(notices[0].message.contains("exploring unreduced states"));
            let p = spock_types::load("m.spock", &out.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            assert_eq!((r.outcome.exit_code(), r.distinct, r.generated), (0, 4, 8));
        }
    }
    verify(
        r"CONSTANT S,a0,a1,a2,a3
VARIABLE x
MyS == {a0,a1,a2,a3}
Sub == S
Sym == Permutations(Sub)
Init == x \in S
Next == x' = x",
        "CONSTANT S <- MyS\nCONSTANTS a0 = a0 a1 = a1 a2 = a2 a3 = a3\nSYMMETRY Sym",
        Ok((0, 1, 5)),
    );
}

#[test]
fn unsupported_symmetry_forms_disable_all_reduction_and_preserve_violations() {
    // Unsupported subset with a violated invariant: TLC 2.19 rc=12 (initial-state violation).
    let violated_src = r"---- MODULE M ----
EXTENDS Integers, TLC
CONSTANT S, a0
VARIABLE x
Sub == S \ {a0}
Sym == Permutations(Sub)
Init == x \in S
Next == x' = x
Inv == x # a0
====";
    let violated_cfg = "CONSTANTS S = {a0,a1,a2,a3} a0 = a0\nSYMMETRY Sym\nINIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE";
    for optimize in [true, false] {
        let out = migrate_str(
            violated_src,
            Some(violated_cfg),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        assert!(!out.code.contains("symmetry ="), "{}", out.code);
        let notices: Vec<_> = out
            .diagnostics
            .iter()
            .filter(|d| d.message.contains("SYMMETRY Sym disabled:"))
            .collect();
        assert_eq!(notices.len(), 1, "{:?}", out.diagnostics);
        assert!(notices[0].message.contains("exploring unreduced states"));
        let p = spock_types::load("m.spock", &out.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(r.unchecked.is_empty());
        assert_eq!(r.outcome.exit_code(), 12, "{:?}", r.outcome);
    }

    // Inline subset, filter, LET, and CASE all disable SYMMETRY completely (unreduced 4/8).
    for sym_expr in [
        r"Permutations({a0, a1})",
        r"Permutations(S \ {a0})",
        r"{f \in Permutations(S) : TRUE}",
        r"LET Sub == S IN Permutations(Sub)",
        r"CASE TRUE -> Permutations(S) [] OTHER -> {}",
    ] {
        let src = format!(
            "---- MODULE M ----\nEXTENDS Integers, TLC\nCONSTANT S, a0, a1\nVARIABLE x\nSym == {sym_expr}\nInit == x \\in S\nNext == x' = x\n===="
        );
        let cfg = "CONSTANTS S = {a0,a1,a2,a3} a0 = a0 a1 = a1\nSYMMETRY Sym\nINIT Init\nNEXT Next\nCHECK_DEADLOCK FALSE";
        for optimize in [true, false] {
            let out =
                migrate_str(&src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            assert!(!out.code.contains("symmetry ="), "{sym_expr}:\n{}", out.code);
            let notices: Vec<_> = out
                .diagnostics
                .iter()
                .filter(|d| d.message.contains("SYMMETRY Sym disabled:"))
                .collect();
            assert_eq!(notices.len(), 1, "{sym_expr}: {:?}", out.diagnostics);
            assert!(notices[0].message.contains("exploring unreduced states"));
            let p = spock_types::load("m.spock", &out.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            assert_eq!((r.outcome.exit_code(), r.distinct, r.generated), (0, 4, 8), "{sym_expr}");
        }
    }

    // Union of a supported group and an unsupported subset disables ALL symmetry (unreduced 9/18).
    let mixed_src = r"---- MODULE M ----
EXTENDS Integers, TLC
CONSTANT A, B, b0
VARIABLE x, y
Sym == Permutations(A) \cup Permutations(B \ {b0})
Init == x \in A /\ y \in B
Next == x' = x /\ y' = y
====";
    let mixed_cfg = "CONSTANTS A = {a0,a1,a2} B = {b0,b1,b2} b0 = b0\nSYMMETRY Sym\nINIT Init\nNEXT Next\nCHECK_DEADLOCK FALSE";
    for optimize in [true, false] {
        let out = migrate_str(
            mixed_src,
            Some(mixed_cfg),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        assert!(!out.code.contains("symmetry ="), "{}", out.code);
        let notices: Vec<_> = out
            .diagnostics
            .iter()
            .filter(|d| d.message.contains("SYMMETRY Sym disabled:"))
            .collect();
        assert_eq!(notices.len(), 1, "{:?}", out.diagnostics);
        let p = spock_types::load("m.spock", &out.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(r.unchecked.is_empty());
        assert_eq!((r.outcome.exit_code(), r.distinct, r.generated), (0, 9, 18));
    }

    // Undefined SYMMETRY operator stays an error, matching TLC 2.19 rc=151.
    let undef_src =
        "---- MODULE M ----\nCONSTANT S\nVARIABLE x\nInit == x \\in S\nNext == x' = x\n====";
    let undef_cfg =
        "CONSTANT S = {a, b}\nINIT Init\nNEXT Next\nSYMMETRY NoSuchSym\nCHECK_DEADLOCK FALSE";
    for optimize in [true, false] {
        let err = migrate_str(
            undef_src,
            Some(undef_cfg),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap_err();
        assert!(err.contains("unknown SYMMETRY operator `NoSuchSym`"), "{err}");
    }
}

#[test]
fn symmetry_overrides_and_user_permutations_cannot_enlarge_the_group() {
    // A05: CONSTANT Pick <- BadPick (subset) with violated invariant, TLC 2.19 rc=12.
    let a05_src = r"---- MODULE M ----
EXTENDS TLC
CONSTANT S, a0, a1
VARIABLE x
Pick(T) == Permutations(T)
BadPick(T) == Permutations(T \ {a0})
Sym == Pick(S)
Init == x \in S
Next == x' = x
Inv == x # a0
====";
    let a05_cfg = "CONSTANTS S = {a0, a1, a2, a3} a0 = a0 a1 = a1\nCONSTANT Pick <- BadPick\nINIT Init\nNEXT Next\nSYMMETRY Sym\nINVARIANT Inv\nCHECK_DEADLOCK FALSE";
    for optimize in [true, false] {
        let out =
            migrate_str(a05_src, Some(a05_cfg), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        assert!(!out.code.contains("symmetry ="), "{}", out.code);
        let notices: Vec<_> = out
            .diagnostics
            .iter()
            .filter(|d| d.message.contains("SYMMETRY Sym disabled:"))
            .collect();
        assert_eq!(notices.len(), 1, "{:?}", out.diagnostics);
        assert!(notices[0].message.contains("exploring unreduced states"));
        let p = spock_types::load("m.spock", &out.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(r.unchecked.is_empty());
        assert_eq!(r.outcome.exit_code(), 12, "{:?}", r.outcome);
    }

    // A05b: CONSTANT Pick <- BadPick where BadPick(T) == {}, TLC 2.19 rc=0 4/8.
    let a05b_src = r"---- MODULE M ----
EXTENDS TLC
CONSTANT S, a0, a1
VARIABLE x
Pick(T) == Permutations(T)
BadPick(T) == {}
Sym == Pick(S)
Init == x \in S
Next == x' = x
Inv == TRUE
====";
    for cfg in [
        a05_cfg.to_string(),
        a05_cfg.replace("CONSTANT Pick <- BadPick", "CONSTANT Pick <- [M] BadPick"),
    ] {
        for optimize in [true, false] {
            let out = migrate_str(
                a05b_src,
                Some(&cfg),
                &MigrateOptions { optimize, ..Default::default() },
            )
            .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            assert!(!out.code.contains("symmetry ="), "{cfg}\n{}", out.code);
            let p = spock_types::load("m.spock", &out.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            assert_eq!((r.outcome.exit_code(), r.distinct, r.generated), (0, 4, 8), "{cfg}");
        }
    }

    // Two-parameter wrapper overridden to empty: CONSTANT Pick <- NoSym, TLC 2.19 rc=0 4/8.
    let two_arg_src = r"---- MODULE M ----
EXTENDS TLC
CONSTANT S
VARIABLE x
Pick(T, flag) == IF flag THEN Permutations(T) ELSE {}
NoSym(T, flag) == {}
Sym == Pick(S, TRUE)
Init == x \in S
Next == x' = x
Inv == TRUE
====";
    let two_arg_cfg = "CONSTANT S = {a0, a1, a2, a3}\nCONSTANT Pick <- NoSym\nINIT Init\nNEXT Next\nSYMMETRY Sym\nINVARIANT Inv\nCHECK_DEADLOCK FALSE";
    for optimize in [true, false] {
        let out = migrate_str(
            two_arg_src,
            Some(two_arg_cfg),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        assert!(!out.code.contains("symmetry ="), "{}", out.code);
        let p = spock_types::load("m.spock", &out.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(r.unchecked.is_empty());
        assert_eq!((r.outcome.exit_code(), r.distinct, r.generated), (0, 4, 8));
    }

    // User-defined Permutations(T) == {} without EXTENDS TLC, TLC 2.19 rc=0 4/8.
    let user_perm_src = r"---- MODULE M ----
CONSTANT S
VARIABLE x
Permutations(T) == {}
Sym == Permutations(S)
Init == x \in S
Next == x' = x
====";
    let user_perm_cfg =
        "CONSTANT S = {a0, a1, a2, a3}\nINIT Init\nNEXT Next\nSYMMETRY Sym\nCHECK_DEADLOCK FALSE";
    for optimize in [true, false] {
        let out = migrate_str(
            user_perm_src,
            Some(user_perm_cfg),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
        assert!(!out.code.contains("symmetry ="), "{}", out.code);
        let p = spock_types::load("m.spock", &out.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(r.unchecked.is_empty());
        assert_eq!((r.outcome.exit_code(), r.distinct, r.generated), (0, 4, 8));
    }
}

#[test]
fn shared_field_updates_the_active_variant() {
    // A23 variant, TLC 2.19 rc=12.
    verify(
        r#"VARIABLE x
Init == x = [type |-> "A", v |-> 0, z |-> 1]
Next == x' = [type |-> "B", v |-> 0, w |-> 1] \/ (x.type = "B" /\ x.v = 0 /\ x' = [x EXCEPT !.v = 1])
Inv == x.v = 0"#,
        "INVARIANT Inv",
        Ok((12, 3, 4)),
    );
}

#[test]
fn earlier_write_errors_remain_visible() {
    // TLC 2.19 rc=255 for division by zero, Spock error exit code 150.
    verify(
        r#"VARIABLE x
Init == x = [type |-> "A", v |-> 0]
Next == (x.type = "A" /\ x.v = 0 /\ x' = [x EXCEPT !.v = 1 \div 0, !.v = 2]) \/ x' = [type |-> "B", w |-> 0]
Inv == x.type = "A" => x.v \in {0,1}"#,
        "INVARIANT Inv",
        Ok((150, 1, 1)),
    );
}
