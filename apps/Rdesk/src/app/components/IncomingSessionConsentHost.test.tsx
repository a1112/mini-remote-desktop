import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  RemoteRouteKind,
  RemoteSessionEventEnvelope,
  RemoteSessionSnapshot,
  SessionEventSubscription,
} from "../adapters/tauri/types";

const adapter = vi.hoisted(() => ({
  getRemoteSession: vi.fn(),
  presentIncomingConsent: vi.fn(),
  respondToConsent: vi.fn(),
  listApplications: vi.fn(),
  approveApplication: vi.fn(),
  showWindow: vi.fn(),
  subscribeSessionEvents: vi.fn(),
}));
const windowApi = vi.hoisted(() => ({
  getLabel: vi.fn(),
}));
vi.mock('../utils/runtime', () => ({ isTauriRuntime: () => true }));

vi.mock("../adapters/tauri", () => ({
  ipcGetRemoteSession: adapter.getRemoteSession,
  ipcPresentIncomingConsent: adapter.presentIncomingConsent,
  ipcRespondToConsent: adapter.respondToConsent,
  ipcListApplicationShareSources: adapter.listApplications,
  ipcApproveApplicationView: adapter.approveApplication,
  ipcSubscribeSessionEvents: adapter.subscribeSessionEvents,
  showWindow: adapter.showWindow,
}));

vi.mock("../utils/tauriWindow", () => ({
  getTauriWindowLabel: windowApi.getLabel,
}));

vi.mock("./deviceData", () => ({ useDevices: () => ({ devices: [] }) }));

vi.mock("../routes", async () => {
  const React = await import("react");
  const { createMemoryRouter } = await import("react-router");
  return {
    router: createMemoryRouter([
      {
        path: "*",
        element: React.createElement("div", null, "application route"),
      },
    ]),
  };
});

import App from "../App";
import { ConnectionsPage } from "./ConnectionsPage";
import { IncomingSessionConsentHost } from "./IncomingSessionConsentHost";
import { getConnectionHistory } from "../services/connectionHistoryService";

function makeSession(
  overrides: Partial<RemoteSessionSnapshot> = {},
): RemoteSessionSnapshot {
  return {
    session_id: "session-1",
    role: "agent",
    peer_device_id: "device-living-room",
    peer_key_id: "key-ed25519:a1b2c3",
    access_mode: "attended",
    authorization_state: "awaiting_local_consent",
    route_state: "idle",
    route_kind: "lan_quic",
    media_state: "idle",
    presentation_state: "incoming_approval_required",
    requested_scopes: ["screen.view", "input.pointer"],
    granted_scopes: [],
    policy_revision: "7",
    failure: null,
    created_at_ms: Date.now(),
    updated_at_ms: Date.now(),
    ...overrides,
  };
}

function subscription(
  overrides: Partial<SessionEventSubscription> = {},
): SessionEventSubscription {
  return {
    events: [
      {
        sequence: "9007199254740993",
        timestamp_ms: Date.now(),
        session_id: "session-1",
        event: {
          kind: "consent_requested",
          requested_scopes: ["screen.view", "input.pointer"],
        },
      },
    ],
    pending_sessions: [],
    next_after_sequence: "9007199254740993",
    cursor_state: "current",
    has_more: false,
    poll_after_ms: 60_000,
    ...overrides,
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((resolvePromise) => {
    resolve = resolvePromise;
  });
  return { promise, resolve };
}

function historyEvent(
  sequence: string,
  timestamp_ms: number,
  event: RemoteSessionEventEnvelope["event"],
): RemoteSessionEventEnvelope {
  return { sequence, timestamp_ms, session_id: "session-1", event };
}

describe("IncomingSessionConsentHost", () => {
  beforeEach(() => {
    localStorage.clear();
    adapter.getRemoteSession.mockReset();
    adapter.presentIncomingConsent.mockReset();
    adapter.respondToConsent.mockReset();
    adapter.listApplications.mockReset();
    adapter.approveApplication.mockReset();
    adapter.showWindow.mockReset();
    adapter.subscribeSessionEvents.mockReset();
    windowApi.getLabel.mockReset();
    windowApi.getLabel.mockResolvedValue("main");
    adapter.showWindow.mockResolvedValue({ ok: true, value: undefined });
  });

  it.each<{
    scenario: string;
    initialRoute: RemoteRouteKind | null;
    lastRoute: RemoteRouteKind | null;
    routeAt: number | null;
    label: string;
  }>([
    {
      scenario: "direct streaming and close",
      initialRoute: "webrtc_direct",
      lastRoute: "webrtc_direct",
      routeAt: 60_000,
      label: "WebRTC P2P 直连",
    },
    {
      scenario: "TURN fallback and close",
      initialRoute: "webrtc_direct",
      lastRoute: "webrtc_relay",
      routeAt: 68_000,
      label: "TURN 中继",
    },
    {
      scenario: "streaming with an unknown route and close",
      initialRoute: null,
      lastRoute: null,
      routeAt: null,
      label: "未记录路径",
    },
  ])("keeps the verified route and event times in history and CSV for $scenario in one page", async ({
    initialRoute, lastRoute, routeAt, label,
  }) => {
    const startedAt = 64_000;
    const endedAt = 70_000;
    const events = [
      historyEvent("1", 60_000, { kind: "route_changed", state: "connected", route: initialRoute }),
      historyEvent("2", startedAt, { kind: "media_changed", state: "streaming" }),
    ];
    if (lastRoute === "webrtc_relay") {
      events.push(historyEvent("3", 68_000, { kind: "route_changed", state: "connected", route: lastRoute }));
    }
    events.push(
      historyEvent("4", endedAt, { kind: "route_changed", state: "closed", route: "webrtc_direct" }),
      historyEvent("5", endedAt, { kind: "media_changed", state: "stopped" }),
      historyEvent("6", endedAt, { kind: "session_closed" }),
    );
    adapter.subscribeSessionEvents.mockResolvedValueOnce({
      ok: true,
      value: subscription({ events, next_after_sequence: "6" }),
    });
    adapter.getRemoteSession.mockResolvedValue({
      ok: true,
      value: makeSession({
        authorization_state: "revoked",
        route_state: "closed",
        route_kind: "webrtc_direct",
        media_state: "stopped",
        presentation_state: "closed",
        updated_at_ms: 99_000,
      }),
    });

    const { container } = render(<><IncomingSessionConsentHost /><ConnectionsPage /></>);
    expect(await screen.findByText(`被动接入 · ${label}`)).toBeInTheDocument();
    expect(getConnectionHistory()).toHaveLength(1);
    expect(getConnectionHistory()[0]).toMatchObject({ sessionId: "session-1", startedAt, endedAt });
    expect(getConnectionHistory()[0]?.routeKind).toBe(lastRoute ?? undefined);
    expect(getConnectionHistory()[0]?.routeUpdatedAt).toBe(routeAt ?? undefined);
    expect(adapter.getRemoteSession).toHaveBeenCalledExactlyOnceWith("session-1");
    expect(adapter.respondToConsent).not.toHaveBeenCalled();

    const dates = [startedAt, endedAt, ...(routeAt === null ? [] : [routeAt])];
    expect(Array.from(container.querySelectorAll("time"), (time) => time.dateTime))
      .toEqual(dates.map((value) => new Date(value).toISOString()));

    const createUrl = vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:rdesk-history-test");
    const click = vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {});
    try {
      fireEvent.click(screen.getByRole("button", { name: "导出" }));
      const csv = await (createUrl.mock.calls[0]?.[0] as Blob).text();
      const row = [
        "session-1", "device-living-room", "agent",
        new Date(startedAt).toISOString(), new Date(endedAt).toISOString(),
        lastRoute ?? "", routeAt === null ? "" : new Date(routeAt).toISOString(),
      ].map((field) => `"${field}"`).join(",");
      expect(csv.split("\r\n")).toEqual([
        expect.stringContaining("session_id,device_id,direction,started_at,ended_at,route_kind,route_verified_at"),
        row,
      ]);
    } finally {
      createUrl.mockRestore();
      click.mockRestore();
    }
  });

  it("records the connected route for an incoming session and updates it after migration", async () => {
    const migration = deferred<{ ok: true; value: SessionEventSubscription }>();
    adapter.subscribeSessionEvents.mockResolvedValueOnce({
      ok: true,
      value: subscription({
        events: [
          historyEvent("1", 10_000, { kind: "route_changed", state: "connected", route: "webrtc_direct" }),
          historyEvent("2", 10_000, { kind: "media_changed", state: "streaming" }),
        ],
        poll_after_ms: 0,
      }),
    }).mockReturnValueOnce(migration.promise);
    const connectedSession = makeSession({
      authorization_state: "granted",
      route_state: "connected",
      route_kind: "webrtc_direct",
      media_state: "streaming",
      presentation_state: "streaming",
      updated_at_ms: 10_000,
    });
    adapter.getRemoteSession.mockResolvedValueOnce({
      ok: true,
      value: connectedSession,
    });

    render(<IncomingSessionConsentHost />);
    await waitFor(() => expect(getConnectionHistory()).toMatchObject([{
      sessionId: "session-1", peerDeviceId: "device-living-room",
      role: "agent", startedAt: 10_000, routeKind: "webrtc_direct",
    }]));
    migration.resolve({
      ok: true,
      value: subscription({
        events: [{
          sequence: "3",
          timestamp_ms: 11_000,
          session_id: "session-1",
          event: { kind: "route_changed", state: "connected", route: "webrtc_relay" },
        }],
      }),
    });
    await waitFor(() => expect(getConnectionHistory()).toMatchObject([{
      sessionId: "session-1", role: "agent", startedAt: 10_000, routeKind: "webrtc_relay", routeUpdatedAt: 11_000,
    }]));
    expect(adapter.getRemoteSession).toHaveBeenCalledTimes(1);
  });

  it("advances the event cursor and handles a separate consent while history identity is unavailable", async () => {
    vi.useFakeTimers();
    const historyLookup = deferred<{ ok: false; error: { message: string } }>();
    const events = [
      historyEvent("1", 1000, { kind: "route_changed", state: "connected", route: "webrtc_direct" }),
      historyEvent("2", 1100, { kind: "media_changed", state: "streaming" }),
      historyEvent("3", 1200, { kind: "session_closed" }),
    ];
    adapter.subscribeSessionEvents
      .mockResolvedValueOnce({ ok: true, value: subscription({ events, next_after_sequence: "3", has_more: true }) })
      .mockResolvedValueOnce({
        ok: true,
        value: subscription({
          events: [{
            ...historyEvent("4", 1300, { kind: "consent_requested", requested_scopes: ["screen.view"] }),
            session_id: "session-2",
          }],
          next_after_sequence: "4",
        }),
      });
    adapter.getRemoteSession
      .mockReturnValueOnce(historyLookup.promise)
      .mockResolvedValueOnce({ ok: true, value: makeSession({ session_id: "session-2", peer_device_id: "device-office" }) })
      .mockResolvedValue({ ok: true, value: makeSession({ presentation_state: "closed", route_kind: "webrtc_relay" }) });

    render(<IncomingSessionConsentHost />);
    await act(async () => { await vi.advanceTimersByTimeAsync(10); });
    expect(adapter.subscribeSessionEvents).toHaveBeenLastCalledWith(expect.objectContaining({ after_sequence: "3" }));
    expect(screen.getByText("device-office")).toBeInTheDocument();
    expect(getConnectionHistory()).toEqual([]);

    await act(async () => {
      historyLookup.resolve({ ok: false, error: { message: "temporary IPC failure" } });
      await vi.advanceTimersByTimeAsync(1000);
    });
    expect(getConnectionHistory()).toMatchObject([{
      sessionId: "session-1", routeKind: "webrtc_direct", routeUpdatedAt: 1000,
      startedAt: 1100, endedAt: 1200,
    }]);
    expect(adapter.getRemoteSession.mock.calls).toEqual([["session-1"], ["session-2"], ["session-1"]]);
    expect(adapter.respondToConsent).not.toHaveBeenCalled();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("fetches the authoritative snapshot for a consent event and shows it", async () => {
    adapter.subscribeSessionEvents.mockResolvedValueOnce({
      ok: true,
      value: subscription(),
    });
    adapter.getRemoteSession.mockResolvedValueOnce({
      ok: true,
      value: makeSession(),
    });

    render(<IncomingSessionConsentHost />);

    expect(
      await screen.findByRole("heading", { name: "远程连接请求" }),
    ).toBeInTheDocument();
    expect(screen.getByText("device-living-room")).toBeInTheDocument();
    expect(adapter.getRemoteSession).toHaveBeenCalledWith("session-1");
    expect(adapter.showWindow).toHaveBeenCalledTimes(1);
    await waitFor(() => {
      expect(adapter.subscribeSessionEvents).toHaveBeenCalledTimes(1);
    });
  });

  it("closes a queued request when authorization changes before a response", async () => {
    let resolveSecondPoll!: (value: {
      ok: true;
      value: SessionEventSubscription;
    }) => void;
    const secondPoll = new Promise<{
      ok: true;
      value: SessionEventSubscription;
    }>((resolve) => {
      resolveSecondPoll = resolve;
    });
    adapter.subscribeSessionEvents
      .mockResolvedValueOnce({
        ok: true,
        value: subscription({ poll_after_ms: 0 }),
      })
      .mockReturnValueOnce(secondPoll)
      .mockImplementation(() => new Promise(() => undefined));
    adapter.getRemoteSession.mockResolvedValueOnce({
      ok: true,
      value: makeSession(),
    });

    render(<IncomingSessionConsentHost />);

    expect(await screen.findByRole("alertdialog")).toBeInTheDocument();
    await waitFor(() => {
      expect(adapter.subscribeSessionEvents).toHaveBeenCalledTimes(2);
    });

    resolveSecondPoll({
      ok: true,
      value: subscription({
        events: [
          {
            sequence: "9007199254740994",
            timestamp_ms: Date.now(),
            session_id: "session-1",
            event: {
              kind: "authorization_changed",
              state: "expired",
              failure: {
                code: "authorization_timeout",
                message: "request expired",
              },
            },
          },
        ],
        next_after_sequence: "9007199254740994",
        poll_after_ms: 60_000,
      }),
    });

    await waitFor(() => {
      expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    });
  });

  it("rehydrates pending consent from a reset page before advancing its cursor", async () => {
    const firstPoll = deferred<{
      ok: true;
      value: SessionEventSubscription;
    }>();
    const secondPoll = deferred<{
      ok: true;
      value: SessionEventSubscription;
    }>();
    adapter.subscribeSessionEvents
      .mockReturnValueOnce(firstPoll.promise)
      .mockReturnValueOnce(secondPoll.promise);

    render(<IncomingSessionConsentHost />);

    await waitFor(() => {
      expect(adapter.subscribeSessionEvents).toHaveBeenCalledTimes(1);
    });
    await Promise.resolve();
    expect(adapter.subscribeSessionEvents).toHaveBeenCalledTimes(1);

    firstPoll.resolve({
      ok: true,
      value: subscription({
        events: [],
        pending_sessions: [makeSession()],
        next_after_sequence: "18446744073709551614",
        cursor_state: "reset_required",
        poll_after_ms: 0,
      }),
    });

    await waitFor(() => {
      expect(adapter.subscribeSessionEvents).toHaveBeenCalledTimes(2);
    });
    expect(
      await screen.findByRole("heading", { name: "远程连接请求" }),
    ).toBeInTheDocument();
    expect(adapter.getRemoteSession).not.toHaveBeenCalled();
    expect(adapter.subscribeSessionEvents).toHaveBeenLastCalledWith({
      session_id: null,
      after_sequence: "18446744073709551614",
      limit: 64,
      wait_timeout_ms: 15_000,
    });
  });

  it("reconciles stale local consent state from an authoritative reset page", async () => {
    adapter.subscribeSessionEvents
      .mockResolvedValueOnce({
        ok: true,
        value: subscription({ poll_after_ms: 0 }),
      })
      .mockResolvedValueOnce({
        ok: true,
        value: subscription({
          events: [],
          pending_sessions: [
            makeSession({
              session_id: "session-2",
              peer_device_id: "device-office",
            }),
          ],
          next_after_sequence: "99",
          cursor_state: "reset_required",
          poll_after_ms: 60_000,
        }),
      })
      .mockImplementation(() => new Promise(() => undefined));
    adapter.getRemoteSession.mockResolvedValueOnce({
      ok: true,
      value: makeSession(),
    });

    render(<IncomingSessionConsentHost />);

    expect(await screen.findByText("device-office")).toBeInTheDocument();
    expect(screen.queryByText("device-living-room")).not.toBeInTheDocument();
  });

  it("keeps retrying the main window until a pending consent can be shown", async () => {
    vi.useFakeTimers();
    adapter.subscribeSessionEvents
      .mockResolvedValueOnce({ ok: true, value: subscription() })
      .mockImplementation(() => new Promise(() => undefined));
    adapter.getRemoteSession.mockResolvedValueOnce({
      ok: true,
      value: makeSession(),
    });
    adapter.showWindow
      .mockResolvedValueOnce({
        ok: false,
        error: { code: "E_WINDOW", message: "window unavailable" },
      })
      .mockResolvedValueOnce({
        ok: false,
        error: { code: "E_WINDOW", message: "window unavailable" },
      })
      .mockResolvedValueOnce({
        ok: false,
        error: { code: "E_WINDOW", message: "window unavailable" },
      })
      .mockResolvedValueOnce({
        ok: false,
        error: { code: "E_WINDOW", message: "window unavailable" },
      })
      .mockResolvedValueOnce({
        ok: false,
        error: { code: "E_WINDOW", message: "window unavailable" },
      })
      .mockResolvedValueOnce({ ok: true, value: undefined });

    render(<IncomingSessionConsentHost />);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(adapter.showWindow).toHaveBeenCalledTimes(1);

    for (let attempt = 2; attempt <= 6; attempt += 1) {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(250);
      });
      expect(adapter.showWindow).toHaveBeenCalledTimes(attempt);
    }

    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_000);
    });
    expect(adapter.showWindow).toHaveBeenCalledTimes(6);
  });

  it("cancels a queued window retry when the pending consent is resolved", async () => {
    vi.useFakeTimers();
    const secondPoll = deferred<{
      ok: true;
      value: SessionEventSubscription;
    }>();
    adapter.subscribeSessionEvents
      .mockResolvedValueOnce({
        ok: true,
        value: subscription({ poll_after_ms: 0 }),
      })
      .mockReturnValueOnce(secondPoll.promise)
      .mockImplementation(() => new Promise(() => undefined));
    adapter.getRemoteSession.mockResolvedValueOnce({
      ok: true,
      value: makeSession(),
    });
    adapter.showWindow.mockResolvedValue({
      ok: false,
      error: { code: "E_WINDOW", message: "window unavailable" },
    });

    render(<IncomingSessionConsentHost />);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(adapter.showWindow).toHaveBeenCalledTimes(1);
    expect(adapter.subscribeSessionEvents).toHaveBeenCalledTimes(2);

    secondPoll.resolve({
      ok: true,
      value: subscription({
        events: [
          {
            sequence: "9007199254740994",
            timestamp_ms: Date.now(),
            session_id: "session-1",
            event: {
              kind: "authorization_changed",
              state: "denied",
              failure: {
                code: "consent_denied",
                message: "request denied elsewhere",
              },
            },
          },
        ],
        next_after_sequence: "9007199254740994",
        poll_after_ms: 60_000,
      }),
    });
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_000);
    });
    expect(adapter.showWindow).toHaveBeenCalledTimes(1);
  });

  it("retries after an unexpected subscription rejection", async () => {
    vi.useFakeTimers();
    adapter.subscribeSessionEvents
      .mockRejectedValueOnce(new Error("bridge unavailable"))
      .mockImplementation(() => new Promise(() => undefined));

    render(<IncomingSessionConsentHost />);
    await act(async () => {
      await Promise.resolve();
    });
    expect(adapter.subscribeSessionEvents).toHaveBeenCalledTimes(1);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(250);
    });
    expect(adapter.subscribeSessionEvents).toHaveBeenCalledTimes(2);
  });

  it("presents deduplicated consent requests in FIFO order", async () => {
    const user = userEvent.setup();
    adapter.subscribeSessionEvents
      .mockResolvedValueOnce({
        ok: true,
        value: subscription({
          events: [
            {
              sequence: "1",
              timestamp_ms: Date.now(),
              session_id: "session-1",
              event: {
                kind: "consent_requested",
                requested_scopes: ["screen.view"],
              },
            },
            {
              sequence: "2",
              timestamp_ms: Date.now(),
              session_id: "session-1",
              event: {
                kind: "consent_requested",
                requested_scopes: ["screen.view"],
              },
            },
            {
              sequence: "3",
              timestamp_ms: Date.now(),
              session_id: "session-2",
              event: {
                kind: "consent_requested",
                requested_scopes: ["screen.view"],
              },
            },
          ],
          next_after_sequence: "3",
        }),
      })
      .mockImplementation(() => new Promise(() => undefined));
    adapter.getRemoteSession
      .mockResolvedValueOnce({ ok: true, value: makeSession() })
      .mockResolvedValueOnce({
        ok: true,
        value: makeSession({
          session_id: "session-2",
          peer_device_id: "device-office",
          peer_key_id: "key-ed25519:d4e5f6",
          policy_revision: "9",
        }),
      });
    adapter.respondToConsent.mockResolvedValue({
      ok: true,
      value: makeSession({ authorization_state: "denied" }),
    });

    render(<IncomingSessionConsentHost />);

    expect(await screen.findByText("device-living-room")).toBeInTheDocument();
    expect(screen.queryByText("device-office")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "拒绝" }));

    expect(adapter.respondToConsent).toHaveBeenCalledWith({
      session_id: "session-1",
      decision: "deny",
      approved_scopes: [],
      expected_policy_revision: "7",
    });
    expect(await screen.findByText("device-office")).toBeInTheDocument();
    expect(adapter.getRemoteSession).toHaveBeenCalledTimes(2);
  });

  it("retries the same cursor after 250ms when an authoritative snapshot lookup rejects", async () => {
    vi.useFakeTimers();
    adapter.subscribeSessionEvents
      .mockResolvedValueOnce({
        ok: true,
        value: subscription({
          events: [
            {
              sequence: "1",
              timestamp_ms: Date.now(),
              session_id: "session-1",
              event: {
                kind: "consent_requested",
                requested_scopes: ["screen.view"],
              },
            },
          ],
          next_after_sequence: "1",
          poll_after_ms: 60_000,
        }),
      })
      .mockResolvedValueOnce({
        ok: true,
        value: subscription({
          events: [
            {
              sequence: "1",
              timestamp_ms: Date.now(),
              session_id: "session-1",
              event: {
                kind: "consent_requested",
                requested_scopes: ["screen.view"],
              },
            },
          ],
          next_after_sequence: "1",
          poll_after_ms: 60_000,
        }),
      })
      .mockImplementation(() => new Promise(() => undefined));
    adapter.getRemoteSession
      .mockRejectedValueOnce(new Error("snapshot bridge unavailable"))
      .mockResolvedValueOnce({
        ok: true,
        value: makeSession(),
      });

    render(<IncomingSessionConsentHost />);

    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(adapter.subscribeSessionEvents).toHaveBeenCalledTimes(1);
    expect(adapter.getRemoteSession).toHaveBeenCalledTimes(1);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(249);
    });
    expect(adapter.subscribeSessionEvents).toHaveBeenCalledTimes(1);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(1);
    });

    expect(adapter.subscribeSessionEvents).toHaveBeenCalledTimes(2);
    expect(adapter.subscribeSessionEvents).toHaveBeenNthCalledWith(2, {
      session_id: null,
      after_sequence: null,
      limit: 64,
      wait_timeout_ms: 15_000,
    });
    expect(adapter.getRemoteSession).toHaveBeenCalledTimes(2);
    expect(screen.getByText("device-living-room")).toBeInTheDocument();
  });

  it("consumes a consent event whose authoritative session was already removed", async () => {
    adapter.subscribeSessionEvents
      .mockResolvedValueOnce({
        ok: true,
        value: subscription({ poll_after_ms: 0 }),
      })
      .mockImplementation(() => new Promise(() => undefined));
    adapter.getRemoteSession.mockResolvedValueOnce({
      ok: false,
      error: {
        code: "E_REMOTE_SESSION_NOT_FOUND",
        message: "remote session not found",
      },
    });

    render(<IncomingSessionConsentHost />);

    await waitFor(() => {
      expect(adapter.subscribeSessionEvents).toHaveBeenCalledTimes(2);
    });
    expect(adapter.subscribeSessionEvents).toHaveBeenLastCalledWith({
      session_id: null,
      after_sequence: "9007199254740993",
      limit: 64,
      wait_timeout_ms: 15_000,
    });
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
  });

  it("requires a local selection and sends only the exact application consent", async () => {
    const platform = vi.spyOn(navigator, "platform", "get").mockReturnValue("MacIntel");
    try {
      const session = makeSession();
      adapter.subscribeSessionEvents.mockResolvedValueOnce({ ok: true, value: subscription() })
        .mockImplementation(() => new Promise(() => undefined));
      adapter.getRemoteSession.mockResolvedValue({ ok: true, value: session });
      const id = "macos:application:0x1:321:45678";
      adapter.listApplications.mockResolvedValueOnce({ ok: true, value: [{ id, title: "Fixture · Display" }] })
        .mockResolvedValueOnce({ ok: true, value: [] });
      adapter.approveApplication.mockResolvedValueOnce({ ok: false, error: { message: "所选应用已退出" } });
      render(<IncomingSessionConsentHost />);
      const choose = await screen.findByRole("checkbox", { name: "仅查看一个应用" });
      expect(adapter.listApplications).not.toHaveBeenCalled();
      await userEvent.click(choose);
      const approve = screen.getByRole("button", { name: "同意本次连接" });
      expect(approve).toBeDisabled();
      expect(screen.queryByRole("checkbox", { name: "控制本机鼠标" })).toBeNull();
      await userEvent.selectOptions(screen.getByRole("combobox"), await screen.findByRole("option", { name: "Fixture · Display" }));
      await userEvent.click(approve);
      expect(adapter.approveApplication).toHaveBeenCalledExactlyOnceWith(session, id);
      expect(await screen.findByText("所选应用已退出")).toBeInTheDocument();
      expect(adapter.respondToConsent).not.toHaveBeenCalled();
      await userEvent.click(screen.getByRole("button", { name: "刷新应用列表" }));
      await screen.findByText("此显示器上没有可共享的应用窗口。");
      expect(approve).toBeDisabled();
      adapter.respondToConsent.mockResolvedValueOnce({ ok: true, value: session });
      await userEvent.click(screen.getByRole("button", { name: "拒绝" }));
      expect(adapter.respondToConsent).toHaveBeenCalledExactlyOnceWith({
        session_id: session.session_id, expected_policy_revision: session.policy_revision,
        decision: "deny", approved_scopes: [],
      });
    } finally { platform.mockRestore(); }
  });

  it("keeps the current request visible when consent IPC fails", async () => {
    const user = userEvent.setup();
    adapter.subscribeSessionEvents
      .mockResolvedValueOnce({ ok: true, value: subscription() })
      .mockImplementation(() => new Promise(() => undefined));
    adapter.getRemoteSession.mockResolvedValueOnce({
      ok: true,
      value: makeSession(),
    });
    adapter.respondToConsent.mockResolvedValueOnce({
      ok: false,
      error: { code: "E_CONFLICT", message: "policy changed" },
    });

    render(<IncomingSessionConsentHost />);

    const deny = await screen.findByRole("button", { name: "拒绝" });
    await user.click(deny);
    await waitFor(() => {
      expect(deny).toBeEnabled();
    });
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    expect(adapter.respondToConsent).toHaveBeenCalledTimes(1);
  });

  it("ignores controller, unattended, and non-pending authoritative snapshots", async () => {
    adapter.subscribeSessionEvents
      .mockResolvedValueOnce({
        ok: true,
        value: subscription({
          events: [
            {
              sequence: "1",
              timestamp_ms: Date.now(),
              session_id: "controller",
              event: { kind: "consent_requested", requested_scopes: [] },
            },
            {
              sequence: "2",
              timestamp_ms: Date.now(),
              session_id: "unattended",
              event: { kind: "consent_requested", requested_scopes: [] },
            },
            {
              sequence: "3",
              timestamp_ms: Date.now(),
              session_id: "already-resolved",
              event: { kind: "consent_requested", requested_scopes: [] },
            },
          ],
        }),
      })
      .mockImplementation(() => new Promise(() => undefined));
    adapter.getRemoteSession
      .mockResolvedValueOnce({
        ok: true,
        value: makeSession({ role: "controller" }),
      })
      .mockResolvedValueOnce({
        ok: true,
        value: makeSession({ access_mode: "unattended" }),
      })
      .mockResolvedValueOnce({
        ok: true,
        value: makeSession({ authorization_state: "authorizing" }),
      });

    render(<IncomingSessionConsentHost />);

    await waitFor(() => {
      expect(adapter.getRemoteSession).toHaveBeenCalledTimes(3);
    });
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
  });

  it("does not reveal a stale request after its authoritative expiry", async () => {
    const now = Date.now();
    adapter.subscribeSessionEvents
      .mockResolvedValueOnce({ ok: true, value: subscription() })
      .mockImplementation(() => new Promise(() => undefined));
    adapter.getRemoteSession.mockResolvedValueOnce({
      ok: true,
      value: makeSession({
        created_at_ms: now,
        authorization_expires_at_ms: now - 1,
      }),
    });

    render(<IncomingSessionConsentHost />);

    await waitFor(() => expect(adapter.getRemoteSession).toHaveBeenCalledWith("session-1"));
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(adapter.showWindow).not.toHaveBeenCalled();
    expect(adapter.respondToConsent).not.toHaveBeenCalled();
  });

  it("reveals the next live request when the first expires without an answer", async () => {
    vi.useFakeTimers();
    const first = makeSession({ authorization_expires_at_ms: Date.now() + 1000 });
    const second = makeSession({ session_id: "later", peer_device_id: "second-device" });
    adapter.subscribeSessionEvents.mockResolvedValueOnce({
      ok: true, value: subscription({ events: [], pending_sessions: [first, second] }),
    });
    render(<IncomingSessionConsentHost />);
    await act(async () => { await vi.advanceTimersByTimeAsync(1); });
    expect(screen.getByText(first.peer_device_id)).toBeInTheDocument();
    await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
    expect(screen.getByText(second.peer_device_id)).toBeInTheDocument();
    expect(adapter.showWindow).toHaveBeenCalledTimes(2);
    expect(adapter.respondToConsent).not.toHaveBeenCalled();
  });

  it("presents one Windows native prompt for a repeated snapshot and accepts its decision", async () => {
    const userAgent = vi.spyOn(navigator, "userAgent", "get").mockReturnValue("Windows NT 10.0");
    try {
      const current = makeSession({ requested_scopes: ["screen.view", "input.pointer", "clipboard.read"] });
      const prompt = deferred<{ ok: true; value: RemoteSessionSnapshot }>();
      adapter.presentIncomingConsent.mockReturnValue(prompt.promise);
      const next = deferred<{ ok: true; value: SessionEventSubscription }>();
      const stale = deferred<{ ok: true; value: SessionEventSubscription }>();
      adapter.subscribeSessionEvents
        .mockResolvedValueOnce({ ok: true, value: subscription({ events: [], pending_sessions: [current], poll_after_ms: 0 }) })
        .mockReturnValueOnce(next.promise)
        .mockReturnValueOnce(stale.promise);
      render(<IncomingSessionConsentHost />);
      await waitFor(() => expect(adapter.presentIncomingConsent).toHaveBeenCalledExactlyOnceWith("session-1", "7"));
      await act(async () => {
        next.resolve({ ok: true, value: subscription({ events: [], pending_sessions: [{ ...current }], cursor_state: "reset_required", poll_after_ms: 0 }) });
      });
      await waitFor(() => expect(adapter.subscribeSessionEvents).toHaveBeenCalledTimes(3));
      expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
      expect(adapter.showWindow).not.toHaveBeenCalled();
      await act(async () => {
        prompt.resolve({ ok: true, value: { ...current, authorization_state: "denied" } });
      });
      await act(async () => {
        stale.resolve({ ok: true, value: subscription({ events: [], pending_sessions: [current], cursor_state: "reset_required" }) });
      });
      expect(adapter.presentIncomingConsent).toHaveBeenCalledTimes(1);
      expect(adapter.respondToConsent).not.toHaveBeenCalled();
      expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    } finally { userAgent.mockRestore(); }
  });

  it("dismisses a request already answered in the resident Agent without opening a second form", async () => {
    vi.useFakeTimers();
    const userAgent = vi.spyOn(navigator, "userAgent", "get").mockReturnValue("Windows NT 10.0");
    try {
      const current = makeSession();
      adapter.subscribeSessionEvents.mockResolvedValueOnce({
        ok: true, value: subscription({ events: [], pending_sessions: [current] }),
      });
      adapter.presentIncomingConsent
        .mockResolvedValueOnce({ ok: false, error: { code: "E_NATIVE_CONSENT_BUSY", message: "Already presenting" } })
        .mockResolvedValueOnce({ ok: false, error: { code: "E_NATIVE_CONSENT_RESOLVED", message: "Already answered" } });
      render(<IncomingSessionConsentHost />);
      await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      expect(adapter.presentIncomingConsent).toHaveBeenCalledTimes(1);
      await act(async () => { await vi.advanceTimersByTimeAsync(500); });
      expect(adapter.presentIncomingConsent).toHaveBeenCalledTimes(2);
      expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
      expect(adapter.respondToConsent).not.toHaveBeenCalled();
      expect(adapter.showWindow).not.toHaveBeenCalled();
    } finally { userAgent.mockRestore(); }
  });

  it("requires a fresh native decision after an Agent error", async () => {
    const userAgent = vi.spyOn(navigator, "userAgent", "get").mockReturnValue("Windows NT 10.0");
    try {
      adapter.subscribeSessionEvents.mockResolvedValueOnce({ ok: true, value: subscription({ events: [], pending_sessions: [makeSession()] }) });
      adapter.presentIncomingConsent.mockResolvedValueOnce({ ok: false, error: { code: "E_PRODUCT_DESKTOP_CONSENT_DENIED", message: "Agent unavailable" } })
        .mockImplementationOnce(() => new Promise(() => undefined));
      render(<IncomingSessionConsentHost />);
      expect(await screen.findByText(/Agent unavailable/)).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "同意本次连接" })).not.toBeInTheDocument();
      await userEvent.click(screen.getByRole("button", { name: "重新显示系统授权窗口" }));
      expect(adapter.presentIncomingConsent).toHaveBeenCalledTimes(2);
      expect(adapter.respondToConsent).not.toHaveBeenCalled();
    } finally { userAgent.mockRestore(); }
  });

  it("stops safely when an in-flight poll resolves after teardown", async () => {
    const poll = deferred<{ ok: true; value: SessionEventSubscription }>();
    adapter.subscribeSessionEvents.mockReturnValueOnce(poll.promise);
    const view = render(<IncomingSessionConsentHost />);
    await waitFor(() => {
      expect(adapter.subscribeSessionEvents).toHaveBeenCalledTimes(1);
    });

    view.unmount();
    poll.resolve({ ok: true, value: subscription({ poll_after_ms: 0 }) });
    await Promise.resolve();
    await Promise.resolve();

    expect(adapter.getRemoteSession).not.toHaveBeenCalled();
    expect(adapter.subscribeSessionEvents).toHaveBeenCalledTimes(1);
  });

  it("mounts the consent subscriber globally at the application root", async () => {
    adapter.subscribeSessionEvents.mockImplementation(
      () => new Promise(() => undefined),
    );

    render(<App />);

    expect(screen.getByText("application route")).toBeInTheDocument();
    await waitFor(() => {
      expect(adapter.subscribeSessionEvents).toHaveBeenCalledTimes(1);
    });
  });

  it("does not subscribe from a controller display window", async () => {
    windowApi.getLabel.mockResolvedValue("remote-display-session-1");

    render(<IncomingSessionConsentHost />);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(adapter.subscribeSessionEvents).not.toHaveBeenCalled();
  });

  it("waits for the primary window identity before presenting any requests", async () => {
    vi.useFakeTimers();
    windowApi.getLabel.mockResolvedValueOnce(null).mockResolvedValueOnce("main");
    adapter.subscribeSessionEvents.mockImplementation(() => new Promise(() => undefined));
    render(<IncomingSessionConsentHost />);
    await act(async () => { await vi.advanceTimersByTimeAsync(1); });
    expect(adapter.subscribeSessionEvents).not.toHaveBeenCalled();
    await act(async () => { await vi.advanceTimersByTimeAsync(250); });
    expect(adapter.subscribeSessionEvents).toHaveBeenCalledTimes(1);
  });
});
