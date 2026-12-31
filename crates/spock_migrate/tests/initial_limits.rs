use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn initial_function_codomain_does_not_constrain_later_states() {
    let module = r"---- MODULE Allocation ----
EXTENDS Naturals
CONSTANTS Initial, Total
VARIABLE x
Keys == 1..2
TypeOK == x \in [Keys -> 0..Total]
Init == x \in [Keys -> 0..Initial]
Next == x' = [x EXCEPT ![1] = 2]
====";
    let cfg = "CONSTANTS Initial = 1 Total = 2\nINIT Init\nNEXT Next\nINVARIANT TypeOK\n";
    for optimize in [true, false] {
        let run = |src| {
            let out =
                migrate_str(src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}", out.typecheck_errors);
            let program = spock_types::load("allocation.spock", &out.code, None).unwrap();
            let result = check(&program, &Options { workers: 1, ..Options::exact() });
            (result.outcome, result.distinct as u64)
        };
        assert_eq!(run(module), (Outcome::Ok, 6));
        assert!(matches!(
            run(&module.replace("![1] = 2", "![1] = 3")).0,
            Outcome::InvariantViolated { .. }
        ));
    }
}
