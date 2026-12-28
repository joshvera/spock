import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  DST_CTL_URL,
  DstCtl,
  DstCtlError,
  DstEmitter,
  DstRng,
  Spy,
  createBarrier,
  createSpy,
  flushMicrotasks,
} from "../dist/esm/dst.js";

describe("spock-trace/dst", () => {
  test("DstRng produces deterministic SplitMix64 streams and helpers", () => {
    const a = new DstRng(42);
    const b = DstRng.fromSeed(42);
    const c = new DstRng(43);

    const seqA = Array.from({ length: 10 }, () => a.nextU64());
    const seqB = Array.from({ length: 10 }, () => b.nextU64());
    const seqC = Array.from({ length: 10 }, () => c.nextU64());

    assert.deepEqual(seqA, seqB);
    assert.notDeepEqual(seqA, seqC);

    // nextFloat in [0, 1), int in [0, bound), range in [min, max]
    for (let i = 0; i < 50; i++) {
      const f = a.nextFloat();
      assert.ok(f >= 0 && f < 1);
      const k = a.int(7);
      assert.ok(k >= 0 && k < 7);
      const r = a.range(10, 15);
      assert.ok(r >= 10 && r <= 15);
    }
    assert.equal(a.int(0), 0);
    assert.equal(a.chance(0), false);
    assert.equal(a.chance(100), true);
    assert.equal(a.pick([]), undefined);

    const items = [1, 2, 3, 4, 5, 6];
    const copy = [...items];
    DstRng.fromSeed(99).shuffle(items);
    DstRng.fromSeed(99).shuffle(copy);
    assert.deepEqual(items, copy);
    assert.deepEqual([...items].sort((x, y) => x - y), [1, 2, 3, 4, 5, 6]);

    // Default constructor seeds from crypto.getRandomValues cleanly
    const fromCrypto = DstRng.fromCrypto();
    assert.equal(typeof fromCrypto.nextU32(), "number");
  });

  test("DstEmitter emits clean Spock JSONL init/step/step0 lines", () => {
    const lines = [];
    const emit = new DstEmitter((line) => lines.push(line));
    emit.init({ count: 0, online: true });
    emit.step("Sync::push", [1, "a"], { count: 1, online: true });
    emit.step0("Sync::reconcile", { count: 1, online: true });

    assert.equal(emit.count, 3);
    assert.deepEqual(
      lines.map((l) => JSON.parse(l)),
      [
        { state: { count: 0, online: true } },
        { action: "Sync::push", args: [1, "a"], state: { count: 1, online: true } },
        { action: "Sync::reconcile", args: [], state: { count: 1, online: true } },
      ],
    );
  });

  test("DstCtl speaks JSON RPC over fetch to http://spock.ctl/rpc", async () => {
    const seen = [];
    const fakeFetch = async (url, init) => {
      const req = JSON.parse(String(init?.body ?? "{}"));
      seen.push({ url: String(url), req });
      if (req.op === "ping") {
        return new Response(
          JSON.stringify({ ok: true, host: "spock-dst-wasm", version: "0.17.0", seed: 7, steps: 20 }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (req.op === "time.now") {
        return new Response(
          JSON.stringify({ ok: true, wall_ns: 1000, wall_ms: 1, mono_ns: 1000, mono_ms: 1, warped_ms: 0 }),
          { status: 200 },
        );
      }
      if (req.op === "time.advance_ms" || req.op === "time.jump_wall_ms") {
        return new Response(JSON.stringify({ ok: true, wall_ms: 5000, mono_ms: 5000 }), { status: 200 });
      }
      if (req.op === "http.mock") {
        return new Response(JSON.stringify({ ok: true, id: 3, mocks_count: 1 }), { status: 200 });
      }
      if (req.op === "trace.read") {
        return new Response(
          JSON.stringify({
            ok: true,
            events: [{ channel: "requests", at_ms: 10, event: { status: 200 } }],
          }),
          { status: 200 },
        );
      }
      if (req.op === "bad.op") {
        return new Response(JSON.stringify({ ok: false, error: "unknown ctl op: bad.op" }), {
          status: 200,
        });
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    const ctl = DstCtl.connect({ fetch: fakeFetch });
    assert.equal(ctl.endpoint, DST_CTL_URL);

    const pong = await ctl.ping();
    assert.equal(pong.seed, 7);
    assert.equal(pong.steps, 20);

    const now = await ctl.timeNow();
    assert.equal(now.wall_ms, 1);

    assert.equal(await ctl.timeAdvanceMs(4000), 5000);
    assert.equal(await ctl.timeJumpWallMs(-500), 5000);
    await ctl.faultsChaos("high", ["http"]);
    await ctl.httpSetFaults({
      statusPct: 25,
      statusCodes: [429, 503],
      dropPct: 5,
      disconnectPct: 10,
      delayMs: 120,
      urlPrefix: "https://sync.test",
    });
    const mockId = await ctl.httpMock({
      prefix: "https://sync.test/v1",
      method: "POST",
      status: 201,
      json: { saved: true },
      delayMs: 50,
      times: 2,
    });
    assert.equal(mockId, 3);
    await ctl.faultsClear();
    await ctl.traceEnable(["requests", "faults"]);
    const events = await ctl.traceRead("requests", { clear: true });
    assert.equal(events.length, 1);
    assert.equal(events[0]?.channel, "requests");

    await assert.rejects(() => ctl.call({ op: "bad.op" }), DstCtlError);

    // Verify camelCase -> snake_case translation on http.set_faults
    const setFaultsCall = seen.find((s) => s.req.op === "http.set_faults");
    assert.equal(setFaultsCall?.url, DST_CTL_URL);
    assert.equal(setFaultsCall?.req.status_pct, 25);
    assert.deepEqual(setFaultsCall?.req.status_codes, [429, 503]);
    assert.equal(setFaultsCall?.req.disconnect_pct, 10);
    assert.equal(setFaultsCall?.req.delay_ms, 120);
    assert.equal(setFaultsCall?.req.url_prefix, "https://sync.test");
  });

  test("createSpy supports callThrough, returnValue, throwError, sequence, and call recording", () => {
    const spy = createSpy((a, b) => a + b);

    assert.equal(spy(2, 3), 5);
    spy.returnValue(99);
    assert.equal(spy(2, 3), 99);

    spy.throwError(new Error("boom"));
    assert.throws(() => spy(1, 1), /boom/);

    spy.callThrough();
    assert.equal(spy(10, 20), 30);

    spy.sequence([
      Spy.throwError(new Error("transient")),
      Spy.returnValue(42),
      Spy.callThrough(),
    ]);
    assert.throws(() => spy(1, 2), /transient/);
    assert.equal(spy(1, 2), 42);
    assert.equal(spy(1, 2), 3);

    assert.equal(spy.callCount, 7);
    assert.equal(spy.calls[0]?.ok, true);
    assert.equal(spy.calls[0]?.returned, 5);
    assert.equal(spy.calls[2]?.ok, false);
    assert.match(String(spy.calls[2]?.threw), /boom/);

    spy.reset();
    assert.equal(spy.callCount, 0);
    assert.equal(spy(4, 5), 9);
  });

  test("createBarrier deterministically controls async microtask interleavings", async () => {
    const barrier = createBarrier();
    const order = [];

    const t1 = (async () => {
      order.push("t1:start");
      await barrier.wait("commit-1");
      order.push("t1:done");
    })();

    const t2 = (async () => {
      order.push("t2:start");
      await barrier.wait("commit-2");
      order.push("t2:done");
    })();

    await flushMicrotasks();
    assert.equal(barrier.waiting(), 2);
    assert.deepEqual(barrier.pendingNames(), ["commit-1", "commit-2"]);

    // Release t2 BEFORE t1 deterministically
    assert.equal(barrier.release("commit-2"), 1);
    await flushMicrotasks();
    assert.deepEqual(order, ["t1:start", "t2:start", "t2:done"]);

    assert.equal(barrier.release("commit-1"), 1);
    await Promise.all([t1, t2]);
    assert.deepEqual(order, ["t1:start", "t2:start", "t2:done", "t1:done"]);
    assert.equal(barrier.waiting(), 0);

    // Sticky release grants a permit for a future waiter
    assert.equal(barrier.release("pre-open", { sticky: true }), 0);
    await barrier.wait("pre-open");
  });
});
