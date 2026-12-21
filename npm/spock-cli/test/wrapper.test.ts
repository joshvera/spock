import { expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { resolve } from "node:path";

const wrapper = resolve(import.meta.dir, "../bin/spock");

test("the wrapper ignores SPOCK_BIN, even when it names the wrapper itself", () => {
  // Before 0.15.0 this started a new wrapper per level, forever. The hard timeout keeps a
  // regression a test failure rather than a fork bomb.
  const result = spawnSync("node", [wrapper, "--version"], {
    env: { PATH: process.env.PATH, SPOCK_BIN: wrapper },
    encoding: "utf8",
    timeout: 10_000,
    killSignal: "SIGKILL",
  });
  expect(result.signal).toBeNull();
  // Without a vendored binary the wrapper must fail on the bundled path, not run SPOCK_BIN.
  expect(result.status).toBe(1);
  expect(result.stderr).toContain("spock-cli: bundled binary missing");
});
