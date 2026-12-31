use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn recursive_fold_over_single_and_multi_key_maps() {
    let src = r#"---- MODULE Counters ----
EXTENDS Naturals
VARIABLE counts
Keys == 1..2
Pairs == Keys \X Keys
RECURSIVE Sum(_, _)
Sum(f, S) == IF S = {} THEN 0 ELSE LET x == CHOOSE y \in S: TRUE IN f[x] + Sum(f,S \ {x})
SumForDiag == 99
SumForAllEntries == 99
__CALLERS__
Init == counts = [i,j \in Keys |-> i + j]
Next == UNCHANGED counts
Good == Diag = 6 /\ AllEntries = 12
===="#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Good\nCHECK_DEADLOCK FALSE";
    let diag = r"Diag == Sum([p \in Keys |-> counts[p,p]], Keys)";
    let total = "AllEntries == Sum(counts,Pairs)";
    for callers in [[diag, total], [total, diag]] {
        let src = src.replace("__CALLERS__", &callers.join("\n"));
        for optimize in [false, true] {
            let m =
                migrate_str(&src, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(
                m.typecheck_errors.is_empty() && m.diagnostics.is_empty(),
                "{:?} {:?}\n{}",
                m.typecheck_errors,
                m.diagnostics,
                m.code
            );
            let p = spock_types::load("counters.spock", &m.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(matches!(r.outcome, Outcome::Ok), "{:?}\n{}", r.outcome, m.code);
            assert_eq!(r.distinct, 1);
        }
    }
}
