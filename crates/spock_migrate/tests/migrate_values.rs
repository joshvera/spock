//! Runtime values and finite domains are different even when TLA+ uses the same literals.
use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

fn run(tla: &str, cfg: &str) -> spock_engine::Report {
    let result = migrate_str(tla, Some(cfg), &MigrateOptions::default()).unwrap();
    assert!(result.typecheck_errors.is_empty(), "{:?}\n{}", result.typecheck_errors, result.code);
    let program = spock_types::load("domain.spock", &result.code, None)
        .unwrap_or_else(|err| panic!("{err:?}\n{}", result.code));
    let report = check(&program, &Options::exact());
    assert!(report.unchecked.is_empty(), "{}", result.code);
    report
}

#[test]
fn sentinel_in_a_record_does_not_enlarge_the_set_of_keys() {
    let tla = r#"
---- MODULE Addresses ----
CONSTANT Keys
VARIABLES row, history
Init == row = [key |-> "-"] /\ history = [k \in Keys |-> FALSE]
Next == \E k \in Keys : /\ row' = [key |-> k]
                        /\ history' = [history EXCEPT ![k] = TRUE]
Safe == "-" \notin DOMAIN history /\ (row.key = "-" \/ history[row.key])
TooStrong == row.key # "b"
====
"#;
    let cfg = "CONSTANT Keys = {\"a\", \"b\"}\nINIT Init\nNEXT Next\nINVARIANT Safe\n";
    let r = run(tla, cfg);
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!(r.distinct, 5);
    assert!(matches!(
        run(tla, &cfg.replace("Safe", "TooStrong")).outcome,
        Outcome::InvariantViolated { .. }
    ));
}

#[test]
fn explicit_initial_values_still_obey_membership_guards() {
    let tla = r#"
---- MODULE Guarded ----
VARIABLES sent, received
Init == /\ sent \in SUBSET {1,2}
        /\ sent = {}
        /\ received \in SUBSET sent
Next == UNCHANGED <<sent,received>>
Safe == sent = {} /\ received = {}
====
"#;
    let r = run(tla, "INIT Init\nNEXT Next\nINVARIANT Safe\nCHECK_DEADLOCK FALSE\n");
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!(r.distinct, 1);
}

#[test]
fn user_defined_max_keeps_its_empty_case() {
    let tla = r#"
---- MODULE MaxTest ----
EXTENDS Integers
VARIABLE seen
Max(S) == IF S = {} THEN 0 ELSE CHOOSE m \in S : \A s \in S : s <= m
Init == seen = {}
Next == seen' = seen \cup {1}
Safe == Max(seen) = IF seen = {} THEN 0 ELSE 1
====
"#;
    assert_eq!(run(tla, "INIT Init\nNEXT Next\nINVARIANT Safe\n").outcome, Outcome::Ok);
}

#[test]
fn dynamic_tuple_index_retains_the_nested_pair_type() {
    let tla = r#"
---- MODULE Bounds ----
EXTENDS Integers
VARIABLE x
Ranges == << <<1,2>>, <<3,4>> >>
Init == x = 1
Next == x' = 3 - x
Safe == Ranges[x][2] = 2 * x
====
"#;
    assert_eq!(run(tla, "INIT Init\nNEXT Next\nINVARIANT Safe\n").outcome, Outcome::Ok);
}

#[test]
fn conditional_set_union_keeps_sequences_of_different_lengths() {
    let tla = r#"
---- MODULE Plans ----
EXTENDS Sequences
CONSTANTS Tasks, Unique
VARIABLE plan
Plans == LET t == CHOOSE k \in Tasks : TRUE
         IN {<<t>>} \cup (IF Unique THEN {} ELSE {<<t,t>>})
Init == plan \in Plans
Next == UNCHANGED plan
Safe == Len(plan) = 1
====
"#;
    let cfg = "CONSTANT Tasks = {a,b}\nCONSTANT Unique = TRUE\nINIT Init\nNEXT Next\nINVARIANT Safe\nCHECK_DEADLOCK FALSE\n";
    assert_eq!(run(tla, cfg).outcome, Outcome::Ok);
    let faulty = cfg.replacen("TRUE", "FALSE", 1);
    assert!(matches!(run(tla, &faulty).outcome, Outcome::InvariantViolated { .. }));
}

#[test]
fn named_record_domain_keeps_nested_set_operators_reachable() {
    let tla = r#"
---- MODULE Choices ----
VARIABLE context
Choices == {"a", "b", "c"}
Inputs == [full : Choices, limited : {"a", "b"}]
Init == context \in Inputs
Next == UNCHANGED context
Safe == context.limited # "c"
====
"#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Safe\nCHECK_DEADLOCK FALSE\n";
    let r = run(tla, cfg);
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!(r.distinct, 6);
}

#[test]
fn overlapping_model_values_keep_distinct_domain_memberships() {
    let tla = r#"
---- MODULE Members ----
CONSTANT Servers, Voters
VARIABLE node
Init == node \in Servers
Next == UNCHANGED node
Safe == node \in Voters
====
"#;
    let cfg = "CONSTANT Servers = {s1,s2,s3}\nCONSTANT Voters = {s1,s2}\nINIT Init\nNEXT Next\nINVARIANT Safe\nCHECK_DEADLOCK FALSE\n";
    assert!(matches!(run(tla, cfg).outcome, Outcome::InvariantViolated { .. }));
    let full = cfg.replace("{s1,s2}", "{s1,s2,s3}");
    let r = run(tla, &full);
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!(r.distinct, 3);
}

#[test]
fn record_constructor_accepts_a_sentinel_outside_the_input_union() {
    let tla = r#"
---- MODULE Reports ----
EXTENDS Naturals
CONSTANT Files
VARIABLES reads, evidence
Epochs == 1..2
Ids == Epochs \X Files
NoId == <<0, CHOOSE f \in Files : TRUE>>
Report(origin, size) == [origin |-> origin, size |-> size]
Generated == {Report("system", n) : n \in {1, 2}}
Inputs == Generated \cup {Report("user", 1)}
NoneYet == Report("none", 0)
Init == /\ reads = [id |-> NoId]
        /\ evidence = NoneYet
Next == \E r \in Inputs : /\ evidence' = r
                          /\ UNCHANGED reads
TypeOK == /\ reads \in [id: Ids \cup {NoId}]
          /\ evidence \in Inputs \cup {NoneYet}
Safe == evidence.origin # "user"
====
"#;
    let cfg = "CONSTANT Files = {f1}\nINIT Init\nNEXT Next\nINVARIANT TypeOK\n";
    let r = run(tla, cfg);
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!(r.distinct, 4);
    assert!(matches!(
        run(tla, &format!("{cfg}INVARIANT Safe\n")).outcome,
        Outcome::InvariantViolated { .. }
    ));
}
