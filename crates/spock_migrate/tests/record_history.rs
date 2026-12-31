use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn verify(src: &str, cfg: &str, count: u64) {
    for optimize in [false, true] {
        let migrated =
            migrate_str(src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
        assert!(
            migrated.typecheck_errors.is_empty() && migrated.diagnostics.is_empty(),
            "{:?}\n{}",
            migrated.typecheck_errors,
            migrated.code
        );
        let program = spock_types::load("records.spock", &migrated.code, None).unwrap();
        let report = check(&program, &Options::exact());
        assert_eq!(report.outcome, Outcome::Ok, "{:?}\n{}", report.outcome, migrated.code);
        assert_eq!(report.distinct, count);
        assert!(report.unchecked.is_empty());
    }
}

#[test]
fn appended_events_have_their_own_domains() {
    let src = r#"---- MODULE History ----
EXTENDS Integers, Sequences
CONSTANTS Request, Response
VARIABLE history
Init == history = <<>>
Ask == history' = Append(history,[type |-> Request, tx |-> 1])
Reply == history' = Append(history,[type |-> Response, tx_id |-> <<1,2>>])
Next == Len(history) < 2 /\ (Ask \/ Reply)
Inv == \A i \in DOMAIN history:
    /\ ("tx" \in DOMAIN history[i]) = (history[i].type = Request)
    /\ ("tx_id" \in DOMAIN history[i]) = (history[i].type = Response)
    /\ history[i].type = Response => history[i].tx_id # history[i]
===="#;
    let cfg = "CONSTANTS Request = Request Response = Response\nINIT Init NEXT Next INVARIANT Inv CHECK_DEADLOCK FALSE";
    verify(src, cfg, 7);

    // A request has no tx_id. A static inequality must still demand that
    // projection if the guard is removed.
    let unguarded = src.replace("history[i].type = Response => ", "");
    for optimize in [false, true] {
        let migrated =
            migrate_str(&unguarded, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
        assert!(migrated.typecheck_errors.is_empty(), "{:?}", migrated.typecheck_errors);
        let program = spock_types::load("missing.spock", &migrated.code, None).unwrap();
        let report = check(&program, &Options::exact());
        assert!(
            matches!(report.outcome, Outcome::Error { .. }),
            "{:?}\n{}",
            report.outcome,
            migrated.code
        );
    }
}

#[test]
fn append_to_an_indexed_sequence_preserves_both_shapes() {
    let src = r#"---- MODULE Branches ----
EXTENDS Integers, Sequences
VARIABLE branches
Init == branches = <<<<>>>>
Put == branches' = [branches EXCEPT ![1] = Append(@,[view |-> 1, tx |-> 2])]
Other == branches' = [branches EXCEPT ![1] = Append(@,[view |-> 2])]
Next == Len(branches[1]) < 2 /\ (Put \/ Other)
Inv == \A i \in DOMAIN branches[1]:
    ("tx" \in DOMAIN branches[1][i]) = (branches[1][i].view = 1)
===="#;
    verify(src, "INIT Init NEXT Next INVARIANT Inv CHECK_DEADLOCK FALSE", 7);
}
