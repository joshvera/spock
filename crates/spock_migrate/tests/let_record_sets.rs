use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn union_of_record_sets_assigned_via_let() {
    let source = r#"---- MODULE Queue ----
EXTENDS FiniteSets, Naturals
VARIABLE queue
A(i) == [t |-> "a", n |-> i]
B(i) == [t |-> "b", m |-> i]
Init == queue = {}
Next == LET both == queue \cup {A(i): i \in {1}} \cup {B(i): i \in {2}}
        IN queue' = both
Good == \A x \in queue : IF x.t = "a" THEN x.n = 1 ELSE x.m = 2
Mapped == LET qmap == [x \in queue |-> x.t]
          IN \A x \in DOMAIN qmap: qmap[x] = x.t
Functions == \A f \in [{1} -> queue \cup {A(1)}]: f[1] = A(1) \/ f[1] = B(2)
Bad == Cardinality(queue) < 2
===="#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANTS Good Mapped Functions Bad\n";
    for optimize in [true, false] {
        let result =
            migrate_str(source, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
        assert!(
            result.typecheck_errors.is_empty(),
            "{:?}\n{}",
            result.typecheck_errors,
            result.code
        );
        let p = spock_types::load("queue.spock", &result.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(
            matches!(r.outcome, Outcome::InvariantViolated { ref name, ref trace, .. } if name.ends_with("bad") && trace.len()==2),
            "{:?}",
            r.outcome
        );
    }
}
