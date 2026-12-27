# spock-trace

Zero-dependency TypeScript/Node core bridging JavaScript & TypeScript tests to [`spock trace`](https://github.com/leostera/spock) conformance checking. Works with `node:test`, Bun, Jest (via `jest-spock`), Vitest, or standalone scripts.

- **Zero-annotation production code**: capture state transitions from Node's built-in `node:diagnostics_channel` (e.g. `undici`, `http`, custom channels), `EventEmitter` / Yjs `ObservableV2` / `EventTarget`, structured loggers (Pino, slog, `console`), or structural OpenTelemetry `SpanProcessor` — with automatic sanitization of non-JSON runtime values and `AsyncLocalStorage` isolation for concurrent tests.
- **Strict coverage by default**: `requireAllActions: true`, `requireAllFields: true`, and `maxStutters: 0` are enabled automatically. Opt out with `{ partial: true }`, `{ fields: false }` (action-only mode), or `{ init: { ... } }` pre-seeding.
- **Rich multi-line diagnostics**: reports `why:` field diffs, `trace:` state history, and coverage `hint:` guidance.

## Install

```sh
npm install --save-dev spock-trace spock-cli
```

Binary resolution order: `options.spockBin` → `SPOCK_BIN` → vendored `spock-cli` → `spock` on `PATH`.

## Usage

### 1. With `node:diagnostics_channel` (zero Spock import in prod code)

```ts
import { expectConforms } from "spock-trace";

await expectConforms("spec/stock_ledger.spock", "conserved", { channel: "stock_ledger:transitions" }, () => {
  const ledger = new StockLedger(2);
  ledger.reserve();
  ledger.cancel();
});
```

Or map multiple existing library channels (e.g. `undici:request:*` / `undici:client:*`):

```ts
await expectConforms("spec/http_pool.spock", "keepalive", {
  init: snap(),
  channels: {
    "undici:request:create": () => ({ action: "request_create", state: snap() }),
    "undici:client:connected": () => ({ action: "connected", state: snap() }),
    "undici:request:headers": () => ({ action: "request_headers", state: snap() }),
  },
}, async () => {
  await pool.request({ path: "/", method: "GET" });
});
```

### 2. With `EventEmitter`, Yjs `ObservableV2`, or `EventTarget`

```ts
await expectConforms("spec/rooms.spock", "room_lifecycle", { init: snap() }, (rec) => {
  rec.observeEmitter(adapter, {
    "create-room": () => ({ action: "create_room", state: snap() }),
    "join-room": () => ({ action: "join_room", state: snap() }),
    "leave-room": () => ({ action: "leave_room", state: snap() }),
    "delete-room": () => ({ action: "delete_room", state: snap() }),
  });
  adapter.addAll("sock-1", new Set(["lobby"]));
  adapter.del("sock-1", "lobby");
});
```

### 3. With a structured logger or explicit recorder

```ts
await expectConforms("spec/stock_ledger.spock", "conserved", (rec) => {
  rec.init({ free: 2, held: 0 });
  rec.step("reserve", { free: 1, held: 1 });
  rec.step("cancel", { free: 2, held: 0 });
});
```

### Recording large floats

Use `f64` on a finite float observation when its magnitude reaches 2^53. JavaScript
treats those numbers as unsafe integers. Unwrapped observations still go through
the integer safety check. The marker persists in `trace.lines()` and emits a JSON
number with a decimal point or exponent in `trace.toNdjson()`.

```ts
import { createRecorder, createTrace, f64 } from "spock-trace";

const trace = createTrace({ sample: f64(2 ** 53) });
const recorder = createRecorder({ init: { sample: f64(Number.MAX_VALUE) } });
```

### Options

- `partial: true` — relax strict coverage defaults for intentional partial scenarios
- `fields: false` — action-only mode (emits `{}` states and disables `requireAllFields`)
- `init: { ... }` — pre-seed initial state for systems that only emit transition events
- `channel` / `channels` — auto-subscribe to `node:diagnostics_channel` with `AsyncLocalStorage` isolation
- `coverage` — attach a suite-wide `createCoverageTracker()`

## Deterministic Simulation Testing (`spock-trace/dst`)

For `spock test` (`mode = dst; runtime = wasm;`) running inside SpiderMonkey WASI P2 (`spock-dst-wasm`) or any Web-Standard HTTP control-plane host, import from `spock-trace/dst` (zero Node dependencies):

```ts
import { DstCtl, DstEmitter, DstRng, Spy, createBarrier, createSpy, runDst } from "spock-trace/dst";

runDst(async ({ ctl, rng, emit, steps }) => {
  await ctl.httpMock({ prefix: "https://api.example/v1", status: 200, json: { ok: true } });
  await ctl.faultsChaos("medium", ["http"]);
  await ctl.timeAdvanceMs(60_000); // warps Date.now(), performance.now(), and setTimeout()

  const spy = createSpy((x: number) => x + 1).sequence([Spy.throwError(new Error("flaky")), Spy.callThrough()]);
  const barrier = createBarrier();

  emit.init({ count: 0 });
  for (let i = 0; i < steps; i++) {
    emit.step("Model::tick", [rng.int(4)], { count: i + 1 });
  }
});
```

Exports: `DstCtl`, `DstCtlError`, `DST_CTL_URL`, `DstRng`, `DstEmitter`, `createSpy`, `Spy`, `createBarrier`, `flushMicrotasks`, `runDst`.

## Example

See [`examples/stock_ledger`](examples/stock_ledger/) for a standalone runnable example with both passing and intentionally failing tests:

```sh
cd examples/stock_ledger
npm install --package-lock=false --no-audit --no-fund
npm test
npm run test:failing
```
