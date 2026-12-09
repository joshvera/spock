# Check an observed run with pytest

Local plugin, no published package or second checker. `Warehouse` is real Python; tests read its post-states after `reserve` and `cancel`. `stock_ledger.spock` is copied unchanged from `examples/stock_ledger.spock`. Model `conserved` accepts the healthy run, rejects the injected dropped-credit cancel (exit **14**, line 3), and accepts the repaired implementation on a fresh attempt.

## Run

From this directory, with `SPOCK_BIN` pointing at a `spock` binary from the same checkout:

```sh
python3 -m venv .venv
.venv/bin/pip install -r requirements.txt
SPOCK_BIN=/absolute/path/to/spock .venv/bin/pytest -v test_stock_ledger.py
SPOCK_BIN=/absolute/path/to/spock .venv/bin/pytest -v demo_failure.py
```

`demo_failure.py` is opt-in and is meant to fail. Each `attempt()` owns and snapshots its observations, then seals at check time.

## CLI contract

Invocation is `spock trace SPEC - --model NAME --json`. Stdin is NDJSON: first `{"state":...}`, then `{"action":...,"args":[],"state":...}`.

`spock trace` rejects `--no-cache` with exit 2 and no JSON. That is usage, not a model verdict. Trace does not use the suite cache. The helper checks version-1 JSON, the selected model, counters, and exit/kind pairing (0/matches, 12/invariant, 13/step_property, 14/diverges, 16/coverage, 150/error).

A finite match is not an all-runs, branch-coverage, or liveness proof. `expect` never makes a bad observation pass.
