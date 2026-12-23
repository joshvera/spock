//! Sequential Init bindings and demanded errors, cross-checked with TLC.
use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn initial_states(init: &str, expected: Result<u64, &str>) {
    let source = format!(
        r"---- MODULE Order ----
EXTENDS Integers
VARIABLES x, y, z
vars == <<x, y, z>>
Good == x + y > 0
Safe == x > 0
SafeAlias == Safe
ReadY == y + 1
ReadAlias == ReadY
ReadX == x + 1
Init == {init}
Next == UNCHANGED vars
Spec == Init /\ [][Next]_vars
===="
    );
    let cfg = "SPECIFICATION Spec\nCHECK_DEADLOCK FALSE\n";
    for optimize in [false, true] {
        let result =
            migrate_str(&source, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
        let context = format!("{init}, optimize={optimize}\n{}", result.code);
        assert!(result.typecheck_errors.is_empty(), "{context}\n{:?}", result.typecheck_errors);
        let program = spock_types::load("init.spock", &result.code, None).unwrap();
        let report = check(&program, &Options { workers: 1, ..Options::exact() });
        assert!(report.unchecked.is_empty(), "{context}\n{:?}", report.unchecked);
        match (expected, &report.outcome) {
            (Ok(n), Outcome::Ok) => {
                assert_eq!((report.distinct, report.generated), (n, n * 2), "{context}")
            }
            (Err(reason), Outcome::Error { message, .. }) => {
                assert!(message.contains(reason), "{context}\n{message}")
            }
            _ => panic!("{context}\n{report:?}"),
        }
    }
}

#[test]
fn guards_protect_only_later_bindings() {
    for guard in ["x > 0", "SafeAlias"] {
        initial_states(&format!(r"x \in 0..2 /\ {guard} /\ y = 1 \div x /\ Good /\ z = 0"), Ok(2));
        initial_states(
            &format!(r"x \in 0..2 /\ y = 1 \div x /\ {guard} /\ Good /\ z = 0"),
            Err("division by zero"),
        );
    }
    initial_states(r"x \in 0..2 /\ x > 0 /\ y \in 1..(1 \div x) /\ z = 0", Ok(1));
    initial_states(r"y = 0 /\ x = 1 \div y /\ FALSE /\ z = 0", Err("division by zero"));
    initial_states(r"x \in 0..2 /\ x > 0 /\ y = 1 \div x /\ z = 0 /\ Good", Ok(2));
    initial_states(r"x \in 0..2 /\ y = 1 \div x /\ z = 0 /\ Safe", Err("division by zero"));
}

#[test]
fn initial_helpers_read_only_prior_bindings() {
    initial_states(r"x \in 0..2 /\ z = ReadX /\ z > 1 /\ y = 1 \div (z - 1) /\ Good", Ok(2));
    initial_states(r"y = 2 /\ x = ReadAlias /\ z = 0 /\ Good", Ok(1));
    initial_states(r"x = ReadAlias /\ y = 2 /\ z = 0 /\ Good", Err("initial states"));
    initial_states(r"x = (IF TRUE THEN 3 ELSE ReadAlias) /\ y = 2 /\ z = 0 /\ Good", Ok(1));
}

#[test]
fn a_field_must_not_shadow_an_existential_with_the_same_spock_name() {
    initial_states(r"\E X \in 1..3 : x = 1 /\ x > 0 /\ y = X /\ Good /\ z = 0", Ok(3));
}
