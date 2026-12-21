// Security disclosure & bug-category tagging powered by Cloudflare Workers AI Clef-2 (`@cf/cloudflare/clef-2`).
// Zero data retention ($0.24 / M input tokens, $0 output tokens): turns finding context +
// diffs into calibrated probabilities for responsible private disclosure AND multi-label bug tags
// (correctness, safety, security, concurrency, reliability, performance, protocol, api) in a single call.

import type { AiBindingLike } from "./campaign_agent.ts";
import type { FindingSecurityTriage, FindingTag } from "./storage.ts";

export const CLEF_TRIAGE_MODEL = "@cf/cloudflare/clef-2";

export const FINDING_TAGS: readonly FindingTag[] = [
  "correctness",
  "safety",
  "security",
  "concurrency",
  "reliability",
  "performance",
  "protocol",
  "api",
];

export interface ClefTriageInput {
  readonly repo: string;
  readonly ecosystem: string;
  readonly visibility: "public" | "private";
  readonly title: string;
  readonly bugSlug: string;
  readonly severity: string;
  readonly reproFiles: readonly string[];
  readonly fixFiles: readonly string[];
  readonly reportMd: string;
  readonly reproPatch: string;
  readonly fixPatch: string;
}

const SEVERITY_LABELS: readonly FindingSecurityTriage["severityLabel"][] = [
  "none",
  "low",
  "medium",
  "high",
  "critical",
];

export const CLEF_SECURITY_QUESTIONS = {
  is_security_vulnerability: {
    type: "noul",
    instructions:
      "Does this bug represent a real security vulnerability (such as memory corruption, use-after-free, out-of-bounds read/write, HTTP/WebSocket request smuggling, authentication/authorization bypass, injection, path traversal, SSRF, cryptographic weakness, or remotely triggerable denial of service from untrusted input) rather than a purely functional/logic bug?",
  },
  private_disclosure_recommended: {
    type: "noul",
    instructions:
      "Given the repository context, whether untrusted/remote input can trigger this bug, and its security impact, should this bug be disclosed privately via a Security Advisory / coordinated vulnerability disclosure FIRST rather than opened as a public GitHub issue or public pull request?",
  },
  disclosure_path: {
    type: "choice",
    instructions: "Which responsible disclosure path should be used first for this finding?",
    criteria: {
      private_advisory:
        "Security vulnerability (memory safety/UAF/OOB, request smuggling, auth/access bypass, injection, or DoS via untrusted network/file input) — report privately via GitHub Security Advisory or vendor security contact before any public issue/PR",
      public_pr:
        "Non-security functional bug, API edge case, or local correctness issue with no meaningful security exploitability — safe for a normal public GitHub issue or pull request",
    },
  },
  vulnerability_class: {
    type: "choice",
    instructions: "Which vulnerability class best categorizes this bug?",
    criteria: {
      none: "Not a security vulnerability (functional or correctness bug)",
      memory_safety:
        "Memory safety corruption (use-after-free, double-free, out-of-bounds read/write, buffer overflow, unsafe null deref)",
      protocol_smuggling:
        "Protocol parsing ambiguity, HTTP/WebSocket request smuggling, framing desync, or header injection",
      dos_resource_exhaustion:
        "Denial of service, unbounded memory/CPU allocation, infinite loop, or crash/panic triggerable by untrusted input",
      auth_crypto_access:
        "Authentication bypass, authorization/access control flaw, or cryptographic weakness",
      injection_traversal:
        "Code/command/SQL/template injection, path traversal, SSRF, or sandbox escape",
      other_security: "Other security-relevant weakness",
    },
  },
  security_severity: {
    type: "score",
    instructions: "Rate the security severity of this bug if exposed to untrusted input.",
    criteria: [
      "None — non-security functional bug",
      "Low — minor hardening issue or requires privileged local preconditions",
      "Medium — moderate security impact or conditional exploitability",
      "High — remotely triggerable crash/DoS, data leak, protocol smuggling, or memory safety bug",
      "Critical — remote code execution, auth bypass, or severe memory corruption/smuggling in widely deployed server/parser",
    ],
  },
  tag_correctness: {
    type: "noul",
    instructions:
      "Does this bug belong in the 'correctness' category (wrong computed result, broken invariant, spec/logic error, or state corruption)?",
  },
  tag_safety: {
    type: "noul",
    instructions:
      "Does this bug belong in the 'safety' category (memory safety, UB, out-of-bounds access, use-after-free, panic/crash, integer overflow, or unsafe data corruption)?",
  },
  tag_security: {
    type: "noul",
    instructions:
      "Does this bug belong in the 'security' category (exploitable security weakness, smuggling, auth/access flaw, injection, or untrusted-input DoS)?",
  },
  tag_concurrency: {
    type: "noul",
    instructions:
      "Does this bug belong in the 'concurrency' category (race condition, deadlock, livelock, async ordering, lock/atomics, or concurrent state-machine bug)?",
  },
  tag_reliability: {
    type: "noul",
    instructions:
      "Does this bug belong in the 'reliability' category (error handling failure, resource/FD/memory leak, hang, retry/timeout, or crash recovery bug)?",
  },
  tag_performance: {
    type: "noul",
    instructions:
      "Does this bug belong in the 'performance' category (algorithmic blowup, redundant allocation/copy, quadratic scaling, or severe latency/CPU waste)?",
  },
  tag_protocol: {
    type: "noul",
    instructions:
      "Does this bug belong in the 'protocol' category (HTTP/WebSocket/TLS/DNS/wire format framing, parser, serializer, or RFC compliance bug)?",
  },
  tag_api: {
    type: "noul",
    instructions:
      "Does this bug belong in the 'api' category (input validation, boundary condition, edge-case argument handling, or public API contract bug)?",
  },
} as const;

const TAG_QUESTION_KEYS: readonly { tag: FindingTag; key: keyof typeof CLEF_SECURITY_QUESTIONS }[] = [
  { tag: "correctness", key: "tag_correctness" },
  { tag: "safety", key: "tag_safety" },
  { tag: "security", key: "tag_security" },
  { tag: "concurrency", key: "tag_concurrency" },
  { tag: "reliability", key: "tag_reliability" },
  { tag: "performance", key: "tag_performance" },
  { tag: "protocol", key: "tag_protocol" },
  { tag: "api", key: "tag_api" },
];

function clamp01(v: unknown): number {
  const n = typeof v === "number" && Number.isFinite(v) ? v : 0;
  return Math.max(0, Math.min(1, Number(n.toFixed(4))));
}

function asObj(v: unknown): Record<string, unknown> {
  return v && typeof v === "object" && !Array.isArray(v) ? (v as Record<string, unknown>) : {};
}

export function parseClefSecurityTriage(
  raw: unknown,
  now = Date.now(),
  model = CLEF_TRIAGE_MODEL,
): FindingSecurityTriage {
  const root = asObj(raw);
  const answers = asObj(root.answers ?? asObj(root.result).answers);

  const secAns = asObj(answers.is_security_vulnerability);
  const advAns = asObj(answers.private_disclosure_recommended);
  const pathAns = asObj(answers.disclosure_path);
  const clsAns = asObj(answers.vulnerability_class);
  const sevAns = asObj(answers.security_severity);

  const hasSec = typeof secAns.noul === "number" && Number.isFinite(secAns.noul);
  const hasAdv = typeof advAns.noul === "number" && Number.isFinite(advAns.noul);
  const rawChoice = typeof pathAns.choice === "string" ? pathAns.choice.trim() : "";
  const hasPath = rawChoice === "public_pr" || rawChoice === "private_advisory";
  const hasCls = typeof clsAns.choice === "string" && clsAns.choice.trim().length > 0;
  const hasSev = typeof sevAns.score === "number" && Number.isFinite(sevAns.score);
  const hasAllRequiredFields = hasSec && hasAdv && hasPath && hasCls && hasSev;

  const securityProbability = clamp01(secAns.noul);
  const advisoryProbability = clamp01(advAns.noul);
  const choiceConfidence = clamp01(
    pathAns.confidence ?? Math.max(advisoryProbability, 1 - advisoryProbability),
  );
  const vulnerabilityClass =
    typeof clsAns.choice === "string" && clsAns.choice.trim() ? clsAns.choice.trim() : "none";
  const rawScore =
    typeof sevAns.score === "number" && Number.isFinite(sevAns.score)
      ? Math.max(0, Math.min(4, Number(sevAns.score.toFixed(2))))
      : 0;
  const severityLabel = SEVERITY_LABELS[Math.min(4, Math.max(0, Math.round(rawScore)))] ?? "none";

  // Fail closed: require ALL required Clef-2 answer fields + explicit `public_pr` with zero security concern.
  const isSecurityConcern =
    !hasAllRequiredFields ||
    securityProbability >= 0.5 ||
    advisoryProbability >= 0.5 ||
    rawChoice === "private_advisory" ||
    (vulnerabilityClass !== "none" && rawScore >= 2.0);
  const disclosurePath: "private_advisory" | "public_pr" =
    hasAllRequiredFields && rawChoice === "public_pr" && !isSecurityConcern
      ? "public_pr"
      : "private_advisory";
  const incompleteError = hasAllRequiredFields ? undefined : "incomplete Clef-2 response";

  // Multi-label bug tags sorted by calibrated probability (threshold 0.55, cap top 4).
  const tagScores: Record<string, number> = {};
  const scored: { tag: FindingTag; p: number }[] = [];
  for (const { tag, key } of TAG_QUESTION_KEYS) {
    const p = clamp01(asObj(answers[key]).noul);
    tagScores[tag] = p;
    scored.push({ tag, p });
  }
  scored.sort((a, b) => b.p - a.p);
  const picked = scored.filter((s) => s.p >= 0.55).slice(0, 4).map((s) => s.tag);
  if (isSecurityConcern && !picked.includes("security")) {
    picked.unshift("security");
  }
  if (picked.length === 0 && scored[0] && scored[0].p > 0) {
    picked.push(scored[0].tag);
  }
  const tags = picked.slice(0, 4);

  return {
    model,
    isSecurityConcern,
    disclosurePath,
    securityProbability,
    advisoryProbability,
    confidence: choiceConfidence,
    vulnerabilityClass,
    severityScore: rawScore,
    severityLabel,
    tags,
    tagScores,
    triagedAt: now,
    ...(incompleteError ? { error: incompleteError } : {}),
  };
}

/** Run Clef-2 security disclosure & bug-category triage on a finding via Cloudflare Workers AI. */
export async function runClefSecurityTriage(
  ai: AiBindingLike,
  input: ClefTriageInput,
  now: () => number = () => Date.now(),
): Promise<FindingSecurityTriage> {
  const state = {
    repo: input.repo,
    ecosystem: input.ecosystem,
    visibility: input.visibility,
    title: input.title,
    bug_slug: input.bugSlug,
    reported_severity: input.severity,
    repro_files: input.reproFiles,
    fix_files: input.fixFiles,
    report_md: input.reportMd.slice(0, 12_000),
    fix_patch: input.fixPatch.slice(0, 16_000),
    repro_patch: input.reproPatch.slice(0, 8_000),
  };

  try {
    const resp = await ai.run(CLEF_TRIAGE_MODEL, {
      model: "clef-2",
      state,
      questions: CLEF_SECURITY_QUESTIONS,
    });
    return parseClefSecurityTriage(resp, now(), CLEF_TRIAGE_MODEL);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    return {
      model: CLEF_TRIAGE_MODEL,
      isSecurityConcern: true,
      disclosurePath: "private_advisory",
      securityProbability: 0,
      advisoryProbability: 0,
      confidence: 0,
      vulnerabilityClass: "unknown",
      severityScore: 0,
      severityLabel: "none",
      tags: ["security"],
      triagedAt: now(),
      error: msg.slice(0, 400),
    };
  }
}
