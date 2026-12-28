# Four CPU workloads across seven model checkers

The homepage and the first group on [/benchmarks](https://spock.leostera.dev/benchmarks#checkers)
use the same four workloads. Run one of them from the repository root with Python 3 and
Spock 0.21.0 on your PATH.

```sh
python3 bench/featured/run.py ewd426_7
python3 bench/featured/run.py all
```

The runner appends the model in [cases.json](cases.json) to the matching spec. Running the
base file alone can select a different size. Each successful result includes all wall times,
the generated count and the distinct count. The runner checks the verdict and both counts
on every launch. The chart only ranks completed, comparable results.

| Key | What the checker verifies | Distinct states |
| --- | --- | ---: |
| two_phase_9 | No two participants reach conflicting decisions in two-phase commit | 10,340,352 |
| tcommit_14 | The same consistency rule for abstract transaction commit | 4,799,352 |
| readers_writers_4 | At most one writer, and no readers during a write | 2,192,020 |
| ewd426_7 | Seven nodes eventually stabilize under weak fairness of Next | 823,543 |

For TwoPhase, the TLA+ input includes the same consistency invariant used by the other
ports. The original type check alone would miss conflicting decisions. The Quint port
of TokenRing uses the inclusive range `0.to(6)` and seven counter values. It checks the
same counter pattern as `UniqueToken` in TLA+ and includes weak fairness. The standalone
[TCommit port](tcommit_14.qnt) models the abstract protocol separately from TwoPhase.

## Reproduce the comparison

We used the Linux x86-64 releases of [Spock 0.21.0](https://github.com/leostera/spock/releases/tag/v0.21.0),
[sTLA+ 1.12.0](https://github.com/vjeux/stlaplus/releases/tag/v1.12.0),
[warpspec 0.4.0](https://github.com/praveenperera/warpspec/releases/tag/v0.4.0),
[manyan 0.37.6](https://github.com/soasme/manyan/releases/tag/v0.37.6),
[everystate 0.4.14](https://github.com/mattzcarey/everystate/releases/tag/v0.4.14),
[TLC 1.8.0](https://github.com/tlaplus/tlaplus/releases/tag/v1.8.0) with OpenJDK 27.0.1.1,
and `@informalsystems/quint@0.35.1` with Node 26.13.1 and its TLC backend.
The TLC jar reported revision `52a6ba2`. Quint uses its own bundled tools, including
Apalache 0.62.4. Install these tools on PATH and set the three paths below to the
corresponding local files or checkouts.

```sh
export TLA_EXAMPLES=/path/to/Examples
export QUINT_REPO=/path/to/quint
export TLC_JAR=/path/to/tla2tools.jar

python3 bench/featured/run.py two_phase_9 --tool sTLA+
taskset -c 2-13 python3 bench/featured/run.py all --tool all
```

Use [tlaplus/Examples at edebd2a](https://github.com/tlaplus/Examples/tree/edebd2a47f09eb49e8c5a2fe6ea02259bed252f2)
and [quint-co/quint at c61f2fe](https://github.com/quint-co/quint/tree/c61f2fe6b42eec930d917571e38c8efed1e55250).
Let Quint finish installing its backend before timing. Omit `taskset` on hosts without
that CPU layout.

## Reading the times

On December 28, 2026 we pinned each checker to the same 12 physical cores on a shared
AMD Threadripper 2990WX, with 12 workers, CPU only. The clock runs from process launch
to exit, including startup, compilation and checking. It excludes preparing input files
and downloading tools. Each run starts a new process. Spock uses `--no-cache`.
We measured the median of three runs when the first finished in under 15 seconds and
kept one run for longer checks. The timeout is 120 seconds per launch.
These are observations on one host. Small differences can change between runs, and
matching counts alone cannot establish that two implementations are equivalent.

The older Metal and arena results use their own machines, releases and test configurations.
