use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn verify(source: &str, inv: &str, expected: fn(&Outcome) -> bool, count: u64) {
    for optimize in [true, false] {
        let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {inv}\n");
        let m = migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        assert!(m.diagnostics.is_empty(), "{:?}\n{}", m.diagnostics, m.code);
        let p = spock_types::load("replay.spock", &m.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, max_distinct: Some(25), ..Options::exact() });
        assert!(r.unchecked.is_empty());
        assert!(expected(&r.outcome), "{r:?}\n{}", m.code);
        assert_eq!(r.distinct, count);
    }
}

#[test]
fn bounded_sequences_in_record_products_preserve_both_lengths() {
    let source = r#"---- MODULE Rows ----
EXTENDS Naturals, Sequences
VARIABLE x
Alphabet == {"a","b"}
Rows(n) == UNION { [1..i -> Alphabet] : i \in 0..n }
Empty == [payload |-> << <<>>, <<>> >>]
Valid(r) == Len(r.payload[1]) + Len(r.payload[2]) <= 2
Init == x \in {r \in [payload : Rows(1) \X Rows(1)] : Valid(r)}
Next == UNCHANGED x
Good == Valid(x)
Bad == x # Empty
===="#;
    verify(source, "Good", |o| matches!(o, Outcome::Ok), 9);
    verify(
        source,
        "Bad",
        |o| matches!(o,Outcome::InvariantViolated{trace,..} if trace.len()==1),
        1,
    );
}

#[test]
fn filtered_products_join_variable_length_batches_without_reindexing() {
    let source = r#"---- MODULE Batches ----
EXTENDS Naturals, Sequences
VARIABLE s
Items == {"x","y"}
Batches == {<<>>} \cup {<<x>>: x \in Items}
           \cup (IF TRUE THEN {p \in Items \X Items: p[1] # p[2]} ELSE {})
Init == s \in Batches
Next == UNCHANGED s
Good == /\ [j \in 1..Len(s) |-> s[j]] = s
        /\ (Len(s) = 2 => s[1] # s[2])
Bad == \A b \in Batches : Len(b) < 2
===="#;
    verify(source, "Good", |o| matches!(o, Outcome::Ok), 5);
    verify(
        source,
        "Bad",
        |o| matches!(o, Outcome::InvariantViolated { trace, .. } if trace.len() == 1),
        1,
    );
}

#[test]
fn computed_record_keys_keep_case_and_fail_on_demanded_absent_fields() {
    let source = r#"---- MODULE Lookup ----
EXTENDS Naturals, Sequences
VARIABLE key
Items == [QuickTest |-> <<"a","b">>, LongTest |-> <<"m","n","o">>]
Init == key = "QuickTest"
Next == key' = "LongTest"
Good == IF key = "QuickTest" THEN Items[key][2] = "b" ELSE Items[key][3] = "o"
Bad == Len(Items[key]) = 2
Missing == Len(Items[IF key = "QuickTest" THEN key ELSE "quick_test"]) > 0
===="#;
    verify(source, "Good", |o| matches!(o, Outcome::Ok), 2);
    verify(
        source,
        "Bad",
        |o| matches!(o,Outcome::InvariantViolated{trace,..} if trace.len()==2),
        2,
    );
    verify(source, "Missing", |o| matches!(o, Outcome::Error { .. }), 2);
}

#[test]
fn conditional_records_preserve_false_and_demanded_field_errors() {
    let source = r#"---- MODULE ConditionalRecord ----
EXTENDS Naturals
VARIABLE state
Fresh == [ids |-> {}]
Context(yes) == [ext |-> IF yes THEN Fresh ELSE FALSE]
Init == state = [Context(TRUE) EXCEPT !.ext.ids = @ \cup {1}]
Next == state' = IF state.ext # FALSE THEN Context(FALSE) ELSE state
Good == IF state.ext # FALSE THEN state.ext.ids = {1} ELSE TRUE
Bad == state.ext # FALSE
Missing == state.ext.ids = {1}
===="#;
    verify(source, "Good", |o| matches!(o, Outcome::Ok), 2);
    verify(
        source,
        "Bad",
        |o| matches!(o,Outcome::InvariantViolated{trace,..} if trace.len()==2),
        2,
    );
    verify(source, "Missing", |o| matches!(o, Outcome::Error { .. }), 2);
}
