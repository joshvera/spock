//! End-to-end soundness regression tests for `spock_migrate` (GitHub issues #87, #88, #89).

use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn check_migrated(name: &str, code: &str) -> spock_engine::Report {
    let program = spock_types::load(name, code, None).unwrap_or_else(|err| {
        panic!("spock_types::load failed for {name}:\n{code}\nerror: {err:?}")
    });
    check(&program, &Options::exact())
}

#[test]
fn issue_87_range_cup_singleton_does_not_drop_extra_value() {
    // Reproducer #87 (Fork.tla): `Seats == 0..(Count - 1)`, `owner \in Seats \cup {Count}`,
    // `Init == owner = Count`. Typing `owner: Seats` drops `{Count}` and triggers a spurious
    // `State.owner` range violation in the initial state.
    let tla = r#"
---- MODULE Fork ----
EXTENDS Integers
CONSTANT Count
VARIABLE owner

Seats == 0..(Count - 1)
TypeOK == owner \in Seats \cup {Count}
Init == owner = Count
Next == \E s \in Seats : owner' = s
Spec == Init /\ [][Next]_owner
====
"#;
    let cfg = r#"
CONSTANT Count = 3
SPECIFICATION Spec
INVARIANT TypeOK
"#;

    for optimize in [true, false] {
        let opts = MigrateOptions { optimize, ..MigrateOptions::default() };
        let res = migrate_str(tla, Some(cfg), &opts).expect("Fork.tla must migrate");
        assert!(
            res.typecheck_errors.is_empty(),
            "optimize={optimize}: typecheck errors: {:?}\n{}",
            res.typecheck_errors,
            res.code
        );
        assert!(
            !res.code.contains("owner: Seats"),
            "optimize={optimize}: `owner` must not be narrowed to `Seats`:\n{}",
            res.code
        );
        let report = check_migrated("fork.spock", &res.code);
        assert_eq!(
            report.outcome,
            Outcome::Ok,
            "optimize={optimize}: expected Outcome::Ok, got {:?}\n{}",
            report.outcome,
            res.code
        );
        assert_eq!(report.distinct, 4, "optimize={optimize}: expected 4 distinct states (0..=3)");
    }

    // Non-contiguous singleton extension (`Seats \cup {Count + 10}`) cannot form a single range
    // and must widen to `Int` while keeping `TypeOK` intact.
    let gapped_tla = tla
        .replace("Seats \\cup {Count}", "Seats \\cup {Count + 10}")
        .replace("Init == owner = Count", "Init == owner = Count + 10");
    let res = migrate_str(&gapped_tla, Some(cfg), &MigrateOptions::default())
        .expect("gapped Fork.tla must migrate");
    assert!(
        res.typecheck_errors.is_empty(),
        "gapped typecheck errors: {:?}\n{}",
        res.typecheck_errors,
        res.code
    );
    assert!(
        !res.code.contains("owner: Seats"),
        "gapped `owner` must not be narrowed to `Seats`:\n{}",
        res.code
    );
    let report = check_migrated("fork_gapped.spock", &res.code);
    assert_eq!(
        report.outcome,
        Outcome::Ok,
        "gapped expected Outcome::Ok, got {:?}\n{}",
        report.outcome,
        res.code
    );
    assert_eq!(report.distinct, 4, "gapped expected 4 distinct states (0, 1, 2, 13)");
}

#[test]
fn issue_88_init_also_listed_as_invariant_is_checked() {
    // Reproducer #88 (Inductive.tla): `ISpec == Inv /\ [][Next]_x` with `INVARIANT Inv`
    // and `Next == x' = x + 1` must emit `Inv` in `invariants = [...]` and fail with
    // `Outcome::InvariantViolated` on `Inv`.
    let tla = r#"
---- MODULE Inductive ----
EXTENDS Integers
VARIABLE x

Inv == x \in 0..2 /\ x <= 1
Next == x' = x + 1
ISpec == Inv /\ [][Next]_x
====
"#;
    let cfg = r#"
SPECIFICATION ISpec
INVARIANT Inv
"#;

    for optimize in [true, false] {
        let opts = MigrateOptions { optimize, ..MigrateOptions::default() };
        let res = migrate_str(tla, Some(cfg), &opts).expect("Inductive.tla must migrate");
        assert!(
            res.typecheck_errors.is_empty(),
            "optimize={optimize}: typecheck errors: {:?}\n{}",
            res.typecheck_errors,
            res.code
        );
        assert!(
            res.code.contains("invariants = [State::inv]"),
            "optimize={optimize}: `Inv` must be emitted in `invariants = [...]`:\n{}",
            res.code
        );
        let report = check_migrated("inductive.spock", &res.code);
        match &report.outcome {
            Outcome::InvariantViolated { name, .. } => {
                assert_eq!(
                    name, "State::inv",
                    "optimize={optimize}: expected violation of State::inv, got {name}\n{}",
                    res.code
                );
            }
            other => panic!(
                "optimize={optimize}: expected InvariantViolated on State::inv, got {other:?}\n{}",
                res.code
            ),
        }
    }

    // Even when `Inv` is a pure range membership (`Inv == x \in 0..2`) and also `Init`
    // (`ISpec == Inv /\ [][Next]_x`, `INVARIANT Inv`), `Inv` must still be emitted in
    // `invariants = [...]` and fail with `Outcome::InvariantViolated`.
    let pure_range_tla = r#"
---- MODULE InductiveRange ----
EXTENDS Integers
VARIABLE x

Inv == x \in 0..2
Next == x' = x + 1
ISpec == Inv /\ [][Next]_x
====
"#;
    let res = migrate_str(pure_range_tla, Some(cfg), &MigrateOptions::default())
        .expect("InductiveRange.tla must migrate");
    assert!(
        res.typecheck_errors.is_empty(),
        "InductiveRange typecheck errors: {:?}\n{}",
        res.typecheck_errors,
        res.code
    );
    assert!(
        res.code.contains("invariants = [State::inv]"),
        "InductiveRange: `Inv` must still be emitted in `invariants = [...]`:\n{}",
        res.code
    );
    let report = check_migrated("inductive_range.spock", &res.code);
    assert!(
        matches!(report.outcome, Outcome::InvariantViolated { .. }),
        "InductiveRange: expected InvariantViolated, got {:?}\n{}",
        report.outcome,
        res.code
    );
}

#[test]
fn issue_89_typeok_kept_when_state_types_are_wider() {
    // Reproducer #89 (Gap.tla): `CONSTANT Ballot = {0, 1}`, `TypeOK == bal \in Ballot \cup {-1}`,
    // `Init == bal = -5`. Because `bal` is typed as `Int` (strictly wider than `Ballot \cup {-1}`),
    // `TypeOK` must NOT be dropped and must catch `bal = -5` in the initial state.
    let tla = r#"
---- MODULE Gap ----
EXTENDS Integers
CONSTANT Ballot
VARIABLE bal

TypeOK == bal \in Ballot \cup {-1}
Init == bal = -5
Next == bal' = bal
Spec == Init /\ [][Next]_bal
====
"#;
    let cfg = r#"
CONSTANT Ballot = {0, 1}
SPECIFICATION Spec
INVARIANT TypeOK
"#;

    for optimize in [true, false] {
        let opts = MigrateOptions { optimize, ..MigrateOptions::default() };
        let res = migrate_str(tla, Some(cfg), &opts).expect("Gap.tla must migrate");
        assert!(
            res.typecheck_errors.is_empty(),
            "optimize={optimize}: typecheck errors: {:?}\n{}",
            res.typecheck_errors,
            res.code
        );
        assert!(
            res.code.contains("invariants = [State::type_ok]"),
            "optimize={optimize}: `TypeOK` must be kept in `invariants` when State types are wider:\n{}",
            res.code
        );
        let report = check_migrated("gap.spock", &res.code);
        match &report.outcome {
            Outcome::InvariantViolated { name, trace } => {
                assert_eq!(
                    name, "State::type_ok",
                    "optimize={optimize}: expected violation of State::type_ok, got {name}\n{}",
                    res.code
                );
                assert_eq!(
                    trace.len(),
                    1,
                    "optimize={optimize}: expected violation in initial state (trace len 1), got {}\n{}",
                    trace.len(),
                    res.code
                );
            }
            other => panic!(
                "optimize={optimize}: expected InvariantViolated in initial state, got {other:?}\n{}",
                res.code
            ),
        }
    }
}

#[test]
fn typeok_still_elided_when_state_types_strictly_enforce_every_conjunct() {
    // When `State`'s declared field types strictly enforce every conjunct of `TypeOK`
    // (e.g. `x \in 0..2` typed as `x: 0..=2`), `TypeOK` is still cleanly elided.
    let tla = r#"
---- MODULE ExactTypeOK ----
EXTENDS Integers
VARIABLE x

TypeOK == x \in 0..2
Init == x = 0
Next == x' = (x + 1) % 3
Spec == Init /\ [][Next]_x
====
"#;
    let cfg = r#"
SPECIFICATION Spec
INVARIANT TypeOK
"#;
    let res = migrate_str(tla, Some(cfg), &MigrateOptions::default())
        .expect("ExactTypeOK.tla must migrate");
    assert!(
        res.typecheck_errors.is_empty(),
        "ExactTypeOK typecheck errors: {:?}\n{}",
        res.typecheck_errors,
        res.code
    );
    assert!(res.code.contains("x: 0..=2"), "expected `x: 0..=2`:\n{}", res.code);
    assert!(
        !res.code.contains("State::type_ok"),
        "TypeOK should be elided when strictly covered by State types:\n{}",
        res.code
    );
    let report = check_migrated("exact_typeok.spock", &res.code);
    assert_eq!(report.outcome, Outcome::Ok, "unexpected outcome: {:?}", report.outcome);
    assert_eq!(report.distinct, 3);
}

#[test]
fn property_checks_a_state_predicate_at_the_initial_instant() {
    // FuzzTLA irontla-002-v8 and manyan-008-v11.
    let tla = r#"
---- MODULE FirstState ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == x' = 1 - x
Spec == Init /\ [][Next]_x
Prop == PRED
====
"#;
    for optimize in [true, false] {
        let check = |pred: &str| {
            let options = MigrateOptions { optimize, ..Default::default() };
            let migrated = migrate_str(
                &tla.replace("PRED", pred),
                Some("SPECIFICATION Spec\nPROPERTY Prop\n"),
                &options,
            )
            .unwrap();
            assert!(migrated.typecheck_errors.is_empty(), "{}", migrated.code);
            let report = check_migrated("first_state.spock", &migrated.code);
            assert!(report.unchecked.is_empty());
            report.outcome
        };
        assert_eq!(check("x = 0"), Outcome::Ok);
        assert!(matches!(check("x = 1"), Outcome::TemporalViolated { .. }));
        assert!(matches!(check("[](x = 0)"), Outcome::InvariantViolated { .. }));
    }
}

#[test]
fn except_only_replaces_existing_entries() {
    // FuzzTLA manyan-004-v3 and tla-rs-001. An out-of-domain EXCEPT
    // neither extends the function nor evaluates the new value.
    let tla = r#"
---- MODULE ReplaceExisting ----
EXTENDS Integers, Sequences
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == PRED
====
"#;
    for optimize in [true, false] {
        let check = |pred: &str| {
            let options = MigrateOptions { optimize, ..Default::default() };
            let migrated = migrate_str(
                &tla.replace("PRED", pred),
                Some("INIT Init\nNEXT Next\nINVARIANT Inv\n"),
                &options,
            )
            .unwrap();
            assert!(migrated.typecheck_errors.is_empty(), "{}", migrated.code);
            check_migrated("replace_existing.spock", &migrated.code).outcome
        };
        for pred in [
            r"[[i \in {1,2} |-> i] EXCEPT ![7] = 1 \div x] = [i \in {1,2} |-> i]",
            r"[[i \in {1,2} |-> 0] EXCEPT ![1] = @ + 1, ![0] = 9] = [i \in {1,2} |-> 2-i]",
            r#"[[s \in {"a"} |-> 1] EXCEPT !["b"] = 2] = [s \in {"a"} |-> 1]"#,
            r"[<<1,2>> EXCEPT ![0] = @ + 1] = <<1,2>>",
            r"[<<1,2>> EXCEPT ![3] = 10] = <<1,2>>",
            r"[<<1,2>> EXCEPT ![2] = @ + 1] = <<1,3>>",
        ] {
            assert_eq!(check(pred), Outcome::Ok, "{pred}");
        }
        // Inserting the missing key would make this false claim pass.
        assert!(matches!(
            check(r"7 \in DOMAIN [[i \in {1,2} |-> i] EXCEPT ![7] = 1]"),
            Outcome::InvariantViolated { .. }
        ));
    }
}

#[test]
fn a_conditional_function_preserves_its_declared_domain() {
    let tla = r#"
---- MODULE Domain ----
EXTENDS Integers
VARIABLE x
Init == x = 0
Next == x' = 1 - x
F == [i \in {1,2} |-> i]
G == [i \in {1} |-> IF i = 3 THEN 7 ELSE F[i]]
Inv == x = 0 \/ 3 \in DOMAIN G
====
"#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Inv\n";
    for optimize in [true, false] {
        let options = MigrateOptions { optimize, ..Default::default() };
        let migrated = migrate_str(tla, Some(cfg), &options).unwrap();
        assert!(migrated.typecheck_errors.is_empty(), "{}", migrated.code);
        assert!(matches!(
            check_migrated("domain.spock", &migrated.code).outcome,
            Outcome::InvariantViolated { trace, .. } if trace.len() == 2
        ));
    }
}

#[test]
fn a_state_tuple_tracks_an_enum_inferred_after_the_tuple() {
    let tla = r#"
---- MODULE Phases ----
VARIABLES phase, done
Init == phase = "idle" /\ done = FALSE
Snapshot == <<phase, done>>
Next == \/ phase = "idle" /\ phase' = "running" /\ UNCHANGED done
        \/ phase \in {"running", "ready"} /\ phase' = "idle" /\ done' = TRUE
Safe == Snapshot[2] = done
====
"#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Safe\n";
    let result = migrate_str(tla, Some(cfg), &MigrateOptions::default()).unwrap();
    assert!(result.typecheck_errors.is_empty(), "{:?}\n{}", result.typecheck_errors, result.code);
    let report = check_migrated("phases.spock", &result.code);
    assert_eq!(report.outcome, Outcome::Ok);
    assert_eq!(report.distinct, 4);
}

#[test]
fn a_sentinel_in_the_owner_type_cannot_be_scheduled_as_a_worker() {
    let tla = r#"
---- MODULE Owners ----
EXTENDS FiniteSets
{workers}
VARIABLES owner, used
Init == owner = "none" /\ used = [w \in Workers |-> FALSE]
Next == \E w \in Workers : owner' = w /\ used' = [used EXCEPT ![w] = TRUE]
TypeOK == owner \in {"none"} \cup Workers
Safe == /\ Cardinality(DOMAIN used) = 2
        /\ Cardinality(Workers) = 2
        /\ \A w \in Workers : w /= "none"
====
"#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANTS TypeOK Safe\n";
    // The set comes from the `.cfg`, or from the module.
    for (workers, constants) in [
        ("CONSTANT Workers", "CONSTANT Workers = {\"w1\", \"w2\"}\n"),
        (r#"Workers == {"w1", "w2"}"#, ""),
    ] {
        let tla = tla.replace("{workers}", workers);
        assert_ends_as_tlc(workers, &tla, &format!("{constants}{cfg}"), Tlc::Ok(5));
    }
}

#[test]
fn a_missing_instance_cannot_turn_into_a_passing_negation() {
    // ValidationTestSuite Not/InstanceNamedInFolder. A missing module
    // must be reported, even when the placeholder would be negated.
    let tla = r#"
---- MODULE MissingInstance ----
VARIABLE y
M == INSTANCE MissingLibrary
Init == y = TRUE
Next == y' = ~M!Value
Inv == y
====
"#;
    for optimize in [true, false] {
        let options = MigrateOptions { optimize, ..Default::default() };
        // Resolution now fails before any partially translated program can escape.
        let error =
            migrate_str(tla, Some("INIT Init\nNEXT Next\nINVARIANT Inv\n"), &options).unwrap_err();
        assert!(error.contains("MissingInstance") && error.contains("MissingLibrary"), "{error}");
    }
}

#[test]
fn nested_function_membership_uses_both_keys() {
    let tla = r#"
---- MODULE Nested ----
CONSTANTS Rows, Columns
VARIABLE table
Init == table = [r \in Rows |-> [c \in Columns |-> TRUE]]
Next == UNCHANGED table
Inv == table \in [Rows -> [Columns -> {TRUE}]]
====
"#;
    let cfg = "CONSTANTS Rows = {r1, r2} Columns = {c1, c2}\nINIT Init\nNEXT Next\nINVARIANT Inv\n";
    for (value, valid) in [("TRUE", true), ("FALSE", false)] {
        let result = migrate_str(
            &tla.replace("|-> TRUE", &format!("|-> {value}")),
            Some(cfg),
            &MigrateOptions::default(),
        )
        .unwrap();
        assert!(
            result.typecheck_errors.is_empty(),
            "{:?}\n{}",
            result.typecheck_errors,
            result.code
        );
        let report = check_migrated("nested.spock", &result.code);
        if valid {
            assert_eq!(report.outcome, Outcome::Ok);
        } else {
            assert!(matches!(report.outcome, Outcome::InvariantViolated { .. }));
        }
    }
}

#[test]
fn a_new_sentinel_does_not_alias_a_similarly_named_member() {
    let tla = r#"
---- MODULE OwnerNames ----
CONSTANT Workers
VARIABLE owner
Init == owner = "off_line"
Next == \E w \in Workers : owner' = w
TypeOK == owner \in {"off_line"} \cup Workers
Safe == "off_line" \notin Workers
====
"#;
    let cfg = "CONSTANT Workers = {\"off-line\", \"online\"}\nINIT Init\nNEXT Next\nINVARIANTS TypeOK Safe\n";
    let result = migrate_str(tla, Some(cfg), &MigrateOptions::default()).unwrap();
    assert!(result.typecheck_errors.is_empty(), "{:?}\n{}", result.typecheck_errors, result.code);
    let report = check_migrated("owner_names.spock", &result.code);
    assert_eq!(report.outcome, Outcome::Ok, "{}", result.code);
    assert_eq!(report.distinct, 3);
}

#[test]
fn a_conditional_action_remains_available_to_fairness() {
    let tla = r#"
---- MODULE FairDelivery ----
CONSTANT Blocked
VARIABLES delivered, active
vars == <<delivered, active>>
Init == delivered = FALSE /\ active = TRUE
Deliver == /\ active
           /\ IF Blocked THEN UNCHANGED vars
              ELSE delivered' = TRUE /\ UNCHANGED active
Work == Deliver \/ UNCHANGED vars
Next == Work \/ UNCHANGED vars
Spec == Init /\ [][Next]_vars /\ WF_vars(Deliver)
Progress == <>delivered
====
"#;
    for blocked in ["FALSE", "TRUE"] {
        let cfg = format!("CONSTANT Blocked = {blocked}\nSPECIFICATION Spec\nPROPERTY Progress\n");
        let result = migrate_str(tla, Some(&cfg), &MigrateOptions::default()).unwrap();
        assert!(
            result.typecheck_errors.is_empty(),
            "{:?}\n{}",
            result.typecheck_errors,
            result.code
        );
        let report = check_migrated("fair_delivery.spock", &result.code);
        assert!(report.unchecked.is_empty());
        if blocked == "FALSE" {
            assert_eq!(report.outcome, Outcome::Ok, "{}", result.code);
        } else {
            assert!(matches!(report.outcome, Outcome::TemporalViolated { .. }), "{}", result.code);
        }
    }
}

#[test]
fn a_configured_string_is_distinct_from_a_model_value_with_the_same_spelling() {
    let tla = r#"
---- MODULE ConfiguredMembership ----
CONSTANTS Missing, Values
VARIABLE x
Init == x = FALSE
Next == UNCHANGED x
Absent == Missing \notin Values
Present == Missing \in Values
====
"#;
    for optimize in [true, false] {
        for (inv, valid) in [("Absent", true), ("Present", false)] {
            let cfg = format!(
                "CONSTANTS Missing = \"X\" Values = {{X, Y}}\nINIT Init\nNEXT Next\nINVARIANT {inv}\n"
            );
            let opts = MigrateOptions { optimize, ..Default::default() };
            let result = migrate_str(tla, Some(&cfg), &opts).unwrap();
            assert!(
                result.typecheck_errors.is_empty(),
                "{:?}\n{}",
                result.typecheck_errors,
                result.code
            );
            let report = check_migrated("configured_membership.spock", &result.code);
            if valid {
                assert_eq!(report.outcome, Outcome::Ok, "{}", result.code);
            } else {
                assert!(matches!(report.outcome, Outcome::InvariantViolated { .. }));
            }
        }
    }
}

#[test]
fn copying_an_enum_to_an_initially_empty_slot_keeps_the_source_domain() {
    let tla = r#"
---- MODULE Observe ----
Colors == {"red", "blue"}
VARIABLES color, seen
Init == color \in Colors /\ seen = "none"
Next == seen' = color /\ UNCHANGED color
Safe == color /= "none" /\ (seen = "none" \/ seen = color)
====
"#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Safe\n";
    let result = migrate_str(tla, Some(cfg), &MigrateOptions::default()).unwrap();
    assert!(result.typecheck_errors.is_empty(), "{:?}\n{}", result.typecheck_errors, result.code);
    let report = check_migrated("observe.spock", &result.code);
    assert_eq!(report.outcome, Outcome::Ok, "{}", result.code);
    assert_eq!(report.distinct, 4);
}

#[derive(Clone, Copy, Debug)]
enum Tlc {
    Ok(u64),
    Invariant,
    Deadlock,
    Liveness,
}

/// Migrates with and without optimizations, and checks that each model ends as Java TLC ends on
/// the source.
fn assert_ends_as_tlc(name: &str, tla: &str, cfg: &str, tlc: Tlc) -> String {
    let mut code = String::new();
    for optimize in [false, true] {
        let opts = MigrateOptions { optimize, ..Default::default() };
        let result = migrate_str(tla, Some(cfg), &opts).unwrap();
        assert!(
            result.typecheck_errors.is_empty(),
            "{name}, optimize={optimize}: {:?}\n{}",
            result.typecheck_errors,
            result.code
        );
        let report = check_migrated("migrated.spock", &result.code);
        assert!(report.unchecked.is_empty(), "{name}: {:?}", report.unchecked);
        let agrees = match tlc {
            Tlc::Ok(distinct) => report.outcome == Outcome::Ok && report.distinct == distinct,
            Tlc::Invariant => matches!(report.outcome, Outcome::InvariantViolated { .. }),
            Tlc::Deadlock => matches!(report.outcome, Outcome::Deadlock { .. }),
            Tlc::Liveness => matches!(report.outcome, Outcome::TemporalViolated { .. }),
        };
        assert!(
            agrees,
            "{name}, optimize={optimize}: TLC gives {tlc:?}, got {:?} ({} states)\n{}",
            report.outcome, report.distinct, result.code
        );
        code = result.code;
    }
    code
}

#[test]
fn a_sentinel_does_not_join_a_set_the_module_defines() {
    // `Workers` is written in the module, so nothing but its definition says what it holds.
    let owners = r#"
---- MODULE T ----
EXTENDS Integers, Sequences, FiniteSets, TLC
Workers == {"w1","w2"}
VARIABLES owner, last, flag
vars == <<owner, last, flag>>
TypeOK == owner \in {"none"} \cup Workers /\ flag \in BOOLEAN
Init == owner = "none" /\ last = "never" /\ flag = FALSE
Set(w) == owner = w /\ flag' = TRUE /\ last' = owner /\ UNCHANGED owner
Idle == last' = owner /\ UNCHANGED <<owner, flag>>
Next == {next}
Owned == owner \in Workers
{spec}====
"#;
    for (name, next, spec, cfg, tlc) in [
        ("member", "Idle", "", "INIT Init\nNEXT Next\nINVARIANT TypeOK Owned\n", Tlc::Invariant),
        (
            "deadlock",
            r"\E w \in Workers : Set(w)",
            "",
            "INIT Init\nNEXT Next\nINVARIANT TypeOK\n",
            Tlc::Deadlock,
        ),
        (
            "liveness",
            r"(\E w \in Workers : Set(w)) \/ Idle",
            "Spec == Init /\\ [][Next]_vars /\\ WF_vars(\\E w \\in Workers : Set(w))\nLive == <>flag\n",
            "SPECIFICATION Spec\nINVARIANT TypeOK\nPROPERTY Live\n",
            Tlc::Liveness,
        ),
    ] {
        let tla = owners.replace("{next}", next).replace("{spec}", spec);
        assert_ends_as_tlc(name, &tla, cfg, tlc);
    }

    // Without the copy into `last`.
    let tla = r#"
---- MODULE T ----
EXTENDS Integers, Sequences, FiniteSets, TLC
Workers == {"w1","w2"}
VARIABLES owner, flag
vars == <<owner, flag>>
TypeOK == owner \in {"none"} \cup Workers /\ flag \in BOOLEAN
Init == owner = "none" /\ flag = FALSE
Next == UNCHANGED vars
Owned == owner \in Workers
====
"#;
    assert_ends_as_tlc(
        "member without a copy",
        tla,
        "INIT Init\nNEXT Next\nINVARIANT TypeOK Owned\n",
        Tlc::Invariant,
    );

    // A set literal that overlaps the set widens its enum too.
    let tla = r#"
---- MODULE T ----
EXTENDS FiniteSets
Workers == {"w1","w2"}
VARIABLE owner
TypeOK == owner \in {"w1", "none"}
Init == owner = "none"
Next == UNCHANGED owner
Owned == owner \in Workers
====
"#;
    assert_ends_as_tlc(
        "overlapping literal",
        tla,
        "INIT Init\nNEXT Next\nINVARIANT TypeOK Owned\n",
        Tlc::Invariant,
    );
}

#[test]
fn a_widened_set_does_not_take_the_name_of_a_constant() {
    let tla = r#"
---- MODULE T ----
EXTENDS FiniteSets
CONSTANTS Workers, WORKERS
VARIABLE owner
Init == owner = "none"
Next == \E w \in Workers : owner' = w
TypeOK == owner \in {"none"} \cup Workers
Sz == Cardinality(WORKERS) = 1 /\ Cardinality(Workers) = 2
====
"#;
    assert_ends_as_tlc(
        "two names",
        tla,
        "CONSTANTS Workers = {\"w1\",\"w2\"} WORKERS = {7}\nINIT Init\nNEXT Next\nINVARIANT TypeOK Sz\n",
        Tlc::Ok(3),
    );
}

#[test]
fn a_fairness_subscript_keeps_fairness_to_the_steps_that_change_it() {
    let model = r#"
---- MODULE T ----
EXTENDS Integers
VARIABLES x, y
sub == <<y>>
vars == <<x, y>>
nest == <<x, sub>>
Positive == y > 0
Init == x = 0 /\ y = 0
A == {action}
Next == A \/ UNCHANGED vars
Spec == Init /\ [][Next]_vars /\ {fair}
Live == {live}
====
"#;
    let cfg = "SPECIFICATION Spec\nPROPERTY Live\n";
    // `A` only ever changes `y` from the states it can reach, as an `IF` or as plain conjuncts.
    let actions = [
        "IF x = 0 THEN y' = (y + 1) % 3 /\\ UNCHANGED x ELSE x' = 0 /\\ UNCHANGED y",
        "y' = (y + 1) % 3 /\\ UNCHANGED x",
    ];
    for action in actions {
        let tla = model.replace("{action}", action).replace("{live}", "<>(y = 1)");
        // No step of `A` changes `x`, so fairness on `x` asks nothing.
        for fair in ["WF_x(A)", "SF_x(A)", "WF_<<x>>(A)"] {
            assert_ends_as_tlc(fair, &tla.replace("{fair}", fair), cfg, Tlc::Liveness);
        }
        for fair in ["WF_y(A)", "SF_y(A)", "WF_sub(A)", "WF_Positive(A)"] {
            assert_ends_as_tlc(fair, &tla.replace("{fair}", fair), cfg, Tlc::Ok(3));
        }
        // These hold every variable, so any change counts.
        for fair in ["WF_vars(A)", "SF_vars(A)", "WF_<<x, y>>(A)", "WF_nest(A)"] {
            let code = assert_ends_as_tlc(fair, &tla.replace("{fair}", fair), cfg, Tlc::Ok(3));
            assert!(!code.contains("changes:"), "{fair}:\n{code}");
        }
    }
    // `y > 0` changes on the first step of `y` and not on the second.
    let tla = model
        .replace("{action}", actions[1])
        .replace("{fair}", "WF_Positive(A)")
        .replace("{live}", "<>(y = 2)");
    assert_ends_as_tlc("WF_Positive twice", &tla, cfg, Tlc::Liveness);
}

#[test]
fn a_quantified_fairness_keeps_its_subscript_or_is_refused() {
    let model = r#"
---- MODULE T ----
CONSTANT Ids
VARIABLES x, done
vars == <<x, done>>
Init == x = 0 /\ done = [i \in Ids |-> FALSE]
Mark(i) == done' = [done EXCEPT ![i] = TRUE] /\ UNCHANGED x
Next == (\E i \in Ids : Mark(i)) \/ UNCHANGED vars
Spec == Init /\ [][Next]_vars /\ {fair}
Live == \A i \in Ids : <>done[i]
====
"#;
    let cfg = "CONSTANT Ids = {1, 2}\nSPECIFICATION Spec\nPROPERTY Live\n";
    let tla = model.replace("{fair}", r"\A i \in Ids : WF_x(Mark(i))");
    assert_ends_as_tlc("WF_x", &tla, cfg, Tlc::Liveness);
    let tla = model.replace("{fair}", r"\A i \in Ids : WF_done(Mark(i))");
    assert_ends_as_tlc("WF_done", &tla, cfg, Tlc::Ok(4));

    // `changes:` sees only the state, not `i`.
    let tla = model.replace("{fair}", r"\A i \in Ids : WF_<<done[i]>>(Mark(i))");
    for optimize in [false, true] {
        let opts = MigrateOptions { optimize, ..Default::default() };
        let result = migrate_str(&tla, Some(cfg), &opts).unwrap();
        assert!(
            result.typecheck_errors.iter().any(|e| e.contains("fairness subscript")),
            "optimize={optimize}: {:?}\n{}",
            result.typecheck_errors,
            result.code
        );
    }
}

#[test]
fn a_fairness_subscript_follows_a_variable_split_into_fields() {
    let model = r#"
---- MODULE T ----
EXTENDS Integers
VARIABLES msgs, n
vars == <<msgs, n>>
Init == msgs = {} /\ n = 0
SendA == msgs' = msgs \cup {[type |-> "a", val |-> 1]} /\ UNCHANGED n
SendB == msgs' = msgs \cup {[type |-> "b", bal |-> 2]} /\ UNCHANGED n
Tick == n' = 1 - n /\ UNCHANGED msgs
Next == SendA \/ SendB \/ Tick
Spec == Init /\ [][Next]_vars /\ {fair}
Live == <>(\E m \in msgs : m.type = "a")
====
"#;
    let cfg = "SPECIFICATION Spec\nPROPERTY Live\n";
    assert_ends_as_tlc("WF_msgs", &model.replace("{fair}", "WF_msgs(SendA)"), cfg, Tlc::Ok(8));
    assert_ends_as_tlc("WF_n", &model.replace("{fair}", "WF_n(SendA)"), cfg, Tlc::Liveness);
}

const PEERS: &str = r#"
---- MODULE T ----
EXTENDS Integers
CONSTANTS N, n1, n2
VARIABLES d, t
vars == <<d, t>>
Init == d = [p \in N \X N |-> FALSE] /\ t = 0
Do(s, k) == s # k /\ ~d[<<s,k>>] /\ d' = [d EXCEPT ![<<s,k>>] = TRUE] /\ UNCHANGED t
Peers(s) == N \ {s}
Tick == t' = 1 - t /\ UNCHANGED d
Next == (\E s, k \in N : Do(s, k)) \/ Tick
Spec == Init /\ [][Next]_vars /\ {fair}
Every == <>(\A s \in N : \A k \in Peers(s) : d[<<s,k>>])
One == <>(d[<<n1,n2>>])
====
"#;

fn assert_peers_end_as_tlc(fair: &str, property: &str, tlc: Tlc) {
    let tla = PEERS.replace("{fair}", fair);
    let cfg = format!(
        "CONSTANTS N = {{n1, n2}} n1 = n1 n2 = n2\nSPECIFICATION Spec\nPROPERTY {property}\n"
    );
    assert_ends_as_tlc(&format!("{fair} / {property}"), &tla, &cfg, tlc);
}

#[test]
fn a_nested_quantified_fairness_keeps_its_subscript() {
    let nested = |fair: &str| format!(r"\A s \in N : \A k \in Peers(s) : {fair}(Do(s, k))");
    // `Do` leaves `t` alone, so fairness over `t` asks for nothing and `Tick` can run forever.
    assert_peers_end_as_tlc(&nested("WF_t"), "One", Tlc::Liveness);
    assert_peers_end_as_tlc(&nested("SF_t"), "One", Tlc::Liveness);
    assert_peers_end_as_tlc(&nested("WF_vars"), "One", Tlc::Ok(8));
}

#[test]
fn a_fairness_can_name_what_nothing_else_does() {
    let domain = r"\A s \in {n1} : \A k \in Peers(s) : WF_vars(Do(s, k))";
    for (fair, one) in [(domain, Tlc::Ok(8)), ("WF_vars(Do(n1, n2))", Tlc::Ok(8))] {
        assert_peers_end_as_tlc(fair, "One", one);
        assert_peers_end_as_tlc(fair, "Every", Tlc::Liveness);
    }
    let empty = r"\A s \in {} : WF_vars(Do(s, s))";
    assert_peers_end_as_tlc(empty, "One", Tlc::Liveness);
}

#[test]
fn a_sentinel_does_not_join_the_sets_in_a_union_of_record_sets() {
    let model = r#"
---- MODULE T ----
EXTENDS FiniteSets
VARIABLES owner, msgs
Workers == {"w1", "w2"}
Msg == [type : {"a"}, o : Workers] \cup [type : {"b"}, n : {0, 1}]
Init == owner = "none" /\ msgs = {}
Next == {next}
TypeOK == owner \in {"none"} \cup Workers
Inv == {inv}
====
"#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT TypeOK\nINVARIANT Inv\n";
    let check = |name: &str, next: &str, inv: &str, tlc: Tlc| {
        let tla = model.replace("{next}", next).replace("{inv}", inv);
        assert_ends_as_tlc(name, &tla, cfg, tlc);
    };
    let stay = "UNCHANGED <<owner, msgs>>";
    for dom in ["Msg", r#"{r \in Msg : r.type = "a"}"#] {
        let next = format!(r#"\E m \in {dom} : m.type = "a" /\ m.o = owner /\ {stay}"#);
        check(dom, &next, "TRUE", Tlc::Deadlock);
    }
    check("forall", stay, r#"\A m \in Msg : m.type = "a" => m.o # "none""#, Tlc::Ok(1));
    let send = r#"msgs' = msgs \cup {[type |-> "a", o |-> owner]} /\ UNCHANGED owner"#;
    check("membership", send, r"msgs \subseteq Msg", Tlc::Invariant);
    // The union is emitted in place, so it must stay one operand.
    check("size", stay, "Cardinality(Msg) = 4", Tlc::Ok(1));
    check("cap", stay, r#"Cardinality(Msg \cap {[type |-> "b", n |-> 0]}) = 1"#, Tlc::Ok(1));
    let pick =
        format!(r#"\E s \in SUBSET Msg : (\E m \in s : m.type = "a" /\ m.o = owner) /\ {stay}"#);
    check("subsets", &pick, "TRUE", Tlc::Deadlock);
}

#[test]
fn a_record_set_with_several_tags_keeps_its_members_in_a_union() {
    // Each of these makes the message type hold more than `Msg`, so `Msg` is written as a set,
    // and only a set with a single tag can be written as one variant's set.
    let model = r#"
---- MODULE T ----
EXTENDS Integers, FiniteSets
Workers == {"w1", "w2"}
Kinds == {"lock", "steal"}
Msg == {msg}
VARIABLES owner, held
vars == <<owner, held>>
TypeOK == owner \in {owners} /\ held \in 0..2
Init == owner = {init} /\ held = 0
Handle(m) == \/ m.type = "lock" /\ held < 2 /\ owner' = m.o /\ held' = held + 1
             \/ m.type = "tick" /\ UNCHANGED vars
Next == \E m \in Msg : Handle(m)
Inv == {inv}
====
"#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT TypeOK\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";
    let sets = [
        r#"[type : {"lock", "steal"}, o : Workers] \cup [type : {"tick"}, n : {ns}]"#,
        r#"[type : Kinds, o : Workers] \cup [type : {"tick"}, n : {ns}]"#,
        r#"[type : {"tick"}, n : {ns}] \cup [type : {"lock", "steal"}, o : Workers]"#,
    ];
    let sentinel = (r#"{"none"} \cup Workers"#, r#""none""#, "{0, 1}");
    let gap = (r#"Workers \cup {"w1"}"#, r#""w1""#, "{0, 2}");
    for (at, msg) in sets.iter().enumerate() {
        for (wider, (owners, init, ns)) in [("sentinel", sentinel), ("gap", gap)] {
            let tla = model
                .replace("{msg}", &msg.replace("{ns}", ns))
                .replace("{owners}", owners)
                .replace("{init}", init);
            let check = |part: &str, inv: &str, tlc: Tlc| {
                let name = format!("set {at}, {wider}, {part}");
                assert_ends_as_tlc(&name, &tla.replace("{inv}", inv), cfg, tlc);
            };
            check("mutex", "held < 2", Tlc::Invariant);
            check("graph", "TRUE", Tlc::Ok(5));
            check("size", "Cardinality(Msg) = 6", Tlc::Ok(5));
        }
    }
    // Written inline, the set's elements are a struct, which holds every tag at once.
    let inline = r#"
---- MODULE T ----
Msg == [type : {"a", "c"}, o : {"w1"}] \cup [type : {"b"}, n : {0, 1}]
VARIABLES msgs
Init == msgs = {}
Next == \E m \in [type : {"a", "c"}, o : {"w1"}] : msgs' = msgs \cup {m}
Inv == TRUE
====
"#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";
    assert_ends_as_tlc("inline", inline, cfg, Tlc::Ok(4));
}

#[test]
fn a_set_the_importer_cannot_write_is_refused_not_left_empty_or_cut_short() {
    // TLC violates `Inv` in every case. `Nat` is written `0..=10`, which holds no record with 20
    // in it, and a set of an alias for `Nat` was written `{}`.
    let model = r#"
---- MODULE T ----
EXTENDS Integers
Ballot == Nat
Positive == Nat \ {0}
Workers == {"w1"}
Msg == {msg}
VARIABLES msgs
Init == msgs = {}
Next == msgs = {} /\ msgs' = {[type |-> "a", b |-> 20]}
Inv == {inv}
====
"#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";
    let disjoint = r"msgs \cap Msg = {}";
    let empty_alias = r"\A m \in msgs : {m.b} \cap Ballot = {}";
    let mut cases = vec![(r#"[type : {"a"}, b : {20}]"#.to_string(), empty_alias)];
    for field in ["Nat", "Positive", r"Nat \ {0}", r"{n \in Nat : n > 5}"] {
        let single = format!(r#"[type : {{"a"}}, b : {field}]"#);
        let other = r#"[type : {"c"}, o : Workers]"#;
        cases.push((format!(r"{single} \cup {other}"), disjoint));
        cases.push((single, disjoint));
    }
    for (msg, inv) in cases {
        let tla = model.replace("{msg}", &msg).replace("{inv}", inv);
        for optimize in [false, true] {
            let opts = MigrateOptions { optimize, ..Default::default() };
            let result = migrate_str(&tla, Some(cfg), &opts).unwrap();
            assert!(
                !result.typecheck_errors.is_empty(),
                "{msg}, {inv}, optimize={optimize}:\n{}",
                result.code
            );
        }
    }

    // A field whose set the model bounds keeps its records.
    let tla = model.replace("{msg}", r#"[type : {"a"}, b : Ballot]"#).replace("{inv}", disjoint);
    let bounded = format!("CONSTANT Ballot <- Small\n{cfg}");
    let tla = tla.replace("Workers ==", "Small == 0..20\nWorkers ==");
    assert_ends_as_tlc("Ballot <- Small", &tla, &bounded, Tlc::Invariant);
}

/// A model of two variables where `A` steps `y` and `T` flips `x`, with `live` as its property.
fn fairness_model(a: &str, next: &str, live: &str) -> String {
    format!(
        "---- MODULE T ----\nEXTENDS Integers\nVARIABLES x, y\nvars == <<x, y>>\n\
         Init == x = 0 /\\ y = 0\nA == {a}\nT == x' = 1 - x /\\ UNCHANGED y\n\
         B(i) == y < i /\\ y' = i /\\ UNCHANGED x\nNext == {next}\n\
         Abs == [][Next]_vars /\\ WF_x(A)\nSpec == Init /\\ [][Next]_vars\nLive == {live}\n====\n"
    )
}

const LIVE_CFG: &str = "SPECIFICATION Spec\nPROPERTY Live\nCHECK_DEADLOCK FALSE\n";
const CYCLE: &str = "y' = (y + 1) % 3 /\\ UNCHANGED x";

#[test]
fn fairness_in_a_property_counts_only_steps_that_change_its_subscript() {
    let check = |name: &str, next: &str, live: &str, tlc: Tlc| {
        assert_ends_as_tlc(name, &fairness_model(CYCLE, next, live), LIVE_CFG, tlc);
    };
    // No step of `A` changes `x`, so `WF_x(A)` says nothing.
    let stutter = "A \\/ UNCHANGED vars";
    check("WF_x(A)", stutter, "WF_x(A) => <>(y = 1)", Tlc::Liveness);
    check("WF_x(Next)", "A", "WF_x(Next) => <>(y = 1)", Tlc::Liveness);
    check("bare WF_x(A)", stutter, "WF_x(A)", Tlc::Ok(3));
    check("in a definition", "A \\/ T", "Abs", Tlc::Ok(6));
    check("WF_vars(A)", stutter, "WF_vars(A) => <>(y = 1)", Tlc::Ok(3));
}

#[test]
fn fairness_in_a_property_is_enabled_only_where_its_action_can_be_taken() {
    let check = |name: &str, a: &str, live: &str, tlc: Tlc| {
        assert_ends_as_tlc(name, &fairness_model(a, "A \\/ T", live), LIVE_CFG, tlc);
    };
    // Past `y = 2` no step satisfies the condition on `y'`, so fairness asks for nothing.
    let bounded = "y' = y + 1 /\\ y' < 3 /\\ UNCHANGED x";
    check("primed condition", bounded, "SF_vars(A) => []<>(y = 1)", Tlc::Liveness);
    let filtered = "y' \\in {w \\in {0, 1, 2} : w > y} /\\ x' = x";
    check("empty choice", filtered, "WF_vars(A) => <>(y = 1)", Tlc::Liveness);
}

#[test]
fn fairness_in_a_property_may_be_quantified() {
    let check = |name: &str, next: &str, live: &str, tlc: Tlc| {
        assert_ends_as_tlc(name, &fairness_model(CYCLE, next, live), LIVE_CFG, tlc);
    };
    let each = "\\A i \\in {1, 2} : (WF_x(B(i)) => <>(y = i))";
    check("bound action", "A \\/ T \\/ B(1)", each, Tlc::Liveness);
    // Fairness to both moves `y`, but `B(2)` may be the one that does.
    let next = "T \\/ B(1) \\/ B(2)";
    let moves = "(\\A i \\in {1, 2} : SF_vars(B(i))) => <>(y > 0)";
    check("quantified fairness", next, moves, Tlc::Ok(6));
    let first = "(\\A i \\in {1, 2} : SF_vars(B(i))) => <>(y = 1)";
    check("quantified fairness, too weak", next, first, Tlc::Liveness);
}

#[test]
fn fairness_in_a_property_that_cannot_be_written_is_refused() {
    let refused = |a: &str, next: &str, live: &str| {
        let tla = fairness_model(a, next, live);
        let result = migrate_str(&tla, Some(LIVE_CFG), &MigrateOptions::default()).unwrap();
        assert!(!result.typecheck_errors.is_empty(), "{live}:\n{}", result.code);
    };
    // The subscript names what the property binds.
    refused(CYCLE, "A \\/ T", "\\A i \\in {1, 2} : (WF_(<<x, i>>)(A) => <>(y = i))");
    // `A` lets `y` be anything, and `Next` steps it both ways, so running `A` would count only
    // one of them. Nor can these be written out: the subscript has `y`, or the choice may be empty.
    let next = "(A /\\ y' = y) \\/ (A /\\ y' = 1 - y)";
    refused("x' = 1 - x", next, "WF_vars(A) => <>(x = 1)");
    refused("x' \\in {v \\in {0, 1} : v > x}", next, "WF_x(A) => <>(x = 1)");
}

#[test]
fn fairness_over_what_an_action_says_is_written_out() {
    let next = "(A /\\ y' = y) \\/ (A /\\ y' = 1 - y)";
    let check = |name: &str, live: &str, tlc: Tlc| {
        let tla = fairness_model("x' = 1 - x", next, live);
        assert_ends_as_tlc(name, &tla, LIVE_CFG, tlc);
    };
    check("WF_x(A) gives progress", "WF_x(A) => <>(x = 1)", Tlc::Ok(4));
    check("bare WF_x(A)", "WF_x(A)", Tlc::Liveness);
}

#[test]
fn fairness_over_a_nested_choice_asks_for_one_change_not_one_at_each_level() {
    // `A` leaves `z` unsaid. It keeps `x` and flips `y`, so it is enabled by the change to `y`.
    let choices = [
        "x' = x /\\ (y' = 1 - y \\/ y' = y)",
        "x' = x /\\ \\E v \\in {1 - y} : y' = v",
        "(\\E v \\in {x} : x' = v) /\\ \\E v \\in {1 - y} : y' = v",
    ];
    for a in choices {
        let check = |live: &str, tlc: Tlc| {
            let tla = format!(
                "---- MODULE T ----\nEXTENDS Integers\nVARIABLES x, y, z\nxy == <<x, y>>\n\
                 Init == x = 0 /\\ y = 0 /\\ z = 0\nA == {a}\n\
                 W == \\/ z' = 1 - z /\\ UNCHANGED <<x, y>>\n     \
                 \\/ x' = 1 - x /\\ UNCHANGED <<y, z>>\n     \
                 \\/ y' = 1 - y /\\ UNCHANGED <<x, z>>\n\
                 Spec == Init /\\ [][W]_<<x, y, z>>\nLive == {live}\n====\n"
            );
            assert_ends_as_tlc(&format!("{a}: {live}"), &tla, LIVE_CFG, tlc);
        };
        check("WF_xy(A) => <>(y = 1)", Tlc::Ok(8));
        check("WF_xy(A)", Tlc::Liveness);
        check("WF_x(A)", Tlc::Ok(8));
    }
}

#[test]
fn fairness_compares_what_an_action_keeps_wherever_its_binders_are_written() {
    // `L` keeps `Copy(x)`, which binds `i` as `A`'s choice does, so inside the choice it is
    // written with another name.
    let check = |live: &str, tlc: Tlc| {
        let tla = format!(
            "---- MODULE T ----\nEXTENDS Integers\nVARIABLES x, y, z\n\
             ---- MODULE Low ----\nEXTENDS Integers\nVARIABLES c, d, y\n\
             A == \\E i \\in {{1 - y}} : y' = i /\\ d' = d /\\ UNCHANGED c\n\
             Fair == WF_<<c, y>>(A)\n====\n\
             Copy(f) == [i \\in {{0}} |-> f[i]]\n\
             L == INSTANCE Low WITH c <- Copy(x), d <- x\n\
             Init == x = [k \\in {{0}} |-> 0] /\\ y = 0 /\\ z = 0\n\
             W == \\/ z' = 1 - z /\\ UNCHANGED <<x, y>>\n     \
             \\/ y' = 1 - y /\\ UNCHANGED <<x, z>>\n\
             Spec == Init /\\ [][W]_<<x, y, z>>\nLive == {live}\n====\n"
        );
        assert_ends_as_tlc(live, &tla, LIVE_CFG, tlc);
    };
    check("L!Fair => <>(y = 1)", Tlc::Ok(4));
    check("L!Fair", Tlc::Liveness);
}

#[test]
fn fairness_compares_what_an_action_keeps_under_any_binder_names() {
    // `c` stands for a comprehension. Passing `s` to `Set` renames the comprehension's own `s`
    // in the action and not in the subscript.
    let check = |live: &str, tlc: Tlc| {
        let tla = format!(
            "---- MODULE T ----\nEXTENDS Integers\n\
             ---- MODULE Low ----\nEXTENDS Integers\nVARIABLES c, d, y\n\
             Set(v) == y' = v /\\ d' = d /\\ UNCHANGED c\n\
             A == \\E s \\in {{1 - y}} : Set(s)\n\
             Fair == WF_<<c, y>>(A)\n====\n\
             VARIABLES x, w, z\n\
             L == INSTANCE Low WITH c <- {{x + s : s \\in {{0}}}}, d <- w, y <- z\n\
             Init == x = 0 /\\ w = 0 /\\ z = 0\n\
             V == \\/ w' = 1 - w /\\ UNCHANGED <<x, z>>\n     \
             \\/ z' = 1 - z /\\ UNCHANGED <<x, w>>\n\
             Spec == Init /\\ [][V]_<<x, w, z>>\nLive == {live}\n====\n"
        );
        assert_ends_as_tlc(live, &tla, LIVE_CFG, tlc);
    };
    check("L!Fair => <>(z = 1)", Tlc::Ok(4));
    check("L!Fair", Tlc::Liveness);
}

#[test]
fn record_built_in_place_is_tested_field_by_field() {
    let model = r#"
---- MODULE T ----
EXTENDS Integers
Workers == {"w1", "w2"}
Mk(w) == [type |-> "a", o |-> w]
Locks == [type : {"a"}, o : Workers]
Msg == Locks \cup [type : {"b"}, n : {0, 1}]
VARIABLE owner
Init == owner = {init}
Next == owner' = owner
Inv == {inv}
====
"#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";
    let values = [
        r#"[type |-> "a", o |-> owner]"#,
        r#"[[type |-> "a", o |-> "w1"] EXCEPT !.o = owner]"#,
        r#"Mk(owner)"#,
        r#"(IF owner = "zz" THEN [type |-> "b", n |-> 0] ELSE [type |-> "a", o |-> owner])"#,
        r#"(CASE owner = "zz" -> [type |-> "b", n |-> 0] [] OTHER -> Mk(owner))"#,
        r#"(LET m == Mk(owner) IN m)"#,
        // A definition may use the ones before it.
        r#"(LET a == owner b == Mk(a) IN b)"#,
    ];
    let sets = ["Msg", "Locks", r#"UNION {Locks, [type : {"b"}, n : {0, 1}]}"#];
    for value in values {
        for set in sets {
            for (init, member) in [(r#""w1""#, true), (r#""none""#, false)] {
                for (op, holds) in [(r"\in", member), (r"\notin", !member)] {
                    let inv = format!("{value} {op} {set}");
                    let tla = model.replace("{init}", init).replace("{inv}", &inv);
                    let tlc = if holds { Tlc::Ok(1) } else { Tlc::Invariant };
                    assert_ends_as_tlc(&format!("{inv} with {init}"), &tla, cfg, tlc);
                }
            }
        }
    }
    // Field names must be the set's, and a set-valued field is a subset.
    for (inv, holds) in [
        (r#"[o |-> owner, n |-> 0] \in Locks"#, false),
        (r#"[held |-> {owner}] \in [held : SUBSET Workers]"#, false),
        (r#"[by |-> [o |-> owner]] \in [by : [o : Workers]]"#, false),
        (r#"[o |-> owner] \in {m \in [o : {"none", "w1"}] : m.o \in Workers}"#, false),
    ] {
        let tla = model.replace("{init}", r#""none""#).replace("{inv}", inv);
        let tlc = if holds { Tlc::Ok(1) } else { Tlc::Invariant };
        assert_ends_as_tlc(inv, &tla, cfg, tlc);
    }
}

/// `T` with the one variable `x`, where `L` is `Low`, whose variables are `c` and `d`, under
/// `with`. Running an action of `Low` says all there is of `T`'s state.
fn instanced_model(a: &str, sub: &str, with: &str, next: &str, live: &str) -> String {
    format!(
        "---- MODULE T ----\nEXTENDS Integers\n\
         ---- MODULE Low ----\nEXTENDS Integers\nVARIABLES c, d\nA == {a}\n\
         Fair == WF_{sub}(A)\n====\n\
         VARIABLE x\nL == INSTANCE Low WITH {with}\nInit == x = 0\nNext == {next}\n\
         Spec == Init /\\ [][Next]_x /\\ WF_x(Next)\nLive == {live}\n====\n"
    )
}

/// Asserts that the fairness of `tla`'s property is refused, saying `why`.
fn assert_refuses_fairness(tla: &str, why: &str) {
    for optimize in [false, true] {
        let opts = MigrateOptions { optimize, ..Default::default() };
        let result = migrate_str(tla, Some(LIVE_CFG), &opts).unwrap();
        assert!(
            result.typecheck_errors.iter().any(|e| e.contains(why)),
            "optimize={optimize}: expected a refusal saying {why:?}, got {:?}\n{}",
            result.typecheck_errors,
            result.code
        );
    }
}

#[test]
fn an_instance_takes_its_variables_for_independent_in_its_own_fairness() {
    let flip = r"d' = 1 - d /\ UNCHANGED c";
    let check = |sub: &str, next: &str, live: &str, tlc: Tlc| {
        let tla = instanced_model(flip, sub, "c <- x + 0, d <- x", next, live);
        assert_ends_as_tlc(&format!("WF_{sub}, {next}: {live}"), &tla, LIVE_CFG, tlc);
    };
    // `A` flips `d` and keeps `c`, which no step of `T` can do to `x` and `x + 0`: it is enabled
    // all the same, and no step is one.
    check("<<c, d>>", "x' = 1 - x", "L!Fair", Tlc::Liveness);
    // No step of `A` changes `c`, so `WF_c(A)` says nothing, though `x` does change.
    check("c", "x' = x", "L!Fair", Tlc::Ok(1));
    check("c", "x' = x", "~L!Fair", Tlc::Liveness);
    // Two variables that stand for one would pass for one.
    let one = instanced_model(flip, "<<c, d>>", "c <- x, d <- x", "UNCHANGED x", "L!Fair");
    assert_refuses_fairness(&one, "don't each stand for one of the model's");
}

#[test]
fn fairness_in_a_property_refuses_a_next_value_for_more_than_a_variable() {
    // Written in `T`, `ENABLED` is over `T`'s variables, so these next values rule each other out.
    let why = "gives a next value to something that isn't a variable";
    let next = r"y' = 1 - y /\ x' = x";
    for a in [
        r"x' = 1 - x /\ UNCHANGED (x + 0)",
        r"x' = 1 - x /\ (x % 2)' = x % 2",
        r"x' = 1 - x /\ {x}' = {x}",
    ] {
        // With `y` unsaid, and with every variable said.
        for a in [a.to_string(), format!(r"{a} /\ y' = y")] {
            assert_refuses_fairness(&fairness_model(&a, next, "WF_x(A) => <>(x = 1)"), why);
        }
    }
    let flip = r"d' = 1 - d /\ UNCHANGED c";
    let outer = instanced_model(flip, "d", "c <- x + 0, d <- x", "x' = 1 - x", "WF_x(L!A)");
    assert_refuses_fairness(&outer, why);
}

#[test]
fn fairness_in_a_property_keeps_a_variable_a_temporal_quantifier_binds() {
    // The fairness says nothing of `y`, so it is written out, over `x` and `s`.
    let tla = "---- MODULE T ----\nEXTENDS Integers\nVARIABLES x, y\nInit == x = 0 /\\ y = 0\n\
         Next == x' = 1 - x /\\ y' = y\nSpec == Init /\\ [][Next]_<<x, y>> /\\ WF_x(Next)\n\
         Live == \\EE s : /\\ s \\in 0..1\n                /\\ s = 0\n\
         \x20               /\\ [][s' = s /\\ x' = 1 - x]_<<x, s>>\n\
         \x20               /\\ WF_<<x, s>>(s' = s /\\ x' = 1 - x)\n====\n";
    let result = migrate_str(tla, Some(LIVE_CFG), &MigrateOptions::default()).unwrap();
    assert!(result.typecheck_errors.is_empty(), "{:?}\n{}", result.typecheck_errors, result.code);
    let report = check_migrated("migrated.spock", &result.code);
    assert_eq!(report.outcome, Outcome::Ok, "{}", result.code);
}

#[test]
fn a_parameter_named_as_a_variable_gives_it_no_next_value() {
    // `Flip`'s `y` is whatever it is applied to, so `A` leaves the variable `y` unsaid. TLA+ lets
    // that be anything, so `A` can always change `y`, where running it would keep `y`.
    let tla = "---- MODULE T ----\nEXTENDS Integers\n\
         ---- MODULE Lib ----\nEXTENDS Integers\nFlip(y) == y' = 1 - y\n====\n\
         INSTANCE Lib\nVARIABLES x, y\nvars == <<x, y>>\nInit == x = 0 /\\ y = 0\n\
         A == Flip(x) /\\ x' = 1 - x\nNext == x' = 1 - x /\\ y' = y\n\
         Spec == Init /\\ [][Next]_vars /\\ WF_vars(Next)\nLive == WF_y(A)\n====\n";
    assert_refuses_fairness(tla, "leaves `y` unsaid");
}

#[test]
fn a_comparison_tested_against_a_set_is_parenthesized() {
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";
    for set in ["BOOLEAN", "{TRUE}"] {
        let tla = format!(
            "---- MODULE T ----\nEXTENDS Integers\nVARIABLE owner\nInit == owner = \"w1\"\n\
             Next == owner' = owner\nInv == [n |-> owner = \"w1\"] \\in [n : {set}]\n====\n"
        );
        assert_ends_as_tlc(set, &tla, cfg, Tlc::Ok(1));
    }
}
