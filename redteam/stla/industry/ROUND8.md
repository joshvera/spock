# Eighth pass through the industrial models

Spock now finds the same deadlock as sTLA+ on six Kafka KRaft safety configurations. On the four-node KIP-853 model, both searches without symmetry reduction reached depth 14 after generating 8,984,479 states and visiting 2,166,811 distinct states. The original symmetry-reduced run found the same counterexample.

We confirmed **25 of the [125 previously open configurations](ROUND7.md)**. All 1,170 earlier results held. Twenty of the new matches have no outstanding checks. Five establish an early safety failure while leaving later properties undecided.

## What changed

- The importer now distinguishes a condition on an already chosen successor from an action that constructs it. It keeps independent choices under universal guards and respects evaluation order. This matters even when a bug is easy to reproduce. For KIP-853 asymmetric safety, the earlier import generated only 116,441 states. Spock now generates the same 142,675 states as the unreduced reference, with 35,978 distinct states in both searches.
- Seven Apalache models now agree. Six required testing a constant invariant with positive and negative controls. The seventh completed a clean search. The importer also handles more nested record domains, sequence operations and mixed integer and string map values.
- NVIDIA’s CacheOwnership and StopToken, MongoDB’s PipelinedOplog and Supabase’s Presence7 live model completed with matching counts. The Presence7 witness and two Modelator trace fixtures reproduced the same typed states. The witness comparison checks the tags, fields and membership of sets inside records.
- Three more Kafka configurations and two StopToken variants found matching early failures. A shared counterexample does not imply equal search order or equal amounts of work. For example, Spock generated 251 states on KIP-853 reconfiguration and sTLA+ generated 254.

## What the results establish

| Evidence | Configurations |
| --- | ---: |
| Complete search with matching distinct states, generated states and depth | 306 |
| Constant invariant checked with positive and negative controls | 39 |
| Counterexample with matching typed states | 643 |
| Alternate invariant counterexample verified by sTLA+ replay | 121 |
| Alternate deadlock verified by sTLA+ replay | 10 |
| Deadlock verified with both symmetry settings and matching unreduced counts | 6 |
| Early safety failure with later checks outstanding | 70 |
| Unresolved after a successful import | 47 |
| Import failed | 53 |
| **Total with a recorded reference verdict** | **1,295** |

The first six rows give **1,125 matching results**. Including the 70 confirmed early failures gives **1,195** under the previous convention. The [pinned reconstruction](README.md) has 1,714 candidate pairs. We excluded the 419 without a definite reference verdict.

**100 remain open.** Of the 47 that import, 19 need counterexample review, 13 have incomplete evidence, ten need warning review, three have unchecked obligations and two report a different failure first. GitHub’s OutcomeEvaluation now imports, but the existing constant-invariant controls do not cover its combination of operator overrides and a list of invariants. It stays open.

## How we checked

We reran migration on every pair in the comparison. Of the 1,242 successful translations, we ran 85 searches this round and reused 1,157 prior raw outputs after checking that the generated program bytes and checker implementation were unchanged. We graded every result again. The runs used one worker on a shared Linux host and supply no performance estimates.

The [symmetry control](controls.py) first checks the typed trace against the original configuration. It removes only the symmetry directive, verifies that the imported code and migration messages stay identical, and requires the second reference trace to match as well. Generated states, distinct states and depth must match the second run. This establishes agreement on the reported failure. It does not establish that Spock performs symmetry reduction.

The offline suite now includes 17 more configurations and six extra unreduced reference logs. Use the [extended suite](README.md) to run all 980 bundled comparisons. The other eight new matches use pinned external sources for Apalache and MongoDB.
