//! Regressions for sTLA+ import clusters owned by the emitter.

use spock_migrate::{MigrateOptions, migrate_file, migrate_str};

fn typechecks(tla: &str, cfg: &str) -> String {
    let migrated = migrate_str(tla, Some(cfg), &MigrateOptions::default())
        .unwrap_or_else(|err| panic!("migrate failed: {err}"));
    assert!(
        migrated.typecheck_errors.is_empty(),
        "{:?}\n{}",
        migrated.typecheck_errors,
        migrated.code
    );
    assert!(!migrated.code.is_empty());
    migrated.code
}

#[test]
fn action_implication_is_not_called_as_a_value() {
    let code = typechecks(
        r#"
---- MODULE ImpAction ----
EXTENDS Naturals
VARIABLES x, y
Bump == x' = x + 1 /\ UNCHANGED y
Step == (x < 3 => Bump) /\ y' = y + 1 /\ UNCHANGED x
Init == x = 0 /\ y = 0
Next == Step \/ \E n \in {1, 2} : (x < n => Bump) /\ y' = n /\ UNCHANGED x
====
"#,
        "INIT Init\nNEXT Next\nCHECK_DEADLOCK FALSE\n",
    );
    assert!(code.contains("if "), "{code}");
    assert!(!code.contains("==> self.bump"), "{code}");
}

#[test]
fn to_string_and_random_subset_are_bound() {
    let code = typechecks(
        r#"
---- MODULE Printed ----
EXTENDS TLC, Naturals, FiniteSets
CONSTANTS N, K
VARIABLE x
Init == x = 0 /\ Print(ToString(Cardinality(N)) \o ToString(K), TRUE)
Next == x' = x + 1 /\ UNCHANGED <<>>
Inv == Print(ToString(x), TRUE) /\ Cardinality(RandomSubset(K, N)) = K
====
"#,
        "CONSTANTS N = {a, b, c}\nK = 2\nINIT Init\nNEXT Next\nINVARIANT Inv\n",
    );
    assert!(code.contains("_shown"), "{code}");
    assert!(code.contains(".subsets()"), "{code}");
    assert!(!code.contains("to_string("), "{code}");
    assert!(!code.contains("random_subset("), "{code}");
}

#[test]
fn pick_successor_constraint_is_the_pure_definition() {
    let code = typechecks(
        r#"
---- MODULE Pick ----
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == x' = x + 1
NoDead == PickSuccessor(x' # 2)
====
"#,
        "INIT Init\nNEXT Next\nACTION_CONSTRAINT NoDead\n",
    );
    assert!(code.contains("_pick_successor"), "{code}");
    assert!(!code.contains("pick_successor("), "{code}");
}

#[test]
fn parameterized_instance_argument_keeps_arithmetic() {
    let dir = std::env::temp_dir().join(format!("spock-inst-arg-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("Rec.tla");
    std::fs::write(
        &src,
        r#"
---- MODULE Rec ----
EXTENDS Naturals
RECURSIVE g(_)
foo(n) == INSTANCE RecA WITH A <- g, b <- n
g(n) == IF n = 0 THEN 1 ELSE n * foo(n-1)!h
====
"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("RecA.tla"),
        r#"
---- MODULE RecA ----
CONSTANT A(_), b
h == A(b)
====
"#,
    )
    .unwrap();
    let migrated = migrate_file(&src, None, &MigrateOptions::default()).unwrap();
    assert!(
        migrated.typecheck_errors.is_empty(),
        "{:?}\n{}",
        migrated.typecheck_errors,
        migrated.code
    );
    assert!(migrated.code.contains("n - 1"), "{}", migrated.code);
    assert!(!migrated.code.contains("n_1"), "{}", migrated.code);
}

#[test]
fn enabled_through_instance_is_emitted_as_invariant() {
    let dir = std::env::temp_dir().join(format!("spock-inst-enabled-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("Inv.tla");
    std::fs::write(
        &src,
        r#"
---- MODULE Inv ----
EXTENDS Naturals
VARIABLE x
I == INSTANCE InvA WITH u <- x, v <- x
Init == x = 1
Next == x' = x + 1
Invariant0 == I!B(Next)
Invariant1 == I!C
====
"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("InvA.tla"),
        r#"
---- MODULE InvA ----
EXTENDS Naturals
VARIABLES u, v
A == u' = u /\ v' = v + 1
B(d) == ENABLED d
C == B(A)
====
"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("Inv.cfg"),
        "SPECIFICATION Spec\nINVARIANT Invariant0 Invariant1\n",
    )
    .unwrap();
    // Spec is not defined; use INIT/NEXT so the invariants are the roots.
    std::fs::write(dir.join("Inv.cfg"), "INIT Init\nNEXT Next\nINVARIANT Invariant0 Invariant1\n")
        .unwrap();
    let migrated = migrate_file(&src, None, &MigrateOptions::default()).unwrap();
    assert!(
        migrated.typecheck_errors.is_empty(),
        "{:?}\n{}",
        migrated.typecheck_errors,
        migrated.code
    );
    assert!(migrated.code.contains("fn invariant0"), "{}", migrated.code);
    assert!(migrated.code.contains("fn invariant1"), "{}", migrated.code);
    assert!(!migrated.code.contains("_unresolved_tla_expression"), "{}", migrated.code);
}
