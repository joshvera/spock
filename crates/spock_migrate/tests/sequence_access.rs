use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn run(tla: &str, property: &str, expected: fn(&Outcome) -> bool) {
    let cfg = format!("INIT Init\nNEXT Next\nINVARIANT {property}\n");
    for optimize in [true, false] {
        let m = migrate_str(tla, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
        let p = spock_types::load("seq.spock", &m.code, None).unwrap();
        let report = check(&p, &Options { workers: 1, ..Options::exact() });
        assert!(report.unchecked.is_empty());
        assert!(expected(&report.outcome), "{report:?}\n{}", m.code);
    }
}

#[test]
fn homogeneous_tuple_lookups_keep_their_nested_element_type() {
    // Reduced from WALRecovery. The first index is computed at runtime,
    // the second projects an endpoint of the selected range.
    let tla = r"---- MODULE Ranges ----
EXTENDS Naturals
VARIABLE i
Ranges == << <<4, 7>>, <<9, 12>> >>
Init == i = 1
Next == i' = IF i < 2 THEN i + 1 ELSE i
Good == Ranges[i][2] = Ranges[i][1] + 3
Short == Ranges[i][1] < 9
BadIndex == Ranges[i + 2][1] = 4
====";
    run(tla, "Good", |o| matches!(o, Outcome::Ok));
    run(
        tla,
        "Short",
        |o| matches!(o, Outcome::InvariantViolated { trace, .. } if trace.len() == 2),
    );
    run(tla, "BadIndex", |o| matches!(o, Outcome::Error { .. }));
}

#[test]
fn select_seq_uses_the_type_of_concatenated_records() {
    let tla = r"---- MODULE Select ----
EXTENDS Naturals, Sequences
VARIABLE i
Init == i = 1
Next == i' = IF i < 2 THEN i + 1 ELSE i
Chosen == LET joined == << >> \o <<[n |-> 1]>> \o <<[n |-> 2]>>
          IN SelectSeq(joined, LAMBDA item : item.n <= i)
Good == Len(Chosen) = i
Short == Len(Chosen) <= 1
====";
    run(tla, "Good", |o| matches!(o, Outcome::Ok));
    run(
        tla,
        "Short",
        |o| matches!(o, Outcome::InvariantViolated { trace, .. } if trace.len() == 2),
    );
}
