//! TLC evaluates the printed value even if the result is constant.
use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn printing_invalid_primitive_membership_cannot_produce_a_clean_model() {
    for (value, set) in [(r#""a""#, "Int"), ("1", "STRING"), (r#""a""#, "Nat")] {
        let tla = format!(
            r#"---- MODULE Logging ----
EXTENDS TLC, Integers
VARIABLE x
Init == x = {value} /\ Print(x \in {set}, TRUE)
Next == x' = x
===="#
        );
        let result = migrate_str(&tla, Some("INIT Init\nNEXT Next\n"), &MigrateOptions::default());
        let result = result.expect("parse valid TLC module");
        assert!(!result.typecheck_errors.is_empty(), "{tla}\n{}", result.code);
        assert!(spock_types::load("logging.spock", &result.code, None).is_err());
    }
}

fn run(definitions: &str) -> Outcome {
    let tla = format!(
        "---- MODULE Logging ----\nEXTENDS TLC, Integers\nVARIABLE x\nInit == x = 0\nNext == UNCHANGED x\n{definitions}\n===="
    );
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Safe\nCHECK_DEADLOCK FALSE\n";
    let result = migrate_str(&tla, Some(cfg), &MigrateOptions::default()).unwrap();
    let program = spock_types::load("logging.spock", &result.code, None)
        .unwrap_or_else(|d| panic!("{d:?}\n{}", result.code));
    check(&program, &Options { workers: 1, ..Options::exact() }).outcome
}

#[test]
fn demanded_print_arguments_are_evaluated() {
    for defs in [
        r"Safe == Print(1 \div x, TRUE)",
        r"Safe == PrintT(1 \div x)",
        r"Safe == Print((1 \div x) \in Int, TRUE)",
        "Log(y) == Print(<<y>>, TRUE)\nSafe == Log(1 \\div x)",
    ] {
        let outcome = run(defs);
        assert!(
            matches!(&outcome, Outcome::Error { message, .. } if message.contains("zero")),
            "{defs}: {outcome:?}"
        );
    }
}

#[test]
fn print_preserves_short_circuiting_and_returns_the_second_argument() {
    assert_eq!(run(r"Safe == x = 0 \/ Print(1 \div x, FALSE)"), Outcome::Ok);
    assert_eq!(run(r"Safe == Print(IF x = 0 THEN 1 ELSE 1 \div x, TRUE)"), Outcome::Ok);
    assert!(matches!(run("Safe == Print(x, x # 0)"), Outcome::InvariantViolated { .. }));
}

#[test]
fn print_refuses_values_that_would_be_replaced_with_placeholders() {
    for arg in ["Nat", "TLCGet(1)", r#"PrettyPrint(1)"#] {
        let tla = format!(
            "---- MODULE Logging ----\nEXTENDS TLC, Integers\nVARIABLE x\nInit == x = 0 /\\ Print({arg}, TRUE)\nNext == UNCHANGED x\n===="
        );
        let result =
            migrate_str(&tla, Some("INIT Init\nNEXT Next\n"), &MigrateOptions::default()).unwrap();
        assert!(result.typecheck_errors.iter().any(|e| e.contains("Print")), "{arg}: {result:?}");
        assert!(spock_types::load("logging.spock", &result.code, None).is_err());
    }
}

#[test]
fn print_evaluates_assert_and_isfiniteset_faithfully() {
    // Assert(FALSE, "error") inside Print raises a runtime error (matching TLC rc=75).
    for init_body in [
        r#"Print(Assert(FALSE, "error"), TRUE)"#,
        r#"PrintT(Assert(FALSE, "e"))"#,
        r#"PrintT(<<"value", Assert(FALSE, "e")>>)"#,
    ] {
        let tla = format!(
            "---- MODULE Logging ----\nEXTENDS TLC, Integers\nVARIABLE x\nInit == x = 0 /\\ {init_body}\nNext == UNCHANGED x\n===="
        );
        let res =
            migrate_str(&tla, Some("INIT Init\nNEXT Next\n"), &MigrateOptions::default()).unwrap();
        assert!(
            res.typecheck_errors.is_empty(),
            "{init_body}: {:?}\n{}",
            res.typecheck_errors,
            res.code
        );
        let program = spock_types::load("logging.spock", &res.code, None).unwrap();
        let report = check(&program, &Options { workers: 1, ..Options::exact() });
        assert!(
            matches!(report.outcome, Outcome::Error { .. }),
            "{init_body}: expected runtime error, got {:?}\n{}",
            report.outcome,
            res.code
        );
    }

    // Direct, helper-indirected, and tuple-wrapped Assert inside Print/PrintT.
    for defs in [
        r"Safe == PrintT(Assert(TRUE, 1))",
        r"Safe == Print(Assert(TRUE, 1), TRUE)",
        r"E == Assert(TRUE, 1)
Safe == PrintT(E)",
        r#"Safe == PrintT(<<"value", Assert(TRUE, 1)>>)"#,
        r#"E == Assert(TRUE, 1)
Safe == PrintT(<<"value", E>>)"#,
        // Undemanded Assert(FALSE, ..) must not raise.
        r#"Safe == IF x = 0 THEN TRUE ELSE Print(Assert(FALSE, "e"), TRUE)"#,
        r#"Safe == x = 0 \/ Print(Assert(FALSE, "e"), TRUE)"#,
    ] {
        assert_eq!(run(defs), Outcome::Ok, "{defs}");
    }

    for defs in [
        r#"Safe == Print(Assert(FALSE, "e"), TRUE)"#,
        r#"E == Assert(FALSE, "e")
Safe == PrintT(E)"#,
        r#"Safe == PrintT(<<"value", Assert(FALSE, "e")>>)"#,
        r#"E == Assert(FALSE, "e")
Safe == PrintT(<<"value", E>>)"#,
    ] {
        let outcome = run(defs);
        assert!(matches!(outcome, Outcome::Error { .. }), "{defs}: {outcome:?}");
    }

    for defs in [
        r"Safe == PrintT(Assert(TRUE, 1 \div x))",
        r"Safe == Print(Assert(TRUE, 1 \div x), TRUE)",
        r"E == Assert(TRUE, 1 \div x)
Safe == PrintT(E)",
        r#"Safe == PrintT(<<"value", Assert(TRUE, 1 \div x)>>)"#,
        r#"E == Assert(TRUE, 1 \div x)
Safe == PrintT(<<"value", E>>)"#,
    ] {
        let outcome = run(defs);
        assert!(
            matches!(&outcome, Outcome::Error { message, .. } if message.contains("zero")),
            "{defs}: {outcome:?}"
        );
    }

    // IsFiniteSet inside PrintT: decidable finite/infinite cases match TLC, demanded errors raise,
    // and undecidable arguments remain refused at migration.
    let run_fs = |defs: &str| {
        let tla = format!(
            "---- MODULE Logging ----\nEXTENDS TLC, Integers, FiniteSets\nVARIABLE x\nInit == x = 0\nNext == UNCHANGED x\n{defs}\n===="
        );
        let cfg = "INIT Init\nNEXT Next\nINVARIANT Safe\nCHECK_DEADLOCK FALSE\n";
        let res = migrate_str(&tla, Some(cfg), &MigrateOptions::default()).unwrap();
        assert!(
            res.typecheck_errors.is_empty(),
            "{defs}: {:?}\n{}",
            res.typecheck_errors,
            res.code
        );
        let program = spock_types::load("logging.spock", &res.code, None).unwrap();
        check(&program, &Options { workers: 1, ..Options::exact() }).outcome
    };

    for defs in [
        r#"Safe == PrintT(<<"value", IsFiniteSet(Nat)>>)"#,
        r#"Safe == PrintT(<<"value", IsFiniteSet({1})>>)"#,
        r#"Safe == PrintT(<<"value", IsFiniteSet(SUBSET Nat)>>)"#,
        r#"Safe == PrintT(<<"value", IsFiniteSet(STRING)>>)"#,
    ] {
        assert_eq!(run_fs(defs), Outcome::Ok, "{defs}");
    }

    for defs in [
        r"Safe == PrintT(IsFiniteSet({1 \div x}))",
        r"Safe == PrintT(IsFiniteSet({1 \div x} \cap {}))",
        r"Safe == PrintT(IsFiniteSet({} \cap {1 \div x}))",
        r"Safe == PrintT(IsFiniteSet({} \cap ({1 \div x} \cup Nat)))",
    ] {
        let outcome = run_fs(defs);
        assert!(
            matches!(&outcome, Outcome::Error { message, .. } if message.contains("zero")),
            "{defs}: {outcome:?}"
        );
    }

    let undecidable_tla = r#"---- MODULE UndecidableFS ----
EXTENDS TLC, Integers, FiniteSets
VARIABLE x
Init == x = 0 /\ PrintT(IsFiniteSet({n \in Nat : n > x}))
Next == UNCHANGED x
===="#;
    let undecidable =
        migrate_str(undecidable_tla, Some("INIT Init\nNEXT Next\n"), &MigrateOptions::default())
            .unwrap();
    assert!(!undecidable.typecheck_errors.is_empty(), "{}", undecidable.code);

    // User-defined Assert and user-defined IsFiniteSet use user defs.
    let user_assert_tla = r#"---- MODULE UserAssert ----
EXTENDS Integers
VARIABLE x
Assert(c, m) == 42
Init == x = 0
Next == UNCHANGED x
Safe == Assert(FALSE, "e") = 42
===="#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Safe\nCHECK_DEADLOCK FALSE\n";
    let ua = migrate_str(user_assert_tla, Some(cfg), &MigrateOptions::default()).unwrap();
    assert!(ua.typecheck_errors.is_empty(), "{:?}\n{}", ua.typecheck_errors, ua.code);
    let ua_prog = spock_types::load("user_assert.spock", &ua.code, None).unwrap();
    let ua_rep = check(&ua_prog, &Options { workers: 1, ..Options::exact() });
    assert_eq!(ua_rep.outcome, Outcome::Ok);
    assert_eq!(ua_rep.distinct, 1);

    let user_fs_tla = r#"---- MODULE UserFS ----
EXTENDS TLC, Integers
VARIABLE x
IsFiniteSet(S) == FALSE
Init == x = 0
Next == UNCHANGED x
Safe == Print(IsFiniteSet({1}), IsFiniteSet({1}) = FALSE)
===="#;
    let ufs = migrate_str(user_fs_tla, Some(cfg), &MigrateOptions::default()).unwrap();
    assert!(ufs.typecheck_errors.is_empty(), "{:?}\n{}", ufs.typecheck_errors, ufs.code);
    let ufs_prog = spock_types::load("user_fs.spock", &ufs.code, None).unwrap();
    let ufs_rep = check(&ufs_prog, &Options { workers: 1, ..Options::exact() });
    assert_eq!(ufs_rep.outcome, Outcome::Ok);
    assert_eq!(ufs_rep.distinct, 1);
}

#[test]
fn qualified_tlc_module_refs_are_refused_and_alias_collisions_rejected() {
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";

    // Qualified TLC calls (top-level or LET INSTANCE TLC) are refused naming the call, while
    // an unused INSTANCE TLC stays valid.
    for (expected_name, tla_refused) in [
        (
            "T!Print",
            r#"---- MODULE ModRefAssert ----
EXTENDS Integers
T == INSTANCE TLC
VARIABLE x
Assert(c, m) == (c = FALSE) /\ (m = "e")
Init == x = 0
Next == UNCHANGED x
Inv == T!Print(T!Assert(FALSE, "e"), TRUE)
===="#,
        ),
        (
            "T!Print",
            r#"---- MODULE ModRefLetAssert ----
EXTENDS Integers
VARIABLE x
Assert(c, m) == (c = FALSE) /\ (m = "e")
Init == x = 0
Next == UNCHANGED x
Inv == LET T == INSTANCE TLC IN T!Print(T!Assert(FALSE, "e"), TRUE)
===="#,
        ),
        (
            "T!ToString",
            r#"---- MODULE ModRefToString ----
EXTENDS Integers
T == INSTANCE TLC
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == T!ToString(1) = "1"
===="#,
        ),
        (
            "T!PrintT",
            r#"---- MODULE ModRefPrintT ----
EXTENDS Integers
T == INSTANCE TLC
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == T!PrintT(1)
===="#,
        ),
        (
            "T!Assert",
            r#"---- MODULE ModRefAssume ----
EXTENDS Integers
T == INSTANCE TLC
VARIABLE x
ASSUME T!Assert(FALSE, "e")
Init == x = 0
Next == UNCHANGED x
Inv == TRUE
===="#,
        ),
        (
            "U!PrintT",
            r#"---- MODULE BadPrefix ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == U!PrintT(1)
===="#,
        ),
        (
            "U!Assert",
            r#"---- MODULE BadAssertPrefix ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == U!Assert(TRUE, "ok")
===="#,
        ),
        (
            "T!TLCGet",
            r#"---- MODULE TlcGetQualified ----
EXTENDS Integers
T == INSTANCE TLC
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == T!TLCGet(1) = 0
===="#,
        ),
        (
            "T!RandomElement",
            r#"---- MODULE TlcRandomQualified ----
EXTENDS Integers
T == INSTANCE TLC
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == T!RandomElement({1, 2}) = 1
===="#,
        ),
    ] {
        for optimize in [true, false] {
            let bad = migrate_str(
                tla_refused,
                Some(cfg),
                &MigrateOptions { optimize, ..Default::default() },
            )
            .unwrap();
            assert!(
                bad.typecheck_errors.iter().any(|e| e.contains(expected_name)),
                "expected refusal naming `{expected_name}` (optimize={optimize}) for:\n{tla_refused}\ngot: {:?}\n{}",
                bad.typecheck_errors,
                bad.code
            );
        }
    }

    // An unused `T == INSTANCE TLC` (top-level or LET) stays valid.
    for unused_tla in [
        r#"---- MODULE UnusedTopTlc ----
EXTENDS Integers
T == INSTANCE TLC
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == x = 0
===="#,
        r#"---- MODULE UnusedLetTlc ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET T == INSTANCE TLC IN x = 0
===="#,
    ] {
        let ok = migrate_str(unused_tla, Some(cfg), &MigrateOptions::default()).unwrap();
        assert!(ok.typecheck_errors.is_empty(), "{:?}\n{}", ok.typecheck_errors, ok.code);
        let prog = spock_types::load("unused_tlc.spock", &ok.code, None).unwrap();
        let rep = check(&prog, &Options { workers: 1, ..Options::exact() });
        assert_eq!(rep.outcome, Outcome::Ok);
        assert_eq!(rep.distinct, 1);
    }

    // Any INSTANCE alias redeclared while in scope (bound variable, LAMBDA, operator param,
    // LET binding, another INSTANCE, CONSTANT, VARIABLE, top-level def, or via EXTENDS)
    // is refused before alias expansion with an error naming the alias.
    for (alias, dup_tla) in [
        (
            "T",
            r#"---- MODULE ForallShadowsTlc ----
EXTENDS Integers
T == INSTANCE TLC
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == \A T \in {1} : T!Assert(TRUE, "ok")
===="#,
        ),
        (
            "T",
            r#"---- MODULE ExistsShadowsTlc ----
EXTENDS Integers
T == INSTANCE TLC
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == \E T \in {1} : T!PrintT(1)
===="#,
        ),
        (
            "T",
            r#"---- MODULE ChooseShadowsTlc ----
EXTENDS Integers
T == INSTANCE TLC
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == (CHOOSE T \in {1} : T!PrintT(1)) = 1
===="#,
        ),
        (
            "T",
            r#"---- MODULE FuncLitShadowsTlc ----
EXTENDS Integers
T == INSTANCE TLC
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == [T \in {1} |-> T!PrintT(1)][1]
===="#,
        ),
        (
            "T",
            r#"---- MODULE SetFilterShadowsTlc ----
EXTENDS Integers
T == INSTANCE TLC
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == 1 \in {T \in {1} : T!PrintT(1)}
===="#,
        ),
        (
            "T",
            r#"---- MODULE SetMapShadowsTlc ----
EXTENDS Integers
T == INSTANCE TLC
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == TRUE \in {T!Assert(TRUE, "ok") : T \in {1}}
===="#,
        ),
        (
            "T",
            r#"---- MODULE LambdaShadowsTlc ----
EXTENDS Integers
T == INSTANCE TLC
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET Apply(F(_), v) == F(v) IN Apply(LAMBDA T : T!Assert(TRUE, "ok"), 1)
===="#,
        ),
        (
            "T",
            r#"---- MODULE TuplePatShadowsTlc ----
EXTENDS Integers
T == INSTANCE TLC
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == \A <<a, T>> \in {<<1, 2>>} : T!Assert(TRUE, "ok")
===="#,
        ),
        (
            "T",
            r#"---- MODULE ShadowedTlcAlias ----
EXTENDS Integers
T == INSTANCE TLC
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET T == 1 IN T!PrintT(1)
===="#,
        ),
        (
            "T",
            r#"---- MODULE ShadowedByStdlibInstance ----
EXTENDS Integers
T == INSTANCE TLC
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET T == INSTANCE Naturals IN T!Assert(TRUE, "ok")
===="#,
        ),
        (
            "T",
            r#"---- MODULE DuplicateTopTlc ----
EXTENDS Integers
T == INSTANCE TLC
T == INSTANCE Naturals
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == T!PrintT(1)
===="#,
        ),
        (
            "T",
            r#"---- MODULE OpParamShadowsTlc ----
EXTENDS Integers
T == INSTANCE TLC
VARIABLE x
F(T) == T!PrintT(1)
Init == x = 0
Next == UNCHANGED x
Inv == F(1)
===="#,
        ),
        (
            "T",
            r#"---- MODULE VarShadowsLetTlc ----
EXTENDS Integers
VARIABLE T
Init == T = 0
Next == UNCHANGED T
Inv == LET T == INSTANCE TLC IN T!PrintT(1)
===="#,
        ),
    ] {
        let err = migrate_str(dup_tla, Some(cfg), &MigrateOptions::default())
            .expect_err(&format!("expected alias collision error for:\n{dup_tla}"));
        assert!(err.contains(alias), "expected error naming `{alias}`, got: {err}");
    }

    // Two separate LETs that both reuse the same alias name M (or T) stay valid, while a nested
    // or outer+inner reuse of M (and duplicate top-level aliases via EXTENDS) is refused.
    let dir = std::env::temp_dir().join(format!("spock-inst-alias-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("ModA.tla"), "---- MODULE ModA ----\nVal == 1\n====\n").unwrap();
    std::fs::write(dir.join("ModB.tla"), "---- MODULE ModB ----\nVal == 2\n====\n").unwrap();
    std::fs::write(
        dir.join("UserTrue.tla"),
        "---- MODULE UserTrue ----\nAssert(c, m) == TRUE\n====\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("HelperTlc.tla"),
        "---- MODULE HelperTlc ----\nT == INSTANCE TLC\n====\n",
    )
    .unwrap();
    let cfg_path = dir.join("Check.cfg");
    std::fs::write(&cfg_path, cfg).unwrap();

    // Separate LETs reusing M stay valid and compute exact values.
    let separate_path = dir.join("SeparateLets.tla");
    std::fs::write(
        &separate_path,
        r#"---- MODULE SeparateLets ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv ==
    /\ (LET M == INSTANCE ModA IN M!Val = 1)
    /\ (LET M == INSTANCE ModB IN M!Val = 2)
    /\ (LET F == \A M \in {1} : M = 1
            M == INSTANCE ModB
        IN F /\ M!Val = 2)
====
"#,
    )
    .unwrap();
    let sep =
        spock_migrate::migrate_file(&separate_path, Some(&cfg_path), &MigrateOptions::default())
            .unwrap();
    assert!(sep.typecheck_errors.is_empty(), "{:?}\n{}", sep.typecheck_errors, sep.code);
    let sep_prog = spock_types::load("separate_lets.spock", &sep.code, None).unwrap();
    let sep_rep = check(&sep_prog, &Options { workers: 1, ..Options::exact() });
    assert_eq!(sep_rep.outcome, Outcome::Ok);
    assert_eq!(sep_rep.distinct, 1);

    // Valid modules that MUST NOT be refused:
    // - same alias name `M` in different modules (Main's `M` vs ModOuter2's own `M`)
    // - alias `M` matching a record field name (record literal, record set, field access, EXCEPT)
    // - alias `M` matching a definition or bound variable used only in an instanced module
    std::fs::write(
        dir.join("ModOuterNoAlias.tla"),
        r#"---- MODULE ModOuterNoAlias ----
EXTENDS Integers
M == 7
CheckBound == \A M2 \in {1} : M2 = 1
CleanVal == IF CheckBound THEN M + 3 ELSE 0
====
"#,
    )
    .unwrap();
    let valid_scoping_path = dir.join("ValidAliasScoping.tla");
    std::fs::write(
        &valid_scoping_path,
        r#"---- MODULE ValidAliasScoping ----
EXTENDS Integers
M == INSTANCE ModOuterNoAlias
R == INSTANCE ModA
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv ==
    /\ M!CleanVal = 10
    /\ R!Val = 1
    /\ [M |-> 1].M = 1
    /\ [M |-> 1] \in [M : {1}]
    /\ [[M |-> 1] EXCEPT !.M = 2].M = 2
====
"#,
    )
    .unwrap();
    let valid_res = spock_migrate::migrate_file(
        &valid_scoping_path,
        Some(&cfg_path),
        &MigrateOptions::default(),
    )
    .unwrap();
    assert!(
        valid_res.typecheck_errors.is_empty(),
        "{:?}\n{}",
        valid_res.typecheck_errors,
        valid_res.code
    );
    let valid_prog = spock_types::load("valid_scoping.spock", &valid_res.code, None).unwrap();
    let valid_rep = check(&valid_prog, &Options { workers: 1, ..Options::exact() });
    assert_eq!(valid_rep.outcome, Outcome::Ok);
    assert_eq!(valid_rep.distinct, 1);

    // Same alias name `M` used independently in Main and inside an instanced module ModOuter2.
    std::fs::write(
        dir.join("ModOuter2.tla"),
        r#"---- MODULE ModOuter2 ----
EXTENDS Integers
M == INSTANCE ModB
OutVal == M!Val + 10
====
"#,
    )
    .unwrap();
    let same_alias_diff_mod = dir.join("SameAliasDiffMod.tla");
    std::fs::write(
        &same_alias_diff_mod,
        r#"---- MODULE SameAliasDiffMod ----
EXTENDS Integers
M == INSTANCE ModOuter2
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == M!OutVal = 12
====
"#,
    )
    .unwrap();
    let diff_mod_res = spock_migrate::migrate_file(
        &same_alias_diff_mod,
        Some(&cfg_path),
        &MigrateOptions::default(),
    )
    .unwrap();
    assert!(
        diff_mod_res.typecheck_errors.is_empty(),
        "{:?}\n{}",
        diff_mod_res.typecheck_errors,
        diff_mod_res.code
    );
    let diff_mod_prog = spock_types::load("diff_mod.spock", &diff_mod_res.code, None).unwrap();
    let diff_mod_rep = check(&diff_mod_prog, &Options { workers: 1, ..Options::exact() });
    assert_eq!(diff_mod_rep.outcome, Outcome::Ok);
    assert_eq!(diff_mod_rep.distinct, 1);

    // Review 5 Findings 2 & 3 (Q3_1, Q3_2, Q3_4): valid aliases that TLC accepts with 0 warnings
    // (`Cat`/`BSeq` under `EXTENDS Sequences`, and `Head` when an extended helper only has
    // `LOCAL INSTANCE Sequences`) must remain accepted with TLC's exact verdict and counts.
    std::fs::write(
        dir.join("HelperLocalSeq.tla"),
        "---- MODULE HelperLocalSeq ----\nLOCAL INSTANCE Sequences\nMyLen(s) == Len(s)\n====\n",
    )
    .unwrap();
    for (name, src) in [
        (
            "Q3_1SeqAliasCat",
            r#"---- MODULE Q3_1SeqAliasCat ----
EXTENDS Integers, Sequences
Cat == INSTANCE ModA
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == Cat!Val = 1
====
"#,
        ),
        (
            "Q3_2SeqAliasBSeq",
            r#"---- MODULE Q3_2SeqAliasBSeq ----
EXTENDS Integers, Sequences
BSeq == INSTANCE ModA
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == BSeq!Val = 1
====
"#,
        ),
        (
            "Q3_4LocalInstSeqAliasHead",
            r#"---- MODULE Q3_4LocalInstSeqAliasHead ----
EXTENDS Integers, HelperLocalSeq
Head == INSTANCE ModA
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == Head!Val = 1 /\ MyLen(<<1>>) = 1
====
"#,
        ),
    ] {
        let p = dir.join(format!("{name}.tla"));
        std::fs::write(&p, src).unwrap();
        let res =
            spock_migrate::migrate_file(&p, Some(&cfg_path), &MigrateOptions::default()).unwrap();
        assert!(
            res.typecheck_errors.is_empty(),
            "{name}: unexpected errors {:?}\n{}",
            res.typecheck_errors,
            res.code
        );
        let prog = spock_types::load(&format!("{name}.spock"), &res.code, None)
            .unwrap_or_else(|d| panic!("{name}: {d:?}\n{}", res.code));
        let rep = check(&prog, &Options { workers: 1, ..Options::exact() });
        assert_eq!(rep.outcome, Outcome::Ok, "{name}: {rep:?}\n{}", res.code);
        assert_eq!(rep.distinct, 1, "{name}");
    }

    for (name, alias, src) in [
        (
            "OuterInnerMod",
            "M",
            r#"---- MODULE OuterInnerMod ----
EXTENDS Integers
M == INSTANCE ModA
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET M == INSTANCE ModB IN M!Val = 2
====
"#,
        ),
        (
            "OuterTlcInnerUser",
            "T",
            r#"---- MODULE OuterTlcInnerUser ----
EXTENDS Integers
T == INSTANCE TLC
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET T == INSTANCE UserTrue IN T!Assert(FALSE, "e")
====
"#,
        ),
        (
            "SameLetDup",
            "M",
            r#"---- MODULE SameLetDup ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET M == INSTANCE ModA
           M == INSTANCE ModB
       IN M!Val = 2
====
"#,
        ),
        (
            "ExtendsDupTop",
            "T",
            r#"---- MODULE ExtendsDupTop ----
EXTENDS Integers, HelperTlc
T == INSTANCE UserTrue
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == T!Assert(FALSE, "e")
====
"#,
        ),
        (
            "G06aUnaliasedInstWithTlc",
            "T",
            r#"---- MODULE G06aUnaliasedInstWithTlc ----
EXTENDS Integers
T == INSTANCE TLC
INSTANCE HelperWithVal WITH c <- 1
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == T!Assert(TRUE, "ok")
====
"#,
        ),
        (
            "G06aUnaliasedInstWithMod",
            "T",
            r#"---- MODULE G06aUnaliasedInstWithMod ----
EXTENDS Integers
T == INSTANCE ModA
INSTANCE HelperWithVal WITH c <- 1
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == T!Val = 1
====
"#,
        ),
        (
            "G06bUnaliasedInstWithAlias",
            "M",
            r#"---- MODULE G06bUnaliasedInstWithAlias ----
EXTENDS Integers
M == INSTANCE ModA
INSTANCE HelperInstWith WITH c <- 2
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == Check
====
"#,
        ),
    ] {
        std::fs::write(
            dir.join("HelperWithVal.tla"),
            "---- MODULE HelperWithVal ----\nCONSTANT c\nT == c\n====\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("HelperInstWith.tla"),
            "---- MODULE HelperInstWith ----\nCONSTANT c\nM == INSTANCE ModB\nCheck == M!Val = c\n====\n",
        )
        .unwrap();
        let p = dir.join(format!("{name}.tla"));
        std::fs::write(&p, src).unwrap();
        let err = spock_migrate::migrate_file(&p, Some(&cfg_path), &MigrateOptions::default())
            .expect_err(&format!("expected alias collision error for {name}"));
        assert!(err.contains(alias), "{name}: expected error naming `{alias}`, got: {err}");
    }

    // Review 4 Finding 1 (G01-G05): LET definitions placed before the alias they reference or
    // collide with must be refused, both with `INSTANCE TLC` and with user modules (`ModA`).
    std::fs::write(dir.join("UserNoVal.tla"), "---- MODULE UserNoVal ----\nOther == 9\n====\n")
        .unwrap();
    for (name, expected, src) in [
        (
            "G01Tlc",
            "T!Assert",
            r#"---- MODULE G01Tlc ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET F(T) == T!Assert(TRUE, "ok")
           T == INSTANCE TLC
       IN F(1)
====
"#,
        ),
        (
            "G02Tlc",
            "T!Assert",
            r#"---- MODULE G02Tlc ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET a == (\A T \in {1} : T!Assert(TRUE, "ok"))
           T == INSTANCE TLC
       IN a
====
"#,
        ),
        (
            "G03Tlc",
            "T!Assert",
            r#"---- MODULE G03Tlc ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET a == (LET T == 1 IN T!Assert(TRUE, "ok"))
           T == INSTANCE TLC
       IN a
====
"#,
        ),
        (
            "G04Tlc",
            "T!Assert",
            r#"---- MODULE G04Tlc ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET a == (LET T == INSTANCE UserNoVal IN T!Assert(TRUE, "ok"))
           T == INSTANCE TLC
       IN a
====
"#,
        ),
        (
            "G05Tlc",
            "T!Assert",
            r#"---- MODULE G05Tlc ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET a == T!Assert(FALSE, "e")
           T == INSTANCE TLC
       IN a
====
"#,
        ),
        (
            "G01User",
            "M!Val",
            r#"---- MODULE G01User ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET F(M) == M!Val
           M == INSTANCE ModA
       IN F(1) = 1
====
"#,
        ),
        (
            "G02User",
            "M!Val",
            r#"---- MODULE G02User ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET a == (\A M \in {1} : M!Val = 1)
           M == INSTANCE ModA
       IN a
====
"#,
        ),
        (
            "G03User",
            "M!Val",
            r#"---- MODULE G03User ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET a == (LET M == 1 IN M!Val = 1)
           M == INSTANCE ModA
       IN a
====
"#,
        ),
        (
            "G04User",
            "M!Val",
            r#"---- MODULE G04User ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET a == (LET M == INSTANCE UserNoVal IN M!Val = 1)
           M == INSTANCE ModA
       IN a
====
"#,
        ),
        (
            "G05User",
            "M!Val",
            r#"---- MODULE G05User ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET a == M!Val
           M == INSTANCE ModA
       IN a = 1
====
"#,
        ),
    ] {
        let p = dir.join(format!("{name}.tla"));
        std::fs::write(&p, src).unwrap();
        let res =
            spock_migrate::migrate_file(&p, Some(&cfg_path), &MigrateOptions::default()).unwrap();
        assert!(
            res.typecheck_errors.iter().any(|e| e.contains(expected)),
            "{name}: expected refusal naming `{expected}`, got {:?}\n{}",
            res.typecheck_errors,
            res.code
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn module_ref_never_resolves_to_user_prefixed_def_and_expanded_names_do_not_collide() {
    let dir = std::env::temp_dir().join(format!(
        "spock_migrate_module_ref_collision_{}_{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";
    let cfg_path = dir.join("Probe.cfg");
    std::fs::write(&cfg_path, cfg).unwrap();

    std::fs::write(
        dir.join("ModA.tla"),
        "---- MODULE ModA ----\nEXTENDS Integers\nVal == 1\nDouble == Val + Val\n====\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("HelperSubWith.tla"),
        "---- MODULE HelperSubWith ----\nCONSTANT c\nI == INSTANCE ModA\nCheck == I!Val = c\n====\n",
    )
    .unwrap();

    // Review 5 Finding 1 (Q2_9): an unexpanded `T!Assert` must never resolve to a user's `T_Assert`.
    let q2_9 = dir.join("Q2_9.tla");
    std::fs::write(
        &q2_9,
        r#"---- MODULE Q2_9 ----
EXTENDS Integers
T == INSTANCE TLC
T_Assert(c, m) == (c = FALSE) /\ (m = "e")
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == T_Assert(FALSE, "e") /\ T!Assert(FALSE, "e")
====
"#,
    )
    .unwrap();
    let res =
        spock_migrate::migrate_file(&q2_9, Some(&cfg_path), &MigrateOptions::default()).unwrap();
    assert!(
        res.typecheck_errors.iter().any(|e| e.contains("T!Assert")),
        "Q2_9: expected refusal naming `T!Assert`, got {:?}\n{}",
        res.typecheck_errors,
        res.code
    );

    // Reverse and cross-origin collisions: any synthesized `{alias}_{name}` colliding with a
    // declared definition, variable, constant, parameter, bound variable, LET binding, or another
    // synthesized name of different origin (`A!B_Val` vs `A!B!Val`, `A!B!Val` vs `A_B!Val`, etc.)
    // must be refused with an error naming both.
    std::fs::write(
        dir.join("WrapCollide.tla"),
        "---- MODULE WrapCollide ----\nEXTENDS Integers\nB_Val == 99\nB == INSTANCE ModA\n====\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("WrapClean.tla"),
        "---- MODULE WrapClean ----\nEXTENDS Integers\nB == INSTANCE ModA\n====\n",
    )
    .unwrap();
    for (name, must_name_a, must_name_b, src) in [
        (
            "TopLevelCollision",
            "M!Val",
            "definition M_Val",
            r#"---- MODULE TopLevelCollision ----
EXTENDS Integers
M == INSTANCE ModA
M_Val == 999
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == M_Val = 999 /\ M!Val = 1
====
"#,
        ),
        (
            "LetInstThenUserMVal",
            "M!Val",
            "LET M_Val",
            r#"---- MODULE LetInstThenUserMVal ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET M == INSTANCE ModA
           M_Val == 999
       IN M_Val = 999 /\ M!Val = 1
====
"#,
        ),
        (
            "LetUserMValThenInst",
            "M!Val",
            "LET M_Val",
            r#"---- MODULE LetUserMValThenInst ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET M_Val == 999
           M == INSTANCE ModA
       IN M_Val = 999 /\ M!Val = 1
====
"#,
        ),
        (
            "TopUserMValWithLetInst",
            "M!Val",
            "definition M_Val",
            r#"---- MODULE TopUserMValWithLetInst ----
EXTENDS Integers
M_Val == 999
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET M == INSTANCE ModA IN M_Val = 999 /\ M!Val = 1
====
"#,
        ),
        (
            "VarNamedMVal",
            "M!Val",
            "variable M_Val",
            r#"---- MODULE VarNamedMVal ----
EXTENDS Integers
M == INSTANCE ModA
VARIABLE M_Val
Init == M_Val = 999
Next == UNCHANGED M_Val
Inv == M_Val = 999 /\ M!Val = 1
====
"#,
        ),
        (
            "BoundVarNamedMVal",
            "M!Val",
            "bound variable M_Val",
            r#"---- MODULE BoundVarNamedMVal ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == \A M_Val \in {999} : LET M == INSTANCE ModA IN M_Val = 999 /\ M!Val = 1
====
"#,
        ),
        (
            "UnaliasedSubWithInnerAliasCollision",
            "I!Val",
            "definition I_Val",
            r#"---- MODULE UnaliasedSubWithInnerAliasCollision ----
EXTENDS Integers
I_Val == 999
INSTANCE HelperSubWith WITH c <- 1
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == I_Val = 999 /\ I!Val = 1 /\ Check
====
"#,
        ),
        (
            "N01NestedWrapCollide",
            "B!Val",
            "definition B_Val",
            r#"---- MODULE N01NestedWrapCollide ----
EXTENDS Integers
A == INSTANCE WrapCollide
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == A!B!Val = 99
====
"#,
        ),
        (
            "CrossOriginABVal",
            "A_B!Val",
            "A!B!Val",
            r#"---- MODULE CrossOriginABVal ----
EXTENDS Integers
A == INSTANCE WrapClean
A_B == INSTANCE ModA
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == A!B!Val = 1 /\ A_B!Val = 1
====
"#,
        ),
    ] {
        let p = dir.join(format!("{name}.tla"));
        std::fs::write(&p, src).unwrap();
        let err = spock_migrate::migrate_file(&p, Some(&cfg_path), &MigrateOptions::default())
            .expect_err(&format!("{name}: expected expanded-name collision refusal"));
        assert!(
            err.contains(must_name_a) && err.contains(must_name_b),
            "{name}: expected error naming `{must_name_a}` and `{must_name_b}`, got: {err}"
        );
    }

    // Fuzzer-discovered bug (N44 top-level & LET): `A!B!Val` must never resolve to `Wrap`'s plain
    // operator `B_Val` when `B` is not an alias defining `Val` inside `Wrap`.
    std::fs::write(
        dir.join("ModOther.tla"),
        "---- MODULE ModOther ----\nEXTENDS Integers\nOther == 79\n====\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("WrapNoB.tla"),
        "---- MODULE WrapNoB ----\nEXTENDS Integers\nB_Val == 17\n====\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("WrapBOther.tla"),
        "---- MODULE WrapBOther ----\nEXTENDS Integers\nB == INSTANCE ModOther\nB_Val == 31\n====\n",
    )
    .unwrap();
    for (name, src) in [
        (
            "N44TopNoB",
            r#"---- MODULE N44TopNoB ----
EXTENDS Integers
A == INSTANCE WrapNoB
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == A!B!Val = 17
====
"#,
        ),
        (
            "N44LetNoB",
            r#"---- MODULE N44LetNoB ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET A == INSTANCE WrapNoB IN A!B!Val = 17
====
"#,
        ),
        (
            "N44LetBOther",
            r#"---- MODULE N44LetBOther ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET A == INSTANCE WrapBOther IN A!B!Val = 31
====
"#,
        ),
    ] {
        let p = dir.join(format!("{name}.tla"));
        std::fs::write(&p, src).unwrap();
        let res =
            spock_migrate::migrate_file(&p, Some(&cfg_path), &MigrateOptions::default()).unwrap();
        assert!(
            res.typecheck_errors.iter().any(|e| e.contains("A!B!Val")),
            "{name}: expected refusal naming `A!B!Val`, got {:?}\n{}",
            res.typecheck_errors,
            res.code
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn print_rejects_an_unbounded_argument_and_demands_assert_only_on_the_taken_path() {
    let tla = "---- MODULE Logging ----\nEXTENDS TLC, Integers\nVARIABLE x\nInit == x = 0 /\\ Print(Nat, TRUE)\nNext == UNCHANGED x\n====";
    let result =
        migrate_str(tla, Some("INIT Init\nNEXT Next\n"), &MigrateOptions::default()).unwrap();
    assert!(
        result.typecheck_errors.iter().any(|e| e.contains("Print") && e.contains("Nat")),
        "{result:?}"
    );
    assert!(spock_types::load("logging.spock", &result.code, None).is_err());
    // Spock has a demanded translation for Assert. The failed assertion
    // must remain observable, and a short-circuited assertion must stay lazy.
    assert!(matches!(run(r#"Safe == Print(Assert(FALSE, "error"), TRUE)"#), Outcome::Error { .. }));
    assert_eq!(run(r#"Safe == x = 0 \/ Print(Assert(FALSE, "error"), TRUE)"#), Outcome::Ok);
}

#[test]
fn helpers_preserve_demand_at_the_call_site() {
    for defs in [
        "Log(v) == PrintT(v)\nSafe == Log((1 \\div x) \\in Int)",
        "Log(v) == Print(v, TRUE)\nOuter(v) == Log(v)\nSafe == Outer((1 \\div x) \\in Int)",
        "Bad == (1 \\div x) \\in Int\nSafe == Print(Bad, TRUE)",
        "Bad(v) == (1 \\div v) \\in Int\nSafe == Print(Bad(x), TRUE)",
    ] {
        let outcome = run(defs);
        assert!(
            matches!(&outcome, Outcome::Error { message, .. } if message.contains("zero")),
            "{defs}: {outcome:?}"
        );
    }
    assert_eq!(
        run("Log(c, v) == IF c THEN Print(v, TRUE) ELSE TRUE\nSafe == Log(x > 0, 1 \\div x)"),
        Outcome::Ok
    );
}

#[test]
fn a_printed_helper_uses_the_configured_definition() {
    let tla = r#"---- MODULE Logging ----
EXTENDS TLC, Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Value == 1
Replacement == 1 \div x
Safe == Print(Value, TRUE)
===="#;
    let cfg = "INIT Init\nNEXT Next\nCONSTANT Value <- Replacement\nINVARIANT Safe\n";
    let result = migrate_str(tla, Some(cfg), &MigrateOptions::default()).unwrap();
    let program = spock_types::load("logging.spock", &result.code, None)
        .unwrap_or_else(|d| panic!("{d:?}\n{}", result.code));
    let report = check(&program, &Options { workers: 1, ..Options::exact() });
    assert!(
        matches!(&report.outcome, Outcome::Error { message, .. } if message.contains("zero")),
        "{report:?}\n{}",
        result.code
    );
}

#[test]
fn pure_recursive_helper_inside_print_emits_call_while_unsafe_recursive_helper_is_refused() {
    let ok_tla = r#"---- MODULE RecPrint ----
EXTENDS Integers, FiniteSets, TLC
VARIABLE x
RECURSIVE Sum(_)
Sum(S) == IF S = {} THEN 0 ELSE LET m == CHOOSE m \in S : \A n \in S : m <= n IN m + Sum(S \ {m})
Init == x = 0
Next == UNCHANGED x
Safe == PrintT(<<x, Sum({1, 2, 3})>>)
===="#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Safe\nCHECK_DEADLOCK FALSE\n";
    let res = migrate_str(ok_tla, Some(cfg), &MigrateOptions::default()).unwrap();
    assert!(res.typecheck_errors.is_empty(), "{:?}\n{}", res.typecheck_errors, res.code);
    let program = spock_types::load("rec_print.spock", &res.code, None).unwrap();
    let report = check(&program, &Options { workers: 1, ..Options::exact() });
    assert_eq!(report.outcome, Outcome::Ok);
    assert_eq!(report.distinct, 1);

    let bad_tla = r#"---- MODULE BadRecPrint ----
EXTENDS Integers, TLC
VARIABLE x
RECURSIVE Bad(_)
Bad(n) == IF n <= 0 THEN (1 \div n) \in Int ELSE Bad(n - 1)
Init == x = 0
Next == UNCHANGED x
Safe == PrintT(Bad(x))
===="#;
    let bad = migrate_str(bad_tla, Some(cfg), &MigrateOptions::default()).unwrap();
    assert!(!bad.typecheck_errors.is_empty(), "{}", bad.code);
}

#[test]
fn initial_disjunctions_stop_generating_states_after_all_bindings() {
    let source = r#"---- MODULE Logging ----
EXTENDS TLC, Integers
VARIABLE x
Init == BODY
Next == UNCHANGED x
===="#;
    for (body, counts) in [
        (r#"x = 0 /\ (x = 0 \/ Print(Assert(FALSE, "error"), TRUE))"#, Some((1, 2))),
        (r"x = 0 /\ (x = 1 \/ Print(1 \div x, TRUE))", None),
        (r"x \in {0,1} /\ (x \in {0,1} \/ Print(1 \div x, FALSE))", Some((2, 4))),
        (r"(x = 0 \/ x = 1) /\ (x \in {0,1} \/ Print(1 \div x, FALSE))", Some((2, 4))),
        (r"x = 0 /\ (x = 0 \/ x = 0)", Some((1, 2))),
        (r"x = 0 \/ x = 0", Some((1, 3))),
    ] {
        for optimize in [true, false] {
            let opts = MigrateOptions { optimize, ..Default::default() };
            let r =
                migrate_str(&source.replace("BODY", body), Some("INIT Init\nNEXT Next\n"), &opts)
                    .unwrap();
            assert!(r.typecheck_errors.is_empty(), "{:?}\n{}", r.typecheck_errors, r.code);
            let p = spock_types::load("logging.spock", &r.code, None).unwrap();
            let report = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(report.unchecked.is_empty());
            if let Some(counts) = counts {
                assert_eq!(report.outcome, Outcome::Ok, "{body}\n{}", r.code);
                assert_eq!((report.distinct, report.generated), counts, "{body}\n{}", r.code);
            } else {
                assert!(
                    matches!(report.outcome, Outcome::Error { ref message, .. } if message.contains("zero")),
                    "{body}: {report:?}"
                );
            }
        }
    }
}

#[test]
fn print_inlined_zero_arg_override_preserves_inferred_map_type() {
    // Matches sTLA+ value-437-a-2-b-3 (TLC 2.19: Ok, 2 distinct, 3 generated).
    // Inlining `E` inside `PrintT` must preserve `E`'s inferred `Map<String, Int>`
    // expected type so `[b |-> 3]` emits as a map rather than a struct.
    let source = r#"---- MODULE PrintOverrideMap ----
EXTENDS Integers, TLC
VARIABLE x
E == ("a" :> 2) @@ [b |-> 3]
Init == x = 0 /\ PrintT(<<"value", E>>)
Next == x' = 1 - x
===="#;
    for optimize in [true, false] {
        let opts = MigrateOptions { optimize, ..Default::default() };
        let r = migrate_str(source, Some("INIT Init\nNEXT Next\n"), &opts).unwrap();
        assert!(r.typecheck_errors.is_empty(), "{:?}\n{}", r.typecheck_errors, r.code);
        let p = spock_types::load("print_override.spock", &r.code, None).unwrap();
        let report = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(report.unchecked.is_empty());
        assert_eq!(report.outcome, Outcome::Ok, "{}", r.code);
        assert_eq!((report.distinct, report.generated), (2, 3), "{}", r.code);
    }
}
