import { useEffect, useRef, useState } from "react";
import type { CloudEvent } from "./types.ts";

export type SocketStatus = "connecting" | "connected" | "reconnecting";

export interface CloudSocketOptions {
  readonly onReconnect?: () => void;
}

const PING_INTERVAL_MS = 25_000;
const PONG_TIMEOUT_MS = 15_000;
const FAST_CLOSE_THRESHOLD_MS = 2_000;
const MAX_FAST_CLOSES_BEFORE_AUTH_CHECK = 3;

export function useCloudSocket(
  onEvent: (event: CloudEvent) => void,
  options?: CloudSocketOptions,
): SocketStatus {
  const [status, setStatus] = useState<SocketStatus>("connecting");
  const handlerRef = useRef(onEvent);
  handlerRef.current = onEvent;
  const onReconnectRef = useRef(options?.onReconnect);
  onReconnectRef.current = options?.onReconnect;

  useEffect(() => {
    let ws: WebSocket | null = null;
    let closed = false;
    let hasConnectedOnce = false;
    let attempt = 0;
    let consecutiveFastCloses = 0;
    let reconnectTimer: number | undefined;
    let pingTimer: number | undefined;
    let pongTimeoutTimer: number | undefined;

    const clearHeartbeatTimers = () => {
      if (pingTimer !== undefined) {
        window.clearInterval(pingTimer);
        pingTimer = undefined;
      }
      if (pongTimeoutTimer !== undefined) {
        window.clearTimeout(pongTimeoutTimer);
        pongTimeoutTimer = undefined;
      }
    };

    const scheduleReconnect = () => {
      if (closed) return;
      attempt += 1;
      setStatus("reconnecting");
      const baseDelay = Math.min(10_000, 500 * Math.pow(1.6, attempt));
      // Full jitter within [0.5x, 1.0x] of exponential backoff (capped at 15s).
      const jitteredDelay = Math.min(15_000, Math.round(baseDelay * (0.5 + Math.random() * 0.5)));
      reconnectTimer = window.setTimeout(connect, jitteredDelay);
    };

    function connect() {
      if (closed) return;
      const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
      const url = `${proto}//${window.location.host}/ws`;
      setStatus(attempt === 0 ? "connecting" : "reconnecting");

      const openedAtRef = { value: 0 };
      let lastPongAt = Date.now();
      let opened = false;
      const sock = new WebSocket(url);
      ws = sock;

      sock.onopen = () => {
        if (closed || ws !== sock) return;
        const reconnected = hasConnectedOnce;
        hasConnectedOnce = true;
        opened = true;
        openedAtRef.value = Date.now();
        lastPongAt = Date.now();
        attempt = 0;
        setStatus("connected");
        if (reconnected) {
          onReconnectRef.current?.();
        }
        clearHeartbeatTimers();
        pingTimer = window.setInterval(() => {
          if (ws !== sock || sock.readyState !== WebSocket.OPEN) return;
          const pingSentAt = Date.now();
          sock.send("ping");
          if (pongTimeoutTimer !== undefined) {
            window.clearTimeout(pongTimeoutTimer);
          }
          pongTimeoutTimer = window.setTimeout(() => {
            if (ws === sock && sock.readyState === WebSocket.OPEN && lastPongAt < pingSentAt) {
              sock.close(4000, "pong timeout");
            }
          }, PONG_TIMEOUT_MS);
        }, PING_INTERVAL_MS);
      };

      sock.onmessage = (ev) => {
        try {
          const parsed = JSON.parse(String(ev.data)) as CloudEvent;
          if (parsed.type === "pong" || parsed.type === "hello") {
            lastPongAt = Date.now();
            consecutiveFastCloses = 0;
            if (parsed.type === "pong" && pongTimeoutTimer !== undefined) {
              window.clearTimeout(pongTimeoutTimer);
              pongTimeoutTimer = undefined;
            }
          }
          handlerRef.current(parsed);
        } catch {
          // ignore malformed frames
        }
      };

      sock.onclose = (ev) => {
        if (ws === sock) {
          clearHeartbeatTimers();
        }
        if (closed || ws !== sock) return;

        const openDuration = opened ? Date.now() - openedAtRef.value : 0;
        const isAuthCloseCode = ev.code === 1008 || ev.code === 4401 || ev.code === 4403;
        if (!opened || openDuration < FAST_CLOSE_THRESHOLD_MS || isAuthCloseCode) {
          consecutiveFastCloses += 1;
        } else {
          consecutiveFastCloses = 0;
        }

        if (isAuthCloseCode || consecutiveFastCloses >= MAX_FAST_CLOSES_BEFORE_AUTH_CHECK) {
          setStatus("reconnecting");
          void fetch("/api/me", { credentials: "same-origin" })
            .then(async (res) => {
              if (closed) return;
              if (res.status === 401 || res.status === 403) {
                // Stop reconnecting on confirmed auth failure.
                closed = true;
                return;
              }
              if (res.status === 200) {
                const data = (await res.json().catch(() => null)) as { operator?: boolean } | null;
                if (closed) return;
                if (data?.operator === false) {
                  // Stop reconnecting if operator access was revoked.
                  closed = true;
                  return;
                }
              }
              scheduleReconnect();
            })
            .catch(() => {
              scheduleReconnect();
            });
          return;
        }

        scheduleReconnect();
      };

      sock.onerror = () => {
        sock.close();
      };
    }

    connect();

    return () => {
      closed = true;
      if (reconnectTimer !== undefined) window.clearTimeout(reconnectTimer);
      clearHeartbeatTimers();
      ws?.close();
    };
  }, []);

  return status;
}
