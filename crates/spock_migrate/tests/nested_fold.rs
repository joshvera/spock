use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn a_nested_fold_keeps_both_helper_signatures() {
    let source = r"---- MODULE Rows ----
EXTENDS Functions, Sequences, Naturals
VARIABLE rows
Init == rows = << <<1, 2>>, <<3>> >>
Next == UNCHANGED rows
TypeOK == rows \in Seq(Seq(Nat))
Good == FoldFunction(LAMBDA row, total:
           FoldFunction(LAMBDA n, s: n + s, total, row),
           0, rows) = 6
====";
    for optimize in [true, false] {
        let run = |src| {
            let cfg = "INIT Init\nNEXT Next\nINVARIANTS TypeOK Good\n";
            let out =
                migrate_str(src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let program = spock_types::load("rows.spock", &out.code, None).unwrap();
            check(&program, &Options::exact()).outcome
        };
        assert_eq!(run(source), Outcome::Ok);
        assert!(matches!(run(&source.replace("= 6", "= 7")), Outcome::InvariantViolated { .. }));
    }
}
