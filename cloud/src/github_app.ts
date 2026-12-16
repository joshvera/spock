// GitHub App (`spock-for-github[bot]`, App ID 6240955) authentication, webhook HMAC verification,
// Private GHSA Draft submission, Issue creation, and exact 2-commit Git Data API PR creation.
//
// Pure WebCrypto (zero Node-only crypto deps) — runs natively in Cloudflare Workers & Node 22+.

import { constantTimeEqual } from "./protocol.ts";
import { SPOCK_CLOUD_COAUTHOR_TRAILER, SPOCK_GITHUB_APP_ID } from "./repo_vetting.ts";
import type { PortalMaintainedRepo } from "./storage.ts";

export interface GithubAppConfig {
  readonly appId: number | string;
  readonly privateKeyPem: string;
  readonly fetchImpl?: typeof fetch;
}

export interface GithubPrFeedbackSnapshot {
  readonly prState: "open" | "closed";
  readonly merged: boolean;
  readonly headSha: string;
  readonly headRef: string;
  readonly baseRef: string;
  readonly reviews: ReadonlyArray<{
    readonly id: number;
    readonly author: string;
    readonly state: string;
    readonly body: string;
    readonly submittedAt: string;
  }>;
  readonly reviewComments: ReadonlyArray<{
    readonly id: number;
    readonly author: string;
    readonly path: string;
    readonly line: number | null;
    readonly body: string;
    readonly diffHunk: string;
    readonly createdAt: string;
    readonly inReplyToId?: number;
  }>;
  readonly issueComments: ReadonlyArray<{
    readonly id: number;
    readonly author: string;
    readonly body: string;
    readonly createdAt: string;
  }>;
  readonly checkRuns: ReadonlyArray<{
    readonly id: number;
    readonly name: string;
    readonly status: string;
    readonly conclusion: string | null;
    readonly htmlUrl: string;
    readonly outputTitle: string;
    readonly outputSummary: string;
  }>;
}

function base64UrlEncode(bytes: Uint8Array): string {
  let bin = "";
  for (let i = 0; i < bytes.length; i++) bin += String.fromCharCode(bytes[i]);
  return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "");
}

function base64Decode(b64: string): Uint8Array {
  const clean = b64.replace(/\s+/g, "");
  const bin = atob(clean);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

function derLength(len: number): Uint8Array {
  if (len < 0x80) return new Uint8Array([len]);
  const bytes: number[] = [];
  let n = len;
  while (n > 0) {
    bytes.unshift(n & 0xff);
    n >>= 8;
  }
  return new Uint8Array([0x80 | bytes.length, ...bytes]);
}

function concatBytes(...parts: readonly Uint8Array[]): Uint8Array {
  const total = parts.reduce((acc, p) => acc + p.length, 0);
  const out = new Uint8Array(total);
  let off = 0;
  for (const p of parts) {
    out.set(p, off);
    off += p.length;
  }
  return out;
}

/**
 * Convert a GitHub App PEM private key (PKCS#1 `BEGIN RSA PRIVATE KEY` or PKCS#8 `BEGIN PRIVATE KEY`)
 * into PKCS#8 DER bytes suitable for WebCrypto `crypto.subtle.importKey("pkcs8", ...)`.
 */
export function pemToPkcs8Der(pem: string): Uint8Array {
  const trimmed = pem.replace(/\\n/g, "\n").trim();
  const isPkcs1 = trimmed.includes("BEGIN RSA PRIVATE KEY");
  const isPkcs8 = trimmed.includes("BEGIN PRIVATE KEY");
  if (!isPkcs1 && !isPkcs8) {
    throw new Error("Unsupported PEM format: expected RSA PRIVATE KEY (PKCS#1) or PRIVATE KEY (PKCS#8)");
  }
  const b64 = trimmed
    .replace(/-----BEGIN [A-Z ]+-----/g, "")
    .replace(/-----END [A-Z ]+-----/g, "")
    .replace(/\s+/g, "");
  const raw = base64Decode(b64);
  if (isPkcs8) return raw;

  // Wrap PKCS#1 RSAPrivateKey DER inside PKCS#8 PrivateKeyInfo:
  // SEQUENCE { INTEGER 0, SEQUENCE { OID rsaEncryption, NULL }, OCTET STRING <pkcs1> }
  const version = new Uint8Array([0x02, 0x01, 0x00]);
  const algId = new Uint8Array([
    0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00,
  ]);
  const octet = concatBytes(new Uint8Array([0x04]), derLength(raw.length), raw);
  const body = concatBytes(version, algId, octet);
  return concatBytes(new Uint8Array([0x30]), derLength(body.length), body);
}

/** Mint a short-lived RS256 JWT for GitHub App authentication (valid 9 minutes). */
export async function signGithubAppJwt(
  appId: number | string = SPOCK_GITHUB_APP_ID,
  privateKeyPem: string,
  nowSec = Math.floor(Date.now() / 1000),
): Promise<string> {
  const pkcs8 = pemToPkcs8Der(privateKeyPem);
  const keyBuf = new Uint8Array(pkcs8.byteLength);
  keyBuf.set(pkcs8);
  const key = await crypto.subtle.importKey(
    "pkcs8",
    keyBuf,
    { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const enc = new TextEncoder();
  const header = base64UrlEncode(enc.encode(JSON.stringify({ alg: "RS256", typ: "JWT" })));
  const payload = base64UrlEncode(
    enc.encode(
      JSON.stringify({
        iat: nowSec - 60,
        exp: nowSec + 540,
        iss: String(appId),
      }),
    ),
  );
  const signingInput = `${header}.${payload}`;
  const sig = new Uint8Array(
    await crypto.subtle.sign("RSASSA-PKCS1-v1_5", key, enc.encode(signingInput)),
  );
  return `${signingInput}.${base64UrlEncode(sig)}`;
}

/** Constant-time verification of GitHub webhook `X-Hub-Signature-256` (`sha256=<hex>`). */
export async function verifyGithubWebhookSignature(
  payloadBytes: Uint8Array,
  signatureHeader: string | null | undefined,
  webhookSecret: string,
): Promise<boolean> {
  if (!signatureHeader || !signatureHeader.startsWith("sha256=") || !webhookSecret) {
    return false;
  }
  const providedHex = signatureHeader.slice("sha256=".length).trim().toLowerCase();
  if (!/^[0-9a-f]{64}$/.test(providedHex)) return false;

  const key = await crypto.subtle.importKey(
    "raw",
    new TextEncoder().encode(webhookSecret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const bodyCopy = new Uint8Array(payloadBytes.byteLength);
  bodyCopy.set(payloadBytes);
  const mac = new Uint8Array(await crypto.subtle.sign("HMAC", key, bodyCopy));
  let expectedHex = "";
  for (let i = 0; i < mac.length; i++) expectedHex += mac[i].toString(16).padStart(2, "0");
  return constantTimeEqual(providedHex, expectedHex);
}

const installationTokenCache = new Map<string, { token: string; expiresAtMs: number }>();

async function ghFetch<T>(
  url: string,
  token: string,
  opts?: { method?: string; body?: unknown; fetchImpl?: typeof fetch; accept?: string },
): Promise<T> {
  const fetchImpl = opts?.fetchImpl ?? fetch;
  const res = await fetchImpl(url, {
    method: opts?.method ?? "GET",
    headers: {
      accept: opts?.accept ?? "application/vnd.github+json",
      authorization: `Bearer ${token}`,
      "user-agent": "spock-for-github/0.18",
      "x-github-api-version": "2022-11-28",
      ...(opts?.body !== undefined ? { "content-type": "application/json" } : {}),
    },
    ...(opts?.body !== undefined ? { body: JSON.stringify(opts.body) } : {}),
    signal: AbortSignal.timeout(20_000),
  });
  const text = await res.text();
  if (!res.ok) {
    throw new Error(`GitHub API ${opts?.method ?? "GET"} ${url} failed (${res.status}): ${text.slice(0, 400)}`);
  }
  if (!text) return {} as T;
  return JSON.parse(text) as T;
}

/** Look up the GitHub App installation ID for `owner/repo` (null if not installed). */
export async function findRepoInstallationId(
  cfg: GithubAppConfig,
  repo: string,
): Promise<number | null> {
  const jwt = await signGithubAppJwt(cfg.appId, cfg.privateKeyPem);
  const fetchImpl = cfg.fetchImpl ?? fetch;
  const res = await fetchImpl(`https://api.github.com/repos/${repo}/installation`, {
    headers: {
      accept: "application/vnd.github+json",
      authorization: `Bearer ${jwt}`,
      "user-agent": "spock-for-github/0.18",
      "x-github-api-version": "2022-11-28",
    },
    signal: AbortSignal.timeout(15_000),
  });
  if (res.status === 404) return null;
  if (!res.ok) {
    throw new Error(`GitHub installation lookup failed (${res.status}): ${(await res.text()).slice(0, 300)}`);
  }
  const body = (await res.json()) as { id?: number };
  return typeof body.id === "number" ? body.id : null;
}

/** Mint (and briefly cache) an installation access token for `spock-for-github[bot]`. */
export async function getInstallationToken(
  cfg: GithubAppConfig,
  installationId: number,
): Promise<string> {
  const cacheKey = `${cfg.appId}:${installationId}`;
  const cached = installationTokenCache.get(cacheKey);
  if (cached && cached.expiresAtMs - Date.now() > 120_000) {
    return cached.token;
  }
  const jwt = await signGithubAppJwt(cfg.appId, cfg.privateKeyPem);
  const out = await ghFetch<{ token: string; expires_at?: string }>(
    `https://api.github.com/app/installations/${installationId}/access_tokens`,
    jwt,
    { method: "POST", fetchImpl: cfg.fetchImpl },
  );
  const exp = out.expires_at ? Date.parse(out.expires_at) : Date.now() + 50 * 60_000;
  installationTokenCache.set(cacheKey, { token: out.token, expiresAtMs: exp });
  return out.token;
}

/** Create a Private GitHub Security Advisory (GHSA) draft on `owner/repo` (never public). */
export async function createPrivateGhsaDraft(
  token: string,
  repo: string,
  payload: {
    readonly summary: string;
    readonly description: string;
    readonly severity: "low" | "medium" | "high" | "critical";
    readonly cweIds?: readonly string[];
  },
  fetchImpl?: typeof fetch,
): Promise<{ ghsaId: string; htmlUrl: string }> {
  const out = await ghFetch<{ ghsa_id: string; html_url: string }>(
    `https://api.github.com/repos/${repo}/security-advisories`,
    token,
    {
      method: "POST",
      fetchImpl,
      body: {
        summary: payload.summary.slice(0, 1024),
        description: payload.description,
        severity: payload.severity,
        ...(payload.cweIds && payload.cweIds.length > 0 ? { cwe_ids: payload.cweIds } : {}),
      },
    },
  );
  return { ghsaId: out.ghsa_id, htmlUrl: out.html_url };
}

/** Create a GitHub Issue (for App-installed repos before opening the linked fix PR). */
export async function createGithubIssue(
  token: string,
  repo: string,
  payload: { readonly title: string; readonly body: string; readonly labels?: readonly string[] },
  fetchImpl?: typeof fetch,
): Promise<{ number: number; htmlUrl: string }> {
  const out = await ghFetch<{ number: number; html_url: string }>(
    `https://api.github.com/repos/${repo}/issues`,
    token,
    {
      method: "POST",
      fetchImpl,
      body: {
        title: payload.title,
        body: payload.body,
        ...(payload.labels && payload.labels.length > 0 ? { labels: payload.labels } : {}),
      },
    },
  );
  return { number: out.number, htmlUrl: out.html_url };
}

/** Apply a single-file unified diff patch cleanly to `originalText` (empty string for new files). */
export function applySingleFileUnifiedDiff(originalText: string, filePatch: string): string {
  const patchLines = filePatch.replace(/\r\n/g, "\n").split("\n");
  const hasHunks = patchLines.some((l) => l.startsWith("@@ "));
  if (!hasHunks) return originalText;

  const hadTrailingNewline = originalText.endsWith("\n");
  const origLines =
    originalText.length === 0
      ? []
      : (hadTrailingNewline ? originalText.slice(0, -1) : originalText).split("\n");

  const result: string[] = [];
  let origIdx = 0;
  let i = 0;
  let newFileNoTrailingNewline = false;

  while (i < patchLines.length) {
    const line = patchLines[i];
    const m = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(line);
    if (!m) {
      i++;
      continue;
    }
    const oldStart = Number(m[1]);
    const targetOrigIdx = oldStart === 0 ? 0 : oldStart - 1;
    while (origIdx < targetOrigIdx && origIdx < origLines.length) {
      result.push(origLines[origIdx++]);
    }
    i++;
    while (i < patchLines.length && !patchLines[i].startsWith("@@ ") && !patchLines[i].startsWith("diff --git ")) {
      const h = patchLines[i];
      if (h === "\\ No newline at end of file") {
        newFileNoTrailingNewline = true;
        i++;
        continue;
      }
      if (h.startsWith("+")) {
        result.push(h.slice(1));
      } else if (h.startsWith("-")) {
        const expected = h.slice(1);
        const actual = origLines[origIdx];
        if (actual !== expected) {
          throw new Error(
            `Unified diff hunk mismatch at line ${origIdx + 1}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`,
          );
        }
        origIdx++;
      } else if (h.startsWith(" ")) {
        const expected = h.slice(1);
        const actual = origLines[origIdx];
        if (actual !== expected) {
          throw new Error(
            `Unified diff context mismatch at line ${origIdx + 1}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`,
          );
        }
        result.push(actual);
        origIdx++;
      } else if (h === "" && i === patchLines.length - 1) {
        // trailing split empty line
      }
      i++;
    }
  }

  while (origIdx < origLines.length) {
    result.push(origLines[origIdx++]);
  }
  if (result.length === 0) return "";
  return newFileNoTrailingNewline ? result.join("\n") : `${result.join("\n")}\n`;
}

export interface FilePatchSection {
  readonly path: string;
  readonly isDelete: boolean;
  readonly isNew: boolean;
  readonly patchText: string;
}

/** Split a multi-file unified git diff into per-file sections. */
export function splitUnifiedDiffByFile(patchText: string): FilePatchSection[] {
  const lines = patchText.replace(/\r\n/g, "\n").split("\n");
  const sections: FilePatchSection[] = [];
  let curLines: string[] = [];

  const flush = () => {
    if (curLines.length === 0) return;
    let oldPath = "";
    let newPath = "";
    for (const l of curLines) {
      if (l.startsWith("--- ")) oldPath = (l.slice(4).split("\t")[0] ?? "").trim().replace(/^"|"$/g, "");
      if (l.startsWith("+++ ")) newPath = (l.slice(4).split("\t")[0] ?? "").trim().replace(/^"|"$/g, "");
    }
    const isDelete = newPath === "/dev/null";
    const isNew = oldPath === "/dev/null";
    const raw = isDelete ? oldPath : newPath;
    const cleanPath = raw.replace(/^[ab]\//, "");
    if (cleanPath && cleanPath !== "/dev/null") {
      sections.push({
        path: cleanPath,
        isDelete,
        isNew,
        patchText: curLines.join("\n"),
      });
    }
    curLines = [];
  };

  for (const line of lines) {
    if (line.startsWith("diff --git ")) {
      flush();
      curLines.push(line);
    } else if (curLines.length > 0 || line.startsWith("--- ")) {
      curLines.push(line);
    }
  }
  flush();
  return sections;
}

async function fetchRepoFileAtRef(
  token: string,
  repo: string,
  path: string,
  ref: string,
  fetchImpl?: typeof fetch,
): Promise<string> {
  const fn = fetchImpl ?? fetch;
  const res = await fn(
    `https://api.github.com/repos/${repo}/contents/${path}?ref=${encodeURIComponent(ref)}`,
    {
      headers: {
        accept: "application/vnd.github.raw+json",
        authorization: `Bearer ${token}`,
        "user-agent": "spock-for-github/0.18",
      },
      signal: AbortSignal.timeout(15_000),
    },
  );
  if (res.status === 404) return "";
  if (!res.ok) {
    throw new Error(`Failed reading ${repo}/${path}@${ref} (${res.status})`);
  }
  return res.text();
}

async function createCommitFromPatch(
  token: string,
  repo: string,
  parentCommitSha: string,
  parentTreeSha: string,
  patchText: string,
  message: string,
  fetchImpl?: typeof fetch,
): Promise<{ commitSha: string; treeSha: string }> {
  const sections = splitUnifiedDiffByFile(patchText);
  if (sections.length === 0) throw new Error("Empty unified diff for GitHub commit");

  const treeEntries: Array<{ path: string; mode: "100644"; type: "blob"; sha: string | null }> = [];
  for (const sec of sections) {
    if (sec.isDelete) {
      treeEntries.push({ path: sec.path, mode: "100644", type: "blob", sha: null });
      continue;
    }
    const baseText = sec.isNew
      ? ""
      : await fetchRepoFileAtRef(token, repo, sec.path, parentCommitSha, fetchImpl);
    const updatedText = applySingleFileUnifiedDiff(baseText, sec.patchText);
    const blob = await ghFetch<{ sha: string }>(
      `https://api.github.com/repos/${repo}/git/blobs`,
      token,
      { method: "POST", fetchImpl, body: { content: updatedText, encoding: "utf-8" } },
    );
    treeEntries.push({ path: sec.path, mode: "100644", type: "blob", sha: blob.sha });
  }

  const tree = await ghFetch<{ sha: string }>(
    `https://api.github.com/repos/${repo}/git/trees`,
    token,
    {
      method: "POST",
      fetchImpl,
      body: { base_tree: parentTreeSha, tree: treeEntries },
    },
  );

  const commit = await ghFetch<{ sha: string }>(
    `https://api.github.com/repos/${repo}/git/commits`,
    token,
    {
      method: "POST",
      fetchImpl,
      body: {
        message: message.includes(SPOCK_CLOUD_COAUTHOR_TRAILER)
          ? message
          : `${message.trim()}\n\n${SPOCK_CLOUD_COAUTHOR_TRAILER}`,
        tree: tree.sha,
        parents: [parentCommitSha],
      },
    },
  );
  return { commitSha: commit.sha, treeSha: tree.sha };
}

/**
 * Push an exact 2-commit branch (`Commit 1: repro test` -> `Commit 2: minimal fix`) off exact
 * upstream `baseSha` via GitHub's Git Data API and open a PR (Draft by default).
 */
export async function createTwoCommitBranchAndPr(
  token: string,
  repo: string,
  opts: {
    readonly baseSha: string;
    readonly baseBranch: string;
    readonly branchName: string;
    readonly bugSlug: string;
    readonly title: string;
    readonly reproPatch: string;
    readonly fixPatch: string;
    readonly prBody: string;
    readonly draft?: boolean;
    readonly fetchImpl?: typeof fetch;
  },
): Promise<{
  readonly prNumber: number;
  readonly prUrl: string;
  readonly headSha: string;
  readonly commit1Sha: string;
  readonly commit2Sha: string;
}> {
  const baseCommit = await ghFetch<{ sha: string; tree: { sha: string } }>(
    `https://api.github.com/repos/${repo}/git/commits/${opts.baseSha}`,
    token,
    { fetchImpl: opts.fetchImpl },
  );

  const c1 = await createCommitFromPatch(
    token,
    repo,
    baseCommit.sha,
    baseCommit.tree.sha,
    opts.reproPatch,
    `test: reproduce ${opts.bugSlug}`,
    opts.fetchImpl,
  );
  const c2 = await createCommitFromPatch(
    token,
    repo,
    c1.commitSha,
    c1.treeSha,
    opts.fixPatch,
    `fix: ${opts.title}`,
    opts.fetchImpl,
  );

  await ghFetch(
    `https://api.github.com/repos/${repo}/git/refs`,
    token,
    {
      method: "POST",
      fetchImpl: opts.fetchImpl,
      body: { ref: `refs/heads/${opts.branchName}`, sha: c2.commitSha },
    },
  );

  const pr = await ghFetch<{ number: number; html_url: string }>(
    `https://api.github.com/repos/${repo}/pulls`,
    token,
    {
      method: "POST",
      fetchImpl: opts.fetchImpl,
      body: {
        title: opts.title,
        head: opts.branchName,
        base: opts.baseBranch,
        body: opts.prBody,
        draft: opts.draft !== false,
      },
    },
  );

  return {
    prNumber: pr.number,
    prUrl: pr.html_url,
    headSha: c2.commitSha,
    commit1Sha: c1.commitSha,
    commit2Sha: c2.commitSha,
  };
}

/** Fetch live PR reviews, inline review comments, issue comments, and check runs for `PrShepherd`. */
export async function fetchPrFeedbackSnapshot(
  token: string,
  repo: string,
  prNumber: number,
  fetchImpl?: typeof fetch,
): Promise<GithubPrFeedbackSnapshot> {
  const pr = await ghFetch<{
    state: "open" | "closed";
    merged?: boolean;
    head: { sha: string; ref: string };
    base: { ref: string };
  }>(`https://api.github.com/repos/${repo}/pulls/${prNumber}`, token, { fetchImpl });

  const [reviews, reviewComments, issueComments, checks] = await Promise.all([
    ghFetch<
      Array<{
        id: number;
        user?: { login?: string };
        state?: string;
        body?: string;
        submitted_at?: string;
      }>
    >(`https://api.github.com/repos/${repo}/pulls/${prNumber}/reviews?per_page=100`, token, {
      fetchImpl,
    }),
    ghFetch<
      Array<{
        id: number;
        user?: { login?: string };
        path?: string;
        line?: number | null;
        original_line?: number | null;
        body?: string;
        diff_hunk?: string;
        created_at?: string;
        in_reply_to_id?: number;
      }>
    >(`https://api.github.com/repos/${repo}/pulls/${prNumber}/comments?per_page=100`, token, {
      fetchImpl,
    }),
    ghFetch<
      Array<{
        id: number;
        user?: { login?: string };
        body?: string;
        created_at?: string;
      }>
    >(`https://api.github.com/repos/${repo}/issues/${prNumber}/comments?per_page=100`, token, {
      fetchImpl,
    }),
    ghFetch<{
      check_runs?: Array<{
        id: number;
        name?: string;
        status?: string;
        conclusion?: string | null;
        html_url?: string;
        output?: { title?: string; summary?: string };
      }>;
    }>(`https://api.github.com/repos/${repo}/commits/${pr.head.sha}/check-runs?per_page=100`, token, {
      fetchImpl,
    }),
  ]);

  return {
    prState: pr.state,
    merged: Boolean(pr.merged),
    headSha: pr.head.sha,
    headRef: pr.head.ref,
    baseRef: pr.base.ref,
    reviews: reviews.map((r) => ({
      id: r.id,
      author: r.user?.login ?? "unknown",
      state: r.state ?? "",
      body: r.body ?? "",
      submittedAt: r.submitted_at ?? "",
    })),
    reviewComments: reviewComments.map((c) => ({
      id: c.id,
      author: c.user?.login ?? "unknown",
      path: c.path ?? "",
      line: c.line ?? c.original_line ?? null,
      body: c.body ?? "",
      diffHunk: c.diff_hunk ?? "",
      createdAt: c.created_at ?? "",
      ...(c.in_reply_to_id ? { inReplyToId: c.in_reply_to_id } : {}),
    })),
    issueComments: issueComments.map((c) => ({
      id: c.id,
      author: c.user?.login ?? "unknown",
      body: c.body ?? "",
      createdAt: c.created_at ?? "",
    })),
    checkRuns: (checks.check_runs ?? []).map((cr) => ({
      id: cr.id,
      name: cr.name ?? "",
      status: cr.status ?? "",
      conclusion: cr.conclusion ?? null,
      htmlUrl: cr.html_url ?? "",
      outputTitle: cr.output?.title ?? "",
      outputSummary: cr.output?.summary ?? "",
    })),
  };
}

/** Push a verified follow-up commit onto an existing PR branch via Git Data API. */
export async function pushFollowupCommitToBranch(
  token: string,
  repo: string,
  branchName: string,
  headSha: string,
  patchText: string,
  message: string,
  fetchImpl?: typeof fetch,
): Promise<{ commitSha: string }> {
  const headCommit = await ghFetch<{ sha: string; tree: { sha: string } }>(
    `https://api.github.com/repos/${repo}/git/commits/${headSha}`,
    token,
    { fetchImpl },
  );
  const next = await createCommitFromPatch(
    token,
    repo,
    headCommit.sha,
    headCommit.tree.sha,
    patchText,
    message,
    fetchImpl,
  );
  await ghFetch(
    `https://api.github.com/repos/${repo}/git/refs/heads/${branchName}`,
    token,
    { method: "PATCH", fetchImpl, body: { sha: next.commitSha, force: false } },
  );
  return { commitSha: next.commitSha };
}

/** Post a concise reply to a PR review comment or issue thread. */
export async function replyToPrFeedback(
  token: string,
  repo: string,
  prNumber: number,
  body: string,
  replyToCommentId?: number,
  fetchImpl?: typeof fetch,
): Promise<void> {
  if (replyToCommentId) {
    await ghFetch(
      `https://api.github.com/repos/${repo}/pulls/${prNumber}/comments/${replyToCommentId}/replies`,
      token,
      { method: "POST", fetchImpl, body: { body } },
    );
    return;
  }
  await ghFetch(
    `https://api.github.com/repos/${repo}/issues/${prNumber}/comments`,
    token,
    { method: "POST", fetchImpl, body: { body } },
  );
}

/** Exchange a GitHub OAuth / GitHub App user-authorization `code` for an access token. */
export async function exchangeGithubOAuthCode(
  clientId: string,
  clientSecret: string,
  code: string,
  redirectUri?: string,
  fetchImpl?: typeof fetch,
): Promise<{ accessToken: string }> {
  const fn = fetchImpl ?? fetch;
  const res = await fn("https://github.com/login/oauth/access_token", {
    method: "POST",
    headers: {
      accept: "application/json",
      "content-type": "application/json",
      "user-agent": "spock-for-github/0.18",
    },
    body: JSON.stringify({
      client_id: clientId,
      client_secret: clientSecret,
      code,
      ...(redirectUri ? { redirect_uri: redirectUri } : {}),
    }),
    signal: AbortSignal.timeout(15_000),
  });
  const body = (await res.json()) as { access_token?: string; error?: string; error_description?: string };
  if (!res.ok || !body.access_token) {
    throw new Error(
      `GitHub OAuth token exchange failed: ${body.error_description || body.error || res.status}`,
    );
  }
  return { accessToken: body.access_token };
}

/** Fetch the authenticated GitHub user profile. */
export async function fetchGithubOAuthUser(
  userAccessToken: string,
  fetchImpl?: typeof fetch,
): Promise<{ id: number; login: string; avatarUrl?: string; email?: string }> {
  const u = await ghFetch<{ id: number; login: string; avatar_url?: string; email?: string | null }>(
    "https://api.github.com/user",
    userAccessToken,
    { fetchImpl },
  );
  return {
    id: u.id,
    login: u.login,
    ...(u.avatar_url ? { avatarUrl: u.avatar_url } : {}),
    ...(u.email ? { email: u.email } : {}),
  };
}

function normalizeLanguage(lang?: string | null): string {
  if (!lang) return "rust";
  const l = lang.toLowerCase();
  if (l === "typescript") return "ts";
  if (l === "javascript") return "js";
  if (l === "c++") return "cpp";
  return l;
}

/**
 * Fetch repositories the authenticated GitHub user maintains (`admin` or `maintain`) across all
 * organizations — combining `spock-for-github` App installations and direct maintained repos
 * (paginated up to 500 repos for multi-org users).
 */
export async function fetchGithubUserMaintainedRepos(
  userAccessToken: string,
  fetchImpl?: typeof fetch,
): Promise<PortalMaintainedRepo[]> {
  const byRepo = new Map<string, PortalMaintainedRepo>();

  // 1. Repositories accessible through spock-for-github GitHub App installations.
  try {
    const instRes = await ghFetch<{
      installations?: Array<{ id: number; account?: { login?: string } }>;
    }>("https://api.github.com/user/installations?per_page=100", userAccessToken, { fetchImpl });
    for (const inst of instRes.installations ?? []) {
      for (let page = 1; page <= 3; page++) {
        const rr = await ghFetch<{
          repositories?: Array<{
            full_name: string;
            name: string;
            private?: boolean;
            owner?: { login?: string };
            language?: string | null;
            default_branch?: string;
            pushed_at?: string;
            permissions?: { admin?: boolean; maintain?: boolean; push?: boolean };
            security_and_analysis?: {
              private_vulnerability_reporting?: { status?: string };
            };
          }>;
        }>(
          `https://api.github.com/user/installations/${inst.id}/repositories?per_page=100&page=${page}`,
          userAccessToken,
          { fetchImpl },
        ).catch(() => ({ repositories: [] }));
        const list = rr.repositories ?? [];
        for (const r of list) {
          const isAdmin = Boolean(r.permissions?.admin);
          const isMaintain = Boolean(r.permissions?.maintain || r.permissions?.push);
          if (!isAdmin && !isMaintain) continue;
          const org = r.owner?.login ?? r.full_name.split("/")[0] ?? "";
          byRepo.set(r.full_name.toLowerCase(), {
            repo: r.full_name,
            org,
            name: r.name,
            ecosystem: normalizeLanguage(r.language),
            role: isAdmin ? "admin" : "maintain",
            installationId: inst.id,
            private: Boolean(r.private),
            pvrEnabled:
              r.security_and_analysis?.private_vulnerability_reporting?.status === "enabled",
            hasSecurityMd: false,
            defaultBranch: r.default_branch ?? "main",
            ...(r.pushed_at ? { updatedAt: r.pushed_at } : {}),
          });
        }
        if (list.length < 100) break;
      }
    }
  } catch {
    // Non-fatal if user hasn't installed the GitHub App yet.
  }

  // 2. Directly maintained repos across all orgs (handles users claiming an outbound GHSA before App install).
  for (let page = 1; page <= 5; page++) {
    const list = await ghFetch<
      Array<{
        full_name: string;
        name: string;
        private?: boolean;
        owner?: { login?: string };
        language?: string | null;
        default_branch?: string;
        pushed_at?: string;
        permissions?: { admin?: boolean; maintain?: boolean };
        security_and_analysis?: {
          private_vulnerability_reporting?: { status?: string };
        };
      }>
    >(
      `https://api.github.com/user/repos?affiliation=owner,collaborator,organization_member&sort=pushed&per_page=100&page=${page}`,
      userAccessToken,
      { fetchImpl },
    ).catch(() => []);
    for (const r of list) {
      if (!r.permissions?.admin && !r.permissions?.maintain) continue;
      const key = r.full_name.toLowerCase();
      if (byRepo.has(key)) continue;
      const org = r.owner?.login ?? r.full_name.split("/")[0] ?? "";
      byRepo.set(key, {
        repo: r.full_name,
        org,
        name: r.name,
        ecosystem: normalizeLanguage(r.language),
        role: r.permissions.admin ? "admin" : "maintain",
        private: Boolean(r.private),
        pvrEnabled: r.security_and_analysis?.private_vulnerability_reporting?.status === "enabled",
        hasSecurityMd: false,
        defaultBranch: r.default_branch ?? "main",
        ...(r.pushed_at ? { updatedAt: r.pushed_at } : {}),
      });
    }
    if (list.length < 100) break;
  }

  return Array.from(byRepo.values());
}
