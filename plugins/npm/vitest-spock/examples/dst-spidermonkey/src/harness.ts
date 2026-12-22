import {
  Spy,
  createBarrier,
  createSpy,
  flushMicrotasks,
  runDst,
} from "vitest-spock/dst";
import { SyncOutboxClient, type OutboxItem } from "./client.js";

const SYNC_ENDPOINT = "https://sync.example.test/v1/push";

export function runSyncOutboxDst(
  options: Readonly<{ buggyAllowConcurrentFlush?: boolean | undefined }> = {},
): void {
  const buggy = options.buggyAllowConcurrentFlush ?? false;

  runDst(async ({ ctl, rng, emit, steps }) => {
    // Enable host-side request/fault/clock tracing and mock the remote sync API.
    await ctl.traceEnable(["requests", "faults", "clock"]);
    await ctl.httpMock({
      prefix: SYNC_ENDPOINT,
      method: "POST",
      status: 200,
      json: { ok: true },
      delayMs: 15,
    });

    const barrier = createBarrier();
    let raceBarrierActive = false;

    // Programmable spy wrapping the client's commit persistence callback.
    const committedSeqs: number[] = [];
    const onCommit = createSpy((item: OutboxItem) => {
      committedSeqs.push(item.seq);
    });

    const client = new SyncOutboxClient({
      endpoint: SYNC_ENDPOINT,
      backoffMs: 150,
      onCommit: onCommit.fn,
      beforeAck: async (_item, flushId) => {
        if (raceBarrierActive) {
          await barrier.wait(`flush-${flushId}`);
        }
      },
      buggyAllowConcurrentFlush: buggy,
    });

    let chaosActive = false;
    let flushAttempts = 0;
    let virtualTicks = 0;
    let racesSurvived = 0;

    const observe = () => ({
      enqueued: client.enqueuedCount,
      pending: client.pendingCount,
      acked: client.ackedCount,
      chaos_active: chaosActive,
      flush_attempts: flushAttempts,
      virtual_ticks: virtualTicks,
      races_survived: racesSurvived,
    });

    emit.init(observe());

    // Reserve the final step for a guaranteed clean reconcile.
    const mainSteps = Math.max(6, steps - 1);

    for (let i = 0; i < mainSteps; i++) {
      // Ensure every action is exercised early so strict coverage is satisfied on all seeds.
      let op: number;
      if (i === 0) {
        op = 0; // enqueue
      } else if (i === 1) {
        op = 3; // warp_clock
      } else if (i === 2) {
        op = 2; // toggle_chaos
      } else if (i === 3) {
        op = 1; // flush under chaos
      } else if (i === 4) {
        op = 2; // heal chaos
      } else if (i === 5) {
        op = 4; // race_flush with barrier
      } else {
        op = rng.int(6);
      }

      if (op === 0) {
        const item = rng.int(4);
        client.enqueue(item);
        emit.step("SyncOutbox::enqueue", [item], observe());
      } else if (op === 1) {
        // Occasionally inject a transient commit-hook throw via `createSpy`!
        if (client.pendingCount > 0 && rng.chance(25)) {
          onCommit.sequence([Spy.throwError(new Error("transient commit hook error"))]);
        }
        await client.waitForBackoffIfNeeded();
        await client.flush({ maxItems: 2 });
        flushAttempts += 1;
        emit.step0("SyncOutbox::flush", observe());
      } else if (op === 2) {
        chaosActive = !chaosActive;
        if (chaosActive) {
          if (rng.bool()) {
            await ctl.faultsChaos("high", ["http"]);
          } else {
            await ctl.httpSetFaults({
              statusPct: 35,
              statusCodes: [429, 502, 503],
              dropPct: 15,
              disconnectPct: 15,
              delayPct: 40,
              delayMinMs: 20,
              delayMaxMs: 250,
            });
          }
        } else {
          await ctl.faultsClear();
        }
        emit.step0("SyncOutbox::toggle_chaos", observe());
      } else if (op === 3) {
        // Warp monotonic + wall clocks and inject negative NTP wall-clock skew.
        const advanceMs = rng.range(500, 10_000);
        const ntpSkewMs = rng.range(-30_000, 30_000);
        const perfBefore = performance.now();
        await ctl.timeAdvanceMs(advanceMs);
        await ctl.timeJumpWallMs(ntpSkewMs);
        await new Promise<void>((resolve) => setTimeout(resolve, 100));
        const perfElapsed = performance.now() - perfBefore;
        if (perfElapsed < advanceMs) {
          throw new Error(`monotonic clock regressed: elapsed=${perfElapsed} < ${advanceMs}`);
        }
        virtualTicks += 1;
        emit.step0("SyncOutbox::warp_clock", observe());
      } else if (op === 4) {
        // Deterministic async race: launch two overlapping `flush()` calls coordinated
        // via `createBarrier` and release them in a PRNG-chosen interleaving order!
        if (client.pendingCount === 0) {
          const item = rng.int(4);
          client.enqueue(item);
          emit.step("SyncOutbox::enqueue", [item], observe());
        }
        raceBarrierActive = true;
        let activeRacers = 2;
        const p1 = client.flush({ maxItems: 1 }).finally(() => {
          activeRacers -= 1;
        });
        const p2 = client.flush({ maxItems: 1 }).finally(() => {
          activeRacers -= 1;
        });

        while (activeRacers > 0) {
          if (barrier.waiting() >= activeRacers) {
            const waiting = barrier.pendingNames();
            if (waiting.length > 1) {
              rng.shuffle(waiting);
            }
            for (const name of waiting) {
              barrier.release(name);
              await flushMicrotasks(4);
            }
          } else {
            await new Promise<void>((resolve) => setTimeout(resolve, 1));
          }
        }

        raceBarrierActive = false;
        barrier.releaseAll();
        await Promise.all([p1, p2]);

        flushAttempts += 1;
        racesSurvived += 1;
        emit.step0("SyncOutbox::race_flush", observe());
      } else {
        // Reconcile: clear faults & drain all pending items cleanly.
        if (chaosActive) {
          await ctl.faultsClear();
          chaosActive = false;
        }
        onCommit.callThrough();
        while (client.pendingCount > 0) {
          await client.flush();
        }
        flushAttempts += 1;
        emit.step0("SyncOutbox::reconcile", observe());
      }
    }

    // Final reconciliation: heal chaos and verify full outbox drain + host trace telemetry.
    if (chaosActive) {
      await ctl.faultsClear();
      chaosActive = false;
    }
    onCommit.callThrough();
    while (client.pendingCount > 0) {
      await client.flush();
    }
    flushAttempts += 1;
    emit.step0("SyncOutbox::reconcile", observe());

    const events = await ctl.traceRead("requests");
    if (client.enqueuedCount > 0 && events.length === 0) {
      throw new Error("expected host request trace events to be recorded");
    }
  });
}
