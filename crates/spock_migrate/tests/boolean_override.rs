use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

const SOURCE: &str = r"---- MODULE Toggle ----
CONSTANT Flag
VARIABLE b
Init == b = Flag
Next == UNCHANGED b
Enabled == b
====";

#[test]
fn nullary_boolean_overrides_keep_both_truth_values() {
    for optimize in [true, false] {
        for flag in ["TRUE", "FALSE"] {
            let cfg = format!("CONSTANT Flag <- {flag}\nINIT Init NEXT Next INVARIANT Enabled");
            let m =
                migrate_str(SOURCE, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty());
            let program = spock_types::load("toggle.spock", &m.code, None).unwrap();
            let r = check(&program, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            match r.outcome {
                Outcome::Ok if flag == "TRUE" => assert_eq!(r.distinct, 1),
                Outcome::InvariantViolated { trace, .. } if flag == "FALSE" => {
                    assert_eq!(trace.len(), 1)
                }
                other => panic!("{other:?}"),
            }
        }
    }
}

#[test]
fn boolean_override_requires_a_declared_value_constant() {
    let cfg = "CONSTANT Flag <- FALSE\nINIT Init NEXT Next";
    for decl in ["CONSTANT Flag(_)", ""] {
        let src = SOURCE.replace("CONSTANT Flag", decl).replace("b = Flag", "b = TRUE");
        assert!(migrate_str(&src, Some(cfg), &MigrateOptions::default()).is_err());
    }
}

#[test]
fn boolean_override_does_not_hide_a_chain() {
    let src = SOURCE.replace("CONSTANT Flag", "CONSTANTS Flag, Other");
    for assignments in ["Flag <- FALSE Other <- Flag", "Other <- Flag Flag <- FALSE"] {
        let cfg = format!("CONSTANTS {assignments}\nINIT Init NEXT Next");
        let err = migrate_str(&src, Some(&cfg), &MigrateOptions::default()).err().unwrap();
        assert!(err.contains("chained overrides"), "{err}");
    }
}
