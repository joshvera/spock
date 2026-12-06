# Several logs: what a partial-order reduction could save

The `multilog_stats` bench (crates/spock_engine/bench/multilog_stats.rs) counts the search over (state, cut) pairs for several logs (RFD0008
slice 3) and bounds what an ideal partial-order reduction could save: at each cut, if some ready
head commutes with every other ready head (checked by stepping both orders), a second breadth
first pass takes only that head. `bound` is pairs over the reduced pass's pairs. No real
reduction does better than that pass, and most do worse.

It used to be `spock trace --stats`; it moved to a bench so a one-off measurement isn't
interface (5/5 plan, Phase 4).

Decision rule: if the bound is under 2x, or breadth first already runs in under 1 s, drop POR.

## Results (2026-12-05, release build, Apple silicon)

| Case | Logs | Breadth first | Cuts / pairs | Bound | Depth first |
|---|---|---|---|---|---|
| EWD998 with vector clocks | 5 nodes | 0.29 s | 27,649 / 28,448 | 43.10x | 0.03 s, 654 cuts |
| EWD998 without clocks | 5 nodes | 0.76 s | 68,599 / 72,609 | 6.97x | 0.12 s |
| Paxos, 3 acceptors | 4 | 0.02 s | 452 / 2,954 | 5.80x | 0.01 s |
| Paxos, 3 acceptors, message ids | 4 | | 317 / 2,323 | 3.34x | |
| Paxos, 4 acceptors | 5 | 0.09 s | 1,774 / 20,313 | 12.61x | |
| Paxos, 4 acceptors, message ids | 5 | | 1,020 / 13,875 | 6.93x | |
| Paxos, 5 acceptors | 6 | 0.54 s | 1,742 / 77,655 | 5.67x | 0.01 s |
| Paxos, 5 acceptors, message ids | 6 | 0.44 s | 1,144 / 65,523 | 6.09x | |
| Paxos, 5 acceptors, ballots to 6, ids | 6 | 50.1 s | 2,584 / 3,201,077 (widest cut 465,565) | 4.55x | 0.057 s, 95 cuts / 1,785 pairs |
| Paxos, 5 acceptors, ballots to 6 | 6 | stops at 1M states after 39.4 s | not measured (stopped after 30 min) | | 0.13 s, 714 cuts / 7,555 pairs |
| Two-log inbox (scratch spec) | 2 | trivial | 5 cuts | 1.00x | |

The bound clears 2x everywhere but the inbox, so the rule turns on time: every case runs in
under 1 s but the two stress runs. Their cost is how many states an args-only line leaves open
(a cut 465,565 states wide), not interleaving. A reduction that took the stress case's 4.55x
would still leave it at about 11 s, while depth first answers in 0.06 to 0.13 s. So the measured
case for POR in F0002 is weak: drop it, and make the states per cut narrower (clocks, message
ids, lines that see more of the state) before reaching for it.

The depth-first column predates the reference semantics (RFD0008, Dec 6): a model with
invariants, as the Paxos ones are, is now searched through depth first too, for breadth
first's verdict. Paxos with 5 acceptors then takes 1.24 s depth first (1.13 s breadth first;
it was 0.01 s), with the same 1,009,905 successors generated. EWD998's `trace` model checks
no invariant, so it still stops at the first match (0.06 s).

## Rejecting logs (2026-12-06, release build, 4 vCPU cloud container)

Every row above matches. A log that no order matches is the worst case: no search can stop
early, so depth first visits every pair breadth first does. Each row below is a row above with
one impossible line near the end: EWD998 with node 1's last `Recv` of a payload logged twice,
Paxos with the leader's last `phase2a` logged twice. Times are `spock trace`'s.

| Case | Breadth first | Depth first | Cuts / pairs | Bound |
|---|---|---|---|---|
| EWD998 with vector clocks | 0.53 s | 0.69 s | 27,480 / 28,279 | 46.44x |
| EWD998 without clocks | 1.15 s | 1.25 s | 54,998 / 57,504 | 12.99x |
| Paxos, 5 acceptors | 1.01 s | 1.15 s | 1,743 / 78,171 (widest 9,380) | 5.55x |
| Paxos, 5 acceptors, ballots to 6, ids | 103-110 s | 112 s | not measured (widest 465,565) | not measured |
| Same run, lines that show the ballot (`seen`) | 0.06-0.09 s | 0.06-0.09 s | not measured (widest 87) | not measured |

The two Paxos rows are `b6.sh` (2026-12-06, same box), on the logs checked in under
`paxos_b6/`. Depth first keeps every (state, position) it visits, 3,226,325 on the `ids` row,
so it needs `--max-states` above the default million; `b6.sh --depth-first` passes 4,000,000.
Cuts, pairs and the bound are not measured for these two rows: the `multilog_stats` bench
reads each `sends` id as sent once, and the rejecting log repeats one.

Until 2026-12-06 these rows read 14.3 s, widest 72,046, and 0.04 s, widest 52. That log came
from `paxos_logs.py` iterating Python sets, so it depended on the interpreter's hash seed:
another seed gave a different, harder log for the same arguments. `paxos_logs.py` now iterates
in sorted order, and its seed-7 log is the one above. It is about 6.5 times wider than the old
one; 72,046 belonged to one hash order. (The old log, kept outside the repo, still gives
72,046, in 16.7 s, on this build.)

What changes: depth first is no faster than breadth first on a rejecting log (it generates
the same 51,469,935 states on the `ids` row as breadth first). By the decision rule above, the
`ids` row is the one case for a reduction: over 1 s. Its cost is the width of a cut (465,565
states), as in the matching rows, where the bound measured on the slow Paxos row was 4.55x. So
POR stays out of RFD0008 as a plan, and narrower cuts (lines that see more of the state)
attack the width it comes from.

The last row checks that: the same run, with each acceptor's line also showing the ballot it
moved to (`max_bal[a]` for `phase1b`, `max_vbal[a]` for `phase2b`; `paxos_logs.py ... ids
seen`). The widest cut goes from 465,565 states to 87 and the rejecting check from over 100 s
to under 0.1 s. A log line that says a little more of the state is the fix for width, and it
costs no new engine code. `MEASUREMENTS.md` has the same comparison for the other fields.

Reproduce the Paxos rows with `b6.sh` (below). It fails if `paxos_logs.py` no longer writes
the checked-in logs, builds the rejecting logs from them with `reject_log.py` (the leader's
last `phase2a` logged twice; the runs take `--at-least-once`, since the copy repeats the
line's `sends` id), and fails if a verdict changes. For the EWD998 rows, append node 1's last
payload `Recv` again by hand and run `run.sh` on the directory.

## Reproducing

```bash
cargo build --release -p spock-cli
cargo build --release -p spock_engine --example multilog_stats
M=redteam/perf/multilog
python3 $M/ewd_logs.py /tmp/ewd5            # add noclock for the second row
$M/run.sh specs/ewd998_chan.spock trace /tmp/ewd5
d=$(mktemp -d); cp specs/paxos.spock specs/voting.spock specs/consensus.spock $d
cat $M/paxos_models.spock >> $d/paxos.spock
python3 $M/paxos_logs.py 5 3 1 $d/p5        # N_ACCEPTORS MAX_BALLOT SEED OUTDIR [ids] [seen]
$M/run.sh $d/paxos.spock five_acceptors $d/p5
$M/b6.sh                                     # the ballots-to-6 rows; --depth-first, --spock PATH
```

The Paxos rows used seed 1 with `MAX_BALLOT` 3 (models `three_acceptors_b3`, `four_acceptors`
and `five_acceptors`), and seed 7 with `MAX_BALLOT` 6 (`five_acceptors_b6`). The rows of
2026-12-05 predate sorted iteration. Rerun with it, seed 1 with five acceptors still gives
widest 9,380 and 1,009,905 states generated, as the rows above say, and the checked-in b6 `ids`
log's widest cut when matched is 465,565, the figure in the matching table (104-106 s on the
4 vCPU box, against 50.1 s on Apple silicon).
