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
  readonly ws: WebSocket;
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
const MAX_NODE_ID_LEN = 64;
const MAX_TOKEN_ID_LEN = 128;
const MAX_META_FIELD_LEN = 128;
const MAX_TAG_LEN = 32;
const MAX_TAGS = 12;

function clampField(value: unknown, maxLen: number, fallback: string): string {
  if (typeof value !== "string") return fallback;
  const trimmed = value.trim();
  return trimmed ? trimmed.slice(0, maxLen) : fallback;
}

export class NodeHub extends DurableObject {
  private readonly pending = new Map<string, PendingRpc>();

  private failPendingForSocket(ws: WebSocket, reason: string): void {
    for (const [callId, entry] of this.pending.entries()) {
      if (entry.ws === ws) {
        clearTimeout(entry.timer);
        this.pending.delete(callId);
        entry.reject(new Error(reason));
      }
    }
  }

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
      const nodeId = clampField(url.searchParams.get("node_id"), MAX_NODE_ID_LEN, crypto.randomUUID());
      const name = clampField(url.searchParams.get("name"), MAX_META_FIELD_LEN, nodeId);
      const tokenId = clampField(url.searchParams.get("token_id"), MAX_TOKEN_ID_LEN, "");
      const now = Date.now();

      const nodeTag = `node:${nodeId}`;
      // Close any previous stale connection for the exact same nodeId.
      for (const existing of this.ctx.getWebSockets(nodeTag)) {
        this.failPendingForSocket(existing, `node '${nodeId}' replaced by newer connection`);
        try {
          existing.close(4000, "replaced by newer connection");
        } catch {
          // ignore
        }
      }

      const initial: ConnectedNodeInfo = {
        nodeId,
        name,
        os: clampField(url.searchParams.get("os"), MAX_META_FIELD_LEN, "unknown"),
        arch: clampField(url.searchParams.get("arch"), MAX_META_FIELD_LEN, "unknown"),
        slots: Math.max(1, Math.min(512, Number(url.searchParams.get("slots") ?? "4") || 4)),
        sandbox: url.searchParams.get("sandbox") === "docker" ? "docker" : "local",
        version: clampField(url.searchParams.get("version"), MAX_META_FIELD_LEN, "0.17.0"),
        lanPeers: Math.max(0, Math.min(10_000, Number(url.searchParams.get("lan_peers") ?? "0") || 0)),
        connectedAt: now,
        lastSeenAt: now,
        busyCount: 0,
        tags: [],
      };
      const wsTags = tokenId ? [nodeTag, `tok:${tokenId}`] : [nodeTag];
      this.ctx.acceptWebSocket(server, wsTags);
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

    // Revoke all live WebSocket connections authenticated by a given personal/device token ID.
    if (url.pathname === "/revoke-token" && request.method === "POST") {
      let body: { token_id?: unknown };
      try {
        body = (await request.json()) as { token_id?: unknown };
      } catch {
        return Response.json({ ok: false, error: "invalid JSON body" }, { status: 400 });
      }
      const tokenId = clampField(body?.token_id, MAX_TOKEN_ID_LEN, "");
      if (!tokenId) {
        return Response.json({ ok: false, error: "token_id is required" }, { status: 400 });
      }
      const sockets = this.ctx.getWebSockets(`tok:${tokenId}`);
      let closed = 0;
      for (const ws of sockets) {
        this.failPendingForSocket(ws, "node token revoked");
        try {
          ws.close(4001, "token revoked");
          closed++;
        } catch {
          // ignore
        }
      }
      return Response.json({ ok: true, closed });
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

      let incrementedBusy = false;
      try {
        const result = await new Promise<RpcResultPayload>((resolve, reject) => {
          const timer = setTimeout(() => {
            this.pending.delete(callId);
            reject(new Error(`node '${target.info.name}' timed out after ${timeoutMs}ms on '${method}'`));
          }, timeoutMs);
          this.pending.set(callId, {
            resolve,
            reject,
            timer,
            nodeId: target.info.nodeId,
            ws: target.ws,
          });

          try {
            // Re-read current attachment before incrementing busyCount so concurrent RPCs don't clobber it.
            const latestAtt =
              (target.ws.deserializeAttachment() as ConnectedNodeInfo | null) ?? target.info;
            target.ws.serializeAttachment({
              ...latestAtt,
              busyCount: latestAtt.busyCount + 1,
            });
            incrementedBusy = true;
            target.ws.send(
              JSON.stringify({
                type: "rpc",
                call_id: callId,
                method,
                params: body.params ?? {},
                timeout_ms: timeoutMs,
              }),
            );
          } catch (sendErr) {
            clearTimeout(timer);
            this.pending.delete(callId);
            reject(sendErr instanceof Error ? sendErr : new Error(String(sendErr)));
          }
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
        if (incrementedBusy) {
          try {
            const cur = target.ws.deserializeAttachment() as ConnectedNodeInfo | null;
            if (cur) {
              target.ws.serializeAttachment({
                ...cur,
                busyCount: Math.max(0, cur.busyCount - 1),
                lastSeenAt: Date.now(),
              });
            }
          } catch {
            // socket may already be closed
          }
        }
      }
    }

    return Response.json({ error: "not found" }, { status: 404 });
  }

  override async webSocketMessage(ws: WebSocket, message: string | ArrayBuffer): Promise<void> {
    const raw = typeof message === "string" ? message : new TextDecoder().decode(message);
    let parsed: unknown;
    try {
      parsed = JSON.parse(raw);
    } catch {
      return;
    }
    if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) {
      return;
    }
    const msg = parsed as Record<string, unknown>;

    const att = ws.deserializeAttachment() as ConnectedNodeInfo | null;
    const now = Date.now();

    if (msg.type === "hello" && att) {
      const next: ConnectedNodeInfo = {
        ...att,
        name: clampField(msg.name, MAX_META_FIELD_LEN, att.name),
        os: clampField(msg.os, MAX_META_FIELD_LEN, att.os),
        arch: clampField(msg.arch, MAX_META_FIELD_LEN, att.arch),
        slots:
          typeof msg.slots === "number" && Number.isFinite(msg.slots)
            ? Math.max(1, Math.min(512, Math.round(msg.slots)))
            : att.slots,
        sandbox: msg.sandbox === "docker" ? "docker" : "local",
        version: clampField(msg.version, MAX_META_FIELD_LEN, att.version),
        lanPeers:
          typeof msg.lan_peers === "number" && Number.isFinite(msg.lan_peers)
            ? Math.max(0, Math.min(10_000, Math.round(msg.lan_peers)))
            : att.lanPeers,
        tags: Array.isArray(msg.tags)
          ? msg.tags
              .filter((t): t is string => typeof t === "string" && t.trim().length > 0)
              .map((t) => t.trim().slice(0, MAX_TAG_LEN))
              .slice(0, MAX_TAGS)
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
            ? Math.max(0, Math.min(10_000, Math.round(msg.lan_peers)))
            : att.lanPeers,
      });
      ws.send(JSON.stringify({ type: "pong", ts: now }));
      return;
    }

    if (msg.type === "rpc_result" && typeof msg.call_id === "string") {
      const entry = this.pending.get(msg.call_id);
      if (entry && entry.ws === ws) {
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
    let nodeName = "node";
    try {
      const att = ws.deserializeAttachment() as ConnectedNodeInfo | null;
      if (att?.name) nodeName = att.name;
    } catch {
      // ignore
    }
    this.failPendingForSocket(ws, `node '${nodeName}' disconnected during RPC`);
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
