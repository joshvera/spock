# Elixir / ExUnit: check an observed warehouse run

This dependency-free example uses Elixir 1.18+ (built-in `JSON`), ExUnit, a
POSIX shell, and the existing `spock trace` CLI. Tested with Elixir 1.20.0,
OTP 29, and Spock 0.13.0. Nothing is published to Hex.

`StockLedger` is a real Agent-backed two-unit warehouse. Tests synchronously
reserve and cancel, reading each post-state with `StockLedger.snapshot/1`.
A fresh Agent and immutable observation list belong to each attempt, including
the repaired run. Snapshots are observations, not values predicted by the model.
The spec is an unchanged copy of `examples/stock_ledger.spock`.

## Run

From this directory, with a trusted Spock executable:

```sh
export PATH=/opt/homebrew/bin:$PATH
export SPOCK_BIN=/absolute/path/to/spock
mix test
sh scripts/verify.sh
```

No dependency install is needed. The script checks the suite and runs the **same
positive ExUnit test** three times. Expected runner exits are **0 → 2 → 0**:
healthy, injected dropped-credit cancellation, repaired. The middle run must
report `diverges` at line 3, matched 2/3, CLI exit 14. The script itself exits 0
only when the complete loop succeeds.

To see the failing test directly (this command should exit 2):

```sh
E2E_DROP_CREDIT=1 mix test test/cancellation_test.exs
```

Each check uses:

```sh
spock trace spec/stock_ledger.spock - --model conserved --json --max-states 100
```

NDJSON on stdin begins with `{"state": ...}`; later records include
`{"action": ..., "args": [], "state": ...}`. BEAM ports cannot half-close stdin,
so a fixed shell shim redirects a private per-attempt NDJSON file to stdin and
execs Spock. Paths are positional arguments, never interpolated shell code.
The helper drains stdout to EOF and exit, checks version/model/counters and the
exit/outcome pair, uses a 3-second deadline, and cleans up its scratch directory.
It is a small test recipe, not RFD0013's proposed runner-neutral library.

**CLI finding:** this frozen 0.13.0 binary rejects `trace --no-cache` with exit 2
and no JSON. Putting `--no-cache` before `trace` misparses it as a suite path.
The working invocation above omits it: trace does not use the suite cache.
Exit 2, missing binaries, malformed reports and checker errors never count as
negative conformance evidence. Native report pairs are 0/matches, 12/invariant,
13/step_property, 14/diverges, 16/coverage, and 150/error.

All implementation conformance tests select `conserved`. One separate contract
test uses `lost_unit` to verify that its `expect` does not turn an actual
invariant failure into a trace pass. A matching finite run is not an all-runs
proof, induction proof, or liveness proof.
