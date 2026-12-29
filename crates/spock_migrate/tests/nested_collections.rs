use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn verify(source: &str, count: u64) {
    for optimize in [true, false] {
        for inv in ["Good", "Bad"] {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {inv}\n");
            let m =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            let p = spock_types::load("nested.spock", &m.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, max_distinct: Some(10), ..Options::exact() });
            assert!(r.unchecked.is_empty());
            if inv == "Good" {
                assert_eq!(r.outcome, Outcome::Ok);
                assert_eq!(r.distinct, count);
            } else {
                assert!(
                    matches!(&r.outcome, Outcome::InvariantViolated { trace, .. } if trace.len() == 2),
                    "{r:?}"
                );
            }
        }
    }
}

#[test]
fn nested_record_updates_type_initially_empty_sets() {
    verify(
        r#"---- MODULE NestedUpdate ----
VARIABLE rec
Empty == [inner |-> [values |-> {}]]
Init == rec = Empty
Next == rec' = [rec EXCEPT !.inner.values = @ \cup {"x"}]
Good == rec.inner.values \subseteq {"x"}
Bad == rec.inner.values = {}
===="#,
        2,
    );
}

#[test]
fn variable_size_batches_contain_empty_single_and_multiple_item_rows() {
    verify(
        r#"---- MODULE Batches ----
EXTENDS Sequences, Naturals
VARIABLE flag
Rows(b) == CASE b = 0 -> << <<>>, <<"ok">> >>
             [] b = 1 -> << <<>>, <<"ok">>, <<"z">> >>
             [] b = 2 -> << <<>>, <<"x", "y">>, <<"z">>, <<>> >>
             [] OTHER -> <<>>
Init == flag = 0
Next == flag' = IF flag = 0 THEN 2 ELSE 0
Good == /\ Len(Rows(flag)[1]) = 0
        /\ Len(Rows(flag)) = IF flag = 2 THEN 4 ELSE 2
        /\ IF flag = 2 THEN Rows(flag)[2][2] = "y" ELSE Rows(flag)[2][1] = "ok"
Bad == Len(Rows(flag)[2]) = 1
===="#,
        2,
    );
}
