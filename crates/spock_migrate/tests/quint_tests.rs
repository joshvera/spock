//! Unit and end-to-end verification tests for Quint (`.qnt`) -> Spock (`.spock`) migration.

use spock_engine::{Options, Outcome, check};
use spock_migrate::{MigrateOptions, migrate_file, migrate_quint_str};

fn migrate_and_check(quint_src: &str, opts: &MigrateOptions) -> (String, spock_engine::Report) {
    let res = migrate_quint_str(quint_src, opts).expect("quint migration should succeed");
    assert!(res.formatted, "migrated Spock code failed to format:\n{}", res.code);
    assert!(
        res.typecheck_errors.is_empty(),
        "migrated Spock code had typecheck errors: {:?}\n--- CODE ---\n{}",
        res.typecheck_errors,
        res.code
    );
    let program = spock_types::load_all("test.spock", &res.code, None)
        .unwrap_or_else(|errs| panic!("load_all failed: {errs:?}\n{}", res.code));
    let report = check(&program, &Options::exact());
    (res.code, report)
}

#[test]
fn migrate_river_crossing_verifies_exact() {
    let src = r#"
module river {
  var origin: Set[str]
  var boat: Set[str]
  var destination: Set[str]

  pure def isSafe(location: Set[str]): bool = and {
    Set("goat", "cabbage").subseteq(location) implies location.contains("farmer"),
    Set("goat", "wolf").subseteq(location) implies location.contains("farmer"),
  }

  action init = all {
    origin' = Set("wolf", "goat", "cabbage", "farmer"),
    boat' = Set(),
    destination' = Set(),
  }

  action embarkOrigin = all {
    origin.contains("farmer"),
    nondet toEmbark =
      powerset(origin)
        .filter(s => size(s) <= 2 and "farmer".in(s))
        .oneOf()
    all {
      isSafe(origin.exclude(toEmbark)),
      boat' = boat.union(toEmbark),
      origin' = origin.exclude(toEmbark),
      destination' = destination,
    }
  }

  action disembarkDestination = all {
    boat.contains("farmer"),
    boat' = Set(),
    destination' = destination.union(boat),
    origin' = origin,
  }

  action embarkDestination = all {
    destination.contains("farmer"),
    nondet toEmbark =
      powerset(destination)
        .filter(s => size(s) <= 2 and "farmer".in(s))
        .oneOf()
    all {
      isSafe(destination.exclude(toEmbark)),
      boat' = boat.union(toEmbark),
      destination' = destination.exclude(toEmbark),
      origin' = origin,
    }
  }

  action disembarkOrigin = all {
    boat.contains("farmer"),
    boat' = Set(),
    origin' = origin.union(boat),
    destination' = destination,
  }

  action step = any {
    embarkOrigin,
    disembarkDestination,
    embarkDestination,
    disembarkOrigin,
  }

  invariant safety = and {
    isSafe(origin),
    isSafe(boat),
    isSafe(destination)
  }

  observation solved = and {
    origin == Set(),
    boat == Set(),
  }

  invariant consistency = and {
    origin.intersect(destination) == Set(),
    origin.intersect(boat) == Set(),
    boat.intersect(destination) == Set(),
  }
}
"#;
    let (_code, report) = migrate_and_check(src, &MigrateOptions::default());
    assert!(matches!(report.outcome, Outcome::Ok), "expected Ok, got {:?}", report.outcome);
    assert_eq!(report.distinct, 20);
    assert_eq!(report.depth, 15);
}

#[test]
fn migrate_tictactoe_sum_types_maps_and_subactions() {
    let src = r#"
module tictactoe {
  type Player = X | O
  type Square = Occupied(Player) | Empty

  var board: int -> (int -> Square)
  var nextTurn: Player

  pure val boardCoordinates = tuples(1.to(3), 1.to(3))

  pure val winningPatterns = Set(
    Set((1,1), (1,2), (1,3)),
    Set((2,1), (2,2), (2,3)),
    Set((3,1), (3,2), (3,3)),
    Set((1,1), (2,1), (3,1)),
    Set((1,2), (2,2), (3,2)),
    Set((1,3), (2,3), (3,3)),
    Set((1,1), (2,2), (3,3)),
    Set((3,1), (2,2), (1,3))
  )

  pure val corners = Set((1,1), (3,1), (1,3), (3,3))

  def square(coordinate: (int, int)): Square =
    board.get(coordinate._1).get(coordinate._2)

  def hasPlayer(coordinate, player) = match square(coordinate) {
    | Empty       => false
    | Occupied(p) => player == p
  }

  def isEmpty(coordinate) = match square(coordinate) {
    | Empty => true
    | _     => false
  }

  val boardEmpty = boardCoordinates.forall(isEmpty)
  def won(player) = winningPatterns.exists(pattern =>
    pattern.forall(coordinate => hasPlayer(coordinate, player))
  )
  val boardFull = not(boardCoordinates.exists(isEmpty))
  val gameOver = won(X) or won(O) or boardFull

  def canWinWithPattern(pattern) = and {
    pattern.filter(coordinate => coordinate.hasPlayer(X)).size() == 2,
    pattern.filter(coordinate => coordinate.isEmpty()).size() == 1,
  }
  def canBlockWithPattern(pattern) = and {
    pattern.filter(coordinate => coordinate.hasPlayer(O)).size() == 2,
    pattern.filter(coordinate => coordinate.isEmpty()).size() == 1,
  }
  def canSetupWinWithPattern(pattern) = and {
    pattern.filter(coordinate => coordinate.hasPlayer(X)).size() == 1,
    pattern.filter(coordinate => coordinate.isEmpty()).size() == 2,
  }

  val canWin = winningPatterns.exists(canWinWithPattern)
  val canBlock = winningPatterns.exists(canBlockWithPattern)
  val canTakeCenter = isEmpty((2,2))
  val canSetupWin = winningPatterns.exists(canSetupWinWithPattern)

  action Move(player, coordinate) = all {
    isEmpty(coordinate),
    board' = board.setBy(
      coordinate._1,
      row => row.set(coordinate._2, Occupied(player))
    ),
  }

  action Win = all {
    canWin,
    nondet pattern = winningPatterns.filter(canWinWithPattern).oneOf()
    nondet coordinate = pattern.filter(isEmpty).oneOf()
    Move(X, coordinate),
  }

  action Block = all {
    canBlock,
    nondet pattern = winningPatterns.filter(canBlockWithPattern).oneOf()
    nondet coordinate = pattern.filter(isEmpty).oneOf()
    Move(X, coordinate),
  }

  action TakeCenter = Move(X, (2, 2))

  action SetupWin = all {
    nondet pattern = winningPatterns.filter(canSetupWinWithPattern).oneOf()
    nondet coordinate = pattern.filter(isEmpty).oneOf()
    Move(X, coordinate),
  }

  action MoveToEmpty(player) =
    nondet coordinate = boardCoordinates.filter(isEmpty).oneOf()
    Move(player, coordinate)

  action StartInCorner =
    nondet corner = oneOf(corners)
    Move(X, corner)

  action MoveX = all {
    nextTurn == X,
    not(gameOver),
    if (boardEmpty) StartInCorner else
    if (canWin) Win else
    if (canBlock) Block else
    if (canTakeCenter) TakeCenter else
    if (canSetupWin) SetupWin else
    MoveToEmpty(X),
    nextTurn' = O,
  }

  action MoveO = all {
    nextTurn == O,
    not(gameOver),
    MoveToEmpty(O),
    nextTurn' = X,
  }

  action init = all {
    nextTurn' = X,
    board' = 1.to(3).mapBy(_ => 1.to(3).mapBy(_ => Empty)),
  }

  action step = any {
    MoveX,
    MoveO,
    all { gameOver, board' = board, nextTurn' = nextTurn },
  }

  invariant OHasNotWon = not(won(O))
}
"#;
    let (_code, report) = migrate_and_check(src, &MigrateOptions::default());
    assert!(matches!(report.outcome, Outcome::Ok), "expected Ok, got {:?}", report.outcome);
    assert_eq!(report.distinct, 871);
}

#[test]
fn migrate_two_phase_commit_with_instance_and_temporal() {
    let src = r#"
module two_phase_commit {
  const participants: Set[str]

  type Stage = Working | Prepared | Committed | Aborted
  type Message =
    | CoordinatorAbort
    | CoordinatorCommit
    | ParticipantPrepared(str)

  var stages: str -> Stage
  var coordinatorStage: Stage
  var votes: Set[str]
  var messages: Set[Message]

  action init = all {
    stages' = participants.mapBy(p => Working),
    coordinatorStage' = Working,
    votes' = Set(),
    messages' = Set(),
  }

  action receivesVote(p: str): bool = all {
    coordinatorStage == Working,
    messages.contains(ParticipantPrepared(p)),
    votes' = votes.union(Set(p))
  }

  action decidesOnCommit = all {
    coordinatorStage == Working,
    votes == participants,
    coordinatorStage' = Committed,
    messages' = messages.union(Set(CoordinatorCommit))
  }

  action decidesOnAbort = all {
    coordinatorStage == Working,
    coordinatorStage' = Aborted,
    messages' = messages.union(Set(CoordinatorAbort))
  }

  action prepares(p: str): bool = all {
    stages.get(p) == Working,
    stages' = stages.put(p, Prepared),
    messages' = messages.union(Set(ParticipantPrepared(p)))
  }

  action aborts(p: str): bool = all {
    or {
      stages.get(p) == Working,
      messages.contains(CoordinatorAbort),
    },
    stages' = stages.put(p, Aborted),
    messages' = messages
  }

  action commits(p: str): bool = all {
    messages.contains(CoordinatorCommit),
    stages' = stages.put(p, Committed),
    messages' = messages
  }

  action step = any {
    all {
      nondet p = participants.oneOf()
      any { prepares(p), aborts(p), commits(p) },
      coordinatorStage' = coordinatorStage,
      votes' = votes,
    },
    all {
      any { decidesOnCommit, decidesOnAbort },
      votes' = votes,
      stages' = stages,
    },
    all {
      nondet p = participants.oneOf()
      receivesVote(p),
      coordinatorStage' = coordinatorStage,
      stages' = stages,
      messages' = messages,
    }
  }

  invariant consistency = tuples(participants, participants).forall(((p1, p2)) =>
    not(stages.get(p1) == Committed and stages.get(p2) == Aborted)
  )

  temporal commitStays = always(coordinatorStage == Committed implies always(coordinatorStage == Committed))
}

module two_phase_commit_2 {
  import two_phase_commit(participants = Set("p1", "p2")).*
}
"#;
    let (_code, report) = migrate_and_check(src, &MigrateOptions::default());
    assert!(matches!(report.outcome, Outcome::Ok), "expected Ok, got {:?}", report.outcome);
    assert!(report.distinct > 10);
}

#[test]
fn migrate_coin_set_fold_and_string_aliases() {
    let src = r#"
module mini_coin {
  type Addr = str
  type UInt = int

  pure val MAX_BAL = 3
  pure val ADDR = Set("alice", "bob")

  var minter: Addr
  var balances: Addr -> UInt

  pure def isUInt(i: int): bool = 0 <= i and i <= MAX_BAL
  def require(cond: bool): bool = cond

  val totalSupply = ADDR.fold(0, (sum, a) => sum + balances.get(a))

  action init: bool = {
    nondet sender = oneOf(ADDR)
    all {
      minter' = sender,
      balances' = ADDR.mapBy(a => 0),
    }
  }

  action mint(sender: Addr, receiver: Addr, amount: UInt): bool = all {
    require(sender == minter),
    val newBal = balances.get(receiver) + amount
    all {
      require(isUInt(newBal)),
      balances' = balances.set(receiver, newBal),
      minter' = minter,
    }
  }

  action send(sender: Addr, receiver: Addr, amount: UInt): bool = all {
    require(amount <= balances.get(sender)),
    if (sender == receiver) {
      balances' = balances
    } else {
      val newSenderBal = balances.get(sender) - amount
      val newReceiverBal = balances.get(receiver) + amount
      all {
        require(isUInt(newSenderBal)),
        require(isUInt(newReceiverBal)),
        balances' = balances.set(sender, newSenderBal).set(receiver, newReceiverBal),
      }
    },
    minter' = minter,
  }

  action step: bool = {
    nondet sender = oneOf(ADDR)
    nondet receiver = oneOf(ADDR)
    nondet amount = 0.to(MAX_BAL).oneOf()
    any {
      mint(sender, receiver, amount),
      send(sender, receiver, amount),
    }
  }

  invariant balancesNonNegative = ADDR.forall(a => balances.get(a) >= 0)
  invariant totalSupplyBounded = totalSupply <= MAX_BAL * ADDR.size()
}
"#;
    let (_code, report) = migrate_and_check(src, &MigrateOptions::default());
    assert!(matches!(report.outcome, Outcome::Ok), "expected Ok, got {:?}", report.outcome);
    assert_eq!(report.distinct, 32); // 2 minters * 4^2 balance states
}

#[test]
fn migrate_lists_options_and_foldl() {
    let src = r#"
module list_opt {
  type Option[a] = Some(a) | None

  pure def getOr(o: Option[int], d: int): int =
    match o {
    | Some(x) => x
    | None    => d
    }

  var votes: List[Option[int]]
  var total: int

  action init = all {
    votes' = [],
    total' = 0,
  }

  action pushVote(v: int): bool = all {
    votes.length() < 2,
    val nextVotes = votes.append(Some(v))
    all {
      votes' = nextVotes,
      total' = nextVotes.foldl(0, (acc, item) => acc + getOr(item, 0)),
    }
  }

  action clearVote(i: int): bool = all {
    val nextVotes = votes.replaceAt(i, None)
    all {
      votes' = nextVotes,
      total' = nextVotes.foldl(0, (acc, item) => acc + getOr(item, 0)),
    }
  }

  action step = any {
    all {
      votes.length() < 2,
      nondet v = oneOf(Set(1, 2))
      pushVote(v),
    },
    all {
      votes.length() > 0,
      nondet i = oneOf(votes.indices())
      clearVote(i),
    },
    all {
      votes.length() > 0,
      val headVal = getOr(votes.head(), 0)
      val tailLen = votes.tail().length()
      all {
        headVal >= 0,
        tailLen == votes.length() - 1,
        range(0, 2) == List(0, 1),
        votes.slice(0, votes.length()) == votes,
        votes.select(o => getOr(o, 0) > 0).length() <= votes.length(),
        votes' = votes,
        total' = total,
      }
    }
  }

  invariant totalNonNeg = total >= 0
}
"#;
    let (_code, report) = migrate_and_check(src, &MigrateOptions::default());
    assert!(matches!(report.outcome, Outcome::Ok), "expected Ok, got {:?}", report.outcome);
    assert!(report.distinct >= 10);
}

#[test]
fn migrate_records_spread_with_and_destructuring() {
    let src = r#"
module record_ops {
  type Account = { owner: str, balance: int }

  var acc: Account
  var logs: List[int]

  action init = all {
    acc' = { owner: "alice", balance: 0 },
    logs' = [],
  }

  action deposit = all {
    acc.balance < 3,
    val { owner, balance } = acc
    val updated = acc.with("balance", balance + 1)
    val copy = { ...updated, owner: owner }
    all {
      acc.fieldNames() == Set("owner", "balance"),
      acc' = copy,
      logs' = if (logs.length() < 3) logs.concat([balance + 1]) else logs,
    }
  }

  action reset = all {
    acc.balance == 3,
    acc' = { owner: "alice", balance: 0 },
    logs' = [],
  }

  action step = any { deposit, reset }

  invariant balBounded = acc.balance >= 0 and acc.balance <= 3
}
"#;
    let (_code, report) = migrate_and_check(src, &MigrateOptions::default());
    assert!(matches!(report.outcome, Outcome::Ok), "expected Ok, got {:?}", report.outcome);
    assert_eq!(report.distinct, 4);
}

#[test]
fn migrate_maps_set_to_map_and_set_of_maps() {
    let src = r#"
module map_ops {
  var m: int -> int

  pure val KEYS = Set(0, 1)

  action init = all {
    nondet initM = setOfMaps(KEYS, Set(0, 1)).oneOf()
    m' = initM,
  }

  action flip(k: int): bool = all {
    val cur = m.get(k)
    val rebuilt = m.keys().map(x => (x, m.get(x))).setToMap()
    all {
      rebuilt == m,
      m.values().subseteq(Set(0, 1)),
      m' = m.setBy(k, v => 1 - v),
    }
  }

  action step = {
    nondet k = oneOf(KEYS)
    flip(k)
  }

  invariant keysFixed = m.keys() == KEYS
}
"#;
    let (_code, report) = migrate_and_check(src, &MigrateOptions::default());
    assert!(matches!(report.outcome, Outcome::Ok), "expected Ok, got {:?}", report.outcome);
    assert_eq!(report.distinct, 4);
}

#[test]
fn migrate_weak_and_strong_fairness_temporal() {
    let weak_ok = r#"
module wf {
  var done: bool
  action init = done' = false
  action finish = all { not(done), done' = true }
  action noop = done' = done
  action step = any { finish, noop }
  val vars = done
  temporal eventuallyDone = weakFair(finish, vars) implies eventually(done)
  temporal notDoneLeadsToDone = weakFair(finish, vars) implies (not(done) leadsTo done)
}
"#;
    let (_code, report) = migrate_and_check(weak_ok, &MigrateOptions::default());
    assert!(matches!(report.outcome, Outcome::Ok), "expected Ok, got {:?}", report.outcome);

    let weak_violated = r#"
module wf_bad {
  var done: bool
  action init = done' = false
  action finish = all { not(done), done' = true }
  action noop = done' = done
  action step = any { finish, noop }
  temporal noFairness = not(done) leadsTo done
}
"#;
    let (_code2, report2) = migrate_and_check(weak_violated, &MigrateOptions::default());
    assert!(
        matches!(report2.outcome, Outcome::TemporalViolated { .. }),
        "expected TemporalViolated without fairness, got {:?}",
        report2.outcome
    );
}

#[test]
fn migrate_aliased_instances_and_imports() {
    let src = r#"
module Counter {
  const MAX: int
  var count: int

  action init = count' = 0
  action inc = all {
    count < MAX,
    count' = count + 1,
  }
  action reset = all {
    count == MAX,
    count' = 0,
  }
}

module DualCounters {
  import Counter(MAX = 1) as C1
  import Counter(MAX = 2) as C2

  action init = all { C1::init, C2::init }

  action step = any {
    all { C1::inc, C2::count' = C2::count },
    all { C1::reset, C2::count' = C2::count },
    all { C2::inc, C1::count' = C1::count },
    all { C2::reset, C1::count' = C1::count },
  }

  invariant bounds = C1::count <= 1 and C2::count <= 2
}
"#;
    let (_code, report) = migrate_and_check(src, &MigrateOptions::default());
    assert!(matches!(report.outcome, Outcome::Ok), "expected Ok, got {:?}", report.outcome);
    assert_eq!(report.distinct, 6); // 2 * 3
}

#[test]
fn migrate_file_autodetects_qnt_and_resolves_from_imports() {
    let dir = std::env::temp_dir().join(format!("spock_quint_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let lib_path = dir.join("math_lib.qnt");
    let main_path = dir.join("app.qnt");

    std::fs::write(
        &lib_path,
        r#"
module math_lib {
  pure def clamp(x: int, hi: int): int = if (x > hi) hi else x
  pure def unusedHelper(x: int): int = x * 2
}
"#,
    )
    .unwrap();

    std::fs::write(
        &main_path,
        r#"
module app {
  import math_lib.* from "./math_lib"

  var x: int

  action init = x' = 0
  action step = x' = clamp(x + 1, 3)

  invariant bounded = x >= 0 and x <= 3
}
"#,
    )
    .unwrap();

    let res = migrate_file(&main_path, None, &MigrateOptions::default())
        .expect("migrate_file should auto-detect .qnt");
    assert!(res.formatted, "should format:\n{}", res.code);
    assert!(res.typecheck_errors.is_empty(), "errors: {:?}\n{}", res.typecheck_errors, res.code);
    // Unused external helper should be tree-shaken!
    assert!(!res.code.contains("unused_helper"), "unused external helper should be tree-shaken");
    let program = spock_types::load_all("app.spock", &res.code, None).unwrap();
    let report = check(&program, &Options::exact());
    let _ = std::fs::remove_dir_all(&dir);
    assert!(matches!(report.outcome, Outcome::Ok));
    assert_eq!(report.distinct, 4);
}

#[test]
fn migrate_counters_skips_run_scenarios_with_diagnostic() {
    let src = r#"
module counters {
  var n: int

  action init = { n' = 1 }
  action OnEven = all { n % 2 == 0, n' = n / 2 }
  action OnInc = all { n < 4, n' = n + 1 }
  action step = any { OnEven, OnInc }

  invariant positive = n >= 1 and n <= 4

  run run1 = { init.then(OnInc) }
}
"#;
    let res = migrate_quint_str(src, &MigrateOptions::default()).unwrap();
    assert!(res.formatted);
    assert!(res.typecheck_errors.is_empty(), "{:?}\n{}", res.typecheck_errors, res.code);
    assert!(res.diagnostics.iter().any(|d| d.message.contains("run")));
    let program = spock_types::load_all("counters.spock", &res.code, None).unwrap();
    let report = check(&program, &Options::exact());
    assert!(matches!(report.outcome, Outcome::Ok));
    assert_eq!(report.distinct, 4);
}

#[test]
fn parse_quint_lexer_and_precedence_edge_cases() {
    use spock_migrate::quint::ast::{QBinOp, QDecl, QExpr, QUnaryOp};
    use spock_migrate::quint::parse::parse_quint;

    let src = r#"#!/usr/bin/env quint
// line comment
/* block * comment */
module prec_test {
  /// doc comment
  pure val hex_and_sep = 0x1_00 + 1_000
  pure val neg_pow = -2^8
  pure val logic = (1 == 1 and (2 == 2 or 3 == 4)) implies true
  pure def sub_newline(a: int, b: int): bool = {
    val df = a - b
    -10 <= df and df <= 10
  }
}
"#;
    let file = parse_quint(src).expect("should parse all Quint syntax edge cases");
    assert_eq!(file.modules.len(), 1);
    assert_eq!(file.modules[0].name, "prec_test");
    assert_eq!(file.modules[0].decls.len(), 4);

    // Verify `-2^8` parses as `-(2^8)` per Quint.g4 precedence (`^` tighter than unary `-`).
    if let QDecl::Oper(op) = &file.modules[0].decls[1] {
        assert_eq!(
            op.body,
            Some(QExpr::Unary(
                QUnaryOp::Neg,
                Box::new(QExpr::Binary(
                    QBinOp::Pow,
                    Box::new(QExpr::Int("2".into())),
                    Box::new(QExpr::Int("8".into())),
                ))
            ))
        );
    } else {
        panic!("expected Oper for neg_pow");
    }
}

#[test]
fn migrate_arith_assumptions_and_prefix_int_ops() {
    let src = r#"
module arith_and_assume {
  const N: int
  assume nPos = N >= 2

  var x: int

  action init = x' = 0
  action step = all {
    val nextX = x.iadd(1).imod(N)
    all {
      nextX.ige(0),
      nextX.ilt(N),
      2.ipow(3) == 8,
      x' = nextX,
    }
  }

  invariant inBounds = 0 <= x and x < N
}

module arith_and_assume_3 {
  import arith_and_assume(N = 3).*
}
"#;
    let (_code, report) = migrate_and_check(src, &MigrateOptions::default());
    assert!(matches!(report.outcome, Outcome::Ok), "expected Ok, got {:?}", report.outcome);
    assert_eq!(report.distinct, 3);
}
