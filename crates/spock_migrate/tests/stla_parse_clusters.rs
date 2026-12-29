//! Regressions for sTLA+ import clusters owned by the parser / higher-order inliner.

use std::sync::atomic::{AtomicUsize, Ordering};

use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_file, migrate_str};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_spec_dir(tag: &str) -> std::path::PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "spock-stla-parse-{tag}-{}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn check_clean(code: &str, name: &str) {
    let program = spock_types::load(name, code, None)
        .unwrap_or_else(|diags| panic!("load failed for {name}: {diags:?}\n{code}"));
    let report = check(&program, &Options { workers: 1, ..Options::exact() });
    assert_eq!(report.outcome, Outcome::Ok, "{:?}\n{code}", report.outcome);
}

#[test]
fn let_bound_aliased_instance_expands_and_preserves_scope() {
    let dir = temp_spec_dir("let-inst");
    std::fs::write(
        dir.join("ModA.tla"),
        r#"
---- MODULE ModA ----
EXTENDS Naturals
VARIABLE x
xplus1 == x + 1
Double(n) == xplus1 + n
UnusedAction == x' = x + 1
====
"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("ModB.tla"),
        r#"
---- MODULE ModB ----
EXTENDS Naturals
VARIABLE x
xplus1 == x + 10
====
"#,
    )
    .unwrap();
    let main_path = dir.join("Test59.tla");
    std::fs::write(
        &main_path,
        r#"
---- MODULE Test59 ----
EXTENDS Naturals
VARIABLE s
WithCapture(a) ==
    LET M == INSTANCE ModA WITH x <- a
        y == M!xplus1
    IN y + M!Double(2)
ImplicitCapture ==
    LET x == 4
        M == INSTANCE ModA
    IN M!xplus1
ParamInst ==
    LET M(v) == INSTANCE ModA WITH x <- v
    IN M(3)!xplus1
Shadowed ==
    LET M == INSTANCE ModA WITH x <- 1
    IN M!xplus1 + (LET M == INSTANCE ModB WITH x <- 1 IN M!xplus1)
Init == s = 0
Next == s' = s
Inv == /\ WithCapture(5) = 14
       /\ ImplicitCapture = 5
       /\ ParamInst = 4
       /\ Shadowed = 13
====
"#,
    )
    .unwrap();
    let cfg_path = dir.join("Test59.cfg");
    std::fs::write(&cfg_path, "INIT Init\nNEXT Next\nINVARIANT Inv\n").unwrap();

    let res = migrate_file(&main_path, Some(&cfg_path), &MigrateOptions::default())
        .unwrap_or_else(|e| panic!("migrate_file failed: {e}"));
    let _ = std::fs::remove_dir_all(&dir);

    assert!(res.typecheck_errors.is_empty(), "{:?}\n{}", res.typecheck_errors, res.code);
    assert!(!res.code.contains("unresolved module reference"), "{}", res.code);
    assert!(!res.code.contains("!instance!"), "{}", res.code);
    check_clean(&res.code, "test59.spock");
}

#[test]
fn unexpanded_let_instance_in_migrate_str_reports_unresolved_ref() {
    let tla = r#"
---- MODULE UnresolvedLetInst ----
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == x' = x
Inv == LET M == INSTANCE MissingMod IN M!xplus1 = 1
====
"#;
    let res = migrate_str(tla, Some("INIT Init\nNEXT Next\nINVARIANT Inv\n"), &MigrateOptions::default())
        .unwrap();
    assert!(
        res.typecheck_errors.iter().any(|e| e.contains("M!xplus1")),
        "{:?}\n{}",
        res.typecheck_errors,
        res.code
    );
    assert!(!res.code.contains("!instance!"), "{}", res.code);
}
