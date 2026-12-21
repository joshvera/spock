import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, it } from "node:test";
import {
  buildComputeTargetOptions,
  buildDurationOptions,
  diffStats,
  GITHUB_HOSTS,
  matchesCampaignStatusFilter,
  mergeJobLogsBySeq,
  parseMarkdownBlocks,
  parseUnifiedDiff,
  parseWasmCheckVerdict,
  safeDecode,
  safeHttpsUrl,
} from "../web/helpers.ts";

describe("WEB-01: parseMarkdownBlocks termination and parsing", () => {
  it("parses fenced code blocks with arbitrary info strings without looping", () => {
    const md = [
      '```ts title="example.ts" {1-3}',
      "const x = 1;",
      "```",
      "After paragraph",
    ].join("\n");
    const blocks = parseMarkdownBlocks(md);
    assert.equal(blocks.length, 2);
    assert.deepEqual(blocks[0], {
      type: "code",
      lang: "ts",
      code: "const x = 1;",
    });
    assert.deepEqual(blocks[1], {
      type: "paragraph",
      text: "After paragraph",
    });
  });

  it("handles 4+ backtick fences containing inner triple-backtick fences", () => {
    const md = [
      "````markdown demo",
      "```rust",
      "fn main() {}",
      "```",
      "````",
      "Done.",
    ].join("\n");
    const blocks = parseMarkdownBlocks(md);
    assert.equal(blocks.length, 2);
    assert.equal(blocks[0].type, "code");
    assert.equal(blocks[0].lang, "markdown");
    assert.equal(blocks[0].code, "```rust\nfn main() {}\n```");
    assert.deepEqual(blocks[1], { type: "paragraph", text: "Done." });
  });

  it("terminates on unclosed fences and empty headings", () => {
    const md = [
      "# ",
      "##   ",
      "#### ",
      "```rust,no_run extra info",
      "let unclosed = true;",
    ].join("\n");
    const blocks = parseMarkdownBlocks(md);
    assert.equal(blocks.length, 4);
    assert.deepEqual(blocks[0], { type: "heading", level: 1, text: "" });
    assert.deepEqual(blocks[1], { type: "heading", level: 2, text: "" });
    assert.deepEqual(blocks[2], { type: "heading", level: 4, text: "" });
    assert.deepEqual(blocks[3], {
      type: "code",
      lang: "rust,no_run",
      code: "let unclosed = true;",
    });
  });

  it("guarantees forward progress on adversarial inputs", () => {
    const inputs = [
      "```",
      "``````",
      "   ```foo`bar",
      "# ",
      "### \t",
      "---",
      "> ",
      "- ",
      "1. ",
      "| a | b |\n| --- | --- |\n| 1 | 2 |",
    ];
    for (const input of inputs) {
      const blocks = parseMarkdownBlocks(input);
      assert.ok(Array.isArray(blocks));
      assert.ok(blocks.length >= 1, `expected at least 1 block for ${JSON.stringify(input)}`);
    }
  });
});

describe("WEB-03: safeHttpsUrl", () => {
  it("accepts https URLs on allowed GitHub hosts", () => {
    assert.equal(
      safeHttpsUrl("https://github.com/org/repo/pull/42", GITHUB_HOSTS),
      "https://github.com/org/repo/pull/42",
    );
    assert.equal(
      safeHttpsUrl(
        "  https://GITHUB.COM/org/repo/security/advisories/GHSA-1234-5678-9012  ",
        GITHUB_HOSTS,
      ),
      "https://github.com/org/repo/security/advisories/GHSA-1234-5678-9012",
    );
  });

  it("rejects non-https schemes, credentials, and disallowed hosts", () => {
    assert.equal(safeHttpsUrl("javascript:alert(1)"), null);
    assert.equal(safeHttpsUrl("javascript:alert(1)", GITHUB_HOSTS), null);
    assert.equal(safeHttpsUrl("data:text/html,<script>alert(1)</script>"), null);
    assert.equal(safeHttpsUrl("http://github.com/org/repo/pull/1", GITHUB_HOSTS), null);
    assert.equal(safeHttpsUrl("https://evil.com/org/repo/pull/1", GITHUB_HOSTS), null);
    assert.equal(safeHttpsUrl("https://github.com.evil.com/pull/1", GITHUB_HOSTS), null);
    assert.equal(safeHttpsUrl("https://user:pass@github.com/org/repo", GITHUB_HOSTS), null);
    assert.equal(safeHttpsUrl("not a url", GITHUB_HOSTS), null);
    assert.equal(safeHttpsUrl("", GITHUB_HOSTS), null);
    assert.equal(safeHttpsUrl(null, GITHUB_HOSTS), null);
    assert.equal(safeHttpsUrl(undefined, GITHUB_HOSTS), null);
  });

  it("accepts any https host when allowedHosts is omitted", () => {
    assert.equal(safeHttpsUrl("https://docs.example.org/spec"), "https://docs.example.org/spec");
    assert.equal(safeHttpsUrl("http://docs.example.org/spec"), null);
  });
});

describe("WEB-05: safeDecode", () => {
  it("decodes valid URI components and falls back on malformed percent escapes", () => {
    assert.equal(safeDecode("owner%2Frepo"), "owner/repo");
    assert.equal(safeDecode("hello%20world"), "hello world");
    assert.equal(safeDecode("%E0%A4%A"), "%E0%A4%A");
    assert.equal(safeDecode("bad%ZZescape"), "bad%ZZescape");
    assert.equal(safeDecode("trailing%"), "trailing%");
  });
});

describe("WEB-06: parseWasmCheckVerdict", () => {
  it("derives pass/fail from outcome.kind with fallback to verdict and ok", () => {
    assert.deepEqual(parseWasmCheckVerdict({ outcome: { kind: "ok" } }), {
      ok: true,
      label: "ok",
    });
    assert.deepEqual(
      parseWasmCheckVerdict({ outcome: { kind: "invariant", name: "State::consistent" } }),
      {
        ok: false,
        label: "invariant",
      },
    );
    assert.deepEqual(parseWasmCheckVerdict({ outcome: { kind: "deadlock" } }), {
      ok: false,
      label: "deadlock",
    });
    assert.deepEqual(parseWasmCheckVerdict({ outcome: { kind: "error", message: "boom" } }), {
      ok: false,
      label: "error",
    });
    assert.deepEqual(parseWasmCheckVerdict({ verdict: "ok" }), { ok: true, label: "ok" });
    assert.deepEqual(parseWasmCheckVerdict({ verdict: "violation" }), {
      ok: false,
      label: "violation",
    });
    assert.deepEqual(parseWasmCheckVerdict({ ok: true }), { ok: true, label: "ok" });
    assert.deepEqual(parseWasmCheckVerdict({ ok: false }), { ok: false, label: "failed" });
    assert.deepEqual(parseWasmCheckVerdict({}), { ok: false, label: "failed" });
  });
});

describe("WEB-12: mergeJobLogsBySeq", () => {
  it("merges REST and WS logs by seq without clobbering newer WS frames", () => {
    const existingWs = [
      { seq: 3, ts: 300, level: "info", runnerId: "r1", message: "ws-3" },
      { seq: 4, ts: 400, level: "info", runnerId: "r1", message: "ws-4" },
    ];
    const restLogs = [
      { seq: 1, ts: 100, level: "info", runnerId: "r1", message: "rest-1" },
      { seq: 2, ts: 200, level: "info", runnerId: "r1", message: "rest-2" },
      { seq: 3, ts: 300, level: "info", runnerId: "r1", message: "rest-3" },
    ];
    const merged = mergeJobLogsBySeq(existingWs, restLogs);
    assert.deepEqual(
      merged.map((l) => [l.seq, l.message]),
      [
        [1, "rest-1"],
        [2, "rest-2"],
        [3, "ws-3"],
        [4, "ws-4"],
      ],
    );
  });

  it("caps merged logs to limit keeping the newest entries", () => {
    const logs = Array.from({ length: 10 }, (_, idx) => ({ seq: idx + 1 }));
    const merged = mergeJobLogsBySeq(logs, [{ seq: 11 }, { seq: 12 }], 5);
    assert.deepEqual(
      merged.map((l) => l.seq),
      [8, 9, 10, 11, 12],
    );
  });
});

describe("WEB-14: parseUnifiedDiff hunk line counting", () => {
  it("treats --- , +++ , and diff --git lines inside hunks as diff content, not file headers", () => {
    const patch = [
      "diff --git a/docs/guide.md b/docs/guide.md",
      "index 1111111..2222222 100644",
      "--- a/docs/guide.md",
      "+++ b/docs/guide.md",
      "@@ -1,4 +1,4 @@",
      " # Guide",
      "--- old section",
      "+++ new section",
      " diff --git a/fake.txt b/fake.txt",
      " end",
      "diff --git a/src/next.ts b/src/next.ts",
      "--- a/src/next.ts",
      "+++ b/src/next.ts",
      "@@ -1 +1 @@",
      "-const a = 1;",
      "+const a = 2;",
    ].join("\n");

    const files = parseUnifiedDiff(patch);
    assert.equal(files.length, 2);

    assert.equal(files[0].path, "docs/guide.md");
    assert.equal(files[0].additions, 1);
    assert.equal(files[0].deletions, 1);
    assert.deepEqual(
      files[0].rows.map((r) => [r.kind, r.content]),
      [
        ["hunk", "@@ -1,4 +1,4 @@"],
        ["ctx", "# Guide"],
        ["del", "-- old section"],
        ["add", "++ new section"],
        ["ctx", "diff --git a/fake.txt b/fake.txt"],
        ["ctx", "end"],
      ],
    );

    assert.equal(files[1].path, "src/next.ts");
    assert.equal(files[1].additions, 1);
    assert.equal(files[1].deletions, 1);
    assert.deepEqual(diffStats(patch), { files: 2, additions: 2, deletions: 2 });
  });

  it("handles added files with @@ -0,0 +1,2 @@ containing +++ and diff --git lines", () => {
    const patch = [
      "diff --git a/notes.txt b/notes.txt",
      "new file mode 100644",
      "--- /dev/null",
      "+++ b/notes.txt",
      "@@ -0,0 +1,2 @@",
      "+++ heading",
      "+diff --git a/not-a-file b/not-a-file",
    ].join("\n");
    const files = parseUnifiedDiff(patch);
    assert.equal(files.length, 1);
    assert.equal(files[0].status, "added");
    assert.equal(files[0].path, "notes.txt");
    assert.equal(files[0].additions, 2);
    assert.equal(files[0].deletions, 0);
    assert.equal(files[0].rows[1].content, "++ heading");
    assert.equal(files[0].rows[2].content, "diff --git a/not-a-file b/not-a-file");
  });
});

describe("WEB-15, WEB-16, WEB-17: status filters, dynamic select options, and static checks", () => {
  it("matches both running and active statuses when filtering campaigns by running", () => {
    assert.equal(matchesCampaignStatusFilter("running", "running"), true);
    assert.equal(matchesCampaignStatusFilter("active", "running"), true);
    assert.equal(matchesCampaignStatusFilter("paused", "running"), false);
    assert.equal(matchesCampaignStatusFilter("completed", "all"), true);
  });

  it("dynamically includes custom durationMinutes and offline computeTarget options", () => {
    const durOpts = buildDurationOptions(90);
    assert.ok(durOpts.some((o) => o.value === "90" && o.label === "90 minutes"));
    assert.deepEqual(
      durOpts.map((o) => Number(o.value)),
      [30, 60, 90, 120, 240],
    );

    const stdDurOpts = buildDurationOptions(60);
    assert.deepEqual(
      stdDurOpts.map((o) => Number(o.value)),
      [30, 60, 120, 240],
    );

    const nodeOpts = buildComputeTargetOptions(
      [{ nodeId: "node-1", name: "mac-studio", slots: 4, busyCount: 1 }],
      "node-offline-9",
    );
    assert.ok(
      nodeOpts.some(
        (o) => o.value === "node-offline-9" && o.label === "node-offline-9 (offline)",
      ),
    );
    const onlineNodeOpts = buildComputeTargetOptions(
      [{ nodeId: "node-1", name: "mac-studio", slots: 4, busyCount: 1 }],
      "node-1",
    );
    assert.equal(
      onlineNodeOpts.filter((o) => o.value === "node-1").length,
      1,
    );
  });

  it("aligns index.html anti-FOUC script to spock-mode and worker.js handles unknown messages + onmessageerror", () => {
    const indexHtml = readFileSync(new URL("../index.html", import.meta.url), "utf8");
    assert.match(indexHtml, /localStorage\.getItem\("spock-mode"\)/);
    assert.doesNotMatch(indexHtml, /spock_cloud_mode/);

    const workerJs = readFileSync(new URL("../public/wasm/worker.js", import.meta.url), "utf8");
    assert.match(workerJs, /self\.onmessageerror\s*=/);
    assert.match(workerJs, /UnknownMessageError/);
  });
});
