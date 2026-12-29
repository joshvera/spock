use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn step_relation_membership_keeps_context_dependent_tuple_fields() {
    let source = r#"---- MODULE PhaseOrder ----
VARIABLE phase
vars == <<phase>>
Init == phase = "ready"
Next == phase' = IF phase = "ready" THEN "busy" ELSE "done"
TypeOK == phase \in {"ready", "busy", "done"}
Step == [][phase = phase' \/ <<phase, phase'>> \in
    {<<"ready", "busy">>, <<"busy", "done">>}]_vars
Bad == [][<<phase, phase'>> \notin
    {<<"ready", "done">>, <<"busy", "done">>}]_vars
===="#;
    for optimize in [true, false] {
        let run = |property| {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT TypeOK\nPROPERTY {property}\n");
            let m =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            let p = spock_types::load("phase.spock", &m.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            r
        };
        let good = run("Step");
        assert_eq!(good.outcome, Outcome::Ok);
        assert_eq!(good.distinct, 3);
        assert!(
            matches!(run("Bad").outcome, Outcome::PropertyViolated { trace, .. } if trace.len() == 3)
        );
    }
}
