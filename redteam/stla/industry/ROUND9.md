# Ninth pass through the industrial models

We verified six more configurations against sTLA+ 1.12.0. Of the 1,295 [pinned pairs with a reference verdict](reference-keys.txt), 1,131 now have matching searches or counterexamples, 70 have matching early safety failures with later checks outstanding, and 94 remain open. The [original industry table](README.md) reports 1,336 configurations without identifying every input and revision. Its denominator applies only to that table.

| Configuration | Distinct | Generated | Depth | Evidence |
| --- | ---: | ---: | ---: | --- |
| PingCAP FastAddIndexSQLLookupTest | 2 | 3 | 2 | Successful search |
| NVIDIA stdexec Associate | 2,294 | 5,459 | 32 | Successful search and PlusCal control |
| NVIDIA stdexec Spawn | 344 | 858 | 17 | Successful search and PlusCal control |
| informalsystems/apalache-bench traffic | 4 | 6 | 4 | Successful search and PlusCal control |
| informalsystems/apalache-tests traffic | 4 | 6 | 4 | Successful search and PlusCal control |
| Duroxide DurableHandles W8 | 16 | 26 | 4 | Same four-state invariant violation in both reference runs |

The two traffic configurations come from separate pinned projects. On all four PlusCal inputs, sTLA+ reported that it had renamed symbols. A second run of both tools changed two characters in an algorithm comment and left the entire generated TLA+ translation intact. The warning disappeared. Spock emitted byte-identical source. Both tools reproduced the original successful verdict and counts.

W8 uses symmetry, which Spock disabled because the model-value type also contains fixed atoms. The table shows counts through the first failure without symmetry. With symmetry, sTLA+ reached that failure after 14 distinct and 15 generated states. The invariant name and every typed state matched on both paths. W17 remains open. Attempts to reproduce the Spock witness with each of the two replay filters found the same failed invariant with different state values.

## Reproduce the six comparisons

Follow the [setup instructions](README.md#run-from-the-spock-root) on Linux. These are correctness checks with one worker. No timing claims follow from them.

```sh
dir=redteam/stla/industry
keys=$(mktemp)
cat > "$keys" <<'KEYS'
fe987934e6966fa9838b
8c49cb34d1aba49cacc5
2b740c8fa33a4574a09c
8533b8f0ee9ae72f43dc
0af0ca95238702b7ec94
f0c671c1fdea6db23611
KEYS
python3 "$dir/run.py" --all --fetch --keys "$keys" --seconds 90 \
  --spock target/release/spock --stla "$STLA" --output /tmp/spock-round9 \
  --check-advisories --replay-witnesses
```

The comparison used the Spock checker and importer at `a0950a6a7`. We carried forward 1,195 previously verified results after checking the translations against the prior outputs. We retranslated the 100 open configurations and reran both tools for all six additions. The offline archive now holds 983 configurations, including the two NVIDIA models in the short suite and W8 in the extended suite.

Of the remaining 94, 52 fail to import, 18 need witness review, 13 have no reachable states, six have warnings, three leave properties unchecked, and two disagree on which failure appears first.
