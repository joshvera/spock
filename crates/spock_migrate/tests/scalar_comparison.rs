use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn incompatible_scalar_comparisons_fail_only_when_demanded() {
    let spec = r#"---- MODULE Compare ----
VARIABLE x
Init == x = TRUE
Next == UNCHANGED x
Inv == PRED
===="#;
    for optimize in [false, true] {
        for expr in
            ["x = 1", "1 # x", r#""a" = 1"#, r#"1 = "a""#, r#""a" # FALSE"#, r#"FALSE = "a""#]
        {
            for (guard, demanded) in [("x", false), ("~x", true)] {
                let pred = format!(r"{guard} \/ ({expr})");
                let opts = MigrateOptions { optimize, ..Default::default() };
                let m = migrate_str(
                    &spec.replace("PRED", &pred),
                    Some("INIT Init NEXT Next INVARIANT Inv"),
                    &opts,
                )
                .unwrap();
                assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
                let p = spock_types::load("compare.spock", &m.code, None).unwrap();
                let report = check(&p, &Options::exact());
                if demanded {
                    assert!(
                        matches!(report.outcome, Outcome::Error { .. }),
                        "{expr} {:?}\n{}",
                        report.outcome,
                        m.code
                    );
                } else {
                    assert_eq!(report.outcome, Outcome::Ok, "{expr} {}", m.code);
                }
            }
        }
    }
}
