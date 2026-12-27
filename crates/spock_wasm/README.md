# spock_wasm

[spock](https://github.com/leostera/spock) in wasm, for Cloudflare Workers, Durable
Objects and browsers (RFD0011). It checks a spec, or a trace of a system's run against a
spec, from JavaScript, and returns the report `spock check --json` or `spock trace --json`
prints, by the same code, and if asked, what `spock check` or `spock trace` prints. A check's
report is the actual one: it grades no `expect`, so it has none of the `expected`,
`expectation_matched` and `passed` fields `spock check --json` adds in 0.14.0 (RFD0021).

```js
import { initSync, check, prove } from "./pkg/spock.js";
import wasm from "./pkg/spock_wasm_bg.wasm";

initSync({ module: wasm });
const report = check(source, { model: "small", maxDistinct: 200_000 });
const bounded = check(source, { model: "small", symbolic: true, depth: 6 });
const proof = prove(source, { model: "small" });
```

- **`check(source, options)`:** checks a model of `source`, a `.spock` file's text.
  `options`: `path`, the spec's path in the report (`spec.spock` unless given), `model`,
  which a spec with one model needn't name, `files` (`{ [path]: text }` for `use`d modules),
  `maxDistinct`, `maxGenerated`, `maxMemoryBytes` (e.g. `96 * 1024 * 1024` in a 128 MB
  Worker), and `text`.
- **`check(source, { symbolic: true, depth })`** checks every legal prefix through
  `depth` transitions using the built-in SMT solver. The default is ten transitions.
  Zero checks initial states. The explicit checker's state and memory limits do
  not apply, and passing one here produces an error report.
- **`prove(source, options)`** attempts an inductive safety proof, checking for
  contradictory assumptions. Inspect `outcome.kind`, `failures` and `unchecked`.
  Both SMT modes accept `path`, `model`, `files` and `text`, and allow constants
  to stay abstract. They run synchronously on one thread with no disk cache,
  external solver, or wall-clock timeout. Use a dedicated worker that the host
  can terminate when enforcing a time budget. Reports omit CLI suite grading
  and optional counterexample reachability triage.
- **`format(source)`:** returns the same comment-preserving source as `spock fmt`,
  without loading imports, selecting a model or exploring states. Invalid syntax throws
  a `SpockError`, so an editor can leave an incomplete buffer untouched.
- **`trace(source, trace, options)`:** checks `trace`, JSON lines as `spock trace` reads
  them, against a model of `source` (RFD0008). `options`: `path`, `tracePath`
  (`trace.jsonl` unless given), `model`, `files`, `maxStates`, `maxHidden` and `text`.
- **`TraceSession`:** incremental trace checker for Cloudflare Durable Objects and
  long-lived workers: `TraceSession.open(source, options)` (default `maxStates = 10_000`),
  `session.push(event)`, `session.behavior()`, `session.matched()`, `session.reset()`, and
  `session.frontier()` / `TraceSession.reopen(source, snapshot, options)` to persist the
  candidate frontier across isolate eviction without replaying the entire trace.

With `text: true`, the report also has a `text`: what `spock check` or `spock trace` prints
for it, without color, as errors with their source and behaviors with each step's changes.
JSON gives tuples, sets and sequences all as arrays, and maps as arrays of pairs, so only
the text tells `{r1 -> Working}` from `[(r1, Working)]`. A report's `seconds` is what the
host's `performance.now()` measured around the check. Browsers and node advance that clock
while code runs; Workers don't, so there `seconds` is 0.

Both throw a `SpockError` for arguments they can't read: options that aren't JSON of
those fields, or, to the bindings, an argument that isn't a string. Use them from
`spock.js`, which replaces the module's instance after a call that stops any other way: at
a trap, or when V8 runs out of its own stack, a `RangeError`, as a call made with little
of it left does.
Such a call leaves the instance's memory as it was in the middle of the call, so an
instance kept after it could fail, or answer wrong (RFD0011). The bindings in
`spock_wasm.js` take and give JSON text, and replace nothing themselves: after a call that
stopped, they refuse each call until wasm-bindgen has made a new instance, which it does as
a refused call ends, unless V8's stack runs out first. The front end limits nesting to 512
levels, a level costing in wasm what it takes of the stack of a WebKit Worker, which has the
least, so the same specs check in every browser and Worker: calls nest 35 deep, sets in
sets and quantifiers in quantifiers 54 or 55, parentheses 99, and flat `||` chains take
about 490 terms.
Deeper is an error its report gives. Where an engine's stack runs out anyway, `spock.js`
throws a `RangeError` that says so, with the engine's error as its `cause`.

A Worker can't make code at run time, so the engine runs the compiled code with the VM's
loop, on one thread. On five of RFD0004's models, one run each in node, a check takes 1.4 to
1.7 times as long as natively on the loop, and 2.7 to 4.0 times as long as on machine code:
3.3 s for MCLamportMutex's 724,274 states. A Worker has 128 MB of memory. A check of a few
states takes about 10 MiB, 8 of it the stack, and past 100,000 states a state takes 100 to
1,000 bytes, so checks of more than a few hundred thousand states need a smaller model or
`maxDistinct`. `maxDistinct` doesn't bound a liveness check's product, though (RFD0011).
The module's memory stops at 2 GiB, less than a browser's tab can hold: a check that needs
more throws an error that says so, a `RangeError` from `spock.js`, and the next call gets a
new instance.

Specs that `use` other files run in wasm when those modules are supplied via `options.files`
(`{ [path]: text }`). `redteam/wasm/parity.py` and `workerd/test/reports.test.mjs` pass each
spec's `use`d files and compare the module's reports with the native build's on every model
in `specs/`.

For SMT parity, build the package and run the oracle with Node on the path.
Add `--smt --smt-wasm crates/spock_wasm/pkg` to the usual `spock_oracle`
invocation. It compares native and wasm proof outcomes and obligation counts,
then compares symbolic outcomes at the same depth, including violation names
and trace lengths. A mismatch fails the run.

## Distribution

The [distribution decision](https://github.com/leostera/spock/issues/30) is to
keep this package unpublished on npm and crates.io. The playground builds it
from the matching Spock tag. For a Worker or a browser application, build the
same tag as your CLI and copy the generated `pkg/` directory as a unit.
The JavaScript loader, declarations and wasm binary are versioned together.

## Building

`./build.sh` builds the module, its bindings and `spock.js` into `pkg/`. It needs the
`wasm32-unknown-unknown` target and the wasm-bindgen CLI at the version in `Cargo.lock`.
`node --test js` then runs the tests of `spock.js` and the bindings, each file in a process
of its own.

`workerd/` runs the module in workerd, the runtime of Workers, through wrangler's test
harness. After `npm install` there, `npm test` checks every model in `specs/` in a Worker,
and traces of their counterexamples, against the native build (`target/release/spock`, or
`SPOCK`). It also tests a Durable Object that checks each of its steps against its spec
before it keeps it, and the most deeply nested specs the module takes.
