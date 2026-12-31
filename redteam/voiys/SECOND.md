# Second comparison with voiys/tla-corpus

[Spock a23c69d9e](https://github.com/leostera/spock/commit/a23c69d9e271cfb4172f9597a55effd9d5a99ea3) imported **11,080 of 11,269 positive configurations** from [voiys/tla-corpus bf93a8933](https://github.com/voiys/tla-corpus/tree/bf93a8933c864b8631233b84d83744c3acf5b354). This adds 37 imports to the [first comparison](RESULTS.md) and 700 to the original baseline at [d21622734](https://github.com/leostera/spock/commit/d2162273428a4b72c385fe42455eb983b7ddcf2e). No previously imported configuration was lost.

| Suite | Configurations | Imported | Blocked |
| --- | ---: | ---: | ---: |
| Public sanity | 28 | 28 | 0 |
| Core | 738 | 561 | 177 |
| Proof configurations | 10,466 | 10,466 | 0 |
| Scale | 40 | 28 | 12 |
| **Distinct positive pairs** | **11,269** | **11,080** | **189** |

Three scale inputs also belong to other suites. The proof suite checks finite configurations supplied alongside proofs. Spock does not translate or certify the TLAPS proof scripts. All 24 separate must-reject inputs stopped. Sixteen failed migration, seven reported evaluation errors and one contradicted an assumption.

## How closely do the checks agree?

| Observation against the pinned TLC ledger | Imported pairs |
| --- | ---: |
| Clean search with identical generated and distinct counts and depth | 5,671 |
| Expected failure with a trace, matching target where applicable and matching counts and depth | 4,811 |
| Same failure and target with different search counts | 459 |
| Failure class agrees, target needs review | 73 |
| Clean verdict with different counts | 31 |
| Early failure with properties left unchecked | 19 |
| Migration diagnostics | 9 |
| Different verdict | 6 |
| Incomplete search | 1 |

The six verdict disagreements are the same three weak induction cases, one symmetry case and two Dekker cases described in the [first comparison](RESULTS.md). No expected failure produced a clean verdict. Agreement on counts alone cannot establish graph or counterexample equivalence.

## What changed

- BagWireTransfer exercises both sides of the comparison. The clean check visited 35,856 states, generated 1,615,327 and reached depth 25. Spock also found the failures in the eviction and set-union variants. The importer now distinguishes summing a set from summing a function with repeated values. It enumerates subbags without treating zero copies as a stored key.
- LedgerChaining checked 375,963 states, generated 2,207,914 and reached depth 40. Its broken variant hit the expected invariant at depth 11. Keeping a sequence in index order matters even when an expression names its domain indirectly.
- ShardedLineMatrix checked 152,472 distinct states. The importer now distinguishes a flat Cartesian product from grouped pairs.
- ReceiptReplayRPC needs an unset request ID before its first map update. Preserving that value too broadly broke seven Kafka configurations. Restricting the fix to unshadowed state variables restored all seven translations byte for byte.
- QuantifierDomain imported with a diagnostic and produced no initial states. The reference also has zero initial states. We leave it in the diagnostics category.

## What remains

The [open configurations](gaps.tsv) list every blocked import and every imported case still under review. The runner checks all of them. Copy a pair ID into the runner's `--pair` argument to reproduce one result.

The 189 migration failures span 135 root modules. They include recursive local operators, mixed record shapes, incompatible finite domains and unsupported library calls. Retrying each blocked pair with `--no-opt`, `--keep-typeok` and both together recovered none. The other 139 open comparisons imported successfully and still need review.

We also reimported all 1,195 previously confirmed sTLA+ industrial cases. All kept their classifications. For this separate regression check we reused 1,096 checker results where the generated code was byte-identical and ran the 99 changed programs again.

Run the [corpus runner](README.md) without suite filters and use `--jobs 7 --seconds 180` to repeat this run. Every pair was migrated afresh on Linux. Successful migrations were checked with one worker, exact mode and caches disabled. The reference data comes from the pinned TLC ledger. The runner exits 1 while gaps remain. Use the [regression comparison](README.md#detect-regressions) to identify new losses between runs.
