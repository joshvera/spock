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
  LinkSimpleIcon,
  LockKeyIcon,
  MagnifyingGlassIcon,
  MoonIcon,
  PauseIcon,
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
import { type MouseEvent, useCallback, useEffect, useMemo, useState } from "react";
import { DiffViewer } from "./DiffViewer.tsx";
import { LangIcon } from "./LangIcon.tsx";
import { MarkdownView } from "./MarkdownView.tsx";
import { SpockMark } from "./SpockMark.tsx";
import type { FindingDetailResponse, FindingRecord } from "./types.ts";

type PortalNav = "dashboard" | "campaigns" | "advisories" | "pulls" | "repos" | "connect";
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

interface PortalCampaignSummary {
  readonly id: string;
  readonly repo: string;
  readonly baseSha: string;
  readonly ecosystem: string;
  readonly status: string;
  readonly createdAt: number;
  readonly updatedAt: number;
  readonly durationMs: number;
  readonly findingsCount: number;
  readonly startedBy?: string;
  readonly notes?: string;
}

interface PortalActiveRun {
  readonly campaignId: string;
  readonly repo: string;
  readonly status: string;
  readonly startedAt: number;
  readonly durationMs: number;
  readonly ecosystem: string;
}

interface PortalCampaignDetail {
  readonly campaign: PortalCampaignSummary;
  readonly findings: FindingRecord[];
  readonly agent: {
    readonly model?: string;
    readonly status?: string;
    readonly iteration?: number;
    readonly maxIterations?: number;
    readonly inputTokens?: number;
    readonly outputTokens?: number;
    readonly maxTokensTotal?: number | null;
    readonly containerMs?: number;
    readonly spentUsd?: number;
    readonly budgetUsd?: number | null;
    readonly startedAt?: number;
    readonly updatedAt?: number;
    readonly finishedAt?: number;
    readonly durationMs?: number;
    readonly findingsSubmitted?: number;
    readonly findingsVerified?: number;
    readonly lastError?: string;
    readonly summary?: string;
  } | null;
  readonly logs: Array<{
    readonly seq?: number;
    readonly ts?: number;
    readonly kind?: string;
    readonly tool?: string;
    readonly message?: string;
    readonly summary?: string;
    readonly text?: string;
  }>;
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
  readonly campaigns: PortalCampaignSummary[];
  readonly activeRuns: PortalActiveRun[];
}

interface PortalRoute {
  readonly basePrefix: "" | "/portal";
  readonly nav: PortalNav;
  readonly itemId: string | null;
  readonly tab: DetailTab;
  readonly org: string;
  readonly q: string;
}

function parsePortalLocation(pathname: string, search: string): PortalRoute {
  const basePrefix: "" | "/portal" =
    pathname === "/portal" || pathname.startsWith("/portal/") ? "/portal" : "";
  const stripped = basePrefix ? pathname.slice("/portal".length) || "/" : pathname || "/";
  const segs = stripped.split("/").filter(Boolean);
  const params = new URLSearchParams(search);
  const rawTab = params.get("tab");
  const tab: DetailTab =
    rawTab === "diff" || rawTab === "reproduce" ? rawTab : "report";
  const org = params.get("org") || "all";
  const q = params.get("q") || "";

  const head = segs[0] ?? "";
  const second = segs[1] ? decodeURIComponent(segs[1]) : null;
  if (head === "connect") return { basePrefix, nav: "connect", itemId: null, tab, org, q };
  if (head === "campaigns") return { basePrefix, nav: "campaigns", itemId: second, tab, org, q };
  if (head === "advisories") return { basePrefix, nav: "advisories", itemId: second, tab, org, q };
  if (head === "pulls" || head === "findings") {
    return { basePrefix, nav: "pulls", itemId: second, tab, org, q };
  }
  if (head === "repos") return { basePrefix, nav: "repos", itemId: null, tab, org, q };
  return { basePrefix, nav: "dashboard", itemId: null, tab, org, q };
}

function buildPortalUrl(
  basePrefix: "" | "/portal",
  nav: PortalNav,
  opts?: { itemId?: string | null; tab?: DetailTab; org?: string; q?: string },
): string {
  const pathPart =
    nav === "dashboard"
      ? "/"
      : opts?.itemId
        ? `/${nav}/${encodeURIComponent(opts.itemId)}`
        : `/${nav}`;
  const fullPath =
    basePrefix === "/portal"
      ? pathPart === "/"
        ? "/portal"
        : `/portal${pathPart}`
      : pathPart;
  const params = new URLSearchParams();
  if ((nav === "advisories" || nav === "pulls") && opts?.itemId && opts.tab && opts.tab !== "report") {
    params.set("tab", opts.tab);
  }
  if (nav === "repos" || nav === "connect") {
    if (opts?.org && opts.org !== "all") params.set("org", opts.org);
    if (opts?.q?.trim()) params.set("q", opts.q.trim());
  }
  const qs = params.toString();
  return qs ? `${fullPath}?${qs}` : fullPath;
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

function campaignStatusPill(status: string): string {
  switch (status) {
    case "active":
    case "running":
      return "border-[var(--spock-teal)]/40 bg-[var(--spock-teal)]/10 text-[var(--spock-teal)]";
    case "paused":
      return "border-amber-300 dark:border-amber-700/60 bg-amber-50 dark:bg-amber-950/40 text-amber-800 dark:text-amber-300";
    case "completed":
      return "border-emerald-300 dark:border-emerald-700/60 bg-emerald-50 dark:bg-emerald-950/40 text-emerald-800 dark:text-emerald-300";
    default:
      return "border-[var(--spock-hair)] bg-[var(--spock-paper)] text-[var(--spock-ink-2)]";
  }
}

function isCampaignActive(status: string): boolean {
  return status === "active" || status === "running";
}

function isCampaignLive(status: string): boolean {
  return status === "active" || status === "running" || status === "paused";
}

export function Portal() {
  const [mode, setMode] = useState<"light" | "dark">(() => {
    if (typeof window === "undefined") return "light";
    const saved = window.localStorage?.getItem("spock-mode");
    if (saved === "dark" || saved === "light") return saved;
    if (document.documentElement.dataset.mode === "dark") return "dark";
    return window.matchMedia?.("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  });

  const [route, setRoute] = useState<PortalRoute>(() =>
    typeof window !== "undefined"
      ? parsePortalLocation(window.location.pathname, window.location.search)
      : { basePrefix: "", nav: "dashboard", itemId: null, tab: "report", org: "all", q: "" },
  );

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

  const [detail, setDetail] = useState<FindingDetailResponse | null>(null);
  const [campaignDetail, setCampaignDetail] = useState<PortalCampaignDetail | null>(null);
  const [reproInfo, setReproInfo] = useState<{
    cloneUrl: string | null;
    prompt: string;
    expiresAt: string | null;
  } | null>(null);

  const [repoScopeTab, setRepoScopeTab] = useState<"all" | "selected" | "advisory">("all");
  const [visibleLimit, setVisibleLimit] = useState(40);
  const [savingRepos, setSavingRepos] = useState(false);
  const [scanningRepo, setScanningRepo] = useState<string | null>(null);
  const [campaignActionBusy, setCampaignActionBusy] = useState(false);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [toast, setToast] = useState<string | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  useEffect(() => {
    document.documentElement.dataset.mode = mode;
    document.documentElement.style.colorScheme = mode;
    try {
      window.localStorage?.setItem("spock-mode", mode);
    } catch {
      // ignore storage errors
    }
  }, [mode]);

  const navigate = useCallback(
    (
      nav: PortalNav,
      opts?: { itemId?: string | null; tab?: DetailTab; org?: string; q?: string; replace?: boolean },
    ) => {
      const nextUrl = buildPortalUrl(route.basePrefix, nav, opts);
      const currentUrl = `${window.location.pathname}${window.location.search}`;
      if (nextUrl !== currentUrl) {
        if (opts?.replace) {
          window.history.replaceState(null, "", nextUrl);
        } else {
          window.history.pushState(null, "", nextUrl);
        }
      }
      setRoute(parsePortalLocation(window.location.pathname, window.location.search));
    },
    [route.basePrefix],
  );

  useEffect(() => {
    const onPop = () => {
      setRoute(parsePortalLocation(window.location.pathname, window.location.search));
    };
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
  }, []);

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    window.setTimeout(() => setToast((cur) => (cur === msg ? null : cur)), 4500);
  }, []);

  const loadMe = useCallback(
    async (isInitial = false) => {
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
        setMe({
          ...data,
          campaigns: Array.isArray(data.campaigns) ? data.campaigns : [],
          activeRuns: Array.isArray(data.activeRuns) ? data.activeRuns : [],
        });
        if (data.install_url) setInstallUrl(data.install_url);
        if (isInitial) {
          const cur = parsePortalLocation(window.location.pathname, window.location.search);
          const hasConnected = data.repos.some((r) => r.connected);
          const hasFindings = data.advisories.length > 0 || data.pullRequests.length > 0;
          const hasCampaigns = (data.campaigns?.length ?? 0) > 0;
          if (cur.nav === "dashboard" && !hasConnected && !hasFindings && !hasCampaigns && data.repos.length > 0) {
            const nextUrl = buildPortalUrl(cur.basePrefix, "connect");
            window.history.replaceState(null, "", nextUrl);
            setRoute(parsePortalLocation(window.location.pathname, window.location.search));
          }
        }
      } finally {
        setLoading(false);
      }
    },
    [],
  );

  useEffect(() => {
    void loadMe(true);
  }, [loadMe]);

  // Live elapsed clock + 12s poll when any background DST run is active.
  useEffect(() => {
    if (!me || me.activeRuns.length === 0) return;
    const t = window.setInterval(() => setNowMs(Date.now()), 1000);
    const p = window.setInterval(() => void loadMe(false), 12_000);
    return () => {
      window.clearInterval(t);
      window.clearInterval(p);
    };
  }, [me?.activeRuns.length, loadMe]);

  const activeFindingList = useMemo(() => {
    if (!me) return [];
    return route.nav === "advisories" ? me.advisories : me.pullRequests;
  }, [me, route.nav]);

  const selectedFinding = useMemo(() => {
    if (route.nav !== "advisories" && route.nav !== "pulls") return null;
    if (activeFindingList.length === 0) return null;
    return activeFindingList.find((f) => f.id === route.itemId) ?? activeFindingList[0];
  }, [route.nav, route.itemId, activeFindingList]);

  const selectedCampaign = useMemo(() => {
    if (route.nav !== "campaigns" || !me || me.campaigns.length === 0) return null;
    return me.campaigns.find((c) => c.id === route.itemId) ?? me.campaigns[0];
  }, [route.nav, route.itemId, me]);

  // Load finding detail when viewing an advisory or PR.
  useEffect(() => {
    if (!selectedFinding) {
      setDetail(null);
      setReproInfo(null);
      return;
    }
    let cancelled = false;
    setReproInfo(null);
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

  // Auto-load repro info if opened directly on `?tab=reproduce`.
  useEffect(() => {
    if (selectedFinding && route.tab === "reproduce" && !reproInfo) {
      void fetch(`/portal/api/findings/${encodeURIComponent(selectedFinding.id)}/repro-prompt`, {
        method: "POST",
        credentials: "same-origin",
      })
        .then((r) =>
          r.ok
            ? (r.json() as Promise<{
                clone_url?: string | null;
                prompt?: string;
                expires_at?: string | null;
              }>)
            : null,
        )
        .then((data) => {
          if (data) {
            setReproInfo({
              cloneUrl: data.clone_url ?? null,
              prompt: data.prompt ?? "",
              expiresAt: data.expires_at ?? null,
            });
          }
        })
        .catch(() => undefined);
    }
  }, [selectedFinding?.id, route.tab, reproInfo]);

  // Load live campaign detail + poll every 6s while live.
  const loadCampaignDetail = useCallback(async (campaignId: string) => {
    try {
      const r = await fetch(`/portal/api/campaigns/${encodeURIComponent(campaignId)}`, {
        credentials: "same-origin",
      });
      if (!r.ok) return;
      const d = (await r.json()) as PortalCampaignDetail;
      setCampaignDetail(d);
    } catch {
      // ignore transient network errors
    }
  }, []);

  useEffect(() => {
    if (!selectedCampaign) {
      setCampaignDetail(null);
      return;
    }
    void loadCampaignDetail(selectedCampaign.id);
    if (!isCampaignLive(selectedCampaign.status)) return;
    const iv = window.setInterval(() => {
      void loadCampaignDetail(selectedCampaign.id);
    }, 6_000);
    return () => window.clearInterval(iv);
  }, [selectedCampaign?.id, selectedCampaign?.status, loadCampaignDetail]);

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
    const q = route.q.trim().toLowerCase();
    return (me?.repos ?? [])
      .filter((r) => {
        if (route.org !== "all" && r.org !== route.org) return false;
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
  }, [me?.repos, route.org, route.q, repoScopeTab]);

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
      showToast(
        `Failed saving repository settings: ${err instanceof Error ? err.message : String(err)}`,
      );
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
        campaign?: { id?: string };
        already_running?: boolean;
        error?: string;
      };
      if (!res.ok) throw new Error(data.error ?? `HTTP ${res.status}`);
      showToast(
        data.already_running
          ? `DST scan is already running for ${repo}.`
          : `Started background DST campaign for ${repo}. Safe to leave this page.`,
      );
      await loadMe(false);
      if (data.campaign?.id) {
        navigate("campaigns", { itemId: data.campaign.id });
      }
    } catch (err) {
      showToast(`Scan failed: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setScanningRepo(null);
    }
  };

  const runCampaignAction = async (
    campaignId: string,
    action: "pause" | "resume" | "stop",
    repo: string,
  ) => {
    setCampaignActionBusy(true);
    try {
      const res = await fetch(
        `/portal/api/campaigns/${encodeURIComponent(campaignId)}/${action}`,
        { method: "POST", credentials: "same-origin" },
      );
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      showToast(
        action === "pause"
          ? `Paused DST campaign for ${repo}.`
          : action === "resume"
            ? `Resumed DST campaign for ${repo}.`
            : `Stopped DST campaign for ${repo}.`,
      );
      await Promise.all([loadMe(false), loadCampaignDetail(campaignId)]);
    } catch (err) {
      showToast(`Action failed: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setCampaignActionBusy(false);
    }
  };

  const handleSignOut = async () => {
    await fetch("/portal/api/auth/logout", { method: "POST", credentials: "same-origin" });
    setMe(null);
    navigate("dashboard", { replace: true });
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

  const handleLinkClick = (
    e: MouseEvent<HTMLAnchorElement>,
    nav: PortalNav,
    opts?: { itemId?: string | null; tab?: DetailTab; org?: string; q?: string },
  ) => {
    if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey || e.button !== 0) return;
    e.preventDefault();
    navigate(nav, opts);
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
    const nextReturn = `${window.location.pathname}${window.location.search}`;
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
                window.location.href = `/portal/api/auth/login?next=${encodeURIComponent(nextReturn)}`;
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
  /* VERTICALLY CENTERED ONBOARDING: /connect                                  */
  /* ========================================================================= */
  if (route.nav === "connect") {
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
                  value={route.org}
                  onChange={(e) => {
                    navigate("connect", { org: e.target.value, q: route.q, replace: true });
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
                    value={route.q}
                    onChange={(e) => {
                      navigate("connect", { org: route.org, q: e.target.value, replace: true });
                      setVisibleLimit(40);
                    }}
                    placeholder={`Search ${me.repos.length.toLocaleString()} repositories by name, org, or language…`}
                    className="w-full h-9 pl-8 pr-8 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs placeholder:text-[var(--spock-ink-3)] focus:outline-none focus:border-[var(--spock-teal)]"
                  />
                  {route.q && (
                    <button
                      type="button"
                      onClick={() => navigate("connect", { org: route.org, q: "", replace: true })}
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
                <Button variant="secondary" size="sm" onClick={() => navigate("dashboard")}>
                  <span>Skip for now</span>
                </Button>
                <Button
                  variant="primary"
                  size="sm"
                  onClick={() => navigate(connectedRepos.length > 0 ? "repos" : "dashboard")}
                >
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
  /* SIGNED-IN UNIFIED SPOCK CLOUD SHELL (URL-ROUTED)                          */
  /* ========================================================================= */
  const navItems = [
    ["dashboard", "Dashboard", HouseIcon, false],
    ["campaigns", "Campaigns", LightningIcon, false],
    ["advisories", "Security Advisories", ShieldWarningIcon, true],
    ["pulls", "Pull Requests", BugIcon, false],
    ["repos", "Repositories", GitBranchIcon, false],
  ] as const;

  return (
    <div className="h-screen w-screen flex bg-[var(--spock-surface)] text-[var(--spock-ink)] overflow-hidden">
      <aside className="w-[220px] shrink-0 border-r border-[var(--spock-hair)] bg-[var(--spock-sidebar)] flex flex-col">
        <div className="h-12 px-3 border-b border-[var(--spock-hair)] flex items-center justify-between gap-2">
          <a
            href={buildPortalUrl(route.basePrefix, "dashboard")}
            onClick={(e) => handleLinkClick(e, "dashboard")}
            className="flex items-center gap-2.5 min-w-0 text-[var(--spock-ink)] no-underline"
          >
            <SpockMark mode={mode} size={24} />
            <div className="font-display text-sm font-bold leading-none truncate">Spock</div>
          </a>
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
          {navItems.map(([id, label, Icon, isRose]) => {
            const href = buildPortalUrl(route.basePrefix, id);
            const active = route.nav === id;
            return (
              <a
                key={id}
                href={href}
                onClick={(e) => handleLinkClick(e, id)}
                className={`w-full flex items-center gap-2.5 px-2.5 py-2 rounded-md text-xs font-medium transition-colors no-underline ${
                  active
                    ? "bg-[var(--spock-sidebar-active)] text-[var(--spock-ink)] font-semibold"
                    : "text-[var(--spock-ink-2)] hover:bg-[var(--spock-sidebar-hover)]"
                }`}
              >
                <Icon
                  size={15}
                  className={
                    active
                      ? isRose
                        ? "text-rose-600 dark:text-rose-400"
                        : "text-[var(--spock-teal)]"
                      : ""
                  }
                />
                <span>{label}</span>
              </a>
            );
          })}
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

        {/* ================================================================= */}
        {/* DASHBOARD: /                                                      */}
        {/* ================================================================= */}
        {route.nav === "dashboard" && (
          <main className="flex-1 overflow-y-auto p-6">
            <div className="max-w-5xl mx-auto space-y-5">
              <div className="flex flex-wrap items-center justify-between gap-3 pb-4 border-b border-[var(--spock-hair)]">
                <div>
                  <h1 className="font-display text-lg font-bold tracking-tight">Dashboard</h1>
                  <p className="text-xs text-[var(--spock-ink-2)] mt-0.5">
                    Verified findings, private security advisories, and background DST campaigns
                    across your repositories.
                  </p>
                </div>
                <div className="flex items-center gap-2">
                  <Button variant="secondary" size="sm" onClick={() => navigate("connect")}>
                    <PlusIcon size={13} />
                    <span>Connect repositories</span>
                  </Button>
                  <a
                    href={installUrl}
                    target="_blank"
                    rel="noreferrer"
                    className="inline-flex items-center gap-1.5 h-8 px-3 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs font-medium text-[var(--spock-ink)] hover:bg-[var(--spock-paper)] no-underline"
                  >
                    <GithubLogoIcon size={14} weight="fill" />
                    <span>Install App</span>
                  </a>
                </div>
              </div>

              <div className="grid grid-cols-2 md:grid-cols-4 gap-3">
                <a
                  href={buildPortalUrl(route.basePrefix, "advisories")}
                  onClick={(e) => handleLinkClick(e, "advisories")}
                  className={`text-left p-3.5 rounded-lg border transition-colors space-y-1 no-underline text-[var(--spock-ink)] ${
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
                </a>
                <a
                  href={buildPortalUrl(route.basePrefix, "pulls")}
                  onClick={(e) => handleLinkClick(e, "pulls")}
                  className="text-left p-3.5 rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-paper)] space-y-1 no-underline text-[var(--spock-ink)]"
                >
                  <div className="text-[11px] font-mono text-[var(--spock-ink-3)] flex items-center gap-1.5">
                    <GitPullRequestIcon size={13} className="text-[var(--spock-teal)]" />
                    <span>Fix Pull Requests</span>
                  </div>
                  <div className="font-display text-2xl font-bold">{me.pullRequests.length}</div>
                </a>
                <a
                  href={buildPortalUrl(route.basePrefix, "repos")}
                  onClick={(e) => handleLinkClick(e, "repos")}
                  className="text-left p-3.5 rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-paper)] space-y-1 no-underline text-[var(--spock-ink)]"
                >
                  <div className="text-[11px] font-mono text-[var(--spock-ink-3)] flex items-center gap-1.5">
                    <GitBranchIcon size={13} className="text-[var(--spock-teal)]" />
                    <span>Connected Repos</span>
                  </div>
                  <div className="font-display text-2xl font-bold">{connectedRepos.length}</div>
                </a>
                <a
                  href={buildPortalUrl(route.basePrefix, "campaigns")}
                  onClick={(e) => handleLinkClick(e, "campaigns")}
                  className="text-left p-3.5 rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-paper)] space-y-1 no-underline text-[var(--spock-ink)]"
                >
                  <div className="text-[11px] font-mono text-[var(--spock-ink-3)] flex items-center gap-1.5">
                    <LightningIcon size={13} className="text-[var(--spock-teal)]" />
                    <span>Active Campaigns</span>
                  </div>
                  <div className="font-display text-2xl font-bold">{me.activeRuns.length}</div>
                </a>
              </div>

              {me.activeRuns.length > 0 && (
                <div className="rounded-lg border border-[var(--spock-teal)]/40 bg-[var(--spock-teal)]/5 overflow-hidden">
                  <div className="px-4 py-2.5 border-b border-[var(--spock-teal)]/20 flex flex-wrap items-center justify-between gap-2 text-xs">
                    <span className="font-semibold text-[var(--spock-teal)] flex items-center gap-2">
                      <span className="w-2 h-2 rounded-full bg-[var(--spock-teal)] animate-pulse" />
                      <span>Active DST Campaigns ({me.activeRuns.length})</span>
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
                        <a
                          href={buildPortalUrl(route.basePrefix, "campaigns", {
                            itemId: run.campaignId,
                          })}
                          onClick={(e) =>
                            handleLinkClick(e, "campaigns", { itemId: run.campaignId })
                          }
                          className="flex items-center gap-2 min-w-0 text-[var(--spock-ink)] hover:text-[var(--spock-teal)] no-underline"
                        >
                          <LangIcon value={run.ecosystem} size={14} />
                          <span className="font-semibold">{run.repo}</span>
                        </a>
                        <div className="flex items-center gap-3">
                          <span className="text-[var(--spock-ink-2)]">
                            {formatDurationClock(nowMs - run.startedAt)} elapsed · cap{" "}
                            {Math.round(run.durationMs / 60_000)}m
                          </span>
                          <Button
                            variant="secondary"
                            size="sm"
                            onClick={() => navigate("campaigns", { itemId: run.campaignId })}
                          >
                            <span>Inspect</span>
                          </Button>
                          <Button
                            variant="secondary"
                            size="sm"
                            disabled={campaignActionBusy}
                            onClick={() => void runCampaignAction(run.campaignId, "stop", run.repo)}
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
              me.pullRequests.length === 0 &&
              me.campaigns.length === 0 ? (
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
                  <Button variant="primary" size="sm" onClick={() => navigate("connect")}>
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
                                {f.ghsaId && (
                                  <span className="text-rose-600 dark:text-rose-400">
                                    {f.ghsaId}
                                  </span>
                                )}
                              </div>
                              <div className="font-medium">{f.title}</div>
                            </div>
                            <Button
                              variant="primary"
                              size="sm"
                              onClick={() => navigate("advisories", { itemId: f.id })}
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

        {/* ================================================================= */}
        {/* CAMPAIGNS: /campaigns & /campaigns/:campaignId                    */}
        {/* ================================================================= */}
        {route.nav === "campaigns" &&
          (me.campaigns.length === 0 ? (
            <main className="flex-1 flex items-center justify-center p-8">
              <div className="max-w-sm text-center space-y-3">
                <div className="flex justify-center text-[var(--spock-ink-3)]">
                  <LightningIcon size={32} />
                </div>
                <h2 className="font-display text-base font-bold tracking-tight">
                  No DST campaigns yet
                </h2>
                <p className="text-xs text-[var(--spock-ink-2)] leading-relaxed">
                  Connect a repository and click <strong>Run DST now</strong> to start an autonomous
                  deterministic simulation campaign.
                </p>
                <Button variant="primary" size="sm" onClick={() => navigate("repos")}>
                  <GitBranchIcon size={13} />
                  <span>Go to Repositories</span>
                </Button>
              </div>
            </main>
          ) : (
            <div className="flex-1 flex min-h-0">
              <div className="w-[320px] shrink-0 border-r border-[var(--spock-hair)] flex flex-col">
                <div className="h-11 px-3 border-b border-[var(--spock-hair)] flex items-center justify-between">
                  <span className="text-xs font-semibold">Campaigns</span>
                  <span className="text-[11px] font-mono text-[var(--spock-ink-3)]">
                    {me.campaigns.length}
                  </span>
                </div>
                <div className="flex-1 overflow-y-auto divide-y divide-[var(--spock-hair)]">
                  {me.campaigns.map((camp) => {
                    const active = selectedCampaign?.id === camp.id;
                    return (
                      <a
                        key={camp.id}
                        href={buildPortalUrl(route.basePrefix, "campaigns", { itemId: camp.id })}
                        onClick={(e) => handleLinkClick(e, "campaigns", { itemId: camp.id })}
                        className={`block p-3 space-y-1.5 no-underline text-[var(--spock-ink)] ${
                          active
                            ? "bg-[var(--spock-sidebar-active)]"
                            : "hover:bg-[var(--spock-sidebar-hover)]"
                        }`}
                      >
                        <div className="flex items-center justify-between gap-2 text-[11px] font-mono">
                          <span className="inline-flex items-center gap-1.5 min-w-0">
                            <LangIcon value={camp.ecosystem} size={13} />
                            <span className="truncate font-semibold">{camp.repo}</span>
                          </span>
                          <span
                            className={`px-1.5 py-0.2 rounded border text-[10px] shrink-0 ${campaignStatusPill(camp.status)}`}
                          >
                            {camp.status}
                          </span>
                        </div>
                        <div className="flex items-center justify-between text-[10px] font-mono text-[var(--spock-ink-3)]">
                          <span>@{camp.baseSha.slice(0, 8)}</span>
                          <span>
                            {camp.findingsCount} finding{camp.findingsCount === 1 ? "" : "s"} ·{" "}
                            {isCampaignActive(camp.status)
                              ? formatDurationClock(nowMs - camp.createdAt)
                              : `${Math.round(camp.durationMs / 60_000)}m cap`}
                          </span>
                        </div>
                      </a>
                    );
                  })}
                </div>
              </div>

              {selectedCampaign && (
                <div className="flex-1 flex flex-col min-w-0 overflow-hidden">
                  <div className="px-5 py-3.5 border-b border-[var(--spock-hair)] space-y-2.5 shrink-0">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-2 font-mono text-xs min-w-0">
                        <LangIcon value={selectedCampaign.ecosystem} size={15} />
                        <span className="font-semibold truncate">{selectedCampaign.repo}</span>
                        <span className="text-[var(--spock-ink-3)]">
                          @{selectedCampaign.baseSha.slice(0, 10)}
                        </span>
                        <span
                          className={`px-2 py-0.5 rounded-full border text-[10px] font-semibold ${campaignStatusPill(selectedCampaign.status)}`}
                        >
                          {selectedCampaign.status}
                        </span>
                      </div>
                      <div className="flex items-center gap-2">
                        <Button
                          variant="secondary"
                          size="sm"
                          onClick={() => copyText("camp-url", window.location.href)}
                        >
                          {copiedKey === "camp-url" ? (
                            <CheckIcon size={12} />
                          ) : (
                            <LinkSimpleIcon size={12} />
                          )}
                          <span>{copiedKey === "camp-url" ? "Copied link" : "Share"}</span>
                        </Button>
                        {isCampaignActive(selectedCampaign.status) && (
                          <Button
                            variant="secondary"
                            size="sm"
                            disabled={campaignActionBusy}
                            onClick={() =>
                              void runCampaignAction(
                                selectedCampaign.id,
                                "pause",
                                selectedCampaign.repo,
                              )
                            }
                          >
                            <PauseIcon size={12} />
                            <span>Pause</span>
                          </Button>
                        )}
                        {selectedCampaign.status === "paused" && (
                          <Button
                            variant="primary"
                            size="sm"
                            disabled={campaignActionBusy}
                            onClick={() =>
                              void runCampaignAction(
                                selectedCampaign.id,
                                "resume",
                                selectedCampaign.repo,
                              )
                            }
                          >
                            <PlayIcon size={12} weight="fill" />
                            <span>Resume</span>
                          </Button>
                        )}
                        {isCampaignLive(selectedCampaign.status) && (
                          <Button
                            variant="secondary"
                            size="sm"
                            disabled={campaignActionBusy}
                            onClick={() =>
                              void runCampaignAction(
                                selectedCampaign.id,
                                "stop",
                                selectedCampaign.repo,
                              )
                            }
                          >
                            <StopIcon size={12} />
                            <span>Stop</span>
                          </Button>
                        )}
                      </div>
                    </div>

                    <div className="grid grid-cols-2 md:grid-cols-4 gap-2 text-xs font-mono">
                      <div className="p-2.5 rounded border border-[var(--spock-hair)] bg-[var(--spock-paper)]">
                        <div className="text-[10px] text-[var(--spock-ink-3)]">Elapsed / Cap</div>
                        <div className="font-semibold mt-0.5">
                          {formatDurationClock(
                            (campaignDetail?.agent?.finishedAt ??
                              (isCampaignActive(selectedCampaign.status)
                                ? nowMs
                                : selectedCampaign.updatedAt)) - selectedCampaign.createdAt,
                          )}{" "}
                          / {Math.round(selectedCampaign.durationMs / 60_000)}m
                        </div>
                      </div>
                      <div className="p-2.5 rounded border border-[var(--spock-hair)] bg-[var(--spock-paper)]">
                        <div className="text-[10px] text-[var(--spock-ink-3)]">Iterations</div>
                        <div className="font-semibold mt-0.5">
                          {campaignDetail?.agent?.iteration ?? 0} /{" "}
                          {campaignDetail?.agent?.maxIterations ?? "—"}
                        </div>
                      </div>
                      <div className="p-2.5 rounded border border-[var(--spock-hair)] bg-[var(--spock-paper)]">
                        <div className="text-[10px] text-[var(--spock-ink-3)]">Findings</div>
                        <div className="font-semibold mt-0.5">
                          {campaignDetail?.findings.length ?? selectedCampaign.findingsCount}{" "}
                          verified
                        </div>
                      </div>
                      <div className="p-2.5 rounded border border-[var(--spock-hair)] bg-[var(--spock-paper)]">
                        <div className="text-[10px] text-[var(--spock-ink-3)]">Tokens</div>
                        <div className="font-semibold mt-0.5">
                          {(
                            (campaignDetail?.agent?.inputTokens ?? 0) +
                            (campaignDetail?.agent?.outputTokens ?? 0)
                          ).toLocaleString()}
                        </div>
                      </div>
                    </div>
                  </div>

                  <div className="flex-1 overflow-y-auto p-5 space-y-5">
                    {campaignDetail?.agent?.lastError && (
                      <div className="p-3 rounded-lg border border-amber-200 dark:border-amber-800/60 bg-amber-50 dark:bg-amber-950/30 text-xs text-amber-900 dark:text-amber-200 font-mono">
                        Last notice: {campaignDetail.agent.lastError}
                      </div>
                    )}

                    {/* Campaign Findings */}
                    <div className="space-y-2">
                      <div className="text-xs font-semibold flex items-center justify-between">
                        <span>Findings from this campaign</span>
                        <span className="text-[11px] font-mono text-[var(--spock-ink-3)]">
                          {campaignDetail?.findings.length ?? 0}
                        </span>
                      </div>
                      {!campaignDetail || campaignDetail.findings.length === 0 ? (
                        <div className="p-4 rounded-lg border border-dashed border-[var(--spock-hair)] bg-[var(--spock-paper)]/50 text-xs text-[var(--spock-ink-2)]">
                          {isCampaignLive(selectedCampaign.status)
                            ? "Exploring state space in the background. Verified findings will appear here automatically."
                            : "No verified findings were recorded by this campaign."}
                        </div>
                      ) : (
                        <div className="rounded-lg border border-[var(--spock-hair)] divide-y divide-[var(--spock-hair)] overflow-hidden">
                          {campaignDetail.findings.map((f) => {
                            const targetNav: PortalNav =
                              f.securityTriage?.disclosurePath === "public_pr"
                                ? "pulls"
                                : "advisories";
                            return (
                              <a
                                key={f.id}
                                href={buildPortalUrl(route.basePrefix, targetNav, { itemId: f.id })}
                                onClick={(e) => handleLinkClick(e, targetNav, { itemId: f.id })}
                                className="px-4 py-3 flex items-center justify-between gap-3 text-xs hover:bg-[var(--spock-paper)] no-underline text-[var(--spock-ink)]"
                              >
                                <div className="min-w-0 space-y-0.5">
                                  <div className="flex items-center gap-2 font-mono">
                                    <span className="px-1.5 py-0.2 rounded bg-rose-600 text-white text-[10px] font-bold">
                                      {severityCode(f.severity)}
                                    </span>
                                    <span className="text-[10px] text-[var(--spock-ink-3)]">
                                      {targetNav === "advisories"
                                        ? "Private Advisory"
                                        : "Fix Pull Request"}
                                    </span>
                                    {f.ghsaId && (
                                      <span className="text-rose-600 dark:text-rose-400">
                                        {f.ghsaId}
                                      </span>
                                    )}
                                  </div>
                                  <div className="font-medium truncate">{f.title}</div>
                                </div>
                                <ArrowRightIcon size={14} className="text-[var(--spock-ink-3)] shrink-0" />
                              </a>
                            );
                          })}
                        </div>
                      )}
                    </div>

                    {/* Live Agent Activity Log */}
                    <div className="space-y-2">
                      <div className="text-xs font-semibold flex items-center justify-between">
                        <span>Campaign Activity Log</span>
                        {campaignDetail?.agent?.model && (
                          <span className="text-[10px] font-mono text-[var(--spock-ink-3)]">
                            {campaignDetail.agent.model}
                          </span>
                        )}
                      </div>
                      <div className="rounded-lg border border-[var(--spock-term-border)] bg-[var(--spock-term-bg)] text-[var(--spock-term-ink)] font-mono text-[11px] max-h-[380px] overflow-y-auto divide-y divide-[var(--spock-term-border)]/60">
                        {!campaignDetail || campaignDetail.logs.length === 0 ? (
                          <div className="p-4 text-[var(--spock-term-dim)]">
                            Waiting for campaign events…
                          </div>
                        ) : (
                          campaignDetail.logs.map((entry, idx) => (
                            <div key={entry.seq ?? idx} className="px-3.5 py-2 flex gap-3">
                              <span className="text-[var(--spock-term-dim)] shrink-0">
                                {entry.ts ? new Date(entry.ts).toLocaleTimeString() : `#${idx + 1}`}
                              </span>
                              <span className="text-[var(--spock-term-info)] shrink-0">
                                {entry.tool ?? entry.kind ?? "step"}
                              </span>
                              <span className="break-words min-w-0">
                                {entry.message ?? entry.summary ?? entry.text ?? ""}
                              </span>
                            </div>
                          ))
                        )}
                      </div>
                    </div>
                  </div>
                </div>
              )}
            </div>
          ))}

        {/* ================================================================= */}
        {/* REPOSITORIES: /repos?org=...&q=...                                */}
        {/* ================================================================= */}
        {route.nav === "repos" && (
          <main className="flex-1 overflow-y-auto p-6">
            <div className="max-w-5xl mx-auto space-y-5">
              <div className="flex flex-wrap items-center justify-between gap-3 pb-4 border-b border-[var(--spock-hair)]">
                <div>
                  <h1 className="font-display text-lg font-bold tracking-tight">Repositories</h1>
                  <p className="text-xs text-[var(--spock-ink-2)] mt-0.5">
                    Configure background DST schedules, trigger scans, and opt into automatic fix
                    PRs per repository.
                  </p>
                </div>
                <a
                  href={installUrl}
                  target="_blank"
                  rel="noreferrer"
                  className="inline-flex items-center gap-1.5 h-8 px-3 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs font-medium text-[var(--spock-ink)] hover:bg-[var(--spock-paper)] no-underline"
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
                  value={route.org}
                  onChange={(e) => {
                    navigate("repos", { org: e.target.value, q: route.q });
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
                    value={route.q}
                    onChange={(e) => {
                      navigate("repos", { org: route.org, q: e.target.value, replace: true });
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
                            <a
                              href={buildPortalUrl(route.basePrefix, "campaigns", {
                                itemId: activeRun.campaignId,
                              })}
                              onClick={(e) =>
                                handleLinkClick(e, "campaigns", { itemId: activeRun.campaignId })
                              }
                              className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full border border-[var(--spock-teal)]/40 bg-[var(--spock-teal)]/10 text-[10px] font-mono text-[var(--spock-teal)] no-underline hover:underline"
                            >
                              <span className="w-1.5 h-1.5 rounded-full bg-[var(--spock-teal)] animate-pulse" />
                              <span>
                                Running · {formatDurationClock(nowMs - activeRun.startedAt)}
                              </span>
                            </a>
                          )}
                        </div>
                        <div className="flex items-center gap-2">
                          {r.connected &&
                            (activeRun ? (
                              <Button
                                variant="secondary"
                                size="sm"
                                onClick={() =>
                                  navigate("campaigns", { itemId: activeRun.campaignId })
                                }
                              >
                                <LightningIcon size={12} />
                                <span>View campaign</span>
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

        {/* ================================================================= */}
        {/* ADVISORIES & PULL REQUESTS: /advisories/:id, /pulls/:id           */}
        {/* ================================================================= */}
        {(route.nav === "advisories" || route.nav === "pulls") &&
          (activeFindingList.length === 0 ? (
            <main className="flex-1 flex items-center justify-center p-8">
              <div className="max-w-sm text-center space-y-3">
                <div className="flex justify-center text-[var(--spock-ink-3)]">
                  {route.nav === "advisories" ? (
                    <ShieldCheckIcon size={32} />
                  ) : (
                    <GitPullRequestIcon size={32} />
                  )}
                </div>
                <h2 className="font-display text-base font-bold tracking-tight">
                  {route.nav === "advisories" ? "No security advisories" : "No pull requests yet"}
                </h2>
                <p className="text-xs text-[var(--spock-ink-2)] leading-relaxed">
                  {route.nav === "advisories"
                    ? "Verified security findings for repositories you maintain will appear privately here."
                    : "Verified correctness fixes for your connected repositories will appear here as background DST campaigns progress."}
                </p>
              </div>
            </main>
          ) : (
            <div className="flex-1 flex min-h-0">
              <div className="w-[320px] shrink-0 border-r border-[var(--spock-hair)] flex flex-col">
                <div className="h-11 px-3 border-b border-[var(--spock-hair)] flex items-center justify-between">
                  <span className="text-xs font-semibold">
                    {route.nav === "advisories" ? "Security Advisories" : "Pull Requests"}
                  </span>
                  <span className="text-[11px] font-mono text-[var(--spock-ink-3)]">
                    {activeFindingList.length}
                  </span>
                </div>
                <div className="flex-1 overflow-y-auto divide-y divide-[var(--spock-hair)]">
                  {activeFindingList.map((f) => (
                    <a
                      key={f.id}
                      href={buildPortalUrl(route.basePrefix, route.nav, { itemId: f.id })}
                      onClick={(e) => handleLinkClick(e, route.nav, { itemId: f.id })}
                      className={`block p-3 space-y-1 no-underline text-[var(--spock-ink)] ${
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
                    </a>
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
                      <div className="flex items-center gap-2">
                        <Button
                          variant="secondary"
                          size="sm"
                          onClick={() => copyText("finding-url", window.location.href)}
                        >
                          {copiedKey === "finding-url" ? (
                            <CheckIcon size={12} />
                          ) : (
                            <LinkSimpleIcon size={12} />
                          )}
                          <span>{copiedKey === "finding-url" ? "Copied link" : "Share"}</span>
                        </Button>
                        {route.nav === "advisories" && (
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
                      <a
                        key={id}
                        href={buildPortalUrl(route.basePrefix, route.nav, {
                          itemId: selectedFinding.id,
                          tab: id,
                        })}
                        onClick={(e) =>
                          handleLinkClick(e, route.nav, {
                            itemId: selectedFinding.id,
                            tab: id,
                          })
                        }
                        className={`h-full inline-flex items-center gap-1.5 border-b-2 no-underline ${
                          route.tab === id
                            ? "border-[var(--spock-teal)] text-[var(--spock-ink)] font-semibold"
                            : "border-transparent text-[var(--spock-ink-2)]"
                        }`}
                      >
                        <Icon size={13} />
                        <span>{label}</span>
                      </a>
                    ))}
                  </div>

                  <div className="flex-1 overflow-y-auto p-5">
                    {route.tab === "report" && (
                      <MarkdownView
                        content={detail?.report_md || selectedFinding.summary || ""}
                        defaultCodeLang={selectedFinding.ecosystem}
                      />
                    )}
                    {route.tab === "diff" && (
                      <DiffViewer
                        patch={`${detail?.repro_patch ?? ""}\n${detail?.fix_patch ?? ""}`}
                        fallbackLang={selectedFinding.ecosystem}
                      />
                    )}
                    {route.tab === "reproduce" && (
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
