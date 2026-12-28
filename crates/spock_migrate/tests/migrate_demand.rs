//! LET operators in a conjunct must only demand CHOOSE on a taken path.
use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

const SOURCE: &str = r"---- MODULE Demand ----
EXTENDS Integers
VARIABLES x, y
Init == x = 0 /\ y = 0
Pick(S) == LET chosen == CHOOSE n \in S : TRUE
               plus == chosen + 1
           IN x' = RHS
Next == /\ Pick(DOM)
        /\ y' = y
Inv == x = 0
====
";
const CFG: &str = "INIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";

fn verify(rhs: &str, domain: &str, error: bool) {
    verify_source(SOURCE, rhs, domain, error);
}

fn verify_source(template: &str, rhs: &str, domain: &str, error: bool) {
    let source = template.replace("RHS", rhs).replace("DOM", domain);
    for optimize in [true, false] {
        let r = migrate_str(&source, Some(CFG), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(r.typecheck_errors.is_empty(), "{:?}\n{}", r.typecheck_errors, r.code);
        let p = spock_types::load("demand.spock", &r.code, None).unwrap();
        let report = check(
            &p,
            &Options { workers: 1, max_memory_bytes: Some(256 * 1024 * 1024), ..Options::exact() },
        );
        assert!(report.unchecked.is_empty());
        if error {
            assert!(matches!(report.outcome, Outcome::Error { .. }), "{}", r.code);
        } else {
            assert_eq!(report.outcome, Outcome::Ok, "{rhs}\n{}", r.code);
            assert_eq!((report.distinct, report.generated), (1, 2));
        }
    }
}

#[test]
fn choice_case() {
    verify("CASE S = {} -> 0 [] OTHER -> plus", "1..0", false);
}

#[test]
fn choice_use() {
    verify("plus", "1..0", true);
}

#[test]
fn choice_unused() {
    verify("0", "1..0", false);
}

#[test]
fn choice_repeat() {
    verify("plus - chosen - 1", "1..3", false);
}

#[test]
fn choice_guard() {
    verify("IF S = {} THEN 0 ELSE chosen", "1..0", false);
}

#[test]
fn unused_choice_inside_case_is_not_evaluated() {
    let template = SOURCE
        .replace(r"CHOOSE n \in S : TRUE", r"CASE TRUE -> (CHOOSE n \in S : TRUE) [] OTHER -> 0");
    verify_source(&template, "0", "1..0", false);
}
