import { beforeEach, describe, expect, it, vi } from "vitest";
import type { RemoteSessionEventEnvelope, RemoteSessionSnapshot } from "../adapters/tauri/types";
import {
  clearConnectionHistory,
  createConnectionHistoryRecorder,
  getConnectionHistory,
  recordConnectionClosed,
  recordConnectionSnapshot,
} from "./connectionHistoryService";

const snapshot = (state: RemoteSessionSnapshot["presentation_state"]): RemoteSessionSnapshot => ({
  session_id: "session-1",
  role: "controller",
  peer_device_id: "real-device-1",
  peer_key_id: "key-1",
  access_mode: "attended",
  authorization_state: "granted",
  route_state: "connected",
  media_state: "streaming",
  presentation_state: state,
  requested_scopes: ["screen.view"],
  granted_scopes: ["screen.view"],
  policy_revision: "1",
  created_at_ms: 1,
  updated_at_ms: 2,
});

const envelope = (
  sequence: string, timestamp_ms: number, event: RemoteSessionEventEnvelope["event"],
): RemoteSessionEventEnvelope => ({ sequence, timestamp_ms, session_id: "session-1", event });

describe("connection history", () => {
  beforeEach(() => localStorage.clear());

  it("records only authoritative streaming sessions and deduplicates updates", () => {
    recordConnectionSnapshot(snapshot("connecting"), 1000);
    expect(getConnectionHistory()).toEqual([]);

    recordConnectionSnapshot(snapshot("streaming"), 2000);
    recordConnectionSnapshot(snapshot("streaming"), 3000);
    expect(getConnectionHistory()).toEqual([{
      sessionId: "session-1",
      peerDeviceId: "real-device-1",
      role: "controller",
      startedAt: 2000,
      endedAt: null,
    }]);

    recordConnectionSnapshot(snapshot("closed"), 4000);
    expect(getConnectionHistory()[0]?.endedAt).toBe(4000);
  });

  it("ignores invalid persisted data", () => {
    localStorage.setItem("rdesk_connection_history_v1", JSON.stringify([{ sessionId: "fake" }]));
    expect(getConnectionHistory()).toEqual([]);
    clearConnectionHistory();
    expect(getConnectionHistory()).toEqual([]);
  });

  it("ends a previously streamed session from a service close event", () => {
    recordConnectionClosed("unknown", 5000);
    expect(getConnectionHistory()).toEqual([]);
    recordConnectionSnapshot(snapshot("streaming"), 2000);
    recordConnectionClosed("session-1", 5000);
    expect(getConnectionHistory()[0]?.endedAt).toBe(5000);
  });

  it("keeps each session's last verified route across a disconnect and reconnect", () => {
    const first = { ...snapshot("streaming"), route_kind: "webrtc_direct" } as const;
    recordConnectionSnapshot(first, 1000);
    recordConnectionSnapshot({ ...first, route_kind: "webrtc_relay", updated_at_ms: 3 }, 2000);
    recordConnectionSnapshot(first, 2500);
    recordConnectionClosed(first.session_id, 3000);
    recordConnectionSnapshot({ ...first, session_id: "session-2", role: "agent" }, 4000);

    expect(getConnectionHistory().map(({ sessionId, role, startedAt, endedAt, routeKind }) => ({
      sessionId, role, startedAt, endedAt, routeKind,
    }))).toEqual([
      { sessionId: "session-2", role: "agent", startedAt: 4000, endedAt: null, routeKind: "webrtc_direct" },
      { sessionId: "session-1", role: "controller", startedAt: 1000, endedAt: 3000, routeKind: "webrtc_relay" },
    ]);
  });

  it("retains a confirmed route across a cursor page boundary before streaming and close", async () => {
    const recorder = createConnectionHistoryRecorder(async () => snapshot("closed"), () => false);
    await recorder.recordPage([
      envelope("10", 1000, { kind: "route_changed", state: "connected", route: "webrtc_direct" }),
    ]);
    expect(getConnectionHistory()).toEqual([]);
    await recorder.recordPage([
      envelope("11", 1100, { kind: "media_changed", state: "streaming" }),
      envelope("12", 1200, { kind: "session_closed" }),
    ]);
    expect(getConnectionHistory()).toMatchObject([{
      routeKind: "webrtc_direct", routeUpdatedAt: 1000, startedAt: 1100, endedAt: 1200,
    }]);
  });

  it("recovers a closed session after a transient metadata failure without replaying its page", async () => {
    vi.useFakeTimers();
    try {
      const getSession = vi.fn<() => Promise<RemoteSessionSnapshot | undefined>>()
        .mockRejectedValueOnce(new Error("temporary IPC failure"))
        .mockResolvedValue({ ...snapshot("closed"), route_kind: "webrtc_direct" });
      const recorder = createConnectionHistoryRecorder(getSession, () => false);
      const page = [
        envelope("10", 1000, { kind: "route_changed", state: "connected", route: "webrtc_direct" }),
        envelope("11", 1100, { kind: "media_changed", state: "streaming" }),
        envelope("12", 1200, { kind: "route_changed", state: "connected", route: "webrtc_relay" }),
        envelope("13", 1300, { kind: "session_closed" }),
      ];
      await recorder.recordPage(page);
      expect(getConnectionHistory()).toEqual([]);

      recorder.resetCursor();
      await vi.runAllTimersAsync();
      expect(getConnectionHistory()).toMatchObject([{
        sessionId: "session-1", routeKind: "webrtc_relay", routeUpdatedAt: 1200,
        startedAt: 1100, endedAt: 1300,
      }]);
      const saved = getConnectionHistory();
      await recorder.recordPage(page);
      expect(getConnectionHistory()).toEqual(saved);
      expect(getSession).toHaveBeenCalledTimes(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("bounds stalled metadata reads and does not retry an exhausted session on replay", async () => {
    vi.useFakeTimers();
    try {
      const getSession = vi.fn(() => new Promise<RemoteSessionSnapshot>(() => {}));
      const recorder = createConnectionHistoryRecorder(getSession, () => false);
      const page = [
        envelope("21", 1100, { kind: "media_changed", state: "streaming" }),
        envelope("22", 1300, { kind: "session_closed" }),
      ];
      const firstRead = recorder.recordPage(page);
      await vi.runAllTimersAsync();
      await firstRead;
      await recorder.recordPage(page);
      await vi.runAllTimersAsync();
      expect(getSession).toHaveBeenCalledTimes(3);
      expect(getConnectionHistory()).toEqual([]);
    } finally {
      vi.useRealTimers();
    }
  });

  it("prefers exact route and close events over later snapshot times and ignores stale replays", async () => {
    recordConnectionSnapshot({
      ...snapshot("streaming"), route_kind: "webrtc_direct", updated_at_ms: 3500,
    }, 1500);
    recordConnectionSnapshot(snapshot("closed"), 9000);
    const recorder = createConnectionHistoryRecorder(async () => undefined, () => false);
    await recorder.recordPage([
      envelope("9007199254740993", 3000, { kind: "route_changed", state: "connected", route: "webrtc_relay" }),
      envelope("9007199254740994", 4000, { kind: "session_closed" }),
    ]);
    await recorder.recordPage([
      envelope("9007199254740992", 3000, { kind: "route_changed", state: "connected", route: "webrtc_direct" }),
    ]);
    expect(getConnectionHistory()).toMatchObject([{
      routeKind: "webrtc_relay", routeUpdatedAt: 3000, startedAt: 1500, endedAt: 4000,
    }]);
  });
});
