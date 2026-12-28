//! A configured string set can be a subset of a different nominal domain.
use spock_engine::{Options, Outcome, check};
use spock_migrate::{
    MigrateOptions, cfg::parse_cfg, emit::emit_spock, infer::infer_module, migrate_str,
    parse::parse_tla,
};

const SOURCE: &str = r#"---- MODULE Domains ----
CONSTANTS Alphabet, Pres
StepNames == {"spawn", "wake", "wait"}
ASSUME /\ Alphabet \subseteq StepNames
       /\ Pres \subseteq {"none", "A", "B"}
VARIABLE step
Init == step \in Alphabet
Next == UNCHANGED step
===="#;

#[test]
fn configured_subsets_preserve_both_true_and_false_assumptions() {
    for (step, pre, valid) in
        [("wake", "none", true), ("other", "none", false), ("wake", "other", false)]
    {
        let cfg = format!(
            "CONSTANTS\n Alphabet = {{\"spawn\", \"{step}\"}}\n Pres = {{\"{pre}\"}}\nINIT Init\nNEXT Next\n"
        );
        let opts = MigrateOptions::default();
        let module = parse_tla(SOURCE).unwrap();
        let config = parse_cfg(&cfg).unwrap();
        let env = infer_module(&module, &config, &Default::default());
        // Test the nominal path explicitly. The fallback can use strings on
        // this small model, but cannot encode every finite domain that way.
        for result in [
            emit_spock(&module, &config, &env, &opts),
            migrate_str(SOURCE, Some(&cfg), &opts).unwrap(),
        ] {
            assert!(
                result.typecheck_errors.is_empty(),
                "{cfg}\n{:?}\n{}",
                result.typecheck_errors,
                result.code
            );
            let program = spock_types::load("domains.spock", &result.code, None).unwrap();
            let report = check(&program, &Options { workers: 1, ..Options::exact() });
            assert!(report.unchecked.is_empty());
            if valid {
                assert_eq!(report.outcome, Outcome::Ok);
                assert_eq!((report.distinct, report.generated), (2, 4));
            } else {
                assert!(matches!(report.outcome, Outcome::AssumptionViolated { .. }), "{report:?}");
            }
        }
    }
}
