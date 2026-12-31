use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn constructor_keeps_the_sentinel_and_checks_the_whole_sequence_element() {
    // A valid tag and valid payload from two different arms are invalid together.
    let src = r#"---- MODULE Stack ----
EXTENDS Naturals, Sequences
CONSTANTS Callbacks, None
VARIABLE stack
Frame(op, c, pc) == [op |-> op, c |-> c, pc |-> pc]
Frames == [op : {"request"}, c : {None}, pc : {"start", "stop"}]
          \cup [op : {"body"}, c : Callbacks, pc : {"run"}]
Init == stack = [t \in 1..1 |-> << Frame("request", None, "start") >>]
Next == \E c \in Callbacks :
          stack' = [t \in 1..1 |-> << Frame("body", c, "run") >>]
Good == stack \in [1..1 -> Seq(Frames)]
===="#;
    let cfg = "CONSTANTS Callbacks = {c1} None = None\nINIT Init\nNEXT Next\nINVARIANT Good\n";
    for optimize in [true, false] {
        let run = |source: &str| {
            let out =
                migrate_str(source, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
            let program = spock_types::load("stack.spock", &out.code, None).unwrap();
            let report = check(&program, &Options { workers: 1, ..Options::exact() });
            assert!(report.unchecked.is_empty());
            report.outcome
        };
        assert_eq!(run(src), Outcome::Ok);
        for bad in [r#"Frame("request", c, "start")"#, r#"Frame("body", c, "stop")"#] {
            let source = src.replace(r#"Frame("body", c, "run")"#, bad);
            let actual = run(&source);
            assert!(
                matches!(&actual, Outcome::InvariantViolated {trace,..} if trace.len()==2),
                "{actual:?}"
            );
        }
    }
}
