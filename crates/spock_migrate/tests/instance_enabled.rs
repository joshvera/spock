use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_file};

#[test]
fn sharing_a_current_variable_does_not_unify_enabled_witnesses() {
    let dir = std::env::temp_dir().join(format!("spock-shared-witness-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("Outer.tla");
    std::fs::write(
        &src,
        r"---- MODULE Outer ----
EXTENDS Naturals
VARIABLE x
Init == x = 1
Next == UNCHANGED x
H == INSTANCE Inner WITH a <- x, b <- x
P == H!Test
====
",
    )
    .unwrap();
    std::fs::write(
        dir.join("Outer.cfg"),
        "INIT Init\nNEXT Next\nINVARIANT P\nCHECK_DEADLOCK FALSE\n",
    )
    .unwrap();
    for (action, expect) in [
        (r"a' = a + 1 /\ b' = 0", true),
        (r"a' = a + 1 /\ UNCHANGED b", true),
        (r"a' = a + 1 /\ UNCHANGED <<b>>", true),
        (r"B(a + 1) /\ b' = 0", true),
        (r"a' = a + 1 /\ a' = 0", false),
        (r"a' = a + 1 /\ b' = a' /\ b' = 0", false),
    ] {
        std::fs::write(dir.join("Inner.tla"),format!("---- MODULE Inner ----\nEXTENDS Naturals\nVARIABLES a, b\nB(arg) == a' = arg\nA == {action}\nTest == ENABLED A\n====\n")).unwrap();
        let m = migrate_file(&src, None, &MigrateOptions::default()).unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        let p = spock_types::load("instance.spock", &m.code, None).unwrap();
        let r = check(&p, &Options::exact());
        assert!(r.unchecked.is_empty());
        if expect {
            assert_eq!(r.outcome, Outcome::Ok, "{}", m.code);
        } else {
            assert!(
                matches!(r.outcome, Outcome::InvariantViolated { .. }),
                "{:?}\n{}",
                r.outcome,
                m.code
            );
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}
