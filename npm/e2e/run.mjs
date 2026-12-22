// Exercise what an *installed* consumer sees; no repository binary or matcher imports.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  accessSync, constants, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync,
  realpathSync, rmSync, symlinkSync, writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs, stripVTControlCharacters } from "node:util";

const fixture = fileURLToPath(new URL("./consumer/", import.meta.url));
const json = path => JSON.parse(readFileSync(path, "utf8"));
const digest = (path, algorithm, encoding) => createHash(algorithm).update(readFileSync(path)).digest(encoding);
const testName = "cancelling returns the reserved unit";

function executable(name) {
  for (const dir of (process.env.PATH ?? "").split(delimiter).filter(Boolean)) {
    const path = join(dir, name);
    try { accessSync(path, constants.X_OK); return realpathSync(path); } catch {}
  }
  throw Error(`install ${name} to run the consumer tests`);
}

function isolatedEnvironment(root) {
  const bin = join(root, "tools"), home = join(root, "home"), tmp = join(root, "tmp");
  for (const dir of [bin, home, tmp]) mkdirSync(dir);
  for (const [name, path] of [["node", process.execPath], ["npm", executable("npm")], ["bun", executable("bun")]]) {
    symlinkSync(path, join(bin, name));
  }
  // No inherited SPOCK_BIN, NODE_PATH, npm tokens/config, Cargo home or global npm bin.
  return {
    HOME: home, TMPDIR: tmp, PATH: [bin, "/usr/bin", "/bin"].join(delimiter),
    CI: "1", NO_COLOR: "1", FORCE_COLOR: "0", LC_ALL: "C", RAYON_NUM_THREADS: "1",
    npm_config_userconfig: "/dev/null", npm_config_registry: "https://registry.npmjs.org",
    npm_config_audit: "false", npm_config_fund: "false", npm_config_maxsockets: "4",
    npm_config_fetch_retries: "1", BUN_INSTALL_CACHE_DIR: join(home, "bun-cache"),
  };
}

function run(cwd, env, command, args, { exit = 0, timeout = 30_000 } = {}) {
  const p = spawnSync(command, args, {
    cwd, env, shell: false, encoding: "utf8", timeout, killSignal: "SIGKILL", maxBuffer: 2 << 20,
  });
  if (p.error) throw p.error;
  const output = stripVTControlCharacters(p.stdout + p.stderr);
  assert.equal(p.signal, null, `${command} signalled: ${p.signal}`);
  assert.equal(p.status, exit, `${command} ${args.join(" ")}\n${output}`);
  return { stdout: p.stdout, output };
}

function makeProject(root, kind, artifacts, env) {
  const cwd = join(root, kind);
  mkdirSync(cwd);
  const pkg = json(join(fixture, "package.json"));
  if (kind === "plain") {
    pkg.devDependencies = { "spock-cli": pkg.devDependencies["spock-cli"] };
    delete pkg.scripts["test:vitest"];
    delete pkg.scripts.typecheck;
  } else {
    delete pkg.scripts["test:bun"];
    delete pkg.scripts["test:node"];
  }
  for (const [name, source] of Object.entries(artifacts)) {
    if (!Object.hasOwn(pkg.devDependencies, name)) continue;
    copyFileSync(source, join(cwd, name + ".tgz"));
    pkg.devDependencies[name] = `file:${name}.tgz`;
  }
  writeFileSync(join(cwd, "package.json"), JSON.stringify(pkg, null, 2));
  if (kind === "vitest") {
    copyFileSync(join(fixture, "package-lock.json"), join(cwd, "package-lock.json"));
    if (Object.keys(artifacts).length) {
      run(cwd, env, "npm", ["install", "--ignore-scripts", "--package-lock-only"], { timeout: 180_000 });
      const { packages } = json(join(cwd, "package-lock.json"));
      for (const [name, path] of Object.entries(artifacts)) {
        const entry = packages["node_modules/" + name];
        assert.equal(entry.resolved, `file:${name}.tgz`);
        assert.equal(entry.integrity, "sha512-" + digest(path, "sha512", "base64"), `wrong tarball: ${name}`);
      }
    }
    run(cwd, env, "npm", ["ci", "--ignore-scripts"], { timeout: 180_000 });
  } else {
    run(cwd, env, "bun", ["install", "--ignore-scripts", "--linker", "hoisted"], { timeout: 180_000 });
    for (const name of ["vitest", "vitest-spock"]) assert.ok(!existsSync(join(cwd, "node_modules", name)), `unexpected ${name} in CLI-only project`);
  }

  // Materialize only the consumer's source, AFTER installation. Never copy node_modules.
  const files = ["warehouse.mts", "warehouse-fixture.mts",
    ...(kind === "vitest" ? ["tsconfig.json", "vitest.config.ts", "warehouse.vitest.test.ts", "installed-spock.mts"]
      : ["assert-cli-trace.mts", "warehouse.node.test.mts", "warehouse.bun.test.mts"])];
  for (const file of files) copyFileSync(join(fixture, file), join(cwd, file));
  mkdirSync(join(cwd, "specs"));
  copyFileSync(join(fixture, "specs/warehouse.spock"), join(cwd, "specs/warehouse.spock"));
  return cwd;
}

function checkModel(cwd, env, installer) {
  const cli = join(cwd, "node_modules/.bin/spock");
  assert.equal(realpathSync(cli), realpathSync(join(cwd, "node_modules/spock-cli/bin/spock")),
    "expected this project's installed spock-cli launcher");
  const version = json(join(cwd, "node_modules/spock-cli/package.json")).version;
  assert.equal(run(cwd, env, cli, ["--version"]).stdout.trim(), "spock " + version);
  const report = JSON.parse(run(cwd, env, cli, ["check", "specs/warehouse.spock", "--model", "warehouse",
    "--json", "--no-cache", "--workers", "1", "--max-distinct", "100"]).stdout);
  assert.equal(report.model, "warehouse");
  assert.deepEqual(report.outcome, { kind: "ok" });
  assert.deepEqual(report.unchecked, []);
  assert.equal(report.distinct, 3);
  console.log(`${installer}: installed spock-cli@${version}; warehouse model checks (3 states)`);
  return digest(join(cwd, "node_modules/spock-cli/vendor", `${process.platform}-${process.arch}`, "spock"), "sha256", "hex");
}

function checkVitest(cwd, env, broken, phase) {
  const outputFile = `vitest-${phase}.json`; // distinct files: a previous green report is not evidence
  const p = run(cwd, env, join(cwd, "node_modules/.bin/vitest"),
    ["run", "--maxWorkers=1", "--no-file-parallelism", "--reporter=json", "--outputFile=" + outputFile],
    { exit: broken ? 1 : 0 });
  assert.ok(existsSync(join(cwd, outputFile)), p.output);
  const r = json(join(cwd, outputFile));
  assert.equal(r.numTotalTests, 1);
  assert.equal(r.numPassedTests, Number(!broken));
  assert.equal(r.numFailedTests, Number(broken));
  assert.equal(r.success, !broken);
  const tests = r.testResults.flatMap(t => t.assertionResults);
  assert.equal(tests.length, 1);
  assert.equal(tests[0].title, testName);
  assert.equal(tests[0].status, broken ? "failed" : "passed");
  if (broken) {
    const message = tests[0].failureMessages.join("\n");
    assert.match(message, /Trace diverged from [^\n]+warehouse\.spock \(model warehouse\) at line 3 \(matched 2\/3 line\(s\)\)/);
    assert.match(message, /free: observed 1 != spec 2/);
  }
}

function checkPlain(cwd, env, runner, broken) {
  const isBun = runner === "Bun";
  const p = run(cwd, env, isBun ? "bun" : "node", isBun
    ? ["test", "./warehouse.bun.test.mts"] : ["--test", "--test-concurrency=1", "--test-reporter=tap", "warehouse.node.test.mts"],
    { exit: broken ? 1 : 0 });
  if (isBun) {
    assert.ok(p.output.includes(`(${broken ? "fail" : "pass"}) ${testName}`), p.output);
    assert.match(p.output, /Ran 1 test across 1 file\./);
    assert.match(p.output, broken ? /^\s*1 fail$/m : /^\s*1 pass$/m);
  } else {
    assert.match(p.output, new RegExp(`^${broken ? "not ok" : "ok"} 1 - ${testName}$`, "m"));
    assert.match(p.output, /^# tests 1$/m);
    assert.match(p.output, /^# skipped 0$/m);
    assert.match(p.output, broken ? /^# fail 1$/m : /^# pass 1$/m);
  }
  if (broken) {
    assert.ok(p.output.includes("spock trace: diverges at line 3 (matched 2/3, exit 14)"), p.output);
    const detail = p.output.match(/spock outcome: (\{"[^\n]+\})/);
    assert.ok(detail, p.output);
    const { misses } = JSON.parse(detail[1]);
    assert.ok(misses.some(({ why }) => why.kind === "differs" && why.differences.some(
      d => d.path === "free" && d.seen === 1 && d.spec === 2,
    )), p.output);
  }
}

function exercise(cwd, env, runner) {
  for (const phase of ["correct", "fault", "repaired"]) {
    const broken = phase === "fault";
    const testEnv = broken ? { ...env, E2E_DROP_CREDIT: "1" } : env;
    if (runner === "Vitest") checkVitest(cwd, testEnv, broken, phase);
    else checkPlain(cwd, testEnv, runner, broken);
    console.log(`  ${runner} / ${phase}: ${broken ? "runner exited 1 for a trace divergence at line 3 (2/3 matched)" : "runner passed"}`);
  }
}

function checkGeneratedTraceTypes(cwd, env) {
  const cli = join(cwd, "node_modules/.bin/spock");
  const { stdout } = run(cwd, env, cli, ["x", "types", "specs/warehouse.spock", "--model", "warehouse"]);
  writeFileSync(join(cwd, "generated-trace.ts"), stdout);
  for (const file of ["generated-trace.probe.ts", "tsconfig.trace.json"]) {
    copyFileSync(join(fixture, file), join(cwd, file));
  }
  run(cwd, env, join(cwd, "node_modules/.bin/tsc"), ["--project", "tsconfig.trace.json"]);
  console.log("  installed spock x types: valid observations compile and invalid shapes are rejected");
}

function checkActionPins(plain, typed, env) {
  for (const file of ["specs/pin-actions.spock", "pin-actions.test.mjs"]) {
    copyFileSync(join(fixture, file), join(plain, file));
  }
  run(plain, env, "node", ["--test", "--test-concurrency=1", "pin-actions.test.mjs"]);
  const probe = "pin-actions.probe.mts";
  copyFileSync(join(fixture, probe), join(typed, probe));
  run(typed, env, join(typed, "node_modules/.bin/tsc"), ["--strict", "--noEmit", "--skipLibCheck",
    "--module", "NodeNext", "--target", "ES2022", probe]);
  console.log("  installed spock-pin: state and transition inputs; wrong, incomplete and overwritten cases rejected");
}

function main() {
  const { values } = parseArgs({ options: {
    cli: { type: "string" }, matcher: { type: "string" },
    typecheck: { type: "boolean" }, "pin-actions": { type: "boolean" },
  } });
  if (Boolean(values.cli) !== Boolean(values.matcher)) throw Error("supply both --cli and --matcher tarballs, or neither for the registry");
  const artifacts = values.cli ? { "spock-cli": realpathSync(resolve(values.cli)), "vitest-spock": realpathSync(resolve(values.matcher)) } : {};
  if (process.platform !== "linux" && process.platform !== "darwin") throw Error("the installed-consumer gate runs on Linux/macOS");
  const root = mkdtempSync(join(tmpdir(), "spock-consumers-"));
  try {
    const env = isolatedEnvironment(root);
    console.log(`Consumer E2E: ${values.cli ? "candidate tarballs" : "pinned public npm packages"}, ${process.platform}/${process.arch}, Node ${process.version}, Bun ${run(root, env, "bun", ["--version"]).stdout.trim()}`);
    const vitest = makeProject(root, "vitest", artifacts, env);
    const cliDigest = checkModel(vitest, env, "npm");
    console.log(`  installed vitest@${json(join(vitest, "node_modules/vitest/package.json")).version} + vitest-spock@${json(join(vitest, "node_modules/vitest-spock/package.json")).version}`);
    exercise(vitest, env, "Vitest");
    const plain = makeProject(root, "plain", artifacts, env);
    assert.equal(checkModel(plain, env, "Bun"), cliDigest, "Bun and npm installed different native checkers");
    exercise(plain, env, "Bun");
    exercise(plain, env, "Node");
    if (values["pin-actions"]) checkActionPins(plain, vitest, env);
    // The published v0.12.0 runtime works, but its declarations are order-sensitive.
    // Never waive the config-first TypeScript regression on candidate tarballs.
    if (values.cli || values.typecheck) {
      run(vitest, env, join(vitest, "node_modules/.bin/tsc"), ["--noEmit"]);
      console.log("  installed Vitest plugin and matcher typecheck (config first)");
    } else {
      console.log("  public-package runtime gate passed; use --typecheck to test declarations too");
    }
    // The v0.12.0 control predates the types subcommand; every release candidate must have it.
    if (values.cli) checkGeneratedTraceTypes(vitest, env);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

main();
