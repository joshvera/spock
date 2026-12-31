# Seventh pass through the industrial models

Spock now checks all six GitHub LedgerProtocol configurations. On the table configuration, both tools found 111,795 distinct states, generated 310,032 states and reached depth 13. They also found the same fault in Microsoft’s SessionEventWake witness while the original model completed cleanly.

We confirmed **18 more configurations** and retained all [1,152 previous confirmations](ROUND6.md). The comparison uses the same 1,295 module and configuration pairs with a recorded sTLA+ verdict in the [pinned reconstruction](README.md).

## What changed

- Six GitHub LedgerProtocol models and two Microsoft models completed with matching counts. The importer can now keep strings and records in the same state slot, handle one-based functions in sequence operators and distinguish configured atoms from strings.
- Four SeaweedFS ControlPlane cases, two Microsoft witness cases and one PingCAP FastAddIndex case reproduced the same typed counterexamples. For two more FastAddIndex cases, sTLA+ validated Spock’s alternate invariant violation and deadlock. The deadlock check keeps the original successor relation at the terminal state.
- Apalache’s `test29` matched with controls for the constant invariant. Three Kafka KRaft configurations now import and report the same first failure class, but still have unchecked temporal properties. They remain open.

## What the results establish

| Evidence | Configurations |
| --- | ---: |
| Complete search with matching distinct states, generated states and depth | 301 |
| Constant invariant checked with positive and negative controls | 33 |
| Counterexample with matching typed states | 640 |
| Alternate invariant counterexample verified by sTLA+ replay | 121 |
| Alternate deadlock verified by sTLA+ replay | 10 |
| Early safety failure with later checks outstanding | 65 |
| Unresolved after a successful import | 57 |
| Import failed | 68 |
| **Total with a recorded reference verdict** | **1,295** |

The first five rows give **1,105 matching results**. Including the 65 confirmed early failures brings the total to **1,170** under the previous convention. An early failure leaves the later properties undecided. Changes to enumeration order can also move an earlier match from a direct comparison to a replay.

**125 configurations remain open.** Of the 57 that import, 26 need a closer comparison of counterexamples, 13 have incomplete evidence, 10 need warning review, six have unchecked obligations and two report a different failure first.

## How we checked

We reran the importer on all 1,295 inputs. For 1,183 searches the checker implementation and emitted program bytes were unchanged, so we used the previous raw check outputs. We ran the other 44 successful translations during this pass. The offline suite adds 14 captured sTLA+ results and 12 replays for existing early failures. This comparison measures correctness on a shared Linux host. It provides no throughput estimates.

A zero-state run alone cannot establish that Spock evaluated an assumption. We ran the [assumption controls](assumption_controls.py) on 12 Apalache modules with sTLA+ 1.12.0. Both tools accepted the originals and rejected the expected declaration in each of 183 separately negated variants. We report that evidence separately and leave the zero-state cases open in the table.
