# What each log field did, measured

Measurements, not rules for users: what removing or adding one field of a log line did to
`spock trace`'s width (the widest set of candidate states, `most` in `--json`) and to the
mutants it rejected, on these specs and logs. Text for users belongs in RFD0008's "What a line
may say", which waits for the Phase 7 rewrite.

The mutants are edits of the logs (a line logged twice, dropped, swapped, a value changed), not
of an implementation. They can shortlist, nothing more: the 5/5 plan's W4 counts only frozen
implementation mutants. Two protocols here, one of them (EWD998) checked through a mapper.

Sources, all reproducible from this repo:

- **Paxos**: `redteam/perf/fields/fields.py` default run (three acceptors, `MAX_BALLOT` 3,
  `spock walk` seeds 1 to 3, 12 mutants drawn per seed, 11 rejected by the reference level),
  rows in `redteam/perf/fields/results/default.jsonl`. Width is per seed, seeds 1, 2, 3.
- **Paxos b6**: `b6.sh` (five acceptors, ballots to 6, seed 7; README "Rejecting logs").
- **EWD998**: `fields.py --protocol ewd`: the fixture's 51 log mutants (34 that TLC rejects)
  through `from_log` variants that each ignore one field.

## Fields

"Fork" marks a feature of this fork, not in Leo's RFDs: several `--log`s with `sends`/`receives`
ids and `--at-least-once` are RFD0008 slice 3, which this fork wrote; refused-input lines and
`--strict` are RFD0016 as extended by F0001. A line's `action`, `args` and `state` are Leo's
RFD0008, which says "Naming actions and arguments keeps it to about one state a line".

| Field | Read by | Width without it (or with it, for +) | Rejections lost without it |
|---|---|---|---|
| Acceptor's ballot after the step, as state (`max_bal[a]` on phase1b, `max_vbal[a]` on phase2b) | the line's `state` (RFD0008) | + : 279/157/71 to 10/8/13 (Paxos); b6: 465,565 to 87, 103-110 s to under 0.1 s | none lost; adding it took kills from 5/11 to 11/11 (the base log misses phase1b lines logged twice, a changed phase1b ballot, a dropped phase1a, a swap) |
| Acceptor's value after phase2b, as state (`max_val[a]`) | the line's `state` (RFD0008) | + : no change (279/157/71) | + : none gained (5/11) |
| Leader's ballot arg (phase1a, phase2a) | the line's `args` (RFD0008) | 1,264/844/816 (from 279/157/71) | 4 of 5: kills 5/11 to 1/11, among them the README's duplicated phase2a, accepted in all three seeds |
| phase2a's value arg | the line's `args` (RFD0008) | 438/192/152 | none (5/11) |
| Acceptor arg (a log per acceptor whose lines don't name it) | the line's `args` (RFD0008); the log's name is not read as an arg | 5,184/5,184/36,983 | none (5/11) |
| Action names and args (lines with state only) | the line's `action` and `args` (RFD0008) | 1,318/1,398/13,595, against 10/8/13 for the same state with names | 10 of 11: 1/11, against 11/11 with names (the +ballot-state level) |
| `sends`/`receives` ids across logs | `--log` ordering, `--at-least-once` (fork, slice 3) | 279/157/189 without, 279/157/71 with: a change in one seed of three | none on these mutants (5/11 both). A receive no log sends is a warning and orders nothing, so a dropped phase1a stays accepted with ids |
| One log in true order instead of a log per node | `spock trace TRACE` (Leo) vs `--log` (fork) | 16/12/16 | none: 6/11 against 5/11 for per-node logs |
| Vector `clock`s across logs (EWD998, 5 logs) | `--log` `clock` (fork, slice 3) | README: 27,649 cuts and 0.29 s with clocks, 68,599 cuts and 0.76 s without | not measured |
| EWD998 Send payload's receiver `rcv` | the model's `from_log` mapper (RFD0008 slice 2) | 5 to 42 | 4 of 34 (every "rcv of line N" mutant on a send) |
| EWD998 Recv payload's receiver `rcv` | `from_log` | 5 (no change) | 2 of 34 |
| EWD998 token `q` and `color` on Recv | `from_log` | 5 (no change) | 10 of 34 (all `q` and `color` mutants); `q` alone: 5 |
| EWD998 token sender `snd` on Send | `from_log` | 5 (no change) | none |
| EWD998 Deactivate's `node` | `from_log` | 5 to 24 | 6 of 34 (every "deactivate node" mutant) |
| Refused-input lines (`{"refused": true, ..}`) | `--strict` (fork, RFD0016/F0001) | not measured: judged after the search, so they don't change width | not measured |

## What the numbers show

- Width and detection are separate. The EWD998 token's `q` and `color` change no width at all
  and carry 10 of the 34 rejections; the Paxos acceptor arg multiplies width 18 to 520 times
  and carries none of these.
- A field can carry rejections, not only width. Without the leader's ballot, a phase2a logged
  twice is accepted: the line with no ballot matches another ballot's phase2a.
- The field that narrowed most is a state field naming what a choice inside the action decided
  (`phase1b`'s `any b in self.phase1a`). It is also the one that turned the most misses into
  rejections.
- Ids order lines across logs; they check no content. On these logs they moved width in one
  seed of three and changed no verdict.
