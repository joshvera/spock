import { Banner, Button, Empty, Loader } from "@cloudflare/kumo";
import {
  BugIcon,
  CheckIcon,
  ClockIcon,
  PauseIcon,
  PlayIcon,
  PlusIcon,
  RobotIcon,
  StopIcon,
  TerminalWindowIcon,
  XIcon,
} from "@phosphor-icons/react";
import { useEffect, useMemo, useState } from "react";
import { LangIcon } from "./LangIcon.tsx";
import type {
  AiModelOption,
  CampaignAgentState,
  CampaignDefaults,
  CampaignLogEntry,
  CampaignRecord,
  FindingRecord,
  ReasoningEffort,
} from "./types.ts";

function formatAgo(ts: number): string {
  const sec = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (sec < 60) return `${sec}s`;
  if (sec < 3600) return `${Math.floor(sec / 60)}m`;
  if (sec < 86400) return `${Math.floor(sec / 3600)}h`;
  return `${Math.floor(sec / 86400)}d`;
}

function CampaignStatusIcon({ status }: { status: string }) {
  switch (status) {
    case "running":
      return <Loader size="sm" />;
    case "completed":
      return (
        <CheckIcon size={13} weight="bold" className="text-emerald-600 dark:text-emerald-400 shrink-0" />
      );
    case "paused":
      return <PauseIcon size={13} weight="fill" className="text-amber-500 shrink-0" />;
    case "budget_exhausted":
    case "time_expired":
      return <ClockIcon size={13} weight="bold" className="text-amber-600 dark:text-amber-400 shrink-0" />;
    case "cancelled":
    default:
      return <XIcon size={13} weight="bold" className="text-[var(--spock-ink-3)] shrink-0" />;
  }
}

export function ModelSelect({
  value,
  onChange,
  models,
  className = "",
}: {
  value: string;
  onChange: (next: string) => void;
  models: AiModelOption[];
  className?: string;
}) {
  const workersModels = useMemo(() => models.filter((m) => m.source === "workers-ai"), [models]);
  const gatewayModels = useMemo(() => models.filter((m) => m.source === "ai-gateway"), [models]);
  const hasCurrent = useMemo(() => models.some((m) => m.id === value), [models, value]);

  return (
    <select value={value} onChange={(e) => onChange(e.target.value)} className={className}>
      {!hasCurrent && value && <option value={value}>{value}</option>}
      {workersModels.length > 0 && (
        <optgroup label="Workers AI (binding)">
          {workersModels.map((m) => (
            <option key={m.id} value={m.id}>
              {m.label} {m.supportsReasoning ? "· thinking" : ""}
            </option>
          ))}
        </optgroup>
      )}
      {gatewayModels.length > 0 && (
        <optgroup label="AI Gateway (Unified Billing / BYOK)">
          {gatewayModels.map((m) => (
            <option key={m.id} value={m.id}>
              {m.provider} · {m.label} {m.supportsReasoning ? "· thinking" : ""}
            </option>
          ))}
        </optgroup>
      )}
    </select>
  );
}

export function CampaignsTab({
  campaigns,
  findings,
  models,
  campaignDefaults,
  logsByCampaign,
  selectedId,
  onSelectId,
  onCampaignUpdated,
  onOpenFinding,
}: {
  campaigns: CampaignRecord[];
  findings: FindingRecord[];
  models: AiModelOption[];
  campaignDefaults: CampaignDefaults | null;
  logsByCampaign: Record<string, CampaignLogEntry[]>;
  selectedId: string | null;
  onSelectId: (id: string) => void;
  onCampaignUpdated: (c: CampaignRecord) => void;
  onOpenFinding: (findingId: string) => void;
}) {
  const [showNew, setShowNew] = useState(false);
  const [repo, setRepo] = useState("");
  const [baseSha, setBaseSha] = useState("");
  const [ecosystem, setEcosystem] = useState("python");
  const [model, setModel] = useState(
    campaignDefaults?.model ?? "@cf/deepseek-ai/deepseek-v4.1-flash-1017",
  );
  const [reasoningEffort, setReasoningEffort] = useState<ReasoningEffort>(
    campaignDefaults?.reasoningEffort ?? "medium",
  );
  const [temperature, setTemperature] = useState<string>(
    campaignDefaults?.temperature != null ? String(campaignDefaults.temperature) : "",
  );
  const [maxTokens, setMaxTokens] = useState<string>(String(campaignDefaults?.maxTokens ?? 8192));
  const [limitMode, setLimitMode] = useState<"tokens" | "spend" | "both">(
    campaignDefaults?.budgetUsd != null && campaignDefaults?.maxTokensTotal != null
      ? "both"
      : campaignDefaults?.maxTokensTotal != null
        ? "tokens"
        : "spend",
  );
  const [budgetUsd, setBudgetUsd] = useState(String(campaignDefaults?.budgetUsd ?? 2.0));
  const [maxTokensTotal, setMaxTokensTotal] = useState(
    String(campaignDefaults?.maxTokensTotal ?? 500_000),
  );
  const [durationMin, setDurationMin] = useState(
    String(Math.round((campaignDefaults?.durationMs ?? 30 * 60_000) / 60_000)),
  );
  const [notes, setNotes] = useState("");
  const [attributedTo, setAttributedTo] = useState("");
  const [creating, setCreating] = useState(false);

  const [agentState, setAgentState] = useState<CampaignAgentState | null>(null);
  const [fetchedLogs, setFetchedLogs] = useState<CampaignLogEntry[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // Sync form defaults when opening the New Campaign panel
  useEffect(() => {
    if (!showNew || !campaignDefaults) return;
    setModel(campaignDefaults.model);
    setReasoningEffort(campaignDefaults.reasoningEffort);
    setTemperature(
      campaignDefaults.temperature != null ? String(campaignDefaults.temperature) : "",
    );
    setMaxTokens(String(campaignDefaults.maxTokens));
    setDurationMin(String(Math.max(1, Math.round(campaignDefaults.durationMs / 60_000))));
    setBudgetUsd(String(campaignDefaults.budgetUsd ?? 2.0));
    setMaxTokensTotal(String(campaignDefaults.maxTokensTotal ?? 500_000));
    setLimitMode(
      campaignDefaults.budgetUsd != null && campaignDefaults.maxTokensTotal != null
        ? "both"
        : campaignDefaults.maxTokensTotal != null
          ? "tokens"
          : "spend",
    );
  }, [showNew, campaignDefaults]);

  const selectedModelMeta = useMemo(
    () => models.find((m) => m.id === model) ?? null,
    [models, model],
  );

  const selected = useMemo(
    () => campaigns.find((c) => c.id === selectedId) ?? campaigns[0] ?? null,
    [campaigns, selectedId],
  );

  useEffect(() => {
    if (selected && selected.id !== selectedId) {
      onSelectId(selected.id);
    }
  }, [selected, selectedId, onSelectId]);

  useEffect(() => {
    if (!selected) {
      setAgentState(null);
      setFetchedLogs([]);
      return;
    }
    let cancelled = false;
    setError(null);
    Promise.all([
      fetch(`/api/campaigns/${encodeURIComponent(selected.id)}/status`).then((r) =>
        r.ok ? (r.json() as Promise<{ state?: CampaignAgentState | null }>) : { state: null },
      ),
      fetch(`/api/campaigns/${encodeURIComponent(selected.id)}/logs?limit=200`).then((r) =>
        r.ok ? (r.json() as Promise<{ logs?: CampaignLogEntry[] }>) : { logs: [] },
      ),
    ])
      .then(([st, lg]) => {
        if (cancelled) return;
        setAgentState(st.state ?? null);
        setFetchedLogs(lg.logs ?? []);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [selected?.id, selected?.updatedAt]);

  const mergedLogs = useMemo(() => {
    if (!selected) return [];
    const live = logsByCampaign[selected.id] ?? [];
    const bySeq = new Map<number, CampaignLogEntry>();
    for (const l of fetchedLogs) bySeq.set(l.seq, l);
    for (const l of live) bySeq.set(l.seq, l);
    return Array.from(bySeq.values()).sort((a, b) => a.seq - b.seq);
  }, [selected, fetchedLogs, logsByCampaign]);

  const linkedFindings = useMemo(
    () => (selected ? findings.filter((f) => f.campaignId === selected.id) : []),
    [findings, selected],
  );

  async function launchCampaign(ev: React.FormEvent) {
    ev.preventDefault();
    if (!repo.trim() || !baseSha.trim()) return;
    setCreating(true);
    setError(null);
    try {
      const parsedTemp = temperature.trim() === "" ? null : Number(temperature);
      const effectiveBudgetUsd =
        limitMode === "spend" || limitMode === "both" ? Math.max(0.05, Number(budgetUsd) || 2.0) : null;
      const effectiveMaxTokensTotal =
        limitMode === "tokens" || limitMode === "both"
          ? Math.max(1000, Math.floor(Number(maxTokensTotal) || 500_000))
          : null;
      const res = await fetch("/api/campaigns", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          repo: repo.trim(),
          base_sha: baseSha.trim(),
          visibility: "public",
          ecosystem: ecosystem.trim() || "python",
          model: model.trim(),
          reasoning_effort: reasoningEffort,
          temperature: Number.isFinite(parsedTemp) ? parsedTemp : null,
          max_tokens: Math.max(256, Math.floor(Number(maxTokens) || 8192)),
          budget_usd: effectiveBudgetUsd,
          max_tokens_total: effectiveMaxTokensTotal,
          duration_ms: Math.max(1, Math.floor(Number(durationMin) || 30)) * 60_000,
          notes: notes.trim() || undefined,
          attributed_to: attributedTo.trim() || undefined,
          start_now: true,
        }),
      });
      const json = (await res.json()) as {
        campaign?: CampaignRecord;
        state?: CampaignAgentState;
        error?: string;
      };
      if (json.campaign) {
        onCampaignUpdated(json.campaign);
        onSelectId(json.campaign.id);
      }
      if (!res.ok) throw new Error(json.error ?? `HTTP ${res.status}`);
      if (json.state) setAgentState(json.state);
      setShowNew(false);
      setRepo("");
      setBaseSha("");
      setNotes("");
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setCreating(false);
    }
  }

  async function control(action: "start" | "pause" | "resume" | "stop") {
    if (!selected) return;
    setBusy(true);
    setError(null);
    try {
      const res = await fetch(`/api/campaigns/${encodeURIComponent(selected.id)}/${action}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({}),
      });
      const json = (await res.json()) as {
        campaign?: CampaignRecord;
        state?: CampaignAgentState;
        error?: string;
      };
      if (!res.ok) throw new Error(json.error ?? `HTTP ${res.status}`);
      if (json.campaign) onCampaignUpdated(json.campaign);
      if (json.state) setAgentState(json.state);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  const totalTokens = agentState ? agentState.inputTokens + agentState.outputTokens : 0;

  return (
    <div className="flex-1 min-h-0 flex flex-col lg:flex-row overflow-hidden bg-[var(--spock-surface)]">
      {/* Dense Campaigns List */}
      <div className="w-full lg:w-[340px] xl:w-[370px] shrink-0 border-b lg:border-b-0 lg:border-r border-[var(--spock-hair)] bg-[var(--spock-surface)] flex flex-col min-h-0 max-h-[45vh] lg:max-h-none">
        <div className="px-3 py-2 border-b border-[var(--spock-hair)] flex items-center justify-between gap-2 shrink-0">
          <span className="text-xs font-mono text-[var(--spock-ink-2)]">
            {campaigns.length} campaign{campaigns.length === 1 ? "" : "s"}
          </span>
          <Button
            size="sm"
            variant="primary"
            icon={<PlusIcon size={13} />}
            onClick={() => setShowNew((v) => !v)}
          >
            New
          </Button>
        </div>

        {showNew && (
          <form
            onSubmit={(e) => void launchCampaign(e)}
            className="p-3 border-b border-[var(--spock-hair)] bg-[var(--spock-paper)] space-y-2 shrink-0 overflow-y-auto max-h-[60vh]"
          >
            <input
              type="text"
              value={repo}
              onChange={(e) => setRepo(e.target.value)}
              placeholder="owner/repo (e.g. python-hyper/h11)"
              required
              className="w-full h-7 px-2 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs font-mono"
            />
            <div className="grid grid-cols-3 gap-1.5">
              <input
                type="text"
                value={baseSha}
                onChange={(e) => setBaseSha(e.target.value)}
                placeholder="Pinned SHA"
                required
                className="col-span-2 h-7 px-2 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs font-mono"
              />
              <select
                value={ecosystem}
                onChange={(e) => setEcosystem(e.target.value)}
                aria-label="Language"
                className="h-7 px-1.5 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs font-mono"
              >
                <option value="python">python</option>
                <option value="rust">rust</option>
                <option value="go">go</option>
                <option value="ruby">ruby</option>
                <option value="js">js</option>
                <option value="c">c</option>
              </select>
            </div>

            <div>
              <label className="block text-[10px] font-mono text-[var(--spock-ink-3)] mb-0.5">
                Model (from AI binding)
              </label>
              <ModelSelect
                value={model}
                onChange={setModel}
                models={models}
                className="w-full h-7 px-1.5 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs font-mono"
              />
            </div>

            <div className="grid grid-cols-3 gap-1.5">
              <div>
                <label className="block text-[10px] font-mono text-[var(--spock-ink-3)] mb-0.5">
                  Thinking
                </label>
                <select
                  value={reasoningEffort}
                  onChange={(e) => setReasoningEffort(e.target.value as ReasoningEffort)}
                  title={
                    selectedModelMeta && !selectedModelMeta.supportsReasoning
                      ? "Selected model ignores reasoning_effort"
                      : "Reasoning / thinking effort"
                  }
                  className="w-full h-7 px-1.5 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs font-mono"
                >
                  <option value="off">off</option>
                  <option value="low">low</option>
                  <option value="medium">medium</option>
                  <option value="high">high</option>
                </select>
              </div>
              <div>
                <label className="block text-[10px] font-mono text-[var(--spock-ink-3)] mb-0.5">
                  Temp
                </label>
                <input
                  type="number"
                  step="0.1"
                  min="0"
                  max="2"
                  value={temperature}
                  onChange={(e) => setTemperature(e.target.value)}
                  placeholder="auto"
                  className="w-full h-7 px-2 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs font-mono"
                />
              </div>
              <div>
                <label className="block text-[10px] font-mono text-[var(--spock-ink-3)] mb-0.5">
                  Out / turn
                </label>
                <input
                  type="number"
                  step="512"
                  min="256"
                  value={maxTokens}
                  onChange={(e) => setMaxTokens(e.target.value)}
                  className="w-full h-7 px-2 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs font-mono"
                />
              </div>
            </div>

            <div className="grid grid-cols-2 gap-1.5">
              <div>
                <label className="block text-[10px] font-mono text-[var(--spock-ink-3)] mb-0.5">
                  Time limit (min)
                </label>
                <input
                  type="number"
                  min="1"
                  required
                  value={durationMin}
                  onChange={(e) => setDurationMin(e.target.value)}
                  className="w-full h-7 px-2 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs font-mono"
                />
              </div>
              <div>
                <label className="block text-[10px] font-mono text-[var(--spock-ink-3)] mb-0.5">
                  Usage cap
                </label>
                <select
                  value={limitMode}
                  onChange={(e) => setLimitMode(e.target.value as "tokens" | "spend" | "both")}
                  className="w-full h-7 px-1.5 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs font-mono"
                >
                  <option value="both">Spend + Tokens</option>
                  <option value="tokens">Token limit</option>
                  <option value="spend">Spend limit ($)</option>
                </select>
              </div>
            </div>

            <div className="grid grid-cols-2 gap-1.5">
              {(limitMode === "spend" || limitMode === "both") && (
                <div>
                  <label className="block text-[10px] font-mono text-[var(--spock-ink-3)] mb-0.5">
                    Max spend ($)
                  </label>
                  <input
                    type="number"
                    step="0.25"
                    min="0.05"
                    required
                    value={budgetUsd}
                    onChange={(e) => setBudgetUsd(e.target.value)}
                    className="w-full h-7 px-2 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs font-mono"
                  />
                </div>
              )}
              {(limitMode === "tokens" || limitMode === "both") && (
                <div>
                  <label className="block text-[10px] font-mono text-[var(--spock-ink-3)] mb-0.5">
                    Total tokens
                  </label>
                  <input
                    type="number"
                    step="100000"
                    min="1000"
                    required
                    value={maxTokensTotal}
                    onChange={(e) => setMaxTokensTotal(e.target.value)}
                    className="w-full h-7 px-2 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs font-mono"
                  />
                </div>
              )}
            </div>

            <input
              type="text"
              value={attributedTo}
              onChange={(e) => setAttributedTo(e.target.value)}
              placeholder="Attribute findings to (optional, defaults to you)"
              className="w-full h-7 px-2 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs font-mono"
            />
            <input
              type="text"
              value={notes}
              onChange={(e) => setNotes(e.target.value)}
              placeholder="Focus notes (optional)"
              className="w-full h-7 px-2 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs"
            />
            <div className="flex items-center justify-end gap-1.5">
              <Button size="sm" variant="ghost" type="button" onClick={() => setShowNew(false)}>
                Cancel
              </Button>
              <Button
                size="sm"
                variant="primary"
                type="submit"
                disabled={creating}
                icon={<PlayIcon size={12} weight="fill" />}
              >
                {creating ? "Starting…" : "Start"}
              </Button>
            </div>
          </form>
        )}

        <div className="flex-1 min-h-0 overflow-y-auto divide-y divide-[var(--spock-hair)]">
          {campaigns.length === 0 ? (
            <div className="p-4">
              <Empty
                size="sm"
                icon={<RobotIcon size={20} />}
                title="No campaigns yet"
                commandLine="spock_cloud_campaign_start"
              />
            </div>
          ) : (
            campaigns.map((c) => {
              const isSel = c.id === selected?.id;
              const campFindings = findings.filter((f) => f.campaignId === c.id);
              const verifiedN = campFindings.filter((f) => f.status === "verified").length;
              return (
                <button
                  key={c.id}
                  type="button"
                  onClick={() => onSelectId(c.id)}
                  className={`w-full text-left px-3 py-2.5 transition-colors border-l-2 ${
                    isSel
                      ? "bg-[var(--spock-row-selected)] border-l-[var(--spock-teal)]"
                      : "bg-[var(--spock-surface)] border-l-transparent hover:bg-[var(--spock-paper)]"
                  }`}
                >
                  <div className="flex items-center gap-2 min-w-0">
                    <CampaignStatusIcon status={c.status} />
                    <LangIcon value={c.ecosystem} size={14} />
                    <span className="font-medium text-[13px] text-[var(--spock-ink)] truncate">
                      {c.repo}
                    </span>
                    <span className="text-[11px] font-mono text-[var(--spock-ink-3)] ml-auto shrink-0">
                      {formatAgo(c.updatedAt)}
                    </span>
                  </div>
                  <div className="flex items-center gap-2 mt-1 pl-5 text-[11px] font-mono text-[var(--spock-ink-3)]">
                    <span>@{c.baseSha.slice(0, 8)}</span>
                    <span>·</span>
                    <span>
                      ${c.spentUsd.toFixed(2)}
                      {c.budgetUsd ? ` / $${c.budgetUsd.toFixed(2)}` : ""}
                    </span>
                    <span className="truncate max-w-[100px]">
                      · {(c.startedBy ?? c.user).split("@")[0]}
                    </span>
                    {verifiedN > 0 && (
                      <span className="text-emerald-600 dark:text-emerald-400 font-semibold ml-auto">
                        ✓ {verifiedN}
                      </span>
                    )}
                  </div>
                </button>
              );
            })
          )}
        </div>
      </div>

      {/* Campaign Detail + Live Agent Log */}
      <div className="flex-1 min-w-0 min-h-0 flex flex-col overflow-hidden bg-[var(--spock-surface)]">
        {!selected ? (
          <div className="h-full flex items-center justify-center">
            <Empty size="sm" icon={<RobotIcon size={22} />} title="Select a campaign" />
          </div>
        ) : (
          <>
            <div className="px-5 py-3.5 border-b border-[var(--spock-hair)] flex flex-wrap items-center justify-between gap-3 shrink-0">
              <div className="min-w-0">
                <div className="flex items-center gap-2 min-w-0">
                  <CampaignStatusIcon status={selected.status} />
                  <LangIcon value={selected.ecosystem} size={16} />
                  <h2 className="font-display text-base font-bold tracking-tight text-[var(--spock-ink)] truncate">
                    {selected.repo}
                  </h2>
                  <span className="font-mono text-xs text-[var(--spock-ink-3)]">
                    @{selected.baseSha.slice(0, 10)}
                  </span>
                </div>
                <div className="mt-1 pl-6 flex flex-wrap items-center gap-x-2 text-[11px] font-mono text-[var(--spock-ink-3)]">
                  <span>started by {selected.startedBy ?? selected.user}</span>
                  {selected.attributedTo &&
                    selected.attributedTo !== (selected.startedBy ?? selected.user) && (
                      <>
                        <span>·</span>
                        <span>attributed to {selected.attributedTo}</span>
                      </>
                    )}
                  {selected.notes && (
                    <>
                      <span>·</span>
                      <span className="text-[var(--spock-ink-2)] truncate">{selected.notes}</span>
                    </>
                  )}
                </div>
              </div>

              <div className="flex items-center gap-1.5 shrink-0">
                {selected.status !== "running" && (
                  <Button
                    size="sm"
                    variant="primary"
                    disabled={busy}
                    icon={<PlayIcon size={13} weight="fill" />}
                    onClick={() =>
                      void control(selected.status === "paused" && agentState ? "resume" : "start")
                    }
                  >
                    {selected.status === "paused" && agentState ? "Resume" : "Start Agent"}
                  </Button>
                )}
                {selected.status === "running" && (
                  <Button
                    size="sm"
                    variant="secondary"
                    disabled={busy}
                    icon={<PauseIcon size={13} />}
                    onClick={() => void control("pause")}
                  >
                    Pause
                  </Button>
                )}
                {(selected.status === "running" || selected.status === "paused") && (
                  <Button
                    size="sm"
                    variant="ghost"
                    disabled={busy}
                    icon={<StopIcon size={13} />}
                    onClick={() => void control("stop")}
                  >
                    Stop
                  </Button>
                )}
              </div>
            </div>

            {/* Inline Telemetry Strip */}
            <div className="px-5 py-2 border-b border-[var(--spock-hair)] bg-[var(--spock-paper)] flex flex-wrap items-center gap-x-5 gap-y-1 text-[11px] font-mono shrink-0">
              <span>
                <span className="text-[var(--spock-ink-3)]">Status </span>
                <span className="text-[var(--spock-ink)] font-medium">{selected.status}</span>
              </span>
              <span>
                <span className="text-[var(--spock-ink-3)]">Spend </span>
                <span className="text-[var(--spock-ink)] font-medium">
                  ${(agentState?.spentUsd ?? selected.spentUsd).toFixed(4)}
                  {agentState?.budgetUsd != null
                    ? ` / $${agentState.budgetUsd.toFixed(2)}`
                    : selected.budgetUsd != null
                      ? ` / $${selected.budgetUsd.toFixed(2)}`
                      : ""}
                </span>
              </span>
              {agentState && (
                <>
                  <span>
                    <span className="text-[var(--spock-ink-3)]">Tokens </span>
                    <span className="text-[var(--spock-ink)] font-medium">
                      {totalTokens.toLocaleString()}
                      {agentState.maxTokensTotal != null
                        ? ` / ${agentState.maxTokensTotal.toLocaleString()}`
                        : ""}
                    </span>
                  </span>
                  <span>
                    <span className="text-[var(--spock-ink-3)]">Iter </span>
                    <span className="text-[var(--spock-ink)] font-medium">
                      {agentState.iteration}/{agentState.maxIterations}
                    </span>
                  </span>
                  <span>
                    <span className="text-[var(--spock-ink-3)]">Model </span>
                    <span className="text-[var(--spock-ink)] font-medium">{agentState.model}</span>
                  </span>
                  {agentState.reasoningEffort && (
                    <span>
                      <span className="text-[var(--spock-ink-3)]">Thinking </span>
                      <span className="text-[var(--spock-ink)] font-medium">
                        {agentState.reasoningEffort}
                      </span>
                    </span>
                  )}
                </>
              )}
            </div>

            <div className="flex-1 min-h-0 overflow-y-auto p-5 space-y-4">
              {error && <Banner variant="error">{error}</Banner>}
              {agentState?.lastError && <Banner variant="error">{agentState.lastError}</Banner>}

              {linkedFindings.length > 0 && (
                <div className="rounded-md border border-[var(--spock-hair)] overflow-hidden">
                  <div className="px-3 py-1.5 border-b border-[var(--spock-hair)] bg-[var(--spock-paper)] text-[11px] font-mono font-medium text-[var(--spock-ink-2)] flex items-center gap-1.5">
                    <BugIcon size={13} className="text-[var(--spock-ink-3)]" />
                    Findings ({linkedFindings.length})
                  </div>
                  <div className="divide-y divide-[var(--spock-hair)]">
                    {linkedFindings.map((f) => (
                      <button
                        key={f.id}
                        type="button"
                        onClick={() => onOpenFinding(f.id)}
                        className="w-full text-left px-3 py-2 text-xs hover:bg-[var(--spock-paper)] flex items-center justify-between gap-2"
                      >
                        <span className="truncate font-medium text-[var(--spock-ink)]">
                          {f.title}
                        </span>
                        <span className="font-mono text-[11px] text-[var(--spock-ink-3)] shrink-0">
                          {f.status}
                        </span>
                      </button>
                    ))}
                  </div>
                </div>
              )}

              <div className="rounded-md border border-[var(--spock-hair)] bg-[var(--spock-code-bg)] overflow-hidden">
                <div className="h-8 px-3 border-b border-[var(--spock-hair)] bg-[var(--spock-paper)] text-[11px] font-mono font-medium text-[var(--spock-ink-2)] flex items-center gap-1.5">
                  <TerminalWindowIcon size={13} className="text-[var(--spock-ink-3)]" />
                  Agent activity ({mergedLogs.length})
                </div>
                <div className="p-3 font-mono text-[12px] leading-[1.55] space-y-1 max-h-[58vh] overflow-y-auto">
                  {mergedLogs.length === 0 ? (
                    <div className="text-[var(--spock-ink-3)] py-4 text-center">
                      No agent activity yet. Click Start Agent to launch autonomous hunting.
                    </div>
                  ) : (
                    mergedLogs.map((entry) => {
                      const cls =
                        entry.level === "finding"
                          ? "text-emerald-700 dark:text-emerald-400 font-semibold"
                          : entry.level === "error"
                            ? "text-rose-700 dark:text-rose-400"
                            : entry.level === "warn"
                              ? "text-amber-700 dark:text-amber-300"
                              : entry.level === "tool"
                                ? "text-[var(--spock-teal)]"
                                : "text-[var(--spock-ink)]";
                      return (
                        <div key={entry.seq} className={`whitespace-pre-wrap break-words ${cls}`}>
                          <span className="text-[var(--spock-ink-3)] mr-2 select-none">
                            {new Date(entry.ts).toISOString().slice(11, 19)}
                          </span>
                          {entry.message}
                        </div>
                      );
                    })
                  )}
                </div>
              </div>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
