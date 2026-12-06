# Field ablation of trace logs

`fields.py` writes logs at several field levels, runs `spock trace --json` on each, and
records the verdict, the width (`most`: the widest set of candidate states), states generated,
time, and how many log mutants each level rejects. Every row records its walk seed and mutant
seed. **Shortlist only, not plan evidence**: the 5/5 plan's W4 counts frozen implementation
mutants, and these are mutants of logs.

```bash
cargo build --release -p spock-cli
python3 redteam/perf/fields/fields.py --out /tmp/fields.jsonl   # default: under a minute
python3 redteam/perf/fields/fields.py --long --out /tmp/long.jsonl
```

- `paxos`: `spock walk` of `specs/paxos.spock` with `redteam/perf/multilog/paxos_models.spock`,
  written as a log per node (or one log) at each level in `PAXOS_LEVELS`. Mutants are edits of
  the walk drawn from the walk's seed; one counts only if the reference level (one log in walk
  order, every field) rejects it.
- `ewd`: the EWD998 fixture's 51 mutants (`tlc/mutants.py`, seed 998) through variants of
  `specs/ewd998_chan.spock`'s `from_log` that each ignore one field; a mutant counts if TLC
  rejected it (34).

Default: model `three_acceptors_b3`, seeds 1 to 3, 12 mutants a seed, 30 s per run. `--long`:
`five_acceptors`, seeds 1 to 10, 24 mutants a seed, 120 s per run; some levels there stop at
`--max-states` (no verdict). `--model`, `--seeds`, `--mutants`, `--timeout`, `--max-states` and
`--protocol` override either. Runs time out rather than hang; a timeout or an error counts as
"no verdict", never as a kill.

`results/default.jsonl` is the default run of 2026-12-06 (4 vCPU cloud container, release
build at this commit). Widths, generated counts and kills are deterministic for a binary; times
are not. `../multilog/MEASUREMENTS.md` reads its table from it.
