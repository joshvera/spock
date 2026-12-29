# Third pass through the industrial models

Spock matched **1,021 of the 1,295 configurations** with a recorded sTLA+ verdict. We confirmed 172 of the 446 open cases and retained every [previous match](ROUND2.md). The remaining 274 include 201 migration failures and 73 cases that imported but lack a verified match. The [inventory](README.md) is a pinned reconstruction across 60 projects. Its other 419 candidates still lack a reference verdict.

## What we checked

| Evidence for agreement | Cases |
| --- | ---: |
| Clean, complete searches with matching generated and distinct counts and depth | 215 |
| Same failure with a matching typed trace | 633 |
| Alternative invariant violations reproduced by sTLA+ | 91 |
| Alternative deadlocks reproduced with terminal successors left unrestricted | 3 |
| Verified first failure with temporal obligations still open, including replays | 57 |
| Constant-level invariant advisories with positive and negative controls | 22 |
| **Total** | **1,021** |

Only the first row can earn timing credit. Equal counts alone cannot establish graph equivalence. Many configurations intentionally contain faults. A verified counterexample establishes that particular failure. For example, all 50 previously unchecked configurations now have a verified first failure. Properties deferred after an early failure remain unverified.

Of the 172 additions, 63 were previously blocked at import, 50 had unchecked obligations, 31 had diagnostics or advisories, 25 needed more trace evidence and 3 had different generated counts. Some gains came from stricter ways to compare existing results.

## Findings

- Recursive calls could overwrite arguments before reading them. For example, swapping two arguments in a tail call could copy the second value twice. The compiler now saves the values that would be overwritten. Regression tests cover native and VM execution.
- A comparison between optional values from different domains could drop a real equality when both were `Nil`. The importer now retains the shared sentinel. It also respects locally defined prefix operators and preserves multiple valid branches of a named action guard.
- Type inference now handles more heterogeneous records, partial map keys, process sets and PlusCal call frames. All 33 SmartWALRecovery configurations have matching typed witnesses. Three Kafka consumer-group cases agree on the violation target, distinct counts and depth. The trace schema remains unresolved, so we excluded all three.
- The verifier checks the target, values and exact deferred obligations on early failures. It can replay a proposed deadlock while preserving all outgoing transitions at the terminal state. The constant-level cases retain their original advisory. Both tools must pass a positive control and detect the injected failure in a negative control.

## LeaseProtocol

Profiles of Microsoft's `LeaseProtocol.tla` showed repeated map lookups, field reads and work to store identical values. Recursive helpers were rebuilding the entire current state just to read individual fields. The compiler now reuses a successful lookup only when every path to that read has already performed it on the same immutable values. Recursive methods can read the current state's slots directly. Tail calls keep the loop when the receiver remains unchanged. Calls on different states still pass the receiver explicitly.

On FIXED-safety, Spock's median fell **41.6%**, from 7.677 s on `4c321ff5` to 4.484 s with the engine through `0ce2cbe2`. The candidate was faster in all three timed pairs. We excluded the PR43 before-and-after series because the baseline reached the host memory reserve.

A separate run compared both tools in the same process sandbox. It still shows a substantial gap.

| Configuration | Distinct | Generated | Depth | Spock | sTLA+ | Spock time / sTLA+ time |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| FIXED-safety | 3,854,292 | 20,456,335 | 39 | 5.143 s | 0.705 s | 7.29× |
| PR43-safety | 4,960,731 | 27,637,474 | 36 | 6.320 s | 0.944 s | 6.69× |

Both experiments used eight CPU workers on a shared Linux AMD Ryzen Threadripper 2990WX. Each discarded one warm-up and used three timed pairs, alternating launch order. Times include process startup and exclude translation. Compare medians within each experiment because they ran under different host load and launch conditions. Both tools agreed on every reported count and depth in each timed pair. The exact Spock release builds used 16 codegen units and disabled LTO. These measurements cover only the two configurations shown.

## Open cases

| Remaining barrier | Cases |
| --- | ---: |
| Migration failed | 201 |
| Same kind of failure without a verified trace | 23 |
| Generated-state counts differ | 27 |
| Empty or incomplete search | 8 |
| Unresolved diagnostics | 7 |
| Unchecked obligations without adequate evidence | 6 |
| Different first failure | 2 |

Spock imported 1,094 cases. The largest groups of migration failures are the Apalache repository (55) and DurableHandles (44). For example, DurableHandles mixes record layouts and overlapping string domains that the importer still assigns incompatible types. Two Kafka KRaft controls without symmetry agreed on deadlock, distinct counts and depth (35,978 at depth 9 and 261,439 at depth 12). Generated counts differed and trace validation remained incomplete. Both original configurations stay open.

In SeaweedFS, PlainSealReplay_layer and S3_rep_nogate_I3 reported different first failures. With deadlock checking and invariant checking isolated, both tools found both failure types. Only two of the four control paths matched. We retained the original discrepancies.

## Reproduction

Follow the [runner instructions](README.md). The extended offline suite contains **873 cases**, up from 732. The other 148 matches use separately retrieved inputs. The default 125-case smoke suite remains unchanged.

We migrated the original pinned TLA+ sources and checked the translations against recorded sTLA+ 1.12.0 output. Checks used one worker, exact search, no result cache and an 8 GiB address-space limit. We reran memory-limited searches with less concurrency. During integration we reused a fresh check only for the same case and byte-identical generated code. Every changed translation was checked again, and the final comparison used the current diagnostics, original configuration and recorded evidence. The importer and optimized checker were separate executables. The optimized engine sources matched the engine in the integrated tree.

In a separate differential check against the prior Spock engine, 182 of 184 native model configurations agreed on verdict and counts. We left `elevator safety_large` and `multi_paxos mc` unverified because of shared host memory pressure. These 184 checks are separate from the industrial inventory.
