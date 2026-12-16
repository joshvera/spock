// Hibernatable WebSocket Durable Object (`NodeHub`) — one instance per authenticated owner.
// Allows user-owned machines (`spock cloud join`) to connect outbound over WSS (zero open ports,
// works behind NAT/VPN) and execute remote-triggered DST campaigns, verifications, and checks.

import { DurableObject } from "cloudflare:workers";

export interface ConnectedNodeInfo {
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

interface PendingRpc {
  readonly resolve: (value: RpcResultPayload) => void;
  readonly reject: (err: Error) => void;
  readonly timer: ReturnType<typeof setTimeout>;
  readonly nodeId: string;
}

export interface RpcResultPayload {
  readonly ok: boolean;
  readonly exit_code?: number;
  readonly stdout?: string;
  readonly stderr?: string;
  readonly data?: unknown;
  readonly error?: string;
  readonly wall_ms?: number;
}

const DEFAULT_RPC_TIMEOUT_MS = 120_000;
const MAX_RPC_TIMEOUT_MS = 600_000;

export class NodeHub extends DurableObject {
  private readonly pending = new Map<string, PendingRpc>();

  private listLiveNodes(): Array<{ ws: WebSocket; info: ConnectedNodeInfo }> {
    const out: Array<{ ws: WebSocket; info: ConnectedNodeInfo }> = [];
    for (const ws of this.ctx.getWebSockets()) {
      const att = ws.deserializeAttachment() as ConnectedNodeInfo | null;
      if (!att || typeof att.nodeId !== "string") continue;
      out.push({ ws, info: att });
    }
    return out;
  }

  override async fetch(request: Request): Promise<Response> {
    const url = new URL(request.url);

    // Outbound WebSocket upgrade from `spock cloud join`.
    if (request.headers.get("upgrade")?.toLowerCase() === "websocket") {
      const pair = new WebSocketPair();
      const [client, server] = Object.values(pair);
      const nodeId = url.searchParams.get("node_id")?.trim() || crypto.randomUUID();
      const name = url.searchParams.get("name")?.trim() || nodeId;
      const now = Date.now();

      // Close any previous stale connection for the exact same nodeId.
      for (const existing of this.ctx.getWebSockets(nodeId)) {
        try {
          existing.close(4000, "replaced by newer connection");
        } catch {
          // ignore
        }
      }

      const initial: ConnectedNodeInfo = {
        nodeId,
        name,
        os: url.searchParams.get("os")?.trim() || "unknown",
        arch: url.searchParams.get("arch")?.trim() || "unknown",
        slots: Math.max(1, Math.min(512, Number(url.searchParams.get("slots") ?? "4") || 4)),
        sandbox: url.searchParams.get("sandbox") === "docker" ? "docker" : "local",
        version: url.searchParams.get("version")?.trim() || "0.17.0",
        lanPeers: Math.max(0, Number(url.searchParams.get("lan_peers") ?? "0") || 0),
        connectedAt: now,
        lastSeenAt: now,
        busyCount: 0,
        tags: [],
      };
      this.ctx.acceptWebSocket(server, [nodeId]);
      server.serializeAttachment(initial);
      server.send(
        JSON.stringify({
          type: "welcome",
          node_id: nodeId,
          server_time: now,
        }),
      );
      return new Response(null, { status: 101, webSocket: client });
    }

    // List all online nodes for this owner.
    if (url.pathname === "/nodes" && request.method === "GET") {
      const nodes = this.listLiveNodes()
        .map((n) => n.info)
        .sort((a, b) => b.connectedAt - a.connectedAt);
      return Response.json({ nodes });
    }

    // Dispatch a correlated RPC call (`ping`, `exec`, `spock_check`, `verify_2commit`) to a node.
    if (url.pathname === "/rpc" && request.method === "POST") {
      let body: {
        node_id?: string | null;
        method?: string;
        params?: Record<string, unknown>;
        timeout_ms?: number;
      };
      try {
        body = (await request.json()) as typeof body;
      } catch {
        return Response.json({ ok: false, error: "invalid JSON body" }, { status: 400 });
      }
      const method = typeof body.method === "string" ? body.method.trim() : "";
      if (!method) {
        return Response.json({ ok: false, error: "method is required" }, { status: 400 });
      }

      const live = this.listLiveNodes();
      if (live.length === 0) {
        return Response.json(
          { ok: false, error: "no online local nodes joined for this account (run `spock cloud join`)" },
          { status: 503 },
        );
      }

      const requestedId =
        typeof body.node_id === "string" && body.node_id.trim() && body.node_id !== "auto"
          ? body.node_id.trim()
          : null;
      let target = requestedId
        ? live.find((n) => n.info.nodeId === requestedId || n.info.name === requestedId)
        : undefined;
      if (requestedId && !target) {
        return Response.json(
          { ok: false, error: `node '${requestedId}' is not currently online` },
          { status: 503 },
        );
      }
      if (!target) {
        // Pick least-loaded node with most available slots.
        target = live.slice().sort((a, b) => {
          const freeA = a.info.slots - a.info.busyCount;
          const freeB = b.info.slots - b.info.busyCount;
          if (freeB !== freeA) return freeB - freeA;
          return b.info.lastSeenAt - a.info.lastSeenAt;
        })[0];
      }

      const callId = crypto.randomUUID();
      const timeoutMs = Math.max(
        1_000,
        Math.min(MAX_RPC_TIMEOUT_MS, Number(body.timeout_ms ?? DEFAULT_RPC_TIMEOUT_MS) || DEFAULT_RPC_TIMEOUT_MS),
      );
      const startedAt = Date.now();

      try {
        const result = await new Promise<RpcResultPayload>((resolve, reject) => {
          const timer = setTimeout(() => {
            this.pending.delete(callId);
            reject(new Error(`node '${target.info.name}' timed out after ${timeoutMs}ms on '${method}'`));
          }, timeoutMs);
          this.pending.set(callId, { resolve, reject, timer, nodeId: target.info.nodeId });

          // Increment busy count on attachment.
          target.ws.serializeAttachment({
            ...target.info,
            busyCount: target.info.busyCount + 1,
          });
          target.ws.send(
            JSON.stringify({
              type: "rpc",
              call_id: callId,
              method,
              params: body.params ?? {},
              timeout_ms: timeoutMs,
            }),
          );
        });

        return Response.json({
          ...result,
          node_id: target.info.nodeId,
          node_name: target.info.name,
          wall_ms: result.wall_ms ?? Date.now() - startedAt,
        });
      } catch (err) {
        return Response.json(
          {
            ok: false,
            node_id: target.info.nodeId,
            node_name: target.info.name,
            error: err instanceof Error ? err.message : String(err),
          },
          { status: 504 },
        );
      } finally {
        const cur = target.ws.deserializeAttachment() as ConnectedNodeInfo | null;
        if (cur) {
          target.ws.serializeAttachment({
            ...cur,
            busyCount: Math.max(0, cur.busyCount - 1),
            lastSeenAt: Date.now(),
          });
        }
      }
    }

    return Response.json({ error: "not found" }, { status: 404 });
  }

  override async webSocketMessage(ws: WebSocket, message: string | ArrayBuffer): Promise<void> {
    const raw = typeof message === "string" ? message : new TextDecoder().decode(message);
    let msg: Record<string, unknown>;
    try {
      msg = JSON.parse(raw) as Record<string, unknown>;
    } catch {
      return;
    }

    const att = ws.deserializeAttachment() as ConnectedNodeInfo | null;
    const now = Date.now();

    if (msg.type === "hello" && att) {
      const next: ConnectedNodeInfo = {
        ...att,
        name: typeof msg.name === "string" && msg.name.trim() ? msg.name.trim() : att.name,
        os: typeof msg.os === "string" && msg.os.trim() ? msg.os.trim() : att.os,
        arch: typeof msg.arch === "string" && msg.arch.trim() ? msg.arch.trim() : att.arch,
        slots:
          typeof msg.slots === "number" && Number.isFinite(msg.slots)
            ? Math.max(1, Math.min(512, Math.round(msg.slots)))
            : att.slots,
        sandbox: msg.sandbox === "docker" ? "docker" : "local",
        version: typeof msg.version === "string" ? msg.version : att.version,
        lanPeers:
          typeof msg.lan_peers === "number" && Number.isFinite(msg.lan_peers)
            ? Math.max(0, Math.round(msg.lan_peers))
            : att.lanPeers,
        tags: Array.isArray(msg.tags)
          ? msg.tags.filter((t): t is string => typeof t === "string").slice(0, 12)
          : att.tags,
        lastSeenAt: now,
      };
      ws.serializeAttachment(next);
      ws.send(JSON.stringify({ type: "ack", node_id: next.nodeId, ts: now }));
      return;
    }

    if (msg.type === "heartbeat" && att) {
      ws.serializeAttachment({
        ...att,
        lastSeenAt: now,
        lanPeers:
          typeof msg.lan_peers === "number" && Number.isFinite(msg.lan_peers)
            ? Math.max(0, Math.round(msg.lan_peers))
            : att.lanPeers,
      });
      ws.send(JSON.stringify({ type: "pong", ts: now }));
      return;
    }

    if (msg.type === "rpc_result" && typeof msg.call_id === "string") {
      const entry = this.pending.get(msg.call_id);
      if (entry) {
        clearTimeout(entry.timer);
        this.pending.delete(msg.call_id);
        entry.resolve({
          ok: Boolean(msg.ok),
          ...(typeof msg.exit_code === "number" ? { exit_code: msg.exit_code } : {}),
          ...(typeof msg.stdout === "string" ? { stdout: msg.stdout } : {}),
          ...(typeof msg.stderr === "string" ? { stderr: msg.stderr } : {}),
          ...(msg.data !== undefined ? { data: msg.data } : {}),
          ...(typeof msg.error === "string" ? { error: msg.error } : {}),
          ...(typeof msg.wall_ms === "number" ? { wall_ms: msg.wall_ms } : {}),
        });
      }
      if (att) {
        ws.serializeAttachment({ ...att, lastSeenAt: now });
      }
    }
  }

  override async webSocketClose(ws: WebSocket): Promise<void> {
    const att = ws.deserializeAttachment() as ConnectedNodeInfo | null;
    if (att) {
      for (const [callId, entry] of this.pending.entries()) {
        if (entry.nodeId === att.nodeId) {
          clearTimeout(entry.timer);
          this.pending.delete(callId);
          entry.reject(new Error(`node '${att.name}' disconnected during RPC`));
        }
      }
    }
    try {
      ws.close();
    } catch {
      // ignore
    }
  }

  override async webSocketError(ws: WebSocket): Promise<void> {
    await this.webSocketClose(ws);
  }
}
