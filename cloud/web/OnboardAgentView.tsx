import { Banner, Button, Input, Loader } from "@cloudflare/kumo";
import {
  CheckIcon,
  CopyIcon,
  KeyIcon,
  PlusIcon,
  RobotIcon,
  ShieldCheckIcon,
  TerminalWindowIcon,
  TrashIcon,
} from "@phosphor-icons/react";
import { type FormEvent, useCallback, useEffect, useState } from "react";

interface McpTokenSummary {
  readonly id: string;
  readonly label: string;
  readonly prefix: string;
  readonly scope: "user" | "operator";
  readonly createdAt: number;
}

type ClientTab = "claude" | "cursor" | "http" | "prompt";

const USER_TOOL_GROUPS: ReadonlyArray<{
  title: string;
  tools: ReadonlyArray<{ name: string; desc: string }>;
}> = [
  {
    title: "Repositories",
    tools: [
      { name: "spock_repos_list", desc: "List accessible repositories & DST settings" },
      { name: "spock_repo_connect", desc: "Connect a repo or configure schedule & auto-PR rules" },
    ],
  },
  {
    title: "DST Campaigns",
    tools: [
      { name: "spock_repo_scan", desc: "Start an autonomous background DST campaign" },
      { name: "spock_cloud_campaign_list", desc: "List active and recent DST campaigns" },
      { name: "spock_cloud_campaign_status", desc: "Inspect live campaign progress & findings count" },
      { name: "spock_cloud_campaign_logs", desc: "Read structured campaign activity logs" },
      { name: "spock_cloud_campaign_stop", desc: "Pause, resume, or stop a running campaign" },
    ],
  },
  {
    title: "Findings & Private Security Advisories",
    tools: [
      { name: "spock_cloud_finding_list", desc: "List verified correctness bugs & security advisories" },
      { name: "spock_cloud_finding_get", desc: "Fetch full report, 01-repro.patch, 02-fix.patch & verifier log" },
      { name: "spock_finding_repro_prompt", desc: "Mint a signed clone URL & local reproduction prompt" },
      { name: "spock_finding_acknowledge", desc: "Acknowledge a private security advisory" },
    ],
  },
  {
    title: "Spock Formal Verification",
    tools: [
      { name: "spock_cloud_check", desc: "Model-check an inline .spock specification in the cloud" },
      { name: "spock_cloud_prove", desc: "Run SMT inductive proofs (native, Z3, cvc5) on a .spock spec" },
      { name: "spock_cloud_status", desc: "Verify MCP authentication & available runtimes" },
    ],
  },
];

const OPERATOR_EXTRA_TOOLS: ReadonlyArray<{ name: string; desc: string }> = [
  { name: "spock_finding_publish", desc: "Fail-closed GitHub publisher (Private GHSA / Draft PR)" },
  { name: "spock_cloud_finding_submit", desc: "Submit a 2-commit bug finding for airgapped verification" },
  { name: "spock_cloud_finding_verify", desc: "Run airgapped VerifierSandbox on a finding" },
  { name: "spock_cloud_finding_security_triage", desc: "Run Clef-2 security classification & tags" },
  { name: "spock_cloud_jobs", desc: "List running and recent Spock runner jobs" },
  { name: "spock_cloud_config_get", desc: "Read live runner pool configuration" },
];

function formatDate(ts: number): string {
  try {
    return new Date(ts).toLocaleDateString(undefined, {
      month: "short",
      day: "numeric",
      year: "numeric",
    });
  } catch {
    return "";
  }
}

export function OnboardAgentView({
  operator,
  userLogin,
}: {
  operator: boolean;
  userLogin: string;
}) {
  const [tokens, setTokens] = useState<McpTokenSummary[]>([]);
  const [loading, setLoading] = useState(true);
  const [label, setLabel] = useState("");
  const [creating, setCreating] = useState(false);
  const [revokingId, setRevokingId] = useState<string | null>(null);
  const [freshToken, setFreshToken] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [clientTab, setClientTab] = useState<ClientTab>("claude");
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  const origin = typeof window !== "undefined" ? window.location.origin : "https://spock-cloud.leostera.dev";
  const mcpUrl = `${origin}/mcp`;
  const tokenPlaceholder = freshToken ?? "<YOUR_SPOCK_MCP_TOKEN>";

  const loadTokens = useCallback(async () => {
    try {
      const res = await fetch("/api/tokens", { credentials: "same-origin" });
      if (!res.ok) return;
      const data = (await res.json()) as { tokens?: McpTokenSummary[] };
      if (Array.isArray(data.tokens)) setTokens(data.tokens);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadTokens();
  }, [loadTokens]);

  const createToken = async (e: FormEvent) => {
    e.preventDefault();
    setCreating(true);
    setError(null);
    try {
      const res = await fetch("/api/tokens", {
        method: "POST",
        credentials: "same-origin",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ label: label.trim() || "Coding Agent" }),
      });
      const data = (await res.json().catch(() => ({}))) as { token?: string; error?: string };
      if (!res.ok || !data.token) throw new Error(data.error ?? `HTTP ${res.status}`);
      setFreshToken(data.token);
      setLabel("");
      await loadTokens();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setCreating(false);
    }
  };

  const revokeToken = async (id: string) => {
    setRevokingId(id);
    setError(null);
    try {
      const res = await fetch(`/api/tokens/${encodeURIComponent(id)}`, {
        method: "DELETE",
        credentials: "same-origin",
      });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      await loadTokens();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setRevokingId(null);
    }
  };

  const copy = (key: string, text: string) => {
    void navigator.clipboard?.writeText(text);
    setCopiedKey(key);
    window.setTimeout(() => setCopiedKey((cur) => (cur === key ? null : cur)), 1800);
  };

  const snippets: Record<ClientTab, { title: string; subtitle: string; code: string }> = {
    claude: {
      title: "Claude Code CLI",
      subtitle: "Run once in your terminal to register Spock Cloud as a Streamable HTTP MCP server.",
      code: `claude mcp add --transport http spock ${mcpUrl} \\\n  --header "Authorization: Bearer ${tokenPlaceholder}"`,
    },
    cursor: {
      title: "Cursor / Codex / Windsurf (MCP JSON)",
      subtitle: "Add to ~/.cursor/mcp.json or your editor's MCP configuration file.",
      code: JSON.stringify(
        {
          mcpServers: {
            spock: {
              url: mcpUrl,
              headers: {
                Authorization: `Bearer ${tokenPlaceholder}`,
              },
            },
          },
        },
        null,
        2,
      ),
    },
    http: {
      title: "Streamable HTTP (Pi / Generic MCP Client)",
      subtitle: "Direct MCP 2025-03-26 JSON-RPC over HTTP with Bearer authentication.",
      code: `URL: ${mcpUrl}\nMethod: POST\nHeaders:\n  Authorization: Bearer ${tokenPlaceholder}\n  Content-Type: application/json\n\n# Quick smoke test:\ncurl -sS -X POST ${mcpUrl} \\\n  -H "Authorization: Bearer ${tokenPlaceholder}" \\\n  -H "Content-Type: application/json" \\\n  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'`,
    },
    prompt: {
      title: "Agent System Prompt / Workflow",
      subtitle: "Paste into CLAUDE.md, AGENTS.md, or a chat turn so your agent knows how to drive Spock.",
      code: `You have access to Spock Cloud via the \`spock\` MCP server (${mcpUrl}).\n- Call \`spock_repos_list\` to inspect connected repositories.\n- Call \`spock_repo_scan\` to launch an autonomous deterministic simulation testing (DST) campaign.\n- Call \`spock_cloud_finding_list\` and \`spock_cloud_finding_get\` to inspect verified bugs and private advisories.\n- Call \`spock_finding_repro_prompt\` to get a signed git clone URL and exact reproduction commands.\n- Call \`spock_cloud_check\` or \`spock_cloud_prove\` to formally verify inline .spock specs.`,
    },
  };

  const activeSnippet = snippets[clientTab];

  return (
    <main className="flex-1 overflow-y-auto p-6">
      <div className="max-w-4xl mx-auto space-y-6">
        <div className="pb-4 border-b border-[var(--spock-hair)] flex flex-wrap items-start justify-between gap-3">
          <div>
            <div className="flex items-center gap-2">
              <RobotIcon size={20} className="text-[var(--spock-teal)]" />
              <h1 className="font-display text-lg font-bold tracking-tight">Onboard your agent</h1>
            </div>
            <p className="text-xs text-[var(--spock-ink-2)] mt-1">
              Connect Claude Code, Cursor, Codex, or Pi to Spock Cloud over authenticated MCP (
              <span className="font-mono">{mcpUrl}</span>). Every call is scoped to{" "}
              <span className="font-mono">@{userLogin}</span>.
            </p>
          </div>
          <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border border-[var(--spock-hair)] bg-[var(--spock-paper)] text-[11px] font-mono text-[var(--spock-ink-2)]">
            <ShieldCheckIcon size={13} className="text-[var(--spock-teal)]" />
            <span>{operator ? "Operator MCP" : "Repo-scoped MCP"}</span>
          </span>
        </div>

        {error && <Banner variant="error">{error}</Banner>}

        {/* Step 1: MCP Access Tokens */}
        <section className="rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-surface)] overflow-hidden">
          <div className="px-4 py-3 border-b border-[var(--spock-hair)] bg-[var(--spock-paper)]/60 flex items-center justify-between gap-2">
            <div className="flex items-center gap-2 text-xs font-semibold">
              <KeyIcon size={14} className="text-[var(--spock-teal)]" />
              <span>1. Create an MCP Access Token</span>
            </div>
            <span className="text-[11px] font-mono text-[var(--spock-ink-3)]">
              Bearer auth · revocable anytime
            </span>
          </div>

          <div className="p-4 space-y-4">
            <form onSubmit={(e) => void createToken(e)} className="flex flex-wrap items-end gap-2">
              <div className="flex-1 min-w-[200px]">
                <Input
                  label="Token label"
                  placeholder="e.g. Claude Code on MacBook"
                  value={label}
                  onChange={(e) => setLabel(e.target.value)}
                />
              </div>
              <Button type="submit" variant="primary" size="base" disabled={creating}>
                <PlusIcon size={14} />
                <span>{creating ? "Generating…" : "Generate token"}</span>
              </Button>
            </form>

            {freshToken && (
              <div className="rounded-md border border-[var(--spock-teal)]/40 bg-[var(--spock-teal)]/10 p-3 space-y-2">
                <div className="flex items-center justify-between gap-2 text-xs">
                  <span className="font-semibold text-[var(--spock-ink)]">
                    Copy this token now — it won’t be shown again.
                  </span>
                  <Button
                    variant="secondary"
                    size="sm"
                    onClick={() => copy("fresh-token", freshToken)}
                  >
                    {copiedKey === "fresh-token" ? <CheckIcon size={12} /> : <CopyIcon size={12} />}
                    <span>{copiedKey === "fresh-token" ? "Copied" : "Copy token"}</span>
                  </Button>
                </div>
                <pre className="p-2 rounded bg-[var(--spock-surface)] border border-[var(--spock-hair)] font-mono text-[11px] overflow-x-auto select-all">
                  {freshToken}
                </pre>
                <div className="text-[11px] text-[var(--spock-ink-2)]">
                  The setup snippets below are pre-filled with this token automatically.
                </div>
              </div>
            )}

            {loading ? (
              <div className="py-3 flex items-center gap-2 text-xs text-[var(--spock-ink-3)]">
                <Loader size={14} />
                <span>Loading tokens…</span>
              </div>
            ) : tokens.length === 0 ? (
              <div className="text-xs text-[var(--spock-ink-3)]">
                No active MCP tokens yet. Generate one above to connect your agent.
              </div>
            ) : (
              <div className="divide-y divide-[var(--spock-hair)] border border-[var(--spock-hair)] rounded-md overflow-hidden">
                {tokens.map((t) => (
                  <div
                    key={t.id}
                    className="px-3 py-2 flex items-center justify-between gap-3 text-xs bg-[var(--spock-surface)]"
                  >
                    <div className="min-w-0">
                      <div className="font-medium truncate">{t.label}</div>
                      <div className="text-[11px] font-mono text-[var(--spock-ink-3)]">
                        {t.prefix} · created {formatDate(t.createdAt)}
                      </div>
                    </div>
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled={revokingId === t.id}
                      onClick={() => void revokeToken(t.id)}
                    >
                      <TrashIcon size={12} />
                      <span>{revokingId === t.id ? "Revoking…" : "Revoke"}</span>
                    </Button>
                  </div>
                ))}
              </div>
            )}
          </div>
        </section>

        {/* Step 2: Copy-Paste Setup */}
        <section className="rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-surface)] overflow-hidden">
          <div className="px-4 py-3 border-b border-[var(--spock-hair)] bg-[var(--spock-paper)]/60 flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2 text-xs font-semibold">
              <TerminalWindowIcon size={14} className="text-[var(--spock-teal)]" />
              <span>2. Connect Your Agent</span>
            </div>
            <div className="flex items-center gap-1">
              {(
                [
                  ["claude", "Claude Code"],
                  ["cursor", "Cursor / JSON"],
                  ["http", "HTTP / cURL"],
                  ["prompt", "Agent Prompt"],
                ] as const
              ).map(([id, text]) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => setClientTab(id)}
                  className={`px-2.5 py-1 rounded text-xs transition-colors ${
                    clientTab === id
                      ? "bg-[var(--spock-surface)] text-[var(--spock-ink)] font-semibold border border-[var(--spock-hair)]"
                      : "text-[var(--spock-ink-2)] hover:text-[var(--spock-ink)] border border-transparent"
                  }`}
                >
                  {text}
                </button>
              ))}
            </div>
          </div>

          <div className="p-4 space-y-2.5">
            <div className="flex items-center justify-between gap-2">
              <div>
                <div className="text-xs font-semibold">{activeSnippet.title}</div>
                <div className="text-[11px] text-[var(--spock-ink-2)]">{activeSnippet.subtitle}</div>
              </div>
              <Button
                variant="secondary"
                size="sm"
                onClick={() => copy(`snippet-${clientTab}`, activeSnippet.code)}
              >
                {copiedKey === `snippet-${clientTab}` ? (
                  <CheckIcon size={12} />
                ) : (
                  <CopyIcon size={12} />
                )}
                <span>{copiedKey === `snippet-${clientTab}` ? "Copied" : "Copy"}</span>
              </Button>
            </div>
            <pre className="p-3 rounded-md border border-[var(--spock-term-border)] bg-[var(--spock-term-bg)] text-[var(--spock-term-ink)] font-mono text-[11px] leading-relaxed overflow-x-auto">
              {activeSnippet.code}
            </pre>
          </div>
        </section>

        {/* Step 3: Available Tools */}
        <section className="rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-surface)] overflow-hidden">
          <div className="px-4 py-3 border-b border-[var(--spock-hair)] bg-[var(--spock-paper)]/60 text-xs font-semibold">
            3. Available MCP Tools
          </div>
          <div className="p-4 space-y-4">
            {[
              ...USER_TOOL_GROUPS,
              ...(operator ? [{ title: "Operator Controls", tools: OPERATOR_EXTRA_TOOLS }] : []),
            ].map((group) => (
              <div key={group.title} className="space-y-1.5">
                <div className="text-[11px] font-mono uppercase tracking-wider text-[var(--spock-ink-3)]">
                  {group.title}
                </div>
                <div className="grid grid-cols-1 md:grid-cols-2 gap-2">
                  {group.tools.map((t) => (
                    <div
                      key={t.name}
                      className="px-3 py-2 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-paper)]/40"
                    >
                      <div className="font-mono text-xs font-semibold text-[var(--spock-ink)]">
                        {t.name}
                      </div>
                      <div className="text-[11px] text-[var(--spock-ink-2)] mt-0.5">{t.desc}</div>
                    </div>
                  ))}
                </div>
              </div>
            ))}
          </div>
        </section>
      </div>
    </main>
  );
}
