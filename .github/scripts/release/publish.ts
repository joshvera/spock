import { REPO, NPM, CRATES, type Manifest, type Decision, object, requireThat, reconcileBytes, latestDecision } from "./model";
import { hash, integrity, localFile, jsonRemote, type ReadRemote, type Runner, readRemote, run, verifyCargoPackages } from "./io";

export interface Providers { read: ReadRemote; run: Runner; env: Record<string, string | undefined>; sleep: (ms: number) => Promise<void> }
export const providers: Providers = { read: readRemote, run, env: Bun.env, sleep: ms => Bun.sleep(ms) };
const API = `https://api.github.com/repos/${REPO}`;

export async function npmState(manifest: Manifest, root: string, name: string, io: Providers): Promise<Decision> {
  const data = await jsonRemote(io.read, `https://registry.npmjs.org/${name}/${manifest.version}`, true);
  if (data === null) return "publish";
  const doc = object(data, "npm version"), dist = object(doc.dist, "npm dist");
  const url = `https://registry.npmjs.org/${name}/-/${name}-${manifest.version}.tgz`;
  requireThat(doc.name === name && doc.version === manifest.version && dist.tarball === url
    && dist.integrity === integrity(localFile(root, manifest.npm[name]!.path)), `npm metadata conflicts: ${name}`);
  const bytes = await io.read(url);
  requireThat(bytes, "missing published npm tarball");
  return reconcileBytes(manifest.npm[name]!, { kind: "present", bytes }, hash);
}
export async function npmLatest(manifest: Manifest, name: string, io: Providers): Promise<"keep" | "advance"> {
  const data = await jsonRemote(io.read, `https://registry.npmjs.org/-/package/${name}/dist-tags`, true);
  return latestDecision(manifest.version, data === null ? undefined : object(data, "npm tags").latest);
}
export async function crateState(manifest: Manifest, name: string, io: Providers): Promise<Decision> {
  const raw = await jsonRemote(io.read, `https://crates.io/api/v1/crates/${name}/${manifest.version}`, true);
  if (raw === null) return "publish";
  const doc = object(object(raw, "crate response").version, "crate version");
  requireThat(doc.crate === name && doc.num === manifest.version && doc.yanked === false
    && doc.checksum === manifest.crates[name]!.sha256, `crate identity/checksum conflicts: ${name}`);
  const url = `https://static.crates.io/crates/${name}/${name}-${manifest.version}.crate`;
  const bytes = await io.read(url);
  requireThat(bytes, "missing published crate bytes");
  return reconcileBytes(manifest.crates[name]!, { kind: "present", bytes }, hash);
}
interface Release { id: number; assets: Record<string, unknown>[] }
export async function githubState(manifest: Manifest, io: Providers): Promise<Release | null> {
  const raw = await jsonRemote(io.read, `${API}/releases/tags/${manifest.tag}`, true);
  if (raw === null) return null;
  const doc = object(raw, "GitHub release");
  requireThat(doc.tag_name === manifest.tag && doc.draft === false && doc.prerelease === false
    && typeof doc.id === "number" && Array.isArray(doc.assets), "GitHub release identity differs");
  const assets = doc.assets.map(a => object(a, "release asset"));
  const seen = new Set<string>();
  for (const asset of assets) {
    requireThat(typeof asset.name === "string" && !seen.has(asset.name), "duplicate asset name");
    seen.add(asset.name);
    const expected = manifest.archives[asset.name];
    requireThat(expected, "unexpected GitHub release asset; never delete automatically");
    const url = `https://github.com/${REPO}/releases/download/${manifest.tag}/${asset.name}`;
    requireThat(asset.state === "uploaded" && asset.size === expected.size
      && asset.digest === "sha256:" + expected.sha256 && asset.browser_download_url === url,
    `GitHub asset conflicts: ${asset.name}`);
    const bytes = await io.read(url);
    requireThat(bytes, "missing GitHub asset bytes");
    reconcileBytes(expected, { kind: "present", bytes }, hash);
  }
  return { id: doc.id, assets };
}
export async function bootstrapCrate(manifest: Manifest, states: Record<string, Decision>, io: Providers): Promise<"spock_lsp" | null> {
  let bootstrap: "spock_lsp" | null = null;
  for (const name of CRATES) {
    if (states[name] !== "publish") continue;
    const crate = await jsonRemote(io.read, `https://crates.io/api/v1/crates/${name}`, true);
    if (crate !== null) continue;
    requireThat(name === "spock_lsp", `unexpected unpublished crate ${name}; owner bootstrap required`);
    requireThat(io.env.SPOCK_LSP_BOOTSTRAP_TOKEN?.trim(), "spock_lsp needs owner-configured SPOCK_LSP_BOOTSTRAP_TOKEN for its legitimate first publication");
    bootstrap = "spock_lsp";
  }
  return bootstrap;
}
export async function reconcile(manifest: Manifest, root: string, io: Providers = providers) {
  const crates: Record<string, Decision> = {}, npm: Record<string, Decision> = {};
  // Inspect ALL required channels before mutating the first one.
  for (const name of CRATES) crates[name] = await crateState(manifest, name, io);
  const bootstrap = await bootstrapCrate(manifest, crates, io);
  for (const name of NPM) {
    npm[name] = await npmState(manifest, root, name, io);
    await npmLatest(manifest, name, io); // Never repair a superseded release backwards.
  }
  const latestRelease = await jsonRemote(io.read, `${API}/releases/latest`, true);
  if (latestRelease !== null) {
    const latest = object(latestRelease, "latest GitHub release").tag_name;
    requireThat(typeof latest === "string" && latest.startsWith("v"), "invalid latest GitHub tag");
    latestDecision(manifest.version, latest.slice(1));
  }
  const github = await githubState(manifest, io);
  return { crates, bootstrap, npm, githubAssets: github?.assets.map(a => a.name) ?? [] };
}
async function pollVerified(check: () => Promise<Decision>, io: Providers): Promise<void> {
  for (let attempt = 0; attempt < 30; attempt++) {
    if (await check() === "verified") return;
    await io.sleep(2_000);
  }
  throw new Error("registry propagation timed out; retain artifacts and resume this release");
}
const noOtherCredentials = {
  GH_TOKEN: undefined, NODE_AUTH_TOKEN: undefined, NPM_TOKEN: undefined, CARGO_REGISTRY_TOKEN: undefined,
  SPOCK_LSP_BOOTSTRAP_TOKEN: undefined, CLOUDFLARE_API_TOKEN: undefined,
};
export function cargoBatches(missing: string[], bootstrap: "spock_lsp" | null, metadata: unknown) {
  if (!bootstrap) return [{ names: missing, bootstrap: false }];
  const doc = object(metadata, "Cargo metadata");
  requireThat(Array.isArray(doc.packages), "Cargo metadata packages missing");
  const dependencies = new Map<string, string[]>();
  for (const raw of doc.packages) {
    const pkg = object(raw, "Cargo package");
    if (!CRATES.includes(pkg.name as typeof CRATES[number])) continue;
    requireThat(Array.isArray(pkg.dependencies), "Cargo dependencies missing");
    dependencies.set(String(pkg.name), pkg.dependencies.map(d => object(d, "Cargo dependency"))
      .filter(d => d.kind !== "dev" && CRATES.includes(d.name as typeof CRATES[number])).map(d => String(d.name)));
  }
  requireThat(dependencies.size === CRATES.length, "Cargo metadata inventory differs");
  const blocked = new Set<string>([bootstrap]);
  for (let changed = true; changed;) {
    changed = false;
    for (const [name, deps] of dependencies) if (!blocked.has(name) && deps.some(d => blocked.has(d))) {
      blocked.add(name); changed = true;
    }
  }
  return [
    { names: missing.filter(n => !blocked.has(n)), bootstrap: false },
    { names: [bootstrap], bootstrap: true },
    { names: missing.filter(n => n !== bootstrap && blocked.has(n)), bootstrap: false },
  ].filter(batch => batch.names.length > 0);
}
export async function publishCrates(manifest: Manifest, io: Providers = providers): Promise<void> {
  const states: Record<string, Decision> = {};
  for (const name of CRATES) states[name] = await crateState(manifest, name, io);
  const missing = CRATES.filter(name => states[name] === "publish");
  if (missing.length === 0) return;
  requireThat(io.env.CARGO_REGISTRY_TOKEN?.trim(), "crates.io OIDC token absent; publication is not complete");
  const bootstrap = await bootstrapCrate(manifest, states, io);
  const metadata = bootstrap ? JSON.parse((await io.run(["cargo", "gc", "metadata", "--no-deps", "--format-version", "1", "--locked"],
    { ...noOtherCredentials, CARGO_REGISTRY_TOKEN: undefined })).stdout) : null;
  for (const batch of cargoBatches(missing, bootstrap, metadata)) {
    const args = ["cargo", "gc", "publish", "--workspace", "--locked", "--registry", "crates-io"];
    for (const name of CRATES) if (!batch.names.includes(name)) args.push("--exclude", name);
    if (batch.bootstrap) {
      // Never hand the bootstrap credential to another selected package.
      requireThat(batch.names.length === 1 && batch.names[0] === "spock_lsp", "invalid bootstrap batch");
    }
    await io.run([...args, "--dry-run"], { ...noOtherCredentials, CARGO_REGISTRY_TOKEN: undefined });
    // Cargo repackages during publish. Compare this exact selection BEFORE upload,
    // then verify remote bytes afterwards; never allow dirty/no-verify packing.
    verifyCargoPackages(process.cwd(), manifest, batch.names);
    const token = batch.bootstrap ? io.env.SPOCK_LSP_BOOTSTRAP_TOKEN : io.env.CARGO_REGISTRY_TOKEN;
    await io.run(args, { ...noOtherCredentials, CARGO_REGISTRY_TOKEN: token });
    for (const name of batch.names) await pollVerified(() => crateState(manifest, name, io), io);
  }
}
export function requireNpmOidc(env: Record<string, string | undefined>): void {
  requireThat(env.ACTIONS_ID_TOKEN_REQUEST_TOKEN && env.ACTIONS_ID_TOKEN_REQUEST_URL,
    "npm OIDC unavailable; publication is not complete");
  requireThat(!env.NODE_AUTH_TOKEN && !env.NPM_TOKEN, "legacy npm token fallback is forbidden");
}
export async function publishNpm(manifest: Manifest, root: string, io: Providers = providers): Promise<void> {
  // Check the whole pair before publishing either one.
  const states = await Promise.all(NPM.map(async name => ({
    name, state: await npmState(manifest, root, name, io), latest: await npmLatest(manifest, name, io),
  })));
  if (states.every(s => s.state === "verified" && s.latest === "keep")) return;
  requireNpmOidc(io.env);
  requireThat((await io.run(["npm", "--version"], noOtherCredentials)).stdout === "11.21.0", "publisher requires pinned npm 11.21.0");
  for (const { name, state } of states) {
    if (state === "publish") {
      await io.run(["npm", "publish", manifest.npm[name]!.path, "--ignore-scripts", "--access", "public", "--provenance", "--registry=https://registry.npmjs.org/"], noOtherCredentials);
      await pollVerified(() => npmState(manifest, root, name, io), io);
    }
    if (await npmLatest(manifest, name, io) === "advance") {
      await io.run(["npm", "dist-tag", "add", `${name}@${manifest.version}`, "latest", "--registry=https://registry.npmjs.org/"], noOtherCredentials);
    }
    requireThat(await npmLatest(manifest, name, io) === "keep", `npm latest not verified: ${name}`);
  }
}
export async function publishGithub(manifest: Manifest, io: Providers = providers): Promise<void> {
  let release = await githubState(manifest, io);
  const names = Object.keys(manifest.archives);
  if (release && release.assets.length === names.length) return;
  requireThat(io.env.GH_TOKEN?.trim(), "GitHub release token absent");
  if (!release) {
    await io.run(["gh", "release", "create", manifest.tag, "--repo", REPO, "--verify-tag",
      "--title", manifest.tag, "--notes", `Spock ${manifest.version}\nSource: ${manifest.source}\nBuild: https://github.com/${REPO}/actions/runs/${manifest.runId}`]);
    release = await githubState(manifest, io);
    requireThat(release, "GitHub release creation was not observable");
  }
  const existing = new Set(release.assets.map(a => a.name));
  for (const name of names) {
    if (!existing.has(name)) {
      // No --clobber: an immutable-name race must fail, not overwrite.
      await io.run(["gh", "release", "upload", manifest.tag, manifest.archives[name]!.path, "--repo", REPO]);
    }
  }
  const complete = await githubState(manifest, io);
  requireThat(complete?.assets.length === names.length, "GitHub assets not complete");
}
