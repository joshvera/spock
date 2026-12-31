use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn literal_function_domains_must_match_all_fields_and_indices() {
    let source = r#"---- MODULE FunctionLayout ----
EXTENDS Integers, Sequences
VARIABLES x, y
Init == x = [a |-> 11, b |-> 22] /\ y = <<3,4>>
Next == \/ /\ x' = [k \in {"b","a"} |-> IF k = "a" THEN 11 ELSE 22]
           /\ y' = [i \in {2,1} |-> i + 2]
        \/ /\ UNCHANGED x
           /\ y' = <<3>> \o <<4>>
===="#;
    for optimize in [true, false] {
        for (input, expected) in [
            (source.to_owned(), Some(1)),
            (source.replace("11 ELSE 22", "11 ELSE IF k = \"b\" THEN 22 ELSE 1 \\div 0"), Some(1)),
            (source.replace("THEN 11", "THEN 31"), Some(2)),
            (source.replace("i + 2", "i + 4"), Some(2)),
            (source.replace("{2,1}", "{2,3}"), None),
            (source.replace(r#"{"b","a"}"#, r#"{"c","a"}"#), None),
        ] {
            let cfg = "INIT Init\nNEXT Next\n";
            let out =
                migrate_str(&input, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            if expected.is_none() && !out.typecheck_errors.is_empty() {
                continue;
            }
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let p = spock_types::load("functions.spock", &out.code, None).unwrap();
            let report = check(&p, &Options::exact());
            assert!(report.unchecked.is_empty());
            assert_eq!(report.outcome, Outcome::Ok, "{}", out.code);
            if expected.is_none() {
                assert!(report.distinct > 1, "{}", out.code);
            } else {
                assert_eq!(Some(report.distinct), expected, "{}", out.code);
            }
        }
    }
}
