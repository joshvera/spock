# Cross-checking imported TLA+ models

Use this audit when changing TLA+ import or model checking. It translates each model with `spock migrate`, checks the generated Spock model with one CPU worker and `--exact --no-gpu --no-cache`, and runs sTLA+ on the original TLA+ input. Every fixture gets a record, including failed migrations, intentionally invalid inputs and excluded runs.

The [external runner](external/README.md) checks the 434 TLC test-model and 194 Examples selections made by sTLA+ against pinned local checkouts. It runs the 622 exhaustive configurations and records six other modes separately.

The [industry suite](industry/README.md) separately covers models from the 60 public projects in the sTLA+ benchmark. It includes an offline regression test and a live comparison runner.

See the [latest suite breakdown](PARITY.md) for verified outcomes, exclusions and open cases.

## Run on Linux

Use Python 3.11 or later, util-linux `prlimit`, a built Spock CLI, and the [sTLA+ 1.12.0 executable](https://github.com/vjeux/stlaplus/releases/tag/v1.12.0). Set `STLA` to the absolute path to that executable. Run from a Spock checkout with a fresh output directory. The runner verifies and unpacks the [bundled sTLA+ inputs](upstream/NOTICE.md) into a private temporary directory for each suite. No sTLA+ source checkout is required.

```sh
cargo gc build --locked --release -p spock-cli
python3 -m unittest discover -s redteam/stla
for suite in files cases; do
  python3 redteam/stla/run.py --suite "$suite" \
    --stla "$STLA" --spock target/release/spock --output "/tmp/results-$suite" \
    --jobs 3 --seconds 12
done
```

To test a different upstream revision, add `--upstream /path/to/stlaplus` with a trusted, clean Git checkout. The manifest records the checkout’s HEAD in that mode and the pinned commit for bundled inputs.

The default importer is the checker binary. Pass `--migrator /path/to/other/spock` to isolate importer changes while keeping the checker fixed. Each manifest includes both binary digests, the sTLA+ digest and upstream revision. The runner caps Spock exploration at 200,000 distinct states, address space at 2 GiB per Spock process, the sTLA+ heap at 256 MiB and individual output files at 4 MiB. A timeout or resource limit never certifies a match.

To verify that the snapshot still matches a local sTLA+ commit, run the following from the Spock root. The command compares every test module, configuration and comparison text file with the Git objects at the specified ref. It reports new paths even outside the known fixture directories. Omitting the ref compares with the checkout's committed `HEAD`.

```sh
(cd redteam/stla && python3 -m upstream /path/to/stlaplus origin/main)
```

## Run the core regressions offline

The current archive covers **562 core cases**. It includes 447 successful searches, 110 counterexamples and 5 early safety failures. These are the cases with positive evidence. The full inventory includes invalid inputs, unsupported models and resource-limited runs.

CI rebuilds the Spock translation for each previously verified core case. It runs the checker again and compares the new result with the original sTLA+ log. These tests cover successful searches, complete counterexamples and separately labeled early safety failures. Each case has to keep its own outcome. A new success cannot compensate for a lost counterexample.

```sh
out=$(mktemp -d)
for suite in files cases; do
  python3 redteam/stla/run.py --regressions --suite "$suite" \
    --spock target/release/spock --output "$out/$suite" --seconds 30
done
```

The offline cases run also checks the 122 successful `values.txt` expressions against the original sTLA+ `PrintT` output. A second Spock run stores the emitted expression in a typed field. An intentional violation produces two states that must contain the same expected value. An unexpected failure, missing output or changed fixture layout fails the test.

The [manifest](regressions.json) binds each log to an input ID, the bundled snapshot and the reference executable digest. The runner checks the full selection before choosing its regression subset. Use the live comparison above to discover additional matches. After running both suites into fresh subdirectories named `files` and `cases`, run `python3 redteam/stla/capture.py /path/to/runs /path/to/new-archive`. The capture command refuses an incomplete inventory, offline results, a different input snapshot or a changed previous verdict. Review new matches before copying the two files into `redteam/stla` and rerun the offline tests.

## Coverage

At the pinned revision, `files` runs **790 configurations** across **787 root modules**. Two alternate configurations use `M.tla` and one uses `CrewMC.tla`. The other 11 of the 798 bundled modules are five imported modules, five command-line inputs without configurations and a duplicate of `M.tla` under `d/`. The 428 invocations in `tests/compare/lines/lines.txt` exercise tool options. The archive preserves them as data.

The `cases` suite reconstructs all **1,889 inline fixtures** in `tests/compare/cases` using the format of [Compare.java](https://github.com/vjeux/stlaplus/blob/a610e1d4e7740d89213ead9ecfcbe8edff2cb1c6/tests/compare/Compare.java). Of these, 1,682 specify a single exhaustive check. The runner records why it excludes each of the other 207. These include 129 cases with other tools or JVM options, 54 with multiple commands or fixture edits, 16 with special TLC modes, six with Java overrides and two missing a module or configuration.

Java runtime tests, random generators, JUnit, parser message text, distributed workers and the external TLC and Examples repositories are outside these two manifests.

## Inspect results

`runs.jsonl` stores command exits. `results.jsonl` adds classifications. Each row's `logs` directory contains the tool outputs and any successfully generated model. The run command finishes after recording all inputs. Run `python3 redteam/stla/compare.py /tmp/results-files` to recompute the summary and exit nonzero if any case still needs review.

- A `clean-match` requires successful checks, complete reports, equal distinct and generated counts and equal depth, without unchecked properties, reference warnings, migration diagnostics or translation placeholders.
- A `witness-match` requires the same configured obligation and a typed comparison of every trace state. Temporal failures also require matching graph counts and loop closure. An `early-witness` verifies the reported safety failure while remaining properties are unchecked. Both codes and matching trace lengths alone are insufficient. The runner saves the original module and configuration beside the logs. Inputs rejected by both tools remain under review.
- Investigate `unexpected-success` first. It can indicate an omitted obligation or a dropped evaluation error. Distinguish reference tool failures and counterexamples by reading the original log.
- Count differences warrant an independent check. A view, symmetry reduction or fingerprint collision can affect the reference graph. Never make the Spock result less exact to force agreement.

The totals quantify evidence from these inputs. They do not establish full language equivalence.
