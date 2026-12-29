# Second pass through the industrial models

Spock now has **849 confirmed results on 1,295 configurations** for which sTLA+ returned a verdict. The first report listed 223. One of those earlier matches, the sample Hello model, had duplicate declarations. SANY reported them under the plural Warnings header that the earlier comparison missed. We removed that result from the verified set. Some of this round’s gains come from comparing more kinds of evidence for behavior Spock already supported.

The [original inventory](README.md) covers 1,714 pairs across 60 projects. This reconstruction uses the pinned inputs from the first report. The other 419 pairs still lack a reference verdict. The 1,295 include intentionally faulty configurations.

| Evidence | Cases |
| --- | ---: |
| Completed searches with matching generated states, distinct states and depth | 197 |
| Counterexamples with a matching target or deadlock, typed states and path | 561 |
| Alternate invariant traces independently reproduced by sTLA+ | 91 |
| Import failures | 300 |
| Imported, awaiting stronger evidence or corrections | 146 |

Spock imported 995 of the 1,295 cases. The offline pack covers 732 confirmed configurations. The other 117 confirmed cases use source files retrieved separately. This leaves 446 configurations unresolved. The original TLA+ files, configs and reference logs stay unchanged when assessing parity.

| Still under review after migration | Cases |
| --- | ---: |
| Same type of failure, incomplete evidence for a specific trace | 38 |
| Unchecked obligations | 50 |
| Different generated-state counts | 12 |
| Warnings or diagnostics | 36 |
| Empty or incomplete searches | 8 |
| Different first failure | 2 |

Equal counts cannot prove that two graphs are identical. An exact failing path confirms a counterexample. It says nothing about unexamined behavior. The replay harness restricts the original TLA+ search to the proposed states and checks every field of the resulting trace. It never uses those restricted runs for performance.

The 50 unchecked results all stopped at a failure before completing every obligation. Spock reported 27 invariant violations, 22 deadlocks and one step-property violation. The 12 generated-count differences agree on distinct states and depth. Repeated edges can explain a difference in counts, but we have yet to establish that for each of these cases.

Of the 300 import failures, 44 belong to DurableHandles and 33 to SmartWALRecovery. The source includes models with heterogeneous values that still need work on type inference. The library and CLI generated identical Spock input for all 995 successful imports. We reused a result only when the generated Spock program was byte-identical for the same case. Every verdict was graded again using the original configuration, diagnostics and reference log. We then reran all 849 confirmed cases from source, including the 732 bundled cases and 117 with separately retrieved inputs. All 849 matched the recorded evidence again. Each case used the final importer and the optimized checker with adjacent-duplicate suppression in separate executables. Checks ran with one worker, exact search and the result cache disabled. The rerun used the recorded sTLA+ outputs, including the original replay transcripts. It was independent of the timing experiment.

## Two SeaweedFS models failed in a different order

Spock and sTLA+ stopped on different checks in two SeaweedFS cases. We ran diagnostic variants that checked invariants and deadlocks separately. Both tools found both kinds of failure in each model. The invariant path matched in `PlainSealReplay_layer`. The deadlock path matched in `S3_rep_nogate_I3`. The other paths differed.

We reduced the second model to Crash, Recover and Promote. When corruption removes the primary's only usable record, both replicas have a frontier of zero. The primary fails recovery. With the promotion gate off, TLA+ `CHOOSE` allows either tied replica. Spock promoted the failed primary and violated I3. The reference found no violation on the reduced model. With an explicit preference for the primary, both produced the same failing trace. With a preference for the replica, both passed. The two original cases remain open. None of the diagnostic variants count toward coverage.

## What changed

- A repeated equality on a primed variable before a conditional action could overwrite an earlier assignment and admit an impossible state. The importer now checks both constraints. The Apalache test17 case went from six generated states to five, matching the reference. It remains under review because SANY warns that its invariant is constant.
- Spock now explores each branch of a direct disjunctive action guard after migration. A true first branch used to hide errors in the second one. Ordinary Boolean value expressions retain their short-circuit behavior.
- WorkspaceTakeover uses a set of messages with four different record shapes. Spock now preserves all variants, and accessing a missing field fails only when that field is demanded. The importer also allows an indexed field to resolve to a tuple before inferring a map. All 25 reference-confirmed WorkspaceTakeover configurations produced matching counterexamples.
- The 51 HandleReplay configurations with a reference verdict yielded 25 clean checks and 26 exact failing traces. All 65 WALRecovery cases matched their reference traces.
- VSR previously failed its type invariant when two message variants had the same record fields. Both tools now reach the Safety violation at depth 17 on the reproduced case. All 493 field values across the 17 states agree.
- Empty sets can take their element type from an unambiguous configured function. This let WorkQueueV6 complete without a migration warning. Both checkers explored 6,083,311 distinct states and generated 40,783,041 states at depth 37.
- Eight stateless examples now produce zero states on both tools. Spock still checks assumptions. The coverage gate intentionally excludes empty graphs.
- Two-phase models could migrate to different variant orders across processes. The importer now traverses inferred record groups in a stable order, keeping generated source and benchmark inputs reproducible.
- The importer preserves dependent initial choices, sequence indices, record keys, and conditional evaluation of CHOOSE. The checker now returns an explicit memory error if the visited-state table cannot grow while workers are waiting.

## Performance

Using the final translations, Spock was faster on **2 of 43** large configurations with comparable timings. The two wins were PingCAP’s ResolvedTS/MC (0.872 s against 8.711 s) and OptimizedCommitTS/Test1 (2.621 s against 3.455 s). For each checker we picked its own best median from worker counts measured on both tools. We obtained comparable results at one, four and eight workers for 23 cases, at one and four for SqliteTx, and at eight alone for 19. This comparison uses the cache build described below. It predates the follow-up optimization for adjacent duplicate successors. At eight workers, WorkQueueV6 took 27.06 seconds in Spock and 13.59 seconds in sTLA+. The larger gaps include the 4.96-million-state PR43-safety case at 9.93 seconds against 0.93 seconds.

On a shared AMD Ryzen Threadripper 2990WX running Linux, the exact worker-local cache reduced IntClocks 10M from 18.25 to 8.68 seconds on one worker. On SqliteTx, medians rose by roughly 2–3%. The ranges overlap, so this is a possible regression. A separate change to compile large constant initial choices earlier reduced CommentTriggeredPRCheckout from 676 to 487 ms on eight workers. These are paired comparisons between Spock builds.

<details>
<summary>All 43 comparisons on the final translations</summary>

| Project and configuration | Distinct | Spock (s) | Workers | sTLA+ (s) | Workers |
| --- | ---: | ---: | ---: | ---: | ---: |
| informalsystems/apalache-tests · parametric/IntClocks/IntClocks_Bounded_7 | 10,000,000 | 4.028 | 8 | **1.207** | 8 |
| informalsystems/apalache-tests · parametric/SetSndRcv/SetSndRcv_NoFullDropCard_10 | 9,706,577 | 3.314 | 8 | **0.858** | 8 |
| informalsystems/apalache-tests · parametric/SetSndRcv/SetSndRcv_NoFullDrop_10 | 9,706,577 | 4.456 | 8 | **1.024** | 8 |
| github/gh-aw · specs/work-queue/WorkQueueV6 | 6,083,311 | 27.060 | 8 | **13.590** | 8 |
| microsoft/duroxide-pg · docs/tla/orchestration-leases/configs/PR43-safety | 4,960,731 | 9.931 | 8 | **0.932** | 8 |
| microsoft/duroxide-pg · docs/tla/orchestration-leases/configs/FIXED-abandon | 4,227,695 | 8.082 | 8 | **0.905** | 8 |
| microsoft/duroxide-pg · docs/tla/orchestration-leases/configs/PR43-abandon | 4,225,603 | 8.181 | 8 | **0.876** | 8 |
| microsoft/duroxide-pg · docs/tla/orchestration-leases/configs/FIXED-safety | 3,854,292 | 7.872 | 8 | **0.698** | 8 |
| microsoft/pilotswarm · docs/proposals/workflow-child-workflows/formal/ChildWorkflows | 3,314,067 | 2.430 | 8 | **0.447** | 8 |
| microsoft/duroxide-pg · docs/tla/orchestration-leases/configs/MAIN-structure | 3,094,484 | 5.230 | 8 | **0.501** | 8 |
| pingcap/tla-plus · OptimizedCommitTS/Test1 | 2,806,275 | **2.621** | 8 | 3.455 | 4 |
| github/gh-aw · specs/workflow-security/CommentTriggeredPRCheckout | 2,007,040 | 0.601 | 8 | **0.548** | 4 |
| informalsystems/apalache-tests · parametric/SetSndRcv/SetSndRcv_NoFullDropCard_9 | 1,933,443 | 0.618 | 8 | **0.239** | 8 |
| informalsystems/apalache-tests · parametric/SetSndRcv/SetSndRcv_NoFullDrop_9 | 1,933,443 | 0.757 | 8 | **0.247** | 8 |
| tursodatabase/turso · tlaplus/sqlite-tx/SqliteTx | 1,750,336 | 1.524 | 4 | **0.307** | 4 |
| seaweedfs/seaweedfs · seaweed-block/docs/spec/cfg/S4b_design_big | 1,515,837 | 0.553 | 8 | **0.236** | 8 |
| informalsystems/apalache-bench · performance/allocator/MC | 1,404,928 | 0.765 | 8 | **0.235** | 8 |
| informalsystems/apalache-tests · performance/allocator/MC | 1,404,928 | 0.765 | 8 | **0.258** | 8 |
| hyperledger/iroha · docs/formal/sumeragi/SumeragiFrontierRecovery_tlc_small | 1,165,588 | 4.863 | 8 | **0.972** | 4 |
| intel/dokimi · dokimi/formal/ArmsRun3x3 | 1,043,890 | 1.534 | 8 | **0.661** | 8 |
| informalsystems/apalache-tests · parametric/IntClocks/IntClocks_Bounded_6 | 1,000,000 | 0.393 | 8 | **0.126** | 8 |
| informalsystems/apalache-bench · performance/bcastFolklore/MC | 501,552 | 0.610 | 8 | **0.134** | 8 |
| informalsystems/apalache-tests · performance/bcastFolklore/MC | 501,552 | 0.605 | 8 | **0.142** | 8 |
| pingcap/tla-plus · ResolvedTS/MC | 481,533 | **0.872** | 8 | 8.711 | 4 |
| nvidia/stdexec · formal/tla/TaskCallbackDestructor | 408,959 | 2.054 | 8 | **1.487** | 8 |
| nvidia/stdexec · formal/tla/TaskSameToken | 401,813 | 2.099 | 8 | **1.369** | 8 |
| informalsystems/apalache-tests · parametric/SetSndRcv/SetSndRcv_NoFullDropCard_8 | 384,065 | 0.170 | 8 | **0.084** | 4 |
| informalsystems/apalache-tests · parametric/SetSndRcv/SetSndRcv_NoFullDrop_8 | 384,065 | 0.226 | 8 | **0.096** | 4 |
| google/bgpr · MultiThreadedRW | 365,792 | 0.819 | 8 | **0.413** | 4 |
| nvidia/stdexec · formal/tla/TaskStdexec | 345,799 | 1.749 | 8 | **1.397** | 8 |
| nvidia/hyperflare-inference · verification/helios-lifecycle/AsyncTransfer | 325,830 | 1.121 | 8 | **0.177** | 8 |
| informalsystems/apalache-bench · performance/two-phase/MC | 296,448 | 0.180 | 8 | **0.093** | 8 |
| informalsystems/apalache-tests · performance/two-phase/MC | 296,448 | 0.147 | 8 | **0.087** | 8 |
| microsoft/duroxide-pg · docs/tla/orchestration-leases/configs/FIXED-redelivery | 286,344 | 0.801 | 8 | **0.196** | 8 |
| nvidia/stdexec · formal/tla/TaskCallbackHop | 198,149 | 1.079 | 8 | **0.629** | 8 |
| github/gh-aw · specs/workflow-security/PullRequestForkAdmission | 196,608 | 0.133 | 8 | **0.078** | 1 |
| golang/proposal · design/68578/spinbit | 172,685 | 0.588 | 8 | **0.190** | 4 |
| nvidia/hyperflare-inference · verification/helios-lifecycle/MultiRankGrammarDelivery | 166,430 | 0.500 | 8 | **0.078** | 4 |
| github/gh-aw · specs/workflow-security/ActivationAdmission | 135,680 | 0.467 | 8 | **0.151** | 8 |
| intel/dokimi · dokimi/formal/RunComparison | 131,072 | 0.084 | 8 | **0.044** | 8 |
| oxidecomputer/quartz · hdl/ip/vhd/espi/formal/MC_Correct_NoUnderflow | 121,504 | 0.387 | 8 | **0.278** | 8 |
| nvidia/hyperflare-inference · verification/helios-lifecycle/ResponseLifecycle | 117,991 | 0.426 | 8 | **0.108** | 8 |
| informalsystems/apalache-tests · parametric/IntClocks/IntClocks_Bounded_5 | 100,000 | 0.073 | 8 | **0.043** | 4 |

</details>

We compared the cache build to sTLA+ 1.12.0 on clean searches of at least 100,000 distinct states. Times include process startup and exclude migration. We ran each pair in fresh directories, used one warmup and three timed repetitions, alternated launch order and compared wall-clock medians. Each accepted repetition matched the verdict, generated and distinct counts, and depth. We fixed the primary cohort and the generated Spock inputs at importer revision `e6145ef8`. Of the 30 models in this cohort, 24 have byte-identical input in the final sweep. The remaining timings describe the earlier translation. There are 43 large clean configurations in the final ledger.

| Workers per tool | Comparable pairs | Faster in Spock |
| ---: | ---: | ---: |
| 1 | 30 | 1 |
| 4 | 30 | 1 |
| 8 | 29 | 2 |

| Original translations | Distinct | Workers | Spock (s) | sTLA+ (s) |
| --- | ---: | ---: | ---: | ---: |
| pingcap/tla-plus / ResolvedTS | 481,533 | 8 | 0.872 | 8.940 |
| pingcap/tla-plus / OptimizedCommitTS | 2,806,275 | 8 | 2.621 | 3.705 |
| informalsystems/apalache-tests / IntClocks_Bounded_7 | 10,000,000 | 1 | 8.554 | 2.526 |
| informalsystems/apalache-tests / IntClocks_Bounded_7 | 10,000,000 | 8 | 4.028 | 1.207 |
| github/gh-aw / WorkQueueV6 | 6,083,311 | 1 | 89.736 | 13.413 |

Within the original cohort, taking each checker’s best median over the same worker counts, Spock was faster on 2 of 30 configurations for the cache build. The eight-worker SqliteTx attempts disagreed on depth, so their timings are excluded. IntClocks still takes over three times as long at eight workers. sTLA+ was faster on all 19 updated or newly confirmed inputs in the supplementary eight-worker run. The comparison of final translations uses those supplementary measurements and keeps earlier timings only for unchanged inputs.

A further optimization skips hash table lookups for adjacent, identical, single-word packed states when the dense cache cannot fit. It still counts each emission. Regression tests cover the order in which an invariant failure and an evaluation error become visible. On one worker, SetSndRcv_NoFullDrop_10 improved from 15.735 to 13.743 seconds over 199,021,931 generated and 9,706,577 distinct states. Its smaller nine-element counterpart improved from 2.886 to 2.497 seconds. All six timed pairs improved. The four-worker results overlapped. MC7’s repeat median was stable but ten of fifteen individual pairs across the original and repeated tests were slower.

The separate eight-worker run with earlier compilation on GitHub’s CommentTriggeredPRCheckout measured 0.464 seconds in Spock and 0.491 seconds in sTLA+. The observed ranges overlap and sTLA+ won two of the three individual pairs. This is inconclusive.

The cache build uses the engine from `876be371` plus the repeated-successor change now in `bf350bf1`. The second experimental build adds early compilation of large initial products. Both predate the concurrent temporal and CUDA changes on main. WorkQueueV6 uses four step properties, so the later change to shared step evaluation in `f0da2c53` may affect its time. Both the cache and adjacent-duplicate changes matched their respective baselines across all 184 engine comparisons after memory-related retries. The integrated suite passed all 512 engine tests and 199 migration tests. Worker counts refer to the checker setting. Spock used exact states with its result cache disabled. The reference used seed 1, fingerprint setting 1 and a 4,096 MiB heap. Spock had a 4 GiB virtual address-space limit in the primary one- and four-worker runs, with 8 GiB for eight workers and WorkQueueV6. The machine also ran other jobs. Treat small timing differences with caution.
