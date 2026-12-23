import { afterAll, describe, expect, test } from "bun:test";
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { ARCHIVES, CRATES, NPM, OUTPUT, parseManifest, type Manifest } from "./model";
import { identity, integrity, readRemote } from "./io";
import { publishNpm, type Providers } from "./publish";

const roots: string[] = [];
afterAll(() => { for (const root of roots) rmSync(root, { recursive: true, force: true }); });
const artifact = new TextEncoder().encode("exact tested artifact");
const name = "vitest-spock", version = "0.20.0";
const oidc = { ACTIONS_ID_TOKEN_REQUEST_TOKEN: "fixture-only", ACTIONS_ID_TOKEN_REQUEST_URL: "https://fixture.actions.githubusercontent.com" };
function fixture() {
  const root = mkdtempSync(join(tmpdir(), "spock-npm-visibility-"));
  roots.push(root);
  const file = (path: string) => {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), artifact);
    return identity(root, path);
  };
  const manifest = parseManifest({
    schema: 1, tag: "v" + version, version, source: "a".repeat(40), runId: "41", stagingAttempt: "1",
    archives: Object.fromEntries(ARCHIVES.map(n => [n, file(`${OUTPUT}/archives/${n}`)])),
    npm: Object.fromEntries(NPM.map(n => [n, file(`${OUTPUT}/npm-tarballs/${n}.tgz`)])),
    crates: Object.fromEntries(CRATES.map(n => [n, file(`${OUTPUT}/crates/${n}-${version}.crate`)])),
  });
  return { root, manifest };
}
const tarballUrl = (pkg: string) => `https://registry.npmjs.org/${pkg}/-/${pkg}-${version}.tgz`;
const metadata = (pkg: string) => ({ name: pkg, version, dist: { tarball: tarballUrl(pkg), integrity: integrity(artifact) } });
const json = (value: unknown) => new Response(JSON.stringify(value));
type Resource = "metadata" | "tarball";

/** Exercises the real HTTP404 handling without network, credentials, subprocesses or real delays. */
function registry(manifest: Manifest, existing = false) {
  const commands: string[][] = [], sleeps: number[] = [];
  const checks: Record<Resource, number> = { metadata: 0, tarball: 0 };
  let uploaded = false;
  const fake = {
    commands, sleeps, checks,
    confirmation: (_resource: Resource, _attempt: number): Response | undefined => undefined,
    preflight: (_resource: Resource): Response | undefined => undefined,
    fetch: async (url: string): Promise<Response> => {
      for (const pkg of NPM) {
        if (url === `https://registry.npmjs.org/-/package/${pkg}/dist-tags`) return json({ latest: version });
        const resource = url === `https://registry.npmjs.org/${pkg}/${version}` ? "metadata"
          : url === tarballUrl(pkg) ? "tarball" : null;
        if (!resource) continue;
        if (pkg === name) {
          if (uploaded) {
            checks[resource]++;
            const response = fake.confirmation(resource, checks[resource]);
            if (response) return response;
          } else {
            const response = fake.preflight(resource);
            if (response) return response;
            if (!existing && resource === "metadata") return new Response("not visible", { status: 404 });
          }
        }
        return resource === "metadata" ? json(metadata(pkg)) : new Response(artifact);
      }
      throw new Error("unmocked URL: " + url);
    },
    io: {
      env: existing ? {} : oidc,
      read: (url, missing) => readRemote(url, missing, null),
      sleep: async ms => { sleeps.push(ms); },
      run: async (args, env) => {
        commands.push(args);
        expect(env?.NODE_AUTH_TOKEN).toBeUndefined();
        expect(env?.NPM_TOKEN).toBeUndefined();
        if (args[1] === "publish") {
          expect(args[2]).toBe(manifest.npm[name]!.path);
          expect(args).toContain("--provenance");
          expect(args).toContain("--ignore-scripts");
          expect(uploaded).toBe(false);
          uploaded = true;
        } else expect(args).toEqual(["npm", "--version"]);
        return { exitCode: 0, stdout: "11.21.0" };
      },
    } satisfies Providers,
  };
  return fake;
}
async function usingRegistry(fake: ReturnType<typeof registry>, check: () => Promise<void>) {
  const original = globalThis.fetch;
  globalThis.fetch = Object.assign(async (input: string | URL | Request) => fake.fetch(String(input)), { preconnect: () => {} });
  try { await check(); } finally { globalThis.fetch = original; }
}

for (const resource of ["metadata", "tarball"] as const) {
  describe(`npm post-upload ${resource} visibility`, () => {
    test("delayed HTTP404 then exact tested bytes succeeds with backoff and only one upload", async () => {
      const { root, manifest } = fixture(), fake = registry(manifest);
      fake.confirmation = (kind, attempt) => kind === resource && attempt <= 2 ? new Response("not visible", { status: 404 }) : undefined;
      await usingRegistry(fake, async () => { await publishNpm(manifest, root, fake.io); });
      expect(fake.checks[resource]).toBe(3);
      expect(fake.sleeps).toEqual([1_000, 2_000]);
      expect(fake.commands.filter(args => args[1] === "publish")).toHaveLength(1);
      expect(fake.checks.tarball).toBeGreaterThan(0);
    });
    test("persistent HTTP404 exhausts a bounded budget, never accepts absence or uploads again", async () => {
      const { root, manifest } = fixture(), fake = registry(manifest);
      fake.confirmation = kind => kind === resource ? new Response("not visible", { status: 404 }) : undefined;
      await usingRegistry(fake, async () => {
        await expect(publishNpm(manifest, root, fake.io)).rejects.toThrow(`npm upload not visible: ${name}@${version} after 32 verification attempts`);
      });
      expect(fake.checks[resource]).toBe(32);
      expect(fake.sleeps).toEqual([1_000, 2_000, 4_000, 8_000, 16_000, ...Array(26).fill(30_000)]);
      expect(fake.sleeps.reduce((sum, ms) => sum + ms, 0)).toBe(811_000);
      expect(fake.commands.filter(args => args[1] === "publish")).toHaveLength(1);
    });
    for (const status of [401, 403, 409, 429, 500, 503]) {
      test(`HTTP ${status} fails immediately, not a visibility retry`, async () => {
        const { root, manifest } = fixture(), fake = registry(manifest);
        fake.confirmation = kind => kind === resource ? new Response("failed", { status }) : undefined;
        await usingRegistry(fake, async () => { await expect(publishNpm(manifest, root, fake.io)).rejects.toThrow(`HTTP ${status}`); });
        expect(fake.checks[resource]).toBe(1);
        expect(fake.sleeps).toEqual([]);
      });
    }
  });
}

describe("npm visibility retries preserve fail-closed validation", () => {
  for (const field of ["name", "version", "tarball", "integrity"] as const) {
    test(`visible metadata with wrong ${field} fails without retries`, async () => {
      const { root, manifest } = fixture(), fake = registry(manifest);
      const doc = metadata(name);
      if (field === "name" || field === "version") doc[field] = "wrong";
      else doc.dist[field] = "wrong";
      fake.confirmation = kind => kind === "metadata" ? json(doc) : undefined;
      await usingRegistry(fake, async () => { await expect(publishNpm(manifest, root, fake.io)).rejects.toThrow("npm metadata conflicts"); });
      expect(fake.sleeps).toEqual([]);
      expect(fake.checks.tarball).toBe(0);
    });
  }
  for (const wrong of [new Uint8Array(artifact.length).fill(1), new Uint8Array([1])]) {
    test(`visible tarball with wrong ${wrong.length === artifact.length ? "digest" : "size"} fails without retries`, async () => {
      const { root, manifest } = fixture(), fake = registry(manifest);
      fake.confirmation = kind => kind === "tarball" ? new Response(wrong) : undefined;
      await usingRegistry(fake, async () => { await expect(publishNpm(manifest, root, fake.io)).rejects.toThrow("published artifact conflicts"); });
      expect(fake.sleeps).toEqual([]);
      expect(fake.checks.tarball).toBe(1);
    });
  }
  for (const existing of [false, true]) {
    test(`HTTP200 JSON null is malformed metadata, not absence (${existing ? "preflight" : "confirmation"})`, async () => {
      const { root, manifest } = fixture(), fake = registry(manifest, existing);
      if (existing) fake.preflight = kind => kind === "metadata" ? json(null) : undefined;
      else fake.confirmation = kind => kind === "metadata" ? json(null) : undefined;
      await usingRegistry(fake, async () => { await expect(publishNpm(manifest, root, fake.io)).rejects.toThrow("invalid npm version"); });
      expect(fake.sleeps).toEqual([]);
      expect(fake.checks.metadata).toBe(existing ? 0 : 1);
      if (existing) expect(fake.commands).toEqual([]);
    });
  }
  for (const resource of ["metadata", "tarball"] as const) {
    test(`transport failure reading ${resource} is not retried`, async () => {
      const { root, manifest } = fixture(), fake = registry(manifest);
      fake.confirmation = kind => { if (kind === resource) throw new Error("fixture network failure"); return undefined; };
      await usingRegistry(fake, async () => { await expect(publishNpm(manifest, root, fake.io)).rejects.toThrow("fixture network failure"); });
      expect(fake.sleeps).toEqual([]);
      expect(fake.checks[resource]).toBe(1);
    });
  }
  test("malformed JSON is not retried", async () => {
    const { root, manifest } = fixture(), fake = registry(manifest);
    fake.confirmation = kind => kind === "metadata" ? new Response("{") : undefined;
    await usingRegistry(fake, async () => { await expect(publishNpm(manifest, root, fake.io)).rejects.toThrow(); });
    expect(fake.sleeps).toEqual([]);
    expect(fake.checks.metadata).toBe(1);
  });
  test("a conflict after a retryable 404 still stops immediately", async () => {
    const { root, manifest } = fixture(), fake = registry(manifest);
    fake.confirmation = (kind, attempt) => kind === "tarball" ? attempt === 1
      ? new Response("not visible", { status: 404 }) : new Response(new Uint8Array([1])) : undefined;
    await usingRegistry(fake, async () => { await expect(publishNpm(manifest, root, fake.io)).rejects.toThrow("published artifact conflicts"); });
    expect(fake.sleeps).toEqual([1_000]);
    expect(fake.checks.tarball).toBe(2);
  });
  test("auth failure after a retryable 404 still stops immediately", async () => {
    const { root, manifest } = fixture(), fake = registry(manifest);
    fake.confirmation = (kind, attempt) => kind === "tarball"
      ? new Response("failed", { status: attempt === 1 ? 404 : 403 }) : undefined;
    await usingRegistry(fake, async () => { await expect(publishNpm(manifest, root, fake.io)).rejects.toThrow("HTTP 403"); });
    expect(fake.sleeps).toEqual([1_000]);
    expect(fake.checks.tarball).toBe(2);
  });
  test("a failed upload never enters confirmation or retries publication", async () => {
    const { root, manifest } = fixture(), fake = registry(manifest);
    fake.io.run = async args => {
      fake.commands.push(args);
      if (args[1] === "publish") throw new Error("fixture upload failure");
      return { exitCode: 0, stdout: "11.21.0" };
    };
    await usingRegistry(fake, async () => { await expect(publishNpm(manifest, root, fake.io)).rejects.toThrow("fixture upload failure"); });
    expect(fake.checks).toEqual({ metadata: 0, tarball: 0 });
    expect(fake.sleeps).toEqual([]);
    expect(fake.commands.filter(args => args[1] === "publish")).toHaveLength(1);
  });
  test("pre-mutation missing tarball remains a hard failure for the entire package set", async () => {
    const { root, manifest } = fixture(), fake = registry(manifest, true);
    fake.preflight = kind => kind === "tarball" ? new Response("missing", { status: 404 }) : undefined;
    await usingRegistry(fake, async () => { await expect(publishNpm(manifest, root, fake.io)).rejects.toThrow("HTTP 404"); });
    expect(fake.commands).toEqual([]);
    expect(fake.sleeps).toEqual([]);
  });
  test("already published exact packages skip all npm commands without OIDC", async () => {
    const { root, manifest } = fixture(), fake = registry(manifest, true);
    await usingRegistry(fake, async () => { await publishNpm(manifest, root, fake.io); });
    expect(fake.commands).toEqual([]);
    expect(fake.sleeps).toEqual([]);
  });
});
