# xctest-spock (SwiftPM)

Swift 6 Package Manager library bridging XCTest, Swift Testing, and `apple/swift-log` to [`spock trace`](https://github.com/leostera/spock).

- **One-line XCTest checks with `addTeardownBlock`**: `let rec = spockExpect("spec/stock_ledger.spock", model: "conserved")` checks automatically when the test finishes (skips if the test already failed).
- **Zero Spock import in production code**: pass `rec.logger(label:)` (`SpockLogging`) to `apple/swift-log`-instrumented code (100% parallel-test safe without touching `LoggingSystem.bootstrap`), or record directly with thread/async-safe `rec.recordInit` / `rec.step` / `SpockTrace.withRecorder`.
- **Strict coverage by default**: `requireAllActions = true`, `requireAllFields = true`, and `maxStutters = 0` are enabled automatically (opt out with `partial: true` or `fields: false`).

## Products

- **`SpockTrace`** — zero-dependency core (`Trace`, `SpockRecorder`, `ExpectOptions`, `SpockTrace.withRecorder` sync/async + `@TaskLocal`, `CoverageTracker`, `SpockDriver`/`SpockDrive` for `spock test` `mode = drive`, rich `why:`/`trace:`/`hint:` diagnostics). Usable directly with Swift Testing (`@Test`).
- **`XCTestSpock`** — XCTest adapter (`XCTestCase.spockExpect`, `XCTAssertConformsToSpec`, `XCTAssertSpockCoverage`; re-exports `SpockTrace`).
- **`SpockLogging`** — `apple/swift-log` `LogHandler` bridge (`SpockLogHandler`, `rec.logger(label:)`, custom `SpockLogMapper` for prose logs, auto-sanitizing non-JSON values).

Requires the `spock` CLI on `PATH`, via `SPOCK_BIN`, or `spockBin:`.

## Usage

### 1. With `apple/swift-log` (zero Spock import in prod code)

```swift
import SpockLogging
import XCTest
import XCTestSpock

final class StockLedgerTests: XCTestCase {
    func testLedgerConforms() {
        let rec = spockExpect("spec/stock_ledger.spock", model: "conserved")

        var ledger = StockLedger(initialFree: 2, logger: rec.logger(label: "ledger"))
        ledger.reserve()
        ledger.cancel()
    }
}
```

### 2. With pure state machines / channel hooks (e.g. `swift-cluster-membership`, `swift-nio`)

```swift
let rec = spockExpect(
    "specs/swim_member.spock",
    model: "lifecycle",
    initialState: PeerSnapshot(status: "Absent", incarnation: 0)
)
rec.step("join", state: PeerSnapshot(status: "Alive", incarnation: 0))
rec.step("suspect", state: PeerSnapshot(status: "Suspect", incarnation: 0))
```

### 3. With Swift Testing (`@Test`) or `async/await`

```swift
try await SpockTrace.withRecorder(spec: "spec/stock_ledger.spock", model: "conserved") { rec in
    var ledger = StockLedger(initialFree: 2, logger: rec.logger(label: "ledger"))
    ledger.reserve()
    ledger.cancel()
}
```

### 4. Model-driven testing (`spock test` with `mode = drive`)

Implement `SpockDriver` (or use the closure overload `SpockDrive.run(reset:step:)`) in a small executable target; `SpockDrive` handles JSON stdio framing, `reset`/`step`/`quit`, `faults`, and `State::` action prefix stripping automatically:

```swift
import SpockTrace

struct LedgerDriver: SpockDriver {
    var ledger = StockLedger(stock: 2)

    mutating func reset(_ ctx: DriveResetContext) -> StockLedger.Snapshot {
        ledger = StockLedger(stock: 2)
        return ledger.snapshot
    }

    mutating func step(_ action: String, args: [JSONValue]) throws -> StockLedger.Snapshot {
        switch action {
        case "reserve": ledger.reserve()
        case "cancel": ledger.cancel()
        default: throw SpockDriveError("unknown action: \(action)")
        }
        return ledger.snapshot
    }
}

var driver = LedgerDriver()
SpockDrive.run(&driver)
```

### Options

- `partial: true` — relax strict coverage defaults for partial scenarios
- `fields: false` — action-only mode (emits `{}` states and disables `requireAllFields`)
- `initialState:` — pre-seed initial state for systems without an `init` event
- `coerceScalarStrings: true` — coerce string-interpolated `swift-log` scalars (`"1"`, `"true"`) to JSON numbers/booleans
- `mapper:` — translate prose `swift-log` records from unmodified libraries into `SpockLogEvent`
- `coverage:` — accumulate suite-wide coverage in a `CoverageTracker`
- `daemon: true` / `false` (`socket:`) — opt into or out of `spock daemon` warm JIT caching (`--daemon` / `--no-daemon`)

## Example

See [`examples/stock_ledger`](examples/stock_ledger/) for a standalone runnable SwiftPM package with both passing and intentionally failing tests:

```sh
cd examples/stock_ledger
swift test --enable-xctest --disable-swift-testing
SPOCK_FAILING_EXAMPLES=1 swift test --enable-xctest --disable-swift-testing --filter FailingExamplesTests
```
