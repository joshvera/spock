# Independent graph and migration checks

[Spock 15622346e](https://github.com/leostera/spock/commit/15622346edf733d026112c43488746a8c587b56d) imported **11,184 of 11,269** executable configurations from [voiys/tla-corpus bf93a8933](https://github.com/voiys/tla-corpus/tree/bf93a8933c864b8631233b84d83744c3acf5b354). **11,012 (97.72%)** passed all three checks. [The remaining 257 cases](parity-gaps.tsv) are still open on at least one check.

| Evidence | [Previous run](https://github.com/leostera/spock/blob/2db39db7bf4921e36dd08e9cdab5afce7ca0a378/redteam/voiys/PARITY.md) | Current | Change |
| --- | ---: | ---: | ---: |
| Imported | 11,167 | 11,184 | +17 |
| Configured property check | 11,083 | 11,117 | +34 |
| Exact labelled graph | 11,043 | 11,061 | +18 |
| Complete matching `spock diff` | 11,065 | 11,087 | +22 |
| All three checks | 10,976 | 11,012 | +36 |

The first unmet check is migration for 85 configurations, the configured verdict for 67 and the remaining graph comparisons for 105. These groups are disjoint.

Of the 105 configurations with a matching verdict and an open graph check, 83 reference exports timed out and seven produced no usable graph. Eight matched only the topology, four had different graphs, two comparisons were undecided and one search was incomplete. In `Buffer_gc_bug`, both tools find the configured invariant violation. Exploring past that failure for the full graph reaches an undefined function lookup in the reference.

No previous three-check pass was lost. All 24 negative controls stopped, 16 during import and eight during checking. Three positive pairs appear in two suites. Totals count each pair once. The proof configurations exercise finite executable models and do not certify TLAPS proofs.

| Selection | Pairs | Imported | Blocked |
| --- | ---: | ---: | ---: |
| Public sanity | 28 | 28 | 0 |
| Core | 738 | 656 | 82 |
| Proof configurations | 10,466 | 10,466 | 0 |
| Scale | 40 | 37 | 3 |

## 1. Check the original configured properties

A single-worker Spock check runs on every successful translation. The pinned TLC ledger includes deliberately broken protocols. A counterexample to the expected property can be a match. The automatic grade accepts the first three rows.

| Outcome | Pairs |
| --- | ---: |
| Clean with matching distinct states, generated states and depth | 5,745 |
| Expected failure with matching counts and depth | 4,900 |
| Same failure target or deadlock with different search statistics | 472 |
| Target needs review | 20 |
| Clean with different search statistics | 16 |
| Early failure with unchecked obligations | 20 |
| Import diagnostics | 6 |
| Different first verdict | 4 |
| No usable exploration | 1 |
| Import blocked | 85 |

TLC enumerates successful existential witnesses in positive action guards. Spock now retains the witness choices even if several of them reach the same next state. This fixes generated counts in models including Bracha, Tendermint and RaftJointQuorumStep. In DoubleWithdraw, a bound from a later invariant used to hide the first failure. Spock now checks `SingleRefund` first, matching all 940 distinct states and 1,183 generated states through depth nine.

The remaining 20 target reviews include grouped temporal obligations and locations in source text. A matching failure category alone earns no credit.

One example is the RemoteLease mutation `lease-mut-wait-for-old`. The ledger groups `EventuallyHeld` and `EndsHeld`, while Spock reports the first failure. Checking each property separately produced a violation of that same property in Spock, TLC and sTLA+. The original grouped run remains under review.

The four first-verdict differences remain visible. In `Rfc9293HalfCloseFinAck`, `K8sSchedPreWorkloadAtomic` and `K8sP12DeepBJobPodFailExitCode`, the weak induction checks hit a deadlock before the ledger's invariant failure. Both TLC and sTLA+ confirm the deadlock. Disabling deadlock checks exposes the expected invariant failure. In `symmetry_chosen_element`, the guard distinguishes a chosen leader. Both reference tools reproduce Spock's temporal failure when symmetry is removed. The assumption checks in `OverrideIn` have zero reachable states and earn no reachability credit.

## 2. Compare the reachable graphs independently

The reference side ran sTLA+ 7c00e6c on the original TLA+ modules. The Spock side explored only the emitted program. Reference export removes property lists and disables stopping at deadlock, retaining model constraints, action constraints, VIEW and SYMMETRY. Configured property results remain separate.

The graph check requires a bijection preserving every decoded state label, initial membership and the directed successor set of every state, including self-loops. Repeated edges count once. This gives state-labelled bisimulation on the compared finite graphs. It makes no claim about action labels, fairness, temporal acceptance or whether the configured reductions are sound.

| Graph result | Pairs |
| --- | ---: |
| `labelled-isomorphism` | 11,061 |
| `reference-timeout` | 85 |
| `import` | 85 |
| `different-graph` | 14 |
| `reference-no-graph` | 9 |
| `topology-only` | 8 |
| `incomplete` | 3 |
| `undecided` | 2 |
| `empty-reference` | 2 |

Of the exact labelled matches, 11,012 also clear the automatic property check. The importer preserves tag strings, original payload names and synthetic string atoms. For Moon Paxos and Hermes, the comparator reconstructs each message set only if the declared bucket types and metadata uniquely identify the whole partition. It rejects missing or ambiguous layouts. Matching topology alone earns no labelled credit.

The [graph adapter](https://github.com/leostera/spock/commit/39baa9e613324f893a1f7b9de9c7d2badaa5dff3) uses the original configuration and compiled constant bindings to recover renamed model values. It checks the generated spelling, rejects collisions and keeps atoms distinct from strings. This resolved nine previously unlabelled comparisons. One of those, `CleanNoSym`, still differs in the configured search statistics.

Two additional StoreLiveness checks matched after swapping `n1` and `n2` in 15 of 11,134 states and 30 of 14,519 states respectively. Both preserved every initial state and edge. The original labels differ, so the two supplemental checks receive no exact-label credit.

The three MongoDB SingleShardTxn graphs illustrate why the original configuration matters. All three match independent exports without symmetry. In the unreduced graph, `CHOOSE` selects the first transaction and every immediate successor advances only that transaction. Swapping the two transaction IDs does not preserve those successors. The original symmetry-reduced graphs remain different. A separate RosterLeases check previously verified 31,986 states and 80,977 edges under a replica permutation, and 63,682 states and 161,913 edges without symmetry. Neither supplemental result changes the automatic grade.

### A limit of full graph comparison

Two BagWireTransfer configurations matched after the reference export used the pinned CommunityModules sources and a longer time limit. Their complete graphs have 35,856 and 94,026 states. The [eviction variant](https://github.com/voiys/tla-corpus/blob/bf93a8933c864b8631233b84d83744c3acf5b354/specs/language/semantics/bag-wire-transfer/BagWireTransfer.tla#L66-L125) has infinitely many reachable states under mathematical integer semantics, even though the configured money invariant has a short counterexample.

Send transfer 1 on the east path. The transfer is outstanding and the receiver has yet to see it. Repeat these five transitions on that path.

1. Deliver the data packet. The receiver credits one unit and sends an acknowledgement.
2. Retransmit the outstanding data.
3. Deliver the duplicate. With `Dedup = "evict"`, the receiver forgets the transfer and sends a second acknowledgement.
4. Lose both acknowledgements together with `LoseBurst`.
5. Retransmit the outstanding data again.

Every field now has its starting value except `sink`, which increased by one. None of the five enabling conditions depends on the balance. This gives a distinct reachable state on every repetition. The invariant is an observer, so removing it for full exploration leaves that path enabled.

An additional action constraint selected eight repetitions without changing the initial or next-state definitions. The two labelled graphs matched on 42 states and 41 edges. Both unrestricted Spock layouts stopped at 500,000 states and the independent export timed out. The restricted check gets no full-graph credit.

## 3. Compare the two imports

`spock diff` reported **11,087** complete identical results. The optimized and plain sources differed in 2,772 of these. The other 8,315 had identical source bytes. Another 87 comparisons were incomplete or empty and 10 produced no usable result. Both layouts share the same TLA+ importer.

## Reproduction and limits

See [the runner instructions](README.md). The configured runs used six concurrent Linux jobs, a single checker worker per model and a 240-second process limit. Each graph comparison allows 750,000 states. New layout comparisons allow 575,000 states. Earlier incomplete searches keep their original limits and earn no credit.

We regenerated both translations across the corpus. The graph cache requires matching bytes for the optimized program and its migration log. The layout cache requires both program hashes and a matching plain migration log. We retained the same graph checker and engine. A missing export, empty exploration, timeout or resource failure leaves the corresponding check open.

Larger DOT files let us verify five more graphs against the pinned sTLA+ binary. BugNoFence matched at 53,883 states and BullsharkDAG at 139,404. TimeIntegrity matched at 409,461 states and 12,076,167 directed edges. Both PolicyOverlayMerge configurations matched at 498,636 states each. We allowed these exports up to 4 GiB per file. We did not remove model constraints or reductions.
