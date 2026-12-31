use spock_engine::{Options, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn verify(body: &str, cfg: &str, expected: Result<(i32, u64, u64), &str>) {
    let src = format!("---- MODULE M ----\nEXTENDS Integers, TLC\n{body}\n====");
    let cfg = format!("{cfg}\nINIT Init\nNEXT Next\nCHECK_DEADLOCK FALSE");
    for optimize in [true, false] {
        let out = migrate_str(&src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        let (rc, d, g) = match expected {
            Ok(e) => e,
            Err(msg) => {
                assert!(
                    out.typecheck_errors.iter().any(|e| e.contains(msg)),
                    "{:?}\n{}",
                    out.typecheck_errors,
                    out.code
                );
                continue;
            }
        };
        assert!(out.typecheck_errors.is_empty(), "{src}\n{:?}\n{}", out.typecheck_errors, out.code);
        let p = spock_types::load("m.spock", &out.code, None).unwrap();
        let r = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(r.unchecked.is_empty());
        assert_eq!(
            (r.outcome.exit_code(), r.distinct, r.generated),
            (rc, d, g),
            "{src}\n{:?}\n{}",
            r.outcome,
            out.code
        );
    }
}

#[test]
fn group_arity() {
    // TLC 2.19 rc=0. IF has arity three, Pick has four.
    for (a, expr, d, g) in [
        ("{a1}", "IF TRUE THEN P(A,B) ELSE {}", 2, 4),
        ("{a1,a2}", "IF TRUE THEN P(A,B) ELSE {}", 1, 5),
        ("{a1}", "Pick(A,B,1,2)", 2, 4),
        ("{a1,a2}", "Pick(A,B,1,2)", 4, 8),
    ] {
        verify(
            &format!(
                r"CONSTANT A,B
VARIABLE x,y
P(U,V) == Permutations(U) \cup Permutations(V)
Pick(U,V,p,q) == P(U,V)
Init == x \in A /\ y \in B
Next == x' = x /\ y' = y
Sym == {expr}"
            ),
            &format!("CONSTANTS A = {a} B = {{b1,b2}}\nSYMMETRY Sym"),
            Ok((0, d, g)),
        );
    }
}

#[test]
fn symmetry_aliases() {
    // TLC 2.19 rc=0, 1/5 for the whole set, 2/6 for the difference and 3/7 for the pair.
    for (alias, expected) in [
        ("S", Ok((0, 1, 5))),
        (r"S \ {a0}", Err("only permutations of whole sets of model values")),
        ("{a0,a1}", Err("removing SYMMETRY")),
    ] {
        verify(
            &format!(
                r"CONSTANT S,a0,a1
VARIABLE x
Sub == {alias}
Sym == Permutations(Sub)
Init == x \in S
Next == x' = x"
            ),
            "CONSTANTS S = {a0,a1,a2,a3} a0 = a0 a1 = a1\nSYMMETRY Sym",
            expected,
        );
    }
    verify(
        r"CONSTANT S,a0,a1,a2,a3
VARIABLE x
MyS == {a0,a1,a2,a3}
Sub == S
Sym == Permutations(Sub)
Init == x \in S
Next == x' = x",
        "CONSTANT S <- MyS\nCONSTANTS a0 = a0 a1 = a1 a2 = a2 a3 = a3\nSYMMETRY Sym",
        Ok((0, 1, 5)),
    );
}

#[test]
fn shared_field_updates_the_active_variant() {
    // A23 variant, TLC 2.19 rc=12.
    verify(
        r#"VARIABLE x
Init == x = [type |-> "A", v |-> 0, z |-> 1]
Next == x' = [type |-> "B", v |-> 0, w |-> 1] \/ (x.type = "B" /\ x.v = 0 /\ x' = [x EXCEPT !.v = 1])
Inv == x.v = 0"#,
        "INVARIANT Inv",
        Ok((12, 3, 4)),
    );
}

#[test]
fn earlier_write_errors_remain_visible() {
    // TLC 2.19 rc=255 for division by zero, Spock error exit code 150.
    verify(
        r#"VARIABLE x
Init == x = [type |-> "A", v |-> 0]
Next == (x.type = "A" /\ x.v = 0 /\ x' = [x EXCEPT !.v = 1 \div 0, !.v = 2]) \/ x' = [type |-> "B", w |-> 0]
Inv == x.type = "A" => x.v \in {0,1}"#,
        "INVARIANT Inv",
        Ok((150, 1, 1)),
    );
}
