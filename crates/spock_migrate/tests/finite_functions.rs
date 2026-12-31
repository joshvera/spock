use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn restriction_inverse_and_bijection_check_domains_images_and_undefined_keys() {
    let src = r"---- MODULE Tables ----
EXTENDS Integers, Functions, Sequences
VARIABLE f
Init == f = [i \in 1..2 |-> i + 2]
Next == UNCHANGED f
G == Restrict(f, {1})
Sequence == Append(<<3>>, 4)
Slice == Restrict(<<3, 4>>, {2})
Back == Inverse(<<3, 4>>, 1..2, 3..4)
Good == /\ f \in Bijection(1..2, 3..4)
        /\ DOMAIN Slice = {2} /\ Slice[2] = 4
        /\ Restrict(Sequence, {2}) \in Bijection({2}, {4})
        /\ IsRestriction(Slice, Sequence)
        /\ Back[4] = 2 /\ IsRestriction(Slice, <<3, 4>>)
        /\ <<3, 4>> \in Bijection(1..2,3..4)
        /\ f \notin Bijection(1..2, 2..3)
        /\ G \notin Bijection(1..2, 3..4)
        /\ [i \in 1..2 |-> 3] \notin Bijection(1..2, {3})
        /\ IsRestriction(G,f) /\ ~IsRestriction(f,G)
        /\ Inverse(f,1..2,3..4) = AntiFunction(f)
        /\ Inverse(f,{2},{9})[9] = 2
Bad == IsRestriction([i \in 1..1 |-> 7],f)
Missing == Restrict(f,{0})[0] = 1
====";
    for optimize in [true, false] {
        for invariant in ["Good", "Bad", "Missing"] {
            let cfg = format!("INIT Init NEXT Next INVARIANT {invariant}");
            let m =
                migrate_str(src, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            let p = spock_types::load("functions.spock", &m.code, None).unwrap();
            let result = check(&p, &Options::exact());
            assert!(
                matches!(
                    (invariant, &result.outcome),
                    ("Good", Outcome::Ok)
                        | ("Bad", Outcome::InvariantViolated { .. })
                        | ("Missing", Outcome::Error { .. })
                ),
                "{result:?}\n{}",
                m.code
            );
        }
    }
}
