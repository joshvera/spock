# sTLA+ differential checks

[Spock 15622346e](https://github.com/leostera/spock/commit/15622346edf733d026112c43488746a8c587b56d) ran the pinned suites on Linux. We track successful searches, validated failures, early failures and the cases still under review separately. A test that is supposed to fail can provide useful evidence. Two nonzero exit codes by themselves tell us very little.

| Suite | Selected | Successful search | Validated failure | Early failure | Other or under review | Excluded |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [Core files](README.md#coverage) | 790 | 157 | 26 | 5 | 602 | 0 |
| [Inline tests](README.md#coverage) | 1,889 | 290 | 84 | 0 | 1,308 | 207 |
| [Industrial models](industry/ROUND9.md) | 1,295 | 311 | 820 | 70 | 94 | 0 |
| [External TLC and Examples](external/README.md) | 628 | 164 | 24 | 2 | 432 | 6 |

The selections overlap. The core and external suites include deliberate syntax and evaluation errors, unsupported features and resource limits. Their review columns include those cases. Counts across suites should stay separate. The [voiys corpus](../voiys/PARITY.md) has its own test for labelled graph equivalence. Matching counts alone cannot establish that equivalence.

## Where the checks found bugs

* `Github725d` now binds the successor in `ENABLED ((LET y == a' IN y) = 0)`. Both tools report one distinct state and two generated states.
* `2PCwithBTM` in the transaction commit examples exercises a universal guard containing an existential alternative. Different witnesses can reach the same state. Preserving their multiplicity brought Spock from 5,291 to 5,841 generated states. The distinct count stayed at 1,245 and depth stayed at 15.
* `LooksFromTheLeftTypesSubset` and `TypedUnion` used to succeed after losing a comparison between incompatible typed values. Both checkers now signal an evaluation error after nine and seven states respectively. Error details still need review. These cases receive no success credit.

## Checking expressions directly

The tiny `values.txt` models reveal why state counts alone are insufficient. Changing the value of an expression can leave the graph unchanged. We compared the value printed by sTLA+ with a typed field added to the emitted Spock program. That exposed two `EXCEPT` updates where the computed result was correct but the inferred return range could not store it.

All 122 clean cases and 12 separate warning cases agreed after the fix. A negative control changed the expression in each of the 134 programs. Every changed program still passed its original search with the same counts and depth. All 134 now failed the value comparison. The warnings remain open.

## What remains

All 1,195 previous industrial comparisons kept their outcome. We regenerated the translations and reused checker output for byte-identical programs. The six additional cases passed separate controls. Of the 94 remaining configurations, 52 fail to import, 18 need witness review, 13 have no reachable states, six have warnings, three have unchecked properties and two disagree on the first failure.

The external suite attempted 622 exhaustive selections. Spock reached checking on 356. Among the 352 successful reference searches, 113 failed to import, 37 have warnings, 24 had incomplete results, 10 differ in search counts and four Spock runs did not finish. All 164 remaining searches matched. Simulation and generation modes are excluded.
