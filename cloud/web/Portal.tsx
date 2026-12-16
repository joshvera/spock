import { Banner, Button, Loader, Switch } from "@cloudflare/kumo";
import {
  ArrowRightIcon,
  BugIcon,
  CheckCircleIcon,
  CheckIcon,
  ClockIcon,
  CopyIcon,
  FileTextIcon,
  GitBranchIcon,
  GitDiffIcon,
  GitPullRequestIcon,
  GithubLogoIcon,
  HouseIcon,
  LightningIcon,
  LockKeyIcon,
  MagnifyingGlassIcon,
  MoonIcon,
  PlayIcon,
  PlusIcon,
  ShieldCheckIcon,
  ShieldWarningIcon,
  SignOutIcon,
  StopIcon,
  SunIcon,
  TerminalWindowIcon,
  XIcon,
} from "@phosphor-icons/react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { DiffViewer } from "./DiffViewer.tsx";
import { LangIcon } from "./LangIcon.tsx";
import { MarkdownView } from "./MarkdownView.tsx";
import { SpockMark } from "./SpockMark.tsx";
import type { FindingDetailResponse, FindingRecord } from "./types.ts";

type PortalNav = "dashboard" | "advisories" | "findings" | "repos";
type DetailTab = "report" | "diff" | "reproduce";
type TriggerMode = "on_push" | "on_release" | "nightly" | "manual";

interface PortalRepo {
  readonly repo: string;
  readonly org: string;
  readonly name: string;
  readonly ecosystem: string;
  readonly role: "admin" | "maintain";
  readonly installationId?: number;
  readonly connected: boolean;
  readonly pvrEnabled: boolean;
  readonly hasSecurityMd: boolean;
  readonly trigger: TriggerMode;
  readonly allowAutoPr: boolean;
  readonly prAsDraft: boolean;
  readonly maxOpenPrs: number;
  readonly defaultBranch: string;
  readonly updatedAt?: string;
  readonly hasAdvisory: boolean;
}

interface PortalActiveRun {
  readonly campaignId: string;
  readonly repo: string;
  readonly status: string;
  readonly startedAt: number;
  readonly durationMs: number;
  readonly ecosystem: string;
}

interface PortalMeResponse {
  readonly authenticated: true;
  readonly user: {
    readonly login: string;
    readonly avatarUrl?: string;
    readonly email?: string;
  };
  readonly install_url: string;
  readonly repos: PortalRepo[];
  readonly advisories: FindingRecord[];
  readonly pullRequests: FindingRecord[];
  readonly activeRuns: PortalActiveRun[];
}

function formatDurationClock(ms: number): string {
  const totalSec = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(totalSec / 3600);
  const m = Math.floor((totalSec % 3600) / 60);
  const s = totalSec % 60;
  return `${String(h).padStart(2, "0")}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
}

function severityCode(sev: string): string {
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

export function Portal() {
  const [mode, setMode] = useState<"light" | "dark">(() => {
    if (typeof window === "undefined") return "light";
    return document.documentElement.dataset.mode === "dark" ? "dark" : "light";
  });
  const [loading, setLoading] = useState(true);
  const [me, setMe] = useState<PortalMeResponse | null>(null);
  const [oauthConfigured, setOauthConfigured] = useState(true);
  const [installUrl, setInstallUrl] = useState(
    "https://github.com/apps/spock-for-github/installations/new",
  );
  const [authError, setAuthError] = useState<string | null>(() => {
    if (typeof window === "undefined") return null;
    return new URLSearchParams(window.location.search).get("auth_error");
  });

  const [onboarding, setOnboarding] = useState(false);
  const [portalNav, setPortalNav] = useState<PortalNav>("dashboard");
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [detail, setDetail] = useState<FindingDetailResponse | null>(null);
  const [detailTab, setDetailTab] = useState<DetailTab>("report");
  const [reproInfo, setReproInfo] = useState<{
    cloneUrl: string | null;
    prompt: string;
    expiresAt: string | null;
  } | null>(null);

  const [repoQuery, setRepoQuery] = useState("");
  const [repoOrgFilter, setRepoOrgFilter] = useState("all");
  const [repoScopeTab, setRepoScopeTab] = useState<"all" | "selected" | "advisory">("all");
  const [visibleLimit, setVisibleLimit] = useState(40);
  const [savingRepos, setSavingRepos] = useState(false);
  const [scanningRepo, setScanningRepo] = useState<string | null>(null);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [toast, setToast] = useState<string | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  useEffect(() => {
    document.documentElement.dataset.mode = mode;
    document.documentElement.style.colorScheme = mode;
  }, [mode]);

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    window.setTimeout(() => setToast((cur) => (cur === msg ? null : cur)), 4500);
  }, []);

  const loadMe = useCallback(async (isInitial = false) => {
    try {
      const res = await fetch("/portal/api/me", { credentials: "same-origin" });
      if (res.status === 401) {
        const body = (await res.json().catch(() => ({}))) as {
          oauth_configured?: boolean;
          install_url?: string;
        };
        setMe(null);
        setOauthConfigured(body.oauth_configured !== false);
        if (body.install_url) setInstallUrl(body.install_url);
        return;
      }
      if (!res.ok) return;
      const data = (await res.json()) as PortalMeResponse;
      setMe(data);
      if (data.install_url) setInstallUrl(data.install_url);
      if (isInitial) {
        const hasConnected = data.repos.some((r) => r.connected);
        const hasFindings = data.advisories.length > 0 || data.pullRequests.length > 0;
        if (!hasConnected && !hasFindings && data.repos.length > 0) {
          setOnboarding(true);
        }
      }
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadMe(true);
  }, [loadMe]);

  // Live elapsed clock + 15s poll when any background DST run is active.
  useEffect(() => {
    if (!me || me.activeRuns.length === 0) return;
    const t = window.setInterval(() => setNowMs(Date.now()), 1000);
    const p = window.setInterval(() => void loadMe(false), 15_000);
    return () => {
      window.clearInterval(t);
      window.clearInterval(p);
    };
  }, [me?.activeRuns.length, loadMe]);

  const activeList = useMemo(() => {
    if (!me) return [];
    return portalNav === "advisories" ? me.advisories : me.pullRequests;
  }, [me, portalNav]);

  const selectedFinding = useMemo(() => {
    if (activeList.length === 0) return null;
    return activeList.find((f) => f.id === selectedId) ?? activeList[0];
  }, [activeList, selectedId]);

  useEffect(() => {
    if (!selectedFinding) {
      setDetail(null);
      setReproInfo(null);
      return;
    }
    let cancelled = false;
    fetch(`/portal/api/findings/${encodeURIComponent(selectedFinding.id)}`, {
      credentials: "same-origin",
    })
      .then((r) => (r.ok ? (r.json() as Promise<FindingDetailResponse>) : null))
      .then((d) => {
        if (!cancelled) setDetail(d);
      })
      .catch(() => {
        if (!cancelled) setDetail(null);
      });
    return () => {
      cancelled = true;
    };
  }, [selectedFinding?.id]);

  const orgCounts = useMemo(() => {
    const map = new Map<string, number>();
    for (const r of me?.repos ?? []) map.set(r.org, (map.get(r.org) ?? 0) + 1);
    return Array.from(map.entries()).sort((a, b) => b[1] - a[1]);
  }, [me?.repos]);

  const connectedRepos = useMemo(
    () => (me?.repos ?? []).filter((r) => r.connected),
    [me?.repos],
  );

  const filteredRepos = useMemo(() => {
    const q = repoQuery.trim().toLowerCase();
    return (me?.repos ?? [])
      .filter((r) => {
        if (repoOrgFilter !== "all" && r.org !== repoOrgFilter) return false;
        if (repoScopeTab === "selected" && !r.connected) return false;
        if (repoScopeTab === "advisory" && !r.hasAdvisory) return false;
        if (!q) return true;
        return r.repo.toLowerCase().includes(q) || r.ecosystem.toLowerCase().includes(q);
      })
      .sort((a, b) => {
        if (a.hasAdvisory !== b.hasAdvisory) return a.hasAdvisory ? -1 : 1;
        if (a.connected !== b.connected) return a.connected ? -1 : 1;
        return 0;
      });
  }, [me?.repos, repoOrgFilter, repoScopeTab, repoQuery]);

  const displayedRepos = filteredRepos.slice(0, visibleLimit);

  const saveRepoUpdates = async (
    updates: Array<{
      repo: string;
      connected?: boolean;
      trigger?: TriggerMode;
      allowAutoPr?: boolean;
      prAsDraft?: boolean;
    }>,
  ) => {
    setSavingRepos(true);
    try {
      const res = await fetch("/portal/api/repos", {
        method: "PUT",
        credentials: "same-origin",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ updates }),
      });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      await loadMe(false);
    } catch (err) {
      showToast(`Failed saving repository settings: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setSavingRepos(false);
    }
  };

  const triggerManualScan = async (repo: string) => {
    setScanningRepo(repo);
    try {
      const res = await fetch("/portal/api/repos/scan", {
        method: "POST",
        credentials: "same-origin",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ repo }),
      });
      const data = (await res.json().catch(() => ({}))) as {
        already_running?: boolean;
        error?: string;
      };
      if (!res.ok) throw new Error(data.error ?? `HTTP ${res.status}`);
      showToast(
        data.already_running
          ? `DST scan is already running for ${repo}.`
          : `Started background DST scan for ${repo}. Safe to leave this page.`,
      );
      await loadMe(false);
    } catch (err) {
      showToast(`Scan failed: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setScanningRepo(null);
    }
  };

  const stopScan = async (campaignId: string, repo: string) => {
    try {
      const res = await fetch("/portal/api/repos/scan/stop", {
        method: "POST",
        credentials: "same-origin",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ campaign_id: campaignId }),
      });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      showToast(`Stopped DST scan for ${repo}.`);
      await loadMe(false);
    } catch (err) {
      showToast(`Failed stopping scan: ${err instanceof Error ? err.message : String(err)}`);
    }
  };

  const handleSignOut = async () => {
    await fetch("/portal/api/auth/logout", { method: "POST", credentials: "same-origin" });
    setMe(null);
    setOnboarding(false);
  };

  const loadReproClone = async (findingId: string) => {
    const res = await fetch(`/portal/api/findings/${encodeURIComponent(findingId)}/repro-prompt`, {
      method: "POST",
      credentials: "same-origin",
    });
    if (!res.ok) return;
    const data = (await res.json()) as {
      clone_url: string | null;
      prompt: string;
      expires_at: string | null;
    };
    setReproInfo({
      cloneUrl: data.clone_url,
      prompt: data.prompt,
      expiresAt: data.expires_at,
    });
  };

  const acknowledgeAdvisory = async (findingId: string) => {
    const res = await fetch(`/portal/api/findings/${encodeURIComponent(findingId)}/acknowledge`, {
      method: "POST",
      credentials: "same-origin",
    });
    if (res.ok) {
      showToast("Advisory acknowledged.");
      await loadMe(false);
    }
  };

  const copyText = (key: string, value: string) => {
    void navigator.clipboard?.writeText(value);
    setCopiedKey(key);
    window.setTimeout(() => setCopiedKey((c) => (c === key ? null : c)), 1500);
  };

  if (loading) {
    return (
      <div className="h-screen w-screen flex items-center justify-center bg-[var(--spock-paper)]">
        <Loader size="base" />
      </div>
    );
  }

  /* ========================================================================= */
  /* LOGGED-OUT SIGN-IN SCREEN (ZERO DATA BEFORE AUTHENTICATION)               */
  /* ========================================================================= */
  if (!me) {
    return (
      <div className="h-screen w-screen flex flex-col bg-[var(--spock-paper)] text-[var(--spock-ink)] overflow-hidden">
        <div className="h-12 px-5 flex items-center justify-between shrink-0">
          <div className="flex items-center gap-2">
            <SpockMark mode={mode} size={22} />
            <span className="font-display text-sm font-bold tracking-tight">Spock</span>
          </div>
          <button
            type="button"
            onClick={() => setMode((m) => (m === "light" ? "dark" : "light"))}
            className="p-1.5 rounded border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-[var(--spock-ink-2)] hover:text-[var(--spock-ink)]"
            title="Toggle theme"
          >
            {mode === "light" ? <MoonIcon size={13} /> : <SunIcon size={13} />}
          </button>
        </div>

        <div className="flex-1 flex items-center justify-center p-6">
          <div className="w-full max-w-sm rounded-xl border border-[var(--spock-hair)] bg-[var(--spock-surface)] p-7 shadow-sm space-y-5">
            <div className="space-y-2 text-center">
              <div className="flex justify-center">
                <SpockMark mode={mode} size={38} />
              </div>
              <h1 className="font-display text-lg font-bold tracking-tight">Sign in to Spock</h1>
              <p className="text-xs text-[var(--spock-ink-2)] leading-relaxed">
                Connect repositories for deterministic simulation testing and review verified
                findings for repos you maintain.
              </p>
            </div>

            {authError && (
              <div className="p-2.5 rounded border border-amber-200 dark:border-amber-800/60 bg-amber-50 dark:bg-amber-950/30 text-[11px] text-amber-800 dark:text-amber-300 text-center">
                {authError === "github_oauth_not_configured"
                  ? "GitHub OAuth client credentials are not yet configured on this host."
                  : `Sign-in failed (${authError}). Please try again.`}
              </div>
            )}

            <Button
              variant="primary"
              size="base"
              className="w-full justify-center"
              disabled={!oauthConfigured}
              onClick={() => {
                setAuthError(null);
                window.location.href = "/portal/api/auth/login";
              }}
            >
              <GithubLogoIcon size={16} weight="fill" />
              <span>Continue with GitHub</span>
            </Button>
          </div>
        </div>
      </div>
    );
  }

  /* ========================================================================= */
  /* VERTICALLY CENTERED ONBOARDING: SEARCHABLE MULTI-ORG REPO PICKER          */
  /* ========================================================================= */
  if (onboarding) {
    return (
      <div className="h-screen w-screen flex flex-col bg-[var(--spock-paper)] text-[var(--spock-ink)] overflow-hidden">
        <div className="flex-1 flex items-center justify-center p-6 overflow-y-auto">
          <div className="w-full max-w-2xl rounded-xl border border-[var(--spock-hair)] bg-[var(--spock-surface)] shadow-sm overflow-hidden flex flex-col">
            <div className="px-6 py-4 border-b border-[var(--spock-hair)] flex items-center justify-between gap-3">
              <div className="flex items-center gap-3">
                <SpockMark mode={mode} size={26} />
                <div>
                  <h1 className="font-display text-base font-bold tracking-tight">
                    Connect repositories
                  </h1>
                  <p className="text-xs text-[var(--spock-ink-2)] mt-0.5">
                    Signed in as <strong>@{me.user.login}</strong> ·{" "}
                    {me.repos.length.toLocaleString()} repositories across {orgCounts.length}{" "}
                    organization{orgCounts.length === 1 ? "" : "s"}
                  </p>
                </div>
              </div>
              <span className="px-2 py-0.5 rounded-full border border-[var(--spock-teal)]/30 bg-[var(--spock-teal)]/10 text-[var(--spock-teal)] text-[11px] font-mono font-semibold shrink-0">
                {connectedRepos.length} selected
              </span>
            </div>

            <div className="px-6 py-3 border-b border-[var(--spock-hair)] bg-[var(--spock-paper)] space-y-2.5">
              <div className="flex flex-col sm:flex-row gap-2">
                <select
                  value={repoOrgFilter}
                  onChange={(e) => {
                    setRepoOrgFilter(e.target.value);
                    setVisibleLimit(40);
                  }}
                  aria-label="Filter by GitHub organization"
                  className="h-9 px-2.5 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs font-mono shrink-0 sm:w-48"
                >
                  <option value="all">All orgs ({orgCounts.length})</option>
                  {orgCounts.map(([org, count]) => (
                    <option key={org} value={org}>
                      {org} ({count})
                    </option>
                  ))}
                </select>
                <div className="relative flex-1">
                  <MagnifyingGlassIcon
                    size={14}
                    className="absolute left-2.5 top-1/2 -translate-y-1/2 text-[var(--spock-ink-3)] pointer-events-none"
                  />
                  <input
                    type="text"
                    value={repoQuery}
                    onChange={(e) => {
                      setRepoQuery(e.target.value);
                      setVisibleLimit(40);
                    }}
                    placeholder={`Search ${me.repos.length.toLocaleString()} repositories by name, org, or language…`}
                    className="w-full h-9 pl-8 pr-8 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs placeholder:text-[var(--spock-ink-3)] focus:outline-none focus:border-[var(--spock-teal)]"
                  />
                  {repoQuery && (
                    <button
                      type="button"
                      onClick={() => setRepoQuery("")}
                      className="absolute right-2 top-1/2 -translate-y-1/2 p-0.5 text-[var(--spock-ink-3)] hover:text-[var(--spock-ink)]"
                      aria-label="Clear search"
                    >
                      <XIcon size={12} />
                    </button>
                  )}
                </div>
              </div>

              <div className="flex flex-wrap items-center justify-between gap-2 text-[11px]">
                <div className="flex items-center gap-1">
                  {(
                    [
                      ["all", `All (${me.repos.length.toLocaleString()})`],
                      ["selected", `Selected (${connectedRepos.length})`],
                      [
                        "advisory",
                        `Has advisory (${me.repos.filter((r) => r.hasAdvisory).length})`,
                      ],
                    ] as const
                  ).map(([id, label]) => (
                    <button
                      key={id}
                      type="button"
                      onClick={() => {
                        setRepoScopeTab(id);
                        setVisibleLimit(40);
                      }}
                      className={`px-2 py-0.5 rounded border font-mono transition-colors ${
                        repoScopeTab === id
                          ? "border-[var(--spock-teal)] bg-[var(--spock-teal)]/10 text-[var(--spock-teal)] font-semibold"
                          : "border-[var(--spock-hair)] bg-[var(--spock-surface)] text-[var(--spock-ink-2)] hover:text-[var(--spock-ink)]"
                      }`}
                    >
                      {label}
                    </button>
                  ))}
                </div>
                <span className="font-mono text-[var(--spock-ink-3)]">
                  Showing {displayedRepos.length} of {filteredRepos.length.toLocaleString()}
                </span>
              </div>
            </div>

            <div className="h-[320px] overflow-y-auto divide-y divide-[var(--spock-hair)]">
              {displayedRepos.length === 0 ? (
                <div className="h-full flex flex-col items-center justify-center p-6 text-center space-y-2 text-xs text-[var(--spock-ink-3)]">
                  <div>No matching repositories found.</div>
                  <a
                    href={installUrl}
                    target="_blank"
                    rel="noreferrer"
                    className="text-[var(--spock-teal)] hover:underline"
                  >
                    Install spock-for-github on additional organizations →
                  </a>
                </div>
              ) : (
                <>
                  {displayedRepos.map((r) => (
                    <div
                      key={r.repo}
                      className={`px-6 py-2.5 flex items-center justify-between gap-3 ${
                        r.connected ? "bg-[var(--spock-paper)]/60" : ""
                      }`}
                    >
                      <label className="flex items-center gap-3 min-w-0 flex-1 cursor-pointer">
                        <input
                          type="checkbox"
                          checked={r.connected}
                          disabled={savingRepos}
                          onChange={(e) =>
                            void saveRepoUpdates([{ repo: r.repo, connected: e.target.checked }])
                          }
                          className="w-4 h-4 accent-[var(--spock-teal)] shrink-0"
                        />
                        <LangIcon value={r.ecosystem} size={15} />
                        <span className="font-mono text-xs truncate">
                          <span className="text-[var(--spock-ink-3)]">{r.org}/</span>
                          <span className="font-semibold text-[var(--spock-ink)]">{r.name}</span>
                        </span>
                        {r.hasAdvisory && (
                          <span className="px-1.5 py-0.2 rounded bg-rose-50 dark:bg-rose-950/40 border border-rose-200 dark:border-rose-800/60 text-[10px] font-mono text-rose-700 dark:text-rose-300 shrink-0">
                            advisory
                          </span>
                        )}
                      </label>
                      {r.connected ? (
                        <div className="flex items-center gap-2 text-[11px] shrink-0">
                          <span className="text-[var(--spock-ink-2)]">Auto-open fix PRs</span>
                          <Switch
                            checked={r.allowAutoPr}
                            disabled={savingRepos}
                            onCheckedChange={(checked) =>
                              void saveRepoUpdates([{ repo: r.repo, allowAutoPr: checked }])
                            }
                            aria-label={`Allow auto-open fix PRs on ${r.repo}`}
                          />
                        </div>
                      ) : (
                        <span className="text-[10px] font-mono text-[var(--spock-ink-3)] shrink-0">
                          {r.role}
                        </span>
                      )}
                    </div>
                  ))}
                  {filteredRepos.length > displayedRepos.length && (
                    <div className="px-6 py-3 flex items-center justify-between text-xs bg-[var(--spock-paper)]/40">
                      <span className="text-[11px] font-mono text-[var(--spock-ink-3)]">
                        Showing {displayedRepos.length} of {filteredRepos.length.toLocaleString()}
                      </span>
                      <Button
                        variant="secondary"
                        size="sm"
                        onClick={() => setVisibleLimit((n) => n + 60)}
                      >
                        <span>Load more</span>
                      </Button>
                    </div>
                  )}
                </>
              )}
            </div>

            <div className="px-6 py-3.5 border-t border-[var(--spock-hair)] bg-[var(--spock-paper)] flex flex-wrap items-center justify-between gap-2">
              <span className="text-[11px] text-[var(--spock-ink-3)] flex items-center gap-1.5">
                <LockKeyIcon size={12} className="text-rose-600 dark:text-rose-400 shrink-0" />
                <span>Security bugs always go to Private Advisories.</span>
              </span>
              <div className="flex items-center gap-2">
                <Button variant="secondary" size="sm" onClick={() => setOnboarding(false)}>
                  <span>Skip for now</span>
                </Button>
                <Button variant="primary" size="sm" onClick={() => setOnboarding(false)}>
                  <span>Continue</span>
                  <ArrowRightIcon size={13} />
                </Button>
              </div>
            </div>
          </div>
        </div>
      </div>
    );
  }

  /* ========================================================================= */
  /* SIGNED-IN MAINTAINER PORTAL                                               */
  /* ========================================================================= */
  return (
    <div className="h-screen w-screen flex bg-[var(--spock-surface)] text-[var(--spock-ink)] overflow-hidden">
      <aside className="w-[220px] shrink-0 border-r border-[var(--spock-hair)] bg-[var(--spock-sidebar)] flex flex-col">
        <div className="h-12 px-3 border-b border-[var(--spock-hair)] flex items-center justify-between gap-2">
          <div className="flex items-center gap-2.5 min-w-0">
            <SpockMark mode={mode} size={24} />
            <div className="font-display text-sm font-bold leading-none truncate">Spock</div>
          </div>
          <button
            type="button"
            onClick={() => setMode((m) => (m === "light" ? "dark" : "light"))}
            className="p-1 rounded hover:bg-[var(--spock-sidebar-hover)] text-[var(--spock-ink-2)]"
            title="Toggle theme"
          >
            {mode === "light" ? <MoonIcon size={13} /> : <SunIcon size={13} />}
          </button>
        </div>

        <nav className="p-2 space-y-0.5 flex-1">
          {(
            [
              ["dashboard", "Dashboard", HouseIcon, false],
              ["advisories", "Security Advisories", ShieldWarningIcon, true],
              ["findings", "Pull Requests", BugIcon, false],
              ["repos", "Repositories", GitBranchIcon, false],
            ] as const
          ).map(([id, label, Icon, isRose]) => (
            <button
              key={id}
              type="button"
              onClick={() => setPortalNav(id)}
              className={`w-full flex items-center gap-2.5 px-2.5 py-2 rounded-md text-xs font-medium transition-colors ${
                portalNav === id
                  ? "bg-[var(--spock-sidebar-active)] text-[var(--spock-ink)] font-semibold"
                  : "text-[var(--spock-ink-2)] hover:bg-[var(--spock-sidebar-hover)]"
              }`}
            >
              <Icon
                size={15}
                className={
                  portalNav === id
                    ? isRose
                      ? "text-rose-600 dark:text-rose-400"
                      : "text-[var(--spock-teal)]"
                    : ""
                }
              />
              <span>{label}</span>
            </button>
          ))}
        </nav>

        <div className="p-3 border-t border-[var(--spock-hair)] space-y-2 text-[11px]">
          <div className="flex items-center justify-between gap-2">
            <div className="min-w-0">
              <div className="font-semibold truncate">@{me.user.login}</div>
              <div className="text-[10px] font-mono text-[var(--spock-ink-3)] truncate">
                {connectedRepos.length} connected
              </div>
            </div>
            <button
              type="button"
              onClick={() => void handleSignOut()}
              className="p-1.5 rounded border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-[var(--spock-ink-2)] hover:text-[var(--spock-ink)]"
              title="Sign out"
            >
              <SignOutIcon size={12} />
            </button>
          </div>
        </div>
      </aside>

      <div className="flex-1 flex flex-col min-w-0 overflow-hidden">
        {toast && (
          <div className="px-4 py-2 border-b border-emerald-200 dark:border-emerald-800/60 bg-emerald-50 dark:bg-emerald-950/40 text-emerald-800 dark:text-emerald-200 text-xs flex items-center justify-between gap-2 shrink-0">
            <span className="inline-flex items-center gap-2">
              <CheckCircleIcon size={14} weight="fill" />
              <span>{toast}</span>
            </span>
            <button type="button" onClick={() => setToast(null)} className="text-[11px] underline">
              Dismiss
            </button>
          </div>
        )}

        {/* DASHBOARD */}
        {portalNav === "dashboard" && (
          <main className="flex-1 overflow-y-auto p-6">
            <div className="max-w-5xl mx-auto space-y-5">
              <div className="flex flex-wrap items-center justify-between gap-3 pb-4 border-b border-[var(--spock-hair)]">
                <div>
                  <h1 className="font-display text-lg font-bold tracking-tight">Dashboard</h1>
                  <p className="text-xs text-[var(--spock-ink-2)] mt-0.5">
                    Verified findings, private security advisories, and background DST runs across
                    your repositories.
                  </p>
                </div>
                <div className="flex items-center gap-2">
                  <Button variant="secondary" size="sm" onClick={() => setOnboarding(true)}>
                    <PlusIcon size={13} />
                    <span>Connect repositories</span>
                  </Button>
                  <a
                    href={installUrl}
                    target="_blank"
                    rel="noreferrer"
                    className="inline-flex items-center gap-1.5 h-8 px-3 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs font-medium hover:bg-[var(--spock-paper)]"
                  >
                    <GithubLogoIcon size={14} weight="fill" />
                    <span>Install App</span>
                  </a>
                </div>
              </div>

              <div className="grid grid-cols-2 md:grid-cols-4 gap-3">
                <button
                  type="button"
                  onClick={() => setPortalNav("advisories")}
                  className={`text-left p-3.5 rounded-lg border transition-colors space-y-1 ${
                    me.advisories.length > 0
                      ? "border-rose-200 dark:border-rose-800/60 bg-rose-50/40 dark:bg-rose-950/20"
                      : "border-[var(--spock-hair)] bg-[var(--spock-paper)]"
                  }`}
                >
                  <div className="text-[11px] font-mono text-[var(--spock-ink-3)] flex items-center gap-1.5">
                    <ShieldWarningIcon size={13} />
                    <span>Private Advisories</span>
                  </div>
                  <div className="font-display text-2xl font-bold">{me.advisories.length}</div>
                </button>
                <button
                  type="button"
                  onClick={() => setPortalNav("findings")}
                  className="text-left p-3.5 rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-paper)] space-y-1"
                >
                  <div className="text-[11px] font-mono text-[var(--spock-ink-3)] flex items-center gap-1.5">
                    <GitPullRequestIcon size={13} className="text-[var(--spock-teal)]" />
                    <span>Fix Pull Requests</span>
                  </div>
                  <div className="font-display text-2xl font-bold">{me.pullRequests.length}</div>
                </button>
                <button
                  type="button"
                  onClick={() => setPortalNav("repos")}
                  className="text-left p-3.5 rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-paper)] space-y-1"
                >
                  <div className="text-[11px] font-mono text-[var(--spock-ink-3)] flex items-center gap-1.5">
                    <GitBranchIcon size={13} className="text-[var(--spock-teal)]" />
                    <span>Connected Repos</span>
                  </div>
                  <div className="font-display text-2xl font-bold">{connectedRepos.length}</div>
                </button>
                <div className="p-3.5 rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-paper)] space-y-1">
                  <div className="text-[11px] font-mono text-[var(--spock-ink-3)] flex items-center gap-1.5">
                    <LightningIcon size={13} className="text-[var(--spock-teal)]" />
                    <span>Active DST Runs</span>
                  </div>
                  <div className="font-display text-2xl font-bold">{me.activeRuns.length}</div>
                </div>
              </div>

              {me.activeRuns.length > 0 && (
                <div className="rounded-lg border border-[var(--spock-teal)]/40 bg-[var(--spock-teal)]/5 overflow-hidden">
                  <div className="px-4 py-2.5 border-b border-[var(--spock-teal)]/20 flex flex-wrap items-center justify-between gap-2 text-xs">
                    <span className="font-semibold text-[var(--spock-teal)] flex items-center gap-2">
                      <span className="w-2 h-2 rounded-full bg-[var(--spock-teal)] animate-pulse" />
                      <span>Background DST Runs ({me.activeRuns.length})</span>
                    </span>
                    <span className="text-[11px] text-[var(--spock-ink-2)]">
                      Runs asynchronously (minutes to hours). Safe to close this tab.
                    </span>
                  </div>
                  <div className="divide-y divide-[var(--spock-teal)]/15">
                    {me.activeRuns.map((run) => (
                      <div
                        key={run.campaignId}
                        className="px-4 py-3 flex flex-wrap items-center justify-between gap-2 text-xs font-mono"
                      >
                        <div className="flex items-center gap-2 min-w-0">
                          <LangIcon value={run.ecosystem} size={14} />
                          <span className="font-semibold">{run.repo}</span>
                        </div>
                        <div className="flex items-center gap-3">
                          <span className="text-[var(--spock-ink-2)]">
                            {formatDurationClock(nowMs - run.startedAt)} elapsed · cap{" "}
                            {Math.round(run.durationMs / 60_000)}m
                          </span>
                          <Button
                            variant="secondary"
                            size="sm"
                            onClick={() => void stopScan(run.campaignId, run.repo)}
                          >
                            <StopIcon size={12} />
                            <span>Stop</span>
                          </Button>
                        </div>
                      </div>
                    ))}
                  </div>
                </div>
              )}

              {connectedRepos.length === 0 &&
              me.advisories.length === 0 &&
              me.pullRequests.length === 0 ? (
                <div className="rounded-xl border border-dashed border-[var(--spock-hair-strong)] bg-[var(--spock-paper)]/60 p-10 text-center space-y-4">
                  <div className="flex justify-center">
                    <SpockMark mode={mode} size={36} />
                  </div>
                  <div className="max-w-md mx-auto space-y-1.5">
                    <h2 className="font-display text-base font-bold tracking-tight">
                      No repositories connected yet
                    </h2>
                    <p className="text-xs text-[var(--spock-ink-2)] leading-relaxed">
                      Connect a repository to run background deterministic simulation testing.
                      Verified bugs appear here as they are discovered, and security findings always
                      stay private.
                    </p>
                  </div>
                  <Button variant="primary" size="sm" onClick={() => setOnboarding(true)}>
                    <PlusIcon size={13} />
                    <span>Connect your first repository</span>
                  </Button>
                </div>
              ) : (
                <div className="space-y-4">
                  {me.advisories.length > 0 && (
                    <div className="rounded-lg border border-rose-200 dark:border-rose-800/60 overflow-hidden">
                      <div className="px-4 py-2.5 border-b border-rose-200/70 dark:border-rose-800/50 bg-rose-50/50 dark:bg-rose-950/30 text-xs font-semibold text-rose-900 dark:text-rose-200">
                        Private Security Advisories ({me.advisories.length})
                      </div>
                      <div className="divide-y divide-[var(--spock-hair)]">
                        {me.advisories.map((f) => (
                          <div
                            key={f.id}
                            className="px-4 py-3 flex flex-wrap items-center justify-between gap-2 text-xs"
                          >
                            <div className="space-y-0.5 min-w-0">
                              <div className="flex items-center gap-2 font-mono">
                                <span className="px-1.5 py-0.2 rounded bg-rose-600 text-white text-[10px] font-bold">
                                  {severityCode(f.severity)}
                                </span>
                                <LangIcon value={f.ecosystem} size={14} />
                                <span className="font-semibold">{f.repo}</span>
                                {f.ghsaId && <span className="text-rose-600 dark:text-rose-400">{f.ghsaId}</span>}
                              </div>
                              <div className="font-medium">{f.title}</div>
                            </div>
                            <Button
                              variant="primary"
                              size="sm"
                              onClick={() => {
                                setSelectedId(f.id);
                                setPortalNav("advisories");
                              }}
                            >
                              <span>Inspect</span>
                            </Button>
                          </div>
                        ))}
                      </div>
                    </div>
                  )}
                </div>
              )}
            </div>
          </main>
        )}

        {/* REPOSITORIES */}
        {portalNav === "repos" && (
          <main className="flex-1 overflow-y-auto p-6">
            <div className="max-w-5xl mx-auto space-y-5">
              <div className="flex flex-wrap items-center justify-between gap-3 pb-4 border-b border-[var(--spock-hair)]">
                <div>
                  <h1 className="font-display text-lg font-bold tracking-tight">Repositories</h1>
                  <p className="text-xs text-[var(--spock-ink-2)] mt-0.5">
                    Configure background DST schedules and automatic fix PRs per repository.
                  </p>
                </div>
                <a
                  href={installUrl}
                  target="_blank"
                  rel="noreferrer"
                  className="inline-flex items-center gap-1.5 h-8 px-3 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs font-medium hover:bg-[var(--spock-paper)]"
                >
                  <GithubLogoIcon size={14} weight="fill" />
                  <span>Manage GitHub App</span>
                </a>
              </div>

              <Banner variant="default">
                <div className="flex items-center gap-2 text-xs">
                  <ShieldCheckIcon size={15} className="text-[var(--spock-teal)] shrink-0" />
                  <span>
                    Every verified finding is triaged before reporting. Security bugs are always
                    routed to Private Advisories and never opened as public PRs.
                  </span>
                </div>
              </Banner>

              <div className="flex flex-col sm:flex-row gap-2">
                <select
                  value={repoOrgFilter}
                  onChange={(e) => {
                    setRepoOrgFilter(e.target.value);
                    setVisibleLimit(40);
                  }}
                  className="h-9 px-2.5 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs font-mono sm:w-48"
                >
                  <option value="all">All orgs ({orgCounts.length})</option>
                  {orgCounts.map(([org, count]) => (
                    <option key={org} value={org}>
                      {org} ({count})
                    </option>
                  ))}
                </select>
                <div className="relative flex-1">
                  <MagnifyingGlassIcon
                    size={14}
                    className="absolute left-2.5 top-1/2 -translate-y-1/2 text-[var(--spock-ink-3)] pointer-events-none"
                  />
                  <input
                    type="text"
                    value={repoQuery}
                    onChange={(e) => {
                      setRepoQuery(e.target.value);
                      setVisibleLimit(40);
                    }}
                    placeholder={`Search ${me.repos.length.toLocaleString()} repositories…`}
                    className="w-full h-9 pl-8 pr-8 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs placeholder:text-[var(--spock-ink-3)] focus:outline-none focus:border-[var(--spock-teal)]"
                  />
                </div>
              </div>

              <div className="space-y-3">
                {displayedRepos.slice(0, 30).map((r) => {
                  const activeRun = me.activeRuns.find(
                    (run) => run.repo.toLowerCase() === r.repo.toLowerCase(),
                  );
                  return (
                  <div
                    key={r.repo}
                    className="rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-surface)] overflow-hidden"
                  >
                    <div className="px-4 py-3 flex flex-wrap items-center justify-between gap-3 border-b border-[var(--spock-hair)] bg-[var(--spock-paper)]/60">
                      <div className="flex items-center gap-2.5 min-w-0">
                        <LangIcon value={r.ecosystem} size={16} />
                        <span className="font-mono text-sm font-semibold">{r.repo}</span>
                        <span className="px-1.5 py-0.5 rounded border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-[10px] font-mono text-[var(--spock-ink-3)]">
                          {r.role}
                        </span>
                        {activeRun && (
                          <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full border border-[var(--spock-teal)]/40 bg-[var(--spock-teal)]/10 text-[10px] font-mono text-[var(--spock-teal)]">
                            <span className="w-1.5 h-1.5 rounded-full bg-[var(--spock-teal)] animate-pulse" />
                            <span>Running · {formatDurationClock(nowMs - activeRun.startedAt)}</span>
                          </span>
                        )}
                      </div>
                      <div className="flex items-center gap-2">
                        {r.connected &&
                          (activeRun ? (
                            <Button
                              variant="secondary"
                              size="sm"
                              onClick={() => void stopScan(activeRun.campaignId, r.repo)}
                            >
                              <StopIcon size={12} />
                              <span>Stop scan</span>
                            </Button>
                          ) : (
                            <Button
                              variant="primary"
                              size="sm"
                              disabled={scanningRepo === r.repo}
                              onClick={() => void triggerManualScan(r.repo)}
                            >
                              <PlayIcon size={12} weight="fill" />
                              <span>{scanningRepo === r.repo ? "Starting…" : "Run DST now"}</span>
                            </Button>
                          ))}
                        <Button
                          variant={r.connected ? "secondary" : "primary"}
                          size="sm"
                          disabled={savingRepos}
                          onClick={() =>
                            void saveRepoUpdates([{ repo: r.repo, connected: !r.connected }])
                          }
                        >
                          <span>{r.connected ? "Disconnect" : "Connect"}</span>
                        </Button>
                      </div>
                    </div>

                    {r.connected && (
                      <div className="p-4 grid grid-cols-1 md:grid-cols-3 gap-3 text-xs">
                        <div className="p-3 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-paper)]/40 space-y-1.5">
                          <div className="text-[11px] font-mono text-[var(--spock-ink-3)]">
                            DST Schedule
                          </div>
                          <select
                            value={r.trigger}
                            disabled={savingRepos}
                            onChange={(e) =>
                              void saveRepoUpdates([
                                { repo: r.repo, trigger: e.target.value as TriggerMode },
                              ])
                            }
                            className="w-full h-8 px-2 rounded border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs font-mono"
                          >
                            <option value="on_push">On push to {r.defaultBranch}</option>
                            <option value="on_release">On release tag</option>
                            <option value="nightly">Nightly (02:00 UTC)</option>
                            <option value="manual">Manual only</option>
                          </select>
                        </div>

                        <div className="p-3 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-paper)]/40 space-y-2">
                          <div className="flex items-center justify-between gap-2">
                            <span className="text-[11px] font-mono text-[var(--spock-ink-3)]">
                              Correctness Bugs
                            </span>
                            <Switch
                              checked={r.allowAutoPr}
                              disabled={savingRepos}
                              onCheckedChange={(checked) =>
                                void saveRepoUpdates([{ repo: r.repo, allowAutoPr: checked }])
                              }
                              aria-label={`Allow automatic fix PRs on ${r.repo}`}
                            />
                          </div>
                          <div className="text-xs font-medium">
                            {r.allowAutoPr ? "Auto-open Draft Fix PRs" : "Report in Portal only"}
                          </div>
                        </div>

                        <div className="p-3 rounded-md border border-rose-200 dark:border-rose-800/60 bg-rose-50/40 dark:bg-rose-950/20 space-y-1.5">
                          <div className="flex items-center justify-between gap-2">
                            <span className="text-[11px] font-mono text-rose-700 dark:text-rose-300">
                              Security Bugs
                            </span>
                            <LockKeyIcon size={13} className="text-rose-600 dark:text-rose-400" />
                          </div>
                          <div className="text-xs font-semibold">Private GHSA Draft + Portal</div>
                        </div>
                      </div>
                    )}
                  </div>
                  );
                })}
              </div>
            </div>
          </main>
        )}

        {/* ADVISORIES / PULL REQUESTS */}
        {(portalNav === "advisories" || portalNav === "findings") &&
          (activeList.length === 0 ? (
            <main className="flex-1 flex items-center justify-center p-8">
              <div className="max-w-sm text-center space-y-3">
                <div className="flex justify-center text-[var(--spock-ink-3)]">
                  {portalNav === "advisories" ? (
                    <ShieldCheckIcon size={32} />
                  ) : (
                    <GitPullRequestIcon size={32} />
                  )}
                </div>
                <h2 className="font-display text-base font-bold tracking-tight">
                  {portalNav === "advisories" ? "No security advisories" : "No pull requests yet"}
                </h2>
                <p className="text-xs text-[var(--spock-ink-2)] leading-relaxed">
                  {portalNav === "advisories"
                    ? "Verified security findings for repositories you maintain will appear privately here."
                    : "Verified correctness fixes for your connected repositories will appear here as background DST runs progress."}
                </p>
              </div>
            </main>
          ) : (
            <div className="flex-1 flex min-h-0">
              <div className="w-[320px] shrink-0 border-r border-[var(--spock-hair)] flex flex-col">
                <div className="h-11 px-3 border-b border-[var(--spock-hair)] flex items-center justify-between">
                  <span className="text-xs font-semibold">
                    {portalNav === "advisories" ? "Security Advisories" : "Pull Requests"}
                  </span>
                  <span className="text-[11px] font-mono text-[var(--spock-ink-3)]">
                    {activeList.length}
                  </span>
                </div>
                <div className="flex-1 overflow-y-auto divide-y divide-[var(--spock-hair)]">
                  {activeList.map((f) => (
                    <button
                      key={f.id}
                      type="button"
                      onClick={() => setSelectedId(f.id)}
                      className={`w-full text-left p-3 space-y-1 ${
                        selectedFinding?.id === f.id
                          ? "bg-[var(--spock-sidebar-active)]"
                          : "hover:bg-[var(--spock-sidebar-hover)]"
                      }`}
                    >
                      <div className="flex items-center justify-between gap-2 text-[11px] font-mono">
                        <span className="inline-flex items-center gap-1.5 min-w-0">
                          <span className="px-1.5 py-0.2 rounded text-[10px] font-bold bg-rose-600 text-white">
                            {severityCode(f.severity)}
                          </span>
                          <LangIcon value={f.ecosystem} size={13} />
                          <span className="truncate font-semibold">{f.repo}</span>
                        </span>
                        {f.ghsaId && (
                          <span className="text-[10px] text-rose-600 dark:text-rose-400">
                            {f.ghsaId}
                          </span>
                        )}
                      </div>
                      <div className="text-xs font-medium line-clamp-2">{f.title}</div>
                    </button>
                  ))}
                </div>
              </div>

              {selectedFinding && (
                <div className="flex-1 flex flex-col min-w-0">
                  <div className="px-5 py-3.5 border-b border-[var(--spock-hair)] space-y-2">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-2 font-mono text-xs">
                        <LangIcon value={selectedFinding.ecosystem} size={15} />
                        <span className="font-semibold">{selectedFinding.repo}</span>
                        {selectedFinding.ghsaId && (
                          <span className="px-1.5 py-0.5 rounded border border-rose-200 dark:border-rose-800/60 bg-rose-50 dark:bg-rose-950/40 text-rose-700 dark:text-rose-300 text-[11px]">
                            {selectedFinding.ghsaId}
                          </span>
                        )}
                        {selectedFinding.prUrl && (
                          <a
                            href={selectedFinding.prUrl}
                            target="_blank"
                            rel="noreferrer"
                            className="px-1.5 py-0.5 rounded border border-emerald-200 dark:border-emerald-800/60 bg-emerald-50 dark:bg-emerald-950/40 text-emerald-700 dark:text-emerald-300 text-[11px] hover:underline"
                          >
                            PR #{selectedFinding.githubPrNumber ?? ""}
                          </a>
                        )}
                      </div>
                      {portalNav === "advisories" && (
                        <Button
                          variant="primary"
                          size="sm"
                          onClick={() => void acknowledgeAdvisory(selectedFinding.id)}
                        >
                          <CheckIcon size={13} />
                          <span>Acknowledge</span>
                        </Button>
                      )}
                    </div>
                    <h2 className="font-display text-base font-bold">{selectedFinding.title}</h2>
                  </div>

                  <div className="h-9 px-5 border-b border-[var(--spock-hair)] bg-[var(--spock-paper)]/50 flex items-center gap-4 text-xs">
                    {(
                      [
                        ["report", "Report", FileTextIcon],
                        ["diff", "Patch Diff", GitDiffIcon],
                        ["reproduce", "Reproduce & Clone", TerminalWindowIcon],
                      ] as const
                    ).map(([id, label, Icon]) => (
                      <button
                        key={id}
                        type="button"
                        onClick={() => {
                          setDetailTab(id);
                          if (id === "reproduce" && !reproInfo) {
                            void loadReproClone(selectedFinding.id);
                          }
                        }}
                        className={`h-full inline-flex items-center gap-1.5 border-b-2 ${
                          detailTab === id
                            ? "border-[var(--spock-teal)] text-[var(--spock-ink)] font-semibold"
                            : "border-transparent text-[var(--spock-ink-2)]"
                        }`}
                      >
                        <Icon size={13} />
                        <span>{label}</span>
                      </button>
                    ))}
                  </div>

                  <div className="flex-1 overflow-y-auto p-5">
                    {detailTab === "report" && (
                      <MarkdownView
                        content={detail?.report_md || selectedFinding.summary || ""}
                        defaultCodeLang={selectedFinding.ecosystem}
                      />
                    )}
                    {detailTab === "diff" && (
                      <DiffViewer
                        patch={`${detail?.repro_patch ?? ""}\n${detail?.fix_patch ?? ""}`}
                        fallbackLang={selectedFinding.ecosystem}
                      />
                    )}
                    {detailTab === "reproduce" && (
                      <div className="max-w-3xl space-y-4 text-xs">
                        {reproInfo?.cloneUrl && (
                          <div className="p-3.5 rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-paper)]/50 space-y-2">
                            <div className="flex items-center justify-between">
                              <span className="font-semibold flex items-center gap-1.5">
                                <ClockIcon size={13} />
                                <span>Read-Only Verified Repository (15m token)</span>
                              </span>
                              <Button
                                variant="secondary"
                                size="sm"
                                onClick={() => copyText("clone", `git clone ${reproInfo.cloneUrl}`)}
                              >
                                {copiedKey === "clone" ? (
                                  <CheckIcon size={12} />
                                ) : (
                                  <CopyIcon size={12} />
                                )}
                                <span>{copiedKey === "clone" ? "Copied" : "Copy clone"}</span>
                              </Button>
                            </div>
                            <pre className="p-2.5 rounded border border-[var(--spock-hair)] bg-[var(--spock-surface)] font-mono text-[11px] overflow-x-auto">
                              git clone {reproInfo.cloneUrl}
                            </pre>
                          </div>
                        )}
                        <div className="p-3.5 rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-paper)]/50 space-y-2">
                          <div className="flex items-center justify-between">
                            <span className="font-semibold">Native Reproducer Command</span>
                            <Button
                              variant="secondary"
                              size="sm"
                              onClick={() => copyText("cmd", selectedFinding.reproCmd)}
                            >
                              {copiedKey === "cmd" ? (
                                <CheckIcon size={12} />
                              ) : (
                                <CopyIcon size={12} />
                              )}
                              <span>{copiedKey === "cmd" ? "Copied" : "Copy"}</span>
                            </Button>
                          </div>
                          <pre className="p-2.5 rounded border border-[var(--spock-hair)] bg-[var(--spock-surface)] font-mono text-[11px] overflow-x-auto">
                            {selectedFinding.reproCmd}
                          </pre>
                        </div>
                      </div>
                    )}
                  </div>
                </div>
              )}
            </div>
          ))}
      </div>
    </div>
  );
}
