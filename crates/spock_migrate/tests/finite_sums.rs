use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn verify(src: &str, optimize: bool) -> Outcome {
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Good\n";
    let out =
        migrate_str(src, Some(cfg), &MigrateOptions { optimize, ..Default::default() }).unwrap();
    assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
    let p = spock_types::load("sum.spock", &out.code, None).unwrap();
    check(&p, &Options { workers: 1, ..Options::exact() }).outcome
}

#[test]
fn finite_sums_distinguish_duplicate_members_from_repeated_values() {
    let src = r"---- MODULE Totals ----
EXTENDS Integers, Functions, FiniteSetsExt, Sequences
VARIABLES m, xs
TypeOK == m \in [1..2 -> 0..3] /\ xs \in Seq(Nat)
Init == m = [i \in 1..2 |-> 3] /\ xs = <<3, 3>>
Next == UNCHANGED <<m, xs>>
Good == SumSet({}) = 0 /\ SumSet({2,2,3}) = 5
        /\ SumFunction(m) = 6 /\ SumFunction(xs) = 6
====";
    for opt in [true, false] {
        assert_eq!(verify(src, opt), Outcome::Ok);
        for change in ["SumFunction(m)", "SumFunction(xs)"] {
            let bad = src.replace(&format!("{change} = 6"), &format!("{change} = 3"));
            assert!(matches!(verify(&bad, opt), Outcome::InvariantViolated { .. }));
        }
    }
}

#[test]
fn local_sums_take_priority() {
    let src = r"---- MODULE Own ----
EXTENDS Naturals
VARIABLE n
SumFunction(a) == a + 1
SumSet(s) == s + 2
Init == n = 1
Next == UNCHANGED n
Good == SumSet(n) = 3 /\ SumFunction(n) = 2
====";
    for opt in [true, false] {
        assert_eq!(verify(src, opt), Outcome::Ok);
    }
}
