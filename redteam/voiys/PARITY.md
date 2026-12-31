# Independent graph and migration checks

[Spock 9cac16652](https://github.com/leostera/spock/commit/9cac16652c53085b260818ed7b9b2755eb3feca2) migrated **11,144 of 11,269** positive configurations from [voiys/tla-corpus bf93a8933](https://github.com/voiys/tla-corpus/tree/bf93a8933c864b8631233b84d83744c3acf5b354). This adds 64 to the [previous comparison](SECOND.md). The pairwise regression check found no losses. All 24 negative controls stopped, 16 during import and eight during checking.

**10,868 configurations passed all three checks** defined below. [The 401 remaining rows](parity-gaps.tsv) include every positive configuration still open on at least one check. Treat the three columns as independent observations. For example, a model can have the same reachable graph while failing a different property first.

| Selection | Pairs | Imported | Blocked |
| --- | ---: | ---: | ---: |
| Public sanity | 28 | 28 | 0 |
| Core | 738 | 622 | 116 |
| Proof configurations | 10,466 | 10,466 | 0 |
| Scale | 40 | 31 | 9 |

Three configurations occur in two suites. Totals use distinct pairs. The 10,466 proof configurations exercise executable finite models. These results provide no certification of the associated TLAPS proofs.

## 1. Check the original configured properties

The single-worker CLI re-imported and checked every successful translation on Linux. The comparison uses the pinned TLC ledger and the original grading rules. A recorded failure can be the correct result for a deliberately broken protocol.

| Result | Pairs |
| --- | ---: |
| Clean with matching distinct states, generated states and depth | 5,708 |
| Expected failure with matching counts and depth | 4,833 |
| Same failure target or deadlock with different search statistics | 466 |
| Target needs review | 75 |
| Clean with different search statistics | 30 |
| Early failure with unchecked obligations | 20 |
| Import diagnostics | 7 |
| Different first verdict | 4 |
| No usable exploration | 1 |
| Import blocked | 125 |

The runner credits the first three rows, or **11,007** configurations. The 137 imported cases below those rows remain open. All four first-verdict differences were investigated independently.

- In `Rfc9293HalfCloseFinAck`, `K8sSchedPreWorkloadAtomic` and `K8sP12DeepBJobPodFailExitCode`, the weak induction checks hit a deadlock before the ledger's invariant failure. Both TLC and sTLA+ confirm the deadlock. Disabling deadlock checks exposes the expected invariant failure. The original configurations still disagree on the first result.
- In `symmetry_chosen_element` the finish guard distinguishes a chosen leader. The configured symmetry can change enabledness. Both reference engines reproduce Spock's temporal failure when symmetry is removed.
- `OverrideIn` checks assumptions with no states. All six individually negated assumptions failed on all three tools. A zero-state run earns no reachability credit.

TLC and sTLA+ reproduced the ledger target for all 75 target-review cases in separate controls. These covered invariant traces, action edges and temporal loops. In the MongoDB Available case the default choices fail one transition earlier. Selecting an allowed minimum-index read in a separate control reproduces Spock's final failing edge. The controls leave every automatic grade unchanged.

## 2. Compare the finite graphs independently

The reference side ran sTLA+ 7c00e6c on the original TLA+ modules. The Spock side explored only the emitted program. We removed property lists and disabled deadlock stopping for graph export so a first failure could not conceal the rest of a graph. Model constraints, action constraints, VIEW and SYMMETRY remained configured. The original property check above is separate.

The verifier decodes complete valuations, checks initial membership and verifies the image of every directed successor set under a bijection. This gives state-labelled bisimulation on the compared finite graphs. It includes self-loops and ignores duplicate edges. Action names, fairness, temporal acceptance and the soundness of user-provided reductions need separate checks.

| Graph result | Pairs |
| --- | ---: |
| `labelled-isomorphism` | 10,986 |
| `import` | 125 |
| `reference-timeout` | 92 |
| `topology-only` | 36 |
| `reference-no-graph` | 10 |
| `different-graph` | 10 |
| `undecided` | 5 |
| `comparison-error` | 2 |
| `empty-reference` | 2 |
| `incomplete` | 1 |

Of **10,986** labelled matches, 16 use VIEW or SYMMETRY and 35 use a checked inverse for record field names. **10,868** also clear the automatic verdict check. Topology alone earns no labelled credit. Every graph difference still listed uses configured symmetry.

Two checks illustrate why the graph matters. In `SchedPreemptNominated_reach`, preserving successor state through nested primed helpers restores 1,071 reachable states from 79. In the inductive case both versions already reached 1,279 states. Checking all 6,640 directed edges exposed the error that a state count missed.

For RosterLeases, the explorer had 324 true deadlocks and 1,890 states with no retained successor under the configured constraint. A separate model-specific check verified all 31,986 states and 80,977 edges up to the declared replica permutation. Without symmetry it verified 63,682 states and 161,913 edges. The general graph grade receives no credit for a model-specific decoder. The [comparison adapter](../../crates/spock_diff/examples/tlc_graph.rs) now counts retained sinks on both sides of the topology comparison.

## 3. Compare the two migration layouts

`spock diff` reported **11,040** complete identical results. In 2,649 cases the two programs differed. In 8,391 cases the sources were byte-identical. Another 91 comparisons were incomplete or empty, and 13 had no usable report. Both layouts depend on the same TLA+ importer.

## Reproduction and limits

Follow [the runner instructions](README.md). The full migration run used a 240-second per-process limit and six workers. Both layout explorations started with a 130,000-state limit. We retried all 63 incomplete layout pairs with an exact independent graph match at 500,000 states, 115 seconds and six GiB per process. The larger run rechecked both program hashes and added 63 complete comparisons. The independent Spock graph limit was 750,000 states. Large reference exports were retried up to 768 MiB, and large graph comparisons up to eight GiB of address space. A timeout, incomplete file, missing report or allocation failure leaves the pair open.

Only exact repeats were eligible for caching. The graph cache checked identical program and migration log bytes. The layout cache required matching program hashes on both sides and an unchanged plain migration log. The original exports were subsequently hashed and their completion logs revalidated. Fresh runs now record hashes on export. The [adapter follow-up](https://github.com/leostera/spock/commit/31877fded) rechecked the topology discrepancies with consistent sink accounting. Resource-dependent results can differ between machines.
