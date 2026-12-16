import { Banner, Button, Input } from "@cloudflare/kumo";
import {
  ArrowLeftIcon,
  HardDrivesIcon,
  LightningIcon,
  PlayIcon,
  ShieldCheckIcon,
} from "@phosphor-icons/react";
import { type FormEvent, useMemo, useState } from "react";
import { LangIcon } from "./LangIcon.tsx";
import type { OnlineNodeInfo } from "./NodesView.tsx";
import { SpockSelect } from "./SpockSelect.tsx";

export interface NewCampaignRepoOption {
  readonly repo: string;
  readonly ecosystem: string;
  readonly defaultBranch: string;
  readonly connected: boolean;
  readonly durationMinutes: number;
  readonly preferredNodeId?: string | null;
}

export function NewCampaignView({
  repos,
  onlineNodes,
  initialRepo,
  defaultDurationMinutes,
  onBack,
  onConnectRepos,
  onLaunched,
}: {
  repos: readonly NewCampaignRepoOption[];
  onlineNodes: readonly OnlineNodeInfo[];
  initialRepo?: string | null;
  defaultDurationMinutes: number;
  onBack: () => void;
  onConnectRepos: () => void;
  onLaunched: (campaignId: string, repo: string) => void;
}) {
  const connectedRepos = useMemo(() => repos.filter((r) => r.connected), [repos]);
  const [repoFilter, setRepoFilter] = useState("");
  const filteredRepos = useMemo(() => {
    const q = repoFilter.trim().toLowerCase();
    if (!q) return connectedRepos;
    return connectedRepos.filter((r) => r.repo.toLowerCase().includes(q));
  }, [connectedRepos, repoFilter]);

  const initialMatch =
    (initialRepo && connectedRepos.find((r) => r.repo.toLowerCase() === initialRepo.toLowerCase())) ||
    connectedRepos[0] ||
    null;

  const [selectedRepo, setSelectedRepo] = useState<string>(initialMatch?.repo ?? "");
  const activeRepoObj =
    connectedRepos.find((r) => r.repo === selectedRepo) ?? connectedRepos[0] ?? null;

  const [durationMinutes, setDurationMinutes] = useState<number>(
    activeRepoObj?.durationMinutes ?? defaultDurationMinutes ?? 60,
  );
  const [computeTarget, setComputeTarget] = useState<string>(
    activeRepoObj?.preferredNodeId || "cloud",
  );
  const [notes, setNotes] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const handleRepoChange = (repoName: string) => {
    setSelectedRepo(repoName);
    const hit = connectedRepos.find((r) => r.repo === repoName);
    if (hit) {
      setDurationMinutes(hit.durationMinutes ?? defaultDurationMinutes ?? 60);
      setComputeTarget(hit.preferredNodeId || "cloud");
    }
  };

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    if (!activeRepoObj) return;
    setSubmitting(true);
    setError(null);
    try {
      const res = await fetch("/api/repos/scan", {
        method: "POST",
        credentials: "same-origin",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          repo: activeRepoObj.repo,
          duration_minutes: durationMinutes,
          node_id: computeTarget === "cloud" ? null : computeTarget,
          ...(notes.trim() ? { notes: notes.trim() } : {}),
        }),
      });
      const data = (await res.json().catch(() => ({}))) as {
        campaign?: { id?: string };
        error?: string;
      };
      if (!res.ok) throw new Error(data.error ?? `HTTP ${res.status}`);
      onLaunched(data.campaign?.id ?? "", activeRepoObj.repo);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSubmitting(false);
    }
  };

  const selectRepos = filteredRepos.length > 0 ? filteredRepos : connectedRepos;

  return (
    <main className="flex-1 overflow-y-auto p-6">
      <div className="max-w-2xl mx-auto space-y-6">
        <div className="space-y-3 pb-4 border-b border-[var(--spock-hair)]">
          <button
            type="button"
            onClick={onBack}
            className="inline-flex items-center gap-1.5 text-xs text-[var(--spock-ink-2)] hover:text-[var(--spock-ink)] cursor-pointer"
          >
            <ArrowLeftIcon size={13} />
            <span>Back to Campaigns</span>
          </button>
          <div className="flex items-center gap-2">
            <LightningIcon size={20} className="text-[var(--spock-teal)]" />
            <h1 className="font-display text-lg font-bold tracking-tight">New DST Campaign</h1>
          </div>
          <p className="text-xs text-[var(--spock-ink-2)]">
            Launch a bounded deterministic simulation testing run. Every verified bug is
            mechanically reproduced in an isolated sandbox and routed cleanly to a Draft PR or
            Private Security Advisory.
          </p>
        </div>

        {error && <Banner variant="error">{error}</Banner>}

        {connectedRepos.length === 0 ? (
          <div className="rounded-xl border border-dashed border-[var(--spock-hair-strong)] bg-[var(--spock-surface)] p-10 text-center space-y-4">
            <div className="font-display text-sm font-bold">Connect a repository first</div>
            <p className="text-xs text-[var(--spock-ink-2)] max-w-sm mx-auto">
              You need at least one connected repository before launching a DST campaign.
            </p>
            <div className="flex justify-center">
              <Button variant="primary" size="base" onClick={onConnectRepos}>
                Connect repositories
              </Button>
            </div>
          </div>
        ) : (
          <form onSubmit={handleSubmit} className="space-y-5">
            {/* Step 1: Repository */}
            <section className="rounded-xl border border-[var(--spock-hair)] bg-[var(--spock-surface)] p-5 space-y-3">
              <div className="flex items-center justify-between gap-2">
                <div>
                  <h2 className="text-xs font-semibold">1. Target Repository</h2>
                  <p className="text-[11px] text-[var(--spock-ink-2)] mt-0.5">
                    Pick which connected repository to explore at its default branch HEAD.
                  </p>
                </div>
                {activeRepoObj && (
                  <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full border border-[var(--spock-hair)] bg-[var(--spock-paper)] text-[11px] font-mono">
                    <LangIcon value={activeRepoObj.ecosystem} size={13} />
                    <span>{activeRepoObj.defaultBranch}</span>
                  </span>
                )}
              </div>
              {connectedRepos.length > 8 && (
                <Input
                  value={repoFilter}
                  onChange={(e) => setRepoFilter(e.target.value)}
                  placeholder={`Filter ${connectedRepos.length} connected repositories…`}
                  className="w-full"
                />
              )}
              <SpockSelect
                value={activeRepoObj?.repo ?? ""}
                aria-label="Target repository"
                className="w-full"
                onChange={handleRepoChange}
                options={selectRepos.map((r) => ({
                  value: r.repo,
                  label: `${r.repo} (${r.defaultBranch})`,
                }))}
              />
            </section>

            {/* Step 2: Compute Target & Time Budget */}
            <section className="rounded-xl border border-[var(--spock-hair)] bg-[var(--spock-surface)] p-5 space-y-4">
              <div>
                <h2 className="text-xs font-semibold">2. Compute &amp; Time Budget</h2>
                <p className="text-[11px] text-[var(--spock-ink-2)] mt-0.5">
                  Run in Spock Cloud containers or dispatch directly to one of your joined local
                  compute nodes.
                </p>
              </div>
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
                <div className="space-y-1.5">
                  <div className="text-[11px] font-medium text-[var(--spock-ink-2)] flex items-center gap-1.5">
                    <HardDrivesIcon size={13} />
                    <span>Compute Target</span>
                  </div>
                  <SpockSelect
                    value={computeTarget}
                    aria-label="Compute target"
                    className="w-full"
                    onChange={setComputeTarget}
                    options={[
                      { value: "cloud", label: "Spock Cloud (Containers)" },
                      { value: "auto", label: "Any online local node" },
                      ...onlineNodes.map((n) => ({
                        value: n.nodeId,
                        label: `${n.name} (${n.slots - n.busyCount}/${n.slots} free slots)`,
                      })),
                    ]}
                  />
                </div>
                <div className="space-y-1.5">
                  <div className="text-[11px] font-medium text-[var(--spock-ink-2)]">
                    Time Budget
                  </div>
                  <SpockSelect
                    value={String(durationMinutes)}
                    aria-label="Time budget"
                    className="w-full"
                    onChange={(v) => setDurationMinutes(Number(v))}
                    options={[
                      { value: "30", label: "30 minutes" },
                      { value: "60", label: "1 hour" },
                      { value: "120", label: "2 hours" },
                      { value: "240", label: "4 hours" },
                    ]}
                  />
                </div>
              </div>
            </section>

            {/* Step 3: Optional Focus / Notes */}
            <section className="rounded-xl border border-[var(--spock-hair)] bg-[var(--spock-surface)] p-5 space-y-2.5">
              <div>
                <h2 className="text-xs font-semibold">3. Focus Instructions (optional)</h2>
                <p className="text-[11px] text-[var(--spock-ink-2)] mt-0.5">
                  Guide exploration toward specific invariants, state machines, or recently changed
                  modules.
                </p>
              </div>
              <textarea
                value={notes}
                onChange={(e) => setNotes(e.target.value)}
                rows={3}
                placeholder="e.g. Focus on lease renewal race conditions and crash recovery in storage/wal.rs…"
                className="w-full rounded-md border border-[var(--spock-hair-strong)] bg-[var(--spock-paper)] px-3 py-2 text-xs text-[var(--spock-ink)] placeholder:text-[var(--spock-ink-3)] focus:outline-none focus:ring-2 focus:ring-[var(--spock-teal)]/40"
              />
            </section>

            {/* Safety note + actions */}
            <div className="flex flex-wrap items-center justify-between gap-3 pt-1">
              <div className="flex items-center gap-1.5 text-[11px] text-[var(--spock-ink-2)]">
                <ShieldCheckIcon size={14} className="text-[var(--spock-teal)] shrink-0" />
                <span>Airgapped verification · Security bugs stay private</span>
              </div>
              <div className="flex items-center gap-2">
                <Button variant="secondary" size="base" type="button" onClick={onBack}>
                  Cancel
                </Button>
                <Button variant="primary" size="base" type="submit" disabled={submitting}>
                  <PlayIcon size={13} weight="fill" />
                  <span>{submitting ? "Starting…" : "Start Campaign"}</span>
                </Button>
              </div>
            </div>
          </form>
        )}
      </div>
    </main>
  );
}
