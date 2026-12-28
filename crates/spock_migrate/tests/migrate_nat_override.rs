//! A configured Nat override defines a set, not the storage type of all matching records.
use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

const MODEL: &str = r"---- MODULE Bounds ----
EXTENDS Integers
VARIABLE r
Small == 0..5
Row == [n : Nat]
Init == r = [n |-> 0]
Next == r.n < 8 /\ r' = [r EXCEPT !.n = @ + 1]
TypeOK == r \in Row
Inv == r.n <= 8
====";

fn verify(source: &str, invariant: &str, override_nat: bool, counts: (u64, u64), fails: bool) {
    let constants = if override_nat { "CONSTANT Nat <- Small\n" } else { "" };
    let cfg =
        format!("{constants}INIT Init\nNEXT Next\nINVARIANT {invariant}\nCHECK_DEADLOCK FALSE\n");
    for optimize in [true, false] {
        let r = migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(r.typecheck_errors.is_empty(), "{:?}\n{}", r.typecheck_errors, r.code);
        let program = spock_types::load("bounds.spock", &r.code, None).unwrap();
        let report = check(&program, &Options { workers: 1, ..Options::exact() });
        assert!(report.unchecked.is_empty());
        if fails {
            assert!(
                matches!(report.outcome, Outcome::InvariantViolated { .. }),
                "{:?}",
                report.outcome
            );
        } else {
            assert_eq!(report.outcome, Outcome::Ok, "{invariant}, optimize={optimize}");
        }
        assert_eq!((report.distinct, report.generated), counts);
    }
}

#[test]
fn unchecked_membership_does_not_limit_record_values() {
    verify(MODEL, "Inv", true, (9, 9), false);
    verify(MODEL, "Inv", false, (9, 9), false);
}

#[test]
fn checked_membership_keeps_both_override_bounds() {
    verify(MODEL, "TypeOK", true, (7, 7), true);
    verify(&MODEL.replace("0..5", "2..5"), "TypeOK", true, (1, 1), true);
}

#[test]
fn a_checked_record_does_not_restrict_its_unchecked_sibling() {
    let shared = MODEL
        .replace("VARIABLE r", "VARIABLES r, s")
        .replace("Init ==", r"Init == s = [n |-> 0] /\")
        .replace("Next ==", r"Next == UNCHANGED s /\")
        .replace("TypeOK == r", "TypeOK == s");
    verify(&shared, "TypeOK", true, (9, 9), false);
    let bad = shared.replace("UNCHANGED s", "s' = [n |-> s.n + 1]");
    verify(&bad, "TypeOK", true, (7, 7), true);
}

#[test]
fn the_override_still_enumerates_exactly_six_records() {
    let source = MODEL
        .replace("r = [n |-> 0]", r"r \in Row")
        .replace(r"r.n < 8 /\ r' = [r EXCEPT !.n = @ + 1]", "UNCHANGED r");
    verify(&source, "TypeOK", true, (6, 12), false);
}

#[test]
fn named_domain_alias_preserves_the_membership_check() {
    let source = MODEL.replace("Row == [n : Nat]", "Natural == Nat\nRow == [n : Natural]");
    verify(&source, "Inv", true, (9, 9), false);
    verify(&source, "TypeOK", true, (7, 7), true);
}
