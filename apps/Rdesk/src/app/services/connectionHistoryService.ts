import { useEffect, useState } from "react";
import type { RemoteRouteKind, RemoteSessionEventEnvelope, RemoteSessionSnapshot } from "../adapters/tauri/types";

export interface ConnectionHistoryEntry {
  sessionId: string;
  peerDeviceId: string;
  role: "controller" | "agent";
  startedAt: number;
  endedAt: number | null;
  routeKind?: RemoteRouteKind;
  // A snapshot can supply a route and its observation time. The sequence identifies a confirmed route event.
  routeUpdatedAt?: number;
  routeEventSequence?: string;
}

export const CONNECTION_ROUTE_LABELS: Record<RemoteRouteKind, string> = {
  lan_quic: "LAN QUIC",
  webrtc_direct: "WebRTC P2P 直连",
  webrtc_relay: "TURN 中继",
};

const STORAGE_KEY = "rdesk_connection_history_v1";
const CHANGE_EVENT = "rdesk_connection_history_changed";
const MAX_ENTRIES = 500;
const MAX_METADATA_ATTEMPTS = 3;
const METADATA_LOOKUP_TIMEOUT_MS = 4000;
const METADATA_RETRY_DELAY_MS = 250;

function isRouteKind(value: unknown): value is RemoteRouteKind {
  return typeof value === "string" && Object.prototype.hasOwnProperty.call(CONNECTION_ROUTE_LABELS, value);
}

function isEventSequence(value: unknown): value is string {
  return typeof value === "string" && /^\d{1,20}$/.test(value);
}

function validEntry(value: unknown): value is ConnectionHistoryEntry {
  if (!value || typeof value !== "object") return false;
  const entry = value as Partial<ConnectionHistoryEntry>;
  return typeof entry.sessionId === "string" && entry.sessionId.length > 0
    && typeof entry.peerDeviceId === "string" && entry.peerDeviceId.length > 0
    && (entry.role === "controller" || entry.role === "agent")
    && typeof entry.startedAt === "number" && Number.isFinite(entry.startedAt)
    && (entry.endedAt === null || typeof entry.endedAt === "number" && Number.isFinite(entry.endedAt))
    && (entry.routeKind === undefined || isRouteKind(entry.routeKind))
    && (entry.routeUpdatedAt === undefined || Number.isFinite(entry.routeUpdatedAt))
    && (entry.routeEventSequence === undefined || isEventSequence(entry.routeEventSequence));
}

export function getConnectionHistory(): ConnectionHistoryEntry[] {
  try {
    const stored = JSON.parse(localStorage.getItem(STORAGE_KEY) ?? "[]");
    return Array.isArray(stored)
      ? stored.filter(validEntry).sort((a, b) => b.startedAt - a.startedAt).slice(0, MAX_ENTRIES)
      : [];
  } catch {
    return [];
  }
}

function save(entries: ConnectionHistoryEntry[]): void {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(entries.slice(0, MAX_ENTRIES)));
    window.dispatchEvent(new Event(CHANGE_EVENT));
  } catch {
    // A disabled or full local store should not interrupt a remote session.
  }
}

interface ConnectedRoute {
  routeKind: RemoteRouteKind;
  routeUpdatedAt: number;
  routeEventSequence: string;
}

interface ConnectionEvents {
  startedAt?: number;
  endedAt?: number;
  route?: ConnectedRoute;
}

interface PendingConnection extends ConnectionEvents {
  attempts: number;
  retryAt: number;
}

function isNewerRoute(route: ConnectedRoute, sequence?: string): boolean {
  return sequence === undefined || BigInt(route.routeEventSequence) > BigInt(sequence);
}

function saveConnectionEvents(sessionId: string, update: ConnectionEvents, session?: RemoteSessionSnapshot): boolean {
  const entries = getConnectionHistory();
  const existing = entries.find((entry) => entry.sessionId === sessionId);
  let entry = existing;
  if (!entry && update.startedAt !== undefined && session?.session_id === sessionId) {
    // A terminal snapshot can supply identity for events recorded before close.
    entry = {
      sessionId, peerDeviceId: session.peer_device_id, role: session.role,
      startedAt: update.startedAt, endedAt: null,
    };
  }
  if (!entry) return false;

  const startedAt = Math.min(entry.startedAt, update.startedAt ?? entry.startedAt);
  const closedAt = update.endedAt ?? entry.endedAt;
  const endedAt = closedAt === null ? null : Math.max(startedAt, closedAt);
  const route = update.route;
  const confirmedRoute = route && isNewerRoute(route, entry.routeEventSequence)
    && (update.endedAt !== undefined || endedAt === null || route.routeUpdatedAt <= endedAt)
    ? route
    : undefined;

  if (!existing || startedAt !== existing.startedAt || endedAt !== existing.endedAt || confirmedRoute) {
    const updated = { ...entry, ...confirmedRoute, startedAt, endedAt };
    save(existing ? entries.map((item) => item === existing ? updated : item) : [updated, ...entries]);
  }
  return true;
}

export function createConnectionHistoryRecorder(
  getSession: (sessionId: string) => Promise<RemoteSessionSnapshot | undefined>,
  isStopped: () => boolean,
) {
  const pending = new Map<string, PendingConnection>();
  let retryTimer: number | undefined;
  let lookupTask: Promise<void> | undefined;

  function canLookup(update: PendingConnection): boolean {
    return update.startedAt !== undefined && update.attempts < MAX_METADATA_ATTEMPTS;
  }

  async function lookupSession(sessionId: string): Promise<RemoteSessionSnapshot | undefined> {
    let timeout: number | undefined;
    try {
      return await Promise.race([
        getSession(sessionId),
        new Promise<undefined>((resolve) => {
          timeout = window.setTimeout(resolve, METADATA_LOOKUP_TIMEOUT_MS);
        }),
      ]);
    } catch {
      return undefined;
    } finally {
      window.clearTimeout(timeout);
    }
  }

  async function readReadyMetadata(): Promise<void> {
    for (const [sessionId, update] of pending) {
      if (isStopped()) return;
      if (!canLookup(update) || update.retryAt > Date.now()) continue;
      update.attempts += 1;
      const session = await lookupSession(sessionId);
      if (isStopped()) return;
      if (pending.get(sessionId) !== update) continue;
      if (saveConnectionEvents(sessionId, update, session)) {
        pending.delete(sessionId);
      } else {
        update.retryAt = Date.now() + METADATA_RETRY_DELAY_MS;
      }
    }
  }

  function flushMetadata(): Promise<void> {
    if (!lookupTask) {
      lookupTask = readReadyMetadata().finally(() => {
        lookupTask = undefined;
        window.clearTimeout(retryTimer);
        retryTimer = undefined;
        if (isStopped()) return;
        let next = Infinity;
        for (const update of pending.values()) {
          if (canLookup(update)) next = Math.min(next, update.retryAt);
        }
        if (Number.isFinite(next)) {
          retryTimer = window.setTimeout(() => void flushMetadata(), Math.max(0, next - Date.now()));
        }
      });
    }
    return lookupTask;
  }

  return {
    resetCursor() {
      for (const [sessionId, update] of pending) {
        if (update.startedAt === undefined) pending.delete(sessionId);
      }
    },
    dispose() {
      window.clearTimeout(retryTimer);
      pending.clear();
    },
    async recordPage(events: readonly RemoteSessionEventEnvelope[]) {
      if (isStopped()) return;
      const changed = new Set<string>();
      for (const { session_id, timestamp_ms, sequence, event } of events) {
        const update = pending.get(session_id) ?? { attempts: 0, retryAt: 0 };
        if (update.endedAt !== undefined) {
          changed.add(session_id);
          continue;
        }

        if (event.kind === "route_changed" && event.state === "connected"
          && !event.failure && isRouteKind(event.route) && isEventSequence(sequence)
          && (!update.route || BigInt(sequence) > BigInt(update.route.routeEventSequence))) {
          update.route = { routeKind: event.route, routeUpdatedAt: timestamp_ms, routeEventSequence: sequence };
        } else if (event.kind === "media_changed" && event.state === "streaming") {
          update.startedAt ??= timestamp_ms;
        } else if (event.kind === "session_closed") {
          update.endedAt = timestamp_ms;
        } else {
          continue;
        }
        pending.set(session_id, update);
        changed.add(session_id);
      }

      for (const sessionId of changed) {
        const update = pending.get(sessionId);
        if (update && (saveConnectionEvents(sessionId, update)
          || (update.startedAt === undefined && update.endedAt !== undefined))) {
          pending.delete(sessionId);
        }
      }
      while (pending.size > MAX_ENTRIES) {
        const oldest = pending.keys().next().value;
        if (oldest === undefined) break;
        pending.delete(oldest);
      }
      await flushMetadata();
    },
  };
}

export function recordConnectionSnapshot(snapshot: RemoteSessionSnapshot, observedAt = Date.now()): void {
  const entries = getConnectionHistory();
  const existing = entries.find((entry) => entry.sessionId === snapshot.session_id);
  if (snapshot.presentation_state === "streaming") {
    const routeKind = snapshot.route_state === "connected" && isRouteKind(snapshot.route_kind)
      ? snapshot.route_kind
      : undefined;
    const route = routeKind ? { routeKind, routeUpdatedAt: snapshot.updated_at_ms } : {};
    if (!existing) {
      save([{
        sessionId: snapshot.session_id,
        peerDeviceId: snapshot.peer_device_id,
        role: snapshot.role,
        startedAt: observedAt,
        endedAt: null,
        ...route,
      }, ...entries]);
    } else if (existing.endedAt === null && existing.routeEventSequence === undefined
      && routeKind && existing.routeKind !== routeKind
      && snapshot.updated_at_ms >= (existing.routeUpdatedAt ?? 0)) {
      save(entries.map((entry) => entry === existing ? { ...entry, ...route } : entry));
    }
  } else if (existing && ["closed", "failed", "denied"].includes(snapshot.presentation_state)) {
    recordConnectionClosed(snapshot.session_id, observedAt);
  }
}

export function recordConnectionClosed(sessionId: string, observedAt = Date.now()): void {
  const entries = getConnectionHistory();
  if (!entries.some((entry) => entry.sessionId === sessionId && entry.endedAt === null)) return;
  save(entries.map((entry) => entry.sessionId === sessionId && entry.endedAt === null
    ? { ...entry, endedAt: Math.max(observedAt, entry.startedAt) } : entry));
}

export function clearConnectionHistory(): void {
  save([]);
}

export function useConnectionHistory(): ConnectionHistoryEntry[] {
  const [entries, setEntries] = useState(getConnectionHistory);
  useEffect(() => {
    const refresh = () => setEntries(getConnectionHistory());
    window.addEventListener(CHANGE_EVENT, refresh);
    window.addEventListener("storage", refresh);
    return () => {
      window.removeEventListener(CHANGE_EVENT, refresh);
      window.removeEventListener("storage", refresh);
    };
  }, []);
  return entries;
}
