import { Banner, Button, Loader } from "@cloudflare/kumo";
import {
  CheckIcon,
  CopyIcon,
  CpuIcon,
  HardDrivesIcon,
  LightningIcon,
  ShieldCheckIcon,
} from "@phosphor-icons/react";
import { useCallback, useEffect, useState } from "react";

export interface OnlineNodeInfo {
  readonly nodeId: string;
  readonly name: string;
  readonly os: string;
  readonly arch: string;
  readonly slots: number;
  readonly sandbox: "docker" | "local";
  readonly version: string;
  readonly lanPeers: number;
  readonly connectedAt: number;
  readonly lastSeenAt: number;
  readonly busyCount: number;
  readonly tags: string[];
}

function formatAgo(ts: number): string {
  const sec = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (sec < 60) return `${sec}s ago`;
  const min = Math.floor(sec / 60);
  if (min < 60) return `${min}m ago`;
  return `${Math.floor(min / 60)}h ago`;
}

export function NodesView({
  onNodesLoaded,
}: {
  onNodesLoaded?: (nodes: OnlineNodeInfo[]) => void;
}) {
  const [nodes, setNodes] = useState<OnlineNodeInfo[]>([]);
  const [loading, setLoading] = useState(true);
  const [pingingId, setPingingId] = useState<string | null>(null);
  const [pingResults, setPingResults] = useState<Record<string, string>>({});
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const origin =
    typeof window !== "undefined" ? window.location.origin : "https://spock-cloud.leostera.dev";

  const loadNodes = useCallback(async () => {
    try {
      const res = await fetch("/api/nodes", { credentials: "same-origin" });
      if (!res.ok) return;
      const data = (await res.json()) as { nodes?: OnlineNodeInfo[] };
      const list = Array.isArray(data.nodes) ? data.nodes : [];
      setNodes(list);
      onNodesLoaded?.(list);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  }, [onNodesLoaded]);

  useEffect(() => {
    void loadNodes();
    const t = window.setInterval(() => void loadNodes(), 8_000);
    return () => window.clearInterval(t);
  }, [loadNodes]);

  const pingNode = async (nodeId: string) => {
    setPingingId(nodeId);
    setError(null);
    try {
      const res = await fetch(`/api/nodes/${encodeURIComponent(nodeId)}/ping`, {
        method: "POST",
        credentials: "same-origin",
      });
      const data = (await res.json().catch(() => ({}))) as {
        ok?: boolean;
        wall_ms?: number;
        error?: string;
      };
      if (!res.ok || !data.ok) {
        setPingResults((prev) => ({ ...prev, [nodeId]: data.error ?? `HTTP ${res.status}` }));
      } else {
        setPingResults((prev) => ({ ...prev, [nodeId]: `pong · ${data.wall_ms ?? 0}ms` }));
      }
    } finally {
      setPingingId(null);
    }
  };

  const copy = (key: string, text: string) => {
    void navigator.clipboard?.writeText(text);
    setCopiedKey(key);
    window.setTimeout(() => setCopiedKey((cur) => (cur === key ? null : cur)), 1800);
  };

  const joinSnippet = `spock cloud login ${origin}\nspock cloud join`;
  const totalSlots = nodes.reduce((sum, n) => sum + n.slots, 0);

  return (
    <main className="flex-1 overflow-y-auto p-6">
      <div className="max-w-4xl mx-auto space-y-5">
        <div className="pb-4 border-b border-[var(--spock-hair)] flex flex-wrap items-start justify-between gap-3">
          <div>
            <div className="flex items-center gap-2">
              <HardDrivesIcon size={20} className="text-[var(--spock-teal)]" />
              <h1 className="font-display text-lg font-bold tracking-tight">Compute Nodes</h1>
            </div>
            <p className="text-xs text-[var(--spock-ink-2)] mt-1">
              Join your own Mac, Linux box, or LAN mesh over outbound WSS to run remote-triggered
              DST campaigns locally with zero open ports.
            </p>
          </div>
          {nodes.length > 0 && (
            <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border border-emerald-300 dark:border-emerald-800 bg-emerald-50 dark:bg-emerald-950/40 text-emerald-700 dark:text-emerald-300 text-xs font-mono">
              <span className="w-1.5 h-1.5 rounded-full bg-emerald-500 animate-pulse" />
              <span>
                {nodes.length} online · {totalSlots} slots
              </span>
            </span>
          )}
        </div>

        {error && <Banner variant="error">{error}</Banner>}

        {loading ? (
          <div className="py-12 flex items-center justify-center gap-2 text-xs text-[var(--spock-ink-3)]">
            <Loader size={16} />
            <span>Checking connected nodes…</span>
          </div>
        ) : nodes.length === 0 ? (
          <div className="rounded-xl border border-dashed border-[var(--spock-hair-strong)] bg-[var(--spock-surface)] p-8 space-y-5">
            <div className="max-w-md mx-auto text-center space-y-2">
              <div className="flex justify-center text-[var(--spock-ink-3)]">
                <CpuIcon size={32} />
              </div>
              <h2 className="font-display text-base font-bold tracking-tight">
                No local compute nodes joined yet
              </h2>
              <p className="text-xs text-[var(--spock-ink-2)] leading-relaxed">
                Run these two commands on any machine you own to connect it to your private Spock
                Cloud fleet. Your node only accepts campaigns owned by your account.
              </p>
            </div>

            <div className="max-w-lg mx-auto space-y-2">
              <div className="flex items-center justify-between text-[11px] text-[var(--spock-ink-2)]">
                <span className="font-mono">Connect a local machine</span>
                <Button variant="secondary" size="sm" onClick={() => copy("join", joinSnippet)}>
                  {copiedKey === "join" ? <CheckIcon size={12} /> : <CopyIcon size={12} />}
                  <span>{copiedKey === "join" ? "Copied" : "Copy"}</span>
                </Button>
              </div>
              <pre className="p-3 rounded-md border border-[var(--spock-term-border)] bg-[var(--spock-term-bg)] text-[var(--spock-term-ink)] font-mono text-xs leading-relaxed overflow-x-auto">
                {joinSnippet}
              </pre>
            </div>
          </div>
        ) : (
          <div className="space-y-3">
            {nodes.map((node) => (
              <div
                key={node.nodeId}
                className="rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-surface)] p-4 flex flex-wrap items-center justify-between gap-4"
              >
                <div className="space-y-1 min-w-0">
                  <div className="flex items-center gap-2 flex-wrap">
                    <span className="w-2 h-2 rounded-full bg-emerald-500 shrink-0" />
                    <span className="font-mono text-sm font-semibold">{node.name}</span>
                    <span className="px-2 py-0.5 rounded-full border border-[var(--spock-hair)] bg-[var(--spock-paper)] text-[10px] font-mono text-[var(--spock-ink-2)]">
                      {node.os}/{node.arch}
                    </span>
                    <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full border border-[var(--spock-teal)]/30 bg-[var(--spock-teal)]/10 text-[var(--spock-teal)] text-[10px] font-mono">
                      <ShieldCheckIcon size={11} />
                      <span>{node.sandbox === "docker" ? "docker --network=none" : "local sandbox"}</span>
                    </span>
                  </div>
                  <div className="text-xs font-mono text-[var(--spock-ink-3)] flex flex-wrap items-center gap-3">
                    <span>
                      {node.slots - node.busyCount}/{node.slots} free slots
                    </span>
                    {node.lanPeers > 0 && <span>· {node.lanPeers} LAN mesh peers</span>}
                    <span>· v{node.version}</span>
                    <span>· heartbeat {formatAgo(node.lastSeenAt)}</span>
                  </div>
                </div>

                <div className="flex items-center gap-2 shrink-0">
                  {pingResults[node.nodeId] && (
                    <span className="text-xs font-mono text-[var(--spock-teal)]">
                      {pingResults[node.nodeId]}
                    </span>
                  )}
                  <Button
                    variant="secondary"
                    size="sm"
                    disabled={pingingId === node.nodeId}
                    onClick={() => void pingNode(node.nodeId)}
                  >
                    <LightningIcon size={12} />
                    <span>{pingingId === node.nodeId ? "Pinging…" : "Ping"}</span>
                  </Button>
                </div>
              </div>
            ))}

            <div className="rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-paper)]/50 p-4 flex flex-wrap items-center justify-between gap-3 text-xs">
              <div className="text-[var(--spock-ink-2)]">
                Add another machine by running <code className="font-mono">spock cloud join</code>,
                then pick it under <strong>Compute</strong> on any connected repository.
              </div>
              <Button variant="secondary" size="sm" onClick={() => copy("join-more", joinSnippet)}>
                {copiedKey === "join-more" ? <CheckIcon size={12} /> : <CopyIcon size={12} />}
                <span>{copiedKey === "join-more" ? "Copied" : "Copy command"}</span>
              </Button>
            </div>
          </div>
        )}
      </div>
    </main>
  );
}
