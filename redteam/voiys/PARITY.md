# Independent graph and migration checks

[Spock a0950a6a7](https://github.com/leostera/spock/commit/a0950a6a77de94fe7851bd52c18ae8d52be0062d) imported **11,167 of 11,269** executable configurations from [voiys/tla-corpus bf93a8933](https://github.com/voiys/tla-corpus/tree/bf93a8933c864b8631233b84d83744c3acf5b354). **10,976 (97.40%)** passed all three checks. [The remaining 293 cases](parity-gaps.tsv) are still open on at least one check.

| Evidence | [Previous run](https://github.com/leostera/spock/blob/05bd62662bb60b41fb8b5b1f5d1ca05192bad3fb/redteam/voiys/PARITY.md) | Current | Change |
| --- | ---: | ---: | ---: |
| Imported | 11,144 | 11,167 | +23 |
| Configured property check | 11,007 | 11,083 | +76 |
| Exact labelled graph | 10,986 | 11,043 | +57 |
| Complete matching `spock diff` | 11,040 | 11,065 | +25 |
| All three checks | 10,868 | 10,976 | +108 |

The first unmet check is migration for 102 configurations, the configured verdict for 84 and the remaining graph comparisons for 107. These groups are disjoint.

No previous three-check pass was lost. All 24 negative controls stopped, 16 during import and eight during checking. Three positive pairs appear in two suites. Totals count each pair once. The proof configurations exercise finite executable models and do not certify TLAPS proofs.

| Selection | Pairs | Imported | Blocked |
| --- | ---: | ---: | ---: |
| Public sanity | 28 | 28 | 0 |
| Core | 738 | 641 | 97 |
| Proof configurations | 10,466 | 10,466 | 0 |
| Scale | 40 | 35 | 5 |

## 1. Check the original configured properties

A single-worker Spock check runs on every successful translation. The pinned TLC ledger includes deliberately broken protocols. A counterexample to the expected property can be a match. The automatic grade accepts the first three rows.

| Outcome | Pairs |
| --- | ---: |
| Clean with matching distinct states, generated states and depth | 5,721 |
| Expected failure with matching counts and depth | 4,888 |
| Same failure target or deadlock with different search statistics | 474 |
| Target needs review | 21 |
| Clean with different search statistics | 31 |
| Early failure with unchecked obligations | 20 |
| Import diagnostics | 7 |
| Different first verdict | 4 |
| No usable exploration | 1 |
| Import blocked | 102 |

In 55 induction checks, the candidate invariant also defines the initial states. A successor outside the initial range used to trigger a field-range error before the named predicate could run. The importer now keeps the predicate check, so the reported property can be compared directly with TLC. The remaining 21 target reviews include grouped temporal obligations and locations in source text. A matching failure category alone earns no credit.

One example is the RemoteLease mutation `lease-mut-wait-for-old`. The ledger groups `EventuallyHeld` and `EndsHeld`, while Spock reports the first failure. Checking each property separately produced a violation of that same property in Spock, TLC and sTLA+. The original grouped run remains under review.

The four first-verdict differences remain visible. In `Rfc9293HalfCloseFinAck`, `K8sSchedPreWorkloadAtomic` and `K8sP12DeepBJobPodFailExitCode`, the weak induction checks hit a deadlock before the ledger's invariant failure. Both TLC and sTLA+ confirm the deadlock. Disabling deadlock checks exposes the expected invariant failure. In `symmetry_chosen_element`, the guard distinguishes a chosen leader. Both reference tools reproduce Spock's temporal failure when symmetry is removed. The assumption checks in `OverrideIn` have zero reachable states and earn no reachability credit.

## 2. Compare the reachable graphs independently

The reference side ran sTLA+ 7c00e6c on the original TLA+ modules. The Spock side explored only the emitted program. Reference export removes property lists and disables stopping at deadlock, retaining model constraints, action constraints, VIEW and SYMMETRY. Configured property results remain separate.

The graph check requires a bijection preserving every decoded state label, initial membership and the directed successor set of every state, including self-loops. Repeated edges count once. This gives state-labelled bisimulation on the compared finite graphs. It makes no claim about action labels, fairness, temporal acceptance or whether the configured reductions are sound.

| Graph result | Pairs |
| --- | ---: |
| `labelled-isomorphism` | 11,043 |
| `import` | 102 |
| `reference-timeout` | 93 |
| `different-graph` | 13 |
| `reference-no-graph` | 8 |
| `topology-only` | 7 |
| `empty-reference` | 2 |
| `incomplete` | 1 |

Of the exact labelled matches, 10,976 also clear the automatic property check. The importer preserves tag strings, original payload names and synthetic string atoms. For Moon Paxos and Hermes, the comparator reconstructs each message set only if the declared bucket types and metadata uniquely identify the whole partition. It rejects missing or ambiguous layouts. Matching topology alone earns no labelled credit.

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

`spock diff` reported **11,065** complete identical results. The optimized and plain sources differed in 2,759 of these. The other 8,306 had identical source bytes. Another 89 comparisons were incomplete or empty and 13 produced no usable result. Both layouts share the same TLA+ importer.

## Reproduction and limits

See [the runner instructions](README.md). Five concurrent Linux jobs migrated and checked the full corpus with a 240-second per-process limit. The independent graph adapter used a 750,000-state limit. Fresh layout comparisons allowed 500,000 states. Both CircuitBreaker models and LedgerChaining completed at that limit after an earlier cutoff at 130,000. We retained 70 unfinished comparisons at the earlier limit where the independent reference also timed out. They earn no credit. A missing export, empty exploration, timeout or resource failure leaves the corresponding check open.

The CLI was rebuilt after reducing debug stack use in the arithmetic emitter. The optimized migration and property check were repeated on all pairs. Both emitted programs and migration logs were verified against the inputs to the comparison passes. The graph cache requires identical optimized source and migration log bytes. The layout cache requires matching program hashes on both sides and an unchanged plain migration log. We rechecked all four cases using split message sets after extending the decoder. For RouteLeaseTable we repeated a truncated DOT export with a 1 GiB file limit. The complete graph matched all 234,256 states and 2,555,520 directed edges.
