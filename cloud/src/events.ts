// Hibernatable WebSocket Durable Object (`EventHub`) for real-time spock cloud updates.
// Broadcasts job lifecycle, streaming log lines, runner config changes, and R2 snapshot events
// directly to connected React clients over WebSockets (no polling).

import { DurableObject } from "cloudflare:workers";
import type { CampaignLogEntry } from "./campaign_agent.ts";
import { isSameOriginWebSocket } from "./protocol.ts";
import type {
  CampaignDefaults,
  CampaignRecord,
  FindingRecord,
  JobLogEntry,
  JobRecord,
  RunnerConfig,
  SnapshotRecord,
} from "./storage.ts";

export type CloudEvent =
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

export class EventHub extends DurableObject {
  async fetch(request: Request): Promise<Response> {
    const url = new URL(request.url);

    // WebSocket upgrade from authenticated browser clients.
    if (request.headers.get("upgrade")?.toLowerCase() === "websocket") {
      if (!isSameOriginWebSocket(request)) {
        return new Response(JSON.stringify({ error: "cross-origin WebSocket upgrade rejected" }), {
          status: 403,
          headers: { "content-type": "application/json; charset=utf-8" },
        });
      }
      const pair = new WebSocketPair();
      const [client, server] = Object.values(pair);
      this.ctx.acceptWebSocket(server);
      server.send(JSON.stringify({ type: "hello", ts: Date.now() }));
      return new Response(null, { status: 101, webSocket: client });
    }

    // Internal broadcast endpoint called by the Worker on state transitions.
    if (request.method === "POST" && url.pathname === "/broadcast") {
      const payload = await request.text();
      const sockets = this.ctx.getWebSockets();
      for (const ws of sockets) {
        try {
          ws.send(payload);
        } catch {
          try {
            ws.close(1011, "send failed");
          } catch {
            // ignore
          }
        }
      }
      return new Response(JSON.stringify({ delivered: sockets.length }), {
        headers: { "content-type": "application/json" },
      });
    }

    return new Response("not found", { status: 404 });
  }

  webSocketMessage(ws: WebSocket, message: string | ArrayBuffer): void {
    if (typeof message !== "string") return;
    if (message === "ping") {
      ws.send(JSON.stringify({ type: "pong", ts: Date.now() }));
    }
  }

  webSocketClose(ws: WebSocket, code: number, reason: string): void {
    try {
      ws.close(code, reason);
    } catch {
      // already closed
    }
  }
}
