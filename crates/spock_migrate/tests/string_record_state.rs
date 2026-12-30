use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn string_sentinel_and_record_keep_distinct_identities() {
    let src = r#"---- MODULE Request ----
EXTENDS Integers
CONSTANT Missing
VARIABLE request
Init == request = Missing
Next == \/ request' = [id |-> "none"]
        \/ request' = Missing
        \/ request' = "other"
Good == request = Missing \/ request = "other" \/ request.id = Missing
Bad == request.id = Missing
===="#;
    for optimize in [true, false] {
        for inv in ["Good", "Bad"] {
            let cfg =
                format!("CONSTANTS Missing = \"none\"\nINIT Init\nNEXT Next\nINVARIANT {inv}\n");
            let out =
                migrate_str(src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let p = spock_types::load("request.spock", &out.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            if inv == "Good" {
                assert_eq!(r.outcome, Outcome::Ok, "{}", out.code);
                assert_eq!((r.distinct, r.generated), (3, 10));
            } else {
                assert!(
                    matches!(r.outcome, Outcome::Error { .. }),
                    "{:?}\n{}",
                    r.outcome,
                    out.code
                );
            }
        }
    }
}
