export type JobKind = "test" | "check" | "prove";
export type JobStatus = "running" | "passed" | "failed" | "error" | "cancelled";

export interface JobRecord {
  id: string;
  kind: JobKind;
  status: JobStatus;
  spec: string;
  testName?: string;
  user: string;
  shardsRequested: number;
  shardsCompleted: number;
  startedAt: number;
  finishedAt?: number;
  updatedAt: number;
  wallMs?: number;
  failedSeed?: number | null;
  runnerIds: string[];
  executionTier?: "tier1-dynamic" | "tier2-container" | "tier2-promoted";
  promotionReason?: string;
  summary?: string;
  output?: unknown;
}

export interface JobLogEntry {
  seq: number;
  ts: number;
  level: "info" | "warn" | "error";
  runnerId: string;
  message: string;
}

export interface RunnerConfig {
  maxInstances: number | null;
  defaultShards: number;
  defaultInstanceType: "lite" | "basic" | "standard-1" | "standard-2" | "standard-3" | "standard-4";
  inactivityTimeoutMs: number;
  updatedAt: number;
  updatedBy?: string;
}

export interface SnapshotRecord {
  id: string;
  kind: "wasi-state" | "cwasm";
  wasmHash: string;
  r2Key: string;
  size: number;
  seed?: number;
  steps?: number;
  virtualNs?: number;
  memoryBytes?: number;
  label?: string;
  user: string;
  createdAt: number;
}

export type FindingSeverity = "critical" | "high" | "medium" | "low";
export type FindingStatus =
  | "pending_verify"
  | "verifying"
  | "verified"
  | "rejected"
  | "review"
  | "pr_opened"
  | "merged"
  | "dismissed";

export type FindingTag =
  | "correctness"
  | "safety"
  | "security"
  | "concurrency"
  | "reliability"
  | "performance"
  | "protocol"
  | "api";

export interface FindingSecurityTriage {
  model: string;
  isSecurityConcern: boolean;
  disclosurePath: "private_advisory" | "public_pr";
  securityProbability: number;
  advisoryProbability: number;
  confidence: number;
  vulnerabilityClass: string;
  severityScore: number;
  severityLabel: "none" | "low" | "medium" | "high" | "critical";
  tags: FindingTag[];
  tagScores?: Record<string, number>;
  triagedAt: number;
  overriddenBy?: string;
  error?: string;
}

export interface FindingRecord {
  id: string;
  campaignId?: string;
  repo: string;
  baseSha: string;
  bugSlug: string;
  title: string;
  severity: FindingSeverity;
  ecosystem: string;
  visibility: "public" | "private";
  status: FindingStatus;
  dedupKey: string;
  spockSeed?: number;
  spockReplayCmd?: string;
  reproCmd: string;
  suiteCmd?: string;
  repoArtifactHash?: string;
  vendorArtifactHash?: string;
  summary?: string;
  rejectionReason?: string;
  verifierDurationMs?: number;
  reproExitCode?: number;
  fixExitCode?: number;
  suiteExitCode?: number;
  lintExitCode?: number;
  dstVerifyExitCode?: number;
  artifactRepo?: string;
  artifactRemote?: string;
  reproFiles: string[];
  fixFiles: string[];
  r2Prefix: string;
  hasBundle: boolean;
  prUrl?: string;
  disclosureState?:
    | "hold"
    | "private_staging"
    | "ghsa_draft"
    | "issue_opened"
    | "pr_opened"
    | "review_followup"
    | "pr_ready"
    | "merged"
    | "disclosed";
  githubIssueUrl?: string;
  githubPrNumber?: number;
  ghsaId?: string;
  ghsaUrl?: string;
  reviewIterations?: number;
  lastReviewSummary?: string;
  user: string;
  submittedBy?: string;
  attributedTo?: string;
  tags?: string[];
  securityTriage?: FindingSecurityTriage;
  createdAt: number;
  updatedAt: number;
  verifiedAt?: number;
}

export interface FindingDetailResponse {
  finding: FindingRecord;
  repro_patch: string;
  fix_patch: string;
  report_md: string;
  verifier_log: string;
  bundle_url: string | null;
}

export interface CampaignRecord {
  id: string;
  repo: string;
  baseSha: string;
  visibility: "public" | "private";
  ecosystem?: string;
  durationMs?: number;
  budgetUsd?: number;
  spentUsd: number;
  status: string;
  notes?: string;
  user: string;
  startedBy?: string;
  attributedTo?: string;
  createdAt: number;
  updatedAt: number;
}

export interface CampaignLogEntry {
  seq: number;
  ts: number;
  level: "info" | "warn" | "error" | "tool" | "finding";
  message: string;
}

export type ReasoningEffort = "off" | "low" | "medium" | "high";

export interface CampaignDefaults {
  model: string;
  gatewayId: string;
  reasoningEffort: ReasoningEffort;
  temperature: number | null;
  topP: number | null;
  maxTokens: number;
  budgetUsd: number | null;
  maxTokensTotal: number | null;
  durationMs: number;
  maxIterations: number;
  maxConcurrentCampaigns?: number;
  updatedAt: number;
  updatedBy?: string;
}

export interface AiModelOption {
  id: string;
  label: string;
  provider: string;
  source: "workers-ai" | "ai-gateway";
  supportsReasoning: boolean;
  supportsTools: boolean;
  description?: string;
}

export interface CampaignAgentState {
  campaignId: string;
  repo: string;
  baseSha: string;
  visibility: "public" | "private";
  ecosystem: string;
  repoArtifactHash: string;
  model: string;
  gatewayId: string;
  reasoningEffort?: ReasoningEffort;
  temperature?: number | null;
  topP?: number | null;
  maxTokens?: number;
  status: string;
  startedAt: number;
  updatedAt: number;
  finishedAt?: number;
  durationMs: number;
  budgetUsd: number | null;
  maxTokensTotal?: number | null;
  spentUsd: number;
  maxIterations: number;
  iteration: number;
  inputTokens: number;
  outputTokens: number;
  containerMs: number;
  findingsSubmitted: number;
  findingsVerified: number;
  lastError?: string;
  summary?: string;
}

export interface OverviewResponse {
  service: string;
  version: string;
  user: string;
  auth_mode: string;
  runtimes: string[];
  mcp_endpoint: string;
  ws_endpoint: string;
  config: RunnerConfig;
  campaign_defaults?: CampaignDefaults;
  storage: {
    engine: string;
    artifacts?: { rows: number; liveBytes: number; shards: number };
    jobs?: { rows: number; liveBytes: number; shards: number };
  };
  active_jobs: JobRecord[];
  recent_jobs: JobRecord[];
  snapshots: SnapshotRecord[];
  findings?: FindingRecord[];
  campaigns?: CampaignRecord[];
}

export type CloudEvent =
  | { type: "hello"; ts: number }
  | { type: "pong"; ts: number }
  | { type: "job:created"; job: JobRecord }
  | { type: "job:updated"; job: JobRecord }
  | { type: "job:finished"; job: JobRecord }
  | { type: "job:log"; jobId: string; entry: JobLogEntry }
  | { type: "config:updated"; config: RunnerConfig }
  | { type: "campaign_defaults:updated"; defaults: CampaignDefaults }
  | { type: "snapshot:created"; snapshot: SnapshotRecord }
  | { type: "campaign:created"; campaign: CampaignRecord }
  | { type: "campaign:updated"; campaign: CampaignRecord }
  | { type: "campaign:log"; campaignId: string; entry: CampaignLogEntry }
  | { type: "finding:created"; finding: FindingRecord }
  | { type: "finding:updated"; finding: FindingRecord };
