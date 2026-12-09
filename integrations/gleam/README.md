# Gleam: check an observed warehouse run

A local, unpublished example using Gleam's JavaScript target, Node's subprocess
API, and the existing `spock trace` checker. Tested with Gleam **1.19.2**,
Node **26.13.0**, and the frozen Spock **0.13.0** CLI. Dependencies are locked
in `manifest.toml`; no Erlang runtime is needed for this target.

From this directory, with Gleam and Node on PATH:

```sh
export SPOCK_BIN=/absolute/path/to/spock
LEDGER_DROP_CREDIT=0 gleam test   # green: 4 passed
LEDGER_DROP_CREDIT=1 gleam test   # red: reservation_conforms_test fails
LEDGER_DROP_CREDIT=0 gleam test   # green again: repaired cancellation
```

The middle command deliberately exits nonzero: it runs the **same positive
assertion**, not an expected-failure test. It must report status 14, not a compiler,
spawn, or JSON error. The other tests explicitly require a dropped credit to
diverge on line 3, match only 2/3 observations, and not contaminate a repaired
attempt. Missing binaries, timeouts, and malformed reports fail tests.

`src/stock_ledger.gleam` implements reserve/cancel. Each attempt creates a fresh
warehouse and three immutable records: initial state, post-reserve state, and
post-cancel state. All state fields come from `snapshot` after the implementation
operation; the recorder does not compute expected model states.
`DropCredit` injects the missing-credit defect; `ReturnUnit` repairs it.

The spec is an unchanged copy of `examples/stock_ledger.spock`. Every check uses
**conserved**, never the model with an expected invariant failure. `expect`
cannot turn a bad observation into a passing trace. The fixture invokes:

```sh
spock trace spec/stock_ledger.spock - --model conserved --json --max-states 100
```

NDJSON goes to stdin. The thin Node FFI uses `spawnSync` with an argv array,
`shell: false`, a five-second deadline and 64 KiB output limit. Gleam decodes
only the report fields these tests assert, including the status/outcome pair.
This is not RFD0013's proposed runner-neutral library or a second checker.
The frozen CLI **rejects `--no-cache` on trace** (exit 2); trace does not use the
suite cache, so that flag is intentionally omitted.

A finite match checks only these observations. It is not an all-runs,
implementation-correctness, or liveness proof.

## Pinned compiler without a global install

Use the [official Gleam 1.19.2 release][release] in a private cache directory,
then put that directory on PATH. For macOS ARM64 the archive is
`gleam-v1.19.2-aarch64-apple-darwin.tar.gz`, SHA-256:

```text
fa7c6113e162ab1d979f72e7dde3e907b87e4b30c518af178768e577d180324d
```

[release]: https://github.com/gleam-lang/gleam/releases/tag/v1.19.2
