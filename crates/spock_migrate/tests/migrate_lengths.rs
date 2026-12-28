use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

const MODEL: &str = r"---- MODULE Lengths ----
EXTENDS Naturals, Sequences, FiniteSets, TLC
VARIABLE x
Init == x = 0
Next == x' = 1 - x
Inv == x = 0 \/ (PRED)
====";
const CFG: &str = "INIT Init\nNEXT Next\nINVARIANT Inv\n";

fn outcome(model: &str, optimize: bool) -> Result<Outcome, Vec<String>> {
    let r =
        migrate_str(model, Some(CFG), &MigrateOptions { optimize, ..Default::default() }).unwrap();
    if !r.typecheck_errors.is_empty() {
        return Err(r.typecheck_errors);
    }
    let program = spock_types::load("lengths.spock", &r.code, None).unwrap();
    let report = check(
        &program,
        &Options { workers: 1, max_memory_bytes: Some(200000000), ..Options::exact() },
    );
    assert!(report.unchecked.is_empty());
    Ok(report.outcome)
}

#[test]
fn map_size_cannot_stand_in_for_sequence_length_or_set_size() {
    let mut wrong = Vec::new();
    for pred in [
        r"LET z == [i \in {1,3} |-> i] IN Len(z) = 2",
        r"LET z == [i \in {1,3} |-> i] IN Cardinality(z) = 2",
        r"Len(IF x = 1 THEN [i \in {1,3} |-> i] ELSE [i \in {1,2} |-> i]) = 2",
        r"Len(CASE x = 1 -> [i \in {1,3} |-> i] [] OTHER -> [i \in {1,2} |-> i]) = 2",
        r"Len(CHOOSE z \in {[i \in {1,3} |-> i]} : TRUE) = 2",
        r"Len([j \in {1} |-> [i \in {1,3} |-> i]][1]) = 2",
    ] {
        for optimize in [true, false] {
            if let Ok(result) = outcome(&MODEL.replace("PRED", pred), optimize)
                && !matches!(result, Outcome::Error { .. })
            {
                wrong.push((pred, optimize, result));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn valid_indirect_lengths_still_check() {
    for pred in
        [r"LET z == [i \in 1..2 |-> i] IN Len(z) = 2", "LET z == {1,3} IN Cardinality(z) = 2"]
    {
        for optimize in [true, false] {
            assert_eq!(outcome(&MODEL.replace("PRED", pred), optimize).unwrap(), Outcome::Ok);
        }
    }
}

#[test]
fn unused_action_length_does_not_demand_the_map_domain() {
    let model = MODEL
        .replace("PRED", "TRUE")
        .replace("Next == ", r"Next == LET z == Len([i \in {1,3} |-> i]) IN ");
    for optimize in [true, false] {
        assert_eq!(outcome(&model, optimize).unwrap(), Outcome::Ok);
    }
}
