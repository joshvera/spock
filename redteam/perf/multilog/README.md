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
case for POR in RFD0017 is weak: drop it, and make the states per cut narrower (clocks, message
ids, lines that see more of the state) before reaching for it.

The depth-first column predates the reference semantics (RFD0008, Dec 6): a model with
invariants, as the Paxos ones are, is now searched through depth first too, for breadth
first's verdict. Paxos with 5 acceptors then takes 1.24 s depth first (1.13 s breadth first;
it was 0.01 s), with the same 1,009,905 successors generated. EWD998's `trace` model checks
no invariant, so it still stops at the first match (0.06 s).

## Reproducing

```bash
cargo build --release -p spock-cli
cargo build --release -p spock_engine --example multilog_stats
M=redteam/perf/multilog
python3 $M/ewd_logs.py /tmp/ewd5            # add noclock for the second row
$M/run.sh specs/ewd998_chan.spock trace /tmp/ewd5
d=$(mktemp -d); cp specs/paxos.spock specs/voting.spock specs/consensus.spock $d
cat $M/paxos_models.spock >> $d/paxos.spock
python3 $M/paxos_logs.py 5 3 1 $d/p5        # N_ACCEPTORS MAX_BALLOT SEED OUTDIR [ids]
$M/run.sh $d/paxos.spock five_acceptors $d/p5
```

The Paxos rows used seed 1 with `MAX_BALLOT` 3 (models `three_acceptors_b3`, `four_acceptors`
and `five_acceptors`), and seed 7 with `MAX_BALLOT` 6 (`five_acceptors_b6`).
