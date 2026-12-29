# Fifth pass through the industrial models

We confirmed **44 additional results** across the 1,295 configurations that have a recorded sTLA+ verdict. The 39 DurableHandles Detach configurations and five Apalache configurations account for all 44. All [1,089 previous comparisons](ROUND4.md) held.

| Evidence | Configurations |
| --- | ---: |
| Complete successful search with matching distinct states, generated states and depth | 277 |
| Constant invariant checked with positive and negative controls | 32 |
| Counterexample with matching typed states | 654 |
| Alternate invariant counterexample verified by sTLA+ replay | 102 |
| Alternate deadlock verified by sTLA+ replay | 3 |
| Early safety failure with later checks outstanding | 65 |
| Unresolved after a successful import | 48 |
| Import failed | 114 |
| **Total with a reference verdict** | **1,295** |

The first five rows give **1,068 matching results**. Adding the 65 verified early failures gives **1,133** under the same reporting convention as round four. An early failure confirms the reported bug and leaves other obligations open. The remaining 419 of the 1,714 candidates in this reconstruction lack reference verdicts. Neither the 419 nor a resource limit contributes a successful comparison.

## DurableHandles

The importer now keeps related fields together when a configuration selects a record layout. For a record update, the actual variant determines how to update a shared field. Keeping the original temporal properties on this translation path matters. A model that searches the right graph but silently drops a liveness check can look fast and correct.

All 14 successful Detach configurations matched on all three graph metrics. For instance, the Echo configuration generated 14,053 states and visited 5,161 distinct states at depth 17. Changing each of the two ProtocolLive properties in turn to an impossible claim produced a counterexample for the changed property.

The other 25 configurations intentionally violate invariants. Fourteen traces agreed directly. For the other eleven, sTLA+ reproduced Spock's path using the [replay procedure](README.md#alternate-invariant-witnesses). In a separate check we changed one nested Boolean in the first, middle or last state or changed the failed target. The comparator rejected all 100 changes.

## Apalache

Two additional cases completed without warnings. Three more passed the positive and negative controls for constant invariants. The tally excludes zero-state assumption checks and cases where the verifier could not independently justify an override. Cases with an unverified binding, an unanswered warning or a different counterexample stay open.

## Reproduce the comparison

See the [runner instructions](README.md#run-from-the-spock-root). All 39 newly matched Detach cases are in the offline archive. It contains 943 verified cases, including 125 in the short CI run. The five additional Apalache cases use pinned source digests and require those sources locally or via the fetch option.

This pass retranslated all 1,295 configurations and used the pinned sTLA+ 1.12.0 reports. The importer and checker were tested separately. For each byte-identical generated model the previous exact check was reusable with the same checker binary. Changed translations were checked again. New alternate paths and invariant controls were tested against the original sources. This was a correctness run. The last performance measurements are in [round four](ROUND4.md).
