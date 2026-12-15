import {
  Badge,
  Banner,
  Button,
  ClipboardText,
  Empty,
  Input,
  Loader,
  RefreshButton,
  Switch,
} from "@cloudflare/kumo";
import {
  BugIcon,
  CheckCircleIcon,
  CodeIcon,
  FloppyDiskIcon,
  HardDrivesIcon,
  LightningIcon,
  ListIcon,
  MagicWandIcon,
  MoonIcon,
  PlayIcon,
  RobotIcon,
  ShieldCheckIcon,
  SidebarSimpleIcon,
  SlidersHorizontalIcon,
  SunIcon,
  TerminalWindowIcon,
  WarningCircleIcon,
  XCircleIcon,
  XIcon,
} from "@phosphor-icons/react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { CampaignsTab, ModelSelect } from "./CampaignsTab.tsx";
import { FindingsTab } from "./FindingsTab.tsx";
import { JobDetail } from "./JobDetail.tsx";
import { SpockEditor } from "./SpockEditor.tsx";
import { SpockMark } from "./SpockMark.tsx";
import type {
  AiModelOption,
  CampaignDefaults,
  CampaignLogEntry,
  CampaignRecord,
  CloudEvent,
  FindingRecord,
  JobLogEntry,
  JobRecord,
  OverviewResponse,
  ReasoningEffort,
  RunnerConfig,
  SnapshotRecord,
} from "./types.ts";
import { useCloudSocket } from "./useCloudSocket.ts";
import {
  useSpockWasm,
  type WasmCheckReport,
  type WasmLintReport,
  type WasmValidateReport,
} from "./useSpockWasm.ts";

type NavSection = "findings" | "campaigns" | "jobs" | "run" | "snapshots" | "settings";

interface SpecPreset {
  id: string;
  label: string;
  filename: string;
  source: string;
}

const SPEC_PRESETS: SpecPreset[] = [
  {
    id: "counter",
    label: "Counter",
    filename: "spec/counter.spock",
    source: `struct State {
    n: 0..=4,
}

impl State {
    action init() -> State {
        State { n: 0 }
    }

    action inc(self) -> State {
        require self.n < 4;
        State { n: self.n + 1 }
    }

    action reset(self) -> State {
        require self.n == 4;
        State { n: 0 }
    }

    action next(self) -> State {
        any {
            self.inc(),
            self.reset(),
        }
    }

    fn bounded(self) -> Bool {
        self.n >= 0 && self.n <= 4
    }
}

model bounded_counter {
    init = State::init;
    next = State::next;
    invariants = [State::bounded];
}
`,
  },
  {
    id: "tcommit",
    label: "2PC (bug)",
    filename: "spec/tcommit.spock",
    source: `type RM;

type RMState = | Working | Prepared | Committed | Aborted

struct State {
    rm_state: Map<RM, RMState>,
}

impl State {
    action init() -> State {
        State { rm_state: { rm -> Working for rm: RM } }
    }

    fn can_commit(self) -> Bool {
        all rm: RM { self.rm_state[rm] == Prepared || self.rm_state[rm] == Committed }
    }

    action prepare(self, rm: RM) -> State {
        require self.rm_state[rm] == Working;
        Self { ..self, rm_state: self.rm_state.update(rm, Prepared) }
    }

    action decide(self, rm: RM) -> State {
        any {
            {
                require self.rm_state[rm] == Prepared && self.can_commit();
                Self { ..self, rm_state: self.rm_state.update(rm, Committed) }
            },
            {
                require self.rm_state[rm] in {Working, Prepared};
                Self { ..self, rm_state: self.rm_state.update(rm, Aborted) }
            },
        }
    }

    action next(self) -> State {
        any rm: RM { any { self.prepare(rm), self.decide(rm) } }
    }

    fn consistent(self) -> Bool {
        all rm1: RM, rm2: RM { !(self.rm_state[rm1] == Aborted && self.rm_state[rm2] == Committed) }
    }
}

model three_rms {
    type RM = {r1, r2, r3};
    init = State::init;
    next = State::next;
    invariants = [State::consistent];
    deadlock = false;
}
`,
  },
  {
    id: "die-hard",
    label: "Die Hard",
    filename: "spec/die_hard.spock",
    source: `struct State {
    big: 0..=5,
    small: 0..=3,
}

fn min(m: Int, n: Int) -> Int {
    if m < n { m } else { n }
}

impl State {
    action init() -> State {
        State { big: 0, small: 0 }
    }

    action next(self) -> State {
        any {
            Self { ..self, small: 3 },
            Self { ..self, big: 5 },
            Self { ..self, small: 0 },
            Self { ..self, big: 0 },
            {
                let big = min(self.big + self.small, 5);
                State { big, small: self.small - (big - self.big) }
            },
            {
                let small = min(self.big + self.small, 3);
                State { big: self.big - (small - self.small), small }
            },
        }
    }

    fn not_solved(self) -> Bool {
        self.big != 4
    }
}

model die_hard {
    init = State::init;
    next = State::next;
    invariants = [State::not_solved];
}
`,
  },
];

async function readJsonSafe<T>(
  res: Response,
): Promise<{ ok: boolean; status: number; data: T | null; rawText: string }> {
  const rawText = await res.text();
  try {
    return { ok: res.ok, status: res.status, data: JSON.parse(rawText) as T, rawText };
  } catch {
    return { ok: res.ok, status: res.status, data: null, rawText };
  }
}

const INSTANCE_TYPES: RunnerConfig["defaultInstanceType"][] = [
  "lite",
  "basic",
  "standard-1",
  "standard-2",
  "standard-3",
  "standard-4",
];

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
}

function formatAgo(ts: number): string {
  if (!ts) return "";
  const secs = Math.max(0, Math.round((Date.now() - ts) / 1000));
  if (secs < 60) return `${secs}s`;
  if (secs < 3600) return `${Math.round(secs / 60)}m`;
  if (secs < 86400) return `${Math.round(secs / 3600)}h`;
  return `${Math.round(secs / 86400)}d`;
}

function StatusIcon({ status }: { status: JobRecord["status"] }) {
  switch (status) {
    case "running":
      return <Loader size="sm" />;
    case "passed":
      return <CheckCircleIcon size={13} weight="fill" className="text-emerald-500 shrink-0" />;
    case "failed":
      return <XCircleIcon size={13} weight="fill" className="text-rose-500 shrink-0" />;
    case "error":
      return <WarningCircleIcon size={13} weight="fill" className="text-amber-500 shrink-0" />;
    case "cancelled":
      return <XCircleIcon size={13} className="text-[var(--spock-ink-3)] shrink-0" />;
  }
}

const SECTION_TITLE: Record<NavSection, string> = {
  findings: "Findings",
  campaigns: "Campaigns",
  jobs: "Jobs",
  run: "Playground",
  snapshots: "Snapshots",
  settings: "Settings",
};

const SECTION_PATH: Record<NavSection, string> = {
  findings: "/findings",
  campaigns: "/campaigns",
  jobs: "/jobs",
  run: "/playground",
  snapshots: "/snapshots",
  settings: "/settings",
};

function parseRoute(pathname: string): { tab: NavSection; itemId: string | null } {
  const segs = pathname.split("/").filter(Boolean);
  const head = (segs[0] ?? "").toLowerCase();
  const id = segs[1] ? decodeURIComponent(segs[1]) : null;
  switch (head) {
    case "campaigns":
      return { tab: "campaigns", itemId: id };
    case "jobs":
      return { tab: "jobs", itemId: id };
    case "playground":
    case "run":
      return { tab: "run", itemId: null };
    case "snapshots":
      return { tab: "snapshots", itemId: null };
    case "settings":
      return { tab: "settings", itemId: null };
    case "findings":
    default:
      return { tab: "findings", itemId: head === "findings" ? id : null };
  }
}

function buildRoutePath(tab: NavSection, itemId?: string | null): string {
  const base = SECTION_PATH[tab];
  if (itemId && (tab === "findings" || tab === "campaigns" || tab === "jobs")) {
    return `${base}/${encodeURIComponent(itemId)}`;
  }
  return base;
}

export function App() {
  const initialRoute = useMemo(
    () => parseRoute(typeof window !== "undefined" ? window.location.pathname : "/findings"),
    [],
  );
  const [tab, setTab] = useState<NavSection>(initialRoute.tab);
  const [selectedFindingId, setSelectedFindingId] = useState<string | null>(
    initialRoute.tab === "findings" ? initialRoute.itemId : null,
  );
  const [selectedCampaignId, setSelectedCampaignId] = useState<string | null>(
    initialRoute.tab === "campaigns" ? initialRoute.itemId : null,
  );
  const [campaigns, setCampaigns] = useState<CampaignRecord[]>([]);
  const [logsByCampaign, setLogsByCampaign] = useState<Record<string, CampaignLogEntry[]>>({});
  const [aiModels, setAiModels] = useState<AiModelOption[]>([]);
  const [campaignDefaults, setCampaignDefaults] = useState<CampaignDefaults | null>(null);
  const [defModel, setDefModel] = useState("@cf/deepseek-ai/deepseek-v4.1-flash-1017");
  const [defGateway, setDefGateway] = useState("default");
  const [defThinking, setDefThinking] = useState<ReasoningEffort>("medium");
  const [defTemp, setDefTemp] = useState("");
  const [defTopP, setDefTopP] = useState("");
  const [defMaxTokens, setDefMaxTokens] = useState("8192");
  const [defBudgetUsd, setDefBudgetUsd] = useState("2");
  const [defMaxTokensTotal, setDefMaxTokensTotal] = useState("500000");
  const [defDurationMin, setDefDurationMin] = useState("30");
  const [defMaxIter, setDefMaxIter] = useState("40");
  const [defMaxConcurrent, setDefMaxConcurrent] = useState("2");
  const [defSaving, setDefSaving] = useState(false);
  const [defNotice, setDefNotice] = useState<string | null>(null);
  const [sidebarOpen, setSidebarOpen] = useState(false);
  const [sidebarCollapsed, setSidebarCollapsed] = useState<boolean>(() => {
    if (typeof window === "undefined") return false;
    try {
      return window.localStorage.getItem("spock_sidebar_collapsed") === "1";
    } catch {
      return false;
    }
  });
  const toggleSidebarCollapsed = useCallback(() => {
    setSidebarCollapsed((prev) => {
      const next = !prev;
      try {
        window.localStorage.setItem("spock_sidebar_collapsed", next ? "1" : "0");
      } catch {
        // ignore storage errors
      }
      return next;
    });
  }, []);

  useEffect(() => {
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key !== "[" || ev.metaKey || ev.ctrlKey || ev.altKey) return;
      const target = ev.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable)
      ) {
        return;
      }
      ev.preventDefault();
      toggleSidebarCollapsed();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [toggleSidebarCollapsed]);
  const [mode, setMode] = useState<"dark" | "light">(() =>
    document.documentElement.dataset.mode === "dark" ? "dark" : "light",
  );
  const [overview, setOverview] = useState<OverviewResponse | null>(null);
  const [jobs, setJobs] = useState<JobRecord[]>([]);
  const [snapshots, setSnapshots] = useState<SnapshotRecord[]>([]);
  const [findings, setFindings] = useState<FindingRecord[]>([]);
  const [config, setConfig] = useState<RunnerConfig | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const [jobFilter, setJobFilter] = useState<"all" | "running" | "passed" | "failed">("all");
  const [selectedJobId, setSelectedJobId] = useState<string | null>(
    initialRoute.tab === "jobs" ? initialRoute.itemId : null,
  );

  const navigate = useCallback(
    (nextTab: NavSection, itemId?: string | null, replace = false) => {
      setTab(nextTab);
      if (nextTab === "findings" && itemId !== undefined) setSelectedFindingId(itemId);
      if (nextTab === "campaigns" && itemId !== undefined) setSelectedCampaignId(itemId);
      if (nextTab === "jobs" && itemId !== undefined) setSelectedJobId(itemId);
      const nextPath = buildRoutePath(
        nextTab,
        itemId !== undefined
          ? itemId
          : nextTab === "findings"
            ? selectedFindingId
            : nextTab === "campaigns"
              ? selectedCampaignId
              : nextTab === "jobs"
                ? selectedJobId
                : null,
      );
      if (typeof window !== "undefined" && window.location.pathname !== nextPath) {
        if (replace) {
          window.history.replaceState(null, "", nextPath);
        } else {
          window.history.pushState(null, "", nextPath);
        }
      }
    },
    [selectedFindingId, selectedCampaignId, selectedJobId],
  );

  useEffect(() => {
    if (typeof window === "undefined") return;
    if (window.location.pathname === "/") {
      window.history.replaceState(null, "", "/findings");
    }
    const onPop = () => {
      const r = parseRoute(window.location.pathname);
      setTab(r.tab);
      if (r.tab === "findings") setSelectedFindingId(r.itemId);
      if (r.tab === "campaigns") setSelectedCampaignId(r.itemId);
      if (r.tab === "jobs") setSelectedJobId(r.itemId);
    };
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
  }, []);

  useEffect(() => {
    document.title = `${SECTION_TITLE[tab]} · spock`;
  }, [tab]);
  const [logsByJob, setLogsByJob] = useState<Record<string, JobLogEntry[]>>({});
  const [cancellingJob, setCancellingJob] = useState(false);

  const [playSource, setPlaySource] = useState(SPEC_PRESETS[0].source);
  const [playFilename, setPlayFilename] = useState(SPEC_PRESETS[0].filename);
  const [playModel, setPlayModel] = useState("");
  const [playRunning, setPlayRunning] = useState(false);
  const [playError, setPlayError] = useState<string | null>(null);
  const [playNotice, setPlayNotice] = useState<string | null>(null);
  const wasm = useSpockWasm();
  const [validation, setValidation] = useState<WasmValidateReport | null>(null);
  const [validating, setValidating] = useState(false);
  const [lintReport, setLintReport] = useState<WasmLintReport | null>(null);
  const [linting, setLinting] = useState(false);
  const [localCheck, setLocalCheck] = useState<{ report: WasmCheckReport; ms: number } | null>(null);
  const [localChecking, setLocalChecking] = useState(false);
  const [formatting, setFormatting] = useState(false);

  const [cfgUnlimited, setCfgUnlimited] = useState(true);
  const [cfgMaxInstances, setCfgMaxInstances] = useState("32");
  const [cfgDefaultShards, setCfgDefaultShards] = useState("4");
  const [cfgInstanceType, setCfgInstanceType] =
    useState<RunnerConfig["defaultInstanceType"]>("standard-1");
  const [cfgTimeoutSec, setCfgTimeoutSec] = useState("300");
  const [cfgSaving, setCfgSaving] = useState(false);
  const [cfgNotice, setCfgNotice] = useState<string | null>(null);

  const syncConfigForm = useCallback((cfg: RunnerConfig) => {
    setConfig(cfg);
    setCfgUnlimited(cfg.maxInstances === null);
    if (cfg.maxInstances !== null) setCfgMaxInstances(String(cfg.maxInstances));
    setCfgDefaultShards(String(cfg.defaultShards));
    setCfgInstanceType(cfg.defaultInstanceType);
    setCfgTimeoutSec(String(Math.round(cfg.inactivityTimeoutMs / 1000)));
  }, []);

  const syncCampaignDefaultsForm = useCallback((d: CampaignDefaults) => {
    setCampaignDefaults(d);
    setDefModel(d.model);
    setDefGateway(d.gatewayId);
    setDefThinking(d.reasoningEffort);
    setDefTemp(d.temperature != null ? String(d.temperature) : "");
    setDefTopP(d.topP != null ? String(d.topP) : "");
    setDefMaxTokens(String(d.maxTokens));
    setDefBudgetUsd(d.budgetUsd != null ? String(d.budgetUsd) : "");
    setDefMaxTokensTotal(d.maxTokensTotal != null ? String(d.maxTokensTotal) : "");
    setDefDurationMin(String(Math.max(1, Math.round(d.durationMs / 60_000))));
    setDefMaxIter(String(d.maxIterations));
    setDefMaxConcurrent(String(d.maxConcurrentCampaigns ?? 2));
  }, []);

  const loadOverview = useCallback(async () => {
    try {
      setError(null);
      const res = await fetch("/api/overview");
      if (!res.ok) {
        const body = await res.text();
        throw new Error(`HTTP ${res.status}: ${body.slice(0, 200)}`);
      }
      const data = (await res.json()) as OverviewResponse;
      setOverview(data);
      const merged = [
        ...data.active_jobs,
        ...data.recent_jobs.filter((r) => !data.active_jobs.some((a) => a.id === r.id)),
      ];
      setJobs(merged);
      setSnapshots(data.snapshots ?? []);
      setFindings(data.findings ?? []);
      setCampaigns(data.campaigns ?? []);
      syncConfigForm(data.config);
      if (data.campaign_defaults) syncCampaignDefaultsForm(data.campaign_defaults);
      setSelectedJobId((prev) => prev ?? merged[0]?.id ?? null);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  }, [syncConfigForm, syncCampaignDefaultsForm]);

  useEffect(() => {
    void loadOverview();
    fetch("/api/models")
      .then((r) => (r.ok ? (r.json() as Promise<{ models?: AiModelOption[] }>) : null))
      .then((data) => {
        if (data?.models) setAiModels(data.models);
      })
      .catch(() => undefined);
  }, [loadOverview]);

  useEffect(() => {
    if (!selectedJobId) return;
    let cancelled = false;
    fetch(`/api/jobs/${encodeURIComponent(selectedJobId)}`)
      .then((r) => (r.ok ? (r.json() as Promise<{ job: JobRecord; logs: JobLogEntry[] }>) : null))
      .then((data) => {
        if (cancelled || !data) return;
        setLogsByJob((prev) => ({ ...prev, [selectedJobId]: data.logs }));
        setJobs((prev) => prev.map((j) => (j.id === data.job.id ? data.job : j)));
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [selectedJobId]);

  const handleEvent = useCallback(
    (event: CloudEvent) => {
      if (event.type === "job:created") {
        setJobs((prev) => [event.job, ...prev.filter((j) => j.id !== event.job.id)]);
        setSelectedJobId((prev) => prev ?? event.job.id);
      } else if (event.type === "job:updated" || event.type === "job:finished") {
        setJobs((prev) => {
          const exists = prev.some((j) => j.id === event.job.id);
          return exists
            ? prev.map((j) => (j.id === event.job.id ? event.job : j))
            : [event.job, ...prev];
        });
      } else if (event.type === "job:log") {
        setLogsByJob((prev) => {
          const list = prev[event.jobId] ?? [];
          if (list.some((e) => e.seq === event.entry.seq)) return prev;
          return { ...prev, [event.jobId]: [...list, event.entry] };
        });
      } else if (event.type === "config:updated") {
        syncConfigForm(event.config);
      } else if (event.type === "campaign_defaults:updated") {
        syncCampaignDefaultsForm(event.defaults);
      } else if (event.type === "snapshot:created") {
        setSnapshots((prev) => [
          event.snapshot,
          ...prev.filter((s) => s.id !== event.snapshot.id),
        ]);
      } else if (event.type === "campaign:created") {
        setCampaigns((prev) => [
          event.campaign,
          ...prev.filter((c) => c.id !== event.campaign.id),
        ]);
      } else if (event.type === "campaign:updated") {
        setCampaigns((prev) => {
          const exists = prev.some((c) => c.id === event.campaign.id);
          return exists
            ? prev.map((c) => (c.id === event.campaign.id ? event.campaign : c))
            : [event.campaign, ...prev];
        });
      } else if (event.type === "campaign:log") {
        setLogsByCampaign((prev) => {
          const list = prev[event.campaignId] ?? [];
          if (list.some((e) => e.seq === event.entry.seq)) return prev;
          return { ...prev, [event.campaignId]: [...list, event.entry] };
        });
      } else if (event.type === "finding:created") {
        setFindings((prev) => [event.finding, ...prev.filter((f) => f.id !== event.finding.id)]);
      } else if (event.type === "finding:updated") {
        setFindings((prev) => {
          const exists = prev.some((f) => f.id === event.finding.id);
          return exists
            ? prev.map((f) => (f.id === event.finding.id ? event.finding : f))
            : [event.finding, ...prev];
        });
      }
    },
    [syncConfigForm, syncCampaignDefaultsForm],
  );

  const wsStatus = useCloudSocket(handleEvent);
  const selectedLogs = selectedJobId ? (logsByJob[selectedJobId] ?? []) : [];

  const toggleMode = () => {
    const next = mode === "dark" ? "light" : "dark";
    setMode(next);
    document.documentElement.dataset.mode = next;
    document.documentElement.style.colorScheme = next;
    try {
      localStorage.setItem("spock_cloud_mode", next);
    } catch {
      // ignore
    }
  };

  const runningCount = useMemo(() => jobs.filter((j) => j.status === "running").length, [jobs]);
  const failedCount = useMemo(
    () => jobs.filter((j) => j.status === "failed" || j.status === "error").length,
    [jobs],
  );
  const verifiedFindingsCount = useMemo(
    () => findings.filter((f) => f.status === "verified" || f.status === "review").length,
    [findings],
  );
  const filteredJobs = useMemo(() => {
    if (jobFilter === "running") return jobs.filter((j) => j.status === "running");
    if (jobFilter === "passed") return jobs.filter((j) => j.status === "passed");
    if (jobFilter === "failed")
      return jobs.filter((j) => j.status === "failed" || j.status === "error");
    return jobs;
  }, [jobs, jobFilter]);

  const selectedJob = useMemo(
    () => jobs.find((j) => j.id === selectedJobId) ?? null,
    [jobs, selectedJobId],
  );

  useEffect(() => {
    if (wasm.status !== "ready") return;
    if (!playSource.trim()) {
      setValidation(null);
      return;
    }
    let cancelled = false;
    const timer = window.setTimeout(() => {
      setValidating(true);
      void wasm
        .validate(playSource, {
          path: playFilename || "spec.spock",
          ...(playModel ? { model: playModel } : {}),
        })
        .then(({ result }) => {
          if (cancelled) return;
          setValidation(result);
          if (result.models.length > 0 && playModel && !result.models.includes(playModel)) {
            setPlayModel(result.models[0]);
          }
        })
        .catch(() => {})
        .finally(() => {
          if (!cancelled) setValidating(false);
        });
    }, 250);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [wasm.status, wasm.validate, playSource, playFilename, playModel]);

  async function formatInBrowser() {
    setFormatting(true);
    setPlayError(null);
    setPlayNotice(null);
    try {
      const { result, ms } = await wasm.format(playSource);
      setPlaySource(result);
      setPlayNotice(`Formatted (${ms.toFixed(1)}ms)`);
    } catch (err) {
      setPlayError(err instanceof Error ? err.message : String(err));
    } finally {
      setFormatting(false);
    }
  }

  async function lintInBrowser() {
    setLinting(true);
    setPlayError(null);
    setPlayNotice(null);
    try {
      const { result, ms } = await wasm.lint(playSource, {
        path: playFilename || "spec.spock",
        ...(playModel ? { model: playModel } : {}),
        noSearch: false,
        maxDistinct: 50_000,
      });
      setLintReport(result);
      setPlayNotice(
        result.ok
          ? `${result.lints.length} lint finding${result.lints.length === 1 ? "" : "s"} (${ms.toFixed(0)}ms)`
          : "Fix diagnostics before linting.",
      );
    } catch (err) {
      setPlayError(err instanceof Error ? err.message : String(err));
    } finally {
      setLinting(false);
    }
  }

  async function checkInBrowser() {
    setLocalChecking(true);
    setPlayError(null);
    setPlayNotice(null);
    try {
      const { result, ms } = await wasm.check(playSource, {
        path: playFilename || "spec.spock",
        ...(playModel ? { model: playModel } : {}),
        maxDistinct: 250_000,
      });
      setLocalCheck({ report: result, ms });
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (msg !== "cancelled") setPlayError(msg);
    } finally {
      setLocalChecking(false);
    }
  }

  async function runPlayground(kind: "check" | "prove") {
    setPlayRunning(true);
    setPlayError(null);
    setPlayNotice(null);
    try {
      if (wasm.status === "ready") {
        const { result: checkVal } = await wasm.validate(playSource, {
          path: playFilename || "spec.spock",
          ...(playModel ? { model: playModel } : {}),
        });
        setValidation(checkVal);
        if (!checkVal.ok) {
          const first = checkVal.diagnostics[0];
          throw new Error(
            first ? `${first.path}:${first.line}:${first.column}: ${first.message}` : "Spec has errors.",
          );
        }
      }

      const res = await fetch("/api/run", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          kind,
          source: playSource,
          filename: playFilename,
          ...(playModel ? { model: playModel } : {}),
          symbolic: false,
        }),
      });
      const parsed = await readJsonSafe<{ job_id?: string; error?: string }>(res);
      if (!parsed.ok) {
        throw new Error(
          parsed.data?.error ??
            (parsed.rawText.trim()
              ? `HTTP ${parsed.status}: ${parsed.rawText.slice(0, 300)}`
              : `HTTP ${parsed.status}`),
        );
      }
      if (parsed.data?.job_id) {
        navigate("jobs", parsed.data.job_id);
      }
    } catch (err) {
      setPlayError(err instanceof Error ? err.message : String(err));
    } finally {
      setPlayRunning(false);
    }
  }

  async function cancelSelectedJob() {
    if (!selectedJob || selectedJob.status !== "running") return;
    setCancellingJob(true);
    try {
      await fetch(`/api/jobs/${encodeURIComponent(selectedJob.id)}/cancel`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ reason: "cancelled" }),
      });
    } finally {
      setCancellingJob(false);
    }
  }

  async function saveConfig(ev: React.FormEvent) {
    ev.preventDefault();
    setCfgSaving(true);
    setCfgNotice(null);
    try {
      const payload = {
        maxInstances: cfgUnlimited ? null : Math.max(1, Math.floor(Number(cfgMaxInstances) || 1)),
        defaultShards: Math.max(1, Math.floor(Number(cfgDefaultShards) || 4)),
        defaultInstanceType: cfgInstanceType,
        inactivityTimeoutMs: Math.max(5, Math.floor(Number(cfgTimeoutSec) || 300)) * 1000,
      };
      const res = await fetch("/api/config", {
        method: "PUT",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(payload),
      });
      const parsed = await readJsonSafe<{ config?: RunnerConfig; error?: string }>(res);
      if (!parsed.ok) {
        throw new Error(parsed.data?.error ?? `HTTP ${parsed.status}`);
      }
      if (parsed.data?.config) syncConfigForm(parsed.data.config);
      setCfgNotice("Saved.");
    } catch (err) {
      setCfgNotice(err instanceof Error ? err.message : String(err));
    } finally {
      setCfgSaving(false);
    }
  }

  async function saveCampaignDefaults(ev: React.FormEvent) {
    ev.preventDefault();
    setDefSaving(true);
    setDefNotice(null);
    try {
      const budgetVal = defBudgetUsd.trim() === "" ? null : Number(defBudgetUsd);
      const tokenVal = defMaxTokensTotal.trim() === "" ? null : Math.floor(Number(defMaxTokensTotal));
      if (budgetVal === null && tokenVal === null) {
        throw new Error("Set at least a Spend cap ($) or a Token cap.");
      }
      const tempVal = defTemp.trim() === "" ? null : Number(defTemp);
      const topPVal = defTopP.trim() === "" ? null : Number(defTopP);
      const payload = {
        model: defModel.trim(),
        gatewayId: defGateway.trim() || "default",
        reasoningEffort: defThinking,
        temperature: tempVal !== null && Number.isFinite(tempVal) ? tempVal : null,
        topP: topPVal !== null && Number.isFinite(topPVal) ? topPVal : null,
        maxTokens: Math.max(256, Math.floor(Number(defMaxTokens) || 8192)),
        budgetUsd: budgetVal !== null && Number.isFinite(budgetVal) ? budgetVal : null,
        maxTokensTotal: tokenVal !== null && Number.isFinite(tokenVal) ? tokenVal : null,
        durationMs: Math.max(1, Math.floor(Number(defDurationMin) || 30)) * 60_000,
        maxIterations: Math.max(1, Math.floor(Number(defMaxIter) || 40)),
        maxConcurrentCampaigns: Math.min(20, Math.max(1, Math.floor(Number(defMaxConcurrent) || 2))),
      };
      const res = await fetch("/api/campaign-defaults", {
        method: "PUT",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(payload),
      });
      const parsed = await readJsonSafe<{ defaults?: CampaignDefaults; error?: string }>(res);
      if (!parsed.ok) {
        throw new Error(parsed.data?.error ?? `HTTP ${parsed.status}`);
      }
      if (parsed.data?.defaults) syncCampaignDefaultsForm(parsed.data.defaults);
      setDefNotice("Saved.");
    } catch (err) {
      setDefNotice(err instanceof Error ? err.message : String(err));
    } finally {
      setDefSaving(false);
    }
  }

  const origin = typeof window !== "undefined" ? window.location.origin : "";
  const selectNav = (next: NavSection) => {
    navigate(next);
    setSidebarOpen(false);
  };

  const handleNavClick = (ev: React.MouseEvent, next: NavSection) => {
    if (ev.metaKey || ev.ctrlKey || ev.shiftKey || ev.altKey) return;
    ev.preventDefault();
    selectNav(next);
  };

  const navItemClass = (active: boolean, collapsed: boolean) =>
    `w-full flex items-center ${
      collapsed ? "justify-center px-0" : "justify-between px-2.5"
    } gap-2 py-1.5 rounded-md text-xs font-medium transition-colors ${
      active
        ? "bg-[var(--spock-surface)] text-[var(--spock-ink)] font-semibold shadow-[0_1px_2px_rgba(0,0,0,0.04)] border border-[var(--spock-hair)]"
        : "border border-transparent text-[var(--spock-ink-2)] hover:bg-[var(--spock-sidebar-hover)] hover:text-[var(--spock-ink)]"
    }`;

  const renderSidebar = (collapsed: boolean) => (
    <div className="flex flex-col h-full bg-[var(--spock-sidebar)] border-r border-[var(--spock-hair)] select-none">
      {/* Exact spock.leostera.dev wordmark */}
      <div
        className={`h-11 ${
          collapsed ? "px-2 justify-center" : "px-3 justify-between"
        } flex items-center border-b border-[var(--spock-hair)] shrink-0`}
      >
        <button
          type="button"
          onClick={() => (collapsed ? toggleSidebarCollapsed() : selectNav("findings"))}
          title={collapsed ? "Expand sidebar ([)" : "Spock"}
          className="spock-wordmark hover:opacity-85 transition-opacity"
        >
          <SpockMark mode={mode} size={28} />
          {!collapsed && <span>spock</span>}
        </button>

        {!collapsed && (
          <div className="flex items-center gap-1">
            <span
              title={wsStatus === "connected" ? "Live" : wsStatus}
              className={`size-2 rounded-full mr-0.5 ${
                wsStatus === "connected" ? "bg-emerald-500" : "bg-amber-500"
              }`}
            />
            <button
              type="button"
              onClick={toggleSidebarCollapsed}
              title="Collapse sidebar ([)"
              aria-label="Collapse sidebar"
              className="hidden lg:inline-flex p-1 rounded text-[var(--spock-ink-2)] hover:bg-[var(--spock-sidebar-hover)] hover:text-[var(--spock-ink)]"
            >
              <SidebarSimpleIcon size={15} />
            </button>
            <button
              type="button"
              onClick={() => setSidebarOpen(false)}
              aria-label="Close sidebar"
              className="lg:hidden p-1 rounded text-[var(--spock-ink-2)] hover:bg-[var(--spock-sidebar-hover)]"
            >
              <XIcon size={15} />
            </button>
          </div>
        )}
      </div>

      {/* Dense Navigation (real hrefs + pushState routing) */}
      <nav className={`flex-1 overflow-y-auto ${collapsed ? "px-1.5" : "px-2"} py-2.5 space-y-0.5`}>
        <a
          href="/findings"
          title="Findings"
          onClick={(e) => handleNavClick(e, "findings")}
          className={navItemClass(tab === "findings", collapsed)}
        >
          <span className="flex items-center gap-2 min-w-0">
            <BugIcon size={15} weight={tab === "findings" ? "fill" : "regular"} />
            {!collapsed && <span className="truncate">Findings</span>}
          </span>
        </a>

        <a
          href="/campaigns"
          title="Campaigns"
          onClick={(e) => handleNavClick(e, "campaigns")}
          className={navItemClass(tab === "campaigns", collapsed)}
        >
          <span className="flex items-center gap-2 min-w-0">
            <RobotIcon size={15} weight={tab === "campaigns" ? "fill" : "regular"} />
            {!collapsed && <span className="truncate">Campaigns</span>}
          </span>
        </a>

        <a
          href="/jobs"
          title="Jobs"
          onClick={(e) => handleNavClick(e, "jobs")}
          className={navItemClass(tab === "jobs", collapsed)}
        >
          <span className="flex items-center gap-2 min-w-0">
            <TerminalWindowIcon size={15} weight={tab === "jobs" ? "fill" : "regular"} />
            {!collapsed && <span className="truncate">Jobs</span>}
          </span>
        </a>

        <a
          href="/playground"
          title="Playground"
          onClick={(e) => handleNavClick(e, "run")}
          className={navItemClass(tab === "run", collapsed)}
        >
          <span className="flex items-center gap-2 min-w-0">
            <CodeIcon size={15} weight={tab === "run" ? "fill" : "regular"} />
            {!collapsed && <span className="truncate">Playground</span>}
          </span>
        </a>

        <a
          href="/snapshots"
          title="Snapshots"
          onClick={(e) => handleNavClick(e, "snapshots")}
          className={navItemClass(tab === "snapshots", collapsed)}
        >
          <span className="flex items-center gap-2 min-w-0">
            <HardDrivesIcon size={15} weight={tab === "snapshots" ? "fill" : "regular"} />
            {!collapsed && <span className="truncate">Snapshots</span>}
          </span>
        </a>

        <a
          href="/settings"
          title="Settings"
          onClick={(e) => handleNavClick(e, "settings")}
          className={navItemClass(tab === "settings", collapsed)}
        >
          <span className="flex items-center gap-2 min-w-0">
            <SlidersHorizontalIcon size={15} weight={tab === "settings" ? "fill" : "regular"} />
            {!collapsed && <span className="truncate">Settings</span>}
          </span>
        </a>
      </nav>

      {/* Compact Metrics (expanded only) */}
      {!collapsed && (
        <div className="px-3 py-2 border-t border-[var(--spock-hair)] space-y-1 text-[11px] font-mono shrink-0">
          <div className="flex items-center justify-between text-[var(--spock-ink-3)]">
            <span>Runners</span>
            <span className="text-[var(--spock-ink)]">
              {config ? `${config.maxInstances === null ? "∞" : config.maxInstances} · ${config.defaultInstanceType}` : "—"}
            </span>
          </div>
          <div className="flex items-center justify-between text-[var(--spock-ink-3)]">
            <span>Active</span>
            <span className="text-[var(--spock-ink)]">{loading ? "—" : runningCount}</span>
          </div>
          <div className="flex items-center justify-between text-[var(--spock-ink-3)]">
            <span>Cache</span>
            <span className="text-[var(--spock-ink)]">
              {overview?.storage.artifacts
                ? `${overview.storage.artifacts.rows} · ${formatBytes(overview.storage.artifacts.liveBytes)}`
                : "—"}
            </span>
          </div>
        </div>
      )}

      {/* Compact User + Controls */}
      <div
        className={`${
          collapsed ? "px-1.5 py-2 flex-col items-center gap-1" : "px-2.5 py-2 items-center justify-between gap-1.5"
        } border-t border-[var(--spock-hair)] flex shrink-0`}
      >
        {!collapsed ? (
          <span className="text-[11px] font-mono text-[var(--spock-ink-2)] truncate">
            {overview?.user ?? "spock"}
          </span>
        ) : (
          <button
            type="button"
            onClick={toggleSidebarCollapsed}
            title="Expand sidebar ([)"
            aria-label="Expand sidebar"
            className="size-7 rounded flex items-center justify-center text-[var(--spock-ink-2)] hover:bg-[var(--spock-sidebar-hover)] hover:text-[var(--spock-ink)]"
          >
            <SidebarSimpleIcon size={15} />
          </button>
        )}
        <div className={`flex ${collapsed ? "flex-col" : ""} items-center gap-0.5 shrink-0`}>
          <RefreshButton onClick={() => void loadOverview()} aria-label="Refresh" />
          <button
            type="button"
            onClick={toggleMode}
            aria-label="Toggle color mode"
            title={mode === "dark" ? "Switch to light mode" : "Switch to dark mode"}
            className="size-7 rounded flex items-center justify-center text-[var(--spock-ink-2)] hover:bg-[var(--spock-sidebar-hover)] hover:text-[var(--spock-ink)]"
          >
            {mode === "dark" ? <SunIcon size={14} /> : <MoonIcon size={14} />}
          </button>
        </div>
      </div>
    </div>
  );

  return (
    <div className="h-screen w-screen overflow-hidden flex bg-[var(--spock-paper)] text-[var(--spock-ink)]">
      <aside
        className={`hidden lg:block shrink-0 h-full transition-[width] duration-150 ease-out ${
          sidebarCollapsed ? "w-[52px]" : "w-[212px]"
        }`}
      >
        {renderSidebar(sidebarCollapsed)}
      </aside>

      {sidebarOpen && (
        <div className="fixed inset-0 z-40 lg:hidden flex">
          <div className="w-[228px] max-w-[80vw] h-full shadow-2xl">{renderSidebar(false)}</div>
          <button
            type="button"
            aria-label="Close navigation"
            onClick={() => setSidebarOpen(false)}
            className="flex-1 bg-black/45"
          />
        </div>
      )}

      <div className="flex-1 min-w-0 h-full flex flex-col overflow-hidden">
        {/* Compact 44px Contextual Bar */}
        <header className="h-11 px-3 sm:px-4 border-b border-[var(--spock-hair)] bg-[var(--spock-surface)] flex items-center justify-between gap-3 shrink-0">
          <div className="flex items-center gap-2.5 min-w-0">
            <button
              type="button"
              onClick={() => setSidebarOpen(true)}
              aria-label="Open navigation"
              className="lg:hidden p-1 -ml-1 rounded text-[var(--spock-ink-2)] hover:bg-[var(--spock-sidebar)]"
            >
              <ListIcon size={17} />
            </button>
            <h1 className="font-display font-bold text-sm tracking-tight truncate">
              {SECTION_TITLE[tab]}
            </h1>
            {tab === "findings" && (
              <span className="text-[11px] font-mono text-[var(--spock-ink-3)]">
                {findings.length} total · {verifiedFindingsCount} verified
              </span>
            )}
            {tab === "campaigns" && (
              <span className="text-[11px] font-mono text-[var(--spock-ink-3)]">
                {campaigns.filter((c) => c.status === "running").length} running · {campaigns.length} total
              </span>
            )}
            {tab === "jobs" && (
              <span className="text-[11px] font-mono text-[var(--spock-ink-3)]">
                {runningCount} running · {failedCount} failed · {jobs.length} total
              </span>
            )}
            {tab === "snapshots" && (
              <span className="text-[11px] font-mono text-[var(--spock-ink-3)]">
                {snapshots.length} stored
              </span>
            )}
          </div>

          <div className="flex items-center gap-1.5 shrink-0">
            {tab === "jobs" && (
              <Button
                size="sm"
                variant="primary"
                icon={<PlayIcon size={12} weight="fill" />}
                onClick={() => navigate("run")}
              >
                Run
              </Button>
            )}

            {tab === "run" && (
              <>
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={wasm.status !== "ready" || formatting}
                  icon={<CodeIcon size={13} />}
                  onClick={() => void formatInBrowser()}
                >
                  Format
                </Button>
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={wasm.status !== "ready" || linting}
                  icon={<MagicWandIcon size={13} />}
                  onClick={() => void lintInBrowser()}
                >
                  Lint
                </Button>
                {localChecking ? (
                  <Button variant="secondary" size="sm" onClick={() => wasm.cancel()}>
                    Cancel
                  </Button>
                ) : (
                  <Button
                    variant="secondary"
                    size="sm"
                    disabled={wasm.status !== "ready" || (validation !== null && !validation.ok)}
                    icon={<LightningIcon size={13} weight="fill" />}
                    onClick={() => void checkInBrowser()}
                  >
                    Check
                  </Button>
                )}
                <Button
                  variant="primary"
                  size="sm"
                  disabled={playRunning || (validation !== null && !validation.ok)}
                  icon={<PlayIcon size={13} weight="fill" />}
                  onClick={() => void runPlayground("check")}
                >
                  Cloud Check
                </Button>
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={playRunning || (validation !== null && !validation.ok)}
                  icon={<ShieldCheckIcon size={13} />}
                  onClick={() => void runPlayground("prove")}
                >
                  Prove
                </Button>
              </>
            )}
          </div>
        </header>

        {error && (
          <div className="px-4 py-2 bg-[var(--spock-paper)] border-b border-[var(--spock-hair)] shrink-0">
            <Banner icon={<WarningCircleIcon size={16} />} title="API Error" description={error} />
          </div>
        )}

        {/* FINDINGS */}
        {tab === "findings" && (
          <FindingsTab
            findings={findings}
            selectedId={selectedFindingId}
            onSelectId={(id) => navigate("findings", id)}
            onFindingUpdated={(updated) =>
              setFindings((prev) =>
                prev.some((f) => f.id === updated.id)
                  ? prev.map((f) => (f.id === updated.id ? updated : f))
                  : [updated, ...prev],
              )
            }
          />
        )}

        {/* CAMPAIGNS */}
        {tab === "campaigns" && (
          <CampaignsTab
            campaigns={campaigns}
            findings={findings}
            models={aiModels}
            campaignDefaults={campaignDefaults}
            logsByCampaign={logsByCampaign}
            selectedId={selectedCampaignId}
            onSelectId={(id) => navigate("campaigns", id)}
            onCampaignUpdated={(updated) =>
              setCampaigns((prev) =>
                prev.some((c) => c.id === updated.id)
                  ? prev.map((c) => (c.id === updated.id ? updated : c))
                  : [updated, ...prev],
              )
            }
            onOpenFinding={(findingId) => navigate("findings", findingId)}
          />
        )}

        {/* JOBS */}
        {tab === "jobs" && (
          <div className="flex-1 min-h-0 flex flex-col lg:flex-row overflow-hidden">
            <div className="w-full lg:w-[320px] xl:w-[350px] shrink-0 border-b lg:border-b-0 lg:border-r border-[var(--spock-hair)] bg-[var(--spock-surface)] flex flex-col min-h-0 max-h-[38vh] lg:max-h-none">
              <div className="px-2.5 py-2 border-b border-[var(--spock-hair)] flex items-center gap-1 shrink-0">
                {(["all", "running", "passed", "failed"] as const).map((f) => (
                  <button
                    key={f}
                    type="button"
                    onClick={() => setJobFilter(f)}
                    className={`px-2 py-0.5 rounded text-[11px] font-mono transition-colors ${
                      jobFilter === f
                        ? "bg-[var(--spock-paper)] text-[var(--spock-ink)] font-semibold border border-[var(--spock-hair)]"
                        : "text-[var(--spock-ink-2)] hover:text-[var(--spock-ink)] border border-transparent"
                    }`}
                  >
                    {f}
                  </button>
                ))}
              </div>
              {filteredJobs.length === 0 ? (
                <div className="p-4">
                  <Empty
                    size="sm"
                    icon={<TerminalWindowIcon size={22} />}
                    title="No jobs"
                    commandLine={`spock cloud connect ${origin} --default`}
                  />
                </div>
              ) : (
                <div className="flex-1 min-h-0 overflow-y-auto divide-y divide-[var(--spock-hair)]">
                  {filteredJobs.map((job) => {
                    const selected = job.id === selectedJobId;
                    return (
                      <button
                        key={job.id}
                        type="button"
                        onClick={() => navigate("jobs", job.id)}
                        className={`w-full text-left px-3 py-2 transition-colors border-l-2 ${
                          selected
                            ? "bg-[var(--spock-row-selected)] border-l-[var(--spock-teal)]"
                            : "bg-[var(--spock-surface)] border-l-transparent hover:bg-[var(--spock-paper)]"
                        }`}
                      >
                        <div className="flex items-center justify-between gap-2">
                          <div className="flex items-center gap-1.5 min-w-0">
                            <StatusIcon status={job.status} />
                            <span className="font-mono text-[10px] font-bold uppercase tracking-wide text-[var(--spock-ink)] shrink-0">
                              {job.kind}
                            </span>
                            <span className="font-mono text-xs font-medium text-[var(--spock-ink)] truncate">
                              {job.spec}
                              {job.testName ? `::${job.testName}` : ""}
                            </span>
                          </div>
                          <span className="text-[10px] font-mono text-[var(--spock-ink-3)] shrink-0">
                            {formatAgo(job.startedAt)}
                          </span>
                        </div>
                        <div className="text-[10px] font-mono text-[var(--spock-ink-3)] truncate mt-0.5 pl-5">
                          {job.executionTier === "tier1-dynamic" && (
                            <span className="text-[var(--spock-teal)] font-semibold">T1 · </span>
                          )}
                          {job.executionTier === "tier2-promoted" && (
                            <span className="text-amber-600 dark:text-amber-400 font-semibold">
                              T1→T2 ·{" "}
                            </span>
                          )}
                          {job.shardsCompleted}/{job.shardsRequested} shards
                          {job.wallMs != null ? ` · ${job.wallMs}ms` : ""}
                          {job.user ? ` · ${job.user.split("@")[0]}` : ""}
                          {job.summary ? ` · ${job.summary}` : ""}
                        </div>
                      </button>
                    );
                  })}
                </div>
              )}
            </div>

            <JobDetail
              job={selectedJob}
              logs={selectedLogs}
              cancelling={cancellingJob}
              onCancel={() => void cancelSelectedJob()}
            />
          </div>
        )}

        {/* PLAYGROUND — Full-bleed split editor & diagnostics */}
        {tab === "run" && (
          <div className="flex-1 min-h-0 flex flex-col overflow-hidden">
            {/* Compact Preset & File Strip */}
            <div className="px-3 py-1.5 border-b border-[var(--spock-hair)] bg-[var(--spock-surface)] flex flex-wrap items-center justify-between gap-2 shrink-0 text-xs font-mono">
              <div className="flex flex-wrap items-center gap-1">
                {SPEC_PRESETS.map((preset) => (
                  <button
                    key={preset.id}
                    type="button"
                    onClick={() => {
                      setPlaySource(preset.source);
                      setPlayFilename(preset.filename);
                      setPlayModel("");
                      setLocalCheck(null);
                      setLintReport(null);
                      setPlayError(null);
                      setPlayNotice(null);
                    }}
                    className={`px-2 py-0.5 rounded border text-[11px] transition-colors ${
                      playFilename === preset.filename
                        ? "border-[var(--spock-teal)] bg-[var(--spock-surface)] text-[var(--spock-teal)] font-semibold"
                        : "border-[var(--spock-hair)] bg-[var(--spock-paper)] text-[var(--spock-ink-2)] hover:text-[var(--spock-ink)]"
                    }`}
                  >
                    {preset.label}
                  </button>
                ))}
                <input
                  value={playFilename}
                  onChange={(e) => setPlayFilename(e.target.value)}
                  className="ml-1 h-6 w-40 rounded border border-[var(--spock-hair)] bg-[var(--spock-paper)] px-2 text-[11px] text-[var(--spock-ink)] focus:outline-none focus:ring-1 focus:ring-[var(--spock-teal)]"
                />
                {validation && validation.models.length > 0 && (
                  <select
                    value={playModel}
                    onChange={(e) => setPlayModel(e.target.value)}
                    className="h-6 rounded border border-[var(--spock-hair)] bg-[var(--spock-paper)] px-1.5 text-[11px] text-[var(--spock-ink)]"
                  >
                    <option value="">all models</option>
                    {validation.models.map((m) => (
                      <option key={m} value={m}>
                        {m}
                      </option>
                    ))}
                  </select>
                )}
              </div>

              <div className="flex items-center gap-2 text-[11px]">
                {playNotice && <span className="text-[var(--spock-teal)]">{playNotice}</span>}
                {validation && (
                  <Badge variant={validation.ok ? "success" : "error"}>
                    {validating
                      ? "…"
                      : validation.ok
                        ? "ok"
                        : `${validation.diagnostics.length} err`}
                  </Badge>
                )}
              </div>
            </div>

            {playError && (
              <div className="px-3 py-1.5 border-b border-[var(--spock-hair)] bg-[var(--spock-paper)] shrink-0">
                <Banner variant="error">{playError}</Banner>
              </div>
            )}

            <div className="flex-1 min-h-0 flex flex-col lg:flex-row overflow-hidden">
              <SpockEditor
                value={playSource}
                onChange={setPlaySource}
                diagnostics={validation?.diagnostics ?? []}
              />

              <div className="w-full lg:w-[360px] xl:w-[400px] shrink-0 overflow-y-auto p-3 space-y-2.5 bg-[var(--spock-paper)]">
                {validation && validation.diagnostics.length > 0 && (
                  <div className="rounded-lg border border-rose-500/30 bg-rose-500/5 p-2.5 space-y-1.5">
                    <div className="text-[11px] font-mono font-semibold text-rose-500">
                      Diagnostics ({validation.diagnostics.length})
                    </div>
                    {validation.diagnostics.map((d, idx) => (
                      <div key={idx} className="text-[11px] font-mono">
                        <span className="text-[var(--spock-ink-3)]">
                          {d.line}:{d.column}
                        </span>{" "}
                        <span className="text-[var(--spock-ink)]">{d.message}</span>
                      </div>
                    ))}
                  </div>
                )}

                {localCheck && (
                  <div className="rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] p-2.5 space-y-1.5">
                    <div className="flex items-center justify-between text-[11px] font-mono">
                      <span className="text-[var(--spock-ink)] font-semibold">
                        Check · {localCheck.ms.toFixed(0)}ms
                      </span>
                      <Badge
                        variant={
                          localCheck.report.ok || localCheck.report.verdict === "ok"
                            ? "success"
                            : "error"
                        }
                      >
                        {String(localCheck.report.verdict ?? (localCheck.report.ok ? "ok" : "failed"))}
                      </Badge>
                    </div>
                    <div className="text-[11px] font-mono text-[var(--spock-ink-3)]">
                      {(localCheck.report.distinct ?? localCheck.report.states ?? 0).toLocaleString()} states · depth{" "}
                      {localCheck.report.depth ?? 0}
                    </div>
                    {localCheck.report.text && (
                      <pre className="p-2 rounded bg-[var(--spock-paper)] border border-[var(--spock-hair)] text-[11px] font-mono overflow-x-auto max-h-72 text-[var(--spock-ink)] whitespace-pre-wrap leading-[1.45]">
                        {localCheck.report.text}
                      </pre>
                    )}
                  </div>
                )}

                {lintReport && (
                  <div className="rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-surface)] p-2.5 space-y-1.5">
                    <div className="text-[11px] font-mono font-semibold text-[var(--spock-ink)]">
                      Lint ({lintReport.lints.length})
                    </div>
                    {lintReport.lints.length === 0 ? (
                      <div className="text-[11px] font-mono text-[var(--spock-ink-3)]">Clean.</div>
                    ) : (
                      lintReport.lints.map((f, i) => (
                        <div
                          key={i}
                          className="text-[11px] border-t border-[var(--spock-hair)] pt-1.5 space-y-0.5"
                        >
                          <div className="flex items-center gap-1.5 font-mono">
                            <span className="font-semibold text-[var(--spock-teal)]">{f.code}</span>
                            <span className="text-[var(--spock-ink-3)]">{f.class}</span>
                          </div>
                          <p className="text-[var(--spock-ink)]">{f.message}</p>
                          {f.fix && (
                            <p className="font-mono text-[10px] text-[var(--spock-ink-3)]">{f.fix}</p>
                          )}
                        </div>
                      ))
                    )}
                  </div>
                )}

                {!localCheck && !lintReport && (!validation || validation.diagnostics.length === 0) && (
                  <div className="text-[11px] font-mono text-[var(--spock-ink-3)] p-1">
                    {playSource.split("\n").length} lines ·{" "}
                    {wasm.status === "ready" ? "ready" : wasm.status}
                  </div>
                )}
              </div>
            </div>
          </div>
        )}

        {/* SNAPSHOTS — Full-bleed dense table */}
        {tab === "snapshots" && (
          <div className="flex-1 min-h-0 overflow-auto bg-[var(--spock-surface)]">
            {snapshots.length === 0 ? (
              <div className="p-6">
                <Empty
                  size="sm"
                  icon={<HardDrivesIcon size={24} />}
                  title="No snapshots"
                  commandLine="spock test --cloud --shards 16 --snapshot <ID>"
                />
              </div>
            ) : (
              <table className="w-full text-left text-xs font-mono">
                <thead className="sticky top-0 border-b border-[var(--spock-hair)] text-[10px] uppercase tracking-wider text-[var(--spock-ink-3)] bg-[var(--spock-sidebar)]">
                  <tr>
                    <th className="px-3 py-2">Kind</th>
                    <th className="px-3 py-2">Snapshot ID</th>
                    <th className="px-3 py-2">WASM</th>
                    <th className="px-3 py-2">Size</th>
                    <th className="px-3 py-2">Seed / Steps</th>
                    <th className="px-3 py-2 text-right">Age</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-[var(--spock-hair)]">
                  {snapshots.map((s) => (
                    <tr key={s.id} className="hover:bg-[var(--spock-paper)]">
                      <td className="px-3 py-1.5">
                        <Badge variant={s.kind === "cwasm" ? "info" : "purple"}>{s.kind}</Badge>
                      </td>
                      <td className="px-3 py-1.5 max-w-[220px]">
                        <ClipboardText size="sm" text={s.id.slice(0, 16) + "…"} textToCopy={s.id} />
                      </td>
                      <td className="px-3 py-1.5 text-[var(--spock-ink-3)]">
                        {s.wasmHash ? s.wasmHash.slice(0, 12) : "—"}
                      </td>
                      <td className="px-3 py-1.5">{formatBytes(s.size)}</td>
                      <td className="px-3 py-1.5 text-[var(--spock-ink-3)]">
                        {s.seed !== undefined ? `${s.seed} / ${s.steps ?? "?"}` : "—"}
                      </td>
                      <td className="px-3 py-1.5 text-right text-[var(--spock-ink-3)]">
                        {formatAgo(s.createdAt)}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </div>
        )}

        {/* SETTINGS — Dense 2-column form + Campaign Defaults + CLI */}
        {tab === "settings" && (
          <div className="flex-1 min-h-0 overflow-y-auto p-4">
            <div className="grid grid-cols-1 lg:grid-cols-2 gap-4 max-w-5xl">
              <div className="rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-surface)] p-4 space-y-3">
                <h2 className="font-display font-bold text-sm">Campaign Defaults</h2>
                <form onSubmit={(e) => void saveCampaignDefaults(e)} className="space-y-3">
                  <div>
                    <label className="block text-xs font-medium text-[var(--spock-ink-2)] mb-1">
                      Default model
                    </label>
                    <ModelSelect
                      value={defModel}
                      onChange={setDefModel}
                      models={aiModels}
                      className="w-full h-9 rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-paper)] px-2.5 font-mono text-xs text-[var(--spock-ink)] focus:outline-none focus:ring-1 focus:ring-[var(--spock-teal)]"
                    />
                  </div>

                  <div className="grid grid-cols-2 gap-3">
                    <div>
                      <label className="block text-xs font-medium text-[var(--spock-ink-2)] mb-1">
                        Thinking / reasoning
                      </label>
                      <select
                        value={defThinking}
                        onChange={(e) => setDefThinking(e.target.value as ReasoningEffort)}
                        className="w-full h-9 rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-paper)] px-2.5 font-mono text-xs text-[var(--spock-ink)] focus:outline-none focus:ring-1 focus:ring-[var(--spock-teal)]"
                      >
                        <option value="off">off</option>
                        <option value="low">low</option>
                        <option value="medium">medium</option>
                        <option value="high">high</option>
                      </select>
                    </div>
                    <Input
                      label="AI Gateway ID"
                      type="text"
                      value={defGateway}
                      onChange={(e) => setDefGateway(e.target.value)}
                    />
                    <Input
                      label="Temperature (blank = auto)"
                      type="number"
                      step="0.1"
                      min={0}
                      max={2}
                      value={defTemp}
                      onChange={(e) => setDefTemp(e.target.value)}
                    />
                    <Input
                      label="Top-P (blank = auto)"
                      type="number"
                      step="0.05"
                      min={0.05}
                      max={1}
                      value={defTopP}
                      onChange={(e) => setDefTopP(e.target.value)}
                    />
                    <Input
                      label="Max output tokens / turn"
                      type="number"
                      min={256}
                      value={defMaxTokens}
                      onChange={(e) => setDefMaxTokens(e.target.value)}
                    />
                    <Input
                      label="Time limit (min)"
                      type="number"
                      min={1}
                      value={defDurationMin}
                      onChange={(e) => setDefDurationMin(e.target.value)}
                    />
                    <Input
                      label="Spend limit ($ · optional)"
                      type="number"
                      step="0.25"
                      min={0.05}
                      value={defBudgetUsd}
                      onChange={(e) => setDefBudgetUsd(e.target.value)}
                    />
                    <Input
                      label="Total token budget (optional)"
                      type="number"
                      step="100000"
                      min={1000}
                      value={defMaxTokensTotal}
                      onChange={(e) => setDefMaxTokensTotal(e.target.value)}
                    />
                    <Input
                      label="Max iterations"
                      type="number"
                      min={1}
                      max={50000}
                      value={defMaxIter}
                      onChange={(e) => setDefMaxIter(e.target.value)}
                    />
                    <Input
                      label="Max concurrent campaigns"
                      type="number"
                      min={1}
                      max={20}
                      value={defMaxConcurrent}
                      onChange={(e) => setDefMaxConcurrent(e.target.value)}
                    />
                  </div>

                  <div className="flex items-center gap-3 pt-1">
                    <Button
                      type="submit"
                      size="sm"
                      variant="primary"
                      disabled={defSaving}
                      icon={<FloppyDiskIcon size={14} />}
                    >
                      {defSaving ? "Saving…" : "Save Defaults"}
                    </Button>
                    {defNotice && (
                      <span className="text-xs font-mono text-[var(--spock-teal)]">{defNotice}</span>
                    )}
                  </div>
                </form>
              </div>

              <div className="space-y-4">
              <div className="rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-surface)] p-4 space-y-3">
                <h2 className="font-display font-bold text-sm">Runners</h2>
                <form onSubmit={(e) => void saveConfig(e)} className="space-y-3">
                  <Switch
                    label="Unlimited instances"
                    checked={cfgUnlimited}
                    onCheckedChange={setCfgUnlimited}
                  />

                  <div className="grid grid-cols-2 gap-3">
                    {!cfgUnlimited && (
                      <Input
                        label="Max instances"
                        type="number"
                        min={1}
                        value={cfgMaxInstances}
                        onChange={(e) => setCfgMaxInstances(e.target.value)}
                      />
                    )}
                    <Input
                      label="Default shards"
                      type="number"
                      min={1}
                      value={cfgDefaultShards}
                      onChange={(e) => setCfgDefaultShards(e.target.value)}
                    />
                    <Input
                      label="Idle timeout (s)"
                      type="number"
                      min={5}
                      value={cfgTimeoutSec}
                      onChange={(e) => setCfgTimeoutSec(e.target.value)}
                    />
                    <div>
                      <label className="block text-xs font-medium text-[var(--spock-ink-2)] mb-1">
                        Instance type
                      </label>
                      <select
                        value={cfgInstanceType}
                        onChange={(e) =>
                          setCfgInstanceType(e.target.value as RunnerConfig["defaultInstanceType"])
                        }
                        className="w-full h-9 rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-paper)] px-2.5 font-mono text-xs text-[var(--spock-ink)] focus:outline-none focus:ring-1 focus:ring-[var(--spock-teal)]"
                      >
                        {INSTANCE_TYPES.map((t) => (
                          <option key={t} value={t}>
                            {t}
                          </option>
                        ))}
                      </select>
                    </div>
                  </div>

                  <div className="flex items-center gap-3 pt-1">
                    <Button
                      type="submit"
                      size="sm"
                      variant="primary"
                      disabled={cfgSaving}
                      icon={<FloppyDiskIcon size={14} />}
                    >
                      {cfgSaving ? "Saving…" : "Save"}
                    </Button>
                    {cfgNotice && (
                      <span className="text-xs font-mono text-[var(--spock-teal)]">{cfgNotice}</span>
                    )}
                  </div>
                </form>
              </div>

              <div className="rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-surface)] p-4 space-y-3">
                <h2 className="font-display font-bold text-sm">CLI &amp; MCP</h2>
                <div className="space-y-2.5">
                  <div>
                    <div className="text-[10px] font-mono uppercase tracking-wider text-[var(--spock-ink-3)] mb-1">
                      Connect
                    </div>
                    <ClipboardText size="sm" text={`spock cloud connect ${origin} --default`} />
                  </div>
                  <div>
                    <div className="text-[10px] font-mono uppercase tracking-wider text-[var(--spock-ink-3)] mb-1">
                      Status
                    </div>
                    <ClipboardText size="sm" text="spock cloud status" />
                  </div>
                  <div>
                    <div className="text-[10px] font-mono uppercase tracking-wider text-[var(--spock-ink-3)] mb-1">
                      MCP
                    </div>
                    <ClipboardText size="sm" text={`${origin}/mcp`} />
                  </div>
                </div>
              </div>
              </div>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
