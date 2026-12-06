# RFD0019 worked example

`bank.spock` is a store of two account balances, each operation one atomic step. Each
directory is one run of a two-lane driver: `a.jsonl` and `b.jsonl` are the lanes, `last.jsonl`
the barrier log. The lane lines carry what each operation's response showed (`bal[A]`), and
clocks as RFD0019 writes them. The barrier line is an unnamed line here, since the
stutter-only line is proposed, not built.

| Run | What happened | `spock trace` (fa0c0b1) |
|---|---|---|
| `ok` | correct store; `a` deposits 2, `b` deposits 1 while it is in flight, then `a` transfers 1 | exit 0, "in the order a:2 b:2 a:3 last:2" |
| `lost` | deposit reads and writes without the lock; `b` overwrote `a`'s 2 with 1 | exit 14 at `b` line 2: "the spec's State::deposit(A, 1) gives bal[A] = 3, and the line says bal[A] = 1" |
| `late` | correct store, true order `b` then `a`, but lane `b` read `a`'s count after issuing | exit 14 at `a` line 2: a wrong edge fails a correct run |
| `early` | the same run with `b`'s clock read before issuing | exit 0, "in the order b:2 a:2 last:2" |
| `absorb` | deposit(A, 2) also adds 1 to B, which its response doesn't show | exit 0: the unnamed barrier line matched an unlogged `deposit(B, 1)`, a false pass |

Reproduce:

```sh
cargo build --release --bin spock
for d in ok lost late early absorb; do
  target/release/spock trace docs/rfds/rfd0019-example/bank.spock --model two_accounts \
    --log a=docs/rfds/rfd0019-example/$d/a.jsonl --log b=docs/rfds/rfd0019-example/$d/b.jsonl \
    --log last=docs/rfds/rfd0019-example/$d/last.jsonl
  echo "$d: exit $?"
done
```
