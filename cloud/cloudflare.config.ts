// Cloudflare CLI (`cf`) typed configuration for spock cloud:
// - Cloudflare Containers (durable-object scheduling policy)
// - KeystoneDB (self-splitting SQLite Durable Object storage + live runner config)
// - EventHub (Hibernatable WebSocket Durable Object for real-time UI updates)
// - Static Assets (React + @cloudflare/kumo SPA)
// - Custom domain via `SPOCK_DOMAIN` env var (workersDev: false, previewUrls: false)
import { bindings, defineConfig, defineContainer, exports, triggers } from "cf/config";
import * as entrypoint from "./src/index.ts" with { type: "cf-worker" };

declare const process: { readonly env: Record<string, string | undefined> };

const WORKER_NAME = "spock-cloud";

const runnerImageRef = process.env.SPOCK_RUNNER_IMAGE?.trim();
const verifierImageRef = process.env.SPOCK_VERIFIER_IMAGE?.trim();

const spockRunnerContainer = defineContainer({
  name: "spock-runner",
  schedulingPolicy: "durable-object",
  observability: { enabled: true },
  images: {
    runner: runnerImageRef
      ? { reference: runnerImageRef }
      : { dockerfile: "./Dockerfile", buildContext: ".." },
  },
});

const spockVerifierContainer = defineContainer({
  name: "spock-verifier",
  schedulingPolicy: "durable-object",
  observability: { enabled: true },
  images: {
    verifier: verifierImageRef
      ? { reference: verifierImageRef }
      : { dockerfile: "./Dockerfile.verifier", buildContext: "." },
  },
});

export default defineConfig(({ mode }) => {
  const local = mode === "development";
  const domain = process.env.SPOCK_DOMAIN?.trim();
  const accountId = process.env.CLOUDFLARE_ACCOUNT_ID?.trim();
  return {
    ...(accountId ? { accountId } : {}),
    worker: {
      name: WORKER_NAME,
      entrypoint,
      compatibilityDate: "2026-12-08",
      compatibilityFlags: ["nodejs_compat"],
      workersDev: false,
      previewUrls: false,
      domains: !local && domain ? [domain] : [],
      triggers: [triggers.scheduled({ schedule: "0 */6 * * *" })],
      assets: {
        notFoundHandling: "single-page-application",
        runWorkerFirst: [
          "/health",
          "/ws",
          "/v1/*",
          "/api/*",
          "/admin/api/*",
          "/portal/api/*",
          "/mcp",
          "/webhooks/*",
        ],
      },
      observability: {
        enabled: true,
        headSamplingRate: 0.01,
        logs: { enabled: true, headSamplingRate: 0.01, invocationLogs: true, persist: true },
      },
      env: {
        ASSETS: bindings.assets(),
        SPOCK_CLOUD_VERSION: bindings.text("0.17.0"),
        AI: bindings.ai(),
        LOADER: bindings.workerLoader(),
        SNAPSHOTS: bindings.r2({ name: "spock-cloud-snapshots" }),
        FINDING_REPOS: bindings.artifacts({ namespace: "spock-findings" }),
        SPOCK_RUNNER: bindings.durableObject({
          worker: WORKER_NAME,
          exportName: "SpockRunner",
        }),
        VERIFIER_SANDBOX: bindings.durableObject({
          worker: WORKER_NAME,
          exportName: "VerifierSandbox",
        }),
        JOB_COORDINATOR: bindings.durableObject({
          worker: WORKER_NAME,
          exportName: "SpockJobCoordinator",
        }),
        CAMPAIGN_AGENT: bindings.durableObject({
          worker: WORKER_NAME,
          exportName: "CampaignAgent",
        }),
        PR_SHEPHERD: bindings.durableObject({
          worker: WORKER_NAME,
          exportName: "PrShepherd",
        }),
        EVENT_HUB: bindings.durableObject({
          worker: WORKER_NAME,
          exportName: "EventHub",
        }),
        KEYSTONE_SHARD: bindings.durableObject({
          worker: WORKER_NAME,
          exportName: "KeystoneShardDO",
        }),
        KEYSTONE_ROUTER: bindings.durableObject({
          worker: WORKER_NAME,
          exportName: "KeystoneRouterDO",
        }),
        KEYSTONE_OUTBOX_DRAINER: bindings.durableObject({
          worker: WORKER_NAME,
          exportName: "KeystoneOutboxDrainerDO",
        }),
      },
      exports: {
        SpockRunner: exports.durableObject({
          storage: "sqlite",
          container: spockRunnerContainer,
        }),
        VerifierSandbox: exports.durableObject({
          storage: "sqlite",
          container: spockVerifierContainer,
        }),
        SpockJobCoordinator: exports.durableObject({ storage: "sqlite" }),
        CampaignAgent: exports.durableObject({ storage: "sqlite" }),
        PrShepherd: exports.durableObject({ storage: "sqlite" }),
        EventHub: exports.durableObject({ storage: "sqlite" }),
        KeystoneShardDO: exports.durableObject({ storage: "sqlite" }),
        KeystoneRouterDO: exports.durableObject({ storage: "sqlite" }),
        KeystoneOutboxDrainerDO: exports.durableObject({ storage: "sqlite" }),
        Keystone: exports.worker(),
      },
    },
    containers: [spockRunnerContainer, spockVerifierContainer],
  };
});
