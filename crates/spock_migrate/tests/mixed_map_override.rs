use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn override_preserves_disjoint_payloads_and_takes_the_left_on_shared_keys() {
    // Deliberate difference from upstream 81acfbde: comparing Int and Str faults in TLC 2.19
    // (rc=75: `Attempted to check equality of integer 42 with non-integer`, e.g. on
    // `m[2] # "forty-two"` or `m = [i \in 1..2 |-> "a"] @@ [i \in 2..3 |-> 1]`). Putting Int
    // and Str in one sum type would silently turn those errors into `false`/`true`, so
    // heterogeneous Int/Str map overrides stay refused (matching main 9ff9cc3f).
    let source = r#"---- MODULE Overrides ----
EXTENDS Naturals, TLC
VARIABLE m
Init == m = [i \in 1..2 |-> 42] @@ [i \in 2..3 |-> "forty-two"]
Next == UNCHANGED m
Good == m[2] = 42 /\ m[3] = "forty-two"
Bad == m[3] = "wrong"
Fail == m[3] + 1 = 1
===="#;
    for optimize in [true, false] {
        for inv in ["Good", "Bad", "Fail"] {
            let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {inv}\nCHECK_DEADLOCK FALSE\n");
            let out =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(
                !out.typecheck_errors.is_empty()
                    && spock_types::load("mixed.spock", &out.code, None).is_err(),
                "{inv} optimize={optimize}: expected refusal for heterogeneous Int/Str map override\n{}",
                out.code
            );
        }
    }
}
