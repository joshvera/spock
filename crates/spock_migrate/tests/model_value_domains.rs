use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_str};

#[test]
fn sharing_model_values_keeps_each_domain_exact() {
    // Equal and overlapping voter populations are ordinary sets of the same
    // model values. The storage type can span a larger domain than TypeOK.
    let tla = r"---- MODULE Membership ----
EXTENDS FiniteSets
CONSTANTS Voters, Leaders, Replicas, Other, Atom
VARIABLE voter
Init == voter \in Voters
Next == voter' \in Replicas
Exact == /\ Voters = Leaders
         /\ Cardinality(Voters) = 2
         /\ Cardinality(Replicas) = 2
         /\ Cardinality(Voters \cap Replicas) = 1
         /\ Cardinality(Other) = 2
         /\ Cardinality(Atom) = 1
TypeOK == voter \in Voters
====";
    for optimize in [true, false] {
        let run = |invariant| {
            let cfg = format!(
                "CONSTANTS Voters = {{s1, s2}} Leaders = {{s2, s1}} Replicas = {{s2, s3}}\n\
                 Other = {{s3, s4}} Atom = {{unrelated}}\n\
                 INIT Init\nNEXT Next\nINVARIANT {invariant}\n"
            );
            let m =
                migrate_str(tla, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            let p = spock_types::load("sets.spock", &m.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            r
        };
        let exact = run("Exact");
        assert_eq!(exact.outcome, Outcome::Ok);
        assert_eq!(exact.distinct, 3);
        assert!(
            matches!(run("TypeOK").outcome, Outcome::InvariantViolated { trace, .. } if trace.len() == 2)
        );
    }
}

#[test]
fn opaque_process_ids_and_named_none_preserve_identity() {
    let source = r"---- MODULE ProcIds ----
EXTENDS FiniteSets
CONSTANTS Main, Other, None
ASSUME Cardinality({Main, Other, None}) = 3
VARIABLES pc, owner
ProcSet == {Main} \cup {Other}
Init == /\ pc = [p \in ProcSet |-> p = Main]
        /\ owner = None
Next == /\ owner' \in ProcSet
        /\ UNCHANGED pc
Good == /\ DOMAIN pc = ProcSet
        /\ None \notin ProcSet
        /\ pc[Main] /\ ~pc[Other]
        /\ owner \in {Main, Other, None}
Bad == owner # Other
====";
    for optimize in [true, false] {
        let run = |invariant| {
            let cfg = format!(
                "CONSTANTS Main = Main Other = Other None = None\n\
                 INIT Init\nNEXT Next\nINVARIANT {invariant}\n"
            );
            let m =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            let p = spock_types::load("proc.spock", &m.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            r
        };
        let good = run("Good");
        assert_eq!(good.outcome, Outcome::Ok);
        assert_eq!(good.distinct, 3);
        assert!(
            matches!(run("Bad").outcome, Outcome::InvariantViolated { trace, .. } if trace.len() == 2)
        );
    }
}

#[test]
fn a_standalone_sentinel_still_extends_numeric_values() {
    let source = r"---- MODULE OptionValues ----
EXTENDS Naturals
CONSTANT None
VARIABLE value
Init == value = None
Next == value' = 1 \/ value' = 2
TypeOK == value \in (1..2) \cup {None}
====";
    let cfg = "CONSTANT None = None\nINIT Init\nNEXT Next\nINVARIANT TypeOK\n";
    let m = migrate_str(source, Some(cfg), &MigrateOptions::default()).unwrap();
    assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
    assert!(m.code.contains("Option<"), "{}", m.code);
    let p = spock_types::load("option.spock", &m.code, None).unwrap();
    let r = check(&p, &Options { workers: 1, ..Options::exact() });
    assert_eq!(r.outcome, Outcome::Ok);
    assert_eq!(r.distinct, 3);
    assert!(r.unchecked.is_empty());
}

#[test]
fn singleton_processes_at_both_ends_of_a_union_keep_their_identity() {
    let source = r"---- MODULE ProcessUnion ----
EXTENDS FiniteSets
CONSTANTS Main, Workers, Extras, Scheduler, Nobody
VARIABLES owner, running, who
Joiners == {Main} \cup Extras
Processes == {Main} \cup Workers \cup Extras \cup {Scheduler}
ASSUME Cardinality(Workers \cup Joiners \cup {Scheduler, Nobody}) = 5
Init == /\ owner = Nobody
        /\ who = [p \in Workers |-> Nobody]
        /\ running = [p \in Processes |-> p = Main]
Next == /\ owner' \in Processes
        /\ who' = [p \in Workers |-> Main]
        /\ UNCHANGED running
Good == /\ Cardinality(Processes) = 4 /\ Nobody \notin Processes
        /\ Cardinality(Workers) = 1 /\ Cardinality(Extras) = 1
        /\ ~running[Scheduler] /\ running[Main]
        /\ Scheduler \notin Joiners /\ Main \notin Workers
        /\ (\A p \in Workers: who[p] \in {Nobody, Main})
Bad == owner # Scheduler
====";
    for optimize in [true, false] {
        for invariant in ["Good", "Bad"] {
            let cfg = format!(
                "CONSTANTS Main = Main Workers = {{w1}} Extras = {{e1}} Scheduler = Scheduler Nobody = Nobody\n\
                 INIT Init\nNEXT Next\nINVARIANT {invariant}\n"
            );
            let m =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            let p = spock_types::load("union.spock", &m.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            if invariant == "Good" {
                assert_eq!(r.outcome, Outcome::Ok);
                assert_eq!(r.distinct, 5);
            } else {
                assert!(
                    matches!(r.outcome, Outcome::InvariantViolated { trace, .. } if trace.len() == 2)
                );
            }
        }
    }
}

#[test]
fn optional_lookups_preserve_the_domain_of_a_map_argument() {
    let source = r"---- MODULE Consumer ----
CONSTANTS Clients, Nil
VARIABLE current
Slot == [owner: Clients \cup {Nil}]
TypeOK == current \in Slot
Owners(m) == IF current.owner = Nil THEN 0 ELSE m[current.owner]
Active == [c \in Clients |-> 1]
Init == current = [owner |-> Nil]
Next == \E c \in Clients: current' = [owner |-> c]
Good == Owners(Active) = (IF current.owner = Nil THEN 0 ELSE 1)
Bad == Owners(Active) = 0
====";
    for optimize in [true, false] {
        let run = |spec: &str, invariant| {
            let cfg = format!(
                "CONSTANTS Clients = {{c1,c2}} Nil = Nil\n\
                 INIT Init\nNEXT Next\nINVARIANT {invariant}\n"
            );
            let m =
                migrate_str(spec, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            let p = spock_types::load("consumer.spock", &m.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            r
        };
        let good = run(source, "Good");
        assert_eq!(good.outcome, Outcome::Ok);
        assert_eq!(good.distinct, 3);
        assert!(
            matches!(run(source, "Bad").outcome, Outcome::InvariantViolated { trace, .. } if trace.len() == 2)
        );
        let demanded = source.replace("IF current.owner = Nil THEN 0 ELSE m", "m");
        assert!(matches!(run(&demanded, "Good").outcome, Outcome::Error { .. }));
    }
}

#[test]
fn disjoint_atom_domains_can_share_the_same_absence_value() {
    let source = r"---- MODULE SharedNil ----
CONSTANTS Values, Servers, Nil
VARIABLE leader, value
TypeOK == value \in Values \cup {Nil} /\ leader \in [Servers -> Servers \cup {Nil}]
Init == value = Nil /\ leader = [s \in Servers |-> Nil]
Next == \E v \in Values: value' = v /\ leader' = [s \in Servers |-> s]
Good == \A s \in Servers:
          /\ (leader[s] = Nil \/ leader[s] = s)
          /\ ((Nil # leader[s]) <=> (s = leader[s]))
          /\ ((leader[s] = value) <=> (s # leader[s]))
          /\ ((value # leader[s]) <=> (s = leader[s]))
Bad == \A s \in Servers: leader[s] = Nil
Demanded == (value # Nil) => value # leader[CHOOSE s \in Servers: FALSE]
====";
    for optimize in [true, false] {
        let run = |invariant| {
            let cfg = format!(
                "CONSTANTS Servers = {{s1,s2}} Values = {{v1,v2}} Nil = Nil\n\
                 INIT Init\nNEXT Next\nINVARIANT {invariant}\n"
            );
            let m =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            let p = spock_types::load("shared.spock", &m.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            r
        };
        let good = run("Good");
        assert_eq!(good.outcome, Outcome::Ok);
        assert_eq!(good.distinct, 3);
        assert!(matches!(run("Demanded").outcome, Outcome::Error { .. }));
        assert!(
            matches!(run("Bad").outcome, Outcome::InvariantViolated { trace, .. } if trace.len() == 2)
        );
    }
}

#[test]
fn fixed_model_values_compared_to_a_domain_do_not_expand_it() {
    let source = r"---- MODULE PoolTest ----
EXTENDS FiniteSets
CONSTANTS Pool, First, Twin
ASSUME First \notin Pool /\ First = Twin
VARIABLE x
Init == x = First
Next == x' \in Pool
Exact == Cardinality(Pool) = 2 /\ ((x \in Pool) <=> (x # Twin))
Bad == x = First
====";
    for optimize in [true, false] {
        let run = |tla: &str, invariant| {
            let cfg = format!(
                "CONSTANTS Pool = {{s1,s2}} First = p1 Twin = p1\n\
                 INIT Init\nNEXT Next\nINVARIANT {invariant}\n"
            );
            let m =
                migrate_str(tla, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            let p = spock_types::load("pool.spock", &m.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            r
        };
        let good = run(source, "Exact");
        assert_eq!(good.outcome, Outcome::Ok);
        assert_eq!(good.distinct, 3);
        assert!(
            matches!(run(source, "Bad").outcome, Outcome::InvariantViolated { trace, .. } if trace.len() == 2)
        );
        let impossible = source.replace(r"First \notin Pool", r"First \in Pool");
        assert!(matches!(run(&impossible, "Exact").outcome, Outcome::AssumptionViolated { .. }));
    }
}

#[test]
fn standalone_scalar_assignments_keep_model_value_identity() {
    let source = r"---- MODULE Configured ----
CONSTANTS A, Alias, Other, Separate
VARIABLE x
Init == x = A
Next == x' = Other
Good == /\ Alias = A
        /\ Other # Alias
        /\ Separate # A
        /\ x = A \/ x = Other
Bad == x = Alias
====";
    for optimize in [true, false] {
        for invariant in ["Good", "Bad"] {
            let cfg = format!(
                "CONSTANTS A = A Alias = A Other = Model2 Separate = a_atom\n\
                 INIT Init NEXT Next INVARIANT {invariant}"
            );
            let m =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(m.typecheck_errors.is_empty(), "{:?}\n{}", m.typecheck_errors, m.code);
            assert!(m.diagnostics.is_empty(), "{:?}", m.diagnostics);
            let p = spock_types::load("scalar.spock", &m.code, None).unwrap();
            let r = check(&p, &Options { workers: 1, ..Options::exact() });
            assert!(r.unchecked.is_empty());
            if invariant == "Good" {
                assert_eq!(r.outcome, Outcome::Ok);
                assert_eq!(r.distinct, 2);
            } else {
                assert!(
                    matches!(r.outcome, Outcome::InvariantViolated { trace, .. } if trace.len() == 2)
                );
            }
        }
    }
}

#[test]
fn a_map_can_store_an_atom_excluded_by_its_invariant() {
    let source = r"---- MODULE Workflow ----
CONSTANTS Workers, Ready, Working, Invalid
VARIABLE phase
Init == phase = [w \in Workers |-> Ready]
Next == \E w \in Workers :
          \/ phase' = [phase EXCEPT ![w] = Working]
          \/ phase' = [phase EXCEPT ![w] = Invalid]
TypeOK == phase \in [Workers -> {Ready, Working}]
All == \A w \in Workers : phase[w] = Ready \/ phase[w] = Working \/ phase[w] = Invalid
====";
    for optimize in [true, false] {
        for inv in ["TypeOK", "All"] {
            let cfg = format!(
                "CONSTANTS Workers = {{w1}}\nReady = Ready\nWorking = Working\nInvalid = Invalid\nINIT Init\nNEXT Next\nINVARIANT {inv}\n"
            );
            let out =
                migrate_str(source, Some(&cfg), &MigrateOptions { optimize, ..Default::default() })
                    .unwrap();
            assert!(out.typecheck_errors.is_empty(), "{:?}\n{}", out.typecheck_errors, out.code);
            let p = spock_types::load("workflow.spock", &out.code, None).unwrap();
            let report = check(&p, &Options { workers: 1, ..Options::exact() });
            match (inv, report.outcome) {
                ("TypeOK", Outcome::InvariantViolated { trace, .. }) => assert_eq!(trace.len(), 2),
                ("All", Outcome::Ok) => assert_eq!(report.distinct, 3),
                (_, other) => panic!("{other:?}\n{}", out.code),
            }
        }
    }
}
