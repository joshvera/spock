# jest-spock

Thin Jest matcher and lifecycle adapter for [`spock trace`](https://github.com/leostera/spock) conformance checking, powered by [`spock-trace`](../spock-trace/).

- **Custom matcher**: `await expect(traceOrRecorder).toConformTo(spec, { model })`
- **Scoped test helpers**: `spockTest(...)` and `expectConforms(...)` with automatic hook cleanup
- **Zero-annotation hooks**: `node:diagnostics_channel`, `EventEmitter` / `ObservableV2` / `EventTarget`, structured logger, `console`, and OTel `SpanProcessor`
- **Strict coverage by default**: `requireAllActions: true`, `requireAllFields: true`, `maxStutters: 0` (opt out with `{ partial: true }` or `{ fields: false }`)

## Install

```sh
npm install --save-dev jest-spock spock-cli
```

Register the matcher in `jest.config.cjs`:

```js
module.exports = {
  setupFilesAfterEnv: ["jest-spock/setup"],
};
```

## Usage

```js
const { spockTest, createRecorder } = require("jest-spock");

spockTest(
  "stock ledger conforms via diagnostics_channel",
  "spec/stock_ledger.spock",
  { model: "conserved", channel: "stock_ledger:transitions" },
  () => {
    const ledger = new StockLedger(2);
    ledger.reserve();
    ledger.cancel();
  },
);

test("conforms via EventEmitter + matcher", async () => {
  const ledger = new StockLedger(2);
  const rec = createRecorder({ init: ledger.snapshot() });
  rec.observeEmitter(ledger, ["reserve", "cancel"]);
  ledger.reserve();
  ledger.cancel();
  rec.close();

  await expect(rec).toConformTo("spec/stock_ledger.spock", { model: "conserved" });
});
```

## Deterministic Simulation Testing (`jest-spock/dst`)

All DST primitives from `spock-trace/dst` (`DstCtl`, `DstRng`, `DstEmitter`, `createSpy`, `Spy`, `createBarrier`, `flushMicrotasks`, `runDst`) are re-exported from both `jest-spock` and `jest-spock/dst`:

```js
const { DstCtl, DstRng, DstEmitter, createSpy, createBarrier } = require("jest-spock/dst");
```

## Example

See [`examples/stock_ledger`](examples/stock_ledger/) for a standalone Jest example with passing and intentionally failing tests:

```sh
cd examples/stock_ledger
npm install --package-lock=false --no-audit --no-fund
npm test
npm run test:failing
```
