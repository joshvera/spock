# Spock and the sTLA+ industrial models

> This is the first report. See the [second pass](ROUND2.md) for current counts and the correction to the Hello result.

Spock matched **223 of 1,295** module and configuration pairs with a reference verdict on this reconstruction. The previous build matched 132. Every earlier match survived. The gap is largest in translation and in the comparison of failure traces. Spock was faster on 60 of 126 clean searches with one worker. It was faster on one of the 19 largest searches.

## Scope and reproducibility

The [published table](https://github.com/vjeux/stlaplus/blob/a610e1d4e7740d89213ead9ecfcbe8edff2cb1c6/BENCHMARKS.md) lists 1,336 results from 60 projects. The table and [methodology](https://github.com/vjeux/stlaplus/releases/tag/v1.0.0) omit the complete mapping from results to configurations and source revisions. We pinned the 60 projects and found 1,714 candidate pairs, including inferred pairings and intentional failures. Some variants repeat the same model. The counts below measure pairs. They cannot establish coverage of the exact published set.

We ran sTLA+ 1.12.0 on all candidates. It returned 407 successes, 337 deadlocks, 537 invariant violations and 14 temporal violations across 51 projects. The other 419 pairs include 168 timeouts, errors and missing dependencies. Their support remains unknown. The [test directory](https://github.com/leostera/spock/tree/main/redteam/stla/industry) contains instructions, original inputs and notices for 1,230 pairs from 40 projects, and pinned source references for 484 pairs from the other 20. The live selection includes 1,026 pairs with bundled sources and 269 requiring additional sources.

## What changed

| On the same 1,295 inputs | Before 54080763 | After f763570f |
| --- | ---: | ---: |
| Successful imports | 442 | 744 |
| Clean searches with matching counts and depth | 86 | 126 |
| Matching finite counterexamples | 46 | 97 |
| Confirmed matches | 132 | 223 |

A clean match requires a completed search with the same generated states, distinct states and depth, without warnings or unchecked obligations. These counts can agree on different graphs. A matching counterexample requires the same failure, target where applicable, and an exact typed state sequence. That confirms one path. We applied the same comparison rules to both builds.

- PingCAP ResolvedTS now checks natural-valued sequence elements structurally and retains its type invariant. Both tools report 481,533 distinct states, 2,182,249 generated states and depth 23.
- Supabase Presence5 and its stable variant match at 31,133 and 64,365 distinct states. The importer preserves nested quantified fairness and independent UNCHANGED clauses under nonempty domains.
- The importer also preserves overlapping string domains, named set restrictions, record updates, set difference grouping and lexical scope. Recursive helpers that would overflow during inlining now get diagnostics.
- CI replays 126 small cases. The extended offline run passes all 188 confirmed pairs with bundled inputs, split evenly between clean searches and concrete counterexamples. Another 35 matches use pinned external inputs. A separate unoptimized debug run hit the timeout on ChildWorkflows and the host memory guard on SqliteTx. Both completed with the release checker.

## Unresolved results

- 551 import failures remain. Leading first diagnostics involve unresolved expressions (68), strings used where LBAs are expected (65), and strings used where Heads are expected (48).
- 411 pairs report the same class of failure with insufficient evidence to confirm the same witness. Ambiguous values, alternative paths, diagnostic output and temporal traces need more work.
- The other 110 include 38 warnings, 30 generated-count differences, 27 unchecked results, eight distinct-count differences, three evaluation errors, two incomplete runs and two different failures. The two SeaweedFS cases illustrate competing violations and a CHOOSE tie. Both stay open for review.

## Performance

CPU wall times on a shared Linux AMD Ryzen Threadripper 2990WX. Both tools had the same worker count. Spock used exact exploration with caching disabled. Each accepted comparison includes a warm-up and three measured pairs in alternating order. Times include launch and sandbox overhead. A win means a lower median. This is a local diagnostic run. Small cases are sensitive to startup and scheduling.

| Distinct states | One-worker comparisons | Spock faster, check only |
| --- | ---: | ---: |
| Under 100 | 31 | 29 |
| 100 to 9,999 | 52 | 27 |
| 10,000 to 99,999 | 24 | 3 |
| 100,000 and above | 19 | 1 |
| Total | 126 | 60 |

The three measured samples had non-overlapping ranges in 55 Spock wins and 65 sTLA+ wins. **With import included, Spock won 4 of 121** eligible pairs. Five final migrations produced changed output, so we measured their checks separately without assigning them earlier import timings. We compared each retained timing input against the final import. Seven samples on three two-phase commit cases differed only in the declaration order of the same message variants. All graph counts and verdicts were stable. The baseline used 54080763, the final importer f763570f and the optimized checker 7b8d013c. Timing builds 81b7ac83 and b7018a9e have the same engine code. The final correctness run reused completed checks only for byte-identical models.

At eight workers, 16 of the 19 large cases qualified. Two had different depths and one exceeded the time limit. Spock won one of 16, including when choosing each tool's fastest measured worker count. PingCAP took 752 ms against 7,917 ms at eight workers, and 2,834 ms against 8,918 ms at one worker.

A separate before-and-after test on GitHub's CommentTriggeredPRCheckout reduced median Spock time from 4.129 s to 2.508 s by eliminating branches decided by literal flags. That is a 39% reduction on the same 2,007,040 distinct states. The eight-worker comparison still favored sTLA+ at 444 ms against Spock's 615 ms. The 10-million-state IntClocks model took 3.00 s in sTLA+ and 18.90 s in Spock with one worker.
