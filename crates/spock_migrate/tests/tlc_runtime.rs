use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn runtime_values_and_infinite_domains_are_not_constants() {
    for (rhs, reason) in [
        ("RandomElement(0..1)", "RandomElement"),
        ("TLCGet(1)", "TLCGet"),
        (r#"TLCGet("config").depth"#, "TLCGet"),
        ("IF TLCSet(0,1) THEN 1 ELSE 0", "TLCSet"),
        ("CHOOSE i \\in Nat : i > 10", "Nat"),
    ] {
        let src = format!(
            r#"
---- MODULE Independent ----
EXTENDS Integers, TLC
VARIABLES x, y
Init == x = 0 /\ y = 0
Next == x' = {rhs} /\ y' = {rhs}
Together == x = y
====
"#
        );
        for optimize in [true, false] {
            let opts = MigrateOptions { optimize, ..Default::default() };
            let result =
                migrate_str(&src, Some("INIT Init\nNEXT Next\nINVARIANT Together\n"), &opts)
                    .unwrap();
            assert!(
                result.typecheck_errors.iter().any(|e| e.contains(reason)),
                "{rhs}: {:?}\n{}",
                result.typecheck_errors,
                result.code
            );
            assert!(spock_types::load("independent.spock", &result.code, None).is_err());
        }
    }
}
