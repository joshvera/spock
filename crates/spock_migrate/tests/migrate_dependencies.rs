//! File migration must account for the whole input, including modules that supply all behavior.
use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, MigrateResult, migrate_file};
use std::fs;
use std::path::PathBuf;

struct Modules(PathBuf);

impl Modules {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("spock_import_{name}_{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, name: &str, body: &str) {
        fs::write(self.0.join(format!("{name}.tla")), body).unwrap();
    }

    fn migrate(&self) -> Result<MigrateResult, String> {
        migrate_file(&self.0.join("Wrapper.tla"), None, &MigrateOptions::default())
    }

    fn rejects(&self, missing: &str) {
        match self.migrate() {
            Ok(result) => panic!("migration omitted {missing}: {}", result.code),
            Err(error) => assert!(error.contains(missing), "expected {missing} in {error}"),
        }
    }
}

impl Drop for Modules {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn scope_aliased_private_definition_keeps_its_value_despite_parent_variable() {
    // TLC 2.19 exits 0 with 1 distinct and 2 generated states.
    let files = collection_model("private_x", "", "A == INSTANCE Sub", "A!Val = 1", "");
    files.write("Sub", "---- MODULE Sub ----\nEXTENDS Integers\nLOCAL x == 1\nVal == x\n====");
    let result = files.migrate().unwrap();
    let program = spock_types::load("wrapper.spock", &result.code, None).unwrap();
    let report = check(&program, &Options { workers: 1, ..Options::exact() });
    assert_eq!(report.outcome, Outcome::Ok, "{}", result.code);
}

#[test]
fn scope_private_definitions_are_not_alias_exports() {
    // TLC 2.19 exits 150 for A!Hidden. Public may use Hidden internally (rc 0).
    for (alias, prefix, sub) in [
        ("A == INSTANCE Sub", "A", "LOCAL Hidden == 1"),
        ("A(k) == INSTANCE Sub WITH K <- k", "A(1)", "CONSTANT K\nLOCAL Hidden == K"),
    ] {
        let files = Modules::new("private_alias");
        files.write("Sub", &format!("---- MODULE Sub ----\n{sub}\nPublic == Hidden\n===="));
        fs::write(files.0.join("Wrapper.cfg"), "INIT Init\nNEXT Next\nINVARIANT Inv\n").unwrap();
        for name in ["Public", "Hidden"] {
            files.write("Wrapper", &format!("---- MODULE Wrapper ----\nEXTENDS Integers\nVARIABLE x\n{alias}\nInit == x = 0\nNext == UNCHANGED x\nInv == {prefix}!{name} = 1\n===="));
            let result = files.migrate().unwrap();
            if name == "Public" {
                assert!(result.typecheck_errors.is_empty(), "{result:?}");
            } else {
                assert!(result.typecheck_errors.iter().any(|e| e.contains("Hidden")), "{result:?}");
            }
        }
    }
}

#[test]
fn entry_module_must_match_its_file_stem() {
    let files = Modules::new("entry_name");
    files.write("Wrapper", COUNTER);
    files.rejects("expected MODULE Wrapper, found Counter");
    files.write("Wrapper", &COUNTER.replace("MODULE Counter", "MODULE Wrapper"));
    files.migrate().unwrap();
}

#[test]
fn direct_aliases_need_a_visible_target_even_when_unused() {
    let migrate = |defs: &str| {
        let src = format!(
            "---- MODULE Aliases ----\nVARIABLE x\n{defs}\nInit == x = 0\nNext == x' = x\n===="
        );
        spock_migrate::migrate_str(&src, Some("INIT Init NEXT Next"), &MigrateOptions::default())
    };
    for defs in [
        "A == A",
        "A == B\nB == A",
        "A == B\nB == C\nC == A",
        "A == B\nB == 1",
        "A == B\nRECURSIVE B\nB == 1",
    ] {
        let error = migrate(defs).unwrap_err();
        assert!(error.contains("before its declaration"), "{defs}: {error}");
    }
    for defs in ["B == 1\nA == B", "RECURSIVE B\nA == B\nB == 1", "A(B) == B\nB == 1"] {
        let result = migrate(defs).unwrap();
        assert!(result.typecheck_errors.is_empty(), "{}", result.code);
    }
}

#[test]
fn scope_config_override_cannot_name_a_generated_definition() {
    // TLC 2.19 exits 151: A!Val exists but A_Val is undefined in the source.
    let files = Modules::new("generated_override");
    files.write("ModA", "---- MODULE ModA ----\nVal == 1\nLOCAL Hidden == 1\n====");
    files.write("Wrapper", "---- MODULE Wrapper ----\nEXTENDS Integers\nVARIABLE x\nCONSTANT C\nA == INSTANCE ModA\nInit == x = 0\nNext == UNCHANGED x\nInv == C = 1\n====");
    fs::write(
        files.0.join("Wrapper.cfg"),
        "CONSTANT C <- A_Val\nINIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n",
    )
    .unwrap();
    files.rejects("A_Val");
}

#[test]
fn config_values_do_not_hide_incompatible_symbol_declarations() {
    let migrate = |declarations: &str, cfg| {
        let src = format!(
            "---- MODULE Collision ----\n{declarations}\nInit == x = 0\nNext == x' = x\n===="
        );
        spock_migrate::migrate_str(&src, Some(cfg), &MigrateOptions::default())
    };
    for decl in ["VARIABLE x\nCONSTANT x", "CONSTANT x\nVARIABLE x"] {
        for cfg in ["INIT Init NEXT Next", "INIT Init NEXT Next CONSTANT x = 2"] {
            let e = migrate(decl, cfg).unwrap_err();
            assert!(e.contains("constant x"), "{e}");
        }
    }
    let cfg = "INIT Init NEXT Next CONSTANT N = 2";
    let err = migrate("VARIABLE x\nCONSTANT N\nN == 1", cfg).unwrap_err();
    assert!(err.contains("constant N"), "{err}");
    let cfg = "INIT Init NEXT Next";
    assert!(migrate("VARIABLE x\nx == 1", cfg).is_err());
    for declarations in ["VARIABLE x\nVARIABLE x", "VARIABLES x, x"] {
        let result = migrate(declarations, cfg).unwrap();
        let program = spock_types::load("dup.spock", &result.code, None).unwrap();
        let report = check(&program, &Options { workers: 1, ..Options::exact() });
        assert_eq!(report.outcome, Outcome::Ok);
        assert_eq!((report.distinct, report.generated), (1, 2));
    }
}

const COUNTER: &str = r#"
---- MODULE Counter ----
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == x' = 1 - x
Zero == x = 0
====
"#;

#[test]
fn missing_extends_cannot_erase_the_entire_transition_system() {
    let files = Modules::new("extends");
    files.write("Wrapper", "---- MODULE Wrapper ----\nEXTENDS Counter\n====");
    fs::write(files.0.join("Wrapper.cfg"), "INIT Init\nNEXT Next\nINVARIANT Zero\n").unwrap();
    files.rejects("Counter");

    files.write("Counter", COUNTER);
    let migration = files.migrate().unwrap();
    assert!(migration.typecheck_errors.is_empty(), "{}", migration.code);
    let program = spock_types::load("wrapper.spock", &migration.code, None).unwrap();
    let report = check(&program, &Options { workers: 1, ..Options::exact() });
    assert!(matches!(report.outcome, Outcome::InvariantViolated { .. }), "{report:?}");
    assert!(report.unchecked.is_empty());
}

#[test]
fn missing_transitive_instance_is_reported_even_if_the_alias_is_unused() {
    let files = Modules::new("nested");
    files.write("Wrapper", "---- MODULE Wrapper ----\nC == INSTANCE Counter\n====");
    files.rejects("Counter");
    files.write("Counter", "---- MODULE Counter ----\nINSTANCE Behavior\n====");
    files.rejects("Behavior");
    files.write("Behavior", "---- MODULE Wrong ----\n====");
    files.rejects("Behavior");
}

#[test]
fn a_cycle_is_not_a_diamond_dependency() {
    let files = Modules::new("diamond");
    files.write("Wrapper", "---- MODULE Wrapper ----\nEXTENDS Left, Right\n====");
    files.write("Left", "---- MODULE Left ----\nEXTENDS Shared\n====");
    files.write("Right", "---- MODULE Right ----\nEXTENDS Shared\n====");
    files.write("Shared", "---- MODULE Shared ----\nEXTENDS Left\n====");
    files.rejects("Left");

    files.write("Shared", "---- MODULE Shared ----\nEXTENDS Naturals\n====");
    let graph = spock_migrate::parse::load_module_graph(&files.0.join("Wrapper.tla")).unwrap();
    let names: Vec<_> = graph.iter().map(|module| module.name.as_str()).collect();
    assert_eq!(names, ["Shared", "Left", "Right", "Wrapper"]);
}

#[test]
fn unrelated_files_do_not_satisfy_an_undeclared_dependency() {
    let files = Modules::new("isolation");
    files.write("Wrapper", "---- MODULE Wrapper ----\nLocal == INSTANCE Behavior\n====");
    files.write("Unrelated", "---- MODULE Behavior ----\nValue == TRUE\n====");
    files.rejects("Behavior");
}

#[test]
fn embedded_modules_are_resolved_without_searching_other_files() {
    let files = Modules::new("embedded");
    files.write(
        "Wrapper",
        r#"
---- MODULE Wrapper ----
---- MODULE Embedded ----
Flag == FALSE
====
E == INSTANCE Embedded
ASSUME E!Flag
====
"#,
    );
    let result = files.migrate().unwrap();
    assert!(result.typecheck_errors.is_empty(), "{}", result.code);
    let program = spock_types::load("wrapper.spock", &result.code, None).unwrap();
    let report = check(&program, &Options { workers: 1, ..Options::exact() });
    assert!(matches!(report.outcome, Outcome::AssumptionViolated { .. }), "{report:?}");
}

#[test]
fn embedded_module_cannot_leak_out_of_a_dependency() {
    let files = Modules::new("hidden");
    files.write(
        "Other",
        "---- MODULE Other ----\n---- MODULE Private ----\nFlag == TRUE\n====\n====",
    );
    files.write(
        "Wrapper",
        "---- MODULE Wrapper ----\nEXTENDS Other\nP == INSTANCE Private\nASSUME P!Flag\n====",
    );
    files.rejects("Private");
}

#[test]
fn same_private_name_in_different_scopes_does_not_conflict() {
    let files = Modules::new("scopes");
    for (module, value) in [("Left", "TRUE"), ("Right", "FALSE")] {
        files.write(module, &format!("---- MODULE {module} ----\n---- MODULE Helper ----\nFlag == {value}\n====\n{module}H == INSTANCE Helper\n{module}Flag == {module}H!Flag\n===="));
    }
    files.write(
        "Wrapper",
        "---- MODULE Wrapper ----\nEXTENDS Left, Right\nASSUME LeftFlag /\\ ~RightFlag\n====",
    );
    let result = files.migrate().unwrap();
    assert!(result.typecheck_errors.is_empty(), "{}", result.code);
    let program = spock_types::load("scopes.spock", &result.code, None).unwrap();
    let report = check(&program, &Options { workers: 1, ..Options::exact() });
    assert_eq!(report.outcome, Outcome::Ok, "{report:?}");
}

#[test]
fn duplicate_declarations_in_one_scope_are_ambiguous() {
    let files = Modules::new("ambiguous");
    files.write("Wrapper", "---- MODULE Wrapper ----\n---- MODULE Hidden ----\nFlag == TRUE\n====\n---- MODULE Hidden ----\nFlag == FALSE\n====\n====");
    files.rejects("Hidden");
}

#[test]
fn in_memory_migration_has_no_implicit_filesystem_search() {
    let options = MigrateOptions::default();
    for import in ["EXTENDS Missing", "INSTANCE Missing", "X == INSTANCE Missing"] {
        let source = format!("---- MODULE Wrapper ----\n{import}\nASSUME TRUE\n====");
        let error = spock_migrate::migrate_str(&source, None, &options).unwrap_err();
        assert!(error.contains("Wrapper") && error.contains("Missing"), "{error}");
    }

    let source = "---- MODULE Wrapper ----\n---- MODULE Local ----\nFlag == FALSE\n====\nX == INSTANCE Local\nASSUME X!Flag\n====";
    let result = spock_migrate::migrate_str(source, None, &options).unwrap();
    assert!(result.typecheck_errors.is_empty(), "{}", result.code);
    let program = spock_types::load("embedded.spock", &result.code, None).unwrap();
    let report = check(&program, &Options { workers: 1, ..Options::exact() });
    assert!(matches!(report.outcome, Outcome::AssumptionViolated { .. }), "{report:?}");
}

#[test]
fn forward_declarations_cannot_replace_a_dependency() {
    let files = Modules::new("forward");
    files.write("A", "---- MODULE A ----\nFlag == FALSE\n====");
    files.write(
        "Wrapper",
        r#"
---- MODULE Wrapper ----
X == INSTANCE A
---- MODULE A ----
Flag == TRUE
====
ASSUME X!Flag
====
"#,
    );
    files.rejects("A");
}

#[test]
fn local_sequence_operator_stays_in_its_defining_module() {
    let files = Modules::new("private_tail");
    fs::write(
        files.0.join("Wrapper.cfg"),
        "INIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n",
    )
    .unwrap();
    for (value, expected) in [("1", "1"), ("Tail(<<1,2>>)", "<<99>>")] {
        files.write("Helper", &format!("---- MODULE Helper ----\nEXTENDS Integers\nLOCAL Tail(s) == <<99>>\nHelperVal == {value}\n===="));
        files.write(
            "Wrapper",
            &format!(
                r"---- MODULE Wrapper ----
EXTENDS Integers, Sequences, Helper
VARIABLE x
Init == x = 0
Next == x' = x
Inv == HelperVal = {expected} /\ Tail(<<1,2>>) = <<2>>
===="
            ),
        );
        for optimize in [true, false] {
            let result = migrate_file(
                &files.0.join("Wrapper.tla"),
                None,
                &MigrateOptions { optimize, ..Default::default() },
            )
            .unwrap();
            let program = spock_types::load("wrapper.spock", &result.code, None).unwrap();
            let report = check(
                &program,
                &Options { workers: 1, max_memory_bytes: Some(200000000), ..Options::exact() },
            );
            assert_eq!(report.outcome, Outcome::Ok, "{}", result.code);
            assert!(report.unchecked.is_empty());
        }
    }
}

#[test]
fn transitive_sequence_import_prevents_redeclaration() {
    let files = Modules::new("transitive_tail");
    files.write("Helper", "---- MODULE Helper ----\nEXTENDS Sequences\n====");
    files.write("Wrapper", "---- MODULE Wrapper ----\nEXTENDS Helper\nTail(s) == s\n====");
    files.rejects("Tail");
}

#[test]
fn conflicting_public_exports_cannot_silently_replace_the_builtin() {
    let files = Modules::new("sibling_tail");
    files.write("Helper", "---- MODULE Helper ----\nEXTENDS Integers\nTail(s) == <<99>>\n====");
    files.write(
        "Wrapper",
        "---- MODULE Wrapper ----\nEXTENDS Sequences, Helper\nF(s) == Tail(s)\n====",
    );
    files.rejects("ambiguous import of Tail");
}

#[test]
fn instance_boundaries_keep_both_tail_bindings() {
    for (tag, imports, instance, helper, value) in [
        (
            "with",
            ", Sequences",
            "INSTANCE Helper WITH c <- 99",
            "\nCONSTANT c\nLOCAL Tail(s) == <<c>>",
            "HelperVal",
        ),
        ("local", ", Sequences, Helper", "", "\nLOCAL INSTANCE Sub", "HelperVal"),
        ("builtin", ", Helper", "Tail(s) == <<99>>", "\nLOCAL INSTANCE Sequences", "HelperVal"),
        ("alias", "", "H == INSTANCE Helper\nTail(s) == <<99>>", ", Sequences", "H!HelperVal"),
    ] {
        let files = Modules::new(tag);
        files.write("Sub", "---- MODULE Sub ----\nEXTENDS Integers\nTail(s) == <<99>>\n====");
        files.write("Helper",&format!("---- MODULE Helper ----\nEXTENDS Integers{helper}\nHelperVal == Tail(<<1,2>>)\n===="));
        let cfg = "INIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";
        let reverse = matches!(tag, "builtin" | "alias");
        let (inner, outer) = if reverse { (2, 99) } else { (99, 2) };
        for good in [true, false] {
            let expected = if good { inner } else { outer };
            files.write(
                "Wrapper",
                &format!(
                    r"---- MODULE Wrapper ----
EXTENDS Integers{imports}
VARIABLE x
{instance}
Init == x = 0
Next == x' = x
Inv == {value} = <<{expected}>> /\ Tail(<<1,2>>) = <<{outer}>>
===="
                ),
            );
            fs::write(files.0.join("Wrapper.cfg"), cfg).unwrap();
            for optimize in [true, false] {
                let result = migrate_file(
                    &files.0.join("Wrapper.tla"),
                    None,
                    &MigrateOptions { optimize, ..Default::default() },
                )
                .unwrap();
                let p = spock_types::load("wrapper.spock", &result.code, None).unwrap();
                let report = check(
                    &p,
                    &Options { workers: 1, max_memory_bytes: Some(200000000), ..Options::exact() },
                );
                assert!(report.unchecked.is_empty());
                assert!(
                    matches!(
                        (good, report.outcome),
                        (true, Outcome::Ok) | (false, Outcome::InvariantViolated { .. })
                    ),
                    "{tag} optimize={optimize}\n{}",
                    result.code
                );
            }
        }
        if reverse {
            fs::write(files.0.join("Wrapper.cfg"), format!("{cfg}CONSTANT Tail <- Head\n"))
                .unwrap();
            files.rejects("Tail");
        }
    }
}

fn collection_model(
    tag: &str,
    imports: &str,
    defs: &str,
    predicate: &str,
    config: &str,
) -> Modules {
    let files = Modules::new(tag);
    files.write(
        "Wrapper",
        &format!(
            "---- MODULE Wrapper ----\nEXTENDS Integers{imports}\nVARIABLE x\n{defs}\n\
             Init == x = 0\nNext == x' = x\nInv == x = 0 => ({predicate})\n===="
        ),
    );
    fs::write(
        files.0.join("Wrapper.cfg"),
        format!("INIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n{config}"),
    )
    .unwrap();
    files
}

#[test]
fn collection_arguments_belong_to_the_caller() {
    // TLC 2.19 exits 12: the caller's Tail returns <<99>>, not <<2>>.
    let files = collection_model(
        "caller_tail",
        "",
        "H == INSTANCE Helper\nTail(s) == <<99>>",
        "H!Id(Tail(<<1,2>>)) = <<2>>",
        "",
    );
    files.write(
        "Helper",
        "---- MODULE Helper ----\nEXTENDS Integers, Sequences\nId(a) == a\nHelperVal == Tail(<<1,2>>)\n====",
    );
    for optimize in [true, false] {
        let result = migrate_file(
            &files.0.join("Wrapper.tla"),
            None,
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        let program = spock_types::load("wrapper.spock", &result.code, None).unwrap();
        let report = check(
            &program,
            &Options { workers: 1, max_memory_bytes: Some(200000000), ..Options::exact() },
        );
        assert!(report.unchecked.is_empty());
        assert!(matches!(report.outcome, Outcome::InvariantViolated { .. }), "{}", result.code);
    }
}

#[test]
fn collection_alias_cannot_capture_a_nested_builtin() {
    // TLC 2.19 exits 12: SeqMod uses Sequences!Tail.
    let files =
        collection_model("nested_tail", "", "H == INSTANCE Helper", "H!HelperVal = <<99>>", "");
    files.write("Helper", "---- MODULE Helper ----\nEXTENDS Integers\nS == INSTANCE SeqMod\nTail(s) == <<99>>\nHelperVal == S!SeqVal\n====");
    files.write(
        "SeqMod",
        "---- MODULE SeqMod ----\nEXTENDS Integers, Sequences\nSeqVal == Tail(<<1,2>>)\n====",
    );
    files.rejects("Tail");
}

#[test]
fn collection_override_cannot_capture_a_private_builtin() {
    // TLC 2.19 exits 12 with the declaration and 151 without it.
    for decl in ["CONSTANT Tail(_)", ""] {
        let files = collection_model(
            "override_tail",
            "",
            &format!("{decl}\nH == INSTANCE Helper\nCustom(s) == <<99>>"),
            "H!HelperVal = <<99>>",
            "CONSTANT Tail <- Custom\n",
        );
        files.write("Helper", "---- MODULE Helper ----\nEXTENDS Integers, Sequences\nHelperVal == Tail(<<1,2>>)\n====");
        files.rejects("Tail");
    }
}

#[test]
fn collection_instances_with_distinct_substitutions_cannot_share_a_definition() {
    // TLC 2.19 exits 12: the second instance returns <<2>>.
    let files = collection_model(
        "two_local_tail",
        ", Sequences, H1, H2",
        "",
        r"Val1 = <<1>> /\ Val2 = <<1>>",
        "",
    );
    files
        .write("Sub", "---- MODULE Sub ----\nEXTENDS Integers\nCONSTANT c\nTail(s) == <<c>>\n====");
    for i in [1, 2] {
        files.write(&format!("H{i}"), &format!("---- MODULE H{i} ----\nEXTENDS Integers\nLOCAL INSTANCE Sub WITH c <- {i}\nVal{i} == Tail(<<1,2>>)\n===="));
    }
    files.rejects("Tail");
}

#[test]
fn scope_private_definition_cannot_be_replaced_by_a_parent_definition() {
    // TLC 2.19 reaches 102 (rc 12 for {0,3}, rc 0 for {0,102}).
    let files = Modules::new("private_def");
    files.write("Sub", "---- MODULE Sub ----\nEXTENDS Integers\nCONSTANT c\nLOCAL Helper == 100\nVal == Helper + c\n====");
    fs::write(
        files.0.join("Wrapper.cfg"),
        "INIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n",
    )
    .unwrap();
    for value in [3, 102] {
        files.write("Wrapper", &format!("---- MODULE Wrapper ----\nEXTENDS Integers\nVARIABLE x\nHelper == 1\nINSTANCE Sub WITH c <- 2\nInit == x = 0\nNext == x' = Val\nInv == x \\in {{0, {value}}}\n===="));
        files.rejects("Helper");
    }
}

#[test]
fn scope_private_definition_cannot_be_replaced_by_a_parent_variable() {
    // TLC 2.19 exits 12 on the initial state because Val is 99.
    let files = Modules::new("private_var");
    files.write(
        "Sub",
        "---- MODULE Sub ----\nEXTENDS Integers\nCONSTANT c\nLOCAL v == 99\nVal == v + c\n====",
    );
    files.write("Wrapper", "---- MODULE Wrapper ----\nEXTENDS Integers\nVARIABLE v\nINSTANCE Sub WITH c <- 0\nInit == v = 0\nNext == v' = v\nInv == Val = 0\n====");
    fs::write(
        files.0.join("Wrapper.cfg"),
        "INIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n",
    )
    .unwrap();
    files.rejects("LOCAL v");
}

#[test]
fn scope_plain_instance_keeps_private_bindings_separate() {
    // TLC 2.19 exits 12 even without an explicit WITH substitution.
    let files = collection_model("plain_local", "", "Helper == 1\nINSTANCE Sub", "Val = 1", "");
    files.write(
        "Sub",
        "---- MODULE Sub ----\nEXTENDS Integers\nLOCAL Helper == 100\nVal == Helper\n====",
    );
    files.rejects("Helper");
}

fn check_revision_model(files: &Modules, ok: bool) {
    let result = files.migrate().unwrap();
    let program = spock_types::load("wrapper.spock", &result.code, None).unwrap();
    let report = check(
        &program,
        &Options { workers: 1, max_memory_bytes: Some(200_000_000), ..Options::exact() },
    );
    if ok {
        assert_eq!(report.outcome, Outcome::Ok, "{}", result.code);
        assert_eq!((report.distinct, report.generated), (1, 2));
    } else {
        assert!(matches!(report.outcome, Outcome::InvariantViolated { .. }), "{}", result.code);
    }
}

#[test]
fn revision_let_instance_uses_the_callers_tail() {
    // TLC 2.19 exits 12 in both scopes. Tail returns <<99>>.
    let value = "LET B == INSTANCE Box WITH c <- Tail(<<1,2>>) IN B!Out";
    for (imports, defs, helper, expression) in [
        (
            "",
            "H == INSTANCE Helper\nTail(s) == <<99>>",
            "EXTENDS Integers, Sequences\nHelperVal == Tail(<<1,2>>)",
            value,
        ),
        (
            ", Sequences, Helper",
            "",
            &format!("EXTENDS Integers\nLOCAL Tail(s) == <<99>>\nHelperVal == {value}"),
            "HelperVal",
        ),
    ] {
        let files =
            collection_model("let_tail", imports, defs, &format!("{expression} = <<2>>"), "");
        files.write("Helper", &format!("---- MODULE Helper ----\n{helper}\n===="));
        files.write("Box", "---- MODULE Box ----\nEXTENDS Integers\nCONSTANT c\nOut == c\n====");
        check_revision_model(&files, false);
    }
}

#[test]
fn revision_private_definition_clashes_across_import_paths() {
    // TLC 2.19 exits 12 for each. Flattening used to prove all five.
    for (imports, defs, predicate) in [
        (", Sub", "Helper == 1", "Val = 1"),
        (", Other", "INSTANCE Sub", "Helper = 100"),
        ("", "INSTANCE Sub\nINSTANCE Other", "Val = 1"),
        (", Mid", "Helper == 1", "MidVal = 1"),
        (", Mid", "Helper == 1\nINSTANCE Sub", "MidVal = 1"),
    ] {
        let files = collection_model("paths", imports, defs, predicate, "");
        files.write(
            "Sub",
            "---- MODULE Sub ----\nEXTENDS Integers\nLOCAL Helper == 100\nVal == Helper\n====",
        );
        files.write("Other", "---- MODULE Other ----\nEXTENDS Integers\nHelper == 1\n====");
        files.write(
            "Mid",
            "---- MODULE Mid ----\nEXTENDS Integers\nINSTANCE Sub\nMidVal == Val\n====",
        );
        files.rejects("LOCAL Helper");
    }
}

#[test]
fn revision_private_definition_clashes_with_root_or_inherited_variable() {
    // TLC 2.19 exits 12. Val is 99 and v is 0.
    for (dep, defs, predicate) in
        [("Sub", "VARIABLES x, v", "Val = 0"), ("Other", "VARIABLE x\nINSTANCE Sub", "v = 99")]
    {
        let files = Modules::new("paths_var");
        files.write("Sub", "---- MODULE Sub ----\nEXTENDS Integers\nLOCAL v == 99\nVal == v\n====");
        files.write("Other", "---- MODULE Other ----\nVARIABLE v\n====");
        files.write("Wrapper",&format!("---- MODULE Wrapper ----\nEXTENDS Integers, {dep}\n{defs}\nInit == x = 0 /\\ v = 0\nNext == x' = x /\\ v' = v\nInv == x = 0 => {predicate}\n===="));
        fs::write(files.0.join("Wrapper.cfg"), "INIT Init\nNEXT Next\nINVARIANT Inv\n").unwrap();
        files.rejects("LOCAL v");
    }
}

#[test]
fn revision_private_definitions_clash_between_plain_instances() {
    // TLC 2.19 exits 12. Val1 is 100.
    let files = collection_model(
        "two_plain",
        "",
        "INSTANCE Sub1\nINSTANCE Sub2",
        "Val1 = 200 /\\ Val2 = 200",
        "",
    );
    for i in [1, 2] {
        files.write(&format!("Sub{i}"),&format!("---- MODULE Sub{i} ----\nEXTENDS Integers\nLOCAL Helper == {i}00\nVal{i} == Helper\n===="));
    }
    files.rejects("LOCAL Helper");
}

#[test]
fn revision_private_number_sets_survive_parent_declarations() {
    // TLC 2.19 exits 0, 1 distinct and 2 generated in both cases.
    for (set, value, parent, cfg) in [
        ("Nat", "5", "MySet == {1,2}", ""),
        ("Int", "(-5)", "CONSTANT MySet", "CONSTANT MySet = {1,2}"),
    ] {
        let files = collection_model(
            "private_set",
            "",
            &format!("{parent}\nA == INSTANCE Sub"),
            "A!Val",
            cfg,
        );
        files.write("Sub",&format!("---- MODULE Sub ----\nEXTENDS Integers\nLOCAL MySet == {set}\nVal == {value} \\in MySet\n===="));
        check_revision_model(&files, true);
    }
}

#[test]
fn revision_identical_instances_in_a_diamond_share_the_definition() {
    // TLC 2.19 exits 0, 1 distinct and 2 generated.
    for prefix in ["", "LOCAL "] {
        let files = collection_model("same_with", ", H1, H2", "", "Val1 = 6 /\\ Val2 = 6", "");
        files
            .write("Sub", "---- MODULE Sub ----\nEXTENDS Integers\nCONSTANT c\nFoo == c + 1\n====");
        for i in [1, 2] {
            files.write(&format!("H{i}"),&format!("---- MODULE H{i} ----\nEXTENDS Integers\n{prefix}INSTANCE Sub WITH c <- 5\nVal{i} == Foo\n===="));
        }
        check_revision_model(&files, true);
    }
}

#[test]
fn revision_local_imports_are_internal_to_the_alias() {
    // TLC 2.19 exits 0 for A!MidPub and 150 for the private paths.
    for (leaf, import, path) in [
        ("Pub == 1", "INSTANCE Leaf", "Pub"),
        ("CONSTANT c\nPub == c", "INSTANCE Leaf WITH c <- 1", "Pub"),
        ("Pub == 1", "B == INSTANCE Leaf", "B!Pub"),
    ] {
        for op in ["MidPub", path] {
            let files = collection_model(
                "local_import",
                "",
                "A == INSTANCE Mid",
                &format!("A!{op} = 1"),
                "",
            );
            files.write("Leaf", &format!("---- MODULE Leaf ----\n{leaf}\n===="));
            files.write(
                "Mid",
                &format!("---- MODULE Mid ----\nLOCAL {import}\nMidPub == {path}\n===="),
            );
            if op == "MidPub" {
                check_revision_model(&files, true);
            } else {
                let result = files.migrate().unwrap();
                assert!(result.typecheck_errors.iter().any(|e| e.contains("Pub")), "{result:?}");
            }
        }
    }
}

#[test]
fn revision_public_recursive_declaration_exports_the_local_body() {
    // TLC 2.19 exits 0, 1 distinct and 2 generated. RECURSIVE declares F publicly.
    let files = collection_model("recursive_export", "", "A == INSTANCE Sub", "A!F(3) = 6", "");
    files.write("Sub","---- MODULE Sub ----\nEXTENDS Integers\nRECURSIVE F(_)\nLOCAL F(n) == IF n = 0 THEN 0 ELSE n + F(n - 1)\nPub == F(3)\n====");
    check_revision_model(&files, true);
}

#[test]
fn revision_config_assignments_cannot_replace_generated_names() {
    // TLC 2.19 ignores the value (rc 12), and rejects each override (rc 151).
    for name in ["A_Val", "A_Hidden", "A_B_Val"] {
        for assignment in ["= 99", "<- OverrideOp"] {
            let nested = name == "A_B_Val";
            if nested && assignment == "= 99" {
                continue;
            }
            let files = collection_model(
                "cfg_lhs",
                "",
                "OverrideOp == 99\nA == INSTANCE Mid",
                if nested { "A!B!Val = 99" } else { "A!Val = 99" },
                &format!("CONSTANT {name} {assignment}"),
            );
            files.write("Leaf", "---- MODULE Leaf ----\nVal == 1\n====");
            let body =
                if nested { "B == INSTANCE Leaf" } else { "LOCAL Hidden == 1\nVal == Hidden" };
            files.write("Mid", &format!("---- MODULE Mid ----\n{body}\n===="));
            files.rejects(name);
        }
    }
}

#[test]
fn revision_config_roots_cannot_use_generated_names() {
    // TLC 2.19 exits 151 for every directive.
    let files = Modules::new("cfg_roots");
    files.write("Wrapper", "---- MODULE Wrapper ----\nEXTENDS Integers, TLC\nCONSTANT Nodes\nVARIABLE x\nA == INSTANCE Sub\nInit == x = 0\nNext == x' = x\n====");
    for (directive, name, body, roots) in [
        ("INVARIANT", "Good", "x = 0", "INIT Init NEXT Next"),
        ("INIT", "Start", "x = 0", "NEXT Next"),
        ("NEXT", "Step", "x' = x", "INIT Init"),
        ("PROPERTY", "Prop", "<>(x = 0)", "INIT Init NEXT Next"),
        ("CONSTRAINT", "C", "x = 0", "INIT Init NEXT Next"),
        ("ACTION_CONSTRAINT", "AC", "x' = 0", "INIT Init NEXT Next"),
        ("VIEW", "V", "x", "INIT Init NEXT Next"),
        ("SYMMETRY", "Sym", "Permutations(Nodes)", "INIT Init NEXT Next"),
        ("SPECIFICATION", "Spec", "x = 0 /\\ [][x' = x]_x", ""),
    ] {
        files.write("Sub", &format!("---- MODULE Sub ----\nEXTENDS Integers, TLC\nVARIABLE x\nCONSTANT Nodes\n{name} == {body}\n===="));
        fs::write(
            files.0.join("Wrapper.cfg"),
            format!("CONSTANT Nodes = {{n1,n2}}\n{roots}\n{directive} A_{name}\n"),
        )
        .unwrap();
        files.rejects(&format!("A_{name}"));
    }
}

#[test]
fn revision_generated_names_cannot_be_used_directly_in_source() {
    // TLC 2.19 exits 150 in both cases.
    for name in ["A_Hidden", "A_Pub"] {
        let files =
            collection_model("bare_alias", "", "A == INSTANCE Sub", &format!("{name} = 1"), "");
        files.write("Sub", "---- MODULE Sub ----\nLOCAL Hidden == 1\nPub == Hidden\n====");
        files.rejects(name);
    }
}

#[test]
fn recheck_local_constant_substitutions() {
    // TLC 2.19 rc 0, 1 distinct and 2 generated in all three cases.
    for (imports, defs, inv) in [
        ("", "LOCAL K == 10\nINSTANCE Sub", "Val = 11"),
        ("", "LOCAL K == 10\nINSTANCE Sub WITH K <- 11", "Val = 12"),
        (", H", "", "Val = 11"),
    ] {
        let files = collection_model("bind_constant", imports, defs, inv, "");
        files
            .write("Sub", "---- MODULE Sub ----\nEXTENDS Integers\nCONSTANT K\nVal == K + 1\n====");
        files.write("H", "---- MODULE H ----\nLOCAL K == 10\nINSTANCE Sub\n====");
        check_revision_model(&files, true);
    }
}

#[test]
fn recheck_local_variable_substitutions() {
    // TLC 2.19 rc 0, 1 distinct and 2 generated for both bindings.
    for (defs, inv) in [
        ("LOCAL v == x + 10\nINSTANCE Sub", "Val = 11"),
        ("LOCAL v == 10\nINSTANCE Sub WITH v <- x", "Val = 1"),
    ] {
        let files = collection_model("bind_variable", "", defs, inv, "");
        files
            .write("Sub", "---- MODULE Sub ----\nEXTENDS Integers\nVARIABLE v\nVal == v + 1\n====");
        check_revision_model(&files, true);
    }
}

#[test]
fn recheck_local_variable_is_a_fairness_parameter() {
    // TLC 2.19 rc 0, 3 distinct and 4 generated, Act is disabled.
    let files = Modules::new("bind_fair");
    files.write("Sub", "---- MODULE Sub ----\nEXTENDS Integers\nVARIABLE v\nAct == v < 0 /\\ v' = v + 1\nSProp == WF_v(Act)\n====");
    files.write("Wrapper","---- MODULE Wrapper ----\nEXTENDS Integers\nVARIABLE x\nLOCAL v == x\nINSTANCE Sub\nInit == x = 0\nNext == x' = IF x < 2 THEN x + 1 ELSE x\nInv == x = 0 => (x <= 2)\n====");
    fs::write(
        files.0.join("Wrapper.cfg"),
        "INIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\nPROPERTY SProp\n",
    )
    .unwrap();
    let result = files.migrate().unwrap();
    let program = spock_types::load("wrapper.spock", &result.code, None).unwrap();
    let report = check(
        &program,
        &Options { workers: 1, max_memory_bytes: Some(200_000_000), ..Options::exact() },
    );
    assert_eq!(report.outcome, Outcome::Ok);
    assert_eq!((report.distinct, report.generated), (3, 4));
}

#[test]
fn recheck_set_substitution_ignores_order() {
    // TLC 2.19 rc 0, 1 distinct and 2 generated.
    let files = collection_model("set_order", ", H1, H2", "", "Val1 = Val2", "");
    files.write("Sub", "---- MODULE Sub ----\nCONSTANT s\nVal == s\n====");
    for (i, items) in [(1, "5,2"), (2, "2,5")] {
        files.write(&format!("H{i}"),&format!("---- MODULE H{i} ----\nLOCAL INSTANCE Sub WITH s <- {{{items}}}\nVal{i} == Val\n===="));
    }
    check_revision_model(&files, true);
}

#[test]
fn recheck_mixed_unqualified_instances_cannot_share_different_bindings() {
    // TLC 2.19 rc 12 for EXTENDS and rc 0 for INSTANCE. HVal is 6, Val is 11.
    for (imports, defs, inv) in [
        (", H, Sub", "", "HVal = 11 /\\ Val = 11"),
        (", H", "CONSTANT c\nINSTANCE Sub", "HVal = 6 /\\ Val = 11"),
    ] {
        let files = collection_model("mixed_bindings", imports, defs, inv, "CONSTANT c = 10");
        files
            .write("Sub", "---- MODULE Sub ----\nEXTENDS Integers\nCONSTANT c\nVal == c + 1\n====");
        files.write("H", "---- MODULE H ----\nLOCAL INSTANCE Sub WITH c <- 5\nHVal == Val\n====");
        files.rejects("Sub");
    }
}

#[test]
fn recheck_qualified_number_sets_belong_to_the_instance() {
    // TLC 2.19 rc 12 for negated Nat membership and rc 0 for Int.
    for local in ["", "LOCAL "] {
        for (set, parent, cfg, predicate, ok) in [
            ("Nat", "MySet == {1,2}", "", "~A!InMySet(5)", false),
            ("Int", "CONSTANT MySet", "CONSTANT MySet = {1,2}", "A!InMySet(-5)", true),
        ] {
            let files = collection_model(
                "number_sets",
                "",
                &format!("{parent}\nA == INSTANCE Sub"),
                predicate,
                cfg,
            );
            files.write("Sub",&format!("---- MODULE Sub ----\nEXTENDS Integers\n{local}MySet == {set}\nInMySet(t) == t \\in MySet\n===="));
            check_revision_model(&files, ok);
        }
    }
}

#[test]
fn recheck_let_instance_cannot_expose_generated_names() {
    // TLC 2.19 rc 150, both names are undeclared.
    for name in ["A_Hidden", "A_Val"] {
        let files = collection_model(
            "let_names",
            "",
            "",
            &format!("LET A == INSTANCE Sub IN {name} = 1"),
            "",
        );
        files.write("Sub", "---- MODULE Sub ----\nLOCAL Hidden == 1\nVal == Hidden\n====");
        files.rejects(name);
    }
}

#[test]
fn recheck_root_override_cannot_target_a_generated_name() {
    // TLC 2.19 rc 151, A_Val does not occur in the specification.
    let files = collection_model(
        "root_override",
        "",
        "A == INSTANCE Sub\nOverrideOp == 2",
        "A!Val = 2",
        "CONSTANT A_Val <- [Wrapper] OverrideOp",
    );
    files.write("Sub", "---- MODULE Sub ----\nLOCAL Hidden == 1\nVal == Hidden\n====");
    files.rejects("A_Val");
}

#[test]
fn recheck_alias_arguments_cannot_use_generated_names() {
    // TLC 2.19 rc 150, A_Val is undeclared.
    let files = collection_model(
        "alias_args",
        "",
        "A == INSTANCE Sub\nB(k) == INSTANCE Other WITH c <- k",
        "B(A_Val)!Out = 1",
        "",
    );
    files.write("Sub", "---- MODULE Sub ----\nLOCAL Hidden == 1\nVal == Hidden\n====");
    files.write("Other", "---- MODULE Other ----\nCONSTANT c\nOut == c\n====");
    files.rejects("A_Val");
}

#[test]
fn recheck_direct_qualified_int_membership_is_symbolic() {
    // TLC 2.19 rc 0, 1 distinct and 2 generated.
    let files = collection_model(
        "direct_int",
        "",
        "CONSTANT MySet\nA == INSTANCE Sub",
        r"(-5) \in A!MySet",
        "CONSTANT MySet = {1,2}",
    );
    files.write(
        "Sub",
        "---- MODULE Sub ----\nEXTENDS Integers\nMySet == Int\nInMySet(t) == t \\in MySet\n====",
    );
    check_revision_model(&files, true);
}

#[test]
fn recheck_identity_substitution_requires_a_shared_declaration() {
    // TLC 2.19 rc 75 (undefined c) for separate declarations, rc 0 for Common.
    for shared in [false, true] {
        let files = collection_model(
            "identity",
            ", H, Sub",
            "",
            r"HVal = 11 /\ Val = 11",
            "CONSTANT c = 10",
        );
        let declaration =
            if shared { "EXTENDS Integers, Common" } else { "EXTENDS Integers\nCONSTANT c" };
        files.write("Common", "---- MODULE Common ----\nCONSTANT c\n====");
        files.write("Sub", &format!("---- MODULE Sub ----\n{declaration}\nVal == c + 1\n===="));
        files.write("H",&format!("---- MODULE H ----\n{declaration}\nLOCAL INSTANCE Sub WITH c <- c\nHVal == Val\n===="));
        if shared {
            check_revision_model(&files, true);
        } else {
            files.rejects("Sub");
        }
    }
}

fn nested_import(tag: &str, plain: bool, two_levels: bool, expected: i32) -> Modules {
    let files = Modules::new(tag);
    files.write("Sub", "---- MODULE Sub ----\nEXTENDS Naturals\nCONSTANT c\nVal == c + 1\n====");
    files.write(
        "Mid",
        "---- MODULE Mid ----\nCONSTANT d\nLOCAL INSTANCE Sub WITH c <- d\nMidVal == Val\n====",
    );
    let import = if plain { "\nCONSTANT c\nINSTANCE Sub" } else { ", Sub" };
    let (instance, op) = if two_levels {
        files.write("Mid2", "---- MODULE Mid2 ----\nCONSTANT d2\nINSTANCE Mid WITH d <- d2\nMid2Val == MidVal\n====");
        ("Mid2 WITH d2 <- 5", "Mid2Val")
    } else {
        ("Mid WITH d <- 5", "MidVal")
    };
    files.write("Wrapper", &format!(
        "---- MODULE Wrapper ----\nEXTENDS Naturals{import}\nINSTANCE {instance}\n\
        VARIABLE x\nInit == x = 0\nNext == x' = 0\nInv == (x = 0) => ({op} = {expected} /\\ Val = 11)\n===="
    ));
    fs::write(
        files.0.join("Wrapper.cfg"),
        "INIT Init\nNEXT Next\nINVARIANT Inv\nCONSTANT c = 10\nCHECK_DEADLOCK FALSE\n",
    )
    .unwrap();
    files
}

#[test]
fn nested_with_cannot_hide_an_invariant_violation() {
    // TLC 2.19 rc 12. MidVal is 6 and Val is 11.
    nested_import("nested_pass", false, false, 11).rejects("Val");
}

#[test]
fn nested_with_cannot_create_an_invariant_violation() {
    // TLC 2.19 rc 0, one distinct state and two generated.
    nested_import("nested_violation", false, false, 6).rejects("Val");
}

#[test]
fn nested_with_cannot_capture_a_plain_instance() {
    // TLC 2.19 rc 12. The ordinary INSTANCE supplies only the outer Val.
    nested_import("nested_plain", true, false, 11).rejects("Val");
}

#[test]
fn nested_with_checks_two_levels_of_helpers() {
    // TLC 2.19 rc 12. Mid2Val is still 6.
    nested_import("nested_two", false, true, 11).rejects("Val");
}

#[test]
fn nested_extended_override_cannot_target_a_generated_name() {
    // TLC 2.19 rc 151. A_Val does not occur in the specification.
    let files = collection_model(
        "extended_override",
        ", Base",
        "A == INSTANCE Sub\nOverrideOp == 2",
        "A!Val = 2",
        "CONSTANT A_Val <- [Base] OverrideOp",
    );
    files.write("Base", "---- MODULE Base ----\nX == 1\n====");
    files.write("Sub", "---- MODULE Sub ----\nVal == 1\n====");
    files.rejects("A_Val");
}

#[test]
fn nested_with_reuses_a_shared_extension_with_unchanged_bindings() {
    // TLC 2.19 rc 0, one distinct state and two generated.
    let files = collection_model(
        "common_extension",
        ", Sub",
        "INSTANCE Mid WITH d <- 5",
        r"MidVal = 6 /\ Val = 11",
        "",
    );
    files.write("Sub", "---- MODULE Sub ----\nVal == 11\n====");
    files.write(
        "Mid",
        "---- MODULE Mid ----\nEXTENDS Naturals, Sub\nCONSTANT d\nMidVal == Val - d\n====",
    );
    check_revision_model(&files, true);
}

#[test]
fn nested_with_rejects_a_rebound_inherited_operator() {
    // TLC 2.19 rc 12. HVal(0) uses c = 5 and Val(0) uses c = 10.
    let files = collection_model(
        "rebound_extension",
        ", Sub, H",
        "",
        r"HVal(x) = 10 /\ Val(x) = 10",
        "CONSTANT c = 10",
    );
    files.write("Sub", "---- MODULE Sub ----\nEXTENDS Naturals\nCONSTANT c\nVal(t) == c + t\n====");
    files.write("Mid", "---- MODULE Mid ----\nEXTENDS Sub\nMidVal(t) == Val(t)\n====");
    files.write(
        "H",
        "---- MODULE H ----\nLOCAL INSTANCE Mid WITH c <- 5\nHVal(t) == MidVal(t)\n====",
    );
    files.rejects("Val");
}
