# F0004 worked example

`bank.spock` is a store of two account balances, each operation one atomic step. Each
directory is one run of a two-lane driver: `a.jsonl` and `b.jsonl` are the lanes, `last.jsonl`
the barrier log. The lane lines carry what each operation's response showed (`bal[A]`), and
clocks as F0004 writes them. The barrier line is an unnamed line here, since the
stutter-only line is not on trunk (it is on the prototype branch, where
`crates/spock/tests/rfd0019.rs` runs `absorb` with one and it fails, exit 14).

| Run | What happened | `spock trace` (fa0c0b1) |
|---|---|---|
| `ok` | correct store; `a` deposits 2, `b` deposits 1 while it is in flight, then `a` transfers 1 | exit 0, "in the order a:2 b:2 a:3 last:2" |
| `lost` | deposit reads and writes without the lock; `b` overwrote `a`'s 2 with 1 | exit 14 at `b` line 2: "the spec's State::deposit(A, 1) gives bal[A] = 3, and the line says bal[A] = 1" |
| `late` | correct store, true order `b` then `a`, but lane `b` read `a`'s count after issuing | exit 14 at `a` line 2: a wrong edge fails a correct run |
| `early` | the same run with `b`'s clock read before issuing | exit 0, "in the order b:2 a:2 last:2" |
| `taken` | `ok`'s lanes, then two barrier probes the store took, each a step with the full state (a full run probes every input); `run.json` and `trace.json` beside it | exit 0, "in the order a:2 b:2 a:3 last:2 last:3 last:4" |
| `probe/one-order.jsonl` | the order `ok` matched, as one trace, then two refused barrier probes, checked with `--strict --max-inconclusive 2` (what `--strict` after the barrier judges on the prototype branch) | exit 14: `transfer(B, A, 2)` passes; `deposit(A, 1)` fails, "enabled in 1 of 1 state the run could be in" |
| `absorb` | deposit(A, 2) also adds 1 to B, which its response doesn't show | exit 0: the unnamed barrier line matched an unlogged `deposit(B, 1)`, a false pass |

Reproduce:

```sh
cargo build --release --bin spock
for d in ok lost late early taken absorb; do
  target/release/spock trace docs/rfds/f0004-example/bank.spock --model two_accounts \
    --log a=docs/rfds/f0004-example/$d/a.jsonl --log b=docs/rfds/f0004-example/$d/b.jsonl \
    --log last=docs/rfds/f0004-example/$d/last.jsonl
  echo "$d: exit $?"
done
target/release/spock trace docs/rfds/f0004-example/bank.spock --model two_accounts \
  docs/rfds/f0004-example/probe/one-order.jsonl --strict --max-inconclusive 2
```
