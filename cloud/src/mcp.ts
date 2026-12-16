// Remote Streamable HTTP MCP endpoint (/mcp) for spock cloud (JSON-RPC 2.0, MCP 2025-03-26).
// Allows coding agents & mcpfs to inspect running jobs, tail logs, and run inline check/prove jobs.

import type { CommandRunResponse } from "./protocol.ts";
import { sha256Hex } from "./protocol.ts";
import type { FindingRecord, FindingStatus, SpockStorage } from "./storage.ts";

export interface McpFindingSubmitInput {
  repo: string;
  base_sha: string;
  bug_slug: string;
  title: string;
  severity?: string;
  ecosystem?: string;
  visibility?: string;
  campaign_id?: string;
  spock_seed?: number;
  spock_replay_cmd?: string;
  repro_cmd: string;
  suite_cmd?: string;
  lint_cmd?: string;
  dst_verify_cmd?: string;
  repo_artifact_hash?: string;
  vendor_artifact_hash?: string;
  repro_patch: string;
  fix_patch: string;
  report_md?: string;
  summary?: string;
  submitted_by?: string;
  attributed_to?: string;
  tags?: string[];
  force?: boolean;
  verify_now?: boolean;
}

export interface McpHandlerDeps {
  readonly storage: SpockStorage;
  readonly version: string;
  readonly runtimes: readonly string[];
  readonly user: string;
  readonly scope?: "user" | "operator";
  readonly allowedRepos?: ReadonlySet<string>;
  readonly listRepos?: () => Promise<Array<Record<string, unknown>>>;
  readonly updateRepo?: (input: {
    repo: string;
    connected?: boolean;
    trigger?: "on_push" | "on_release" | "nightly" | "manual";
    duration_minutes?: number;
    allow_auto_pr?: boolean;
    pr_as_draft?: boolean;
    max_open_prs?: number;
  }) => Promise<Record<string, unknown>>;
  readonly scanRepo?: (repo: string) => Promise<Record<string, unknown>>;
  readonly getFindingReproPrompt?: (id: string) => Promise<Record<string, unknown> | null>;
  readonly acknowledgeFinding?: (id: string) => Promise<Record<string, unknown> | null>;
  readonly publishFinding?: (id: string, opts?: { draft?: boolean }) => Promise<Record<string, unknown>>;
  readonly runInlineCommand: (
    kind: "check" | "prove",
    input: {
      hash: string;
      filename: string;
      model?: string;
      symbolic?: boolean;
      solver?: string;
      timeout?: number;
      json?: boolean;
    },
  ) => Promise<{ jobId: string; response: CommandRunResponse }>;
  readonly submitFinding?: (
    input: McpFindingSubmitInput,
  ) => Promise<{ finding: FindingRecord; deduplicated: boolean }>;
  readonly getFindingDetail?: (id: string) => Promise<Record<string, unknown> | null>;
  readonly uploadArtifact?: (input: {
    filename: string;
    kind: string;
    bytes: Uint8Array;
  }) => Promise<{ artifact_hash: string; sha256: string; size: number; existed: boolean; storage: string }>;
  readonly verifyFinding?: (
    id: string,
    opts?: { instanceType?: string; repoArtifactHash?: string; vendorArtifactHash?: string },
  ) => Promise<Record<string, unknown>>;
  readonly triageFinding?: (
    id: string,
    patch: {
      status?: FindingStatus;
      summary?: string;
      prUrl?: string;
      attributedTo?: string;
      tags?: string[];
    },
  ) => Promise<FindingRecord | null>;
  readonly runFindingSecurityTriage?: (id: string) => Promise<Record<string, unknown>>;
  readonly startCampaign?: (
    campaignId: string,
    opts?: {
      model?: string;
      gatewayId?: string;
      reasoningEffort?: "off" | "low" | "medium" | "high";
      temperature?: number | null;
      topP?: number | null;
      maxTokens?: number;
      budgetUsd?: number | null;
      maxTokensTotal?: number | null;
      durationMs?: number;
      repoArtifactHash?: string;
      vendorArtifactHash?: string;
      maxIterations?: number;
    },
  ) => Promise<Record<string, unknown>>;
  readonly controlCampaign?: (
    campaignId: string,
    action: "pause" | "resume" | "stop",
    reason?: string,
  ) => Promise<Record<string, unknown>>;
  readonly getCampaignStatus?: (campaignId: string) => Promise<Record<string, unknown> | null>;
  readonly getCampaignLogs?: (
    campaignId: string,
    limit?: number,
    afterSeq?: number,
  ) => Promise<Record<string, unknown>>;
}

interface JsonRpcRequest {
  jsonrpc?: string;
  id?: string | number | null;
  method?: string;
  params?: Record<string, unknown>;
}

export const MCP_TOOLS = [
  {
    name: "spock_cloud_status",
    description:
      "Return spock cloud health, available runtimes, KeystoneDB runner config (limits, shards, timeout), active job count, and storage stats.",
    inputSchema: { type: "object", properties: {}, additionalProperties: false },
  },
  {
    name: "spock_cloud_config_get",
    description: "Read the live KeystoneDB-backed runner configuration (maxInstances, defaultShards, defaultInstanceType, inactivityTimeoutMs).",
    inputSchema: { type: "object", properties: {}, additionalProperties: false },
  },
  {
    name: "spock_cloud_config_set",
    description: "Update the live KeystoneDB-backed runner configuration (set maxInstances to null for unlimited).",
    inputSchema: {
      type: "object",
      properties: {
        maxInstances: { anyOf: [{ type: "integer", minimum: 1 }, { type: "null" }] },
        defaultShards: { type: "integer", minimum: 1 },
        defaultInstanceType: {
          type: "string",
          enum: ["lite", "basic", "standard-1", "standard-2", "standard-3", "standard-4"],
        },
        inactivityTimeoutMs: { type: "integer", minimum: 5000 },
      },
      additionalProperties: false,
    },
  },
  {
    name: "spock_cloud_jobs",
    description: "List running and recent spock cloud jobs stored in KeystoneDB.",
    inputSchema: {
      type: "object",
      properties: {
        status: { type: "string", enum: ["all", "running"], default: "all" },
        limit: { type: "integer", minimum: 1, maximum: 100, default: 25 },
      },
      additionalProperties: false,
    },
  },
  {
    name: "spock_cloud_snapshots",
    description:
      "List R2-stored DST WASI state snapshots and pre-compiled .cwasm snapshots indexed in KeystoneDB.",
    inputSchema: {
      type: "object",
      properties: {
        wasm_hash: { type: "string", description: "Optional .wasm SHA-256 filter" },
        kind: { type: "string", enum: ["wasi-state", "cwasm"] },
        limit: { type: "integer", minimum: 1, maximum: 100, default: 25 },
      },
      additionalProperties: false,
    },
  },
  {
    name: "spock_cloud_job_logs",
    description: "Tail logs and inspect full output/trace for a spock cloud job by ID.",
    inputSchema: {
      type: "object",
      properties: {
        job_id: { type: "string", description: "Job ID from spock_cloud_jobs" },
        after_seq: { type: "integer", minimum: 0, default: 0 },
      },
      required: ["job_id"],
      additionalProperties: false,
    },
  },
  {
    name: "spock_cloud_check",
    description:
      "Model-check an inline .spock specification inside a spock cloud Cloudflare Container.",
    inputSchema: {
      type: "object",
      properties: {
        source: { type: "string", description: "Full .spock specification source text" },
        filename: { type: "string", default: "spec/inline.spock" },
        model: { type: "string", description: "Optional specific model name" },
        symbolic: { type: "boolean", default: false },
        json: { type: "boolean", default: true },
      },
      required: ["source"],
      additionalProperties: false,
    },
  },
  {
    name: "spock_cloud_prove",
    description:
      "Run inductive SMT proof obligations on an inline .spock specification inside a spock cloud Cloudflare Container.",
    inputSchema: {
      type: "object",
      properties: {
        source: { type: "string", description: "Full .spock specification source text" },
        filename: { type: "string", default: "spec/inline.spock" },
        model: { type: "string", description: "Optional specific model name" },
        solver: { type: "string", enum: ["native", "z3", "cvc5"], default: "native" },
        timeout: { type: "integer", minimum: 1, maximum: 120, default: 15 },
        json: { type: "boolean", default: true },
      },
      required: ["source"],
      additionalProperties: false,
    },
  },
  {
    name: "spock_cloud_campaign_create",
    description: "Register a DST bug-hunting campaign targeting a repository at a pinned commit SHA.",
    inputSchema: {
      type: "object",
      properties: {
        repo: { type: "string", description: "Target repository (e.g. owner/repo or URL)" },
        base_sha: { type: "string", description: "Pinned base commit SHA" },
        visibility: { type: "string", enum: ["public", "private"], default: "public" },
        ecosystem: { type: "string", description: "Optional ecosystem (rust, go, python, ruby, js, beam)" },
        duration_ms: { type: "integer", minimum: 60000 },
        budget_usd: { type: "number", minimum: 0 },
        notes: { type: "string" },
      },
      required: ["repo", "base_sha"],
      additionalProperties: false,
    },
  },
  {
    name: "spock_cloud_campaign_list",
    description: "List registered DST bug-hunting campaigns.",
    inputSchema: {
      type: "object",
      properties: {
        limit: { type: "integer", minimum: 1, maximum: 100, default: 25 },
      },
      additionalProperties: false,
    },
  },
  {
    name: "spock_cloud_campaign_start",
    description:
      "Start autonomous Phase 2 CampaignAgent bug-hunting on a campaign (auto-stages public GitHub tarball into R2 if needed; inherits saved Campaign Defaults from Settings).",
    inputSchema: {
      type: "object",
      properties: {
        campaign_id: { type: "string", description: "Existing campaign ID to start" },
        model: {
          type: "string",
          description: "Model ID (default from Settings, e.g. @cf/deepseek-ai/deepseek-v4-pro-0813)",
        },
        gateway_id: { type: "string", description: "Cloudflare AI Gateway ID (default 'default')" },
        reasoning_effort: { type: "string", enum: ["off", "low", "medium", "high"] },
        temperature: { type: "number", minimum: 0, maximum: 2 },
        top_p: { type: "number", minimum: 0, maximum: 1 },
        max_tokens: { type: "integer", minimum: 256, maximum: 1000000 },
        budget_usd: { type: "number", minimum: 0.05 },
        max_tokens_total: { type: "integer", minimum: 1000 },
        duration_ms: { type: "integer", minimum: 60000 },
        repo_artifact_hash: { type: "string", description: "Optional staged repo tarball sha256" },
        vendor_artifact_hash: { type: "string", description: "Optional staged vendor tarball sha256" },
        max_iterations: { type: "integer", minimum: 1, maximum: 50000 },
      },
      required: ["campaign_id"],
      additionalProperties: false,
    },
  },
  {
    name: "spock_cloud_campaign_stop",
    description: "Pause, resume, or stop a running autonomous DST campaign.",
    inputSchema: {
      type: "object",
      properties: {
        campaign_id: { type: "string" },
        action: { type: "string", enum: ["stop", "pause", "resume"], default: "stop" },
        reason: { type: "string" },
      },
      required: ["campaign_id"],
      additionalProperties: false,
    },
  },
  {
    name: "spock_cloud_campaign_status",
    description: "Get live CampaignAgent DO telemetry (spentUsd, tokens, iteration, status, findings).",
    inputSchema: {
      type: "object",
      properties: {
        campaign_id: { type: "string" },
      },
      required: ["campaign_id"],
      additionalProperties: false,
    },
  },
  {
    name: "spock_cloud_campaign_logs",
    description: "Fetch recent structured autonomous CampaignAgent logs (tool calls, reasoning, verifications).",
    inputSchema: {
      type: "object",
      properties: {
        campaign_id: { type: "string" },
        limit: { type: "integer", minimum: 1, maximum: 400, default: 100 },
        after_seq: { type: "integer", minimum: 0, default: 0 },
      },
      required: ["campaign_id"],
      additionalProperties: false,
    },
  },
  {
    name: "spock_cloud_finding_submit",
    description:
      "Submit a 2-commit bug finding (01-repro.patch + 02-fix.patch + report) to spock cloud with mechanical static patch validation and optional immediate VerifierSandbox execution.",
    inputSchema: {
      type: "object",
      properties: {
        repo: { type: "string" },
        base_sha: { type: "string" },
        bug_slug: { type: "string" },
        title: { type: "string" },
        severity: { type: "string", enum: ["critical", "high", "medium", "low"], default: "high" },
        ecosystem: { type: "string", default: "rust" },
        visibility: { type: "string", enum: ["public", "private"], default: "public" },
        campaign_id: { type: "string" },
        spock_seed: { type: "integer" },
        spock_replay_cmd: { type: "string" },
        repro_cmd: { type: "string" },
        suite_cmd: { type: "string" },
        repo_artifact_hash: { type: "string" },
        vendor_artifact_hash: { type: "string" },
        repro_patch: { type: "string" },
        fix_patch: { type: "string" },
        report_md: { type: "string" },
        summary: { type: "string" },
        force: { type: "boolean", default: false },
        verify_now: { type: "boolean", default: false },
      },
      required: ["repo", "base_sha", "bug_slug", "title", "repro_cmd", "repro_patch", "fix_patch"],
      additionalProperties: false,
    },
  },
  {
    name: "spock_cloud_finding_list",
    description: "List submitted and verified 2-commit bug findings stored in KeystoneDB.",
    inputSchema: {
      type: "object",
      properties: {
        status: {
          type: "string",
          enum: ["pending_verify", "verifying", "verified", "rejected", "review", "pr_opened", "merged", "dismissed"],
        },
        repo: { type: "string" },
        campaign_id: { type: "string" },
        limit: { type: "integer", minimum: 1, maximum: 100, default: 25 },
      },
      additionalProperties: false,
    },
  },
  {
    name: "spock_cloud_finding_get",
    description: "Fetch full finding metadata, 01-repro.patch, 02-fix.patch, report.md, and verifier.log by finding ID.",
    inputSchema: {
      type: "object",
      properties: {
        finding_id: { type: "string" },
      },
      required: ["finding_id"],
      additionalProperties: false,
    },
  },
  {
    name: "spock_cloud_artifact_upload",
    description:
      "Upload a file or tarball (repo tar.gz, vendor tar.gz, .wasm binary, or text file) to spock cloud R2/KeystoneDB content-addressed storage and return its SHA-256 artifact_hash.",
    inputSchema: {
      type: "object",
      properties: {
        filename: { type: "string", description: "Logical filename (e.g. repo.tar.gz, vendor.tar.gz, target.wasm)" },
        kind: {
          type: "string",
          default: "blob",
          description: "Artifact kind (e.g. repo-tar, vendor-tar, wasm, spock, blob)",
        },
        content_base64: { type: "string", description: "Base64-encoded binary content (provide either content_base64 or content_utf8)" },
        content_utf8: { type: "string", description: "UTF-8 text content (provide either content_base64 or content_utf8)" },
      },
      required: ["filename"],
      additionalProperties: false,
    },
  },
  {
    name: "spock_cloud_finding_verify",
    description:
      "Run the hermetic VerifierSandbox (enableInternet: false) on a finding to mechanically verify Commit 1 FAILS on base_sha, Commit 2 PASSES, and build branch.bundle. For public GitHub repos without repo_artifact_hash, automatically fetches and stages the base_sha tarball into R2.",
    inputSchema: {
      type: "object",
      properties: {
        finding_id: { type: "string" },
        repo_artifact_hash: { type: "string", description: "Optional SHA-256 of pre-uploaded repo tar.gz" },
        vendor_artifact_hash: { type: "string", description: "Optional SHA-256 of pre-uploaded offline vendor tar.gz" },
        instance_type: {
          type: "string",
          enum: ["lite", "basic", "standard-1", "standard-2", "standard-3", "standard-4"],
        },
      },
      required: ["finding_id"],
      additionalProperties: false,
    },
  },
  {
    name: "spock_cloud_finding_triage",
    description: "Update triage status of a finding (e.g. review, dismissed, pr_opened, merged).",
    inputSchema: {
      type: "object",
      properties: {
        finding_id: { type: "string" },
        status: { type: "string", enum: ["review", "dismissed", "pr_opened", "merged"] },
        summary: { type: "string" },
        pr_url: { type: "string" },
        attributed_to: { type: "string" },
        tags: { type: "array", items: { type: "string" } },
      },
      required: ["finding_id"],
      additionalProperties: false,
    },
  },
  {
    name: "spock_repos_list",
    description:
      "List repositories accessible to the authenticated user along with connection status, DST schedule, time budget, and auto-PR policy.",
    inputSchema: {
      type: "object",
      properties: {
        connected_only: { type: "boolean", default: false },
        query: { type: "string", description: "Optional substring filter on owner/repo" },
        limit: { type: "integer", minimum: 1, maximum: 200, default: 50 },
      },
      additionalProperties: false,
    },
  },
  {
    name: "spock_repo_connect",
    description:
      "Connect or disconnect a repository in Spock Cloud, or update its DST schedule, time budget, and automatic fix PR settings.",
    inputSchema: {
      type: "object",
      properties: {
        repo: { type: "string", description: "Repository full name (owner/repo)" },
        connected: { type: "boolean", default: true },
        trigger: { type: "string", enum: ["on_push", "on_release", "nightly", "manual"] },
        duration_minutes: { type: "integer", minimum: 15, maximum: 240 },
        allow_auto_pr: { type: "boolean" },
        pr_as_draft: { type: "boolean" },
        max_open_prs: { type: "integer", minimum: 1, maximum: 5 },
      },
      required: ["repo"],
      additionalProperties: false,
    },
  },
  {
    name: "spock_repo_scan",
    description:
      "Start an autonomous background deterministic simulation testing (DST) campaign on a connected repository right now.",
    inputSchema: {
      type: "object",
      properties: {
        repo: { type: "string", description: "Repository full name (owner/repo)" },
      },
      required: ["repo"],
      additionalProperties: false,
    },
  },
  {
    name: "spock_finding_repro_prompt",
    description:
      "Mint a short-lived signed git clone URL (if available) and a ready-to-run local reproduction prompt for a verified finding or private security advisory.",
    inputSchema: {
      type: "object",
      properties: {
        finding_id: { type: "string" },
      },
      required: ["finding_id"],
      additionalProperties: false,
    },
  },
  {
    name: "spock_finding_acknowledge",
    description: "Acknowledge a private security advisory for a repository you maintain.",
    inputSchema: {
      type: "object",
      properties: {
        finding_id: { type: "string" },
      },
      required: ["finding_id"],
      additionalProperties: false,
    },
  },
  {
    name: "spock_finding_publish",
    description:
      "Fail-closed GitHub publisher: routes security findings strictly to Private GHSA Drafts and verified correctness bugs to 2-commit Draft PRs.",
    inputSchema: {
      type: "object",
      properties: {
        finding_id: { type: "string" },
        draft: { type: "boolean", default: true },
      },
      required: ["finding_id"],
      additionalProperties: false,
    },
  },
  {
    name: "spock_cloud_finding_security_triage",
    description:
      "Run Cloudflare Workers AI Clef-2 (@cf/cloudflare/clef-2, zero data retention) on a finding to assess security/private-advisory disclosure need and assign bug category tags (correctness, safety, security, concurrency, reliability, performance, protocol, api).",
    inputSchema: {
      type: "object",
      properties: {
        finding_id: { type: "string" },
      },
      required: ["finding_id"],
      additionalProperties: false,
    },
  },
];

function rpcOk(id: string | number | null, result: unknown): Response {
  return new Response(JSON.stringify({ jsonrpc: "2.0", id, result }), {
    status: 200,
    headers: { "content-type": "application/json; charset=utf-8" },
  });
}

function rpcErr(id: string | number | null, code: number, message: string): Response {
  return new Response(JSON.stringify({ jsonrpc: "2.0", id, error: { code, message } }), {
    status: 200,
    headers: { "content-type": "application/json; charset=utf-8" },
  });
}

function toolText(value: unknown, isError = false) {
  return {
    content: [{ type: "text", text: JSON.stringify(value, null, 2) }],
    ...(isError ? { isError: true } : {}),
  };
}

export const USER_SAFE_MCP_TOOL_NAMES = new Set<string>([
  "spock_cloud_status",
  "spock_repos_list",
  "spock_repo_connect",
  "spock_repo_scan",
  "spock_cloud_finding_list",
  "spock_cloud_finding_get",
  "spock_finding_repro_prompt",
  "spock_finding_acknowledge",
  "spock_cloud_campaign_list",
  "spock_cloud_campaign_status",
  "spock_cloud_campaign_logs",
  "spock_cloud_campaign_stop",
  "spock_cloud_check",
  "spock_cloud_prove",
]);

function visibleMcpTools(scope: "user" | "operator") {
  if (scope === "operator") return MCP_TOOLS;
  return MCP_TOOLS.filter((t) => USER_SAFE_MCP_TOOL_NAMES.has(t.name));
}

function repoAllowed(repo: string, allowedRepos?: ReadonlySet<string>): boolean {
  if (!allowedRepos) return true;
  return allowedRepos.has(repo.trim().toLowerCase());
}

function sanitizeCampaignForUser(c: Record<string, unknown>): Record<string, unknown> {
  const {
    model: _m,
    gatewayId: _g,
    budgetUsd: _b,
    spentUsd: _s,
    maxTokens: _mt,
    maxTokensTotal: _mtt,
    tokensIn: _ti,
    tokensOut: _to,
    reasoningEffort: _re,
    temperature: _t,
    topP: _tp,
    ...rest
  } = c;
  return rest;
}

export async function handleMcpRequest(request: Request, deps: McpHandlerDeps): Promise<Response> {
  const scope: "user" | "operator" = deps.scope ?? "operator";
  const tools = visibleMcpTools(scope);

  if (request.method === "GET") {
    return new Response(
      JSON.stringify({
        name: "spock-cloud",
        version: deps.version,
        protocol: "mcp-streamable-http",
        scope,
        tools: tools.map((t) => t.name),
      }),
      { status: 200, headers: { "content-type": "application/json; charset=utf-8" } },
    );
  }

  if (request.method !== "POST") {
    return new Response(JSON.stringify({ error: "method not allowed" }), {
      status: 405,
      headers: { "content-type": "application/json; charset=utf-8" },
    });
  }

  let req: JsonRpcRequest;
  try {
    req = (await request.json()) as JsonRpcRequest;
  } catch {
    return rpcErr(null, -32700, "Parse error: invalid JSON");
  }

  const id = req.id ?? null;
  const method = req.method ?? "";

  if (method === "notifications/initialized") {
    return new Response(null, { status: 202 });
  }

  if (method === "ping") {
    return rpcOk(id, {});
  }

  if (method === "initialize") {
    return rpcOk(id, {
      protocolVersion: "2025-03-26",
      capabilities: { tools: {} },
      serverInfo: { name: "spock-cloud", version: deps.version },
    });
  }

  if (method === "tools/list") {
    return rpcOk(id, { tools });
  }

  if (method === "tools/call") {
    const params = req.params ?? {};
    const toolName = typeof params.name === "string" ? params.name : "";
    const args = (
      typeof params.arguments === "object" && params.arguments !== null ? params.arguments : {}
    ) as Record<string, unknown>;

    if (scope === "user" && !USER_SAFE_MCP_TOOL_NAMES.has(toolName)) {
      return rpcErr(id, -32601, `tool not available: ${toolName}`);
    }

    try {
      if (toolName === "spock_cloud_status") {
        if (scope === "user") {
          return rpcOk(
            id,
            toolText({
              ok: true,
              version: deps.version,
              user: deps.user,
              scope: "user",
              runtimes: deps.runtimes,
            }),
          );
        }
        const [active, storage, runnerCfg] = await Promise.all([
          deps.storage.listActiveJobs(50),
          deps.storage.storageStats(),
          deps.storage.getRunnerConfig(),
        ]);
        return rpcOk(
          id,
          toolText({
            ok: true,
            version: deps.version,
            user: deps.user,
            runtimes: deps.runtimes,
            active_jobs: active.length,
            container_pool: {
              max_instances: runnerCfg.maxInstances,
              default_instance_type: runnerCfg.defaultInstanceType,
              default_shards: runnerCfg.defaultShards,
              inactivity_timeout_ms: runnerCfg.inactivityTimeoutMs,
              scheduling_policy: "durable-object",
            },
            storage,
          }),
        );
      }

      if (toolName === "spock_repos_list") {
        if (!deps.listRepos) {
          return rpcOk(id, toolText({ error: "repository listing is not configured" }, true));
        }
        let repos = await deps.listRepos();
        if (args.connected_only === true) {
          repos = repos.filter((r) => r.connected === true);
        }
        if (typeof args.query === "string" && args.query.trim()) {
          const q = args.query.trim().toLowerCase();
          repos = repos.filter((r) => String(r.repo ?? "").toLowerCase().includes(q));
        }
        const limit = Math.min(200, Math.max(1, Number(args.limit ?? 50) || 50));
        return rpcOk(id, toolText({ count: repos.length, repos: repos.slice(0, limit) }));
      }

      if (toolName === "spock_repo_connect") {
        if (!deps.updateRepo) {
          return rpcOk(id, toolText({ error: "repository configuration is not configured" }, true));
        }
        const repo = typeof args.repo === "string" ? args.repo.trim() : "";
        if (!repo) return rpcOk(id, toolText({ error: "repo is required" }, true));
        if (!repoAllowed(repo, deps.allowedRepos)) {
          return rpcOk(id, toolText({ error: `repository not accessible: ${repo}` }, true));
        }
        const out = await deps.updateRepo({
          repo,
          connected: typeof args.connected === "boolean" ? args.connected : true,
          trigger:
            args.trigger === "on_push" ||
            args.trigger === "on_release" ||
            args.trigger === "nightly" ||
            args.trigger === "manual"
              ? args.trigger
              : undefined,
          duration_minutes:
            typeof args.duration_minutes === "number" ? args.duration_minutes : undefined,
          allow_auto_pr: typeof args.allow_auto_pr === "boolean" ? args.allow_auto_pr : undefined,
          pr_as_draft: typeof args.pr_as_draft === "boolean" ? args.pr_as_draft : undefined,
          max_open_prs: typeof args.max_open_prs === "number" ? args.max_open_prs : undefined,
        });
        return rpcOk(id, toolText(out));
      }

      if (toolName === "spock_repo_scan") {
        if (!deps.scanRepo) {
          return rpcOk(id, toolText({ error: "repository DST scanning is not configured" }, true));
        }
        const repo = typeof args.repo === "string" ? args.repo.trim() : "";
        if (!repo) return rpcOk(id, toolText({ error: "repo is required" }, true));
        if (!repoAllowed(repo, deps.allowedRepos)) {
          return rpcOk(id, toolText({ error: `repository not accessible: ${repo}` }, true));
        }
        const out = await deps.scanRepo(repo);
        return rpcOk(id, toolText(out));
      }

      if (toolName === "spock_finding_repro_prompt") {
        const fid = typeof args.finding_id === "string" ? args.finding_id.trim() : "";
        if (!fid) return rpcOk(id, toolText({ error: "finding_id is required" }, true));
        if (!deps.getFindingReproPrompt) {
          return rpcOk(id, toolText({ error: "repro prompt generation is not configured" }, true));
        }
        const out = await deps.getFindingReproPrompt(fid);
        if (!out) return rpcOk(id, toolText({ error: `finding not found: ${fid}` }, true));
        return rpcOk(id, toolText(out));
      }

      if (toolName === "spock_finding_acknowledge") {
        const fid = typeof args.finding_id === "string" ? args.finding_id.trim() : "";
        if (!fid) return rpcOk(id, toolText({ error: "finding_id is required" }, true));
        if (!deps.acknowledgeFinding) {
          return rpcOk(id, toolText({ error: "advisory acknowledge is not configured" }, true));
        }
        const out = await deps.acknowledgeFinding(fid);
        if (!out) return rpcOk(id, toolText({ error: `finding not found: ${fid}` }, true));
        return rpcOk(id, toolText(out));
      }

      if (toolName === "spock_finding_publish") {
        const fid = typeof args.finding_id === "string" ? args.finding_id.trim() : "";
        if (!fid) return rpcOk(id, toolText({ error: "finding_id is required" }, true));
        if (!deps.publishFinding) {
          return rpcOk(id, toolText({ error: "GitHub publishing is not configured" }, true));
        }
        const out = await deps.publishFinding(fid, {
          draft: typeof args.draft === "boolean" ? args.draft : true,
        });
        return rpcOk(id, toolText(out));
      }

      if (toolName === "spock_cloud_config_get") {
        const config = await deps.storage.getRunnerConfig();
        return rpcOk(id, toolText({ config }));
      }

      if (toolName === "spock_cloud_config_set") {
        const config = await deps.storage.updateRunnerConfig(
          {
            ...("maxInstances" in args
              ? { maxInstances: args.maxInstances as number | null }
              : {}),
            ...(typeof args.defaultShards === "number"
              ? { defaultShards: args.defaultShards }
              : {}),
            ...(typeof args.defaultInstanceType === "string"
              ? { defaultInstanceType: args.defaultInstanceType }
              : {}),
            ...(typeof args.inactivityTimeoutMs === "number"
              ? { inactivityTimeoutMs: args.inactivityTimeoutMs }
              : {}),
          },
          deps.user,
        );
        return rpcOk(id, toolText({ config }));
      }

      if (toolName === "spock_cloud_jobs") {
        const status = args.status === "running" ? "running" : "all";
        const limit = Math.min(100, Math.max(1, Number(args.limit ?? 25) || 25));
        const jobs =
          status === "running"
            ? await deps.storage.listActiveJobs(limit)
            : await deps.storage.listRecentJobs(limit);
        return rpcOk(id, toolText({ count: jobs.length, jobs }));
      }

      if (toolName === "spock_cloud_snapshots") {
        const wasmHash = typeof args.wasm_hash === "string" ? args.wasm_hash : undefined;
        const kind =
          args.kind === "cwasm" || args.kind === "wasi-state" ? args.kind : undefined;
        const limit = Math.min(100, Math.max(1, Number(args.limit ?? 25) || 25));
        const snapshots = await deps.storage.listSnapshots({ wasmHash, kind, limit });
        return rpcOk(id, toolText({ count: snapshots.length, snapshots }));
      }

      if (toolName === "spock_cloud_job_logs") {
        const jobId = typeof args.job_id === "string" ? args.job_id : "";
        if (!jobId) return rpcOk(id, toolText({ error: "job_id is required" }, true));
        const afterSeq = Math.max(0, Number(args.after_seq ?? 0) || 0);
        const [job, logs] = await Promise.all([
          deps.storage.getJob(jobId),
          deps.storage.getJobLogs(jobId, afterSeq, 500),
        ]);
        if (!job) return rpcOk(id, toolText({ error: `job not found: ${jobId}` }, true));
        return rpcOk(id, toolText({ job, logs }));
      }

      if (toolName === "spock_cloud_check" || toolName === "spock_cloud_prove") {
        const source = typeof args.source === "string" ? args.source : "";
        if (!source) return rpcOk(id, toolText({ error: "source is required" }, true));
        const filename =
          typeof args.filename === "string" && args.filename.trim()
            ? args.filename.trim()
            : "spec/inline.spock";
        const kind = toolName === "spock_cloud_check" ? "check" : "prove";
        const bytes = new TextEncoder().encode(source);
        const hash = await sha256Hex(bytes);
        await deps.storage.putArtifact(hash, "spock", filename, bytes);
        const { jobId, response } = await deps.runInlineCommand(kind, {
          hash,
          filename,
          model: typeof args.model === "string" ? args.model : undefined,
          symbolic: args.symbolic === true,
          solver: typeof args.solver === "string" ? args.solver : undefined,
          timeout: typeof args.timeout === "number" ? args.timeout : undefined,
          json: args.json !== false,
        });
        return rpcOk(id, toolText({ job_id: jobId, ...response }, response.exit_code !== 0));
      }

      if (toolName === "spock_cloud_campaign_create") {
        const repo = typeof args.repo === "string" ? args.repo.trim() : "";
        const baseSha = typeof args.base_sha === "string" ? args.base_sha.trim() : "";
        if (!repo || !baseSha) {
          return rpcOk(id, toolText({ error: "repo and base_sha are required" }, true));
        }
        const campaign = await deps.storage.createCampaign({
          id: crypto.randomUUID(),
          repo,
          baseSha,
          visibility: args.visibility === "private" ? "private" : "public",
          ecosystem: typeof args.ecosystem === "string" ? args.ecosystem : undefined,
          durationMs: typeof args.duration_ms === "number" ? args.duration_ms : undefined,
          budgetUsd: typeof args.budget_usd === "number" ? args.budget_usd : undefined,
          notes: typeof args.notes === "string" ? args.notes : undefined,
          user: deps.user,
        });
        return rpcOk(id, toolText({ campaign }));
      }

      if (toolName === "spock_cloud_campaign_list") {
        const limit = Math.min(100, Math.max(1, Number(args.limit ?? 25) || 25));
        let campaigns = await deps.storage.listCampaigns(deps.allowedRepos ? 150 : limit);
        if (deps.allowedRepos) {
          campaigns = campaigns
            .filter((c) => repoAllowed(c.repo, deps.allowedRepos))
            .slice(0, limit);
        }
        const safe =
          scope === "user"
            ? campaigns.map((c) => sanitizeCampaignForUser(c as unknown as Record<string, unknown>))
            : campaigns;
        return rpcOk(id, toolText({ count: safe.length, campaigns: safe }));
      }

      if (toolName === "spock_cloud_campaign_start") {
        if (!deps.startCampaign) {
          return rpcOk(id, toolText({ error: "CampaignAgent is not configured" }, true));
        }
        const campaignId = typeof args.campaign_id === "string" ? args.campaign_id.trim() : "";
        if (!campaignId) return rpcOk(id, toolText({ error: "campaign_id is required" }, true));
        const out = await deps.startCampaign(campaignId, {
          model: typeof args.model === "string" ? args.model : undefined,
          gatewayId: typeof args.gateway_id === "string" ? args.gateway_id : undefined,
          reasoningEffort:
            args.reasoning_effort === "off" ||
            args.reasoning_effort === "low" ||
            args.reasoning_effort === "medium" ||
            args.reasoning_effort === "high"
              ? args.reasoning_effort
              : undefined,
          temperature: typeof args.temperature === "number" ? args.temperature : undefined,
          topP: typeof args.top_p === "number" ? args.top_p : undefined,
          maxTokens: typeof args.max_tokens === "number" ? args.max_tokens : undefined,
          budgetUsd: typeof args.budget_usd === "number" ? args.budget_usd : undefined,
          maxTokensTotal:
            typeof args.max_tokens_total === "number" ? args.max_tokens_total : undefined,
          durationMs: typeof args.duration_ms === "number" ? args.duration_ms : undefined,
          repoArtifactHash:
            typeof args.repo_artifact_hash === "string" ? args.repo_artifact_hash : undefined,
          vendorArtifactHash:
            typeof args.vendor_artifact_hash === "string" ? args.vendor_artifact_hash : undefined,
          maxIterations:
            typeof args.max_iterations === "number" ? args.max_iterations : undefined,
        });
        return rpcOk(id, toolText(out));
      }

      if (toolName === "spock_cloud_campaign_stop") {
        if (!deps.controlCampaign) {
          return rpcOk(id, toolText({ error: "CampaignAgent is not configured" }, true));
        }
        const campaignId = typeof args.campaign_id === "string" ? args.campaign_id.trim() : "";
        if (!campaignId) return rpcOk(id, toolText({ error: "campaign_id is required" }, true));
        if (deps.allowedRepos) {
          const camp = await deps.storage.getCampaign(campaignId);
          if (!camp || !repoAllowed(camp.repo, deps.allowedRepos)) {
            return rpcOk(id, toolText({ error: `campaign '${campaignId}' not found` }, true));
          }
        }
        const action =
          args.action === "pause" || args.action === "resume" ? args.action : "stop";
        const out = await deps.controlCampaign(
          campaignId,
          action,
          typeof args.reason === "string" ? args.reason : undefined,
        );
        return rpcOk(id, toolText(out));
      }

      if (toolName === "spock_cloud_campaign_status") {
        if (!deps.getCampaignStatus) {
          return rpcOk(id, toolText({ error: "CampaignAgent is not configured" }, true));
        }
        const campaignId = typeof args.campaign_id === "string" ? args.campaign_id.trim() : "";
        if (!campaignId) return rpcOk(id, toolText({ error: "campaign_id is required" }, true));
        if (deps.allowedRepos) {
          const camp = await deps.storage.getCampaign(campaignId);
          if (!camp || !repoAllowed(camp.repo, deps.allowedRepos)) {
            return rpcOk(id, toolText({ error: `campaign '${campaignId}' not found` }, true));
          }
        }
        const out = await deps.getCampaignStatus(campaignId);
        if (!out) return rpcOk(id, toolText({ error: `campaign '${campaignId}' not found` }, true));
        if (scope === "user") {
          const camp = out.campaign && typeof out.campaign === "object"
            ? sanitizeCampaignForUser(out.campaign as Record<string, unknown>)
            : out.campaign;
          const agent = out.agent && typeof out.agent === "object"
            ? sanitizeCampaignForUser(out.agent as Record<string, unknown>)
            : out.agent;
          return rpcOk(id, toolText({ ...out, campaign: camp, agent }));
        }
        return rpcOk(id, toolText(out));
      }

      if (toolName === "spock_cloud_campaign_logs") {
        if (!deps.getCampaignLogs) {
          return rpcOk(id, toolText({ error: "CampaignAgent is not configured" }, true));
        }
        const campaignId = typeof args.campaign_id === "string" ? args.campaign_id.trim() : "";
        if (!campaignId) return rpcOk(id, toolText({ error: "campaign_id is required" }, true));
        if (deps.allowedRepos) {
          const camp = await deps.storage.getCampaign(campaignId);
          if (!camp || !repoAllowed(camp.repo, deps.allowedRepos)) {
            return rpcOk(id, toolText({ error: `campaign '${campaignId}' not found` }, true));
          }
        }
        const limit = Math.min(400, Math.max(1, Number(args.limit ?? 100) || 100));
        const afterSeq = Math.max(0, Number(args.after_seq ?? 0) || 0);
        const out = await deps.getCampaignLogs(campaignId, limit, afterSeq);
        return rpcOk(id, toolText(out));
      }

      if (toolName === "spock_cloud_finding_submit") {
        if (!deps.submitFinding) {
          return rpcOk(id, toolText({ error: "finding submission not configured" }, true));
        }
        const out = await deps.submitFinding(args as unknown as McpFindingSubmitInput);
        return rpcOk(id, toolText(out));
      }

      if (toolName === "spock_cloud_artifact_upload") {
        const filename = typeof args.filename === "string" ? args.filename.trim() : "";
        if (!filename) return rpcOk(id, toolText({ error: "filename is required" }, true));
        const kind =
          typeof args.kind === "string" && args.kind.trim() ? args.kind.trim() : "blob";
        let bytes: Uint8Array;
        if (typeof args.content_base64 === "string") {
          const clean = args.content_base64.replace(/\s+/g, "");
          try {
            const bin = atob(clean);
            bytes = new Uint8Array(bin.length);
            for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
          } catch {
            return rpcOk(id, toolText({ error: "invalid base64 in content_base64" }, true));
          }
        } else if (typeof args.content_utf8 === "string") {
          bytes = new TextEncoder().encode(args.content_utf8);
        } else {
          return rpcOk(
            id,
            toolText({ error: "either content_base64 or content_utf8 is required" }, true),
          );
        }
        if (deps.uploadArtifact) {
          const saved = await deps.uploadArtifact({ filename, kind, bytes });
          return rpcOk(id, toolText(saved));
        }
        const hash = await sha256Hex(bytes);
        const existed = await deps.storage.hasArtifact(hash);
        if (!existed) {
          await deps.storage.putArtifact(hash, kind, filename, bytes);
        }
        return rpcOk(
          id,
          toolText({
            artifact_hash: hash,
            sha256: hash,
            size: bytes.byteLength,
            existed,
            storage: "keystonedb",
          }),
        );
      }

      if (toolName === "spock_cloud_finding_list") {
        await deps.storage.reapStaleVerifyingFindings().catch(() => undefined);
        const limit = Math.min(100, Math.max(1, Number(args.limit ?? 25) || 25));
        let findings = await deps.storage.listFindings({
          status: typeof args.status === "string" ? (args.status as FindingStatus) : undefined,
          repo: typeof args.repo === "string" ? args.repo : undefined,
          campaignId: typeof args.campaign_id === "string" ? args.campaign_id : undefined,
          limit: deps.allowedRepos ? 200 : limit,
        });
        if (deps.allowedRepos) {
          findings = findings
            .filter(
              (f) =>
                repoAllowed(f.repo, deps.allowedRepos) &&
                (scope === "operator" ||
                  (f.status !== "rejected" &&
                    f.status !== "dismissed" &&
                    f.status !== "pending_verify" &&
                    f.status !== "verifying")),
            )
            .slice(0, limit);
        }
        return rpcOk(id, toolText({ count: findings.length, findings }));
      }

      if (toolName === "spock_cloud_finding_get") {
        const fid = typeof args.finding_id === "string" ? args.finding_id : "";
        if (!fid) return rpcOk(id, toolText({ error: "finding_id is required" }, true));
        if (deps.allowedRepos) {
          const f = await deps.storage.getFinding(fid);
          if (!f || !repoAllowed(f.repo, deps.allowedRepos)) {
            return rpcOk(id, toolText({ error: `finding not found: ${fid}` }, true));
          }
        }
        const detail = deps.getFindingDetail
          ? await deps.getFindingDetail(fid)
          : await deps.storage.getFinding(fid);
        if (!detail) return rpcOk(id, toolText({ error: `finding not found: ${fid}` }, true));
        return rpcOk(id, toolText(detail));
      }

      if (toolName === "spock_cloud_finding_verify") {
        const fid = typeof args.finding_id === "string" ? args.finding_id : "";
        if (!fid) return rpcOk(id, toolText({ error: "finding_id is required" }, true));
        if (!deps.verifyFinding) {
          return rpcOk(id, toolText({ error: "verifier not configured" }, true));
        }
        const res = await deps.verifyFinding(fid, {
          instanceType: typeof args.instance_type === "string" ? args.instance_type : undefined,
          repoArtifactHash:
            typeof args.repo_artifact_hash === "string" && args.repo_artifact_hash.trim()
              ? args.repo_artifact_hash.trim()
              : undefined,
          vendorArtifactHash:
            typeof args.vendor_artifact_hash === "string" && args.vendor_artifact_hash.trim()
              ? args.vendor_artifact_hash.trim()
              : undefined,
        });
        return rpcOk(id, toolText(res));
      }

      if (toolName === "spock_cloud_finding_triage") {
        const fid = typeof args.finding_id === "string" ? args.finding_id : "";
        const status = typeof args.status === "string" ? (args.status as FindingStatus) : undefined;
        const attributedTo =
          typeof args.attributed_to === "string" && args.attributed_to.trim()
            ? args.attributed_to.trim()
            : undefined;
        const tags = Array.isArray(args.tags)
          ? args.tags
              .filter((t): t is string => typeof t === "string" && t.trim().length > 0)
              .map((t) => t.trim().toLowerCase().slice(0, 32))
              .slice(0, 8)
          : undefined;
        if (!fid || (!status && !attributedTo && !tags && typeof args.summary !== "string" && typeof args.pr_url !== "string")) {
          return rpcOk(id, toolText({ error: "finding_id and at least one field are required" }, true));
        }
        const updated = deps.triageFinding
          ? await deps.triageFinding(fid, {
              ...(status ? { status } : {}),
              summary: typeof args.summary === "string" ? args.summary : undefined,
              prUrl: typeof args.pr_url === "string" ? args.pr_url : undefined,
              ...(attributedTo ? { attributedTo } : {}),
              ...(tags ? { tags } : {}),
            })
          : await deps.storage.updateFinding(fid, {
              ...(status ? { status } : {}),
              ...(typeof args.summary === "string" ? { summary: args.summary } : {}),
              ...(typeof args.pr_url === "string" ? { prUrl: args.pr_url } : {}),
              ...(attributedTo ? { attributedTo } : {}),
              ...(tags ? { tags } : {}),
            });
        if (!updated) return rpcOk(id, toolText({ error: `finding not found: ${fid}` }, true));
        return rpcOk(id, toolText({ finding: updated }));
      }

      if (toolName === "spock_cloud_finding_security_triage") {
        const fid = typeof args.finding_id === "string" ? args.finding_id : "";
        if (!fid) return rpcOk(id, toolText({ error: "finding_id is required" }, true));
        if (!deps.runFindingSecurityTriage) {
          return rpcOk(id, toolText({ error: "Clef-2 security triage is not configured" }, true));
        }
        const out = await deps.runFindingSecurityTriage(fid);
        return rpcOk(id, toolText(out));
      }

      return rpcErr(id, -32601, `unknown tool: ${toolName}`);
    } catch (err) {
      return rpcOk(
        id,
        toolText({ error: err instanceof Error ? err.message : String(err) }, true),
      );
    }
  }

  return rpcErr(id, -32601, `method not found: ${method}`);
}
