use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

const SOURCE: &str = r#"---- MODULE M ----
EXTENDS Integers
VARIABLE m
Init == m = [type |-> "A", v |-> 0]
Next == \/ (m.type = "A" /\ m.v = 0 /\ m' = [m EXCEPT !.v = 1, !.v = @ + 1])
        \/ m' = [type |-> "B", w |-> 0]
Inv == m.type = "A" => m.v \in {0, 1}
===="#;
const CFG: &str = "INIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";

#[test]
fn tagged_writes_cannot_lose_the_previous_value() {
    // TLC 2.19 rc 12 for {0,1}, rc 0 for {0,2}. The second write sees 1.
    for optimize in [true, false] {
        for allowed in ["{0, 1}", "{0, 2}"] {
            for updates in ["!.v = 1,", r#"!.type = "B", !.type = "A", !.v = 1,"#] {
                let src = SOURCE.replace("{0, 1}", allowed).replace("!.v = 1,", updates);
                let out = migrate_str(
                    &src,
                    Some(CFG),
                    &MigrateOptions { optimize, ..Default::default() },
                )
                .unwrap();
                if updates == "!.v = 1," {
                    assert!(out.typecheck_errors.is_empty(), "{:?}", out.typecheck_errors);
                    let p = spock_types::load("m.spock", &out.code, None).unwrap();
                    let r = check(&p, &Options { workers: 1, ..Options::exact() });
                    assert!(r.unchecked.is_empty());
                    let expected = if allowed == "{0, 1}" { (12, 2, 2) } else { (0, 3, 5) };
                    assert_eq!((r.outcome.exit_code(), r.distinct, r.generated), expected);
                    continue;
                }
                assert!(
                    out.typecheck_errors.iter().any(|e| e.contains("repeated tagged EXCEPT field")),
                    "{:?}\n{}",
                    out.typecheck_errors,
                    out.code
                );
            }
        }
    }
}

#[test]
fn one_tagged_write_still_runs() {
    // TLC 2.19 rc 0, 3 distinct and 5 generated.
    for optimize in [true, false] {
        let out = migrate_str(
            &SOURCE.replace("!.v = 1, ", ""),
            Some(CFG),
            &MigrateOptions { optimize, ..Default::default() },
        )
        .unwrap();
        assert!(out.typecheck_errors.is_empty(), "{:?}", out.typecheck_errors);
        let p = spock_types::load("m.spock", &out.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(matches!(r.outcome, Outcome::Ok));
        assert_eq!((r.distinct, r.generated), (3, 5));
    }
}
