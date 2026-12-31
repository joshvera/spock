# `spock diff` Corpus Triage (`17db21f7` / `34fbc7c0`)

Bottom line: **zero checker bugs were found across all 1,102 checked models.**
- **3 of the 5 verdict differences** (`IntClocks_7`, `PlainSealReplay_layer`, `WALReplica/S3_rep_nogate_I3`) are **`tlc-artifact`** (TLC timeout, dual-violation BFS tie-break with omitted `CHECK_DEADLOCK FALSE`, and underspecified TLA+ `CHOOSE` tie-break with omitted `CHECK_DEADLOCK FALSE`).
- **2 of the 5 verdict differences** (both `microsoft/duroxide` `DurableHandles.tla` rows) are **one single `migrate-pipeline` bug** in `crates/spock_migrate/src/infer.rs`: `reply_msg(s)` is narrowed to `s: High` instead of `UnionVal3`, causing a runtime empty-`choose` abort (`rc=150`) at state 136 that `run_corpus.py` misclassified as `"property"`.
- **148 of 148 state-count mismatches (100.0%)** occur **exclusively on early-stopping violations** (`121 invariant` + `27 deadlock`) due to legitimate BFS frontier/quantifier iteration order before stopping. **Every exhaustive `ok` model (`299/299`, 100.0%) and every temporal `property` model (`12/12`, 100.0%) matches TLC's distinct state count to the exact integer (`delta = 0`),** and **88/88** checked violation mismatches (`tlc_states <= 20,000`) match TLC's shortest counterexample trace length (`0` length differences).

Tools used on `cloudflare_macbook_pro`:
- Spock: `~/.cache/spock/spock-34fbc7c0` (release build of `34fbc7c0`, identical engine/migrate to `17db21f7`; `spock 0.21.0`).
- TLC: `/opt/homebrew/opt/openjdk/bin/java -XX:+UseParallelGC -cp ~/.cache/spock/tlc-deps/tools/tla2tools.jar:~/.cache/spock/tlc-deps/community/modules.jar tlc2.TLC -workers 1 -cleanup`.
- Corpus metadata: `~/stla-diff-corpus/corpus.tsv` (1,336 rows across 60 repos, shallow-fetched at exact commits into `~/stla-diff-corpus/repos/`).

---

## Summary Table: The 5 Verdict Differences

| # | Spec / Config | TLC (`corpus.tsv` / live) | Spock (`17db21f7` / `34fbc7c0`) | Classification | One-line recommendation |
| - | --- | --- | --- | --- | --- |
| 1 | `informalsystems/apalache-tests` `IntClocks_7.tla` / `IntClocks_7.cfg` | blank (timed out; `IntClocks_1..6` all `invariant` at $11^k$) | `invariant` at `19,487,171` ($= 11^7$) states | `tlc-artifact` | Exclude blank/timed-out TLC rows from verdict-diff comparisons; Spock found the exact $11^7$ violation. |
| 2 | `microsoft/duroxide` `DurableHandles.tla` / `ProtocolDropTrace.cfg` | `invariant` (`Wit_PDrop`) at `142` states (len 8) | `rc=150` runtime eval error (`choose _missing in _absent`) at `136` states (mislabeled `property` by `run_corpus.py`) | `migrate-pipeline` | Fix `spock_migrate::infer` so `field_join` / call-site narrowing does not pin `reply_msg`'s `s` param to `High` when `Rec7.s` widens to `UnionVal3`; also distinguish `rc=150` from `property` in `run_corpus.py`. |
| 3 | `microsoft/duroxide` `DurableHandles.tla` / `ProtocolRefusal.cfg` | `invariant` (`Wit_PRefusal`) at `160` states (len 8) | `rc=150` runtime eval error (`choose _missing in _absent`) at `136` states (mislabeled `property` by `run_corpus.py`) | `migrate-pipeline` | Same root cause as #2; patching `reply_msg(s: UnionVal3)` matches TLC's `Wit_PRefusal` at exact `160` states (len 8). |
| 4 | `seaweedfs/seaweedfs` `PlainSealReplay.tla` / `PlainSealReplay_layer.cfg` | `invariant` (`ValidProofDoesNotNeedProcessMemory`) at `36` states (len 4) | `deadlock` at `36` states (len 3) | `tlc-artifact` | Spec has both a depth-3 deadlock (`pc=3`) and a depth-4 invariant violation and omits `CHECK_DEADLOCK FALSE`; with `deadlock = false` / `-deadlock`, both report the exact same 4-state invariant violation. |
| 5 | `seaweedfs/seaweedfs` `WALReplica.tla` / `S3_rep_nogate_I3.cfg` | `deadlock` at `195` states (len 4) | `invariant` (`I3`) at `62` states (len 4) | `tlc-artifact` | Underspecified `CHOOSE x \in {"P","R"}` tie-break when both nodes have `frontier=0` (TLC picks `"R"` and hits intentional `phase="promoted"` deadlock; Spock picks `"P"` and triggers `I3`); upstream `run.sh` passes `-deadlock`, under which both report `I3` violated. |

---

## Detailed Findings: The 5 Verdict Differences

### Case 1: `informalsystems/apalache-tests` `parametric/IntClocks/IntClocks_7.tla`
- **Classification**: `tlc-artifact`
- **Root cause**: `IntClocks_k` models $k$ independent clocks in `0..=10` (`BOUND = 10`, `ERRMAX = 10`), with invariant `Inv == \exists c \in CLOCKS : clocks[c] /= 10`. The unique violating state `(10, ..., 10)` sits at the maximum BFS depth $10k$ and is reached only after visiting all $11^k$ distinct states.
- **Evidence**:
  - In `corpus.tsv`, `IntClocks_1..6` all finish in TLC with `rc=12` (`invariant`) at exact $11^k$ distinct states (`11`, `121`, `1,331`, `14,641`, `161,051`, `1,771,561`).
  - `IntClocks_7` has **empty** `TLC exit code`, `TLC states generated`, `TLC distinct states`, and `TLC seconds` in `corpus.tsv` because TLC timed out / did not finish.
  - Live TLC run (`-workers 1`, 15 s):
    ```text
    $ java -XX:+UseParallelGC -cp tla2tools.jar:modules.jar tlc2.TLC -workers 1 -cleanup \
        -config IntClocks_7.cfg IntClocks_7.tla
    Finished computing initial states: 1 distinct state generated
    Progress(19): 4,423,528 states generated, 435,158 distinct states found, 119,201 states left on queue.
    [timed out after 15s]
    ```
  - Live Spock run on `IntClocks_6`:
    ```text
    $ spock-34fbc7c0 migrate IntClocks_6.tla IntClocks_6.cfg -o /tmp/ic6.spock
    $ spock-34fbc7c0 check --exact --workers 1 --no-config --no-cache /tmp/ic6.spock
    error: invariant State::mc_inv is violated
    a shortest behavior to a state that violates it, 61 states:
    int_clocks_6: 1,771,561 distinct states, depth 61 (21,258,660 generated in 0.65 s)
    ```
    Exact 1:1 match on both distinct (`1,771,561 = 11^6`) and generated (`21,258,660`) states.
  - For $k=7$, $11^7 = \mathbf{19,487,171}$ — the exact count Spock reported.
- **Recommendation**: Treat blank/timed-out TLC rows as `tlc_timeout`, not a verdict mismatch.

---

### Cases 2 & 3: `microsoft/duroxide` `DurableHandles.tla` (`ProtocolDropTrace.cfg` & `ProtocolRefusal.cfg`)
- **Classification**: `migrate-pipeline` (plus harness bucketing in `run_corpus.py`)
- **Minimal reproducer**: `docs/notes/diff-triage/durable_handles_union_param/` (`DurableHandlesMin.tla`, `DurableHandlesMin.cfg`, `run.sh`)
- **Root cause**:
  1. In `DurableHandles.tla`, `ReplyMsg(pe, s, out, gid, gr, stamped, p2)` builds `Rec7 { t: "reply", pe, s, ... }`, where `Rec7.s` is widened to `UnionVal3 = VHigh | VInt | VAtom`. Every caller (`Reply(k)` and `ChildDupStart`) passes `UnionVal3` (`k.echo.pid` / `m.echo.pid`).
  2. In `crates/spock_migrate/src/infer.rs`:
     - On pass 0, `Decode(m)` (`m.s \in High /\ m.s.e`) binds `Rec7.s` and `ReplyMsg`'s parameter `s` to `Ty::Struct("High")`.
     - On pass 1+, `Rec7.s` widens via `field_join` to `Ty::Sum("UnionVal3")`. When `ReplyMsg`'s body subsequently calls `solver.unify_field(Rec7.s, s, env)` (`infer.rs:4811`), `field_join` (`infer.rs:571-615`) computes `result = UnionVal3` (identical to `old`) and returns `Some(UnionVal3)`, **short-circuiting `.unwrap_or_else(|| self.unify(slot, value))`** so `s`'s `Ty::Var` is never upgraded from `High` to `UnionVal3`.
     - At call sites (`infer.rs:4339-4344`), the guard `if let Ty::Sum(sn) = &rat && env.find_sum_variant(sn, &rpt).is_some() { continue; }` intentionally skips unifying a `Sum` argument against a variant parameter, keeping `fn reply_msg(..., s: High, ...) -> Rec7`.
  3. `emit.rs` therefore wraps `s` back into `VHigh { val: s }` inside `reply_msg`, and inserts a partial narrowing match at every call site:
     ```spock
     match k.echo.pid {
         VHigh { val } => val,
         _ => { let _absent: Set<High> = {}; choose _missing in _absent { true } }
     }
     ```
  4. At depth 7 (136 distinct states), the first legacy child (`k.id.k == "l"`, `k.echo.pid == VAtom { val: s1 }`) executes `reply`, hits the empty `choose`, and aborts with `rc=150`. `run_corpus.py` mapped any `error:` that wasn't `deadlock` or `invariant` into `verdict='property'`.
- **Evidence**:
  - Live TLC:
    ```text
    ProtocolDropTrace.cfg:  rc=12  Error: Invariant Wit_PDrop is violated.    (8 states, 142 distinct, 246 generated)
    ProtocolRefusal.cfg:    rc=12  Error: Invariant Wit_PRefusal is violated. (8 states, 160 distinct, 269 generated)
    ```
  - Live Spock (unmodified `34fbc7c0`):
    ```text
    $ spock-34fbc7c0 migrate DurableHandles.tla ProtocolDropTrace.cfg -o /tmp/duroxide_drop.spock
    $ spock-34fbc7c0 check --exact --workers 1 --no-config --no-cache /tmp/duroxide_drop.spock
    error: computing the successors of a state: choose found no element for which its condition holds
        --> /tmp/duroxide_drop.spock:1021:25
    durable_handles: 136 distinct states, depth 7 (232 generated in 0.01 s)
    (rc=150; identical for ProtocolRefusal.cfg)
    ```
  - Proof by patching only `fn reply_msg(..., s: UnionVal3, ...)` and removing its 3 call-site `VHigh` unwraps in the migrated `.spock`:
    ```text
    ProtocolDropTrace (patched): rc=1  error: invariant State::wit_p_drop is violated    (8 states, 143 distinct, 247 generated)
    ProtocolRefusal   (patched): rc=1  error: invariant State::wit_p_refusal is violated (8 states, 160 distinct, 270 generated)
    ```
- **Recommendation**: Fix `field_join` in `crates/spock_migrate/src/infer.rs` to fall through to `self.unify(slot, value)` when `result == old` (so operator parameters feeding already-widened sum fields upgrade to the sum), and separate `rc=150` runtime errors from temporal `property` verdicts in `run_corpus.py`.

---

### Case 4: `seaweedfs/seaweedfs` `seaweed-block/docs/spec/PlainSealReplay.tla` (`PlainSealReplay_layer.cfg`)
- **Classification**: `tlc-artifact`
- **Root cause**: `PlainSealReplay_layer.cfg` omits `CHECK_DEADLOCK FALSE`, yet `pc = 3` is an intentional terminal state with no outgoing transitions. Consequently the model has **two concurrent violations**:
  - a **deadlock** at trace length 3 (`pc=0 -> Read(pc=2) -> Reply(pc=3)`), and
  - an **invariant violation** (`ValidProofDoesNotNeedProcessMemory`) at trace length 4 (`pc=0 -> Restart(pc=1) -> Read(pc=2) -> Reply(pc=3)` for `kind = "valid"`).
  Both violations surface while expanding the depth-3 frontier (which contains 7 `Read(pc=2, cached=false)` states and 7 `Reply(pc=3, cached=true)` deadlock states):
  - **TLC** iterates `Heads` with `"valid"` first (`{"valid", "active", ...}`) and pops `Read(pc=2, cached=false, kind="valid")` before any `Reply(pc=3)` state, generating the violating depth-4 state as distinct state #36 and stopping with `invariant`.
  - **Spock** iterates `Set<String>` in canonical lexicographical order (`"active"` first, `"valid"` 7th/last), so it reaches a depth-3 `Reply(pc=3, cached=true, kind="active")` deadlock state at distinct state #36 before `"valid"` generates its depth-4 violation.
- **Evidence**:
  - Live TLC (default):
    ```text
    rc=12  Error: Invariant ValidProofDoesNotNeedProcessMemory is violated.
    State 1: <Init> -> State 2: <Restart> -> State 3: <Read> -> State 4: <Reply>
    36 states generated, 36 distinct states found, 13 states left on queue.
    ```
  - Live Spock (`--exact`):
    ```text
    rc=1   error: deadlock (3 states: State::init -> State::read -> State::reply, kind="active", pc=3)
    plain_seal_replay: 36 distinct states, depth 4 (36 generated in 0.00 s)
    ```
  - Live Spock with `deadlock = false;` added to the model:
    ```text
    rc=1   error: invariant State::valid_proof_does_not_need_process_memory is violated
    a shortest behavior to a state that violates it, 4 states:
      1 State::init (kind="valid") -> 2 State::restart -> 3 State::read -> 4 State::reply
    plain_seal_replay: 42 distinct states, depth 4 (42 generated in 0.00 s)
    ```
    (42 = all $7 \times 6$ states because `"valid"` is last in sorted order.)
- **Recommendation**: Neither checker is wrong; when a spec has both reachable deadlocks and invariant violations, reporting either is sound. Disabling deadlock checking (matching the repo's `run.sh -deadlock`) aligns both checkers on `ValidProofDoesNotNeedProcessMemory`.

---

### Case 5: `seaweedfs/seaweedfs` `seaweed-block/docs/spec/WALReplica.tla` (`S3_rep_nogate_I3.cfg`)
- **Classification**: `tlc-artifact`
- **Root cause**: Two interacting TLA+ / config artifacts:
  1. **Underspecified `CHOOSE`**: Line 111 of `WALReplica.tla` defines:
     ```tla
     promoted' = CHOOSE x \in cand : \A y \in cand : res[y].frontier <= res[x].frontier
     ```
     With `PromoteGate = FALSE`, `cand = Nodes = {"P", "R"}`. After `Init -> Crash(corrupt = <<"P", 1>>) -> Recover`, `res["P"] = [failed |-> TRUE, frontier |-> 0]` and `res["R"] = [failed |-> FALSE, frontier |-> 0]`. **Both `"P"` and `"R"` satisfy the `CHOOSE` predicate.** Under TLA+ semantics (Hilbert's $\varepsilon$), any deterministic witness is valid:
     - **TLC** (verified via a probe invariant `~(phase = "promoted" /\ corrupt = <<"P", 1>>)`): picks `promoted = "R"` (its internal `UniqueString` set order places `"R"` before `"P"` in `WALReplica.tla`), where `res["R"].failed = FALSE`, so `I3` holds at depth 4.
     - **Spock**: picks `promoted = "P"` (canonical lexicographical order `"P" < "R"`), where `res["P"].failed = TRUE`, immediately violating `I3` at depth 4 (62 distinct states).
  2. **Omitted `CHECK_DEADLOCK FALSE`**: `phase = "promoted"` is an intentional terminal state (the repo's own `seaweed-block/docs/spec/run.sh` unconditionally passes `-deadlock`). Because `S3_rep_nogate_I3.cfg` lacks `CHECK_DEADLOCK FALSE`, TLC's run without `-deadlock` hits `Deadlock` at depth 4 (`Init -> Crash(<<"-",0>>) -> Recover -> Promote`, 195 states) before reaching the depth-6 `I3` violation (`PWrite -> Sync("P") -> Crash(<<"P",2>>) -> Recover -> Promote`, 538 states) that TLC finds when run with `-deadlock`.
- **Evidence**:
  - TLC without `-deadlock`: `rc=11  Error: Deadlock reached.` (4 states, 195 distinct).
  - TLC with `-deadlock`: `rc=12  Error: Invariant I3 is violated.` (6 states, 538 distinct).
  - TLC probe at `Init -> Crash(<<"P",1>>) -> Recover -> Promote`:
    ```text
    State 4: <Promote>
    /\ phase = "promoted" /\ corrupt = <<"P", 1>> /\ promoted = "R"
    /\ res = [ R |-> [failed |-> FALSE, frontier |-> 0], P |-> [failed |-> TRUE, frontier |-> 0] ]
    ```
  - Spock (`--exact`): `rc=1  error: invariant State::i3 is violated` (4 states: `init -> crash("P",1) -> recover -> promote("P")`, 62 distinct).
- **Recommendation**: Expected TLA+ `CHOOSE` tie-break variance; both checkers agree `I3` is violated once deadlock checking is disabled per `seaweedfs`'s `run.sh`.

---

## Analysis of the 148 State-Count Mismatches

### Full Corpus Quantification (`spock-34fbc7c0 --exact --workers 1`, 20 s per check)

Running all 1,336 rows of `corpus.tsv` reproduces the `17db21f7` run exactly (`1,097` checked + `5` >20 s timeouts = `1,102` total; `148` same-verdict count mismatches):

| Verdict | Exact TLC Count Match | Count Mismatch | Match Rate |
| --- | ---: | ---: | ---: |
| `ok` (exhaustive) | **299** | **0** | **100.0%** |
| `property` (temporal/liveness) | **12** | **0** | **100.0%** |
| `invariant` (early-stopping) | 372 | **121** | 75.5% |
| `deadlock` (early-stopping) | 262 | **27** | 90.7% |
| **Total same-verdict** | **945** (+4 >20 s `ok`/exact) | **148** | — |

**Key result**: **0 out of 148** count mismatches are exhaustive (`ok` or `property`) models. **100% of the 148 mismatches occur only when BFS halts early on a violation (`121 invariant` + `27 deadlock`).**

#### Delta Magnitude & Sign Breakdown (`delta = spock_states - tlc_states`)
| Bucket (`\|delta\|`) | Count | Share |
| --- | ---: | ---: |
| `±1` | 9 | 6.1% |
| `±2..5` | 20 | 13.5% |
| `±6..20` | 19 | 12.8% |
| `±21..100` | 14 | 9.5% |
| `>100` | 86 | 58.1% |
| **Sign split** | **+62** (Spock > TLC) / **-86** (Spock < TLC) | — |

Top repositories contributing to the 148 count mismatches: `github/gh-aw` (71), `seaweedfs/seaweedfs` (36), `microsoft/duroxide` (12), `hyperledger/iroha` (7), `intel/dokimi` (7), `vanlightly/kafka-tlaplus` (6), `nvidia/stdexec` (3), `pingcap/tla-plus` (2), `block/buzz` (1), `cloudflare/agents` (1), `google/cybernetic-agent-governance-engine` (1), `supabase/realtime` (1).

#### Counterexample Depth Verification
We compared live TLC shortest counterexample length against Spock's shortest counterexample length across **all 88/148 mismatches with `tlc_states <= 20,000`**:
- **88 / 88 (100.0%) have the exact same shortest counterexample trace length** (`0` length differences).

#### Exact Verification on Named Examples
- `cloudflare/agents` `ChildEvents.tla`:
  - `ChildEvents.cfg` (`ok`): TLC `121,942` vs Spock `121,942` (`delta = 0`).
  - `ChildEventsBeforeReattachFix.cfg` (`invariant`): TLC `7,662` vs Spock `7,540` (`delta = -122`, same trace length).
- `github/gh-aw` `ConnectorBoundary.tla`:
  - `ConnectorBoundary.cfg` (`ok`): TLC `7,500` vs Spock `7,500` (`delta = 0`).
  - `ControlAuthorizationRetry.cfg` (`invariant`): TLC `7,034` vs Spock `7,039` (`delta = +5`, same trace length).
  - `ControlStagedNetwork.cfg` (`invariant`): TLC `6,926` vs Spock `6,925` (`delta = -1`, same trace length).
- `block/buzz` `NipFi.tla` (`NipFi.cfg`):
  - Default (`deadlock`): TLC `3,526` vs Spock `3,530` (`delta = +4`, both depth 5).
  - Exhaustive (`TLC -deadlock` vs Spock `deadlock = false`): TLC **`12,848` distinct (`58,976` generated)** vs Spock **`12,848` distinct (`58,976` generated)** (`delta = 0`).

---

### Systematic Root Cause & Smallest `±1` Reproducer

**Cause (`tlc-artifact` / expected early-stopping BFS order)**: Both TLC and Spock count the violating state in `distinct states` (verified on 1-step `0 -> 1` violation: both report `2 distinct states`). However, when a model violates an invariant or deadlocks at depth $d$, the number of distinct states discovered before halting depends on:
1. the iteration order of multi-variable existential quantifiers and set enumerations (e.g. `\E n \in Nodes, r \in Refs`), and
2. the order in which sibling states at depth $d-1$ are popped from the BFS queue.

Because TLC and Spock iterate set/quantifier domains in different deterministic orders, one checker discovers a few more (or fewer) non-violating depth-$d$ siblings before hitting the first violating state at the same minimum depth $d$.

#### Smallest Reproducer (`delta = +1`): `supabase/realtime` `Presence1.tla` (`Presence1_w1.cfg`)
Minimal standalone copy: `docs/notes/diff-triage/early_stop_bfs_order/` (`EarlyStopOrder.tla`, `EarlyStopOrder.cfg`, `run.sh`).

With `Nodes = {n1, n2}`, `Refs = {r1, r2}`, `UniqueRefs = FALSE`, and `Next == \E n \in Nodes, r \in Refs : Track(n, r) \/ Untrack(n, r)`:
- Depth 1: `s0 = {n1:{}, n2:{}, used:{}}` (1 state).
- Depth 2: 4 successors (`Track(n, r)` for all 4 `(n, r)` pairs) -> 5 distinct states.
- Depth 3 (expanding `s1 = {n1:{r1}, n2:{}, used:{r1}}`):
  - **TLC (`-dump`)** iterates `r` outer (`(n1,r1)`, `(n2,r1)`, `(n1,r2)`, `(n2,r2)`):
    1. `Track(n1, r1)` -> dup `s1` (gen 6)
    2. `Untrack(n1, r1)` -> `#6` `{n1:{}, n2:{}, used:{r1}}` (gen 7)
    3. `Track(n2, r1)` -> **`#7` `{n1:{r1}, n2:{r1}, used:{r1}}` -> VIOLATES `OwnedOnce`, STOP (`7 distinct, 8 generated`)**.
  - **Spock** iterates `n` outer (`(n1,r1)`, `(n1,r2)`, `(n2,r1)`, `(n2,r2)`):
    1. `Track(n1, r1)` -> dup `s1` (gen 6)
    2. `Untrack(n1, r1)` -> `#6` `{n1:{}, n2:{}, used:{r1}}` (gen 7)
    3. **`Track(n1, r2)` -> `#7` `{n1:{r1,r2}, n2:{}, used:{r1,r2}}` (gen 8, valid!)**
    4. `Track(n2, r1)` -> **`#8` `{n1:{r1}, n2:{r1}, used:{r1}}` -> VIOLATES `OwnedOnce`, STOP (`8 distinct, 9 generated`)**.
- Setting `UniqueRefs = TRUE` + `CHECK_DEADLOCK FALSE` (exhaustive `ok`): both TLC and Spock report **`16 distinct states, 33 generated` (`delta = 0`)**.

#### Effect of Flags
| Flag | Effect on count mismatches |
| --- | --- |
| TLC `-difftrace` | **None** — only changes trace printing; `Presence1_w1` stays 7, `BrokenDryRun` stays 10, `NipFi` stays 3,526. |
| TLC `-deadlock` | **None** on invariant violations; on deadlock models (`NipFi`), disables early stop and turns the run exhaustive (`12,848`), matching Spock `deadlock = false` (`12,848`) exactly. |
| Spock `--exact` vs default (COI/POR) | On `Presence1_w1` (8), `BrokenDryRun` (3), and `NipFi` (3,530), counts are identical because COI/POR does not fire; on models with dead variables or independent actions, `--exact` is required for 1:1 exhaustive parity with TLC. |

**Recommendation for `spock diff` / oracle parity**: Compare **exact distinct state counts** only on exhaustive (`ok` / `property`) models; on early-stopping violations (`invariant` / `deadlock`), compare **verdict + shortest counterexample trace length** (as RFD0003 specifies), not pre-halt distinct state count.
