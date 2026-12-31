use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn tuple_views_use_the_final_sequence_element_type() {
    let src = r"---- MODULE StateTuple ----
EXTENDS Sequences, Integers
VARIABLES xs, flag
Vars == <<xs,flag>>
TypeOK == xs \in Seq(Nat) /\ flag \in BOOLEAN
Init == xs = <<1>> /\ flag = FALSE
Next == xs' = <<-1>> /\ flag' = TRUE
Good == Vars[2] = (Head(Vars[1]) < 0)
Bad == Head(Vars[1]) > 0
====";
    for optimize in [true, false] {
        for inv in ["Good", "Bad"] {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {inv}\n");
            let out =
                migrate_str(src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
            let model = spock_types::load("probe.spock", &out.code, None).unwrap();
            let report = check(&model, &Options { workers: 1, ..Options::exact() });
            match report.outcome {
                Outcome::Ok if inv == "Good" => assert_eq!(report.distinct, 2),
                Outcome::InvariantViolated { trace, .. } if inv == "Bad" => {
                    assert_eq!(trace.len(), 2)
                }
                other => panic!("{other:?}\n{}", out.code),
            }
        }
    }
}
