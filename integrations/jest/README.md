# Jest trace helper

A private, unpublished helper. A Jest test records a real implementation's post-states and checks that one finite run with the `spock trace` CLI. It is not a second checker, and it does not implement the runner-neutral core in RFD0013. `vitest-spock` is left untouched.

```sh
npm ci --ignore-scripts
export SPOCK_BIN=/path/to/spock
export SPOCK_CACHE_DIR=/path/to/cache
export JEST_CACHE_DIR=/path/to/jest-cache
npm test
npm run test:divergence   # intentionally red (Jest exit 1, CLI exit 14)
npm run test:show         # green + red, verifies the red reason
```

`npm test` is the green conformance suite: a healthy reserve/cancel matches `examples/stock_ledger.spock` model `conserved`, an injected dropped-credit cancel diverges, and the repaired implementation matches again. Two attempts each get their own recorder. `npm run test:divergence` asserts conformance of the dropped-credit run and must fail.

Use `await assertConforms(observeReserveCancel(new StockLedger(2)), options)` in the test body; do not put recording/checking in shared hooks. `options` provides `executable`, `spec`, `model`, and a 2-second subprocess deadline (shorter than Jest's default timeout). Use real timers. This small helper buffers a bounded trace, runs one child per check, and only returns after its stdio closes. It has no downloads, skip policy, global collector, matcher, or verdict cache.

The command is `spock trace SPEC - --model NAME --json --max-states 100`. On the frozen 0.13.0 CLI, `trace` rejects `--no-cache` (clap exit 2). Putting `--no-cache` before the subcommand is the default test command, not a trace check. Trace does not consult the suite cache. A match exits 0. Divergence exits 14, an invariant 12, a step property 13, coverage 16, and a source, trace, or checker error 150. A model's `expect` does not turn a bad observation into a pass. A finite match is not an all-runs or liveness proof.

Do not publish this directory to npm.
