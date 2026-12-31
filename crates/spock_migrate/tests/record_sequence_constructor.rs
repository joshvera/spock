use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn run(src: &str, inv: &str, optimize: bool) -> Outcome {
    let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {inv}\nCHECK_DEADLOCK FALSE\n");
    let out =
        migrate_str(src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() }).unwrap();
    assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
    let p = spock_types::load("batch.spock", &out.code, None).unwrap();
    let r = check(&p, &Options { workers: 1, ..Options::exact() });
    assert!(r.unchecked.is_empty());
    r.outcome
}

#[test]
fn one_based_local_function_is_a_sequence_in_a_typed_record_field() {
    let src = r#"---- MODULE Records ----
EXTENDS Sequences, Naturals
VARIABLE batches
Batch == [ops: Seq(1..4), size: 1..3]
Init == batches = <<>>
Next == LET xs == [j \in 1..3 |-> j+1]
        IN /\ xs[1] = 2
           /\ batches' = <<[ops |-> xs, size |-> 3]>>
TypeOK == batches \in Seq(Batch)
Bad == batches = <<>> \/ batches[1].ops[2] # 3
===="#;
    for optimize in [true, false] {
        assert_eq!(run(src, "TypeOK", optimize), Outcome::Ok);
        assert!(
            matches!(run(src,"Bad",optimize),Outcome::InvariantViolated {trace,..} if trace.len()==2)
        );
    }
}

#[test]
fn numeric_sentinel_does_not_widen_the_named_record_domain() {
    let src = r#"---- MODULE Range ----
EXTENDS Naturals
VARIABLE pending
Active == [batch: 1..3, value: 1..3]
Idle == [batch |-> 0, value |-> 0]
Init == pending = Idle
Next == pending' = [batch |-> 0, value |-> 1]
TypeOK == pending \in Active \cup {Idle}
Bad == pending \in Active
===="#;
    for optimize in [true, false] {
        let outside = src.replace("value |-> 1]", "value |-> 4]");
        assert!(
            matches!(run(&outside,"TypeOK",optimize), Outcome::InvariantViolated {name,trace,..} if name.starts_with("State::") && trace.len()==2)
        );
        for (inv, n) in [("TypeOK", 2), ("Bad", 1)] {
            let got = run(src, inv, optimize);
            assert!(
                matches!(&got,Outcome::InvariantViolated {name,trace,..} if trace.len()==n&&name.starts_with("State::")),
                "{got:?}"
            );
        }
    }
}

#[test]
fn singleton_can_extend_a_record_field_with_a_named_range() {
    let src = r"---- MODULE Tags ----
EXTENDS Naturals
VARIABLE pending
Tags == 1..2
Idle == [want |-> 0, up |-> TRUE]
Frames == [want: Tags, up: BOOLEAN] \cup {Idle}
Init == pending = Idle
Next == pending' = [want |-> 0, up |-> FALSE]
TypeOK == pending \in Frames
====";
    for optimize in [true, false] {
        let got = run(src, "TypeOK", optimize);
        assert!(
            matches!(&got,Outcome::InvariantViolated {name,trace,..} if trace.len()==2&&name.starts_with("State::")),
            "{got:?}"
        );
        let valid = src.replace("want |-> 0, up |-> FALSE", "want |-> 1, up |-> FALSE");
        assert_eq!(run(&valid, "TypeOK", optimize), Outcome::Ok);
    }
}
