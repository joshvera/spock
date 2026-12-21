/** A queued mutation waiting to be pushed to the remote sync endpoint. */
export type OutboxItem = Readonly<{
  seq: number;
  item: number;
  idempotencyKey: string;
  enqueuedAtMonoMs: number;
}>;

export type SyncOutboxOptions = Readonly<{
  /** Remote push endpoint (intercepted hermetically by `spock-dst-wasm` mocks/faults). */
  endpoint: string;
  /** Lease/backoff window in monotonic milliseconds. */
  backoffMs?: number | undefined;
  /** Optional persistence/observer hook invoked once per durably acknowledged item. */
  onCommit?: ((item: OutboxItem) => void) | undefined;
  /** Optional async yield point invoked between HTTP 200 and local outbox ack (for DST barriers). */
  beforeAck?: ((item: OutboxItem, flushId: number) => Promise<void>) | undefined;
  /**
   * Deliberate concurrency bug for demonstrating Spock DST counterexamples:
   * skips the single-flight guard so two overlapping `flush()` calls can both
   * push and acknowledge the same head item (`acked > enqueued`).
   */
  buggyAllowConcurrentFlush?: boolean | undefined;
}>;

/**
 * Offline-first HTTP outbox sync client with:
 *   - Monotonic `performance.now()` backoff tracking (immune to NTP wall-clock jumps)
 *   - Idempotency keys (`X-Idempotency-Key`) for safe retries under HTTP chaos
 *   - Single-flight flush guard preventing overlapping flushes from double-acking
 *   - Clean retry on transient `onCommit` hook failures
 */
export class SyncOutboxClient {
  readonly #endpoint: string;
  readonly #backoffMs: number;
  readonly #onCommit: ((item: OutboxItem) => void) | undefined;
  readonly #beforeAck: ((item: OutboxItem, flushId: number) => Promise<void>) | undefined;
  readonly #buggyAllowConcurrentFlush: boolean;

  readonly #queue: OutboxItem[] = [];
  readonly #ackedSeqs = new Set<number>();
  #nextSeq = 0;
  #enqueued = 0;
  #acked = 0;
  #flushing = false;
  #flushCounter = 0;
  #lastFailureMonoMs: number | null = null;

  constructor(options: SyncOutboxOptions) {
    this.#endpoint = options.endpoint;
    this.#backoffMs = options.backoffMs ?? 200;
    this.#onCommit = options.onCommit;
    this.#beforeAck = options.beforeAck;
    this.#buggyAllowConcurrentFlush = options.buggyAllowConcurrentFlush ?? false;
  }

  get enqueuedCount(): number {
    return this.#enqueued;
  }

  get pendingCount(): number {
    return this.#queue.length;
  }

  get ackedCount(): number {
    return this.#acked;
  }

  enqueue(item: number): OutboxItem {
    this.#nextSeq += 1;
    this.#enqueued += 1;
    const entry: OutboxItem = {
      seq: this.#nextSeq,
      item,
      idempotencyKey: `item-${this.#nextSeq}-${item}`,
      enqueuedAtMonoMs: performance.now(),
    };
    this.#queue.push(entry);
    return entry;
  }

  /** Wait out any active monotonic backoff window via `setTimeout` (instantly time-warped in DST). */
  async waitForBackoffIfNeeded(): Promise<void> {
    if (this.#lastFailureMonoMs === null) return;
    const elapsed = performance.now() - this.#lastFailureMonoMs;
    const remaining = this.#backoffMs - elapsed;
    if (remaining > 0) {
      await new Promise<void>((resolve) => setTimeout(resolve, Math.ceil(remaining)));
    }
  }

  /**
   * Push queued mutations in FIFO order until the queue drains or a transient
   * HTTP/commit fault interrupts delivery.
   */
  async flush(options: Readonly<{ maxItems?: number | undefined }> = {}): Promise<number> {
    if (!this.#buggyAllowConcurrentFlush && this.#flushing) {
      return 0;
    }

    this.#flushing = true;
    const flushId = ++this.#flushCounter;
    const limit = options.maxItems ?? this.#queue.length;
    let delivered = 0;

    try {
      while (delivered < limit && this.#queue.length > 0) {
        const head = this.#queue[0]!;
        let ok = false;
        try {
          const res = await fetch(this.#endpoint, {
            method: "POST",
            headers: {
              "content-type": "application/json",
              "x-idempotency-key": head.idempotencyKey,
            },
            body: JSON.stringify({ seq: head.seq, item: head.item }),
          });
          ok = res.ok;
        } catch {
          // Network drop or disconnect injected by host control plane.
          ok = false;
        }

        if (!ok) {
          this.#lastFailureMonoMs = performance.now();
          break;
        }

        if (this.#beforeAck) {
          await this.#beforeAck(head, flushId);
        }

        // Run commit hook before dequeuing so a transient hook failure keeps the item pending.
        if (this.#onCommit) {
          try {
            this.#onCommit(head);
          } catch {
            this.#lastFailureMonoMs = performance.now();
            break;
          }
        }

        if (this.#buggyAllowConcurrentFlush) {
          // BUG: removes head if still matching, but unconditionally increments `acked`
          // even when a racing flush already acknowledged `head.seq`!
          if (this.#queue[0]?.seq === head.seq) {
            this.#queue.shift();
          }
          this.#acked += 1;
          delivered += 1;
        } else {
          // Correct: idempotently acknowledge `head.seq` once.
          if (!this.#ackedSeqs.has(head.seq)) {
            this.#ackedSeqs.add(head.seq);
            const idx = this.#queue.findIndex((q) => q.seq === head.seq);
            if (idx >= 0) {
              this.#queue.splice(idx, 1);
            }
            this.#acked += 1;
            delivered += 1;
          }
        }

        this.#lastFailureMonoMs = null;
      }
      return delivered;
    } finally {
      this.#flushing = false;
    }
  }
}
