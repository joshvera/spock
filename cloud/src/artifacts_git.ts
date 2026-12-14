// Cloudflare Artifacts (`spock-findings` namespace) Git integration:
// - One Cloudflare Artifacts Git repository per verified finding
// - Worker pushes the self-contained 3-commit bundle (`base` -> `repro` -> `main`)
//   produced by the airgapped `VerifierSandbox` directly via Git Smart HTTP v1
//   (`git-receive-pack`), keeping `VerifierSandbox` at `enableInternet: false`
// - Mints short-lived repo-scoped `read` tokens for 1-click Agent Verification Prompts

import type { FindingRecord } from "./storage.ts";

export interface ArtifactsCreateRepoResultLike {
  readonly name: string;
  readonly remote: string;
  readonly defaultBranch?: string;
  readonly token: string;
}

export interface ArtifactsRepoInfoLike {
  readonly name: string;
  readonly remote: string;
  readonly defaultBranch?: string;
}

export interface ArtifactsCreateTokenResultLike {
  readonly plaintext: string;
  readonly expiresAt?: string | number;
}

export interface ArtifactsRepoLike {
  info(): Promise<ArtifactsRepoInfoLike>;
  createToken(scope?: "read" | "write", ttl?: number): Promise<ArtifactsCreateTokenResultLike>;
}

function disposeHandle(handle: unknown): void {
  const sym = (Symbol as unknown as { dispose?: symbol }).dispose;
  if (sym && handle && typeof (handle as Record<symbol, unknown>)[sym] === "function") {
    ((handle as Record<symbol, () => void>)[sym])();
  }
}

export interface ArtifactsBindingLike {
  create(
    name: string,
    opts?: { description?: string; readOnly?: boolean; setDefaultBranch?: string },
  ): Promise<ArtifactsCreateRepoResultLike>;
  get(name: string): Promise<ArtifactsRepoLike>;
}

export interface ParsedGitBundle {
  readonly version: string;
  readonly prerequisites: readonly string[];
  readonly refs: ReadonlyArray<{ readonly sha: string; readonly ref: string }>;
  readonly packBytes: Uint8Array;
}

const ZERO_OID = "0".repeat(40);
const HEX40 = /^[0-9a-f]{40}$/i;

export function findingArtifactRepoName(finding: Pick<FindingRecord, "id" | "bugSlug">): string {
  const slug = finding.bugSlug
    .toLowerCase()
    .replace(/[^a-z0-9-]+/g, "-")
    .replace(/-+/g, "-")
    .replace(/^-|-$/g, "")
    .slice(0, 44);
  const shortId = finding.id.toLowerCase().replace(/[^a-z0-9]/g, "").slice(0, 8) || "finding";
  const base = slug ? `${slug}-${shortId}` : `finding-${shortId}`;
  return base.replace(/^-+|-+$/g, "").slice(0, 60);
}

/** Parse a `# v2 git bundle` / `# v3 git bundle` into header refs + raw `PACK` payload. */
export function parseGitBundle(bytes: Uint8Array): ParsedGitBundle {
  // Locate the blank line terminating the bundle header (`\n\n` or `\r\n\r\n`).
  let headerEnd = -1;
  let packStart = -1;
  for (let i = 0; i + 1 < bytes.length; i++) {
    if (bytes[i] === 0x0a && bytes[i + 1] === 0x0a) {
      headerEnd = i;
      packStart = i + 2;
      break;
    }
    if (
      i + 3 < bytes.length &&
      bytes[i] === 0x0d &&
      bytes[i + 1] === 0x0a &&
      bytes[i + 2] === 0x0d &&
      bytes[i + 3] === 0x0a
    ) {
      headerEnd = i;
      packStart = i + 4;
      break;
    }
  }
  if (headerEnd === -1 || packStart === -1 || packStart + 4 > bytes.length) {
    throw new Error("Invalid git bundle: missing header terminator");
  }

  const headerText = new TextDecoder().decode(bytes.subarray(0, headerEnd));
  const lines = headerText.split(/\r?\n/);
  const version = lines[0]?.trim() ?? "";
  if (!version.startsWith("# v2 git bundle") && !version.startsWith("# v3 git bundle")) {
    throw new Error(`Unsupported git bundle header: ${version.slice(0, 40)}`);
  }

  const prerequisites: string[] = [];
  const refs: Array<{ sha: string; ref: string }> = [];
  for (let i = 1; i < lines.length; i++) {
    const line = lines[i].trim();
    if (!line || line.startsWith("@")) continue;
    if (line.startsWith("-")) {
      const sha = line.slice(1).split(/\s+/)[0] ?? "";
      if (HEX40.test(sha)) prerequisites.push(sha.toLowerCase());
      continue;
    }
    const sp = line.indexOf(" ");
    if (sp > 0) {
      const sha = line.slice(0, sp).toLowerCase();
      const ref = line.slice(sp + 1).trim();
      if (HEX40.test(sha) && ref) {
        refs.push({ sha, ref });
      }
    }
  }

  const packBytes = bytes.subarray(packStart);
  if (
    packBytes.length < 12 ||
    packBytes[0] !== 0x50 || // P
    packBytes[1] !== 0x41 || // A
    packBytes[2] !== 0x43 || // C
    packBytes[3] !== 0x4b // K
  ) {
    throw new Error("Invalid git bundle: payload does not start with PACK header");
  }

  return { version, prerequisites, refs, packBytes };
}

function encodePktLine(payload: string): Uint8Array {
  const enc = new TextEncoder().encode(payload);
  const len = enc.length + 4;
  if (len > 65520) throw new Error("pkt-line too long");
  const prefix = len.toString(16).padStart(4, "0");
  const out = new Uint8Array(len);
  out.set(new TextEncoder().encode(prefix), 0);
  out.set(enc, 4);
  return out;
}

/** Build a Git Smart HTTP v1 `git-receive-pack` request body from ref updates + raw PACK bytes. */
export function buildReceivePackBody(
  updates: ReadonlyArray<{ readonly oldSha: string; readonly newSha: string; readonly ref: string }>,
  packBytes: Uint8Array,
): Uint8Array {
  if (updates.length === 0) {
    throw new Error("No ref updates to push");
  }
  const chunks: Uint8Array[] = [];
  for (let i = 0; i < updates.length; i++) {
    const u = updates[i];
    const line =
      i === 0
        ? `${u.oldSha} ${u.newSha} ${u.ref}\0report-status\n`
        : `${u.oldSha} ${u.newSha} ${u.ref}\n`;
    chunks.push(encodePktLine(line));
  }
  chunks.push(new TextEncoder().encode("0000"));
  chunks.push(packBytes);

  let total = 0;
  for (const c of chunks) total += c.length;
  const body = new Uint8Array(total);
  let offset = 0;
  for (const c of chunks) {
    body.set(c, offset);
    offset += c.length;
  }
  return body;
}

/** Parse pkt-line ref advertisement from `GET <remote>/info/refs?service=git-receive-pack`. */
export function parseInfoRefs(body: string): Map<string, string> {
  const refs = new Map<string, string>();
  let i = 0;
  while (i + 4 <= body.length) {
    const lenHex = body.slice(i, i + 4);
    if (lenHex === "0000") {
      i += 4;
      continue;
    }
    const len = parseInt(lenHex, 16);
    if (!Number.isFinite(len) || len < 4 || i + len > body.length) break;
    const line = body.slice(i + 4, i + len);
    i += len;
    if (line.startsWith("#")) continue;
    const nul = line.indexOf("\0");
    const clean = (nul >= 0 ? line.slice(0, nul) : line).trim();
    const sp = clean.indexOf(" ");
    if (sp === 40) {
      const sha = clean.slice(0, 40).toLowerCase();
      const ref = clean.slice(41).trim();
      if (HEX40.test(sha) && ref && ref !== "capabilities^{}") {
        refs.set(ref, sha);
      }
    }
  }
  return refs;
}

export function buildAuthenticatedCloneUrl(remote: string, tokenPlaintext: string): string {
  // Artifacts tokens have format `art_v2_...?expires=<unix>`. Basic auth password uses the secret before `?expires=`.
  const secret = tokenPlaintext.split("?expires=")[0];
  const stripped = remote.replace(/^https?:\/\//i, "");
  const proto = remote.toLowerCase().startsWith("http://") ? "http://" : "https://";
  return `${proto}x:${secret}@${stripped}`;
}

async function createOrOpenFindingRepo(
  artifacts: ArtifactsBindingLike,
  repoName: string,
  description: string,
): Promise<{ remote: string; writeToken: string }> {
  try {
    const created = await artifacts.create(repoName, {
      description: description.slice(0, 200),
      readOnly: false,
      setDefaultBranch: "main",
    });
    return { remote: created.remote, writeToken: created.token };
  } catch {
    // Repo already exists (e.g. re-verify); open it and mint a short-lived write token.
    const repo = await artifacts.get(repoName);
    try {
      const [info, tok] = await Promise.all([repo.info(), repo.createToken("write", 600)]);
      return { remote: info.remote, writeToken: tok.plaintext };
    } finally {
      disposeHandle(repo);
    }
  }
}

export async function pushFindingBundleToArtifacts(
  artifacts: ArtifactsBindingLike,
  finding: Pick<FindingRecord, "id" | "bugSlug" | "repo" | "title">,
  bundleBytes: Uint8Array,
): Promise<{ repoName: string; remote: string }> {
  const parsed = parseGitBundle(bundleBytes);
  if (parsed.prerequisites.length > 0) {
    throw new Error(
      "Finding bundle is incremental (missing base commit); re-verify finding to generate a self-contained Artifacts repository",
    );
  }
  if (parsed.refs.length === 0) {
    throw new Error("Finding bundle contains no refs");
  }

  const repoName = findingArtifactRepoName(finding);
  const { remote, writeToken } = await createOrOpenFindingRepo(
    artifacts,
    repoName,
    `${finding.repo}: ${finding.title}`,
  );
  const remoteBase = remote.replace(/\/+$/, "");

  // Discover existing refs on the remote (empty for newly created repos).
  const advRes = await fetch(`${remoteBase}/info/refs?service=git-receive-pack`, {
    method: "GET",
    headers: { authorization: `Bearer ${writeToken}` },
  });
  if (!advRes.ok) {
    const txt = await advRes.text().catch(() => "");
    throw new Error(`Artifacts info/refs failed (HTTP ${advRes.status}): ${txt.slice(0, 200)}`);
  }
  const existingRefs = parseInfoRefs(await advRes.text());

  // Normalize refs: ensure `refs/heads/main` always exists (pointing to main or first ref).
  const refMap = new Map<string, string>();
  for (const r of parsed.refs) {
    if (r.ref.startsWith("refs/heads/")) {
      refMap.set(r.ref, r.sha);
    }
  }
  if (!refMap.has("refs/heads/main")) {
    const fallback = parsed.refs[0];
    if (fallback) refMap.set("refs/heads/main", fallback.sha);
  }

  const updates: Array<{ oldSha: string; newSha: string; ref: string }> = [];
  for (const [ref, newSha] of refMap.entries()) {
    const oldSha = existingRefs.get(ref) ?? ZERO_OID;
    if (oldSha === newSha) continue;
    updates.push({ oldSha, newSha, ref });
  }

  if (updates.length > 0) {
    const body = buildReceivePackBody(updates, parsed.packBytes);
    const pushRes = await fetch(`${remoteBase}/git-receive-pack`, {
      method: "POST",
      headers: {
        authorization: `Bearer ${writeToken}`,
        "content-type": "application/x-git-receive-pack-request",
        accept: "application/x-git-receive-pack-result",
      },
      body: new Blob([body as unknown as BlobPart]),
    });
    const pushText = await pushRes.text().catch(() => "");
    if (!pushRes.ok) {
      throw new Error(
        `Artifacts git-receive-pack failed (HTTP ${pushRes.status}): ${pushText.slice(0, 300)}`,
      );
    }
    if (!pushText.includes("unpack ok")) {
      throw new Error(`Artifacts git-receive-pack did not confirm unpack ok: ${pushText.slice(0, 300)}`);
    }
  }

  return { repoName, remote: remoteBase };
}

export async function mintFindingReadClone(
  artifacts: ArtifactsBindingLike,
  repoName: string,
  ttlSeconds = 86400,
): Promise<{
  repoName: string;
  remote: string;
  cloneUrl: string;
  token: string;
  expiresAt: string;
}> {
  const repo = await artifacts.get(repoName);
  try {
    const [info, tok] = await Promise.all([
      repo.info(),
      repo.createToken("read", ttlSeconds),
    ]);
    const expiresAt =
      typeof tok.expiresAt === "string"
        ? tok.expiresAt
        : typeof tok.expiresAt === "number"
          ? new Date(tok.expiresAt * (tok.expiresAt < 1e12 ? 1000 : 1)).toISOString()
          : new Date(Date.now() + ttlSeconds * 1000).toISOString();
    return {
      repoName: info.name,
      remote: info.remote,
      cloneUrl: buildAuthenticatedCloneUrl(info.remote, tok.plaintext),
      token: tok.plaintext,
      expiresAt,
    };
  } finally {
    disposeHandle(repo);
  }
}

export function severityToPriority(sev: FindingRecord["severity"]): string {
  switch (sev) {
    case "critical":
      return "P0";
    case "high":
      return "P1";
    case "medium":
      return "P2";
    default:
      return "P3";
  }
}

export function buildAgentReproPrompt(opts: {
  finding: FindingRecord;
  cloneUrl?: string | null;
  remote?: string | null;
  expiresAt?: string | null;
  reproPatch?: string;
  fixPatch?: string;
}): string {
  const { finding, cloneUrl, expiresAt, reproPatch, fixPatch } = opts;
  const prio = severityToPriority(finding.severity);
  const dirName = `repro-${finding.bugSlug}`;

  const lines: string[] = [
    `Verify and review this Spock DST bug finding and proposed fix:`,
    ``,
  ];
  if (finding.securityTriage?.disclosurePath === "private_advisory") {
    lines.push(
      `> **SECURITY DISCLOSURE WARNING (Clef-2: \`${finding.securityTriage.vulnerabilityClass}\`, ${Math.round(finding.securityTriage.advisoryProbability * 100)}% private advisory):**`,
      `> Do **NOT** open a public GitHub issue or public PR first. Disclose privately via a GitHub Security Advisory or the project's security contact.`,
      ``,
    );
  }
  lines.push(
    `- **Title**: ${finding.title}`,
    `- **Priority**: ${prio} (${finding.severity})`,
    `- **Target**: \`${finding.repo}\` @ \`${finding.baseSha}\` (${finding.ecosystem})`,
    `- **Attributed to**: \`${finding.attributedTo ?? finding.user}\``,
    ...(finding.submittedBy && finding.submittedBy !== (finding.attributedTo ?? finding.user)
      ? [`- **Submitted by**: \`${finding.submittedBy}\``]
      : []),
    `- **Repro command**: \`${finding.reproCmd}\``,
  );
  if (finding.spockReplayCmd) {
    lines.push(`- **Spock replay**: \`${finding.spockReplayCmd}\``);
  }
  lines.push(``);

  if (cloneUrl) {
    lines.push(
      `### 1. Clone the finding repository (read-only token${expiresAt ? `, expires ${expiresAt}` : ""})`,
      ``,
      `The repository contains 3 commits on \`main\`: \`base\` → \`repro\` (Commit 1: failing test) → \`main\` (Commit 2: minimal fix).`,
      ``,
      "```bash",
      `git -c credential.helper= clone "${cloneUrl}" ${dirName}`,
      `cd ${dirName}`,
      `git log --oneline -n 3`,
      "```",
      ``,
      `### 2. Verify Commit 1 reproduces the bug (must FAIL)`,
      ``,
      "```bash",
      `git checkout origin/repro`,
      finding.reproCmd,
      "```",
      ``,
      `### 3. Verify Commit 2 fixes the bug (must PASS)`,
      ``,
      "```bash",
      `git checkout main`,
      finding.reproCmd,
      "```",
    );
  } else {
    const githubClone = `https://github.com/${finding.repo}.git`;
    lines.push(
      `### 1. Clone upstream and check out base commit`,
      ``,
      "```bash",
      `git clone "${githubClone}" ${dirName}`,
      `cd ${dirName}`,
      `git checkout ${finding.baseSha}`,
      "```",
      ``,
      `### 2. Apply \`01-repro.patch\` and confirm it FAILS`,
      ``,
      "```diff",
      (reproPatch ?? "").trim(),
      "```",
      ``,
      `Run \`${finding.reproCmd}\` and confirm it fails and reproduces the bug.`,
      ``,
      `### 3. Apply \`02-fix.patch\` and confirm it PASSES`,
      ``,
      "```diff",
      (fixPatch ?? "").trim(),
      "```",
      ``,
      `Run \`${finding.reproCmd}\` and confirm it now passes.`,
    );
  }

  lines.push(
    ``,
    `### 4. Review & report back`,
    ``,
    `1. Confirm whether Commit 1 genuinely reproduces a real bug (not a test artifact or invalid API usage).`,
    `2. Inspect Commit 2 (\`git show main\`) for correctness, edge cases, regressions, and minimal diff quality.`,
    `3. Run the relevant upstream test suite and report your verdict (ready for PR vs needs changes).`,
  );

  return lines.join("\n");
}
