import assert from "node:assert/strict";
import { chmodSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, describe, it } from "node:test";
import { JobCoordinatorCore } from "../src/coordinator.ts";
import {
  applySingleFileUnifiedDiff,
  encodeGithubPath,
  splitUnifiedDiffByFile,
} from "../src/github_app.ts";
import { MemoryKeystoneTable, SpockStorage } from "../src/storage.ts";

const testRoot = join(tmpdir(), `spock-sweep-r3-${Date.now()}-${Math.random().toString(16).slice(2)}`);
mkdirSync(testRoot, { recursive: true });
process.env.SPOCK_ARTIFACT_DIR = join(testRoot, "artifacts");
process.env.SPOCK_WORK_DIR = join(testRoot, "work");
process.env.SPOCK_CTRL_DIR = join(testRoot, "ctrl");
process.env.SPOCK_EXPLORE_CACHE_DIR = join(testRoot, "explore-cache");

const { createAsyncMutex, killAllSandboxProcesses, purgeSandboxWritableDirs } = await import(
  "../runner/verifier.mjs"
);

after(() => {
  rmSync(testRoot, { recursive: true, force: true });
});

function makeInMemoryStorage() {
  return new SpockStorage({
    artifacts: new MemoryKeystoneTable(),
    jobs: new MemoryKeystoneTable(),
    tokens: new MemoryKeystoneTable(),
    snapshots: new MemoryKeystoneTable(),
    config: new MemoryKeystoneTable(),
    campaigns: new MemoryKeystoneTable(),
    findings: new MemoryKeystoneTable(),
  });
}

function makeMemoryAlarmStorage() {
  const kv = new Map();
  return {
    async put(k, v) {
      kv.set(k, v);
    },
    async get(k) {
      return kv.get(k);
    },
    async delete(k) {
      return kv.delete(k);
    },
    async setAlarm() {},
    async deleteAlarm() {},
  };
}

describe("R3-SWP-01: verifier Dockerfile & sandbox isolation helpers", () => {
  it("Dockerfile.verifier creates sandbox without persistent home and sets WORK_DIR 0711", () => {
    const df = readFileSync(new URL("../Dockerfile.verifier", import.meta.url), "utf8");
    assert.match(df, /--no-create-home\s+--home-dir\s+\/nonexistent\s+sandbox/);
    assert.doesNotMatch(df, /--create-home\s+sandbox/);
    assert.match(df, /chmod\s+0711\s+\/tmp\/spock-verify/);
  });

  it("createAsyncMutex serializes concurrent sandbox jobs and respects abort signal", async () => {
    const withLock = createAsyncMutex();
    const order = [];
    let releaseFirst;
    const firstGate = new Promise((r) => {
      releaseFirst = r;
    });

    const p1 = withLock(null, async () => {
      order.push("p1:start");
      await firstGate;
      order.push("p1:end");
      return "one";
    });

    const ac = new AbortController();
    const pAborted = withLock(ac.signal, async () => {
      order.push("aborted:should-not-run");
      return "never";
    });

    const p2 = withLock(null, async () => {
      order.push("p2:start");
      order.push("p2:end");
      return "two";
    });

    // Wait a tick so p1 holds the lock, then abort pAborted while queued.
    await new Promise((r) => setTimeout(r, 15));
    ac.abort();
    await assert.rejects(pAborted, /aborted while waiting for sandbox lock/);

    releaseFirst();
    assert.deepEqual(await Promise.all([p1, p2]), ["one", "two"]);
    assert.deepEqual(order, ["p1:start", "p1:end", "p2:start", "p2:end"]);
  });

  it("killAllSandboxProcesses scans /proc status Uid lines and SIGKILLs matching UIDs", () => {
    const root = join(tmpdir(), `spock-r3-proc-${Date.now()}-${Math.random().toString(16).slice(2)}`);
    mkdirSync(join(root, "4201"), { recursive: true });
    mkdirSync(join(root, "4202"), { recursive: true });
    mkdirSync(join(root, "4203"), { recursive: true });
    mkdirSync(join(root, "self"), { recursive: true });
    try {
      // Matching sandbox UID (10003) -> must be killed
      writeFileSync(join(root, "4201", "status"), "Name:\tsetsid-daemon\nUid:\t10003\t10003\t10003\t10003\n");
      // Different UID (0 root) -> must NOT be killed
      writeFileSync(join(root, "4202", "status"), "Name:\tnode\nUid:\t0\t0\t0\t0\n");
      // Effective UID matches sandbox (10003) -> must be killed
      writeFileSync(join(root, "4203", "status"), "Name:\thelper\nUid:\t10002\t10003\t10003\t10003\n");

      const killed = [];
      const res = killAllSandboxProcesses(10003, {
        procRoot: root,
        selfPid: 999999,
        maxPasses: 1,
        killFn: (pid, sig) => {
          killed.push([pid, sig]);
        },
      });
      assert.deepEqual(res.sort((a, b) => a - b), [4201, 4203]);
      assert.deepEqual(
        killed.sort((a, b) => a[0] - b[0]),
        [
          [4201, "SIGKILL"],
          [4203, "SIGKILL"],
        ],
      );
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  it("purgeSandboxWritableDirs removes matching UID entries while skipping protected dirs", () => {
    if (typeof process.getuid !== "function") return;
    const myUid = process.getuid();
    if (myUid <= 0) return;

    const fakeTmp = join(tmpdir(), `spock-r3-tmp-${Date.now()}-${Math.random().toString(16).slice(2)}`);
    const protectedWork = join(fakeTmp, "spock-verify");
    const markerFile = join(fakeTmp, "gate1-marker");
    const lockedSubdir = join(fakeTmp, "gate1-locked-dir");
    mkdirSync(protectedWork, { recursive: true });
    mkdirSync(lockedSubdir, { recursive: true });
    writeFileSync(join(protectedWork, "keep.txt"), "safe");
    writeFileSync(markerFile, "bypass");
    writeFileSync(join(lockedSubdir, "secret"), "x");
    chmodSync(lockedSubdir, 0o500);

    try {
      const removed = purgeSandboxWritableDirs(myUid, {
        dirs: [fakeTmp],
        protectedPaths: [protectedWork],
      });
      assert.equal(existsSync(markerFile), false, "sandbox marker file must be purged");
      assert.equal(existsSync(lockedSubdir), false, "0500 sandbox subdir must be force-purged");
      assert.equal(existsSync(join(protectedWork, "keep.txt")), true, "protected WORK_DIR must be preserved");
      assert.equal(removed.length, 2);
    } finally {
      if (existsSync(lockedSubdir)) chmodSync(lockedSubdir, 0o700);
      rmSync(fakeTmp, { recursive: true, force: true });
    }
  });
});

describe("R3-SWP-03: Tier-1 abort race across await getJob(jobId)", () => {
  it("does not launch uncancelled Tier-1 shard when t1Controller aborts during getJob(jobId)", async () => {
    const baseStorage = makeInMemoryStorage();
    const jobId = "job-r3-t1-race";
    await baseStorage.createJob({
      id: jobId,
      kind: "test",
      status: "running",
      spec: "spec.spock",
      user: "tester",
      shardsRequested: 2,
      shardsCompleted: 0,
      startedAt: Date.now(),
      updatedAt: Date.now(),
      runnerIds: [],
    });

    // Delay the 2nd getJob call so shard 0 triggers Tier-1 promotion BEFORE shard 1 resumes.
    let getJobCalls = 0;
    let releaseSecondGetJob;
    const secondGetJobGate = new Promise((r) => {
      releaseSecondGetJob = r;
    });
    const origGetJob = baseStorage.getJob.bind(baseStorage);
    baseStorage.getJob = async (id) => {
      getJobCalls += 1;
      if (getJobCalls === 2) {
        await secondGetJobGate;
      }
      return origGetJob(id);
    };

    const t1Calls = [];
    const t2Calls = [];
    const coord = new JobCoordinatorCore({
      storage: baseStorage,
      publish: () => {},
      alarmStorage: makeMemoryAlarmStorage(),
      dispatchTier1Shard: async (_meta, _body, shard, signal) => {
        t1Calls.push({ index: shard.index, abortedAtStart: signal.aborted });
        if (shard.index === 0) {
          // Promote immediately, then release shard 1's delayed getJob.
          queueMicrotask(() => releaseSecondGetJob());
          return { ok: false, promotable: true, reason: "wasm memory limit exceeded" };
        }
        // If shard 1 mistakenly ran without abort, fail the test by hanging unless aborted.
        return { ok: false, promotable: false, reason: "unexpected shard 1 execution" };
      },
      dispatchShard: async (runnerName, shardReq) => {
        t2Calls.push(shardReq.seed_start);
        return new Response(
          JSON.stringify({
            runner_id: runnerName,
            elapsed_ms: 5,
            result: {
              spec: "spec.spock",
              name: "t",
              model: "m",
              runtime: "wasm",
              entry: "app.wasm",
              mode: "dst",
              passed: true,
              expected: "ok",
              actual: "ok",
              seeds_run: shardReq.seed_end - shardReq.seed_start,
              failed_seed: null,
              seconds: 0.005,
              seeds_per_sec: 200,
              actions_covered: 1,
              actions_total: 1,
              fields_covered: 1,
              fields_total: 1,
              missing_actions: [],
              missing_fields: [],
            },
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      },
    });

    const outcome = await coord.run({
      jobId,
      body: { files: [], spec: "spec.spock", seeds: 4, steps: 10 },
      shards: [
        { index: 0, seed_start: 0, seed_end: 2 },
        { index: 1, seed_start: 2, seed_end: 4 },
      ],
      effectiveInstanceType: "standard-1",
      poolTag: "",
      cwasmSnapId: null,
      shardTimeoutMs: 10_000,
      stopOnFail: true,
      started: Date.now(),
      tier1: {
        wasmHash: "a".repeat(64),
        specHash: "b".repeat(64),
        specPath: "spec.spock",
        testConfig: {
          name: "t",
          model: "m",
          runtime: "wasm",
          entry: "app.wasm",
          mode: "dst",
          seeds: 4,
          steps: 10,
          coverage: "strict",
          expect: "ok",
        },
      },
    });

    assert.equal(outcome.ok, true);
    assert.equal(outcome.payload.execution_tier, "tier2-promoted");
    assert.deepEqual(
      t1Calls.map((c) => c.index),
      [0],
      "shard 1 must NOT invoke dispatchTier1Shard after t1Controller already aborted during getJob",
    );
    assert.deepEqual(t2Calls.sort((a, b) => a - b), [0, 2]);
  });
});

describe("R3-SWP-04 & R3-SWP-05: github_app.ts diff path validation and -U0 insertion hunks", () => {
  it("R3-SWP-04: rejects traversal, leading slash, dot segments, backslashes, and NUL bytes", () => {
    for (const bad of [
      "../../issues",
      "src/../secrets.txt",
      "./src/lib.rs",
      "/etc/passwd",
      "src//lib.rs",
      "src/lib.rs/",
      "src\\lib.rs",
      "src/a\0b.rs",
      "",
    ]) {
      assert.throws(() => encodeGithubPath(bad), /Invalid GitHub path/, `encodeGithubPath must reject ${JSON.stringify(bad)}`);
    }

    assert.equal(encodeGithubPath("spock/fix-bug-123"), "spock/fix-bug-123");
    assert.equal(encodeGithubPath("src/my file.rs"), "src/my%20file.rs");

    const traversalDiff = [
      "--- a/../../issues",
      "+++ b/../../issues",
      "@@ -1 +1 @@",
      "-a",
      "+b",
    ].join("\n");
    assert.throws(() => splitUnifiedDiffByFile(traversalDiff), /Invalid GitHub path/);

    const leadingSlashDiff = [
      "--- /etc/hosts",
      "+++ /etc/hosts",
      "@@ -1 +1 @@",
      "-a",
      "+b",
    ].join("\n");
    assert.throws(() => splitUnifiedDiffByFile(leadingSlashDiff), /Invalid GitHub path/);
  });

  it("R3-SWP-05: applies -U0 pure-insertion hunks after oldStart rather than before it", () => {
    const orig = "a\nb\nc\n";

    // Insert after line 1 (`git diff -U0` emits `@@ -1,0 +2 @@`)
    const afterLine1 = ["--- a/f.txt", "+++ b/f.txt", "@@ -1,0 +2 @@", "+X"].join("\n");
    assert.equal(applySingleFileUnifiedDiff(orig, afterLine1), "a\nX\nb\nc\n");

    // Insert before line 1 (`@@ -0,0 +1 @@`)
    const beforeLine1 = ["--- a/f.txt", "+++ b/f.txt", "@@ -0,0 +1 @@", "+TOP"].join("\n");
    assert.equal(applySingleFileUnifiedDiff(orig, beforeLine1), "TOP\na\nb\nc\n");

    // Append after last line 3 (`@@ -3,0 +4,2 @@`)
    const afterLine3 = ["--- a/f.txt", "+++ b/f.txt", "@@ -3,0 +4,2 @@", "+D", "+E"].join("\n");
    assert.equal(applySingleFileUnifiedDiff(orig, afterLine3), "a\nb\nc\nD\nE\n");

    // New empty file creation (`@@ -0,0 +1,2 @@`)
    const newFile = ["--- /dev/null", "+++ b/new.txt", "@@ -0,0 +1,2 @@", "+first", "+second"].join("\n");
    assert.equal(applySingleFileUnifiedDiff("", newFile), "first\nsecond\n");
  });
});
