//! A missing field fails only if evaluation reaches the projection.
use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

const CFG: &str = "INIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";
const SOURCE: &str = r#"---- MODULE Lookup ----
EXTENDS Integers
VARIABLE x
Msg == [type : {"a"}, FIELD] \cup [type : {"b"}, s : {"q"}]
Init == x = 0
Next == NEXT_BODY
Inv == INV_BODY
====
"#;

fn verify(next: &str, inv: &str, error: bool) {
    let source = SOURCE
        .replace("FIELD", if inv.contains("bag") { "bag : {{1}}" } else { "n : {x+1}" })
        .replace("NEXT_BODY", next)
        .replace("INV_BODY", inv);
    for optimize in [true, false] {
        let result =
            migrate_str(&source, Some(CFG), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
        assert!(
            result.typecheck_errors.is_empty(),
            "{source}\n{:?}\n{}",
            result.typecheck_errors,
            result.code
        );
        let program = spock_types::load("lookup.spock", &result.code, None).unwrap();
        let r = check(&program, &Options { workers: 1, ..Options::exact() });
        assert!(r.unchecked.is_empty());
        if error {
            assert!(
                matches!(r.outcome, Outcome::Error { .. }),
                "{source}\n{:?}\n{}",
                r.outcome,
                result.code
            );
        } else {
            assert_eq!(r.outcome, Outcome::Ok, "{source}\n{}", result.code);
            assert_eq!((r.distinct, r.generated), (1, 2));
        }
    }
}

#[test]
fn missing_integer_in_an_invariant_fails() {
    verify("UNCHANGED x", r"\A m \in Msg : m.n >= 0", true);
}

#[test]
fn missing_integer_in_a_guard_fails() {
    verify(r"\E m \in Msg : m.n = 0 /\ x' = 1", "TRUE", true);
}

#[test]
fn skipped_fields_are_not_evaluated() {
    verify("UNCHANGED x", r#"\A m \in Msg : m.type = "a" => m.n = 1"#, false);
    verify("UNCHANGED x", r"\A m \in Msg : TRUE \/ m.n = 0", false);
    verify("UNCHANGED x", r"\A m \in Msg : ~(FALSE /\ m.n = 0)", false);
}

#[test]
fn set_field_in_case_is_lazy() {
    verify(
        "UNCHANGED x",
        r#"\A m \in Msg : CASE m.type = "a" -> m.bag = {1} [] OTHER -> TRUE"#,
        false,
    );
    verify("UNCHANGED x", r"\A m \in Msg : m.bag # {2}", true);
}
