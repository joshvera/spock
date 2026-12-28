import { describe, expect, it } from "vitest";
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
} from "../src/dst.js";

describe("vitest-spock/dst", () => {
  it("DstRng is deterministic across identical seeds", () => {
    const a = new DstRng(12345);
    const b = DstRng.fromSeed(12345);
    expect(Array.from({ length: 8 }, () => a.nextU32())).toEqual(
      Array.from({ length: 8 }, () => b.nextU32()),
    );
    const arr = ["a", "b", "c", "d"];
    const arr2 = [...arr];
    expect(DstRng.fromSeed(7).shuffle(arr)).toEqual(DstRng.fromSeed(7).shuffle(arr2));
  });

  it("DstEmitter emits valid Spock JSONL", () => {
    const out: string[] = [];
    const emit = new DstEmitter((line) => out.push(line));
    emit.init({ v: 0 });
    emit.step("M::inc", [1], { v: 1 });
    emit.step0("M::reset", { v: 0 });
    expect(emit.count).toBe(3);
    expect(out.map((l) => JSON.parse(l))).toEqual([
      { state: { v: 0 } },
      { action: "M::inc", args: [1], state: { v: 1 } },
      { action: "M::reset", args: [], state: { v: 0 } },
    ]);
  });

  it("DstCtl issues RPC requests and handles errors", async () => {
    const ops: string[] = [];
    const ctl = DstCtl.connect({
      fetch: async (url, init) => {
        expect(String(url)).toBe(DST_CTL_URL);
        const body = JSON.parse(String(init?.body ?? "{}")) as { op: string };
        ops.push(body.op);
        if (body.op === "fail") {
          return new Response(JSON.stringify({ ok: false, error: "denied" }), { status: 200 });
        }
        return new Response(
          JSON.stringify({ ok: true, host: "spock-dst-wasm", version: "0.17.0", wall_ms: 100 }),
          { status: 200 },
        );
      },
    });

    const pong = await ctl.ping();
    expect(pong.ok).toBe(true);
    expect(await ctl.timeAdvanceMs(500)).toBe(100);
    await ctl.faultsChaos("low");
    await ctl.faultsClear();
    await expect(ctl.call({ op: "fail" })).rejects.toBeInstanceOf(DstCtlError);
    expect(ops).toEqual(["ping", "time.advance_ms", "faults.chaos", "faults.clear", "fail"]);
  });

  it("createSpy records calls and plays programmed sequences", () => {
    const spy = createSpy((n: number) => n * 10);
    spy.sequence([Spy.returnValue(1), Spy.throwError(new Error("fail-once")), Spy.callThrough()]);

    expect(spy(2)).toBe(1);
    expect(() => spy(2)).toThrow("fail-once");
    expect(spy(2)).toBe(20);
    expect(spy.callCount).toBe(3);
    expect(spy.calls.map((c) => c.ok)).toEqual([true, false, true]);
  });

  it("createBarrier orders concurrent async microtask tasks deterministically", async () => {
    const barrier = createBarrier();
    const trace: string[] = [];

    const a = (async () => {
      await barrier.wait("a");
      trace.push("a");
    })();
    const b = (async () => {
      await barrier.wait("b");
      trace.push("b");
    })();

    await flushMicrotasks();
    expect(barrier.pendingNames()).toEqual(["a", "b"]);
    barrier.release("b");
    await flushMicrotasks();
    barrier.release("a");
    await Promise.all([a, b]);
    expect(trace).toEqual(["b", "a"]);
  });
});
