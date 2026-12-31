# sTLA+ external model inventory

[models.tsv](models.tsv) preserves the **628 model selections** returned by sTLA+'s [Compare.java](https://github.com/vjeux/stlaplus/blob/a610e1d4e7740d89213ead9ecfcbe8edff2cb1c6/tests/compare/Compare.java). It records paths relative to each source repository and the options passed to the Java tool. Each row identifies an input. Verdicts and witness checks require a separate run.

| Suite | Configurations | Root modules | Upstream selection |
| --- | ---: | ---: | --- |
| [TLC test-model](https://github.com/tlaplus/tlaplus/tree/7c00e6c4f31e587b17fdd8a9a619ddd150d2bd6e/tlatools/org.lamport.tlatools/test-model) | 434 | 434 | `Compare.modules("tlc", ...)` pairs a configuration with its same-name module |
| [Examples](https://github.com/tlaplus/Examples/tree/59fd4c8af32d7e4d6787a5547a8955a0e0aa893e/specifications) | 194 | 166 | `Compare.examples(...)` reads manifests and skips symbolic configurations |

Of the 194 Examples, three use `-simulate` and three use `-generate`. Keep these six separate from exhaustive verdicts. Two selections enable action composition with a JVM option. For 27 nested models, copy the directory named by `root` and run from the directory containing `module` inside that copy. Copying just the working directory loses sibling inputs.

## Verify offline

Use Python 3.11 or later, a JDK with `javac` and `java` on PATH, and three trusted local Git checkouts. The program reads the selector directly from the specified sTLA+ commit and compiles it into a temporary directory. It checks the TLC and Examples revisions and requires clean input directories. Only the selectors run. No model checker or network fetch is needed.

| Repository | Required revision | License |
| --- | --- | --- |
| vjeux/stlaplus | `a610e1d4e7740d89213ead9ecfcbe8edff2cb1c6` | [MIT](https://github.com/vjeux/stlaplus/blob/a610e1d4e7740d89213ead9ecfcbe8edff2cb1c6/LICENSE) |
| tlaplus/tlaplus | `7c00e6c4f31e587b17fdd8a9a619ddd150d2bd6e` | [MIT](https://github.com/tlaplus/tlaplus/blob/7c00e6c4f31e587b17fdd8a9a619ddd150d2bd6e/LICENSE) |
| tlaplus/Examples | `59fd4c8af32d7e4d6787a5547a8955a0e0aa893e` | [MIT](https://github.com/tlaplus/Examples/blob/59fd4c8af32d7e4d6787a5547a8955a0e0aa893e/LICENSE.md) |

From the Spock root, run the following commands with local paths.

```sh
python3 -m unittest discover -s redteam/stla
python3 redteam/stla/external/inventory.py \
  --stla /path/to/stlaplus --tlaplus /path/to/tlaplus --examples /path/to/Examples \
  --export /tmp/new-external-inventory
```

The first command checks the stored inventory without any external inputs. The second compares every ID, module, configuration, root directory, option, command argument and row position with a fresh selection. It fails on any difference, including an altered mode with unchanged model counts.

The optional `--export` writes `test-model.tlc.tsv` and `Examples.tsv` to a new local directory after verification. These headerless tables use the six columns case ID, copy root, working directory, Java main class, JVM options and arguments. They include absolute paths for use on the machine that generated them. The checked-in inventory contains repository-relative metadata only. External source files and Java classes stay in the user's checkouts or temporary directory.

## Run the external checks

The runner verifies the full inventory before every run. It accepts local inputs only. Use Linux with `pidfd_open`, `prlimit`, Bubblewrap (`bwrap`) and user namespaces enabled, in addition to the offline verification requirements above. Supply trusted Spock and native sTLA+ executables and a dependency directory containing both of the following inputs.

- `community/modules.jar` with SHA-256 `60d010f11a2711cd9848d52add7cee0493e235e6b67f00b078c594626cf48eb8`
- A [TLAPM checkout](https://github.com/tlaplus/tlapm/tree/b02ff33d8259c8925ffceb8f7b5a16f73043ce7d/library) at `tlapm/` with a clean `library/` at commit `b02ff33d8259c8925ffceb8f7b5a16f73043ce7d`

Keep the output and temporary directories outside the input trees. Use a new output directory for each run. This command selects a small smoke test.

```sh
python3 redteam/stla/external/run.py \
  --stla /path/to/stlaplus --tlaplus /path/to/tlaplus --examples /path/to/Examples \
  --deps /path/to/deps --spock /path/to/spock --reference /path/to/stla \
  --output /tmp/spock-external-smoke --jobs 2 \
  --id tlc_test-model_AssignmentNext.cfg --id ex_DieHard_DieHard.cfg
```

Remove both `--id` arguments for all 628 rows. The default is one configuration at a time. Each checker uses one worker. The three simulations and three generators produce `excluded-simulate` and `excluded-generate` rows without invoking either checker. Each of the remaining 622 configurations gets a reference run even when migration fails. The runner accepts only the pinned argument forms and the action composition switch. It adds `-noTE` to suppress creation of the trace exploration spec. The counterexample itself stays in the reference log.

Each migration and checker invocation has its own filesystem and network namespace. Migration sees the input root read-only. The reference works from a temporary copy of that root, including sibling files. The exact Spock check sees only the generated `probe.spock` as model input and ignores cached results and expected outcomes. The stable model name `probe` lets the [industry comparator](../industry/compare.py) check reports and witness targets. This does not exercise the CLI's default naming behavior.

| Stage | Wall limit | Address space | Additional limit |
| --- | ---: | ---: | --- |
| Migration | 6 s | 2 GiB | |
| Spock check | 8 s | 2 GiB | 1 GiB search |
| sTLA+ | 10 s | 4 GiB | 768 MiB heap |

Each process also has a CPU limit two seconds above its wall limit, a 32 MiB stack limit, a 16 MiB per-file cap and no core dumps. Exit 124 indicates a timeout. These limits can leave large models unresolved.

Spock looks for modules beside the current source. When it reports a missing module, the runner retries migration in a private copy with the corresponding TLA+ source from the pinned TLAPM library or Community Modules archive. A local module always takes precedence. Each retry preserves the diagnostic in a separate log, and the result lists the supplied files under `libraries`. Java overrides can behave differently from the TLA+ definitions. Such disagreements still need review.

### Reading the output

- `run.json` records the selected count, input pins, binary hashes, concurrency and wall limits. Compare the number of lines in `results.jsonl` with `count` to detect interrupted runs. Rows arrive in completion order. Use `id` to join them to the inventory.
- Each executed row names its log directory in `logs`. It holds `migrate.log`, `stla.log`, and, after successful migration, `probe.spock` and `check.log`. The row records each stage's exit code and elapsed nanoseconds. Treat these single-run durations as diagnostics.
- Only `clean-match` indicates two complete, warning-free searches with the same positive depth, distinct states and generated states. A `witness-match` or `early-witness` confirms a particular counterexample. It leaves other paths or deferred obligations open.
- Import failures, warnings, mismatches, unchecked properties, resource limits and unverified witnesses remain visible for review. A completed runner process alone says nothing about parity. For example, `unexpected-success` means Spock returned success while the reference exited with an error. Inspect both logs to determine why.
