import { act, fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { RemoteSessionSnapshot } from "../adapters/tauri/types";
import { createConnectionHistoryRecorder, recordConnectionSnapshot } from "../services/connectionHistoryService";
import { ConnectionsPage } from "./ConnectionsPage";

vi.mock("./ThemeContext", () => ({ useTheme: () => ({ isDark: false }) }));
vi.mock("./deviceData", () => ({
  useDevices: () => ({ devices: [], loading: false, error: null }),
}));

const snapshot = (state: RemoteSessionSnapshot["presentation_state"]): RemoteSessionSnapshot => ({
  session_id: "verified-session",
  role: "controller",
  peer_device_id: "real-peer-42",
  peer_key_id: "key",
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

describe("ConnectionsPage", () => {
  beforeEach(() => localStorage.clear());

  it("starts empty and updates from a confirmed streaming session", () => {
    render(<ConnectionsPage />);
    expect(screen.getByText("暂无真实连接记录")).toBeInTheDocument();
    expect(screen.queryByText("办公室电脑")).not.toBeInTheDocument();

    act(() => recordConnectionSnapshot(snapshot("streaming"), 60_000));
    expect(screen.queryByText("暂无真实连接记录")).not.toBeInTheDocument();
    expect(screen.getAllByText("real-peer-42").length).toBeGreaterThan(0);

    expect(screen.getByText(/未记录路径/)).toBeInTheDocument();
    act(() => recordConnectionSnapshot({ ...snapshot("streaming"), route_kind: "webrtc_direct" }, 61_000));
    expect(screen.getByText(/WebRTC P2P 直连/)).toBeInTheDocument();
    expect(screen.queryByText(/路径确认于/)).not.toBeInTheDocument();
    act(() => recordConnectionSnapshot({
      ...snapshot("streaming"), route_kind: "webrtc_relay", updated_at_ms: 3,
    }, 62_000));
    expect(screen.getByText(/TURN 中继/)).toBeInTheDocument();

    act(() => recordConnectionSnapshot(snapshot("closed"), 360_000));
    expect(screen.getByText("5分钟")).toBeInTheDocument();
  });

  it("exports the verified route with the session ID", async () => {
    recordConnectionSnapshot({ ...snapshot("streaming"), route_kind: "webrtc_direct" }, 60_000);
    await createConnectionHistoryRecorder(async () => undefined, () => false).recordPage([{
      session_id: "verified-session", sequence: "1", timestamp_ms: 1,
      event: { kind: "route_changed", state: "connected", route: "webrtc_direct" },
    }]);
    const createUrl = vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:rdesk-test");
    const click = vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {});
    try {
      render(<ConnectionsPage />);
      fireEvent.click(screen.getByRole("button", { name: "导出" }));
      const csv = await (createUrl.mock.calls[0]?.[0] as Blob).text();
      expect(csv).toContain("session_id,device_id,direction,started_at,ended_at,route_kind,route_verified_at");
      expect(csv).toContain('"verified-session","real-peer-42","controller","1970-01-01T00:01:00.000Z","","webrtc_direct","1970-01-01T00:00:00.001Z"');
    } finally {
      createUrl.mockRestore();
      click.mockRestore();
    }
  });
});
