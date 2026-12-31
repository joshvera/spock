use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn nested_tuple_constructors_preserve_association_and_operand_errors() {
    let source = r"---- MODULE Constructors ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == UNCHANGED x
a ++ b == <<a, b>>
Good == 1 ++ 2 ++ 3 = <<<<1, 2>>, 3>>
Bad == 1 ++ 2 ++ 3 = <<<<2, 1>>, 3>>
Partial == 1 ++ 2 ++ (1 \div x) = <<<<1, 2>>, 3>>
====";
    for optimize in [true, false] {
        for name in ["Good", "Bad", "Partial"] {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {name}\n");
            let out =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let program = spock_types::load("constructors.spock", &out.code, None).unwrap();
            let result = check(&program, &Options::exact());
            assert!(result.unchecked.is_empty());
            assert!(
                matches!(
                    (name, &result.outcome),
                    ("Good", Outcome::Ok)
                        | ("Bad", Outcome::InvariantViolated { .. })
                        | ("Partial", Outcome::Error { .. })
                ),
                "{name}: {:?}\n{}",
                result.outcome,
                out.code
            );
        }
    }
}
