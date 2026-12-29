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
