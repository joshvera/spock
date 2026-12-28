//! Option has one absent value. Distinct TLA+ model values must stay distinguishable.
use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

const MODEL: &str = r"---- MODULE Sentinels ----
EXTENDS FiniteSets, Integers
CONSTANTS Vals, None, NoValue
VARIABLES x, y
Init == x = None /\ y = NoValue
Next == UNCHANGED <<x,y>>
TypeOK == x \in Vals \cup {None, NoValue} /\ y \in Vals \cup {None, NoValue}
Inv == x = y
====";

const CFG: &str = "CONSTANTS Vals = {a,b}\nNoValue = NoValue\nNone = None\nINIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";

#[test]
fn distinct_absences_cannot_mask_an_invariant_violation() {
    for model in [
        MODEL.to_owned(),
        MODEL
            .replace("UNCHANGED <<x,y>>", r"x' = y /\ y' = x")
            .replace("Inv == x = y", "Inv == x = None"),
        MODEL.replacen("{None, NoValue}", "{None}", 1).replace("{None, NoValue}", "{NoValue}"),
    ] {
        for optimize in [true, false] {
            let r =
                migrate_str(&model, Some(CFG), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(
                r.typecheck_errors.iter().any(|e| e.contains("sentinels")
                    && e.contains("None")
                    && e.contains("NoValue")),
                "{:?}\n{}",
                r.typecheck_errors,
                r.code
            );
            assert!(spock_types::load("sentinels.spock", &r.code, None).is_err());
        }
    }
}

#[test]
fn an_unused_declaration_does_not_prevent_a_single_absence() {
    let model = MODEL
        .replace("x = None", r"x \in Vals \cup {NoValue}")
        .replace("{None, NoValue}", "{NoValue}")
        .replace("Inv == x = y", r"Inv == x # y \/ x = NoValue");
    for optimize in [true, false] {
        let r = migrate_str(&model, Some(CFG), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(r.typecheck_errors.is_empty(), "{:?}", r.typecheck_errors);
        let program = spock_types::load("sentinels.spock", &r.code, None).unwrap();
        let report = check(
            &program,
            &Options { workers: 1, max_memory_bytes: Some(200000000), ..Options::exact() },
        );
        assert_eq!(report.outcome, Outcome::Ok);
        assert!(report.unchecked.is_empty());
        assert_eq!((report.distinct, report.generated), (3, 6));
    }
}
