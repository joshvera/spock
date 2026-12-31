# Fourth pass through the industrial models

Spock now agrees with sTLA+ on **1,089 of 1,295 configurations** with a recorded reference verdict. We confirmed **68 of the 274** open cases and kept all [1,021 previous matches](ROUND3.md). Spock can import 1,133 configurations. Of the 206 still open, 162 failed to import and 44 need more work after import.

The [pinned reconstruction](README.md) contains 1,714 configurations across 60 projects. The other 419 have no recorded sTLA+ verdict. They remain outside the comparison.

## What changed

- **Apalache.** We confirmed 17 additional configurations from the Apalache repository. Spock now handles more local operators, primed arguments, empty values and sequence filters. Both Paxos MC3 checks reached exactly 185,369 distinct states and 1,361,380 generated states at depth 25.
- **DurableHandles.** The importer can select the record layout implied by the model configuration. It retains the configured obligations and assumptions. W1, W3 and W12 now have identical typed counterexamples. W3 found the same nine-state path after visiting one extra distinct state. W8 and W17 still need an independent check of symmetry. We left those two and all 39 Detach configurations open.
- **Action semantics.** We reconciled all 27 differences in generated counts. Raft's commit guard had treated multiple supporting log entries as a single witness. Arbitration lost a second way to commit through a local definition. Its Coverage model now matches on 8,705,698 distinct states and 36,661,851 generated states at depth 41. VSR's checkpoint model also matches on 2,501,620 distinct states and 9,825,133 generated states at depth 34.
- **Trace validation.** The comparison now checks optional records and enum values, bounded integers and messages with shared tags or layouts. All three Kafka consumer-group counterexamples left open in round three now match state by state. The comparison still rejects a quoted sentinel in place of a bare model value, and rejects mismatched fields, bindings or values.

### Why order matters

For a one-variable model with `Init == x = 0`, consider the two possible definitions below.

```tla
Before == (TRUE \/ (1 \div 0 = 1)) /\ x' = 1
After  == x' = 1 /\ (TRUE \/ (1 \div 0 = 1))
```

With `Before`, successor generation explores the second alternative and encounters division by zero. With `After`, the successor is already complete. The remaining condition short-circuits and the search completes with two distinct states. Treating every positive disjunction as a choice would report a false error in the second model. Treating both as ordinary Boolean expressions would miss the first error.

## Evidence

| Agreement | Cases |
| --- | ---: |
| Complete clean searches with matching generated and distinct counts and depth | 261 |
| Same failure and matching typed trace | 640 |
| Alternative invariant witnesses replayed in sTLA+ | 91 |
| Alternative deadlocks replayed with unrestricted terminal successors | 3 |
| Verified first failures with temporal obligations still open, including replays | 65 |
| Constant-invariant advisories verified with both positive and negative controls | 29 |
| **Total** | **1,089** |

Only complete clean searches can earn timing credit. Matching counts alone cannot establish graph equivalence. A verified first failure says nothing about deferred properties. For a constant-level invariant advisory we keep the warning and require both tools to accept a state-dependent positive control and detect a deliberately false negative control. We continue to exclude empty searches.

## LeaseProtocol

Both changes apply to the general CPU compiler. One avoids a call frame when entering a tail-recursive loop over the current state. The other reuses successful map and field reads across sibling actions when all paths to the later read have already performed it on the same immutable inputs. A missing key on a demanded path still raises an error. In the compiled FIXED model, the number of map lookup instructions fell from 190 to 139. These counts describe the compiled program. They do not measure how often each instruction ran.

We compared exact eight-worker release builds on a shared Linux AMD Ryzen Threadripper 2990WX. Each experiment discarded one warm-up pair and alternated launch order over three timed pairs. Wall times include process startup and exclude translation. Both changes together won all six pairs against the [preceding build](https://github.com/leostera/spock/commit/ae0479d8).

| Configuration | Previous Spock | Updated Spock | Time saved |
| --- | ---: | ---: | ---: |
| FIXED-safety | 4.517 s | 3.586 s | 20.6% |
| PR43-safety | 6.540 s | 5.402 s | 17.4% |

We timed both tools again in a separate head-to-head run with identical isolation. Compare times within each experiment because launch conditions and host load varied. Spock remains slower on both configurations.

| Configuration | Distinct | Generated | Depth | Spock | sTLA+ | Spock time / sTLA+ time |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| FIXED-safety | 3,854,292 | 20,456,335 | 39 | 3.769 s | 0.589 s | 6.40× |
| PR43-safety | 4,960,731 | 27,637,474 | 36 | 5.328 s | 0.921 s | 5.79× |

These measurements cover these two inputs only. All timed pairs agreed on verdict, counts and depth. We excluded a separate experiment with a 32 KiB cache per worker because its results were inconsistent.

## Remaining cases

| Barrier | Cases |
| --- | ---: |
| Migration failed | 162 |
| Same class of failure without a verified trace | 24 |
| Different generated counts | 0 |
| Empty or incomplete search | 8 |
| Unresolved warnings | 7 |
| Unchecked obligations without adequate evidence | 3 |
| Different first failure | 2 |

The Detach models still need support for nested record variants and membership checks. The two SeaweedFS cases with a different first failure remain open. Some cases have the same verdict but lack sufficient evidence. For example, both tools deadlock on Apalache's `etest3` after two states. The constant-invariant warning and interleaved print output prevent automatic confirmation.

## Reproduction

The [runner instructions](README.md) cover the pinned inputs, live comparisons, controls and witness replays. The extended offline suite now includes **904 cases**, up from 873. The default smoke suite still contains the same 125 cases. The remaining 185 matches use externally staged inputs.

We migrated the pinned originals and compared exact, single-worker Spock runs against captured sTLA+ 1.12.0 verdicts. The checks used no result cache, no project defaults and an 8 GiB address-space limit. A memory-limited run was retried. The importer and optimized checker were separate executables. We reused a check only for the same configuration, checker binary and byte-identical generated program. Each comparison used the latest migration diagnostics. The optimized binary came from the compiler worktree. The integrated branch also received unrelated GPU and CLI changes during this pass.

We also checked the two compiler changes against the previous Spock engine. All **184 of 184** native oracle cases matched, including `multi_paxos mc` and `elevator safety_large`, which exceeded the memory available in the previous pass. These cases are separate from the industrial comparison.
