# First comparison with voiys/tla-corpus

At [699a3c547](https://github.com/leostera/spock/commit/699a3c5476855c42f611ea11adc7fa1382c61306), Spock imported **11,043 of 11,269 positive pairs** from [bf93a8933](https://github.com/voiys/tla-corpus/tree/bf93a8933c864b8631233b84d83744c3acf5b354). The [previous build](https://github.com/leostera/spock/commit/d2162273428a4b72c385fe42455eb983b7ddcf2e) imported 10,380. We gained 663 positive pairs and lost none. The 226 blocked configurations involve 155 root modules. Coverage here counts configurations, so a single importer fix can move many rows.

A positive input is a valid checker test. Many are intentional mutants. A negative input must be rejected. All 24 negative inputs stopped, including three the previous build accepted. Sixteen stopped at import, seven reported evaluation errors and one contradicted an assumption. We checked the negative inputs against live TLC and sTLA+ as well. The stopping stage and diagnostic can differ.

## Coverage

| Suite | Positive pairs | Imported | Blocked |
| --- | ---: | ---: | ---: |
| Public sanity | 28 | 28 | 0 |
| Core | 738 | 526 | 212 |
| Proof configurations | 10,466 | 10,466 | 0 |
| Scale | 40 | 26 | 14 |
| **Distinct pairs** | **11,269** | **11,043** | **226** |

The scale suite shares two inputs with proofs and one with public sanity. Both runs used the supplied TLA+ modules for all source formalisms. These checks evaluate finite model configurations. They do not reproduce TLAPS proofs.

## Evidence for successful imports

| Observation | Pairs |
| --- | ---: |
| Complete clean search with matching generated count, distinct count and depth | 5,656 |
| Matching failure class, target where applicable and all three counts | 4,798 |
| Matching failure and target with different counts | 457 |
| Same class, target needs review | 71 |
| Clean verdict with different counts | 31 |
| Early failure with unchecked properties | 15 |
| Migration diagnostics | 8 |
| Different verdict | 6 |
| Zero-state run | 1 |

No imported positive case with an expected failure returned a clean verdict. Matching counts or a matching target alone do not establish counterexample equivalence. On one previously exact negative outcome, RfcCoap2OscoreReplayWin_weak_cti, the generated count changed from 9,235 to 9,223. Both runs still found WeakInv at depth 2 with 9,217 distinct states.

Three weak induction inputs reported a deadlock before the invariant failure recorded by TLC. These are Rfc9293HalfCloseFinAck, K8sSchedPreWorkloadAtomic and K8sP12DeepBJobPodFailExitCode. Spock reported a property failure on symmetry_chosen_element where TLC succeeded. The two Dekker cases encountered evaluation errors. The zero-state OverrideIn case cannot establish a search match.

## Examples

- Expanding a nested initial predicate can require a helper that the importer previously discarded with TypeOK. Spock now keeps those helpers and evaluates protected lookups after the guard that makes them safe.
- The initial allocation in BranchingQuotaInit can be smaller than a later legal allocation. Tracking those bounds independently removed a false invariant violation. The clean case now matches TLC at 8,208 distinct states, 47,604 generated states and depth 13.
- Fast Flexible Paxos illustrates the limits of counts alone. Spock matched the clean run of sTLA+ with symmetry disabled at 971,200 distinct states, 17,260,696 generated states and depth 29. In the mutant, all 21 states of the failure trace matched sTLA+ with symmetry on and off. Both configurations retain type-inference warnings and remain under review.

Use the [runner](README.md) to reproduce the comparison. The full release run used seven concurrent jobs, one checker worker per job and a 90-second limit per process on Linux. It used the pinned TLC ledger, with no reuse of earlier Spock search results for any of these 11,293 pairs. Its nonzero exit status reflects open comparisons. These are correctness observations, with no throughput claim.
