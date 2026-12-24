# RFD0013 - Test runner integrations

- Feature Name: `test-runner-integrations`
- Status: Draft
- Start Date: 2026-12-04

## Summary

Check an implementation's observed run against its Spock model from an ordinary TypeScript test. Put recording, report decoding, and assertion policy in a runner-neutral core. Make `node:test`, Bun, Jest, and Vitest first-class by giving each a documented, typed way to await the same assertion and by testing the integrations against the same fixtures. Keep model discovery and execution in `spock check --json`, a separate CI step from the application tests that use `spock trace`. Do not add another checker, a global collector, or a package release as part of this proposal.

## Two different CI questions

On main, [RFD0021](RFD0021-unified-suites-and-proof-progress.md) unifies `check`, `prove` and bare `spock` (which runs `spock check` with the same arguments; `spock test` is removed): recursive `.spock` discovery under `./spec`, explicit files/directories, exact `--model`, substring `--filter`, one total worker budget and typed `expect` grading. Explicit files may contain multiple models. Full reports retain expected counterexamples; quiet changes only presentation. Check/prove JSON remains actual-report JSONL with additive assessment fields; there is no aggregate suite document. Check/prove default exits are 0/matched, 1/unexpected, 15/incomplete, 150/error; `--ignore-expect` selects actual-outcome exits for debugging/oracles. Missing/empty selections exit 150 with no fallback to `.` or `./specs`. Discovered library-only files are skipped; generated/dot directories and directory symlinks are not traversed. Published 0.13.0 retains the older separate command behavior.

1. **Does the model suite behave as expected?** `spock check --json examples/stock_ledger.spock` discovers and runs the models in that file. `conserved` should pass its model check; `lost_unit` should violate the invariant named in its `expect`. Both are passing model tests if their expectations are met. The same command accepts directories, recursively discovers `.spock` files, and offers a substring `--filter` on `FILE MODEL`. This is **not** a list-only API. The [command](../../crates/spock/src/suite/report.rs) prints one JSON line per selected model in discovery order after checks finish: its actual report (`spec`, `model`, `outcome`, counters and optional proof counts) with `expected`, `expectation_matched` and `passed`. Use `passed`, not a regex on `outcome`. Exit 0 means every case matched; 1 an unexpected answer; 15 unknown or incomplete work; 150 an error, including file read or parse errors reported as cases. A root discovery failure or no tasks exits 150 before emitting any line. Concrete models are checked; eligible abstract cases go through proof, not through a TypeScript runner. The summary is not a per-property capability inventory. Use it for CI reporting, not to register runner tests asynchronously or rerun discovery for each application test.
2. **Did this execution conform?** `spock trace examples/stock_ledger.spock - --model conserved --json` checks one finite trace from stdin. It does not honor `expect` as a way to turn trace rejection into success. For example, `{"state":{"free":2,"held":0}}` followed by `{"action":"reserve","state":{"free":1,"held":1}}` can match `conserved`. A later `cancel` observation of `{"free":1,"held":0}` must fail the assertion; the model returns the unit. The values should come from reading the implementation at the observation point, not from computing the model's expected values in the test.

A match says that some model behavior explains the observations, with the safety checks of [RFD0008](RFD0008-trace-validation.md). Omitted fields are not evidence; hidden steps and unnamed stutters have the existing trace semantics. A match is not proof that the implementation always conforms, that all branches were exercised, or that liveness holds. [RFD0012](RFD0012-branching-and-bounded-properties.md) asks questions about other paths or unsupported history/probability models; `trace::Session::open_here` [currently refuses](../../crates/spock_engine/src/trace.rs) branching (including bounded branching), past, and random cases rather than approximating them.

## Guide

For executable **current-CLI** examples, run the [Node and Bun recipe](../../examples/README.md#check-an-implementation-from-typescript). It uses the existing subprocess contract. The [installed-consumer tests](../../npm/e2e/README.md) also install packages in clean projects and run Vitest, Bun and Node through a correct implementation, a fault, and a repair. Neither implements the strict helper below.

These are **proposed** calls. Relative imports below stand for workspace source or a local test harness; they are not new published package names. A small warehouse test could share this fixture across runners (the app's synchronous `snapshot()` returns its observed state):

```ts
// warehouse-trace.ts
import { createTrace, createTraceClient } from './spock-core.js';
import { createSubprocessTransport } from './spock-subprocess.js';
import { newWarehouse } from './warehouse.js';

const client = createTraceClient(createSubprocessTransport({ executable: '/path/to/spock' }));
const spec = { kind: 'file', path: 'examples/stock_ledger.spock', model: 'conserved' } as const;

export async function assertReservation(signal?: AbortSignal) {
  const warehouse = newWarehouse(2);
  const trace = createTrace(warehouse.snapshot());
  warehouse.reserve();
  trace.step('reserve', [], warehouse.snapshot());
  await client.assertTrace(trace, spec, { signal, requireActions: ['reserve'] });
}
```

```ts
// warehouse.node.test.ts (Node runs emitted JS or uses the project's TS setup)
import { test } from 'node:test';
import { assertReservation } from './warehouse-trace.js';
test('reservation conforms', t => assertReservation(t.signal));
```

```ts
// warehouse.bun.test.ts (Bun runs TS)
import { test } from 'bun:test';
import { assertReservation } from './warehouse-trace.js';
test('reservation conforms', () => assertReservation());
```

```ts
// warehouse.jest.test.ts (Jest uses the project's TS transform or emitted JS)
import { test } from '@jest/globals';
import { assertReservation } from './warehouse-trace.js';
test('reservation conforms', () => assertReservation());
```

```ts
// warehouse.vitest.test.ts
import { test } from 'vitest';
import { assertReservation } from './warehouse-trace.js';
test('reservation conforms', () => assertReservation());
```

The examples are alternatives, not files to let all four runners discover in one project. Select the corresponding file in each runner's config or invocation. Throwing a typed `TraceAssertionError` or returning a rejecting Promise is the first-class assertion API; no `expect` plugins are required. To test for a known bad transition, await `client.checkTrace(...)` and assert its discriminant is `diverges` (and optionally its line), not just that the promise rejected. A missing binary or a malformed report must not satisfy a negative conformance test.

For a local wasm test, the same warehouse fixture can replace the transport and spec reference. The worker entry is supplied by the local harness and initializes the existing wasm wrapper; this is a proposed host API, not an existing wasm export:

```ts
import { createWasmWorkerTransport } from './spock-wasm-worker.js';

const client = createTraceClient(createWasmWorkerTransport({
  workerUrl: new URL('./trace-worker.js', import.meta.url),
}));
// `source` is the checked-in stock_ledger.spock file's text, loaded by the test harness.
await client.assertTrace(trace, { kind: 'source', source, model: 'conserved' }, { timeoutMs: 2_000 });
```

## Reference

### Current code and ownership

[`vitest-spock`](../../npm/vitest-spock/README.md) already has a recorder, coverage helper, human formatter, and async `expect(trace).toConformTo(spec, options)`. The [matcher module](../../npm/vitest-spock/src/matcher.ts) imports Vitest and finds the transport through a `globalThis` symbol. The [Node setup/plugin](../../npm/vitest-spock/src/node/plugin.ts) registers the matcher and transport; the [Node runner](../../npm/vitest-spock/src/node/runner.ts) already spawns `spock trace`, but sends an assembled string, buffers both outputs, and principally checks that `outcome.kind` is a string. The [Cloudflare setup and service binding](../../npm/vitest-spock/src/cloudflare/setup.ts) bridge to a [host subprocess](../../npm/vitest-spock/src/cloudflare/binding.ts), not wasm; its named trace buckets are not a per-attempt isolation guarantee. [Auto capture](../../npm/vitest-spock/src/auto.ts) uses one mutable active console capture, so it is not the basis for concurrent tests. `onMissingBinary: 'skip'` in the current positive matcher can look like a pass.

Extract the neutral pieces inside the workspace first; keep the engine and wire report authoritative in Rust. The core must import neither `vitest` nor `node:*`, not even transitively, and must not look up transports, patch globals, or infer a current test. Runtime-specific code owns transport creation; adapters own only assertion presentation and optional lifecycle wiring. Keep existing Vitest entry points as a compatibility facade, not the template for new APIs. Do not silently change legacy skip or console behavior in an extraction; document it as legacy, and migrate examples to the explicit API. Avoid expanding the Cloudflare binding surface in this slice.

### Input and attempt ownership

A **trace** is one ordered sequence of observations of one run. A **check request** selects that trace and one model. A **test attempt** owns its recorder and request; a transport may be shared only if its mutable work is separately scoped to each request. No test names, suite titles, ambient async context, or runner worker IDs are routing keys.

- `createTrace(initialState)` records an initial observation; `step(action, args, state)` or `push(line)` appends one event. Snapshot values when appended, not when checked; close/seal on first check. Reject invalid data at the boundary rather than letting `JSON.stringify` silently omit it. Use plain own enumerable data, dense arrays and JSON primitives; reject `undefined`, functions, symbol keys/values, accessors, non-plain objects, cycles, non-finite numbers, and unsafe integral JS numbers. Encode wide fixed-width values using Spock's tagged decimal strings; use raw NDJSON for exact wide plain `Int` literals rather than rounding them through JS. Omission is explicit; `null` is not a generic wildcard in state (`Option` uses it for `None`; unknown arguments follow the trace schema). The [parser](../../crates/spock_types/src/trace.rs) still decides whether an observation fits the model's types.
- Accept a recorder, a raw NDJSON string, or an `AsyncIterable<TraceLine>` of complete records. For raw text preserve bytes/line numbering (including leading blank lines); do not parse and re-serialize it to derive diagnostics. For streamed records assign the line at encoding and write one UTF-8 JSON value plus newline per record. Order is producer order; independent logs without a known order are not merged. A zero-event input is `input-error`, not a passing or skipped check. An initial-state-only run is valid but cannot exercise `reserve`.
- The normal lifecycle is `record → seal → check → dispose`; a streamed input transfers a single iterator to a single check. Await producers before sealing, stop and join them even on application failure, and then release the recorder and any per-attempt resources in `finally`. A managed producer must cooperate with cancellation; call iterator `return()` on cancellation/error and stop pulling. A late emit into a sealed recorder fails and cannot affect another attempt. The helper cannot detect arbitrary detached work that never calls it, or retroactively fail an already completed test. If capture, producer shutdown, or the test body fails before a complete trace exists, preserve the application failure; don't report a passing check of the prefix. Keep cleanup failures secondary if the body has already failed.
- Allocate on each callback invocation, including retries, repeats, watch reruns and subtests. Don't cache verdicts, carry coverage over from a failed attempt, or suppress runner retry behavior. Two concurrent callbacks must each observe only their own application state and events; the library cannot isolate an app's own shared DB or globals. Start with local per-attempt coverage only. Optional fixtures can own cleanup, but correctness does not depend on a suite-global hook or knowing a runner's retry index.

### First-class runner surfaces

The profiles below are **candidates for acceptance**, not supported-version claims. The initial matrix can pin one Node 22.x release, one Bun release, Jest 30 with its Node environment, and Vitest 4.1 on Node; no claim about all current docs applying to older versions. All examples must be type-checkable in their respective projects; test-file discovery, JS/TS transformation, mocks, retries and reporter formatting remain runner responsibilities.

| Runner | Upstream seams and limitations | Integration choice |
| --- | --- | --- |
| `node:test` | [Node 22 test API](https://nodejs.org/docs/latest-v22.x/api/test.html#class-testcontext): the returned Promise controls the result, `t.signal` can signal abortion, `t.after(fn)` is scoped to the current test, and `t.test()` subtests must be joined. Process isolation is per file when enabled, not per attempt. | Await the plain helper; pass `t.signal` for cancellation, and optionally register resource cleanup with `t.after`. No custom assert registration, same-run retry hook, or custom Node reporter required. |
| Bun | [Bun test](https://bun.com/docs/test) defaults to a shared process, with concurrent tests opt-in. [Writing tests](https://bun.com/docs/test/writing-tests#retries-and-repeats) documents `retry` / `repeats` and timeout-driven child cleanup; [lifecycle hooks](https://bun.com/docs/test/lifecycle#ontestfinished) warn that the named `onTestFinished` hook is not for concurrent tests. Do not assume newer Vitest-compatibility APIs on all Bun versions. | The same helper and explicit body ownership; never rely on preload for test capture. Try Node-compatible `node:child_process.spawn` first on the pinned Bun; if semantics differ, add a thin Bun host transport or withhold native profile. [`Bun.spawn`](https://bun.com/docs/runtime/child-process) has `stdin: 'pipe'` (`FileSink`), explicit piped stdout/stderr (`ReadableStream`s), and `proc.exited`; those are not Node stream/close APIs. |
| Jest | [`@jest/globals`, async tests and experimental `test.concurrent`](https://jestjs.io/docs/api#testconcurrentname-fn-timeout); [`jest.retryTimes`](https://jestjs.io/docs/jest-object#jestretrytimesnumretries-options) in circus can rerun after the other tests. In [circus v30.2.0 `getEachHooksForTest`](https://github.com/jestjs/jest/blob/v30.2.0/packages/jest-circus/src/utils.ts), concurrent tests bypass each-hooks. | Await the helper in the test body, not `afterEach`. No per-test `AbortSignal` assumed from Jest. If matcher sugar is added later, [`setupFilesAfterEnv`](https://jestjs.io/docs/configuration#setupfilesafterenv-array) is the registration seam and [Jest's `expect` source](https://github.com/jestjs/jest/blob/v30.2.0/packages/expect/src/index.ts) supports Promise results from custom matchers. Typed declarations for `@jest/globals` and a compatibility decision for global `@types/jest` would be separate work. |
| Vitest | [`expect.extend`](https://vitest.dev/api/expect.html#expect-extend) plus Vitest module augmentation for matcher types. For concurrent tests, [use context-bound `onTestFinished`](https://vitest.dev/api/hooks.html#ontestfinished) for cleanup and context `expect` for assertion accounting; [`retry` and `repeats`](https://vitest.dev/api/#retry) rerun the body. | Keep current setup paths and the existing async matcher facade. Recommend the explicit helper for new concurrent/retried code; don't extend console capture to other runners or present it as concurrency-safe. |

If matcher sugar is added, delegate to one assertion policy; a transport error, missing check or coverage failure cannot become evidence under `.not`. Do not add negation to the strict v1 helper. Vitest's legacy matcher behavior is not the strict API's contract. Treat runner skips, todos and expected-failure modes as runner policies, not signals that Spock ran. Deno, Playwright (runner or browser page), Jest jsdom, distributed logs, and custom runner reporters are non-goals for the first acceptance matrix.

### Transports: stream bytes, not verdicts

**Subprocess.** Spawn the trusted configured executable directly using an argv array and `shell: false`: `spock trace <absolute-spec-path> - --model <name> --json` (omit `--model` if unset; forward `--max-states` when set). Resolve relative specs against an explicit project root, defaulting to cwd. No auto-download, no shell expansion, no path or binary selection from trace data. `-` is stdin for the trace, not for the spec. Pipe records with backpressure, honoring `write() === false` and `drain` or an equivalent pipeline; end stdin exactly once at the source's EOF. Read stdout and stderr concurrently. Parse one JSON document only after output drains. On Node, [`close` follows exit or spawn error and closes stdio](https://nodejs.org/api/child_process.html#event-close); an `exit` event or `child.killed` alone does not establish cleanup. [Node documents finite pipe capacity and abort support](https://nodejs.org/api/child_process.html#child_processspawncommand-args-options).

Handle child and stdin errors (including early `EPIPE`), end/destroy streams as appropriate, stop the source, remove listeners and timers, and reap the child before reporting completion. If a legitimate status-150 report identifies spec load failure before stdin can drain, preserve that diagnostic over the incidental `EPIPE`; an early exit can never be a success before all input is sent. On timeout or abort, terminate the direct child, escalate where needed and await close; cleanup failure is an infrastructure error, not a verdict. Do not assume a runner timeout will notify the transport or reap it. Use a real transport deadline shorter than the runner's timeout (and verify fake timers cannot freeze it, or require real timers for these tests). Propagate a caller signal where available. No process-tree ownership promise for arbitrary executable wrappers.

This is streaming **to the native process**, not incremental checking: [`spock trace`](../../crates/spock/src/trace.rs) currently `read_to_string`s stdin, then parses and validates, and prints one final report with a potentially large behavior. Bound bytes/lines before sending, bound each output while draining, and cap concurrent requests per transport instance. Proposed starting limits for review, not measured: 1 MiB input, 10,000 records, 4 MiB stdout, 64 KiB stderr, 2 in-flight checks in a FIFO (bounded to 16 waiting; excess gets a typed limit error). Count UTF-8 bytes; cap one record before writing it. Deadline covers queue wait, source read and engine work; cleanup has its own short grace period. Treat budget exhaustion as failure. These limits do not bound engine RSS or aggregate across runner workers; `maxStates` bounds candidates, not CPU, total history or memory. Size runner parallelism separately; no throughput target or persistent process yet.

**Wasm.** The current [JS wrapper/types](../../crates/spock_wasm/js/spock.d.ts) accept `trace(source, ndjson, { path, tracePath, model, maxStates, text })` after wasm initialization and return a parsed report synchronously; there is no process exit status, no public incremental JS session, and no CLI file lookup or `use` support for other files (see [RFD0011](RFD0011-wasm-and-workers.md)). Supply source text explicitly via `{ kind: 'source', source, path?, model? }`; `path` is a diagnostic label. Use the same NDJSON encoding and report schema as for native. Validate the wrapper's parsed object at the worker boundary; do not expose rounded integer payloads from `JSON.parse` as exact values. For stream input the adapter buffers up to the input cap before the call. A synchronous call in the test's own realm cannot see an abort or be interrupted mid-call; do **not** offer it with a promised hard deadline. Propose one disposable, local worker per check where available, with the deadline enforced outside the worker: terminate on abort, timeout, or fatal exception; do not reuse that worker or its instance. Keep the wrapper's [trap recovery](../../crates/spock_wasm/js/spock.js) rather than calling raw bindings. The wasm call itself may allocate the full report before host checks its size; the output cap is not wasm memory isolation. For hosts without a killable worker (e.g. a direct workerd binding call) either use an explicitly opted-in synchronous profile with no hard deadline in a later slice, or report the capability unavailable; don't silently fall back. Initial wasm acceptance can be a local Node worker case, not a promise of browser or Cloudflare runner support. Engine `Session::push` is not a transport protocol; incremental/checkpointed checking belongs elsewhere.

### Typed reports and unchecked work

Proposed `createTraceClient(transport)` returns `checkTrace(input, spec, options): Promise<TraceResult>` and `assertTrace(input, spec, options): Promise<TraceMatch>`. `checkTrace` returns typed outcomes for operational failures as well as verdicts. `assertTrace` returns only `matches` and otherwise throws `TraceAssertionError` with a stable `code` and the structured `result`. For JS caller mistakes not represented in the result (e.g. exceptions in application code before invoking the client), normal JS exceptions still apply. The public discriminants below are distinct from raw CLI outcome strings:

| `TraceResult.kind` | Meaning / source |
| --- | --- |
| `matches` | Complete eligible trace matched; requested coverage and unchecked policy pass. |
| `diverges`, `invariant`, `step-property` | Semantic failures. Preserve the engine's 1-based line, property name when present, and bounded behavior/misses for diagnostics. Do not infer `diverges` from a generic failure. |
| `coverage` | A matching trace did not meet an explicit gate; list failed gates. Coverage of actions is from **one matching witness**, including its hidden or inferred actions. Observed fields are from input, not inferred state. Neither measures graph coverage or proves the implementation emitted a hidden action. |
| `unchecked` | Match, but the list of unexamined model properties is unknown or contains a name not explicitly allowed. Preserve the matching report and the policy problem. This is not runner skip or a failed property. |
| `input-error`, `checker-error` | Capture or serialization is invalid; or Spock refused/errored (spec/trace diagnostic, unsupported fragment, engine limit or evaluation error). Preserve a structured location if provided. The v1 `error` wire tag does not discriminate all those causes: don't infer a finer type by parsing English. |
| `unavailable`, `transport-error`, `protocol-error`, `limit`, `timeout`, `cancelled` | No executable or capability; process/pipe/wasm/worker/cleanup fault; invalid JSON, schema/version or contradictory exit status; adapter budget exceeded; deadline; caller abort. None is model evidence. No positive skip policy. |

The decoder accepts a version-1 [trace report](../../crates/spock_report/src/json.rs) only after checking the known discriminant, required fields, nested shape where consumed, counters and bounds. Leave unused additive fields forward-compatible. Validate against the existing native exit-status and JSON `outcome.kind` pairs: `0/matches`, `12/invariant`, `13/step_property` (also used for lowered property checks), `14/diverges`, `16/coverage`, `150/error`, and `20/error` when, and only when, `outcome.cause` is `budget` (a run past `--max-states`). Status 16 means a trace matched but failed an explicit CLI coverage gate; the JSON outcome carries `errors`. A signalled child or abort without a completed check cannot yield a verdict. For stdout, do not treat malformed, absent, polluted, or truncated JSON as `matches`; don't put stderr text into the outcome decoder. Do not coerce large JSON integers into exact JS values: preserve raw values losslessly if exposed for programmatic comparison, otherwise treat them as opaque/redactable diagnostics. On wasm, validate the same report without the exit-status check. Coverage gates in the neutral helper use the reported `coverage` data (action/field gates, stutter bound), with [CLI gate semantics](../../crates/spock/src/trace.rs) as reference; no re-inference from a log in TypeScript. The proposed subprocess call doesn't pass CLI coverage flags, and wasm doesn't offer them. Missing coverage data with a requested gate is a protocol/capability failure. Preserve `16/coverage` if consuming a valid externally gated CLI report.

**Unchecked is engine metadata, not a TS guess.** Today's trace report has no `unchecked` field, unlike the check report. Trace lowering already distinguishes safety from liveness in [`properties::lower`](../../crates/spock_engine/src/properties.rs); trace retains the safety pieces without reporting which properties also have unexamined liveness pieces. Propose an additive `unchecked: string[]` on completed trace matches from the shared report writer, populated from that lowering on both transports; include the name of a mixed property if any part was not checked. Do not reinterpret unsupported models as matching with unchecked declarations: current refusals remain `checker-error`. For early failures no completeness claim is made. Also document model-wide semantics outside trace, such as fairness, deadlock search, and induction proofs; an empty list is not a claim those ran. Strict assertions require known metadata and reject any non-allowlisted name. An explicit `allowUnchecked: ['delivery']` may allow that particular name, but return it in the match result. Omission by an older checker is `unknown`, **not** `[]`; name-based allowlists cannot waive missing metadata. This deliberately makes strict assertions dependent on a paired checker artifact. The existing Vitest entry points need not adopt that requirement until an intentional compatibility change.

### Diagnostics and privacy

Use an in-memory sink and structured local failure summaries: transport, outcome code, diagnostic site (line, action/property name when appropriate), and bounded counters. Keep raw trace/state, source, stderr, filenames outside the project, and rendered engine text out of default CI logs or assertion diffs. Offer bounded local opt-in inspection of allowlisted diagnostics; no automatic artifact writes, telemetry export, environment dumps or network collectors. If using an existing app instrumentation seam, pass an explicit sink bound to the attempt and map allowlisted fields into Spock observations; ordinary production logging remains independent. The observation sink uses the application's known event order, not wall-clock time, runner IDs, span IDs, or sampling. This proposal neither requires the telemetry design nor starts a runtime monitor.

### Proposed validation and rollout

| Layer | Small acceptance matrix |
| --- | --- |
| Core unit | Snapshot before mutation; reject undefined/non-finite/unsafe numbers and sparse arrays; preserve exact raw line numbers; separate divergence, coverage, refusal, unchecked names and absent metadata. Conformance/coverage semantics should not depend on runner or chunk boundaries. |
| Scripted child and worker | Slow-reading child and chunked UTF-8, early spec refusal/EPIPE, partial or extra stdout, malformed/version/status mismatch, stderr flood, cancellation during backpressure and queue wait, timeout/reap. Confirm no lingering child, listener, timer or queued operation. Simulate a blocked wasm worker, then verify a fresh subsequent request. |
| Local fixture | Same stock ledger observations on native and wasm: matched, lost credit divergence, invariant/step-property fixtures, unsupported RFD0012 fragment, and a mixed safety/liveness property. Compare kinds, line and coverage rather than elapsed time or incidental witness order. Compare host coverage decisions with CLI gates including hidden steps, nested fields and stutter counts. Separately compare `spock check --json` case expectations, including expected failure versus discovery failure. |
| Runner smoke | Node, Bun, Jest and Vitest each report a green positive test and a red intentional assertion with the expected failure code. Interleave two attempts with a barrier (not sleeps); a failed/aborted attempt may not contaminate the other or its retry. Use runner retries/repeats where available and an explicit second attempt otherwise. Include the existing Vitest entry-point fixture to protect migration. Use only synthetic, checked-in samples. |

Sequence: agree on the wire field and strict policy; extract the core behind the existing Vitest facade; prove the native path with local runner fixtures; add the bounded wasm worker path behind an explicit transport. Advertise only the versions and profiles that pass the agreed acceptance matrix. No runner support, packaging decision, or validation result follows from this draft.

## Alternatives and review questions

- **Do nothing / shell out in CI.** Good for model-only suites and saved traces; make both commands visible even if this RFD is declined. It leaves each implementation suite to reinvent cancellation, report classification and recorder hygiene.
- **One plugin per runner.** Appealing sugar, but repeats permission, lifecycle and error policy. A body-scoped assertion solves the shared problem with no dependence on private runner lifecycle internals. Revisit narrowly if a genuine runner-specific need appears.
- **Use wasm everywhere or a persistent native worker.** Wasm is necessary in some contexts but cannot replace native file/import behavior. A persistent server might amortize start-up or enable incremental checks; both grow the isolation and recovery contract. Neither is needed for the first slice.
- **Decide before acceptance:** (a) recommend strict assertions only with known unchecked metadata and a named allowlist, or (b) allow older reports in strict mode with a visible scope warning and no completeness claim. The mismatch is otherwise easy to miss in CI. Review the proposed resource caps and whether a dedicated Bun subprocess transport is needed; establish that with pinned acceptance fixtures, not the compatibility label alone.
