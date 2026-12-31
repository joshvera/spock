//! End-to-end migration, optimization, and exact state-count parity tests for `spock_migrate`.

use std::path::{Path, PathBuf};

use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, cfg::parse_cfg, migrate_file, migrate_str};

fn check_migrated(code: &str) -> spock_engine::Report {
    let program = spock_types::load_all("migrated.spock", code, None)
        .unwrap_or_else(|errs| panic!("typecheck failed:\n{code}\nerrors: {errs:?}"));
    check(&program, &Options::exact())
}

#[test]
fn cfg_parser_handles_all_keywords_and_comments() {
    let cfg_src = r#"
\* Line comment
(* Nested (* block *) comment *)
SPECIFICATION Spec
CONSTANTS
    RM = {r1, r2, r3}
    N = 4
    None = None
    Ballot <- MCBallot
    Ballot <-[Voting] MCBallot
INVARIANTS TypeOK Safe
PROPERTIES Live1 Live2
CONSTRAINT Bound
ACTION_CONSTRAINT StepBound
SYMMETRY Perms
VIEW StateView
CHECK_DEADLOCK FALSE
ALIAS MyAlias
"#;
    let cfg = parse_cfg(cfg_src).expect("parse_cfg should succeed");
    assert_eq!(cfg.specification.as_deref(), Some("Spec"));
    assert_eq!(cfg.constants.len(), 5);
    assert_eq!(cfg.invariants, vec!["TypeOK", "Safe"]);
    assert_eq!(cfg.properties, vec!["Live1", "Live2"]);
    assert_eq!(cfg.constraints, vec!["Bound"]);
    assert_eq!(cfg.action_constraints, vec!["StepBound"]);
    assert_eq!(cfg.symmetry.as_deref(), Some("Perms"));
    assert_eq!(cfg.view.as_deref(), Some("StateView"));
    assert_eq!(cfg.check_deadlock, Some(false));
    assert_eq!(cfg.alias.as_deref(), Some("MyAlias"));
}

#[test]
fn die_hard_exact_parity_and_primed_topo_sort() {
    let tla = r#"
---- MODULE DieHard ----
EXTENDS Naturals
VARIABLES big, small

TypeOK == /\ small \in 0..3
          /\ big \in 0..5

Init == /\ big = 0
        /\ small = 0

Min(m, n) == IF m < n THEN m ELSE n

FillSmall == /\ small' = 3 /\ big' = big
FillBig   == /\ big' = 5 /\ small' = small
EmptySmall == /\ small' = 0 /\ big' = big
EmptyBig   == /\ big' = 0 /\ small' = small
SmallToBig == /\ big' = Min(big + small, 5)
              /\ small' = small - (big' - big)
BigToSmall == /\ small' = Min(big + small, 3)
              /\ big' = big - (small' - small)

Next == FillSmall \/ FillBig \/ EmptySmall \/ EmptyBig \/ SmallToBig \/ BigToSmall
Spec == Init /\ [][Next]_<<big, small>>
NotSolved == big # 4
====
"#;
    let cfg = "SPECIFICATION Spec\nINVARIANTS TypeOK NotSolved\n";
    let res = migrate_str(tla, Some(cfg), &MigrateOptions::default()).unwrap();
    assert!(res.formatted, "output must format cleanly");
    assert!(res.typecheck_errors.is_empty(), "errors: {:?}\n{}", res.typecheck_errors, res.code);
    assert!(res.code.contains("big: 0..=5"));
    assert!(res.code.contains("small: 0..=3"));
    assert!(!res.code.contains("State::type_ok"), "TypeOK should be elided statically");

    let report = check_migrated(&res.code);
    assert_eq!(report.distinct, 14);
    assert_eq!(report.depth, 7);
    match report.outcome {
        Outcome::InvariantViolated { name, trace } => {
            assert_eq!(name, "State::not_solved");
            assert_eq!(trace.len(), 7);
        }
        other => panic!("expected InvariantViolated, got {other:?}"),
    }
}

#[test]
fn two_phase_enums_tagged_messages_and_exact_parity() {
    let tla = r#"
---- MODULE TwoPhase ----
CONSTANT RM
VARIABLES rmState, tmState, tmPrepared, msgs

Message == [type : {"Prepared"}, rm : RM] \cup [type : {"Commit", "Abort"}]

TPTypeOK ==
  /\ rmState \in [RM -> {"working", "prepared", "committed", "aborted"}]
  /\ tmState \in {"init", "committed", "aborted"}
  /\ tmPrepared \subseteq RM
  /\ msgs \subseteq Message

TPInit ==
  /\ rmState = [rm \in RM |-> "working"]
  /\ tmState = "init"
  /\ tmPrepared = {}
  /\ msgs = {}

TMRcvPrepared(rm) ==
  /\ tmState = "init"
  /\ [type |-> "Prepared", rm |-> rm] \in msgs
  /\ tmPrepared' = tmPrepared \cup {rm}
  /\ UNCHANGED <<rmState, tmState, msgs>>

TMCommit ==
  /\ tmState = "init"
  /\ tmPrepared = RM
  /\ tmState' = "committed"
  /\ msgs' = msgs \cup {[type |-> "Commit"]}
  /\ UNCHANGED <<rmState, tmPrepared>>

TMAbort ==
  /\ tmState = "init"
  /\ tmState' = "aborted"
  /\ msgs' = msgs \cup {[type |-> "Abort"]}
  /\ UNCHANGED <<rmState, tmPrepared>>

RMPrepare(rm) ==
  /\ rmState[rm] = "working"
  /\ rmState' = [rmState EXCEPT ![rm] = "prepared"]
  /\ msgs' = msgs \cup {[type |-> "Prepared", rm |-> rm]}
  /\ UNCHANGED <<tmState, tmPrepared>>

RMChooseToAbort(rm) ==
  /\ rmState[rm] = "working"
  /\ rmState' = [rmState EXCEPT ![rm] = "aborted"]
  /\ UNCHANGED <<tmState, tmPrepared, msgs>>

RMRcvCommitMsg(rm) ==
  /\ [type |-> "Commit"] \in msgs
  /\ rmState' = [rmState EXCEPT ![rm] = "committed"]
  /\ UNCHANGED <<tmState, tmPrepared, msgs>>

RMRcvAbortMsg(rm) ==
  /\ [type |-> "Abort"] \in msgs
  /\ rmState' = [rmState EXCEPT ![rm] = "aborted"]
  /\ UNCHANGED <<tmState, tmPrepared, msgs>>

TPNext ==
  \/ TMCommit \/ TMAbort
  \/ \E rm \in RM :
       TMRcvPrepared(rm) \/ RMPrepare(rm) \/ RMChooseToAbort(rm)
         \/ RMRcvCommitMsg(rm) \/ RMRcvAbortMsg(rm)

TPSpec == TPInit /\ [][TPNext]_<<rmState, tmState, tmPrepared, msgs>>
====
"#;
    let cfg = "CONSTANT RM = {r1, r2, r3}\nINVARIANT TPTypeOK\nSPECIFICATION TPSpec\n";
    let res = migrate_str(tla, Some(cfg), &MigrateOptions::default()).unwrap();
    assert!(res.typecheck_errors.is_empty(), "errors: {:?}\n{}", res.typecheck_errors, res.code);
    assert!(res.code.contains("type Message ="));
    assert!(res.code.contains("all rm: RM"));

    let report = check_migrated(&res.code);
    assert!(matches!(report.outcome, Outcome::Ok), "{:?}", report.outcome);
    assert_eq!(report.distinct, 288);
    assert_eq!(report.depth, 11);
}

#[test]
fn sentinel_option_and_tag_set_splitting_opt_vs_no_opt() {
    let tla = r#"
---- MODULE MiniPaxos ----
EXTENDS Integers
CONSTANT Value, Acceptor
Ballot == 0..1
None == CHOOSE v : v \notin Value

Message ==
       [type : {"1a"}, bal : Ballot]
  \cup [type : {"1b"}, acc : Acceptor, bal : Ballot, mval : Value \cup {None}]

VARIABLES maxBal, maxVal, msgs

TypeOK ==
  /\ maxBal \in [Acceptor -> Ballot \cup {-1}]
  /\ maxVal \in [Acceptor -> Value \cup {None}]
  /\ msgs \subseteq Message

Init ==
  /\ maxBal = [a \in Acceptor |-> -1]
  /\ maxVal = [a \in Acceptor |-> None]
  /\ msgs = {}

Send(m) == msgs' = msgs \cup {m}

Phase1a(b) ==
  /\ Send([type |-> "1a", bal |-> b])
  /\ UNCHANGED <<maxBal, maxVal>>

Phase1b(a) ==
  /\ \E m \in msgs :
       /\ m.type = "1a"
       /\ m.bal > maxBal[a]
       /\ maxBal' = [maxBal EXCEPT ![a] = m.bal]
       /\ Send([type |-> "1b", acc |-> a, bal |-> m.bal, mval |-> maxVal[a]])
  /\ UNCHANGED maxVal

Next == (\E b \in Ballot : Phase1a(b)) \/ (\E a \in Acceptor : Phase1b(a))
Spec == Init /\ [][Next]_<<maxBal, maxVal, msgs>>
====
"#;
    let cfg = "CONSTANTS Acceptor = {a1, a2}\nValue = {v1}\nSPECIFICATION Spec\nINVARIANT TypeOK\n";

    // Optimized: tag-set splitting + sentinel collapse to Option<Value>
    let opt_res = migrate_str(tla, Some(cfg), &MigrateOptions::default()).unwrap();
    assert!(
        opt_res.typecheck_errors.is_empty(),
        "opt errors: {:?}\n{}",
        opt_res.typecheck_errors,
        opt_res.code
    );
    assert!(opt_res.code.contains("msgs_1a: Set<"));
    assert!(opt_res.code.contains("msgs_1b: Set<"));
    assert!(opt_res.code.contains("Option<Value>"));
    let opt_report = check_migrated(&opt_res.code);

    // Unoptimized: single tagged enum `Set<Message>` with `require let`
    let raw_opts = MigrateOptions { optimize: false, ..MigrateOptions::default() };
    let raw_res = migrate_str(tla, Some(cfg), &raw_opts).unwrap();
    assert!(
        raw_res.typecheck_errors.is_empty(),
        "raw errors: {:?}\n{}",
        raw_res.typecheck_errors,
        raw_res.code
    );
    assert!(raw_res.code.contains("msgs: Set<Message>"));
    let raw_report = check_migrated(&raw_res.code);

    // Optimization must preserve exact distinct state count and depth!
    assert_eq!(opt_report.distinct, raw_report.distinct);
    assert_eq!(opt_report.depth, raw_report.depth);
}

#[test]
fn tlaplus_examples_corpus_exact_parity() {
    let examples_dir = PathBuf::from(std::env::var("HOME").unwrap_or_default())
        .join("Developer/github.com/tlaplus/Examples/main/specifications");
    if !examples_dir.exists() {
        // CI without local tlaplus/Examples checkout skips cleanly.
        return;
    }

    // (tla_rel, cfg_rel, expected_ok, expected_distinct, expected_depth)
    let cases: &[(&str, &str, bool, u64, u32)] = &[
        ("DieHard/DieHard.tla", "DieHard/DieHard.cfg", false, 14, 7),
        (
            "SpecifyingSystems/HourClock/HourClock.tla",
            "SpecifyingSystems/HourClock/HourClock.cfg",
            true,
            12,
            1,
        ),
        ("transaction_commit/TCommit.tla", "transaction_commit/TCommit.cfg", true, 34, 7),
        ("transaction_commit/TwoPhase.tla", "transaction_commit/TwoPhase.cfg", true, 288, 11),
        ("ewd840/EWD840.tla", "ewd840/EWD840.cfg", true, 302, 9),
        ("locks_auxiliary_vars/Peterson.tla", "locks_auxiliary_vars/Peterson.cfg", true, 42, 11),
        ("locks_auxiliary_vars/Lock.tla", "locks_auxiliary_vars/Lock.cfg", true, 12, 5),
        (
            "MissionariesAndCannibals/MissionariesAndCannibals.tla",
            "MissionariesAndCannibals/MissionariesAndCannibals.cfg",
            false,
            61,
            12,
        ),
        (
            "DiningPhilosophers/DiningPhilosophers.tla",
            "DiningPhilosophers/DiningPhilosophers.cfg",
            true,
            58,
            6,
        ),
        (
            "SpecifyingSystems/AsynchronousInterface/Channel.tla",
            "SpecifyingSystems/AsynchronousInterface/Channel.cfg",
            true,
            12,
            2,
        ),
        ("allocator/SimpleAllocator.tla", "allocator/SimpleAllocator.cfg", true, 400, 6),
        ("ewd426/TokenRing.tla", "ewd426/TokenRing.cfg", true, 46656, 1),
        ("GameOfLife/GameOfLife.tla", "GameOfLife/GameOfLife.cfg", true, 65536, 1),
        ("CoffeeCan/CoffeeCan.tla", "CoffeeCan/CoffeeCan100Beans.cfg", true, 5150, 1),
        ("Paxos/MCVoting.tla", "Paxos/MCVoting.cfg", true, 77, 11),
        ("Paxos/MCPaxos.tla", "Paxos/MCPaxos.cfg", true, 25, 9),
        ("Paxos/MCConsensus.tla", "Paxos/MCConsensus.cfg", true, 4, 1),
        (
            "SpecifyingSystems/FIFO/MCInnerFIFO.tla",
            "SpecifyingSystems/FIFO/MCInnerFIFO.cfg",
            true,
            3864,
            11,
        ),
        (
            "SpecifyingSystems/AsynchronousInterface/AsynchInterface.tla",
            "SpecifyingSystems/AsynchronousInterface/AsynchInterface.cfg",
            true,
            12,
            2,
        ),
        (
            "SpecifyingSystems/TLC/ABCorrectness.tla",
            "SpecifyingSystems/TLC/ABCorrectness.cfg",
            true,
            20,
            3,
        ),
        ("ReadersWriters/MC.tla", "ReadersWriters/MC.cfg", true, 21527, 13),
        ("TeachingConcurrency/Simple.tla", "TeachingConcurrency/Simple.cfg", true, 723, 11),
        ("SpanningTree/SpanTree.tla", "SpanningTree/SpanTree.cfg", true, 1236, 5),
        (
            "DiningPhilosophers/DiningPhilosophersPCal.tla",
            "DiningPhilosophers/DiningPhilosophersPCal.cfg",
            true,
            67,
            29,
        ),
        ("byihive/VoucherLifeCycle.tla", "byihive/VoucherLifeCycle.cfg", true, 64, 7),
        (
            "Prisoners_Single_Switch/Prisoner.tla",
            "Prisoners_Single_Switch/Prisoner.cfg",
            true,
            16,
            5,
        ),
        (
            "Prisoners_Single_Switch/Prisoner.tla",
            "Prisoners_Single_Switch/PrisonerLightUnknown.cfg",
            true,
            62,
            10,
        ),
        ("StaleViewShrink/StaleShrink.tla", "StaleViewShrink/StaleShrink.cfg", true, 16848, 52),
        ("Disruptor/MCDisruptor_SPMC.tla", "Disruptor/MCDisruptor_SPMC.cfg", true, 8496, 82),
        ("bcastByz/bcastByz.tla", "bcastByz/bcastByzNoBcast.cfg", true, 45, 1),
        ("Moving_Cat_Puzzle/Cat.tla", "Moving_Cat_Puzzle/CatEvenBoxes.cfg", true, 48, 1),
        ("barriers/Barrier.tla", "barriers/Barrier.cfg", true, 64, 7),
        ("glowingRaccoon/clean.tla", "glowingRaccoon/clean.cfg", true, 63, 10),
        (
            "ewd840/SyncTerminationDetection.tla",
            "ewd840/SyncTerminationDetection.cfg",
            true,
            129,
            1,
        ),
        (
            "SpecifyingSystems/Liveness/LiveHourClock.tla",
            "SpecifyingSystems/Liveness/LiveHourClock.cfg",
            true,
            12,
            1,
        ),
        ("byihive/VoucherCancel.tla", "byihive/VoucherCancel.cfg", true, 4199, 11),
        ("DieHard/MCDieHarder.tla", "DieHard/MCDieHarder.cfg", false, 14, 7),
        ("Chameneos/Chameneos.tla", "Chameneos/Chameneos.cfg", true, 34534, 13),
        (
            "CigaretteSmokers/CigaretteSmokers.tla",
            "CigaretteSmokers/CigaretteSmokers.cfg",
            true,
            6,
            2,
        ),
        (
            "SlidingPuzzles/SlidingPuzzles.tla",
            "SlidingPuzzles/SlidingPuzzles.cfg",
            false,
            24005,
            117,
        ),
        (
            "tower_of_hanoi/Hanoi.toolbox/Model_1/MC.tla",
            "tower_of_hanoi/Hanoi.toolbox/Model_1/MC.cfg",
            false,
            233,
            32,
        ),
        ("YoYo/MCYoYoNoPruning.tla", "YoYo/MCYoYoNoPruning.cfg", true, 60, 19),
        ("YoYo/MCYoYoPruning.tla", "YoYo/MCYoYoPruning.cfg", true, 102, 31),
        (
            "N-Queens/Queens.toolbox/FourQueens/MC.tla",
            "N-Queens/Queens.toolbox/FourQueens/MC.cfg",
            false,
            40,
            5,
        ),
        (
            "N-Queens/QueensPluscal.toolbox/FourQueens/MC.tla",
            "N-Queens/QueensPluscal.toolbox/FourQueens/MC.cfg",
            false,
            40,
            5,
        ),
        ("LoopInvariance/MCBinarySearch.tla", "LoopInvariance/MCBinarySearch.cfg", true, 27953, 6),
        // TLC's 735 states (1,946 generated) use Permutations(NODE).
        // The importer stores the two nodes and fixed NoNode/Other
        // sentinels together. A type-wide permutation would be unsound.
        // Removing only SYMMETRY in sTLA+ gives 1,461 / 3,865 / 19.
        (
            "GermanProtocol/MCGermanControl.tla",
            "GermanProtocol/MCGermanControl.cfg",
            true,
            1461,
            19,
        ),
        ("allocator/SchedulingAllocator.tla", "allocator/SchedulingAllocator.cfg", true, 1690, 7),
        (
            "allocator/AllocatorImplementation.tla",
            "allocator/AllocatorImplementation.cfg",
            true,
            17701,
            16,
        ),
        ("SpecificationRefinement/bad.tla", "SpecificationRefinement/bad.cfg", false, 12, 5),
    ];

    for &(tla_rel, cfg_rel, expect_ok, exp_distinct, exp_depth) in cases {
        let tla_path = examples_dir.join(tla_rel);
        let cfg_path = examples_dir.join(cfg_rel);
        assert!(Path::new(&tla_path).exists(), "missing {}", tla_path.display());
        let res = migrate_file(&tla_path, Some(&cfg_path), &MigrateOptions::default())
            .unwrap_or_else(|e| panic!("{tla_rel}: migrate_file failed: {e}"));
        assert!(
            res.typecheck_errors.is_empty(),
            "{tla_rel}: typecheck errors: {:?}\n{}",
            res.typecheck_errors,
            res.code
        );
        let report = check_migrated(&res.code);
        if tla_rel == "GermanProtocol/MCGermanControl.tla" {
            assert_eq!(report.generated, 3865);
            assert!(report.unchecked.is_empty());
            assert!(res.code.contains("State::refinement"));
        }
        assert_eq!(
            matches!(report.outcome, Outcome::Ok),
            expect_ok,
            "{tla_rel}: unexpected outcome {:?}",
            report.outcome
        );
        assert_eq!(
            (report.distinct, report.depth),
            (exp_distinct, exp_depth),
            "{tla_rel}: state/depth mismatch"
        );
    }

    // Large-state specs verified for clean zero-error migration + typechecking.
    for &(tla_rel, cfg_rel) in &[
        ("Bakery-Boulangerie/MCBakery.tla", "Bakery-Boulangerie/MCBakery.cfg"),
        ("TeachingConcurrency/SimpleRegular.tla", "TeachingConcurrency/SimpleRegular.cfg"),
        ("barriers/Barriers.tla", "barriers/Barriers.cfg"),
    ] {
        let tla_path = examples_dir.join(tla_rel);
        let cfg_path = examples_dir.join(cfg_rel);
        let res = migrate_file(&tla_path, Some(&cfg_path), &MigrateOptions::default())
            .unwrap_or_else(|e| panic!("{tla_rel}: migrate_file failed: {e}"));
        assert!(
            res.typecheck_errors.is_empty(),
            "{tla_rel}: typecheck errors: {:?}\n{}",
            res.typecheck_errors,
            res.code
        );
    }
}

#[test]
fn sentinel_type_mismatch_does_not_fold_in_notin_guards_or_invariants_issue_76() {
    let tla = r#"
------------------------- MODULE SentinelRepro -------------------------
EXTENDS FiniteSets
CONSTANTS Users, Years, Jobs, EnforceFk
VARIABLES jobs, rows, deleted
vars == <<jobs, rows, deleted>>
Keys == Users \X Years

TypeOK ==
  /\ \A r \in rows : r.job \in Jobs /\ r.key \in Keys
  /\ deleted \subseteq Users

Init ==
  /\ jobs = [j \in Jobs |-> [phase |-> "idle", key |-> <<"none", "none">>]]
  /\ rows = {}
  /\ deleted = {}

Start(j, u, y) ==
  /\ jobs[j].phase = "idle"
  /\ u \notin deleted
  /\ jobs' = [jobs EXCEPT ![j] = [phase |-> "running", key |-> <<u, y>>]]
  /\ UNCHANGED <<rows, deleted>>

Commit(j) ==
  /\ jobs[j].phase = "running"
  /\ IF EnforceFk /\ jobs[j].key[1] \in deleted
     THEN /\ jobs' = [jobs EXCEPT ![j].phase = "failed"]
          /\ UNCHANGED rows
     ELSE /\ jobs' = [jobs EXCEPT ![j].phase = "done"]
          /\ rows' = rows \cup {[job |-> j, key |-> jobs[j].key]}
  /\ UNCHANGED deleted

Delete(u) ==
  /\ u \notin deleted
  /\ deleted' = deleted \cup {u}
  /\ rows' = {r \in rows : r.key[1] # u}
  /\ UNCHANGED jobs

Next ==
  \/ \E j \in Jobs, u \in Users, y \in Years : Start(j, u, y)
  \/ \E j \in Jobs : Commit(j)
  \/ \E u \in Users : Delete(u)

NoDeletedRows == \A r \in rows : r.key[1] \notin deleted
=============================================================================
"#;
    let cfg = r#"
CONSTANTS
  Users = {u1, u2}
  Years = {y1}
  Jobs = {j1}
  EnforceFk = TRUE
INIT Init
NEXT Next
INVARIANT TypeOK
INVARIANT NoDeletedRows
"#;
    let res = migrate_str(tla, Some(cfg), &MigrateOptions::default()).expect("migrates");
    assert!(
        !res.code.contains("ENFORCE_FK && false"),
        "Commit guard must not be silently constant-folded to false:\n{}",
        res.code
    );
    assert!(
        res.code.contains("in self.deleted"),
        "membership check against self.deleted must be preserved:\n{}",
        res.code
    );
    assert!(
        !res.code.contains("all r in self.rows {\n        true\n    }"),
        "NoDeletedRows invariant must not be folded to vacuous true:\n{}",
        res.code
    );
}

#[test]
fn migrate_int_set_membership_does_not_fold_to_false_or_narrow_range() {
    // Regression for X report (Sha256KBit31.tla): `i \in {0, 1, 2, 3}` with `i \in 0..7`
    // previously triggered heterogeneous SetLit matching (discriminant(Range) != discriminant(Int)),
    // turning membership into `false`, invariants into `false ==>`, `IF` into `if false`,
    // `TypeOK` into `&& false`, and narrowing `i` from `0..=7` to `0..=3`.
    let tla = r#"
---- MODULE Sha256KBit31 ----
EXTENDS Integers

VARIABLES i, b

KBit31(i) == IF i \in {0, 1, 2, 3} THEN 0 ELSE 1

TypeOK ==
    /\ i \in 0..7
    /\ b \in {0, 1}

Init ==
    /\ i = 0
    /\ b = KBit31(0)

Next ==
    /\ i < 7
    /\ i' = i + 1
    /\ b' = KBit31(i + 1)

LowFourBit31Clear == (i \in {0, 1, 2, 3}) => (b = 0)
HighFourBit31Set  == (i \in {4, 5, 6, 7}) => (b = 1)
====
"#;
    let cfg = r#"
INIT Init
NEXT Next
CHECK_DEADLOCK FALSE
INVARIANT TypeOK
INVARIANT LowFourBit31Clear
INVARIANT HighFourBit31Set
"#;
    for optimize in [true, false] {
        let opts = MigrateOptions { optimize, ..MigrateOptions::default() };
        let res = migrate_str(tla, Some(cfg), &opts).expect("migrates");
        assert!(
            !res.code.contains("if false"),
            "optimize={optimize}: KBit31 condition must not fold to `if false`:\n{}",
            res.code
        );
        assert!(
            !res.code.contains("false ==>"),
            "optimize={optimize}: invariant must not become vacuous `false ==>`:\n{}",
            res.code
        );
        assert!(
            !res.code.contains("&& false"),
            "optimize={optimize}: TypeOK must not fold `b \\in {{0, 1}}` to `&& false`:\n{}",
            res.code
        );
        assert!(
            !res.code.contains("i: 0..=3"),
            "optimize={optimize}: `i` must not be narrowed to `0..=3`:\n{}",
            res.code
        );
        assert!(
            res.code.contains("0..=7"),
            "optimize={optimize}: `i` must preserve `0..=7` domain:\n{}",
            res.code
        );

        // The migrated spec must parse, type-check, and pass model checking with all 8 states (i = 0..=7).
        let prog = spock_types::load_all("sha256.spock", &res.code, None).unwrap_or_else(|diags| {
            panic!("optimize={optimize}: migrated spec failed to load: {diags:?}\n{}", res.code)
        });
        let report = spock_engine::check(&prog, &spock_engine::Options::default());
        assert_eq!(
            report.outcome,
            spock_engine::Outcome::Ok,
            "optimize={optimize}: expected ok, got {:?}\n{}",
            report.outcome,
            res.code
        );
        assert_eq!(report.distinct, 8, "optimize={optimize}: expected 8 distinct states (i=0..=7)");
    }

    // Flip KBit31 to return 1 for 0..=3: LowFourBit31Clear MUST fail (proving non-vacuity!).
    let broken_tla = tla.replace("THEN 0 ELSE 1", "THEN 1 ELSE 0");
    let broken_res =
        migrate_str(&broken_tla, Some(cfg), &MigrateOptions::default()).expect("migrates");
    let broken_prog = spock_types::load_all("sha256_bad.spock", &broken_res.code, None)
        .unwrap_or_else(|diags| {
            panic!("broken spec failed to load: {diags:?}\n{}", broken_res.code)
        });
    let broken_rep = spock_engine::check(&broken_prog, &spock_engine::Options::default());
    assert!(
        matches!(broken_rep.outcome, spock_engine::Outcome::InvariantViolated { .. }),
        "LowFourBit31Clear must catch the bug, got {:?}\n{}",
        broken_rep.outcome,
        broken_res.code
    );
}

/// Migrates `tla`, checks the result, and returns the generated code with the engine's report.
fn migrate_and_check(tla: &str, cfg: &str) -> (String, spock_engine::Report) {
    let code = migrate_str(tla, Some(cfg), &MigrateOptions::default()).expect("migrates").code;
    let report = check_migrated(&code);
    (code, report)
}

#[test]
fn migrate_range_union_its_next_value_keeps_the_value() {
    // `Seats \cup {Count}` is the usual "seat or nobody": the union must not collapse to `Seats`.
    let tla = r#"
---- MODULE Fork ----
EXTENDS Naturals
CONSTANT Count
VARIABLE owner
Seats == 0..(Count - 1)
TypeOK == owner \in Seats \cup {Count}
Init == owner = Count
Next == \/ owner = Count /\ owner' \in Seats
        \/ owner # Count /\ owner' = Count
Spec == Init /\ [][Next]_owner
====
"#;
    let cfg = "SPECIFICATION Spec\nCONSTANT Count = 3\nINVARIANT TypeOK\n";
    let (code, report) = migrate_and_check(tla, cfg);
    assert_eq!(report.outcome, spock_engine::Outcome::Ok, "{code}");
    assert_eq!(report.distinct, 4, "{code}");
    assert!(code.contains("owner: 0..=COUNT"), "{code}");

    // One value past the union is still a violation.
    let (code, report) =
        migrate_and_check(&tla.replace("owner' = Count\n", "owner' = Count + 1\n"), cfg);
    assert!(
        matches!(report.outcome, spock_engine::Outcome::InvariantViolated { .. }),
        "{:?}\n{code}",
        report.outcome
    );
}

#[test]
fn migrate_range_union_a_distant_value_still_checks_type_ok() {
    // No Spock range is exactly `0..2 \cup {9}`, so the field is `Int` and `TypeOK` must be kept.
    let tla = r#"
---- MODULE Gap ----
EXTENDS Naturals
VARIABLE x
Low == 0..2
TypeOK == x \in Low \cup {9}
Init == x = 0
Next == x' = IF x = 2 THEN 9 ELSE IF x = 9 THEN 0 ELSE x + 1
Spec == Init /\ [][Next]_x
====
"#;
    let cfg = "SPECIFICATION Spec\nINVARIANT TypeOK\n";
    let (code, report) = migrate_and_check(tla, cfg);
    assert_eq!(report.outcome, spock_engine::Outcome::Ok, "{code}");
    assert_eq!(report.distinct, 4, "{code}");

    let (code, report) = migrate_and_check(&tla.replace("THEN 9 ELSE IF", "THEN 5 ELSE IF"), cfg);
    assert!(
        matches!(report.outcome, spock_engine::Outcome::InvariantViolated { .. }),
        "{:?}\n{code}",
        report.outcome
    );
}

#[test]
fn migrate_checks_an_invariant_that_is_also_init() {
    // The inductive-invariant idiom: start from every `Inv` state and check `Inv` after each step.
    let tla = r#"
---- MODULE Inductive ----
EXTENDS Naturals
VARIABLE x
TypeOK == x \in 0..5
Inv == TypeOK /\ x # 3
Next == x' = IF x = 2 THEN 4 ELSE IF x = 5 THEN 0 ELSE x + 1
ISpec == Inv /\ [][Next]_x
====
"#;
    let cfg = "SPECIFICATION ISpec\nINVARIANTS TypeOK Inv\n";
    let (code, report) = migrate_and_check(tla, cfg);
    assert_eq!(report.outcome, spock_engine::Outcome::Ok, "{code}");
    assert_eq!(report.distinct, 5, "{code}");

    // Without the jump over 3 the step 2 -> 3 breaks `Inv`.
    let (code, report) = migrate_and_check(&tla.replace("IF x = 2 THEN 4 ELSE ", ""), cfg);
    assert!(
        matches!(report.outcome, spock_engine::Outcome::InvariantViolated { .. }),
        "{:?}\n{code}",
        report.outcome
    );
}

/// `tla` keeps its invariants, and stops doing so with each replacement `(from, to)`.
fn assert_each_edit_breaks_an_invariant(
    tla: &str,
    cfg: &str,
    distinct: u64,
    edits: &[(&str, &str)],
) {
    let (code, report) = migrate_and_check(tla, cfg);
    assert_eq!(report.outcome, spock_engine::Outcome::Ok, "{code}");
    assert_eq!(report.distinct, distinct, "{code}");
    for (from, to) in edits {
        assert!(tla.contains(from), "{from} is not in the module");
        let (code, report) = migrate_and_check(&tla.replacen(from, to, 1), cfg);
        assert!(
            matches!(report.outcome, spock_engine::Outcome::InvariantViolated { .. }),
            "{from} => {to}: {:?}\n{code}",
            report.outcome
        );
    }
}

#[test]
fn migrate_checks_the_part_of_type_ok_that_state_types_leave_open() {
    // `bal` becomes `Int` and the two string sets share an enum, so the types admit more than
    // `TypeOK` does. The shape is that of PaxosCommit, whose only invariant is its `TypeOK`.
    let tla = r#"
---- MODULE Vote ----
EXTENDS Integers
CONSTANTS RM, Ballot
VARIABLES rmState, aState, msgs
vars == <<rmState, aState, msgs>>
Message == [type : {"1a"}, rm : RM, bal : Ballot]
           \cup [type : {"2a"}, rm : RM, bal : Ballot, val : {"prepared", "aborted"}]
TypeOK == /\ rmState \in [RM -> {"working", "prepared", "aborted"}]
          /\ aState \in [RM -> [bal : Ballot \cup {-1}, val : {"prepared", "aborted", "none"}]]
          /\ msgs \subseteq Message
Init == /\ rmState = [r \in RM |-> "working"]
        /\ aState = [r \in RM |-> [bal |-> -1, val |-> "none"]]
        /\ msgs = {}
Ask(r) == /\ rmState[r] = "working"
          /\ msgs' = msgs \cup {[type |-> "1a", rm |-> r, bal |-> 0]}
          /\ UNCHANGED <<rmState, aState>>
Vote(r) == \E m \in msgs :
             /\ m.type = "1a"
             /\ m.rm = r
             /\ aState' = [aState EXCEPT ![r] = [bal |-> m.bal, val |-> "prepared"]]
             /\ rmState' = [rmState EXCEPT ![r] = "prepared"]
             /\ msgs' = msgs \cup {[type |-> "2a", rm |-> r, bal |-> m.bal, val |-> "prepared"]}
Next == \E r \in RM : Ask(r) \/ Vote(r)
Spec == Init /\ [][Next]_vars
====
"#;
    let cfg = "SPECIFICATION Spec\nCONSTANTS RM = {r1, r2}\nBallot = {0, 1}\nINVARIANT TypeOK\n";
    assert_each_edit_breaks_an_invariant(
        tla,
        cfg,
        9,
        &[
            ("bal |-> -1", "bal |-> -5"),
            ("bal |-> 0", "bal |-> 7"),
            ("![r] = \"prepared\"", "![r] = \"none\""),
            ("bal |-> m.bal, val |-> \"prepared\"]]", "bal |-> m.bal, val |-> \"working\"]]"),
            ("bal |-> m.bal, val |-> \"prepared\"]}", "bal |-> m.bal, val |-> \"none\"]}"),
        ],
    );
}

#[test]
fn migrate_checks_the_domain_and_elements_in_type_ok() {
    let tla = r#"
---- MODULE Inbox ----
EXTENDS Naturals, Sequences
CONSTANTS Node, Nobody
VARIABLES clock, inbox, holder
vars == <<clock, inbox, holder>>
Clock == 1..2
Req(c) == [kind |-> "req", clock |-> c]
Ack == [kind |-> "ack", clock |-> 0]
Message == {Ack} \cup {Req(c) : c \in Clock}
TypeOK == /\ clock \in [Node -> Clock]
          /\ inbox \in [Node -> Seq(Message)]
          /\ holder \in Node \cup {Nobody}
Init == /\ clock = [n \in Node |-> 1]
        /\ inbox = [n \in Node |-> <<>>]
        /\ holder = Nobody
Send(n) == /\ inbox[n] = <<>>
           /\ inbox' = [inbox EXCEPT ![n] = <<Req(clock[n]), Ack>>]
           /\ clock' = [clock EXCEPT ![n] = 3 - @]
           /\ holder' = n
Drop(n) == /\ inbox[n] # <<>>
           /\ inbox' = [inbox EXCEPT ![n] = Tail(@)]
           /\ clock' = [m \in Node |-> clock[m]]
           /\ holder' = Nobody
Next == \E n \in Node : Send(n) \/ Drop(n)
Spec == Init /\ [][Next]_vars
====
"#;
    let cfg = "SPECIFICATION Spec\nCONSTANTS Node = {n1, n2}\nNobody = Nobody\nINVARIANT TypeOK\nCHECK_DEADLOCK FALSE\n";
    assert_each_edit_breaks_an_invariant(
        tla,
        cfg,
        56,
        &[
            ("= 3 - @", "= 1 - @"),
            ("Req(clock[n])", "Req(0)"),
            ("Ack>>", "[kind |-> \"ack\", clock |-> 2]>>"),
            ("[m \\in Node |-> clock[m]]", "[m \\in Node \\ {n} |-> clock[m]]"),
        ],
    );
}

#[test]
fn migrate_init_state_predicate_passes_fields_without_interning_state() {
    // MCBakery-style inductive invariant: `Init` starts from `Inv == TypeOK /\ IInv`, where `IInv`
    // calls a parameterized state helper `Before(i, j)` and is also checked as an `INVARIANT`.
    let tla = r#"
---- MODULE MiniBakery ----
EXTENDS Naturals
CONSTANT N
VARIABLES pc, num, flag
vars == <<pc, num, flag>>
Procs == 1..N
TypeOK == /\ pc \in [Procs -> {"ncs", "wait", "cs"}]
          /\ num \in [Procs -> 0..2]
          /\ flag \in [Procs -> BOOLEAN]
Before(i, j) == /\ num[i] > 0
                /\ (pc[j] = "ncs" \/ num[i] < num[j] \/ (num[i] = num[j] /\ i < j))
IInv == \A i \in Procs :
          /\ (pc[i] \in {"wait", "cs"} => num[i] > 0)
          /\ (pc[i] = "wait" => flag[i])
          /\ (pc[i] = "cs" => \A j \in Procs \ {i} : Before(i, j))
Inv == TypeOK /\ IInv
Step(p) == \/ /\ pc[p] = "ncs"
              /\ pc' = [pc EXCEPT ![p] = "ncs"]
              /\ UNCHANGED <<num, flag>>
           \/ /\ pc[p] = "cs"
              /\ pc' = [pc EXCEPT ![p] = "ncs"]
              /\ num' = [num EXCEPT ![p] = 0]
              /\ UNCHANGED flag
Next == \E p \in Procs : Step(p)
ISpec == Inv /\ [][Next]_vars
====
"#;
    let cfg = "SPECIFICATION ISpec\nCONSTANT N = 2\nINVARIANTS TypeOK Inv\nCHECK_DEADLOCK FALSE\n";

    // Optimized migration must avoid constructing `init_state` before checking `IInv`.
    let (opt_code, opt_report) = migrate_and_check(tla, cfg);
    assert_eq!(opt_report.outcome, spock_engine::Outcome::Ok, "{opt_code}");
    assert!(
        !opt_code.contains("let init_state = State"),
        "expected init predicate to pass fields directly without `let init_state`:\n{opt_code}"
    );
    assert!(opt_code.contains("fn i_inv_fields("), "{opt_code}");
    assert!(opt_code.contains("fn before_fields("), "{opt_code}");
    assert!(opt_code.contains("fn i_inv(self) -> Bool"), "{opt_code}");
    assert!(opt_code.contains("fn inv(self) -> Bool"), "{opt_code}");

    // Unoptimized migration must agree on exact distinct/generated counts.
    let raw_opts = MigrateOptions { optimize: false, ..MigrateOptions::default() };
    let raw_out = migrate_str(tla, Some(cfg), &raw_opts).expect("raw migrate");
    assert!(raw_out.typecheck_errors.is_empty(), "{:?}", raw_out.typecheck_errors);
    let raw_report = check_migrated(&raw_out.code);
    assert_eq!(raw_report.outcome, spock_engine::Outcome::Ok);
    assert_eq!(opt_report.distinct, raw_report.distinct, "{opt_code}");
    assert_eq!(opt_report.generated, raw_report.generated, "{opt_code}");
    assert!(opt_report.distinct > 0 && opt_report.distinct < 3 * 3 * 3 * 3 * 2 * 2);

    // Negative control 1: breaking `Step` so a transition violates `Inv` must still fail.
    let broken_step = tla.replace(
        "pc' = [pc EXCEPT ![p] = \"ncs\"]\n              /\\ UNCHANGED <<num, flag>>",
        "pc' = [pc EXCEPT ![p] = \"cs\"]\n              /\\ num' = [num EXCEPT ![p] = 0]\n              /\\ UNCHANGED flag",
    );
    let (broken_code, broken_report) = migrate_and_check(&broken_step, cfg);
    assert!(
        matches!(broken_report.outcome, spock_engine::Outcome::InvariantViolated { .. }),
        "expected invariant violation on broken transition, got {:?}\n{broken_code}",
        broken_report.outcome
    );

    // Negative control 2: tightening the init predicate rejects more initial candidates identically.
    let tighter_init = tla.replace("num[i] > 0)", "num[i] > 5)");
    let (tighter_code, tighter_report) = migrate_and_check(&tighter_init, cfg);
    assert_eq!(tighter_report.outcome, spock_engine::Outcome::Ok, "{tighter_code}");
    assert!(tighter_report.distinct < opt_report.distinct, "{tighter_code}");
    assert_eq!(
        tighter_report.distinct,
        check_migrated(
            &migrate_str(&tighter_init, Some(cfg), &raw_opts).expect("raw tighter").code
        )
        .distinct,
        "{tighter_code}"
    );
}

#[test]
fn migrate_init_state_predicate_handles_hoisted_assigns_and_param_shadowing() {
    // Tests two edge cases together:
    // 1. Deterministic `assign` (`limit = 3`) referenced only by the init state predicate.
    // 2. Parameter name (`p`) colliding with a state variable name (`p`) while calling a helper
    //    (`ReadsP`) that reads the state variable `p`.
    let tla = r#"
---- MODULE ShadowInit ----
EXTENDS Naturals
VARIABLES p, limit
vars == <<p, limit>>
ReadsP == p < limit
Check(p) == ReadsP /\ p = 2
Init == /\ p \in 0..5
        /\ limit = 3
        /\ Check(2)
Next == p' = (p + 1) % limit /\ UNCHANGED limit
Spec == Init /\ [][Next]_vars
Inv == ReadsP
====
"#;
    let cfg = "SPECIFICATION Spec\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";
    let (code, report) = migrate_and_check(tla, cfg);
    assert_eq!(report.outcome, spock_engine::Outcome::Ok, "{code}");
    assert!(!code.contains("let init_state = State"), "{code}");
    // Valid initial states are p \in {0, 1, 2} with limit = 3.
    assert_eq!(report.distinct, 3, "{code}");

    // Negative control: if `Check(2)` is changed to `Check(1)`, `p = 2` fails and 0 states pass init.
    let (empty_code, empty_report) = migrate_and_check(&tla.replace("Check(2)", "Check(1)"), cfg);
    assert_eq!(empty_report.outcome, spock_engine::Outcome::Ok, "{empty_code}");
    assert_eq!(empty_report.distinct, 0, "{empty_code}");
}

#[test]
fn migrate_init_field_helper_nested_binder_never_captures_state_field() {
    // Regression: `to_snake("Y")` collides with parameter `y`, so `fresh_local_name` renames it.
    // It must NOT pick `y_`, which is the state-field parameter name!
    // Uses stuttering `Next` so initial-state regressions cannot be masked by transitions.
    let tla = r#"
---- MODULE BinderCapture ----
EXTENDS Naturals
VARIABLE y_
Good(y) == \A Y \in 1..2 : y_ > Y + y
Init == y_ \in 0..5 /\ Good(1)
Next == UNCHANGED y_
Spec == Init /\ [][Next]_y_
====
"#;
    let cfg = "SPECIFICATION Spec\nCHECK_DEADLOCK FALSE\n";
    let (opt_code, opt_report) = migrate_and_check(tla, cfg);
    let raw_opts = MigrateOptions { optimize: false, ..MigrateOptions::default() };
    let raw_out = migrate_str(tla, Some(cfg), &raw_opts).expect("raw migrate");
    assert!(
        raw_out.typecheck_errors.is_empty(),
        "{:?}\n{}",
        raw_out.typecheck_errors,
        raw_out.code
    );
    let raw_report = check_migrated(&raw_out.code);

    assert_eq!(opt_report.outcome, spock_engine::Outcome::Ok, "{opt_code}");
    assert!(!opt_code.contains("let init_state = State"), "{opt_code}");
    // Valid initial states: y_ > 2 + 1 => y_ \in {4, 5} (2 distinct states).
    assert_eq!(opt_report.distinct, 2, "{opt_code}");
    assert_eq!(opt_report.distinct, raw_report.distinct, "{opt_code}");
    assert_eq!(opt_report.generated, raw_report.generated, "{opt_code}");
}

#[test]
fn migrate_init_transitive_assign_deps_order_before_predicate() {
    // TLC evaluates Init conjuncts left to right: reading `y` via `ReadY` before `y = 2`
    // is an evaluation error (TLC 2.19 rc=75), whereas binding `y = 2` first succeeds.
    let tla_x_first = r#"
---- MODULE TransitiveAssign ----
EXTENDS Naturals
VARIABLES x, y
vars == <<x, y>>
ReadY == y + 1
Good == x > y
Init == x = ReadY /\ y = 2 /\ Good
Next == UNCHANGED vars
Spec == Init /\ [][Next]_vars
====
"#;
    let cfg = "SPECIFICATION Spec\nCHECK_DEADLOCK FALSE\n";
    let (opt_code, opt_report) = migrate_and_check(tla_x_first, cfg);
    let raw_opts = MigrateOptions { optimize: false, ..MigrateOptions::default() };
    let raw_out = migrate_str(tla_x_first, Some(cfg), &raw_opts).expect("raw migrate");
    assert!(
        raw_out.typecheck_errors.is_empty(),
        "{:?}\n{}",
        raw_out.typecheck_errors,
        raw_out.code
    );
    let raw_report = check_migrated(&raw_out.code);

    assert!(
        matches!(opt_report.outcome, spock_engine::Outcome::Error { .. }),
        "x-first opt should error like TLC: {:?}\n{opt_code}",
        opt_report.outcome
    );
    assert!(
        matches!(raw_report.outcome, spock_engine::Outcome::Error { .. }),
        "x-first no-opt should error like TLC: {:?}\n{}",
        raw_report.outcome,
        raw_out.code
    );

    // Well-ordered counterpart: `y = 2` before `x = ReadY` passes with 1 distinct state.
    let tla_y_first = tla_x_first
        .replace("Init == x = ReadY /\\ y = 2 /\\ Good", "Init == y = 2 /\\ x = ReadY /\\ Good");
    let (opt_ok_code, opt_ok_report) = migrate_and_check(&tla_y_first, cfg);
    let raw_ok_out = migrate_str(&tla_y_first, Some(cfg), &raw_opts).expect("raw migrate y-first");
    assert!(
        raw_ok_out.typecheck_errors.is_empty(),
        "{:?}\n{}",
        raw_ok_out.typecheck_errors,
        raw_ok_out.code
    );
    let raw_ok_report = check_migrated(&raw_ok_out.code);

    assert_eq!(opt_ok_report.outcome, spock_engine::Outcome::Ok, "{opt_ok_code}");
    assert!(!opt_ok_code.contains("let init_state = State"), "{opt_ok_code}");
    assert_eq!(opt_ok_report.distinct, 1, "{opt_ok_code}");
    assert_eq!(raw_ok_report.outcome, spock_engine::Outcome::Ok, "{}", raw_ok_out.code);
    assert_eq!(opt_ok_report.distinct, raw_ok_report.distinct, "{opt_ok_code}");
}

#[test]
fn migrate_init_field_helper_preserves_evaluation_order_and_div_by_zero_errors() {
    let raw_opts = MigrateOptions { optimize: false, ..MigrateOptions::default() };

    // Case 1: non-state guard `x > 0` runs BEFORE `y = 1 \div x`, so `x = 0` must NOT divide by 0.
    let safe_tla = r#"
---- MODULE GuardBeforeDiv ----
EXTENDS Integers
VARIABLES x, y
vars == <<x, y>>
Good == x + y > 0
Init == x \in 0..2 /\ x > 0 /\ y = 1 \div x /\ Good
Next == UNCHANGED vars
Spec == Init /\ [][Next]_vars
====
"#;
    let cfg = "SPECIFICATION Spec\nCHECK_DEADLOCK FALSE\n";
    let (opt_code, opt_report) = migrate_and_check(safe_tla, cfg);
    let raw_out = migrate_str(safe_tla, Some(cfg), &raw_opts).expect("raw migrate");
    let raw_report = check_migrated(&raw_out.code);
    assert_eq!(opt_report.outcome, spock_engine::Outcome::Ok, "{opt_code}");
    assert!(!opt_code.contains("let init_state = State"), "{opt_code}");
    assert_eq!(opt_report.distinct, 2, "{opt_code}");
    assert_eq!(opt_report.distinct, raw_report.distinct, "{opt_code}");

    // Case 2: `y = 1 \div x` has NO prior `x > 0` guard (only state predicate `Good`), so both
    // optimized and unoptimized must evaluate `1 / 0` and report the exact same error outcome!
    let err_tla = r#"
---- MODULE DivBeforeStatePred ----
EXTENDS Integers
VARIABLES x, y
vars == <<x, y>>
Good == x > 0
Init == x \in 0..2 /\ y = 1 \div x /\ Good
Next == UNCHANGED vars
Spec == Init /\ [][Next]_vars
====
"#;
    let (opt_err_code, opt_err_report) = migrate_and_check(err_tla, cfg);
    let raw_err_out = migrate_str(err_tla, Some(cfg), &raw_opts).expect("raw err migrate");
    let raw_err_report = check_migrated(&raw_err_out.code);
    assert!(!opt_err_code.contains("let init_state = State"), "{opt_err_code}");
    match (&opt_err_report.outcome, &raw_err_report.outcome) {
        (
            spock_engine::Outcome::Error { message: opt_msg, .. },
            spock_engine::Outcome::Error { message: raw_msg, .. },
        ) => {
            assert_eq!(opt_msg, raw_msg, "{opt_err_code}");
        }
        other => panic!("expected matching div-by-zero errors, got {other:?}\n{opt_err_code}"),
    }
}

#[test]
fn migrate_init_field_helper_supports_recursive_predicates_and_safe_fallbacks() {
    let raw_opts = MigrateOptions { optimize: false, ..MigrateOptions::default() };

    // 1. Recursive state predicate called in `Init`.
    let rec_tla = r#"
---- MODULE RecInit ----
EXTENDS Naturals
VARIABLE x
RECURSIVE Countdown(_)
Countdown(n) == IF n = 0 THEN x > 1 ELSE Countdown(n - 1)
Init == x \in 0..3 /\ Countdown(2)
Next == UNCHANGED x
Spec == Init /\ [][Next]_x
====
"#;
    let cfg = "SPECIFICATION Spec\nCHECK_DEADLOCK FALSE\n";
    let (rec_code, rec_report) = migrate_and_check(rec_tla, cfg);
    let raw_rec = migrate_str(rec_tla, Some(cfg), &raw_opts).expect("raw rec");
    let raw_rec_report = check_migrated(&raw_rec.code);
    assert_eq!(rec_report.outcome, spock_engine::Outcome::Ok, "{rec_code}");
    assert!(!rec_code.contains("let init_state = State"), "{rec_code}");
    assert_eq!(rec_report.distinct, 2, "{rec_code}");
    assert_eq!(rec_report.distinct, raw_rec_report.distinct, "{rec_code}");

    // 2. Fallback: `ENABLED` inside init state predicate must fall back to `let init_state = State`.
    let enabled_tla = r#"
---- MODULE EnabledInit ----
EXTENDS Naturals
VARIABLE x
Step == x < 2 /\ x' = x + 1
CanStep == ENABLED Step
Init == x \in 0..3 /\ CanStep
Next == Step \/ (x >= 2 /\ UNCHANGED x)
Spec == Init /\ [][Next]_x
====
"#;
    let (en_code, en_report) = migrate_and_check(enabled_tla, cfg);
    let raw_en = migrate_str(enabled_tla, Some(cfg), &raw_opts).expect("raw enabled");
    let raw_en_report = check_migrated(&raw_en.code);
    assert_eq!(en_report.outcome, spock_engine::Outcome::Ok, "{en_code}");
    assert!(en_code.contains("let init_state = State"), "{en_code}");
    assert_eq!(en_report.distinct, raw_en_report.distinct, "{en_code}");

    // 3. Fallback: tag-set split variable referenced by init predicate must fall back cleanly.
    let split_tla = r#"
---- MODULE SplitInit ----
EXTENDS Naturals
VARIABLE msgs
Msg == [type : {"a"}, v : {1}] \cup [type : {"b"}, v : {2}]
HasNoA == ~\E m \in msgs : m.type = "a"
Init == msgs = {} /\ HasNoA
Next == \/ msgs' = msgs \cup {[type |-> "a", v |-> 1]}
        \/ msgs' = msgs \cup {[type |-> "b", v |-> 2]}
Spec == Init /\ [][Next]_msgs
====
"#;
    let (sp_code, sp_report) = migrate_and_check(split_tla, cfg);
    let raw_sp = migrate_str(split_tla, Some(cfg), &raw_opts).expect("raw split");
    let raw_sp_report = check_migrated(&raw_sp.code);
    assert_eq!(sp_report.outcome, spock_engine::Outcome::Ok, "{sp_code}");
    assert!(sp_code.contains("let init_state = State"), "{sp_code}");
    assert_eq!(sp_report.distinct, raw_sp_report.distinct, "{sp_code}");
}

#[test]
fn migrate_init_post_guard_assign_never_shadows_existential_binder() {
    // Regression: `\E X \in 1..3` normalizes to local `x`. Binding `x = 1` before `y = X` must
    // allocate a collision-safe local (e.g. `x_`) and map `State { x: x_, y }` instead of
    // shadowing the existential binder `x` and collapsing 3 initial states into 1.
    let tla = r#"
---- MODULE ExistsShadow ----
EXTENDS Naturals
VARIABLES x, y
vars == <<x, y>>
Good == x > 0
Init == \E X \in 1..3 : x = 1 /\ y = X /\ Good
Next == UNCHANGED vars
Spec == Init /\ [][Next]_vars
====
"#;
    let cfg = "SPECIFICATION Spec\nCHECK_DEADLOCK FALSE\n";
    let (opt_code, opt_report) = migrate_and_check(tla, cfg);
    let raw_opts = MigrateOptions { optimize: false, ..MigrateOptions::default() };
    let raw_out = migrate_str(tla, Some(cfg), &raw_opts).expect("raw migrate");
    assert!(
        raw_out.typecheck_errors.is_empty(),
        "{:?}\n{}",
        raw_out.typecheck_errors,
        raw_out.code
    );
    let raw_report = check_migrated(&raw_out.code);

    assert_eq!(opt_report.outcome, spock_engine::Outcome::Ok, "{opt_code}");
    assert!(!opt_code.contains("let init_state = State"), "{opt_code}");
    assert_eq!(opt_report.distinct, 3, "{opt_code}");
    assert_eq!(opt_report.distinct, raw_report.distinct, "{opt_code}");
    assert_eq!(opt_report.generated, raw_report.generated, "{opt_code}");
}

#[test]
fn migrate_union_of_record_literals_and_an_image_is_a_tagged_enum() {
    let tla = r#"
---- MODULE LamportMsg ----
EXTENDS Naturals, Sequences
CONSTANTS MaxNat, maxClock
NatOverride == 0..MaxNat
Clock == Nat \ {0}
VARIABLES clock, inbox, last_ack_clock
vars == <<clock, inbox, last_ack_clock>>
Req(c) == [type |-> "req", clock |-> c]
Ack == [type |-> "ack", clock |-> 0]
Rel == [type |-> "rel", clock |-> 0]
Message == {Ack, Rel} \cup {Req(c) : c \in Clock}
TypeOK == /\ clock \in Clock
          /\ inbox \in Seq(Message)
          /\ last_ack_clock \in Nat
ClockConstraint == clock <= maxClock
Init == /\ clock = 1
        /\ inbox = <<>>
        /\ last_ack_clock = 0
Send == /\ Len(inbox) = 0
        /\ inbox' = <<Req(clock), Ack, Rel>>
        /\ clock' = clock + 1
        /\ UNCHANGED last_ack_clock
Recv == /\ Len(inbox) > 0
        /\ LET m == Head(inbox) IN
           /\ last_ack_clock' = IF m.type = "ack" THEN m.clock ELSE last_ack_clock
           /\ inbox' = Tail(inbox)
        /\ UNCHANGED clock
Next == Send \/ Recv
Spec == Init /\ [][Next]_vars
====
"#;
    let cfg = "SPECIFICATION Spec\nCONSTANTS MaxNat = 7\nmaxClock = 6\nNat <- NatOverride\nINVARIANT TypeOK\nCONSTRAINT ClockConstraint\nCHECK_DEADLOCK FALSE\n";
    let (code, report) = migrate_and_check(tla, cfg);
    assert_eq!(report.outcome, spock_engine::Outcome::Ok, "{code}");
    assert!(code.contains("type Clock = 1..=MAX_NAT;"), "{code}");
    assert!(code.contains("type Message ="), "{code}");
    assert!(code.contains("Ack { clock: 0..=0 }"), "{code}");
    assert!(code.contains("Rel { clock: 0..=0 }"), "{code}");
    assert!(code.contains("Req { clock: Clock }"), "{code}");
    assert!(!code.contains("State::type_ok"), "TypeOK should be covered and dropped:\n{code}");

    // Clock reaches 7 (allowed by TypeOK `1..=7`, excluded by `ClockConstraint` `<= 6`):
    // 6 clock values (1..=6) * 4 inbox lengths (0..=3), with `clock = 7` excluded by constraint.
    // Specifically: at clock=1..=5, Send produces clock'=2..=6 with len 3, Recv drains 3->2->1->0.
    // At clock=6, len 0, Send produces clock'=7 (excluded by ClockConstraint).
    // Reachable distinct states: (1,len0) + for c in 2..=6: (c,len3),(c,len2),(c,len1),(c,len0) = 1 + 5*4 = 21.
    assert_eq!(report.distinct, 21, "{code}");
    assert_eq!(report.generated, 22, "{code}");

    // Negative control (a): pushing `Req(8)` must fail (outside `1..=7`).
    let (bad_code, bad_report) = migrate_and_check(&tla.replace("Req(clock)", "Req(8)"), cfg);
    assert!(
        matches!(bad_report.outcome, spock_engine::Outcome::InvariantViolated { .. }),
        "pushing Req(8) must fail: {:?}\n{bad_code}",
        bad_report.outcome
    );

    // Negative control (b): narrowing `Clock` to `1..=6` instead of `1..=7` rejects the
    // `clock = 7` boundary state (which `ClockConstraint` would otherwise exclude), changing
    // the outcome / D/G counts.
    let narrowed = code.replace("type Clock = 1..=MAX_NAT;", "type Clock = 1..=6;");
    assert_ne!(narrowed, code);
    let narrowed_report = check_migrated(&narrowed);
    assert!(
        narrowed_report.outcome != spock_engine::Outcome::Ok
            || narrowed_report.distinct != report.distinct
            || narrowed_report.generated != report.generated,
        "narrowing 1..=6 must change verdict or D/G: {:?}\n{narrowed}",
        narrowed_report
    );
}

#[test]
fn migrate_range_without_its_first_value_is_a_range() {
    // `(lo..hi) \ {lo}` becomes `lo+1..=hi` (including through `.cfg` overrides).
    let tla = r#"
---- MODULE RangeMinusFirst ----
EXTENDS Naturals
CONSTANT MaxN
NatOverride == 0..MaxN
Pos == Nat \ {0}
Gap == (0..4) \ {2}
DropLast == (0..4) \ {4}
VARIABLES a, b, c
vars == <<a, b, c>>
TypeOK == /\ a \in Pos
          /\ b \in Gap
          /\ c \in DropLast
Init == a = 1 /\ b = 0 /\ c = 0
Next == /\ a' = IF a < MaxN THEN a + 1 ELSE 1
        /\ b' = IF b = 1 THEN 3 ELSE IF b = 4 THEN 0 ELSE b + 1
        /\ c' = IF c = 3 THEN 0 ELSE c + 1
Spec == Init /\ [][Next]_vars
====
"#;
    let cfg = "SPECIFICATION Spec\nCONSTANT MaxN = 4\nNat <- NatOverride\nINVARIANT TypeOK\n";
    let (code, report) = migrate_and_check(tla, cfg);
    assert_eq!(report.outcome, spock_engine::Outcome::Ok, "{code}");
    assert_eq!(report.distinct, 4, "{code}");
    assert!(code.contains("type Pos = 1..=MAX_N;"), "{code}");
    assert!(!code.contains("type Gap ="), "must decline removing a middle element:\n{code}");
    assert!(!code.contains("type DropLast ="), "must decline removing the last element:\n{code}");

    // Hitting the removed element `2` in `Gap` or `4` in `DropLast` must still fail `TypeOK`.
    assert_each_edit_breaks_an_invariant(
        tla,
        cfg,
        4,
        &[
            ("IF b = 1 THEN 3 ELSE ", ""),
            ("IF c = 3 THEN 0 ELSE c + 1", "IF c = 4 THEN 0 ELSE c + 1"),
            ("IF a < MaxN THEN a + 1 ELSE 1", "IF a < MaxN THEN a + 1 ELSE 0"),
        ],
    );
}

#[test]
fn migrate_does_not_narrow_from_an_unchecked_type_ok() {
    let tla = r#"
---- MODULE UncheckedTypeOK ----
EXTENDS Naturals, Sequences
CONSTANT MaxClock
ASSUME MaxClock \in Nat
Clock == 1..3
Req(c) == [type |-> "req", clock |-> c]
Ack == [type |-> "ack", clock |-> 0]
Message == {Ack} \cup {Req(c) : c \in Clock}
VARIABLES clock, inbox
vars == <<clock, inbox>>
TypeOK == /\ clock \in Clock
          /\ inbox \in Seq(Message)
Init == /\ clock = 1
        /\ inbox = <<>>
Next == /\ clock < MaxClock
        /\ clock' = clock + 1
        /\ inbox' = IF Len(inbox) < 1 THEN <<Req(clock + 1)>> ELSE <<>>
Spec == Init /\ [][Next]_vars
====
"#;
    // Notice: NO `INVARIANT TypeOK` in `.cfg`! `clock` reaches 5 and pushes `Req(5)`.
    let cfg = "SPECIFICATION Spec\nCONSTANT MaxClock = 5\nCHECK_DEADLOCK FALSE\n";
    let (code, report) = migrate_and_check(tla, cfg);
    assert_eq!(report.outcome, spock_engine::Outcome::Ok, "{code}");
    assert_eq!(report.distinct, 5, "{code}");
    assert!(code.contains("clock: Int,"), "unchecked TypeOK must not narrow clock:\n{code}");
}

#[test]
fn migrate_declines_overlapping_tags() {
    let tla = r#"
---- MODULE OverlappingTags ----
EXTENDS Naturals, Sequences
Clock == 1..2
Req(c) == [kind |-> "req", clock |-> c]
ReqZero == [kind |-> "req", clock |-> 0]
Message == {ReqZero} \cup {Req(c) : c \in Clock}
VARIABLE inbox
TypeOK == inbox \in Seq(Message)
Init == inbox = <<>>
Next == IF Len(inbox) = 0 THEN inbox' = <<ReqZero, Req(1)>> ELSE inbox' = Tail(inbox)
Spec == Init /\ [][Next]_inbox
====
"#;
    let cfg = "SPECIFICATION Spec\nINVARIANT TypeOK\n";
    let (code, report) = migrate_and_check(tla, cfg);
    assert_eq!(report.outcome, spock_engine::Outcome::Ok, "{code}");
    assert_eq!(report.distinct, 3, "{code}");
    assert!(
        !code.contains("type Message ="),
        "overlapping tag `req` must decline TaggedEnum:\n{code}"
    );
    assert!(
        code.contains("State::type_ok"),
        "TypeOK must remain checked when TaggedEnum is declined:\n{code}"
    );

    // Bad payload `Req(9)` must still be caught by `TypeOK`.
    let (bad_code, bad_report) = migrate_and_check(&tla.replace("Req(1)", "Req(9)"), cfg);
    assert!(
        matches!(bad_report.outcome, spock_engine::Outcome::InvariantViolated { .. }),
        "bad payload must still fail TypeOK: {:?}\n{bad_code}",
        bad_report.outcome
    );
}

#[test]
fn migrate_does_not_narrow_from_disjunctive_invariant_ref() {
    let tla = r#"
---- MODULE ConditionalInvRef ----
EXTENDS Naturals
Clock == 1..3
Req(c) == [type |-> "req", clock |-> c]
Ack == [type |-> "ack", clock |-> 0]
Message == {Ack} \cup {Req(c) : c \in Clock}
VARIABLES x, y
vars == <<x, y>>
TypeOK == x \in Message
Inv == y = 0 \/ TypeOK
Init == x = Req(5) /\ y = 0
Next == UNCHANGED vars
Spec == Init /\ [][Next]_vars
====
"#;
    let cfg = "SPECIFICATION Spec\nINVARIANT Inv\n";
    let (code, report) = migrate_and_check(tla, cfg);
    assert_eq!(
        report.outcome,
        spock_engine::Outcome::Ok,
        "valid init (y=0 satisfies Inv even though x=Req(5) violates TypeOK) must pass:\n{code}"
    );
    assert_eq!(report.distinct, 1, "{code}");
    assert!(
        !code.contains("type Message ="),
        "disjunctive invariant ref must not unconditionally narrow Message:\n{code}"
    );

    // Negative control: when y = 1, `Inv` must fail because `TypeOK` is false for `x = Req(5)`.
    let (bad_code, bad_report) = migrate_and_check(
        &tla.replace("Init == x = Req(5) /\\ y = 0", "Init == x = Req(5) /\\ y = 1"),
        cfg,
    );
    assert!(
        matches!(bad_report.outcome, spock_engine::Outcome::InvariantViolated { .. }),
        "when y=1, Inv must fail TypeOK: {:?}\n{bad_code}",
        bad_report.outcome
    );
}

#[test]
fn migrate_does_not_leak_narrowed_union_payload_to_unconstrained_var() {
    let tla = r#"
---- MODULE SharedCtorUnconstrainedVar ----
EXTENDS Naturals
Clock == 1..3
Req(c) == [type |-> "req", clock |-> c]
Ack == [type |-> "ack", clock |-> 0]
Message == {Ack} \cup {Req(c) : c \in Clock}
VARIABLES x, y
vars == <<x, y>>
TypeOK == x \in Message
Init == x = Req(1) /\ y = Req(5)
Next == UNCHANGED vars
Spec == Init /\ [][Next]_vars
====
"#;
    let cfg = "SPECIFICATION Spec\nINVARIANT TypeOK\n";
    let (code, report) = migrate_and_check(tla, cfg);
    assert_eq!(
        report.outcome,
        spock_engine::Outcome::Ok,
        "unconstrained variable y = Req(5) must not be rejected by x's TypeOK:\n{code}"
    );
    assert_eq!(report.distinct, 1, "{code}");
    assert!(
        code.contains("State::type_ok"),
        "TypeOK must still be checked for x when Message payload is widened:\n{code}"
    );

    // Negative control: constrained `x = Req(5)` must still fail `TypeOK`.
    let (bad_code, bad_report) = migrate_and_check(&tla.replace("x = Req(1)", "x = Req(5)"), cfg);
    assert!(
        matches!(bad_report.outcome, spock_engine::Outcome::InvariantViolated { .. }),
        "constrained x = Req(5) must still fail TypeOK: {:?}\n{bad_code}",
        bad_report.outcome
    );
}

#[test]
fn migrate_unchecked_guard_does_not_narrow_nested_range() {
    let tla = r#"
---- MODULE UncheckedNestedRange ----
EXTENDS Naturals
VARIABLES x, y
vars == <<x, y>>
Guard == x \in [1..2 -> {1}]
Init == x = [i \in 1..2 |-> 2] /\ y = 0
Next == UNCHANGED vars
Spec == Init /\ [][Next]_vars
====
"#;
    let cfg = "SPECIFICATION Spec\n";
    let (code, report) = migrate_and_check(tla, cfg);
    assert_eq!(
        report.outcome,
        spock_engine::Outcome::Ok,
        "unchecked guard must not narrow nested map codomain to 1..=1:\n{code}"
    );
    assert_eq!(report.distinct, 1, "{code}");
    assert!(!code.contains("1..=1"), "unchecked guard must not emit 1..=1 for x:\n{code}");
}

#[test]
fn migrate_int_set_lit_extreme_values_does_not_overflow() {
    let tla = r#"
---- MODULE ExtremeIntSet ----
EXTENDS Integers
Big == {0, 9223372036854775807}
VARIABLE x
TypeOK == x \in Big
Init == x = 0
Next == x' = IF x = 0 THEN 9223372036854775807 ELSE 0
Spec == Init /\ [][Next]_x
====
"#;
    let cfg = "SPECIFICATION Spec\nINVARIANT TypeOK\n";
    let (code, report) = migrate_and_check(tla, cfg);
    assert_eq!(report.outcome, spock_engine::Outcome::Ok, "{code}");
    assert_eq!(report.distinct, 2, "{code}");
}

#[test]
fn migrate_named_record_of_extreme_integers_does_not_overflow() {
    let tla = r#"
---- MODULE ExtremeRecord ----
EXTENDS Integers
VARIABLE x
Msg == [q : {0, 9223372036854775807}]
Inv == x \in Msg
Init == x = [q |-> 0]
Next == x' = [q |-> 9223372036854775807]
Spec == Init /\ [][Next]_x
====
"#;
    let cfg = "SPECIFICATION Spec\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";
    let (code, report) = migrate_and_check(tla, cfg);
    assert_eq!(report.outcome, spock_engine::Outcome::Ok, "{code}");
    assert_eq!(report.distinct, 2, "{code}");

    // The set has only its two ends, so a value between them breaks `Inv`.
    let (code, report) =
        migrate_and_check(&tla.replace("x' = [q |-> 9223372036854775807]", "x' = [q |-> 5]"), cfg);
    assert!(
        matches!(&report.outcome, spock_engine::Outcome::InvariantViolated { name, trace }
            if name == "State::inv" && trace.len() == 2),
        "{:?}\n{code}",
        report.outcome
    );
}

#[test]
fn migrate_range_preserves_parentheses_and_structured_bound_equality() {
    let tla = r#"
---- MODULE RangeParens ----
EXTENDS Naturals
S == (0..((1 + 2) * 3)) \ {0}
NotFirst == (((1 + 2) * 3)..12) \ {1 + (2 * 3)}
VARIABLES a, b
vars == <<a, b>>
TypeOK == a \in S /\ b \in NotFirst
Init == a = 9 /\ b = 9
Next == UNCHANGED vars
Spec == Init /\ [][Next]_vars
====
"#;
    let cfg = "SPECIFICATION Spec\nINVARIANT TypeOK\n";
    let (code, report) = migrate_and_check(tla, cfg);
    assert_eq!(
        report.outcome,
        spock_engine::Outcome::Ok,
        "a = 9 in (0..((1+2)*3)) \\ {{0}} and b = 9 in (((1+2)*3)..12) \\ {{1+(2*3)}} must pass:\n{code}"
    );
    assert_eq!(report.distinct, 1, "{code}");
    assert!(code.contains("type S = 1..=(1 + 2) * 3;"), "{code}");
    assert!(
        !code.contains("type NotFirst ="),
        "removing 1 + (2 * 3) = 7 from 9..12 must not match lo = 9:\n{code}"
    );

    // Negative control: a = 10 is outside 1..=9 and must fail, and a = 0 must fail.
    let (bad_code, bad_report) = migrate_and_check(&tla.replace("a = 9", "a = 10"), cfg);
    assert!(
        matches!(bad_report.outcome, spock_engine::Outcome::InvariantViolated { .. }),
        "a = 10 must fail outside 1..=9: {:?}\n{bad_code}",
        bad_report.outcome
    );
    let (bad_code2, bad_report2) = migrate_and_check(&tla.replace("b = 9", "b = 7"), cfg);
    assert!(
        matches!(bad_report2.outcome, spock_engine::Outcome::InvariantViolated { .. }),
        "b = 7 must fail NotFirst (9..12): {:?}\n{bad_code2}",
        bad_report2.outcome
    );

    // Checked i64 reassociation: `1 + (M - M)` must not reassociate to `(1 + M) - M` (overflow).
    let assoc_tla = r#"
---- MODULE RangeAssoc ----
EXTENDS Naturals
M == 9223372036854775807
S == (0..(1 + (M - M))) \ {0}
VARIABLE x
TypeOK == x \in S
Init == x = 1
Next == UNCHANGED x
Spec == Init /\ [][Next]_x
====
"#;
    let (assoc_code, assoc_report) = migrate_and_check(assoc_tla, cfg);
    assert_eq!(
        assoc_report.outcome,
        spock_engine::Outcome::Ok,
        "1 + (M - M) must not overflow by reassociating:\n{assoc_code}"
    );
    assert_eq!(assoc_report.distinct, 1, "{assoc_code}");
    assert!(assoc_code.contains("1 + (9223372036854775807 - 9223372036854775807)"), "{assoc_code}");
}

#[test]
fn migrate_widens_nested_struct_payload_when_tagged_enum_leaks() {
    let tla = r#"
---- MODULE NestedRecordPayloadLeak ----
EXTENDS Naturals
Ack == [type |-> "ack"]
Req(c) == [type |-> "req", data |-> [clock |-> c]]
Message == {Ack} \cup [type : {"req"}, data : [clock : 1..3]]
VARIABLES x, y
vars == <<x, y>>
TypeOK == x \in Message
Init == x = Req(1) /\ y = Req(5)
Next == UNCHANGED vars
Spec == Init /\ [][Next]_vars
====
"#;
    let cfg = "SPECIFICATION Spec\nINVARIANT TypeOK\n";
    let (code, report) = migrate_and_check(tla, cfg);
    assert_eq!(
        report.outcome,
        spock_engine::Outcome::Ok,
        "unconstrained y = Req(5) with nested record payload must pass:\n{code}"
    );
    assert_eq!(report.distinct, 1, "{code}");
    assert!(
        code.contains("State::type_ok"),
        "TypeOK must still be checked for x when nested struct payload is widened:\n{code}"
    );

    // Negative control: constrained x = Req(5) must still fail TypeOK.
    let (bad_code, bad_report) = migrate_and_check(&tla.replace("x = Req(1)", "x = Req(5)"), cfg);
    assert!(
        matches!(bad_report.outcome, spock_engine::Outcome::InvariantViolated { .. }),
        "constrained x = Req(5) must still fail TypeOK: {:?}\n{bad_code}",
        bad_report.outcome
    );
}

/// Writes `modules` to a fresh directory, migrates the first with `cfg`, checks the result, and
/// returns the generated code with the engine's report.
fn migrate_modules_and_check(
    name: &str,
    modules: &[(&str, &str)],
    cfg: &str,
) -> (String, spock_engine::Report) {
    let dir = std::env::temp_dir().join(format!("spock_migrate_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("creates the directory");
    for (module, tla) in modules {
        std::fs::write(dir.join(format!("{module}.tla")), tla).expect("writes the module");
    }
    let root = dir.join(format!("{}.tla", modules[0].0));
    let cfg_path = root.with_extension("cfg");
    std::fs::write(&cfg_path, cfg).expect("writes the config");
    let migrated = migrate_file(&root, Some(&cfg_path), &MigrateOptions::default());
    std::fs::remove_dir_all(&dir).expect("removes the directory");
    let code = migrated.expect("migrates").code;
    let report = check_migrated(&code);
    (code, report)
}

const STORE: &str = r#"
---- MODULE Store ----
EXTENDS Naturals
CONSTANTS Keys, Vals, NIL
VARIABLES args, ret
TypeOK == /\ args \in {<<k>> : k \in Keys} \union {<<k, v>> : k \in Keys, v \in Vals} \union {NIL}
          /\ ret \in Vals \union {NIL}
Init == args = NIL /\ ret = NIL
====
"#;

const TREE: &str = r#"
---- MODULE Tree ----
EXTENDS Naturals, Sequences
CONSTANTS Keys, Vals, READY, GET, PUT
NIL == CHOOSE x : x \notin Keys
VARIABLES args, ret, dict, state
vars == <<args, ret, dict, state>>
TypeOk == /\ ret \in Vals \union {NIL}
          /\ state \in {READY, GET, PUT}
Init == args = NIL /\ ret = NIL /\ dict = [k \in 1..3 |-> NIL] /\ state = READY
GetReq(key) == /\ state = READY
               /\ args' = <<key>>
               /\ ret' = NIL
               /\ state' = GET
               /\ UNCHANGED dict
PutReq(key, val) == /\ state = READY
                    /\ args' = <<key, val>>
                    /\ ret' = NIL
                    /\ state' = PUT
                    /\ UNCHANGED dict
Get == LET key == args[1] IN
       /\ state = GET
       /\ ret' = dict[key]
       /\ state' = READY
       /\ UNCHANGED <<args, dict>>
Put == LET key == args[1]
           val == args[2] IN
       /\ state = PUT
       /\ dict' = [dict EXCEPT ![key] = val]
       /\ state' = READY
       /\ UNCHANGED <<args, ret>>
Next == \/ \E key \in Keys, val \in Vals : PutReq(key, val)
        \/ \E key \in Keys : GetReq(key)
        \/ Get
        \/ Put
Spec == Init /\ [][Next]_vars
Mapping == INSTANCE Store
====
"#;

const TREE_CFG: &str = "SPECIFICATION Spec
CONSTANTS
    READY = ready
    GET = get
    PUT = put
    NIL = nil
    Vals = {x, y}
    Keys = {1, 2, 3}
INVARIANT TypeOk
CHECK_DEADLOCK FALSE
";

/// `Tree`'s distinct states and depth, as TLC counts them.
const TREE_COUNTS: (u64, u32) = (379, 9);

#[test]
fn migrate_union_of_one_and_two_tuples_comes_from_a_refined_module() {
    // `MCbtree`: only `Mapping!TypeOK`, which the `.cfg` doesn't check, says that `args` is a
    // `<<key>>` or a `<<key, val>>`.
    let (code, report) =
        migrate_modules_and_check("union", &[("Tree", TREE), ("Store", STORE)], TREE_CFG);
    assert_eq!(report.outcome, Outcome::Ok, "{code}");
    assert_eq!((report.distinct, report.depth), TREE_COUNTS, "{code}");
    assert!(code.contains("VSeq { val: Seq<"), "{code}");
    assert!(code.contains("args: Option<ArgsVal>,"), "{code}");
}

#[test]
fn migrate_drops_only_the_unchecked_hints_that_are_wrong() {
    // `args` needs its shape from `Mapping!TypeOK`, and `bad` and `worse` are integers whatever
    // the unchecked `TypeInvariant` says of them.
    let with_bad = TREE
        .replace("VARIABLES args,", "VARIABLES bad, worse, args,")
        .replace("vars == <<args,", "vars == <<bad, worse, args,")
        .replace("Init == args", "Init == bad = 3 /\\ worse = 3 /\\ args")
        .replace("UNCHANGED dict", "UNCHANGED <<bad, worse, dict>>")
        .replace("UNCHANGED <<args,", "UNCHANGED <<bad, worse, args,");
    let hints = [
        "bad \\in BOOLEAN",
        "bad \\in Seq(1..2)",
        "bad \\in BOOLEAN /\\ worse \\in Seq(1..2)",
        "bad \\in BOOLEAN /\\ args \\in BOOLEAN",
    ];
    // Unrelated variables, and then ones whose wrong hints agree with each other.
    let related = with_bad.replace(
        "UNCHANGED <<bad, worse, args, dict>>",
        "UNCHANGED <<args, dict>> /\\ bad' = worse /\\ worse' = bad",
    );
    assert_ne!(related, with_bad);
    let cases = hints
        .map(|hint| (&with_bad, hint))
        .into_iter()
        .chain([(&related, "bad \\in BOOLEAN /\\ worse \\in BOOLEAN")]);
    for (tree, hint) in cases {
        let tree = tree.replace("Mapping ==", &format!("TypeInvariant == {hint}\nMapping =="));
        let (code, report) =
            migrate_modules_and_check("wrong_hint", &[("Tree", &tree), ("Store", STORE)], TREE_CFG);
        assert_eq!(report.outcome, Outcome::Ok, "{hint}:\n{code}");
        assert_eq!((report.distinct, report.depth), TREE_COUNTS, "{hint}:\n{code}");
        assert!(code.contains("args: Option<ArgsVal>,"), "{hint}:\n{code}");
        assert!(code.contains("bad: Int,"), "{hint}:\n{code}");
    }
}

#[test]
fn migrate_unchecked_union_of_tuples_does_not_narrow_its_payload() {
    // The unchecked `TypeOK` is wrong about the keys, which TLC never notices.
    let narrow = STORE
        .replace("{<<k>> : k \\in Keys}", "{<<k>> : k \\in 1..2}")
        .replace("k \\in Keys, v", "k \\in 1..2, v");
    assert_eq!(narrow.matches("1..2").count(), 2, "{narrow}");
    let (code, report) =
        migrate_modules_and_check("narrow", &[("Tree", TREE), ("Store", &narrow)], TREE_CFG);
    assert_eq!(report.outcome, Outcome::Ok, "{code}");
    assert_eq!((report.distinct, report.depth), TREE_COUNTS, "{code}");
}

#[test]
fn migrate_record_set_reuses_a_refined_modules_named_record() {
    // `EWD998PCal`: the refined `Init` draws `token` from `[pos : Node, q : {0}]`, whose `q` is
    // narrower than `Token`'s, but it is the same record. The module's name matters: `LoopToken`
    // sorts before the `Rec` a second struct would be called, as `EWD998Token` does.
    let spec = r#"
---- MODULE Loop ----
EXTENDS Integers
CONSTANT N
Node == 0..N-1
Token == [pos : Node, q : Int]
VARIABLE token
TypeOK == token \in Token
Init == token \in [pos : Node, q : {0}]
Next == \/ /\ token.pos > 0
           /\ token' = [pos |-> token.pos - 1, q |-> token.q + 1]
        \/ /\ token.pos = 0
           /\ token' = [pos |-> N-1, q |-> 0]
====
"#;
    let refining = r#"
---- MODULE LoopImpl ----
EXTENDS Integers
CONSTANT N
VARIABLES at, sum
vars == <<at, sum>>
Init == at = N-1 /\ sum = 0
Next == \/ at > 0 /\ at' = at - 1 /\ sum' = sum + 1
        \/ at = 0 /\ at' = N-1 /\ sum' = 0
Spec == Init /\ [][Next]_vars
token == [pos |-> at, q |-> sum]
Loop == INSTANCE Loop
LoopSpec == Loop!Init /\ [][Loop!Next]_token
====
"#;
    let cfg = "SPECIFICATION Spec\nCONSTANT N = 3\nPROPERTY LoopSpec\n";
    let (code, report) =
        migrate_modules_and_check("record", &[("LoopImpl", refining), ("Loop", spec)], cfg);
    assert_eq!(report.outcome, Outcome::Ok, "{code}");
    assert_eq!((report.distinct, report.depth), (3, 3), "{code}");
    assert_eq!(code.matches("struct ").count(), 2, "only `State` and `Token`:\n{code}");

    // Negative control: a token whose first `q` isn't 0 doesn't refine `Loop!Init`.
    let bad = refining.replace("at = N-1 /\\ sum = 0", "at = N-1 /\\ sum = 1");
    assert_ne!(bad, refining);
    let (bad_code, bad_report) =
        migrate_modules_and_check("record_bad", &[("LoopImpl", &bad), ("Loop", spec)], cfg);
    assert_ne!(bad_report.outcome, Outcome::Ok, "{bad_code}");
}

#[test]
fn migrate_unchecked_union_of_record_sets_does_not_narrow_its_payload() {
    let tla = r#"
---- MODULE UncheckedInlineUnion ----
EXTENDS Naturals
VARIABLES msgs, n
vars == <<msgs, n>>
TypeOK == msgs \in SUBSET ([type : {"a"}, v : 1..2] \cup [type : {"b"}, w : {0}])
Init == msgs = {} /\ n = 1
Next == \/ n < 5 /\ n' = n + 1 /\ msgs' = msgs \cup {[type |-> "a", v |-> n]}
        \/ n = 5 /\ n' = 6 /\ msgs' = msgs \cup {[type |-> "b", w |-> n]}
Spec == Init /\ [][Next]_vars
====
"#;
    let (code, report) = migrate_and_check(tla, "SPECIFICATION Spec\nCHECK_DEADLOCK FALSE\n");
    assert_eq!(report.outcome, Outcome::Ok, "{code}");
    assert_eq!((report.distinct, report.depth), (6, 6), "{code}");

    // Negative control: checked, the same `TypeOK` fails on `v = 3`.
    let cfg = "SPECIFICATION Spec\nINVARIANT TypeOK\nCHECK_DEADLOCK FALSE\n";
    let (checked_code, checked_report) = migrate_and_check(tla, cfg);
    assert!(
        matches!(checked_report.outcome, Outcome::InvariantViolated { .. }),
        "{:?}\n{checked_code}",
        checked_report.outcome
    );
}

#[test]
fn migrate_unchecked_type_ok_does_not_narrow_a_checked_ones_record() {
    let tla = r#"
---- MODULE SharedRecordShape ----
EXTENDS Integers, Sequences
VARIABLES x, y, n
vars == <<x, y, n>>
TypeOK == x \in [q : Seq(Int)]
TypeInvariant == y \in [q : Seq(1..2)]
Init == x = [q |-> <<>>] /\ y = [q |-> <<>>] /\ n = 0
Next == n < 3 /\ n' = n + 1 /\ x' = [q |-> Append(x.q, n + 5)] /\ y' = y
Spec == Init /\ [][Next]_vars
====
"#;
    let cfg = "SPECIFICATION Spec\nINVARIANT TypeOK\nCHECK_DEADLOCK FALSE\n";
    let (code, report) = migrate_and_check(tla, cfg);
    assert_eq!(report.outcome, Outcome::Ok, "{code}");
    assert_eq!((report.distinct, report.depth), (4, 4), "{code}");
}

#[test]
fn migrate_unchecked_record_sets_of_one_shape_are_one_struct() {
    let tla = r#"
---- MODULE SameRecordShape ----
EXTENDS Naturals
VARIABLES x, y, n
vars == <<x, y, n>>
TypeOK == /\ x \in [s : SUBSET (1..2)]
          /\ y \in [s : SUBSET (1..2)]
Init == x = [s |-> {}] /\ y = [s |-> {}] /\ n = 0
Next == n < 3 /\ n' = n + 1 /\ x' = y /\ y' = [s |-> {n}]
Spec == Init /\ [][Next]_vars
====
"#;
    let (code, report) = migrate_and_check(tla, "SPECIFICATION Spec\nCHECK_DEADLOCK FALSE\n");
    assert_eq!(report.outcome, Outcome::Ok, "{code}");
    assert_eq!((report.distinct, report.depth), (4, 4), "{code}");
}

const COMPETING_RECORDS: &str = r#"
---- MODULE CompetingRecords ----
EXTENDS Integers, Sequences
VARIABLE x
vars == <<x>>
A == [q : Int]
B == [q : 1..2]
TypeOK == x \in DOMAIN_SET
Init == x = INITIAL
Next == x' = LATER
Spec == Init /\ [][Next]_vars
====
"#;

/// Asserts that `x \in set`, for a `set` that has `initial` and not `later`, is violated when the
/// `.cfg` checks it and constrains nothing when it doesn't.
fn assert_only_a_checked_membership_constrains(set: &str, initial: &str, later: &str) {
    let tla = COMPETING_RECORDS
        .replace("DOMAIN_SET", set)
        .replace("INITIAL", initial)
        .replace("LATER", later);
    let cfg = "SPECIFICATION Spec\nCHECK_DEADLOCK FALSE\n";
    let (code, report) = migrate_and_check(&tla, cfg);
    assert_eq!(report.outcome, Outcome::Ok, "unchecked {set}:\n{code}");
    assert_eq!((report.distinct, report.depth), (2, 2), "unchecked {set}:\n{code}");

    let (code, report) = migrate_and_check(&tla, &format!("{cfg}INVARIANT TypeOK\n"));
    assert!(
        matches!(report.outcome, Outcome::InvariantViolated { .. }),
        "checked {set}: {:?}\n{code}",
        report.outcome
    );
}

#[test]
fn migrate_only_a_checked_inline_record_set_constrains_its_fields() {
    assert_only_a_checked_membership_constrains("[q : 1..2]", "[q |-> 1]", "[q |-> 5]");
}

#[test]
fn migrate_only_a_checked_named_record_set_constrains_its_fields() {
    assert_only_a_checked_membership_constrains("B", "[q |-> 1]", "[q |-> 5]");
}

#[test]
fn migrate_only_a_checked_record_set_in_a_container_constrains_its_fields() {
    assert_only_a_checked_membership_constrains("Seq(B)", "<<[q |-> 1]>>", "<<[q |-> 5]>>");
    assert_only_a_checked_membership_constrains(
        "[1..2 -> B]",
        "[i \\in 1..2 |-> [q |-> 1]]",
        "[i \\in 1..2 |-> [q |-> 5]]",
    );
}

#[test]
fn migrate_an_unchecked_type_ok_gives_way_to_the_actions() {
    // Nothing checks that `x`, an integer, is in `set`, so TLC never notices that it isn't.
    for set in ["BOOLEAN", "Seq(1..2)", "SUBSET (1..2)", "{\"a\", \"b\"}", "[q : 1..2]"] {
        let tla = COMPETING_RECORDS
            .replace("DOMAIN_SET", set)
            .replace("INITIAL", "3")
            .replace("LATER", "x");
        let (code, report) = migrate_and_check(&tla, "SPECIFICATION Spec\nCHECK_DEADLOCK FALSE\n");
        assert_eq!(report.outcome, Outcome::Ok, "{set}:\n{code}");
        assert_eq!(report.distinct, 1, "{set}:\n{code}");
        assert!(code.contains("x: Int,"), "{set}:\n{code}");
    }
}

#[test]
fn recursive_higher_order_calls_stay_unexpanded() {
    // FuzzTLA tlx-015. The file loader inlines higher-order calls before inference.
    // A single-element domain keeps this regression small even without the guard.
    let tla = r#"
---- MODULE FoldLower ----
EXTENDS Integers
RECURSIVE Fold(_, _, _)
Fold(Op(_, _), v, S) == IF S = {} THEN v ELSE Fold(Op, Op(v, 1), S \ {1})
Plus(a, b) == a + b
Apply(Op(_, _), v) == Op(v, 1)
VARIABLE x
Init == x = 0
Next == x' = x
Inv == x = 0 /\ PRED
====
"#;
    let cfg = parse_cfg("INIT Init\nNEXT Next\nINVARIANT Inv\n").unwrap();
    let migrate = |pred: &str| {
        let mut m = spock_migrate::parse::parse_tla(&tla.replace("PRED", pred)).unwrap();
        spock_migrate::parse::inline_higher_order_ops(&mut m);
        let env = spock_migrate::infer::infer_module(&m, &cfg, &Default::default());
        spock_migrate::emit::emit_spock(&m, &cfg, &env, &MigrateOptions::default())
    };
    let recursive = migrate("Fold(Plus, x, {1}) = 1");
    assert!(
        recursive.typecheck_errors.iter().any(|e| e.to_ascii_lowercase().contains("fold")),
        "{:?}",
        recursive.typecheck_errors
    );
    assert!(spock_types::load_all("partial.spock", &recursive.code, None).is_err());

    // A repeated call in the input is valid. The unused Fold must not poison it.
    let nested = migrate("Apply(Plus, Apply(Plus, x)) = 2");
    assert!(nested.typecheck_errors.is_empty(), "{:?}", nested.typecheck_errors);
    assert_eq!(check_migrated(&nested.code).outcome, Outcome::Ok);
}

#[test]
fn user_defined_recursive_fold_set_is_not_replaced_by_builtin() {
    let cfg = "INIT Init\nNEXT Next\nINVARIANT Inv\nCHECK_DEADLOCK FALSE\n";
    let assert_refused = |tla: &str| {
        for optimize in [true, false] {
            let r = migrate_str(tla, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
                .unwrap();
            assert!(!r.typecheck_errors.is_empty(), "optimize={optimize}\n{}", r.code);
        }
    };

    // Reviewer reproducer (TLC 2.19: rc=151, Inv is equal to FALSE).
    assert_refused(
        r#"---- MODULE ReviewerFold ----
EXTENDS Integers, FiniteSets
RECURSIVE FoldSet(_, _, _)
FoldSet(Op(_, _), v, S) == IF S = {} THEN 999 ELSE FoldSet(Op, 999, S \ {CHOOSE y \in S : TRUE})
Plus(a, b) == a + b
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == FoldSet(Plus, 0, {1, 2}) = 3
====
"#,
    );

    // spock-eng reproducer (TLC 2.19: rc=151, Inv is equal to FALSE).
    assert_refused(
        r#"---- MODULE EngFold ----
EXTENDS Integers, FiniteSets
RECURSIVE FoldSet(_, _, _)
FoldSet(Op(_, _), v, S) ==
    IF S = {} THEN 999
    ELSE LET e == CHOOSE e \in S : TRUE IN FoldSet(Op, v, S \ {e})
Plus(a, b) == a + b
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == FoldSet(Plus, 0, {1, 2}) = 3
====
"#,
    );

    // Swapped operator argument order Op(e, v) != Op(v, e) (TLC 2.19: rc=151, 1 - 10 = -9 != 9).
    assert_refused(
        r#"---- MODULE SwapFold ----
EXTENDS Integers, FiniteSets
RECURSIVE FoldSet(_, _, _)
FoldSet(Op(_, _), v, S) ==
    IF S = {} THEN v
    ELSE LET e == CHOOSE e \in S : TRUE IN FoldSet(Op, Op(e, v), S \ {e})
Sub(a, b) == a - b
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == FoldSet(Sub, 10, {1}) = 9
====
"#,
    );

    // Custom recursive FoldSet inside a LET.
    assert_refused(
        r#"---- MODULE LetFold ----
EXTENDS Integers, FiniteSets
Plus(a, b) == a + b
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == LET RECURSIVE FoldSet(_, _, _)
           FoldSet(Op(_, _), v, S) ==
               IF S = {} THEN 999
               ELSE LET e == CHOOSE e \in S : TRUE IN FoldSet(Op, v, S \ {e})
       IN FoldSet(Plus, 0, {1, 2}) = 3
====
"#,
    );

    // Custom recursive FoldFunction must not fall through to the FoldFunction builtin.
    assert_refused(
        r#"---- MODULE CustomFoldFn ----
EXTENDS Integers, FiniteSets
RECURSIVE FoldFunction(_, _, _)
FoldFunction(Op(_, _), v, f) == IF DOMAIN f = {} THEN 999 ELSE FoldFunction(Op, 999, f)
Plus(a, b) == a + b
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == FoldFunction(Plus, 0, [k \in {1, 2} |-> k]) = 3
====
"#,
    );

    // Custom recursive FoldSet imported via EXTENDS and unaliased INSTANCE.
    let dir = std::env::temp_dir().join(format!("spock-custom-fold-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let helper = dir.join("CustomFoldHelper.tla");
    std::fs::write(
        &helper,
        r#"---- MODULE CustomFoldHelper ----
EXTENDS Integers, FiniteSets
RECURSIVE FoldSet(_, _, _)
FoldSet(Op(_, _), v, S) ==
    IF S = {} THEN 999
    ELSE LET e == CHOOSE e \in S : TRUE IN FoldSet(Op, v, S \ {e})
====
"#,
    )
    .unwrap();
    for (name, import_line) in [
        ("ExtMain", "EXTENDS Integers, FiniteSets, CustomFoldHelper"),
        ("InstMain", "EXTENDS Integers, FiniteSets\nINSTANCE CustomFoldHelper"),
    ] {
        let main = dir.join(format!("{name}.tla"));
        let main_cfg = dir.join(format!("{name}.cfg"));
        std::fs::write(
            &main,
            format!(
                "---- MODULE {name} ----\n{import_line}\nPlus(a, b) == a + b\nVARIABLE x\nInit == x = 0\nNext == UNCHANGED x\nInv == FoldSet(Plus, 0, {{1, 2}}) = 3\n====\n"
            ),
        )
        .unwrap();
        std::fs::write(&main_cfg, cfg).unwrap();
        for optimize in [true, false] {
            let r = spock_migrate::migrate_file(
                &main,
                Some(&main_cfg),
                &MigrateOptions { optimize, ..Default::default() },
            )
            .unwrap();
            assert!(!r.typecheck_errors.is_empty(), "{name}, optimize={optimize}\n{}", r.code);
        }
    }
    let _ = std::fs::remove_dir_all(&dir);

    // Non-recursive user FoldSet must be inlined faithfully (not hijacked by builtin).
    let nonrec = r#"---- MODULE NonRecFold ----
EXTENDS Integers, FiniteSets
FoldSet(Op(_, _), v, S) == Op(v, 99)
Plus(a, b) == a + b
VARIABLE x
Init == x = 0
Next == UNCHANGED x
Inv == FoldSet(Plus, 0, {1, 2}) = 99
====
"#;
    for optimize in [true, false] {
        let r = migrate_str(nonrec, Some(cfg), &MigrateOptions { optimize, ..Default::default() })
            .unwrap();
        assert!(r.typecheck_errors.is_empty(), "{:?}\n{}", r.typecheck_errors, r.code);
        assert_eq!(check_migrated(&r.code).outcome, Outcome::Ok);
    }
}
