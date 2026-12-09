# Check a Swift run with Spock

A local Swift 6/XCTest example for macOS 13+. No dependencies, published package,
second checker, or runner plugin. `Specs/stock_ledger.spock` is copied unchanged
from `examples/stock_ledger.spock`.

`Warehouse` really mutates its stock. Each test attempt creates its own warehouse
and value recorder. The recorder copies reads of the opening and post-call state;
it does not predict them from the model. The local subprocess helper sends NDJSON
on stdin to `spock trace SPEC - --model conserved --json`, then checks both the
exit status and version-1 JSON outcome. Missing binaries, malformed reports, and
checker errors cannot satisfy the divergence assertion. Per-request temporary
files are removed, and a timed-out child is terminated and reaped.

From the repository root, with an existing CLI (tested with 0.13.0):

```sh
export SPOCK_BIN=/absolute/path/to/spock
/usr/bin/swift test --package-path integrations/swift --enable-xctest --disable-swift-testing

# Intentionally RED: the ordinary positive assertion sees dropped cancel credit.
INJECT_DROPPED_CREDIT=1 /usr/bin/swift test --package-path integrations/swift \
  --enable-xctest --disable-swift-testing \
  --filter StockLedgerTraceTests/testHealthyReserveCancelMatches

# Repair: remove the injection and rerun the first command (GREEN again).
```

The normal suite asserts healthy/repair matches, dropped-credit divergence
(`14/diverges`, line 3), interleaved attempt isolation, and infrastructure errors.
It also checks that the copied `lost_unit` model's `expect` does **not** turn a
trace's conservation violation (`12/invariant`) into success.

CLI finding: this frozen 0.13.0 binary rejects `trace --no-cache` with exit 2 and
no report. Putting `--no-cache` before `trace` selects the bare suite command
instead. Trace does not use the suite cache; omit the unsupported flag. Each
request still points `SPOCK_CACHE_DIR` into its own temporary directory.

A finite match is evidence about that observed run, not an all-runs or liveness
proof. The helper deliberately supports only this small local fixture; it is not
RFD0013's proposed runner-neutral core.
