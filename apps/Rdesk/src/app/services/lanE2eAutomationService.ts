import type {
  AdapterResult,
  AdaptiveMediaConfig,
  AuditEventPageV2,
  AuditEventsQueryV2,
  CaptureSource,
  CaptureSourceSelection,
  DisplayMode,
  DisplayModeChange,
  LanDiscoverySnapshot,
  LanPeerInfo,
  MediaPipelineSnapshot,
  MediaStageMetrics,
  MediaProfile,
  MediaAdaptationSnapshot,
  ProbeSnapshot,
  RemoteSessionRequest,
  RemoteSessionSnapshot,
  RemoteDisplayWindowContext,
  RouteEvidence,
  RuntimeSnapshot,
  SessionRuntimeSnapshot,
  ControlInputAccepted,
  ControlInputEvent,
  TrustedDeviceSnapshot,
} from "../adapters/tauri";
import {
  evaluateProfileProbe,
  type CapabilityProfile,
  type ProfileProbeResult,
} from "./capabilityMatrix";

export type LanE2EStatus = "running" | "completed" | "failed" | "skipped";

export type CrossDeviceScenarioId =
  | "lan.e2e.remote_display"
  | "cross.e2e.discovery"
  | "cross.e2e.remote_display_smoke"
  | "cross.e2e.secure_remote_display"
  | "cross.e2e.input_control"
  | "cross.e2e.media_profile"
  | "cross.fault.recovery";

export type CrossDeviceFaultType =
  | "network.pause_peer"
  | "renderer.detach_surface";

export interface CrossDeviceFaultPlan {
  type: CrossDeviceFaultType;
  durationMs?: number;
  note?: string;
}

export interface CrossDeviceFaultEvent {
  type: CrossDeviceFaultType;
  status: "injected" | "unsupported" | "failed";
  timestamp: number;
  message?: string;
}

export type LanE2EFailureReason =
  | "service_unhealthy"
  | "local_device_registration_failed"
  | "peer_not_found"
  | "peer_version_mismatch"
  | "peer_not_ready"
  | "peer_pairing_required"
  | "user_consent_required"
  | "session_start_failed"
  | "capture_source_failed"
  | "display_mode_failed"
  | "receiver_start_failed"
  | "display_window_failed"
  | "control_input_unsupported"
  | "control_input_failed"
  | "fault_injection_unsupported"
  | "fault_injection_failed"
  | "no_remote_frames"
  | "media_profile_mismatch"
  | "profile_downgraded"
  | "performance_threshold"
  | "runtime_error"
  | "stop_failed";

export interface LanE2EStageEvent {
  stage: "preflight" | "pairing" | "session" | "capture_source" | "display_mode" | "adaptation" | "receiver" | "display" | "control" | "fault" | "sample" | "assert" | "cleanup";
  status: "started" | "completed" | "failed" | "skipped";
  timestamp: number;
  error?: string;
}

export interface LanE2EMetricSample {
  timestamp: number;
  intervalMs: number;
  framesDecoded: number;
  framesDropped: number;
  renderFramesPresented: number;
  renderQueueReplacements: number;
  repeatedLatestFrames: number;
  reliableHolRecoveries: number;
  observedFps?: number;
  observedRenderFps?: number;
  queueDepth: number;
  receiveStall: boolean;
  renderStall: boolean;
  receiverMessageWaitP99Ms?: number;
  receiverMessageWaitMaxMs?: number;
  renderPresentGapP99Ms?: number;
  renderPresentGapMaxMs?: number;
  estimatedFrameAgeP99Ms?: number;
  estimatedFrameAgeMaxMs?: number;
  relativeFrameAgeP99Ms?: number;
  relativeFrameAgeMaxMs?: number;
}

export interface LanE2EJankEvent {
  timestamp: number;
  kind: "receive_stall" | "render_stall" | "render_queue_burst" | "quic_hol_recovery";
  intervalMs: number;
  count: number;
  detail?: string;
}

export interface LanE2EAutomationOptions {
  scenarioId?: CrossDeviceScenarioId;
  targetDeviceId?: string;
  transportKind?: "quic" | "webrtc";
  timeoutMs?: number;
  sampleIntervalMs?: number;
  minSampleDurationMs?: number;
  minDecodedFrames?: number;
  minFps?: number;
  minRenderFps?: number;
  stopOnComplete?: boolean;
  requestedProfile?: MediaProfile;
  displayModePolicy?: "none" | "temporary" | "required";
  preferredCaptureSourceId?: string;
  preferredCaptureSourceKind?: string;
  preferredRenderDisplaySourceId?: string;
  expectedPeerBuildId?: string;
  renderProfileCap?: boolean;
  renderDisplay?: boolean;
  /** Explicit input test opt-in; the secure display baseline only requests screen.view. */
  verifyControlInput?: boolean;
  adaptive?: boolean;
  adaptiveConfig?: AdaptiveMediaConfig;
  faultPlan?: CrossDeviceFaultPlan;
  createSessionId?: () => string;
  now?: () => number;
}

export interface LanE2EAutomationReport {
  status: LanE2EStatus;
  scenarioId: CrossDeviceScenarioId;
  sessionId?: string;
  controllerDeviceId?: string | null;
  peer?: LanPeerInfo;
  displayWindow?: RemoteDisplayWindowContext;
  captureSource?: CaptureSource;
  captureSourceSelection?: CaptureSourceSelection;
  displayModeChange?: DisplayModeChange;
  sessionSnapshot?: SessionRuntimeSnapshot;
  probeSnapshot?: ProbeSnapshot;
  mediaPipelineSnapshot?: MediaPipelineSnapshot;
  mediaAdaptationSnapshot?: MediaAdaptationSnapshot;
  profileProbeResult?: ProfileProbeResult;
  controlInputAck?: ControlInputAccepted;
  secureSessionEvidence?: SecureSessionEvidence;
  auditEventIds?: string[];
  requestedProfile?: MediaProfile;
  faultPlan?: CrossDeviceFaultPlan;
  faultEvents: CrossDeviceFaultEvent[];
  validationMode: "quic_datagram" | "webrtc_rtp";
  dataPlaneVerified: boolean;
  mediaVerified: boolean;
  sampleDurationMs: number;
  sampleFramesDecoded: number;
  sampleFramesDropped: number;
  sampleSequenceGapDrops?: number;
  sampleDecodeErrorDrops?: number;
  sampleTransientDrops?: number;
  sampleFpsElapsedMs?: number;
  sampleFpsTargetDurationMs?: number;
  sampleObservedFps?: number;
  sampleObservedFpsAtTargetDuration?: number;
  firstFrameAt?: number;
  firstFrameTimeMs?: number;
  firstPresentedFrameTimeMs?: number;
  maxZeroFrameWindowAfterFirstFrameMs?: number;
  sampleRenderFramesPresented: number;
  sampleObservedRenderFps?: number;
  sampleObservedRenderFpsAtTargetDuration?: number;
  sampleRenderQueueReplacements?: number;
  sampleRenderPresentSkips?: number;
  metricSeries?: LanE2EMetricSample[];
  jankEvents?: LanE2EJankEvent[];
  thresholds: {
    minSampleDurationMs: number;
    minDecodedFrames: number;
    minFps: number;
    minRenderFps?: number;
  };
  failureReason?: LanE2EFailureReason;
  errorMessage?: string;
  startedAt: number;
  finishedAt: number;
  stages: LanE2EStageEvent[];
}

export interface SecureSessionEvidence {
  trustedIdentityVerified: boolean;
  authorizationGranted: boolean;
  authorizationBasis: "consent" | "unattended" | null;
  scopeAuthorized: boolean;
  selectedRoute: string | null;
  quicPeerAuthenticated: boolean;
  realFramesVerified: boolean;
  authorizedInputVerified: boolean;
  cleanupCompleted: boolean;
}

interface SecureAuthorityBinding {
  peerKeyId: string;
  peerKeyEpoch: string;
  policyRevision: string;
  trustRevision: string;
  transportFingerprintSha256: string;
  authorizationBasis: "consent" | "unattended";
}

export interface LanE2EAutomationCommands {
  serviceBootstrapIfNeeded(): Promise<AdapterResult<boolean>>;
  serviceWaitForHealthy(timeoutSecs?: number): Promise<AdapterResult<boolean>>;
  ipcRuntimeSnapshot(): Promise<AdapterResult<RuntimeSnapshot>>;
  getHardwareInfo(): Promise<AdapterResult<LanE2EHardwareInfo>>;
  ipcRegisterDevice(deviceId: string, deviceName: string): Promise<AdapterResult<string>>;
  ipcRefreshLanDiscovery(): Promise<AdapterResult<LanDiscoverySnapshot>>;
  ipcStartLanRemoteSession(
    sessionId: string,
    targetDeviceId: string,
    transportKind: string,
    requestedProfile?: MediaProfile
  ): Promise<AdapterResult<string>>;
  ipcRequestRemoteSession?(
    request: RemoteSessionRequest
  ): Promise<AdapterResult<RemoteSessionSnapshot>>;
  ipcGetRemoteSession?(
    sessionId: string
  ): Promise<AdapterResult<RemoteSessionSnapshot>>;
  ipcGetRouteEvidence?(
    sessionId: string
  ): Promise<AdapterResult<RouteEvidence>>;
  ipcListTrustedDevices?(
    includeRevoked?: boolean
  ): Promise<AdapterResult<TrustedDeviceSnapshot[]>>;
  ipcUpdateMediaProfile?(
    sessionId: string,
    requestedProfile: MediaProfile
  ): Promise<AdapterResult<unknown>>;
  ipcConfigureMediaAdaptation?(
    sessionId: string,
    config: AdaptiveMediaConfig
  ): Promise<AdapterResult<MediaAdaptationSnapshot>>;
  ipcListRemoteCaptureSources(
    sessionId: string,
    includePreviews: boolean,
    limit?: number
  ): Promise<AdapterResult<CaptureSource[]>>;
  ipcSelectRemoteCaptureSource(
    sessionId: string,
    sourceId: string
  ): Promise<AdapterResult<CaptureSourceSelection>>;
  ipcListRemoteDisplayModes?(sessionId: string): Promise<AdapterResult<DisplayMode[]>>;
  ipcSetRemoteDisplayMode?(
    sessionId: string,
    mode: DisplayMode,
    restoreAfterSession: boolean
  ): Promise<AdapterResult<DisplayModeChange>>;
  ipcRestoreRemoteDisplayMode?(sessionId: string): Promise<AdapterResult<DisplayModeChange>>;
  ipcStartReceiver(sessionId: string): Promise<AdapterResult<string>>;
  openRemoteDisplayWindow(params: {
    sessionId: string;
    preferredDisplaySourceId?: string;
    avoidCaptureSourceId?: string;
    captureSourceId?: string;
    requestedProfile?: MediaProfile;
  }): Promise<AdapterResult<RemoteDisplayWindowContext>>;
  ipcSendControlInput?(
    sessionId: string,
    event: ControlInputEvent
  ): Promise<AdapterResult<ControlInputAccepted>>;
  ipcGetAuditEventsV2?(
    query: AuditEventsQueryV2
  ): Promise<AdapterResult<AuditEventPageV2>>;
  ipcSessionSnapshot(sessionId: string): Promise<AdapterResult<SessionRuntimeSnapshot>>;
  ipcProbeSnapshot(sessionId: string): Promise<AdapterResult<ProbeSnapshot>>;
  ipcMediaPipelineSnapshot(sessionId: string): Promise<AdapterResult<MediaPipelineSnapshot>>;
  crossE2EInjectFault?(
    sessionId: string,
    faultPlan: CrossDeviceFaultPlan
  ): Promise<AdapterResult<string>>;
  ipcStopSession(sessionId: string): Promise<AdapterResult<string>>;
}

export interface LanE2EHardwareInfo {
  motherboard_serial: string;
  hostname: string;
  os_type: string;
  os_version: string;
  cpu_info: {
    name: string;
    vendor_id: string;
    cores: number;
    max_frequency_mhz?: number | null;
  };
  total_memory_mb: number;
  gpu_info: Array<{
    name: string;
    vendor: string;
    memory_mb?: number | null;
  }>;
}

const DEFAULT_TIMEOUT_MS = 10_000;
const DEFAULT_SAMPLE_INTERVAL_MS = 500;
const DEFAULT_MIN_DECODED_FRAMES = 1;
const DEFAULT_MIN_FPS = 1;
const DEFAULT_MIN_SAMPLE_DURATION_MS = 0;
const QUIC_DATAGRAM_MEDIA_CAPABILITY = "quic_datagram";
const QUIC_2K144_MEDIA_CAPABILITY = "quic_datagram_2k144";
const QUIC_DATAGRAM_MEDIA_V2_CAPABILITY = "quic_datagram_media_v2";
const QUIC_DATAGRAM_MEDIA_V3_CAPABILITY = "quic_datagram_media_v3";
const MEDIA_PROFILE_CONTROL_CAPABILITY = "media_profile_control_v1";
const AUTHENTICATED_INPUT_TRANSPORT_CAPABILITY = "input_control_v2";
const KEYBOARD_MOUSE_CONTROL_CAPABILITY = "control.keyboard_mouse";
interface RequiredPlatformMediaCapabilityProfile {
  id: "windows" | "macos_hevc" | "macos_h264" | "linux";
  platform: "windows" | "macos" | "linux";
  label: string;
  verifyHint: string;
  capabilities: string[][];
}

const REQUIRED_PLATFORM_MEDIA_CAPABILITY_PROFILES: RequiredPlatformMediaCapabilityProfile[] = [
  {
    id: "windows",
    platform: "windows",
    label: "Windows",
    verifyHint: "verify DXGI/NVENC/NVDEC/D3D11 native support",
    capabilities: [
      ["dxgi_capture", "capture.dxgi"],
      ["nvenc_h264", "encode.nvenc_h264"],
      ["nvdec", "decode.nvdec"],
      ["d3d11_native_render", "render.d3d11"],
    ],
  },
  {
    id: "macos_hevc",
    platform: "macos",
    label: "macOS HEVC",
    verifyHint: "verify ScreenCaptureKit/VideoToolbox HEVC/Metal native support",
    capabilities: [
      ["macos_capture", "capture.macos"],
      ["videotoolbox_hevc", "encode.videotoolbox_hevc"],
      ["decode.videotoolbox_hevc"],
      ["media.hevc_main_420_8bit"],
      ["macos_native_render", "render.macos"],
    ],
  },
  {
    id: "macos_h264",
    platform: "macos",
    label: "macOS H.264",
    verifyHint: "verify ScreenCaptureKit/VideoToolbox H.264/Metal native support",
    capabilities: [
      ["macos_capture", "capture.macos"],
      ["videotoolbox_h264", "encode.videotoolbox_h264"],
      ["decode.videotoolbox_h264"],
      ["macos_native_render", "render.macos"],
    ],
  },
  {
    id: "linux",
    platform: "linux",
    label: "Linux",
    verifyHint: "verify PipeWire/Linux decode/native render support",
    capabilities: [
      ["pipewire_capture", "capture.linux"],
      ["software_decode", "decode.software", "software"],
    ],
  },
];
const DEFAULT_LAN_HEVC_MEDIA_PROFILE: MediaProfile = {
  width: 2560,
  height: 1600,
  fps: 165,
  bitrate_mbps: 80,
  codec: "hevc",
  codec_profile: "main",
  bit_depth: 8,
  chroma_subsampling: "4:2:0",
  pixel_format: "nv12",
  hdr_enabled: false,
  color_mode: "full",
  color_pipeline: "sdr8",
};
const DEFAULT_LAN_H264_FALLBACK_MEDIA_PROFILE: MediaProfile = {
  width: 2560,
  height: 1600,
  fps: 165,
  bitrate_mbps: 80,
  codec: "h264",
  color_mode: "full",
  color_pipeline: "sdr8",
};
const DEFAULT_LAN_MACOS_HEVC_MEDIA_PROFILE: MediaProfile = {
  width: 2560,
  height: 1440,
  fps: 144,
  bitrate_mbps: 40,
  codec: "hevc",
  codec_profile: "main",
  bit_depth: 8,
  chroma_subsampling: "4:2:0",
  pixel_format: "nv12",
  hdr_enabled: false,
  color_mode: "full",
  color_pipeline: "sdr8",
};
const DEFAULT_LAN_MACOS_H264_MEDIA_PROFILE: MediaProfile = {
  width: 2560,
  height: 1440,
  fps: 144,
  bitrate_mbps: 80,
  codec: "h264",
  color_mode: "full",
  color_pipeline: "sdr8",
};
const ADAPTIVE_STARTUP_SAFE_MIN_FPS = 120;
const ADAPTIVE_STARTUP_SAFE_MIN_BITRATE_MBPS = 80;
const ADAPTIVE_STARTUP_SAFE_BITRATE_RATIO = 0.8;
const SAMPLE_DURATION_TOLERANCE_MS = 250;
const REMOTE_DISPLAY_SURFACE_ATTACH_TIMEOUT_MS = 10_000;
const REMOTE_DISPLAY_SURFACE_ATTACH_POLL_MS = 100;
const SECURE_ROUTE_EVIDENCE_MAX_AGE_MS = 30_000;
const SECURE_ROUTE_EVIDENCE_FUTURE_SKEW_MS = 5_000;
const SECURE_AUDIT_PAGE_LIMIT = 64;
const SECURE_AUDIT_MAX_PAGES = 32;
const INPUT_CONTROL_ACK_PROBE_EVENT: ControlInputEvent = {
  kind: "mouse_move",
  x: 1,
  y: 1,
};

export async function runLanE2EAutomation(
  commands: LanE2EAutomationCommands,
  options: LanE2EAutomationOptions = {}
): Promise<LanE2EAutomationReport> {
  const now = options.now ?? Date.now;
  const startedAt = now();
  const stages: LanE2EStageEvent[] = [];
  const scenarioId = options.scenarioId ?? "lan.e2e.remote_display";
  const faultEvents: CrossDeviceFaultEvent[] = [];
  const sampleIntervalMs = options.sampleIntervalMs ?? DEFAULT_SAMPLE_INTERVAL_MS;
  const timeoutMs = options.timeoutMs ?? DEFAULT_TIMEOUT_MS;
  const minSampleDurationMs = options.minSampleDurationMs ?? DEFAULT_MIN_SAMPLE_DURATION_MS;
  const sampleDurationToleranceMs = sampleDurationToleranceFor(minSampleDurationMs);
  const sampleWindowTimeoutMs = Math.max(
    timeoutMs,
    minSampleDurationMs + sampleIntervalMs + sampleDurationToleranceMs
  );
  const minDecodedFrames = options.minDecodedFrames ?? DEFAULT_MIN_DECODED_FRAMES;
  const minFps = options.minFps ?? DEFAULT_MIN_FPS;
  const minRenderFps = options.minRenderFps;
  const stopOnComplete = options.stopOnComplete ?? true;
  const transportKind = options.transportKind ?? "quic";
  const displayModePolicy = options.displayModePolicy ?? "none";
  const renderProfileCapEnabled = options.renderProfileCap ?? true;
  const renderDisplayEnabled = options.renderDisplay ?? true;
  const secureRemoteDisplayScenario =
    scenarioId === "cross.e2e.secure_remote_display";
  const verifyControlInput = secureRemoteDisplayScenario && options.verifyControlInput === true;
  const secureRequiredScopes: RemoteSessionSnapshot["requested_scopes"] = verifyControlInput
    ? ["screen.view", "input.pointer", "input.keyboard"]
    : ["screen.view"];
  const requestMediaProfile = shouldRequestMediaProfile(scenarioId, transportKind);
  let requestedProfile = options.requestedProfile;
  const validationMode = transportKind === "webrtc" ? "webrtc_rtp" : "quic_datagram";
  let sessionId: string | undefined;
  let peer: LanPeerInfo | undefined;
  let displayWindow: RemoteDisplayWindowContext | undefined;
  let captureSource: CaptureSource | undefined;
  let captureSourceSelection: CaptureSourceSelection | undefined;
  let lastReportedCaptureSourceId: string | undefined;
  let captureSourceMetadataMissingReported = false;
  let displayModeChange: DisplayModeChange | undefined;
  let sessionSnapshot: SessionRuntimeSnapshot | undefined;
  let probeSnapshot: ProbeSnapshot | undefined;
  let mediaPipelineSnapshot: MediaPipelineSnapshot | undefined;
  let mediaAdaptationSnapshot: MediaAdaptationSnapshot | undefined;
  let profileProbeResult: ProfileProbeResult | undefined;
  let controlInputAck: ControlInputAccepted | undefined;
  const auditEventIds: string[] = [];
  const secureSessionEvidence: SecureSessionEvidence | undefined =
    secureRemoteDisplayScenario
      ? {
          trustedIdentityVerified: false,
          authorizationGranted: false,
          authorizationBasis: null,
          scopeAuthorized: false,
          selectedRoute: null,
          quicPeerAuthenticated: false,
          realFramesVerified: false,
          authorizedInputVerified: false,
          cleanupCompleted: false,
        }
      : undefined;
  let controllerDeviceId: string | null | undefined;
  let sessionStarted = false;
  let sampleDurationMs = 0;
  let sampleFramesDecoded = 0;
  let sampleFramesDropped = 0;
  let sampleSequenceGapDrops: number | undefined;
  let sampleDecodeErrorDrops: number | undefined;
  let sampleTransientDrops: number | undefined;
  let sampleFpsElapsedMs: number | undefined;
  let sampleFpsTargetDurationMs: number | undefined;
  let sampleObservedFps: number | undefined;
  let sampleObservedFpsAtTargetDuration: number | undefined;
  let firstFrameAt: number | undefined;
  let firstFrameTimeMs: number | undefined;
  let firstPresentedFrameTimeMs: number | undefined;
  let maxZeroFrameWindowAfterFirstFrameMs: number | undefined;
  let lastFrameProgressAt: number | undefined;
  let lastFrameProgressDecodedCount = 0;
  let sampleRenderFramesPresented = 0;
  let sampleObservedRenderFps: number | undefined;
  let sampleObservedRenderFpsAtTargetDuration: number | undefined;
  let sampleRenderQueueReplacements: number | undefined;
  let sampleRenderPresentSkips: number | undefined;
  const metricSeries: LanE2EMetricSample[] = [];
  const jankEvents: LanE2EJankEvent[] = [];
  let lastMetricCounters:
    | {
        timestamp: number;
        framesDecoded: number;
        framesDropped: number;
        renderPresentedFrames: number;
        renderQueueReplacements: number;
        repeatedLatestFrames: number;
        reliableHolRecoveries: number;
      }
    | undefined;
  let renderCappedProfileApplied = false;
  let sampleFpsBaselineDeferred = false;
  let sampleFpsBaseline:
    | {
        framesDecoded: number;
        framesDropped: number;
        sequenceGapDrops: number;
        decodeErrorDrops: number;
        transientDrops: number;
        renderPresentedFrames: number;
        renderQueueReplacements: number;
        renderPresentSkips: number;
        sampleDurationMs: number;
      }
    | undefined;
  let terminalReport: LanE2EAutomationReport | undefined;
  let secureAuthorityBinding: SecureAuthorityBinding | undefined;
  let sessionStartRequestedAt: number | undefined;

  const stage = (
    event: LanE2EStageEvent["stage"],
    status: LanE2EStageEvent["status"],
    error?: string
  ) => {
    stages.push({ stage: event, status, timestamp: now(), error });
  };

  const finish = (
    status: LanE2EStatus,
    failureReason?: LanE2EFailureReason,
    errorMessage?: string
  ): LanE2EAutomationReport => {
    terminalReport = {
      status,
      scenarioId,
      sessionId,
      controllerDeviceId,
      peer,
      displayWindow,
      captureSource,
      captureSourceSelection,
      displayModeChange,
      sessionSnapshot,
      probeSnapshot,
      mediaPipelineSnapshot,
      mediaAdaptationSnapshot,
      profileProbeResult,
      controlInputAck,
      secureSessionEvidence,
      auditEventIds,
      requestedProfile,
      faultPlan: options.faultPlan,
      faultEvents,
      validationMode,
      dataPlaneVerified:
        status === "completed" && scenarioRequiresMediaPipeline(scenarioId),
      mediaVerified:
        status === "completed" &&
        scenarioRequiresMediaPipeline(scenarioId) &&
        (validationMode === "webrtc_rtp" || profileProbeResult?.status === "passed"),
      sampleDurationMs,
      sampleFramesDecoded,
      sampleFramesDropped,
      sampleSequenceGapDrops,
      sampleDecodeErrorDrops,
      sampleTransientDrops,
      sampleFpsElapsedMs,
      sampleFpsTargetDurationMs,
      sampleObservedFps,
      sampleObservedFpsAtTargetDuration,
      firstFrameAt,
      firstFrameTimeMs,
      firstPresentedFrameTimeMs,
      maxZeroFrameWindowAfterFirstFrameMs,
      sampleRenderFramesPresented,
      sampleObservedRenderFps,
      sampleObservedRenderFpsAtTargetDuration,
      sampleRenderQueueReplacements,
      sampleRenderPresentSkips,
      metricSeries,
      jankEvents,
      thresholds: {
        minSampleDurationMs,
        minDecodedFrames,
        minFps,
        minRenderFps,
      },
      failureReason,
      errorMessage,
      startedAt,
      finishedAt: now(),
      stages,
    };
    return terminalReport;
  };

  try {
    stage("preflight", "started");
    if (secureRemoteDisplayScenario) {
      const incompatibleOption =
        transportKind !== "quic"
          ? "Secure LAN remote display requires QUIC"
          : !stopOnComplete
            ? "Secure LAN remote display requires authoritative cleanup"
            : !verifyControlInput && displayModePolicy !== "none"
              ? "Screen-view-only baseline requires displayModePolicy=none"
            : !renderDisplayEnabled
              ? "Secure LAN remote display requires native presentation"
              : null;
      if (incompatibleOption) {
        stage("preflight", "failed", incompatibleOption);
        return finish("failed", "runtime_error", incompatibleOption);
      }
    }
    await unwrap(commands.serviceBootstrapIfNeeded(), "service_unhealthy");
    await unwrap(commands.serviceWaitForHealthy(10), "service_unhealthy");
    const runtime = await unwrap(commands.ipcRuntimeSnapshot(), "service_unhealthy");
    if (secureRemoteDisplayScenario && (!runtime.is_registered || !runtime.device_id?.trim())) {
      const message = "请先在正式客户端初始化本机设备身份，再启动屏幕查看测试；性能脚本不会调用旧设备注册接口。";
      stage("preflight", "skipped", message);
      return finish("skipped", "local_device_registration_failed", message);
    }
    controllerDeviceId = await ensureLocalDeviceRegistered(commands, runtime, now);
    const peerSelection = await waitForLanPeer(
      commands,
      options.targetDeviceId,
      transportKind,
      timeoutMs,
      sampleIntervalMs,
      scenarioRequiresReadyPeer(scenarioId)
    );
    const selectedPeer = peerSelection.peer;
    peer = selectedPeer;
    if (peerSelection.failureReason) {
      if (secureRemoteDisplayScenario && selectedPeer && !selectedPeer.p2p_available) {
        const message = "等待用户在双方正式客户端的“设备 → 局域网配对”中核对并确认对端；服务尚未投影可用的可信 P2P 设备。";
        stage("pairing", "skipped", message);
        return finish("skipped", "peer_pairing_required", message);
      }
      stage("preflight", "failed", peerSelection.message);
      return finish("failed", peerSelection.failureReason, peerSelection.message);
    }
    if (!selectedPeer) {
      stage("preflight", "failed", "No LAN peer available");
      return finish("failed", "peer_not_found", "No LAN peer available");
    }
    if (
      scenarioId === "cross.e2e.input_control" ||
      verifyControlInput
    ) {
      const inputControlGate = describeInputControlPeerGate(selectedPeer, transportKind);
      if (inputControlGate) {
        stage("preflight", "failed", inputControlGate);
        return finish("failed", "peer_not_ready", inputControlGate);
      }
      if (!commands.ipcSendControlInput) {
        const message = "Cross-device input control requires ipcSendControlInput support";
        stage("control", "skipped", message);
        return finish("skipped", "control_input_unsupported", message);
      }
    }
    if (
      secureRemoteDisplayScenario &&
      (!commands.ipcRequestRemoteSession ||
        !commands.ipcGetRemoteSession ||
        !commands.ipcGetRouteEvidence ||
        !commands.ipcListTrustedDevices ||
        !commands.ipcGetAuditEventsV2)
    ) {
      const message = "Secure LAN remote display requires authoritative session and audit evidence";
      stage("preflight", "failed", message);
      return finish("failed", "runtime_error", message);
    }
    if (
      options.expectedPeerBuildId &&
      !lanBuildIdsMatch(selectedPeer.service_build_id, options.expectedPeerBuildId)
    ) {
      const actualBuild = selectedPeer.service_build_id?.trim() || "unknown";
      const message = `LAN peer build mismatch: expected ${options.expectedPeerBuildId}, got ${actualBuild}. Rebuild and restart the peer before running paired media canaries.`;
      stage("preflight", "skipped", message);
      return finish("skipped", "peer_version_mismatch", message);
    }
    if (scenarioId === "cross.e2e.discovery") {
      const discoveryGate = describeCrossDeviceDiscoveryEvidenceGate(selectedPeer);
      if (discoveryGate) {
        stage("preflight", "skipped", discoveryGate);
        return finish("skipped", "peer_not_ready", discoveryGate);
      }
    }
    stage("preflight", "completed");

    if (scenarioId === "cross.e2e.discovery") {
      stage("assert", "completed");
      return finish("completed");
    }

    if (requestMediaProfile && !options.requestedProfile) {
      requestedProfile = defaultLanMediaProfileForPeer(selectedPeer);
    }
    const sessionStartProfile =
      options.adaptive ? buildAdaptiveStartupMediaProfile(requestedProfile) : requestedProfile;
    const performanceProfileGate = describePerformanceProfilePeerGate(
      selectedPeer,
      requestedProfile,
      transportKind
    );
    if (performanceProfileGate) {
      stage("preflight", "skipped", performanceProfileGate);
      return finish("skipped", "peer_not_ready", performanceProfileGate);
    }

    if (scenarioId === "cross.fault.recovery" && !commands.crossE2EInjectFault) {
      const message = "Cross-device fault recovery requires mrd-service fault injection support";
      faultEvents.push({
        type: options.faultPlan?.type ?? "network.pause_peer",
        status: "unsupported",
        timestamp: now(),
        message,
      });
      stage("fault", "skipped", message);
      return finish("skipped", "fault_injection_unsupported", message);
    }

    stage("pairing", "started");
    sessionId = options.createSessionId?.() ?? createDefaultSessionId(selectedPeer.device_id, now());
    sessionStartRequestedAt = now();
    if (secureRemoteDisplayScenario) {
      // The service may have committed the session before a durable lifecycle
      // audit append fails. Always run the emergency stop path after an
      // attempted secure start, even when the request returns an error.
      sessionStarted = true;
      const startResult = await commands.ipcRequestRemoteSession!({
        session_id: sessionId,
        target_device_id: selectedPeer.device_id,
        access_mode: "attended",
        route_preference: "lan",
        requested_scopes: secureRequiredScopes,
        requested_profile: sessionStartProfile ?? null,
      });
      if (!startResult.ok) {
        const pending = await commands.ipcGetRemoteSession!(sessionId);
        if (pending.ok && pending.value.session_id === sessionId &&
            pending.value.peer_device_id === selectedPeer.device_id &&
            pending.value.role === "controller" &&
            pending.value.access_mode === "attended" &&
            pending.value.failure?.code === "authorization_timeout") {
          throw new LanE2ECommandError("user_consent_required", "等待被控端用户在原生同意窗口确认本次屏幕查看；尚未开始性能采样。");
        }
        throw new LanE2ECommandError("session_start_failed", startResult.error.message);
      }
      await waitForSecureSessionAuthorization(commands, {
        sessionId, peerDeviceId: selectedPeer.device_id, requiredScopes: secureRequiredScopes,
        timeoutMs, pollIntervalMs: sampleIntervalMs, now,
      }, startResult.value);
    } else {
      await unwrap(
        commands.ipcStartLanRemoteSession(
          sessionId,
          selectedPeer.device_id,
          transportKind,
          sessionStartProfile
        ),
        "session_start_failed"
      );
    }
    sessionStarted = true;
    stage("pairing", "completed");

    if (scenarioId === "cross.e2e.input_control") {
      stage("control", "started");
      controlInputAck = await runControlInputAckProbe(commands, sessionId);
      if (controlInputAck.event_count < 1) {
        const message = `Control input ACK did not confirm any events for ${sessionId}`;
        stage("control", "failed", message);
        return finish("failed", "control_input_failed", message);
      }
      stage("control", "completed");
      stage("assert", "completed");
      return finish("completed");
    }

    stage("capture_source", "started");
    if (secureRemoteDisplayScenario && !verifyControlInput) {
      stage("capture_source", "skipped", "仅屏幕查看：保留被控端已授权的默认采集源，实际源将由 sender 元数据报告；不执行采集源切换。");
    } else {
      captureSourceSelection = await selectRemoteCaptureSourceForSession(
        commands,
        sessionId,
        options.preferredCaptureSourceId,
        options.preferredCaptureSourceKind,
        requestedProfile
      );
      captureSource = captureSourceSelection.source;
      stage("capture_source", "completed");
    }

    if (displayModePolicy !== "none" && requestedProfile) {
      stage("display_mode", "started");
      const modeResult = await maybeApplyRemoteDisplayMode(
        commands,
        sessionId,
        requestedProfile,
        displayModePolicy
      );
      if (modeResult.status === "failed") {
        stage("display_mode", "failed", modeResult.error);
        return finish("failed", "display_mode_failed", modeResult.error);
      }
      if (modeResult.status === "skipped") {
        stage("display_mode", displayModePolicy === "required" ? "failed" : "skipped", modeResult.error);
        if (displayModePolicy === "required") {
          return finish("failed", "display_mode_failed", modeResult.error);
        }
      } else {
        displayModeChange = modeResult.change;
        stage("display_mode", "completed");
        if (captureSource) {
          stage("capture_source", "started");
          try {
            const refreshSourceId =
              options.preferredCaptureSourceId?.trim() ||
              displayModeChange.active?.source_id ||
              captureSource.id;
            captureSourceSelection = await selectRemoteCaptureSourceForSession(
              commands,
              sessionId,
              refreshSourceId
            );
            captureSource = captureSourceSelection.source;
            stage("capture_source", "completed");
          } catch (error) {
            const message =
              error instanceof Error
                ? error.message
                : `Remote capture source refresh failed: ${String(error)}`;
            captureSourceSelection = {
              session_id: sessionId,
              source: captureSource,
              status: "selected",
              reason: `Reused pre-display-mode source after refresh failed: ${message}`,
            };
            stage("capture_source", "skipped", captureSourceSelection.reason ?? undefined);
          }
        }
      }
    }

    if (options.adaptive) {
      stage("adaptation", "started");
      if (!commands.ipcConfigureMediaAdaptation) {
        const message = "LAN adaptive media requires ipcConfigureMediaAdaptation";
        stage("adaptation", "failed", message);
        return finish("failed", "runtime_error", message);
      }
      mediaAdaptationSnapshot = await unwrap(
        commands.ipcConfigureMediaAdaptation(
          sessionId,
          buildAdaptiveMediaConfig(requestedProfile, captureSource, options.adaptiveConfig)
        ),
        "runtime_error"
      );
      stage("adaptation", "completed");
    }

    if (renderDisplayEnabled) {
      stage("display", "started");
      displayWindow = await unwrap(
        commands.openRemoteDisplayWindow({
          sessionId,
          ...(options.preferredRenderDisplaySourceId
            ? { preferredDisplaySourceId: options.preferredRenderDisplaySourceId }
            : {}),
          ...(captureSource
            ? {
                avoidCaptureSourceId: captureSourceDisplayPlacementRef(captureSource),
                captureSourceId: captureSource.id,
              }
            : {}),
          ...(requestedProfile ? { requestedProfile } : {}),
        }),
        "display_window_failed"
      );
      if (secureRemoteDisplayScenario) {
        assertSessionScopedResponse(
          "remote display window",
          displayWindow.session_id,
          sessionId
        );
      }

      const nativeSurface = await waitForRemoteDisplayNativeSurface(
        commands,
        sessionId,
        displayWindow,
        timeoutMs,
        now,
        secureRemoteDisplayScenario
      );
      displayWindow = nativeSurface.displayWindow;
      mediaPipelineSnapshot = nativeSurface.mediaPipelineSnapshot;
      if (!nativeSurface.attached) {
        stage("display", "failed", nativeSurface.message);
        return finish("failed", "display_window_failed", nativeSurface.message);
      }
      stage("display", "completed");
    } else {
      stage("display", "skipped", "Render display disabled for diagnostics");
    }

    stage("receiver", "started");
    await unwrap(commands.ipcStartReceiver(sessionId), "receiver_start_failed");
    stage("receiver", "completed");

    if (secureRemoteDisplayScenario && secureSessionEvidence) {
      secureAuthorityBinding = await loadSecureAuthorityBinding(commands, {
        sessionId, peerDeviceId: selectedPeer.device_id, now,
        requiredScopes: secureRequiredScopes, timeoutMs, pollIntervalMs: sampleIntervalMs,
      });
      Object.assign(secureSessionEvidence, {
        trustedIdentityVerified: true, authorizationGranted: true,
        authorizationBasis: secureAuthorityBinding.authorizationBasis,
        scopeAuthorized: true, selectedRoute: "lan_quic", quicPeerAuthenticated: true,
      });
    }

    if (scenarioId === "cross.fault.recovery") {
      const faultPlan = options.faultPlan ?? { type: "network.pause_peer" as const, durationMs: 1000 };
      stage("fault", "started");
      const faultResult = await commands.crossE2EInjectFault?.(sessionId, faultPlan);
      if (!faultResult) {
        const message = "Cross-device fault injection command is unavailable";
        faultEvents.push({
          type: faultPlan.type,
          status: "unsupported",
          timestamp: now(),
          message,
        });
        stage("fault", "skipped", message);
        return finish("skipped", "fault_injection_unsupported", message);
      }
      if (!faultResult.ok) {
        const message = faultResult.error.message;
        faultEvents.push({
          type: faultPlan.type,
          status: "failed",
          timestamp: now(),
          message,
        });
        stage("fault", "failed", message);
        return finish("failed", "fault_injection_failed", message);
      }
      faultEvents.push({
        type: faultPlan.type,
        status: "injected",
        timestamp: now(),
        message: faultResult.value,
      });
      stage("fault", "completed");
    }

    stage("sample", "started");
    let deadline = now() + sampleWindowTimeoutMs;
    let sampleStartedAt = now();
    while (now() <= deadline) {
      sessionSnapshot = await unwrap(
        commands.ipcSessionSnapshot(sessionId),
        "runtime_error"
      );
      probeSnapshot = await unwrap(commands.ipcProbeSnapshot(sessionId), "runtime_error");
      mediaPipelineSnapshot = await unwrap(
        commands.ipcMediaPipelineSnapshot(sessionId),
        "runtime_error"
      );
      if (secureRemoteDisplayScenario) {
        assertSessionScopedResponse("session snapshot", sessionSnapshot.session_id, sessionId);
        assertSessionScopedResponse("probe snapshot", probeSnapshot.session_id, sessionId);
        assertSessionScopedResponse(
          "media pipeline snapshot",
          mediaPipelineSnapshot.session_id,
          sessionId
        );
        if (!verifyControlInput) {
          const sender = mediaPipelineSnapshot.sender_transport as
            | { capture_source_id?: unknown } | null | undefined;
          const actualSourceId = typeof sender?.capture_source_id === "string"
            ? sender.capture_source_id.trim() : "";
          if (actualSourceId && actualSourceId !== lastReportedCaptureSourceId) {
            lastReportedCaptureSourceId = actualSourceId;
            captureSourceMetadataMissingReported = false;
            const sources = await unwrap(commands.ipcListRemoteCaptureSources(sessionId, false, 24), "capture_source_failed");
            captureSource = sources.find(source => source.id === actualSourceId);
            if (captureSource) stage("capture_source", "completed");
            else stage("capture_source", "skipped", `Sender reports source ${actualSourceId}, but its metadata is unavailable; no source selection was performed.`);
          } else if (!actualSourceId && !captureSourceMetadataMissingReported) {
            captureSource = undefined;
            lastReportedCaptureSourceId = undefined;
            captureSourceMetadataMissingReported = true;
            stage("capture_source", "skipped", "Sender source ID is unavailable; the default capture source is unknown, and no source selection was performed.");
          }
        }
      }
      mediaAdaptationSnapshot = mediaPipelineSnapshot.adaptation ?? mediaAdaptationSnapshot;
      if (displayWindow) {
        displayWindow = syncDisplayWindowFromPipeline(displayWindow, mediaPipelineSnapshot);
      }
      const renderCappedProfile = renderProfileCapEnabled
        ? buildRenderCappedMediaProfile(
            requestedProfile,
            mediaPipelineSnapshot,
            renderCappedProfileApplied
          )
        : undefined;
      if (renderCappedProfile && commands.ipcUpdateMediaProfile && !options.adaptive) {
        await unwrap(
          commands.ipcUpdateMediaProfile(sessionId, renderCappedProfile),
          "runtime_error"
        );
        requestedProfile = renderCappedProfile;
        renderCappedProfileApplied = true;
        sampleStartedAt = now();
        deadline = sampleStartedAt + sampleWindowTimeoutMs;
        sampleDurationMs = 0;
        sampleFramesDecoded = 0;
        sampleFramesDropped = 0;
        sampleSequenceGapDrops = undefined;
        sampleDecodeErrorDrops = undefined;
        sampleTransientDrops = undefined;
        sampleFpsElapsedMs = undefined;
        sampleFpsTargetDurationMs = undefined;
        sampleObservedFps = undefined;
        sampleObservedFpsAtTargetDuration = undefined;
        firstFrameAt = undefined;
        firstFrameTimeMs = undefined;
        firstPresentedFrameTimeMs = undefined;
        maxZeroFrameWindowAfterFirstFrameMs = undefined;
        lastFrameProgressAt = undefined;
        lastFrameProgressDecodedCount = 0;
        sampleRenderFramesPresented = 0;
        sampleObservedRenderFps = undefined;
        sampleObservedRenderFpsAtTargetDuration = undefined;
        sampleRenderQueueReplacements = undefined;
        sampleRenderPresentSkips = undefined;
        metricSeries.length = 0;
        jankEvents.length = 0;
        lastMetricCounters = undefined;
        sampleFpsBaseline = undefined;
        sampleFpsBaselineDeferred = false;
        await sleep(sampleIntervalMs);
        continue;
      }
      const sampleObservedAt = now();
      sampleDurationMs = sampleObservedAt - sampleStartedAt;
      if (probeSnapshot.frames_decoded > 0) {
        if (firstFrameAt == null) {
          firstFrameAt = sampleObservedAt;
          firstFrameTimeMs = Math.max(0, sampleObservedAt - startedAt);
          maxZeroFrameWindowAfterFirstFrameMs = 0;
          lastFrameProgressAt = sampleObservedAt;
          lastFrameProgressDecodedCount = probeSnapshot.frames_decoded;
        } else if (probeSnapshot.frames_decoded > lastFrameProgressDecodedCount) {
          if (lastFrameProgressAt != null) {
            maxZeroFrameWindowAfterFirstFrameMs = Math.max(
              maxZeroFrameWindowAfterFirstFrameMs ?? 0,
              sampleObservedAt - lastFrameProgressAt
            );
          }
          lastFrameProgressAt = sampleObservedAt;
          lastFrameProgressDecodedCount = probeSnapshot.frames_decoded;
        } else if (lastFrameProgressAt != null) {
          maxZeroFrameWindowAfterFirstFrameMs = Math.max(
            maxZeroFrameWindowAfterFirstFrameMs ?? 0,
            sampleObservedAt - lastFrameProgressAt
          );
        }
      }
      const currentMetricCounters = {
        timestamp: sampleObservedAt,
        framesDecoded: probeSnapshot.frames_decoded,
        framesDropped: probeSnapshot.frames_dropped,
        renderPresentedFrames: mediaPipelineSnapshot.render_presented_frames ?? 0,
        renderQueueReplacements: mediaPipelineSnapshot.render_queue_replacements ?? 0,
        repeatedLatestFrames:
          mediaPipelineSnapshot.sender_transport?.repeated_latest_frames ?? 0,
        reliableHolRecoveries: mediaPipelineSnapshot.reliable_hol_recoveries ?? 0,
      };
      if (displayWindow && currentMetricCounters.renderPresentedFrames > 0) {
        firstPresentedFrameTimeMs ??= Math.max(0, sampleObservedAt - startedAt);
      }
      if (lastMetricCounters) {
        const intervalMs = Math.max(1, sampleObservedAt - lastMetricCounters.timestamp);
        const framesDecoded = counterDelta(
          currentMetricCounters.framesDecoded,
          lastMetricCounters.framesDecoded
        );
        const framesDropped = counterDelta(
          currentMetricCounters.framesDropped,
          lastMetricCounters.framesDropped
        );
        const renderFramesPresented = counterDelta(
          currentMetricCounters.renderPresentedFrames,
          lastMetricCounters.renderPresentedFrames
        );
        const renderQueueReplacements = counterDelta(
          currentMetricCounters.renderQueueReplacements,
          lastMetricCounters.renderQueueReplacements
        );
        const repeatedLatestFrames = counterDelta(
          currentMetricCounters.repeatedLatestFrames,
          lastMetricCounters.repeatedLatestFrames
        );
        const reliableHolRecoveries = counterDelta(
          currentMetricCounters.reliableHolRecoveries,
          lastMetricCounters.reliableHolRecoveries
        );
        const receiveStall = firstFrameAt != null && framesDecoded === 0;
        const renderStall =
          firstFrameAt != null && displayWindow != null && renderFramesPresented === 0;
        const receiverMessageWait = mediaStage(
          mediaPipelineSnapshot.stage_metrics,
          "receiver.message_wait"
        );
        const renderPresentGap = mediaStage(
          mediaPipelineSnapshot.stage_metrics,
          "render_present_gap"
        );
        const estimatedFrameAge = mediaStage(
          mediaPipelineSnapshot.stage_metrics,
          "receiver.estimated_frame_age"
        );
        const relativeFrameAge = mediaStage(
          mediaPipelineSnapshot.stage_metrics,
          "receiver.relative_frame_age"
        );
        metricSeries.push({
          timestamp: sampleObservedAt,
          intervalMs,
          framesDecoded,
          framesDropped,
          renderFramesPresented,
          renderQueueReplacements,
          repeatedLatestFrames,
          reliableHolRecoveries,
          observedFps: (framesDecoded * 1000) / intervalMs,
          observedRenderFps: (renderFramesPresented * 1000) / intervalMs,
          queueDepth: mediaPipelineSnapshot.queue_depth,
          receiveStall,
          renderStall,
          receiverMessageWaitP99Ms: finiteMetric(receiverMessageWait?.p99_ms),
          receiverMessageWaitMaxMs: finiteMetric(receiverMessageWait?.max_ms),
          renderPresentGapP99Ms: finiteMetric(renderPresentGap?.p99_ms),
          renderPresentGapMaxMs: finiteMetric(renderPresentGap?.max_ms),
          estimatedFrameAgeP99Ms: finiteMetric(estimatedFrameAge?.p99_ms),
          estimatedFrameAgeMaxMs: finiteMetric(estimatedFrameAge?.max_ms),
          relativeFrameAgeP99Ms: finiteMetric(relativeFrameAge?.p99_ms),
          relativeFrameAgeMaxMs: finiteMetric(relativeFrameAge?.max_ms),
        });
        if (receiveStall) {
          jankEvents.push({
            timestamp: sampleObservedAt,
            kind: "receive_stall",
            intervalMs,
            count: 1,
            detail: `No decoded frame progressed for ${intervalMs} ms`,
          });
        }
        if (renderStall) {
          jankEvents.push({
            timestamp: sampleObservedAt,
            kind: "render_stall",
            intervalMs,
            count: 1,
            detail: `No presented frame progressed for ${intervalMs} ms`,
          });
        }
        if (renderQueueReplacements >= 3) {
          jankEvents.push({
            timestamp: sampleObservedAt,
            kind: "render_queue_burst",
            intervalMs,
            count: renderQueueReplacements,
            detail: `${renderQueueReplacements} decoded frames replaced within one sample interval`,
          });
        }
        if (reliableHolRecoveries > 0) {
          jankEvents.push({
            timestamp: sampleObservedAt,
            kind: "quic_hol_recovery",
            intervalMs,
            count: reliableHolRecoveries,
            detail: `${reliableHolRecoveries} persistent QUIC stream reset(s)`,
          });
        }
      }
      lastMetricCounters = currentMetricCounters;
      const renderPresentedFrames = mediaPipelineSnapshot.render_presented_frames;
      const sampleFpsBaselineReady =
        !displayWindow ||
        typeof renderPresentedFrames !== "number" ||
        renderPresentedFrames > 0;
      if (!sampleFpsBaseline && !sampleFpsBaselineReady) {
        sampleFpsBaselineDeferred = true;
        await sleep(sampleIntervalMs);
        continue;
      }
      if (!sampleFpsBaseline) {
        const waitForDeltaSample = sampleFpsBaselineDeferred;
        sampleFpsBaseline = {
          framesDecoded: probeSnapshot.frames_decoded,
          framesDropped: probeSnapshot.frames_dropped,
          sequenceGapDrops: probeSnapshot.sequence_gap_drops ?? 0,
          decodeErrorDrops: probeSnapshot.decode_error_drops ?? 0,
          transientDrops: probeSnapshot.transient_drops ?? 0,
          renderPresentedFrames: renderPresentedFrames ?? 0,
          renderQueueReplacements: mediaPipelineSnapshot.render_queue_replacements ?? 0,
          renderPresentSkips: mediaPipelineSnapshot.render_present_skips ?? 0,
          sampleDurationMs,
        };
        sampleFpsBaselineDeferred = false;
        if (waitForDeltaSample) {
          await sleep(sampleIntervalMs);
          continue;
        }
      } else {
        sampleFramesDecoded = Math.max(
          0,
          probeSnapshot.frames_decoded - sampleFpsBaseline.framesDecoded
        );
        sampleFramesDropped = Math.max(
          0,
          probeSnapshot.frames_dropped - sampleFpsBaseline.framesDropped
        );
        sampleSequenceGapDrops = Math.max(
          0,
          (probeSnapshot.sequence_gap_drops ?? 0) - sampleFpsBaseline.sequenceGapDrops
        );
        sampleDecodeErrorDrops = Math.max(
          0,
          (probeSnapshot.decode_error_drops ?? 0) - sampleFpsBaseline.decodeErrorDrops
        );
        sampleTransientDrops = Math.max(
          0,
          (probeSnapshot.transient_drops ?? 0) - sampleFpsBaseline.transientDrops
        );
        sampleFpsElapsedMs =
          sampleDurationMs - sampleFpsBaseline.sampleDurationMs;
        sampleObservedFps =
          sampleFpsElapsedMs > 0
            ? (sampleFramesDecoded * 1000) / sampleFpsElapsedMs
            : undefined;
        sampleFpsTargetDurationMs =
          minSampleDurationMs > 0 &&
          isWithinSampleDurationTolerance(
            sampleFpsElapsedMs,
            minSampleDurationMs,
            sampleIntervalMs
          )
            ? minSampleDurationMs
            : undefined;
        sampleObservedFpsAtTargetDuration =
          sampleFpsTargetDurationMs != null
            ? (sampleFramesDecoded * 1000) / sampleFpsTargetDurationMs
            : undefined;
        sampleRenderFramesPresented = Math.max(
          0,
          (mediaPipelineSnapshot.render_presented_frames ?? 0) -
            sampleFpsBaseline.renderPresentedFrames
        );
        sampleObservedRenderFps =
          sampleFpsElapsedMs > 0
            ? (sampleRenderFramesPresented * 1000) / sampleFpsElapsedMs
            : undefined;
        sampleObservedRenderFpsAtTargetDuration =
          sampleFpsTargetDurationMs != null
            ? (sampleRenderFramesPresented * 1000) / sampleFpsTargetDurationMs
            : undefined;
        sampleRenderQueueReplacements = Math.max(
          0,
          (mediaPipelineSnapshot.render_queue_replacements ?? 0) -
            sampleFpsBaseline.renderQueueReplacements
        );
        sampleRenderPresentSkips = Math.max(
          0,
          (mediaPipelineSnapshot.render_present_skips ?? 0) -
            sampleFpsBaseline.renderPresentSkips
        );
      }
      const fpsForThreshold = sampleObservedFps ?? probeSnapshot.current_fps ?? 0;
      const renderFpsForThreshold =
        sampleObservedRenderFpsAtTargetDuration ?? sampleObservedRenderFps ?? 0;
      const renderThresholdRequired =
        renderDisplayEnabled &&
        displayWindow != null &&
        minSampleDurationMs > 0 &&
        minRenderFps != null;
      const renderThresholdReady =
        !renderThresholdRequired || renderFpsForThreshold >= minRenderFps;

      if (sessionSnapshot.state === "failed" || sessionSnapshot.last_error) {
        const message = sessionSnapshot.last_error ?? "LAN session entered failed state";
        stage("sample", "failed", message);
        return finish("failed", "runtime_error", message);
      }
      if (probeSnapshot.last_error) {
        stage("sample", "failed", probeSnapshot.last_error);
        return finish("failed", "runtime_error", probeSnapshot.last_error);
      }
      profileProbeResult = evaluateMediaProfileProbe(
        probeSnapshot,
        requestedProfile,
        captureSource,
        validationMode
      );
      const profileProbeFailure = describeProfileProbeFailure(profileProbeResult);
      const pipelineProfileMismatch = describeMediaPipelineProfileMismatch(
        mediaPipelineSnapshot,
        requestedProfile
      );
      const sampleReadinessDurationMs = sampleFpsBaseline
        ? sampleFpsElapsedMs ?? 0
        : sampleDurationMs;
      const sampleDurationReady = hasReachedSampleDuration(
        sampleReadinessDurationMs,
        minSampleDurationMs
      );
      if (!options.adaptive && pipelineProfileMismatch && sampleDurationReady) {
        stage("assert", "failed", pipelineProfileMismatch);
        return finish("failed", "media_profile_mismatch", pipelineProfileMismatch);
      }
      if (!options.adaptive && profileProbeFailure && sampleDurationReady) {
        const exactProfileRequired =
          scenarioRequiresExactProfileMatch(scenarioId) ||
          (requestedProfile ? requestedProfileRequiresExactColorMatch(requestedProfile) : false);
        stage("assert", exactProfileRequired ? "failed" : "skipped", profileProbeFailure);
        return finish(
          exactProfileRequired ? "failed" : "skipped",
          exactProfileRequired ? "media_profile_mismatch" : "profile_downgraded",
          profileProbeFailure
        );
      }
      if (
        !options.adaptive &&
        profileProbeResult?.status === "degraded" &&
        probeSnapshot.frames_decoded >= minDecodedFrames &&
        sampleDurationReady
      ) {
        const message =
          profileProbeResult.error ?? "Runtime media profile was downgraded by the remote source";
        stage("assert", "skipped", message);
        return finish("skipped", "profile_downgraded", message);
      }
      if (
        sessionSnapshot.receiver_active &&
        probeSnapshot.frames_decoded >= minDecodedFrames &&
        (validationMode !== "quic_datagram" || probeSnapshot.media_probe_valid === true) &&
        fpsForThreshold >= minFps &&
        renderThresholdReady &&
        sampleDurationReady
      ) {
        stage("sample", "completed");
        if (secureRemoteDisplayScenario && secureSessionEvidence) {
          const presentedFrames = mediaPipelineSnapshot.render_presented_frames ?? 0;
          const nativeFramesPresented =
            Boolean(displayWindow) &&
            remoteDisplayNativeSurfaceAttached(displayWindow!, mediaPipelineSnapshot) &&
            presentedFrames > 0 &&
            (sampleRenderFramesPresented > 0 || minSampleDurationMs === 0);
          secureSessionEvidence.realFramesVerified =
            probeSnapshot.frames_decoded > 0 &&
            (sampleFramesDecoded > 0 || minSampleDurationMs === 0) &&
            nativeFramesPresented;
          if (!secureSessionEvidence.realFramesVerified) {
            const message =
              "Secure LAN scenario did not prove decoded frames on an attached native presentation surface";
            stage("assert", "failed", message);
            return finish("failed", "no_remote_frames", message);
          }
          if (verifyControlInput) {
            stage("control", "started");
            controlInputAck = await runControlInputAckProbe(commands, sessionId);
            secureSessionEvidence.authorizedInputVerified = controlInputAck.event_count > 0;
            if (!secureSessionEvidence.authorizedInputVerified) {
              const message = `Authenticated control input ACK did not confirm any events for ${sessionId}`;
              stage("control", "failed", message);
              return finish("failed", "control_input_failed", message);
            }
            stage("control", "completed");
          }
          const finalAuthorityBinding = await loadSecureAuthorityBinding(commands, {
            sessionId,
            peerDeviceId: selectedPeer.device_id,
            now,
            requiredScopes: secureRequiredScopes, timeoutMs, pollIntervalMs: sampleIntervalMs,
          });
          assertSecureAuthorityBindingStable(
            secureAuthorityBinding,
            finalAuthorityBinding
          );
        }
        stage("assert", "completed");
        return finish("completed");
      }

      await sleep(sampleIntervalMs);
    }

    const finalFps = sampleObservedFps ?? probeSnapshot?.current_fps ?? 0;
    const finalRenderFps =
      sampleObservedRenderFpsAtTargetDuration ?? sampleObservedRenderFps ?? 0;
    const finalSampleDurationMs = sampleFpsElapsedMs ?? sampleDurationMs;
    const renderThresholdFailed =
      renderDisplayEnabled &&
      displayWindow != null &&
      minSampleDurationMs > 0 &&
      minRenderFps != null &&
      finalRenderFps < minRenderFps;
    const renderThresholdText =
      minRenderFps == null ? "not required" : `${finalRenderFps}/${minRenderFps}`;
    const message = `LAN ${formatValidationMode(validationMode)} did not reach threshold: decoded ${probeSnapshot?.frames_decoded ?? 0}/${minDecodedFrames}, fps ${finalFps}/${minFps}, render fps ${renderThresholdText}, sample ${finalSampleDurationMs}/${minSampleDurationMs} ms`;
    stage("assert", "failed", message);
    return finish(
      "failed",
      renderThresholdFailed ? "performance_threshold" : "no_remote_frames",
      message
    );
  } catch (error) {
    const mapped = error instanceof LanE2ECommandError ? error.reason : "runtime_error";
    const message = error instanceof Error ? error.message : String(error);
    const waitingForUser = mapped === "user_consent_required" || mapped === "peer_pairing_required";
    stage(stageForFailure(mapped), waitingForUser ? "skipped" : "failed", message);
    return finish(waitingForUser ? "skipped" : "failed", mapped, message);
  } finally {
    if (stopOnComplete && sessionStarted && sessionId) {
      stage("cleanup", "started");
      let cleanupSucceeded = true;
      let cleanupFailure: string | undefined;
      if (
        displayModeChange?.restore_required &&
        commands.ipcRestoreRemoteDisplayMode
      ) {
        const restoreResult = await commands.ipcRestoreRemoteDisplayMode(sessionId);
        if (!restoreResult.ok) {
          cleanupSucceeded = false;
          cleanupFailure = restoreResult.error.message;
        }
      }
      const stopResult = await commands.ipcStopSession(sessionId);
      if (!stopResult.ok) {
        cleanupSucceeded = false;
        cleanupFailure = stopResult.error.message;
      }
      if (secureSessionEvidence) {
        secureSessionEvidence.cleanupCompleted = cleanupSucceeded;
        if (cleanupSucceeded && secureSessionEvidence.authorizationGranted && commands.ipcGetAuditEventsV2) {
          try {
            auditEventIds.push(
              ...(await collectSecureLifecycleAuditIds(commands, {
                sessionId,
                controllerDeviceId,
                peerDeviceId: peer?.device_id,
                startedAtMs: sessionStartRequestedAt ?? startedAt,
                now,
              }))
            );
          } catch (error) {
            cleanupFailure =
              error instanceof Error ? error.message : String(error);
          }
        }
      }

      if (cleanupFailure) {
        stage("cleanup", "failed", cleanupFailure);
        if (secureSessionEvidence && terminalReport && terminalReport.status !== "failed") {
          terminalReport.status = "failed";
          terminalReport.failureReason = cleanupSucceeded
            ? "runtime_error"
            : "stop_failed";
          terminalReport.errorMessage = cleanupFailure;
          terminalReport.dataPlaneVerified = false;
          terminalReport.mediaVerified = false;
        }
      } else {
        stage("cleanup", "completed");
      }
    }
    if (terminalReport) terminalReport.finishedAt = now();
  }
}

function assertSessionScopedResponse(
  label: string,
  actualSessionId: string,
  expectedSessionId: string
): void {
  if (actualSessionId !== expectedSessionId) {
    throw new LanE2ECommandError(
      "runtime_error",
      `${label} belongs to ${actualSessionId}, expected ${expectedSessionId}`
    );
  }
}

function isPendingSecureAuthorization(session: RemoteSessionSnapshot): boolean {
  return ["discovered", "authenticating", "authorizing", "awaiting_local_consent"].includes(session.authorization_state);
}

async function waitForSecureSessionAuthorization(
  commands: LanE2EAutomationCommands,
  params: {
    sessionId: string;
    peerDeviceId: string;
    requiredScopes: RemoteSessionSnapshot["requested_scopes"];
    now: () => number;
    timeoutMs: number;
    pollIntervalMs: number;
    requireStreaming?: boolean;
  },
  initial?: RemoteSessionSnapshot,
): Promise<RemoteSessionSnapshot> {
  const deadline = Date.now() + Math.max(0, params.timeoutMs);
  let session = initial ?? await unwrap(commands.ipcGetRemoteSession!(params.sessionId), "runtime_error");
  const peerKeyId = session.peer_key_id;
  while (true) {
    const identityFailure =
      session.session_id !== params.sessionId ? "remote session id mismatch"
      : session.peer_device_id !== params.peerDeviceId ? "peer device id mismatch"
      : session.role !== "controller" ? "remote session role is not controller"
      : session.access_mode !== "attended" ? "requested attended consent was replaced"
      : !session.peer_key_id.trim() || session.peer_key_id !== peerKeyId ? "peer key binding changed"
      : session.requested_scopes.length !== params.requiredScopes.length ||
        !params.requiredScopes.every(scope => session.requested_scopes.includes(scope))
        ? "requested permission scopes differ from this test" : null;
    if (identityFailure) throw new LanE2ECommandError("runtime_error", identityFailure);
    if (session.authorization_state === "granted") {
      if (!params.requiredScopes.every(scope => session.granted_scopes.includes(scope)) ||
          !session.granted_scopes.every(scope => params.requiredScopes.includes(scope))) {
        throw new LanE2ECommandError("runtime_error", "granted permission scopes exceed or omit the requested test scopes");
      }
      if (typeof session.authorization_expires_at_ms !== "number" ||
          !Number.isFinite(session.authorization_expires_at_ms) ||
          session.authorization_expires_at_ms <= params.now()) {
        throw new LanE2ECommandError("runtime_error", "authorization is expired or its expiry is missing");
      }
      if (!params.requireStreaming || (session.route_state === "connected" &&
          session.media_state === "streaming" && session.presentation_state === "streaming")) return session;
    } else if (!isPendingSecureAuthorization(session)) {
      if (session.failure?.code === "authorization_timeout") {
        throw new LanE2ECommandError("user_consent_required", "本次原生同意等待已到期，请被控端用户确认新会话后重试；尚未开始性能采样。");
      }
      throw new LanE2ECommandError("session_start_failed", session.failure?.message ?? `Authorization ended as ${session.authorization_state}`);
    }
    if (Date.now() >= deadline) {
      if (session.authorization_state === "granted") {
        throw new LanE2ECommandError("no_remote_frames", "Authorization was granted, but its route and media have not reached streaming");
      }
      throw new LanE2ECommandError("user_consent_required", "等待被控端用户在原生同意窗口确认本次屏幕查看；尚未开始性能采样。");
    }
    await sleep(Math.min(Math.max(1, params.pollIntervalMs), Math.max(1, deadline - Date.now())));
    session = await unwrap(commands.ipcGetRemoteSession!(params.sessionId), "runtime_error");
  }
}

async function loadSecureAuthorityBinding(
  commands: LanE2EAutomationCommands,
  params: {
    sessionId: string;
    peerDeviceId: string;
    now: () => number;
    requiredScopes: RemoteSessionSnapshot["requested_scopes"];
    timeoutMs: number;
    pollIntervalMs: number;
  }
): Promise<SecureAuthorityBinding> {
  const remoteSession = await waitForSecureSessionAuthorization(commands, { ...params, requireStreaming: true });
  const [routeEvidence, trustedDevices] = await Promise.all([
    unwrap(commands.ipcGetRouteEvidence!(params.sessionId), "runtime_error"),
    unwrap(commands.ipcListTrustedDevices!(true), "runtime_error"),
  ]);
  const nowMs = params.now();
  const requiredScopes = params.requiredScopes;
  const authorizationBasis =
    remoteSession.access_mode === "attended"
      ? "consent"
      : remoteSession.access_mode === "unattended"
        ? "unattended"
        : null;
  const trustedDevice = trustedDevices.find(
    (device) => device.peer_key_id === remoteSession.peer_key_id
  );
  const fingerprint = routeEvidence.transport_fingerprint_sha256?.trim() ?? "";
  const failures = [
    remoteSession.session_id !== params.sessionId && "remote session id mismatch",
    routeEvidence.session_id !== params.sessionId && "route evidence session id mismatch",
    remoteSession.role !== "controller" && "remote session role is not controller",
    remoteSession.peer_device_id !== params.peerDeviceId && "peer device id mismatch",
    !remoteSession.peer_key_id.trim() && "peer key id is empty",
    remoteSession.authorization_state !== "granted" && "authorization is not granted",
    !authorizationBasis && "authorization basis is not consent or unattended",
    typeof remoteSession.authorization_expires_at_ms !== "number" &&
      "authorization expiry is missing",
    typeof remoteSession.authorization_expires_at_ms === "number" &&
      (!Number.isFinite(remoteSession.authorization_expires_at_ms) ||
        remoteSession.authorization_expires_at_ms <= nowMs) &&
      "authorization is expired",
    remoteSession.route_state !== "connected" && "session route is not connected",
    remoteSession.route_kind !== "lan_quic" && "session route is not LAN QUIC",
    remoteSession.media_state !== "streaming" && "session media is not streaming",
    remoteSession.presentation_state !== "streaming" &&
      "session presentation is not streaming",
    !requiredScopes.every((scope) => remoteSession.requested_scopes.includes(scope)) &&
      "required scopes were not requested",
    !requiredScopes.every((scope) => remoteSession.granted_scopes.includes(scope)) &&
      "required scopes were not granted",
    !trustedDevice && "peer key is absent from the trusted-device registry",
    trustedDevice?.state !== "trusted" && "peer key is not trusted",
    trustedDevice != null &&
      (!isCanonicalDecimalU64(trustedDevice.key_epoch) || trustedDevice.key_epoch === "0") &&
      "trusted key epoch is invalid",
    trustedDevice != null &&
      !requiredScopes.every((scope) => trustedDevice.permission_ceiling.includes(scope)) &&
      "trusted-device ceiling does not authorize required scopes",
    trustedDevice != null && !isCanonicalDecimalU64(trustedDevice.trust_revision) &&
      "trust revision is invalid",
    routeEvidence.route_state !== "connected" && "route evidence is not connected",
    routeEvidence.selected_route !== "lan_quic" && "selected route is not LAN QUIC",
    routeEvidence.policy_revision !== remoteSession.policy_revision &&
      "route and authorization policy revisions differ",
    !isCanonicalDecimalU64(remoteSession.policy_revision) && "policy revision is invalid",
    !/^sha256:[0-9a-f]{64}$/i.test(fingerprint) &&
      "transport certificate fingerprint is not a SHA-256 binding",
    !routeEvidence.candidates.some(
      (candidate) => candidate.route === "lan_quic" && candidate.state === "connected"
    ) && "connected LAN QUIC candidate is missing",
    !Number.isFinite(routeEvidence.observed_at_ms) && "route evidence timestamp is invalid",
    routeEvidence.observed_at_ms < remoteSession.updated_at_ms &&
      "route evidence predates the session snapshot",
    nowMs - routeEvidence.observed_at_ms > SECURE_ROUTE_EVIDENCE_MAX_AGE_MS &&
      "route evidence is stale",
    routeEvidence.observed_at_ms - nowMs > SECURE_ROUTE_EVIDENCE_FUTURE_SKEW_MS &&
      "route evidence is from the future",
  ].filter((failure): failure is string => typeof failure === "string");

  if (failures.length > 0 || !authorizationBasis || !trustedDevice) {
    throw new LanE2ECommandError(
      "runtime_error",
      `Secure LAN authority evidence is invalid: ${failures.join(", ")}`
    );
  }

  return {
    peerKeyId: remoteSession.peer_key_id,
    peerKeyEpoch: trustedDevice.key_epoch,
    policyRevision: remoteSession.policy_revision,
    trustRevision: trustedDevice.trust_revision,
    transportFingerprintSha256: fingerprint.toLowerCase(),
    authorizationBasis,
  };
}

function assertSecureAuthorityBindingStable(
  initial: SecureAuthorityBinding | undefined,
  final: SecureAuthorityBinding
): void {
  if (!initial) {
    throw new LanE2ECommandError(
      "runtime_error",
      "Initial secure LAN authority binding is missing"
    );
  }
  const changed = [
    initial.peerKeyId !== final.peerKeyId && "peer key",
    initial.peerKeyEpoch !== final.peerKeyEpoch && "key epoch",
    initial.policyRevision !== final.policyRevision && "policy revision",
    initial.trustRevision !== final.trustRevision && "trust revision",
    initial.transportFingerprintSha256 !== final.transportFingerprintSha256 &&
      "transport fingerprint",
    initial.authorizationBasis !== final.authorizationBasis && "authorization basis",
  ].filter(Boolean);
  if (changed.length > 0) {
    throw new LanE2ECommandError(
      "runtime_error",
      `Secure LAN authority binding changed during the run: ${changed.join(", ")}`
    );
  }
}

async function collectSecureLifecycleAuditIds(
  commands: LanE2EAutomationCommands,
  params: {
    sessionId: string;
    controllerDeviceId?: string | null;
    peerDeviceId?: string | null;
    startedAtMs: number;
    now: () => number;
  }
): Promise<string[]> {
  let afterSequence = "0";
  const events: AuditEventPageV2["events"] = [];
  const seenSequences = new Set<string>();

  for (let pageIndex = 0; pageIndex < SECURE_AUDIT_MAX_PAGES; pageIndex += 1) {
    const page = await unwrap(
      commands.ipcGetAuditEventsV2!({
        after_sequence: afterSequence,
        limit: SECURE_AUDIT_PAGE_LIMIT,
        session_id: params.sessionId,
      }),
      "runtime_error"
    );
    if (!page.chain_verified || page.cursor_state !== "current") {
      throw new LanE2ECommandError(
        "runtime_error",
        "Secure LAN audit history is not contiguous and chain-verified"
      );
    }
    for (const event of page.events) {
      if (event.session_id !== params.sessionId) {
        throw new LanE2ECommandError(
          "runtime_error",
          `Audit event ${event.sequence} belongs to another session`
        );
      }
      if (!isCanonicalDecimalU64(event.sequence) || seenSequences.has(event.sequence)) {
        throw new LanE2ECommandError(
          "runtime_error",
          `Audit event sequence is invalid or duplicated: ${event.sequence}`
        );
      }
      seenSequences.add(event.sequence);
      events.push(event);
    }
    if (!page.has_more) break;
    const next = page.next_after_sequence;
    if (!next || next === afterSequence || !isCanonicalDecimalU64(next)) {
      throw new LanE2ECommandError(
        "runtime_error",
        "Secure LAN audit pagination did not advance"
      );
    }
    afterSequence = next;
    if (pageIndex === SECURE_AUDIT_MAX_PAGES - 1) {
      throw new LanE2ECommandError(
        "runtime_error",
        "Secure LAN audit history exceeded the bounded page limit"
      );
    }
  }

  const matchesLifecycleEvent = (
    event: AuditEventPageV2["events"][number],
    action: string
  ) =>
    event.action === action &&
    event.outcome === "success" &&
    event.session_id === params.sessionId &&
    event.actor_device_id === params.controllerDeviceId &&
    event.peer_device_id === params.peerDeviceId &&
    event.transport_kind === "lan_quic";
  const observedAtMs = params.now();
  const occurredDuringRun = (event: AuditEventPageV2["events"][number]) =>
    Number.isSafeInteger(event.timestamp_ms) &&
    event.timestamp_ms >= params.startedAtMs &&
    event.timestamp_ms <= observedAtMs;
  const startEvent = events.find(
    (event) =>
      matchesLifecycleEvent(event, "session.start_lan") && occurredDuringRun(event)
  );
  const stopEvent = startEvent
    ? events.find(
        (event) =>
          matchesLifecycleEvent(event, "session.stop") &&
          occurredDuringRun(event) &&
          compareCanonicalDecimalU64(startEvent.sequence, event.sequence) < 0
      )
    : undefined;
  if (!startEvent || !stopEvent) {
    throw new LanE2ECommandError(
      "runtime_error",
      "Secure LAN audit history lacks an ordered start and stop from this run"
    );
  }
  return [startEvent.sequence, stopEvent.sequence];
}

function isCanonicalDecimalU64(value: string): boolean {
  if (!/^(0|[1-9][0-9]*)$/.test(value)) return false;
  const maxU64 = "18446744073709551615";
  return (
    value.length < maxU64.length ||
    (value.length === maxU64.length && value <= maxU64)
  );
}

function compareCanonicalDecimalU64(left: string, right: string): number {
  if (left.length !== right.length) return left.length < right.length ? -1 : 1;
  if (left === right) return 0;
  return left < right ? -1 : 1;
}

function syncDisplayWindowFromPipeline(
  displayWindow: RemoteDisplayWindowContext,
  snapshot: MediaPipelineSnapshot
): RemoteDisplayWindowContext {
  const attachedSurface = snapshot.attached_surfaces.find(
    (surface) => surface.surface_id === displayWindow.surface_id
  );
  if (!attachedSurface) return displayWindow;
  const renderMode = renderModeForAttachedSurface(attachedSurface.backend);
  if (!renderMode) return displayWindow;

  return {
    ...displayWindow,
    renderer_attached: true,
    native_surface_attached: true,
    render_mode: renderMode,
  };
}

async function runControlInputAckProbe(
  commands: LanE2EAutomationCommands,
  sessionId: string
): Promise<ControlInputAccepted> {
  if (!commands.ipcSendControlInput) {
    throw new LanE2ECommandError(
      "control_input_unsupported",
      "Cross-device input control requires ipcSendControlInput support"
    );
  }
  const accepted = await unwrap(
    commands.ipcSendControlInput(sessionId, INPUT_CONTROL_ACK_PROBE_EVENT),
    "control_input_failed"
  );
  if (accepted.session_id !== sessionId) {
    throw new LanE2ECommandError(
      "control_input_failed",
      `Control input ACK belongs to ${accepted.session_id}, expected ${sessionId}`
    );
  }
  if (accepted.lane !== "realtime") {
    throw new LanE2ECommandError(
      "control_input_failed",
      `Mouse-move ACK used ${accepted.lane} lane, expected realtime`
    );
  }
  return accepted;
}

async function waitForRemoteDisplayNativeSurface(
  commands: LanE2EAutomationCommands,
  sessionId: string,
  displayWindow: RemoteDisplayWindowContext,
  timeoutMs: number,
  now: () => number,
  requireSessionBinding = false
): Promise<{
  attached: boolean;
  displayWindow: RemoteDisplayWindowContext;
  mediaPipelineSnapshot?: MediaPipelineSnapshot;
  message?: string;
}> {
  const deadline =
    now() + Math.min(timeoutMs, REMOTE_DISPLAY_SURFACE_ATTACH_TIMEOUT_MS);
  let currentWindow = displayWindow;
  let latestSnapshot: MediaPipelineSnapshot | undefined;

  while (true) {
    latestSnapshot = await unwrap(
      commands.ipcMediaPipelineSnapshot(sessionId),
      "runtime_error"
    );
    if (requireSessionBinding) {
      assertSessionScopedResponse(
        "media pipeline snapshot",
        latestSnapshot.session_id,
        sessionId
      );
    }
    currentWindow = syncDisplayWindowFromPipeline(currentWindow, latestSnapshot);
    if (remoteDisplayNativeSurfaceAttached(currentWindow, latestSnapshot)) {
      return {
        attached: true,
        displayWindow: currentWindow,
        mediaPipelineSnapshot: latestSnapshot,
      };
    }

    if (now() >= deadline) break;
    await sleep(REMOTE_DISPLAY_SURFACE_ATTACH_POLL_MS);
  }

  return {
    attached: false,
    displayWindow: currentWindow,
    mediaPipelineSnapshot: latestSnapshot,
    message: `Remote display native surface did not attach for ${displayWindow.label}/${displayWindow.surface_id}; attached surfaces: ${
      latestSnapshot?.attached_surfaces.map((surface) => surface.surface_id).join(", ") ||
      "none"
    }`,
  };
}

function remoteDisplayNativeSurfaceAttached(
  displayWindow: RemoteDisplayWindowContext,
  snapshot: MediaPipelineSnapshot
): boolean {
  return (
    displayWindow.native_surface_attached === true &&
    snapshot.attached_surfaces.some(
      (surface) =>
        surface.surface_id === displayWindow.surface_id &&
        renderModeForAttachedSurface(surface.backend) === displayWindow.render_mode
    )
  );
}

function renderModeForAttachedSurface(
  backend: string
): RemoteDisplayWindowContext["render_mode"] | undefined {
  if (backend === "d3d11") return "d3d11_native";
  if (backend === "d3d12") return "d3d12_native";
  if (backend === "macos") return "macos_native";
  if (backend === "linux") return "linux_native";
  return undefined;
}

function buildRenderCappedMediaProfile(
  requestedProfile: MediaProfile | undefined,
  snapshot: MediaPipelineSnapshot | undefined,
  alreadyApplied: boolean
): MediaProfile | undefined {
  if (alreadyApplied || !requestedProfile || !snapshot) return undefined;
  const renderTargetFps = snapshot.render_pacing_target_fps;
  if (
    !Number.isFinite(renderTargetFps) ||
    !renderTargetFps ||
    renderTargetFps <= 0 ||
    renderTargetFps >= requestedProfile.fps
  ) {
    return undefined;
  }
  return {
    ...requestedProfile,
    fps: Math.max(1, Math.floor(renderTargetFps)),
  };
}

function hasReachedSampleDuration(
  sampleDurationMs: number,
  minSampleDurationMs: number
): boolean {
  return sampleDurationMs + sampleDurationToleranceFor(minSampleDurationMs) >= minSampleDurationMs;
}

function isWithinSampleDurationTolerance(
  sampleDurationMs: number,
  targetDurationMs: number,
  sampleIntervalMs = 0
): boolean {
  const earlyToleranceMs = sampleDurationToleranceFor(targetDurationMs);
  const lateToleranceMs = earlyToleranceMs + Math.max(0, sampleIntervalMs);
  return (
    sampleDurationMs + earlyToleranceMs >= targetDurationMs &&
    sampleDurationMs - targetDurationMs <= lateToleranceMs
  );
}

function sampleDurationToleranceFor(minSampleDurationMs: number): number {
  if (minSampleDurationMs <= 0) return 0;
  return Math.min(
    SAMPLE_DURATION_TOLERANCE_MS,
    Math.floor(minSampleDurationMs * 0.01)
  );
}

function counterDelta(current: number, previous: number): number {
  return Math.max(0, current - previous);
}

function mediaStage(
  metrics: MediaStageMetrics[],
  stage: string
): MediaStageMetrics | undefined {
  return metrics.find((metric) => metric.stage === stage);
}

function finiteMetric(value: number | null | undefined): number | undefined {
  return typeof value === "number" && Number.isFinite(value) ? value : undefined;
}

function buildAdaptiveMediaConfig(
  requestedProfile: MediaProfile | undefined,
  captureSource: CaptureSource | undefined,
  overrides: AdaptiveMediaConfig | undefined
): AdaptiveMediaConfig {
  const ceilingProfile = requestedProfile ?? DEFAULT_LAN_HEVC_MEDIA_PROFILE;
  const normalizedCeilingProfile = {
    ...ceilingProfile,
    bitrate_mbps: Math.max(80, ceilingProfile.bitrate_mbps),
    codec: ceilingProfile.codec || "h264",
  };
  const sourceAspect =
    captureSource && captureSource.width > 0 && captureSource.height > 0
      ? captureSource.width / captureSource.height
      : ceilingProfile.width / ceilingProfile.height;
  const floorWidth = 1280;
  const floorHeight = Math.max(2, Math.floor(floorWidth / sourceAspect / 2) * 2);
  return {
    enabled: true,
    mode: "keyframe_ladder",
    ceiling_profile: normalizedCeilingProfile,
    floor_profile: {
      ...normalizedCeilingProfile,
      width: floorWidth,
      height: floorHeight,
      fps: 60,
      bitrate_mbps: 10,
    },
    ladder: [],
    dynamic_resolution_enabled: false,
    downshift_cooldown_ms: 2_000,
    upshift_hold_ms: 5_000,
    ...overrides,
  };
}

function buildAdaptiveStartupMediaProfile(
  requestedProfile: MediaProfile | undefined
): MediaProfile | undefined {
  if (!requestedProfile) return undefined;
  if (
    requestedProfile.fps < ADAPTIVE_STARTUP_SAFE_MIN_FPS ||
    requestedProfile.bitrate_mbps < ADAPTIVE_STARTUP_SAFE_MIN_BITRATE_MBPS
  ) {
    return requestedProfile;
  }

  return {
    ...requestedProfile,
    bitrate_mbps: Math.max(
      1,
      Math.floor(requestedProfile.bitrate_mbps * ADAPTIVE_STARTUP_SAFE_BITRATE_RATIO)
    ),
  };
}

async function maybeApplyRemoteDisplayMode(
  commands: LanE2EAutomationCommands,
  sessionId: string,
  requestedProfile: MediaProfile,
  policy: "temporary" | "required"
): Promise<
  | { status: "changed"; change: DisplayModeChange }
  | { status: "skipped"; error: string }
  | { status: "failed"; error: string }
> {
  if (!commands.ipcListRemoteDisplayModes || !commands.ipcSetRemoteDisplayMode) {
    return {
      status: policy === "required" ? "failed" : "skipped",
      error: "Remote display mode control commands are unavailable",
    };
  }

  const modesResult = await commands.ipcListRemoteDisplayModes(sessionId);
  if (!modesResult.ok) {
    return {
      status: policy === "required" ? "failed" : "skipped",
      error: modesResult.error.message,
    };
  }

  const mode = chooseRemoteDisplayMode(
    modesResult.value,
    requestedProfile.width,
    requestedProfile.height,
    requestedProfile.fps
  );
  if (!mode) {
    return {
      status: policy === "required" ? "failed" : "skipped",
      error: `No remote display mode matches ${formatMediaProfile(requestedProfile)}`,
    };
  }

  const setResult = await commands.ipcSetRemoteDisplayMode(sessionId, mode, true);
  if (!setResult.ok) {
    return {
      status: policy === "required" ? "failed" : "skipped",
      error: setResult.error.message,
    };
  }

  return { status: "changed", change: setResult.value };
}

function chooseRemoteDisplayMode(
  modes: DisplayMode[],
  width: number,
  height: number,
  refreshHz: number
): DisplayMode | undefined {
  return [...modes]
    .filter((mode) => mode.width > 0 && mode.height > 0 && mode.refresh_hz > 0)
    .sort((left, right) => {
      const leftScore = displayModeScore(left, width, height, refreshHz);
      const rightScore = displayModeScore(right, width, height, refreshHz);
      for (let index = 0; index < leftScore.length; index += 1) {
        const delta = (leftScore[index] ?? 0) - (rightScore[index] ?? 0);
        if (delta !== 0) return delta;
      }
      return right.refresh_hz - left.refresh_hz || right.width * right.height - left.width * left.height;
    })[0];
}

function displayModeScore(
  mode: DisplayMode,
  width: number,
  height: number,
  refreshHz: number
): [number, number, number, number] {
  const targetAspect = width / height;
  const modeAspect = mode.width / mode.height;
  return [
    Math.round(Math.abs(modeAspect - targetAspect) * 10_000),
    Math.abs(mode.height - height),
    Math.abs(mode.width - width),
    Math.abs(mode.refresh_hz - refreshHz),
  ];
}

async function selectRemoteCaptureSourceForSession(
  commands: LanE2EAutomationCommands,
  sessionId: string,
  preferredSourceId?: string,
  preferredSourceKind?: string,
  requestedProfile?: MediaProfile
): Promise<CaptureSourceSelection> {
  const sources = await unwrap(
    commands.ipcListRemoteCaptureSources(sessionId, false, 24),
    "capture_source_failed"
  );
  const normalizedPreferredSourceId = preferredSourceId?.trim().toLowerCase();
  if (normalizedPreferredSourceId) {
    const preferredSource = sources.find(
      (source) => source.id.toLowerCase() === normalizedPreferredSourceId
    );
    if (!preferredSource) {
      throw new LanE2ECommandError(
        "capture_source_failed",
        `Requested remote capture source is unavailable: ${preferredSourceId?.trim()}`
      );
    }
    return selectRemoteCaptureSource(commands, sessionId, preferredSource);
  }

  if (requestedProfile) {
    const profileAwareSelection = await selectDisplayCaptureSourceForProfile(
      commands,
      sessionId,
      sources,
      preferredSourceKind,
      requestedProfile
    );
    if (profileAwareSelection) return profileAwareSelection;
  }

  const preferredSource = pickPreferredCaptureSource(sources, preferredSourceKind);
  if (!preferredSource) {
    throw new LanE2ECommandError(
      "capture_source_failed",
      "No remote capture source available for LAN E2E"
    );
  }

  return selectRemoteCaptureSource(commands, sessionId, preferredSource);
}

async function selectRemoteCaptureSource(
  commands: LanE2EAutomationCommands,
  sessionId: string,
  source: CaptureSource
): Promise<CaptureSourceSelection> {
  const selection = await unwrap(
    commands.ipcSelectRemoteCaptureSource(sessionId, source.id),
    "capture_source_failed"
  );
  if (selection.status.toLowerCase() !== "selected") {
    throw new LanE2ECommandError(
      "capture_source_failed",
      selection.reason ?? `Remote capture source rejected: ${source.id}`
    );
  }
  return selection;
}

function captureSourceDisplayPlacementRef(source: CaptureSource): string {
  if (!source.source_kind.toLowerCase().includes("display")) return source.id;
  return displayNameRefFromCaptureSource(source) ?? source.id;
}

function displayNameRefFromCaptureSource(source: CaptureSource): string | undefined {
  for (const candidate of [source.class_name, source.title]) {
    const value = candidate?.trim();
    if (value && /DISPLAY\d+/i.test(value)) return value;
  }
  return undefined;
}

async function selectDisplayCaptureSourceForProfile(
  commands: LanE2EAutomationCommands,
  sessionId: string,
  sources: CaptureSource[],
  preferredSourceKind: string | undefined,
  requestedProfile: MediaProfile
): Promise<CaptureSourceSelection | undefined> {
  if (!commands.ipcListRemoteDisplayModes) return undefined;

  const candidates = displayCaptureCandidatesForProfile(sources, preferredSourceKind);
  if (candidates.length < 2) return undefined;

  let best:
    | {
        selection: CaptureSourceSelection;
        score: ReturnType<typeof displayModeScore>;
        refreshHz: number;
        pixels: number;
      }
    | undefined;

  for (const candidate of candidates) {
    const selectionResult = await commands.ipcSelectRemoteCaptureSource(sessionId, candidate.id);
    if (!selectionResult.ok || selectionResult.value.status.toLowerCase() !== "selected") {
      continue;
    }
    const modesResult = await commands.ipcListRemoteDisplayModes(sessionId);
    if (!modesResult.ok) continue;
    const mode = chooseRemoteDisplayMode(
      modesResult.value,
      requestedProfile.width,
      requestedProfile.height,
      requestedProfile.fps
    );
    if (!mode) continue;

    const score = displayModeScore(
      mode,
      requestedProfile.width,
      requestedProfile.height,
      requestedProfile.fps
    );
    const ranked = {
      selection: selectionResult.value,
      score,
      refreshHz: mode.refresh_hz,
      pixels: mode.width * mode.height,
    };
    if (!best || compareDisplayModeScores(ranked, best) < 0) {
      best = ranked;
    }
  }

  if (!best) return undefined;
  const finalSelectionResult = await commands.ipcSelectRemoteCaptureSource(
    sessionId,
    best.selection.source.id
  );
  if (finalSelectionResult.ok && finalSelectionResult.value.status.toLowerCase() === "selected") {
    return finalSelectionResult.value;
  }
  return best.selection;
}

function displayCaptureCandidatesForProfile(
  sources: CaptureSource[],
  preferredSourceKind?: string
): CaptureSource[] {
  const normalizedPreferredKind = preferredSourceKind?.trim();
  const isDisplaySource = (source: CaptureSource) =>
    source.source_kind === "display_shared" || source.source_kind === "display";
  if (normalizedPreferredKind) {
    return sources.filter(
      (source) => source.source_kind === normalizedPreferredKind && isDisplaySource(source)
    );
  }

  const sharedDisplays = sources.filter((source) => source.source_kind === "display_shared");
  if (sharedDisplays.length > 1) return sharedDisplays;
  const displays = sources.filter((source) => source.source_kind === "display");
  if (displays.length > 1) return displays;
  return [];
}

function compareDisplayModeScores(
  left: { score: ReturnType<typeof displayModeScore>; refreshHz: number; pixels: number },
  right: { score: ReturnType<typeof displayModeScore>; refreshHz: number; pixels: number }
): number {
  for (let index = 0; index < left.score.length; index += 1) {
    const delta = (left.score[index] ?? 0) - (right.score[index] ?? 0);
    if (delta !== 0) return delta;
  }
  return right.refreshHz - left.refreshHz || right.pixels - left.pixels;
}

function pickPreferredCaptureSource(
  sources: CaptureSource[],
  preferredSourceKind?: string
): CaptureSource | undefined {
  const normalizedPreferredKind = preferredSourceKind?.trim();
  if (normalizedPreferredKind) {
    const matchingKind = sources.find((source) => source.source_kind === normalizedPreferredKind);
    if (matchingKind) return matchingKind;
  }
  return (
    sources.find((source) => source.source_kind === "display_shared") ??
    sources.find((source) => source.source_kind === "display") ??
    sources.find((source) => source.source_kind === "window") ??
    sources[0]
  );
}

async function waitForLanPeer(
  commands: LanE2EAutomationCommands,
  targetDeviceId: string | undefined,
  transportKind: string,
  timeoutMs: number,
  pollIntervalMs: number,
  requireReadyPeer: boolean
): Promise<ReturnType<typeof selectPeer>> {
  const deadline = Date.now() + timeoutMs;
  let lastSelection: ReturnType<typeof selectPeer> | undefined;

  while (true) {
    const discovery = await unwrap(commands.ipcRefreshLanDiscovery(), "peer_not_found");
    lastSelection = selectPeer(discovery, targetDeviceId, transportKind, requireReadyPeer);

    if (lastSelection.failureReason !== "peer_not_found") {
      return lastSelection;
    }
    if (Date.now() >= deadline) {
      return lastSelection;
    }

    await sleep(pollIntervalMs);
  }
}

function selectPeer(
  snapshot: LanDiscoverySnapshot,
  targetDeviceId: string | undefined,
  transportKind: string,
  requireReadyPeer: boolean
): {
  peer?: LanPeerInfo;
  failureReason?: "peer_not_found" | "peer_not_ready";
  message?: string;
} {
  const peers = snapshot.peers;
  if (targetDeviceId) {
    const targetPeer = peers.find((peer) => peer.device_id === targetDeviceId);
    if (!targetPeer) {
      return {
        failureReason: "peer_not_found",
        message: `LAN peer not found: ${targetDeviceId}`,
      };
    }
    if (!requireReadyPeer) return { peer: targetPeer };
    if (!isPeerReady(targetPeer, transportKind)) {
      return {
        peer: targetPeer,
        failureReason: "peer_not_ready",
        message: buildPeerNotReadyMessage(targetPeer, transportKind),
      };
    }
    return { peer: targetPeer };
  }

  if (!requireReadyPeer && peers[0]) return { peer: peers[0] };

  const readyPeer = peers.find((peer) => isPeerReady(peer, transportKind));
  if (readyPeer) return { peer: readyPeer };
  if (peers[0]) {
    return {
      peer: peers[0],
      failureReason: "peer_not_ready",
      message: buildPeerNotReadyMessage(peers[0], transportKind),
    };
  }

  return {
    failureReason: "peer_not_found",
    message: "No LAN peer available",
  };
}

function isPeerReady(peer: LanPeerInfo, transportKind: string): boolean {
  return peer.p2p_available && peerSupportsTransport(peer, transportKind);
}

function scenarioRequiresReadyPeer(scenarioId: CrossDeviceScenarioId): boolean {
  return scenarioId !== "cross.e2e.discovery" && scenarioId !== "cross.e2e.input_control";
}

function scenarioRequiresMediaPipeline(scenarioId: CrossDeviceScenarioId): boolean {
  return scenarioId !== "cross.e2e.discovery" && scenarioId !== "cross.e2e.input_control";
}

function scenarioRequiresExactProfileMatch(scenarioId: CrossDeviceScenarioId): boolean {
  return scenarioId === "cross.e2e.media_profile";
}

function requestedProfileRequiresExactColorMatch(profile: MediaProfile): boolean {
  return (
    profile.hdr_enabled === true ||
    (profile.bit_depth ?? 8) > 8 ||
    profile.pixel_format === "p010" ||
    (profile.color_pipeline !== undefined && profile.color_pipeline !== "sdr8") ||
    (profile.color_mode !== undefined && profile.color_mode !== "full")
  );
}

function shouldRequestMediaProfile(
  scenarioId: CrossDeviceScenarioId,
  transportKind: string
): boolean {
  return scenarioRequiresMediaPipeline(scenarioId) && transportKind === "quic";
}

function describeCrossDeviceDiscoveryEvidenceGate(peer: LanPeerInfo): string | null {
  if (!peer.service_build_id?.trim()) {
    return `LAN peer ${peer.device_id} is missing service build id; restart both sides from the same mainline build before cross-device E2E.`;
  }
  if (!peer.media_capabilities || peer.media_capabilities.length === 0) {
    return `LAN peer ${peer.device_id} is missing media capability snapshot; restart the peer mrd-service/Rdesk and verify capability reporting before cross-device E2E.`;
  }
  return null;
}

function describePerformanceProfilePeerGate(
  peer: LanPeerInfo,
  requestedProfile: MediaProfile | undefined,
  transportKind: string
): string | null {
  if (transportKind !== "quic" || !isPerformanceMediaProfile(requestedProfile)) {
    return null;
  }

  const discoveryGate = describeCrossDeviceDiscoveryEvidenceGate(peer);
  if (discoveryGate) {
    return `Performance profile ${formatMediaProfile(
      requestedProfile
    )} requires peer build/capability evidence: ${discoveryGate}`;
  }

  const mediaCapabilities = (peer.media_capabilities ?? []).map((capability) =>
    capability.toLowerCase()
  );
  const platformProfile = findSupportedPlatformMediaCapabilityProfile(mediaCapabilities);
  if (!platformProfile) {
    return `Performance profile ${formatMediaProfile(
      requestedProfile
    )} requires a complete native media capability snapshot for peer ${
      peer.device_id
    }. Missing by profile [${describeMissingPlatformMediaCapabilities(mediaCapabilities)}].`;
  }

  const transports = peer.transports.map((transport) => transport.toLowerCase());
  const mediaProtocolVersion = peer.media_protocol_version ?? 0;
  const supportsMediaProtocol =
    (mediaProtocolVersion >= 3 &&
      (transports.includes(QUIC_DATAGRAM_MEDIA_V3_CAPABILITY) ||
        mediaCapabilities.includes(QUIC_DATAGRAM_MEDIA_V3_CAPABILITY))) ||
    (mediaProtocolVersion >= 2 &&
      (transports.includes(QUIC_DATAGRAM_MEDIA_V2_CAPABILITY) ||
        mediaCapabilities.includes(QUIC_DATAGRAM_MEDIA_V2_CAPABILITY)));
  if (!supportsMediaProtocol) {
    return `Performance profile ${formatMediaProfile(
      requestedProfile
    )} requires compatible QUIC media protocol evidence for peer ${
      peer.device_id
    }, got media protocol ${mediaProtocolVersion || "unknown"}.`;
  }

  return null;
}

function describeInputControlPeerGate(peer: LanPeerInfo, transportKind: string): string | null {
  if (!peer.p2p_available) {
    return `LAN peer is discovered but not P2P available for input control: ${peer.device_id}`;
  }
  const transports = peer.transports.map((transport) => transport.toLowerCase());
  if (!transports.includes(transportKind.toLowerCase())) {
    const transportList = peer.transports.length > 0 ? peer.transports.join(", ") : "none";
    return `LAN peer does not support ${transportKind} for input control: ${peer.device_id} supports ${transportList}`;
  }
  const mediaCapabilities = (peer.media_capabilities ?? []).map((capability) =>
    capability.toLowerCase()
  );
  if (
    !transports.includes(AUTHENTICATED_INPUT_TRANSPORT_CAPABILITY) ||
    !mediaCapabilities.includes(KEYBOARD_MOUSE_CONTROL_CAPABILITY)
  ) {
    return `LAN peer is missing authenticated input-control V2 capability: ${peer.device_id}`;
  }
  return null;
}

function isPerformanceMediaProfile(profile: MediaProfile | undefined): profile is MediaProfile {
  if (!profile) return false;
  return profile.fps >= 120 || profile.width * profile.height >= 2560 * 1440;
}

function peerSupportsTransport(peer: LanPeerInfo, transportKind: string): boolean {
  const transports = peer.transports.map((transport) => transport.toLowerCase());
  const requestedTransport = transportKind.toLowerCase();
  if (requestedTransport === "quic") {
    const mediaProtocolVersion = peer.media_protocol_version ?? 0;
    const mediaCapabilities = (peer.media_capabilities ?? []).map((capability) =>
      capability.toLowerCase()
    );
    const supportsMediaV3 =
      mediaProtocolVersion >= 3 &&
      (transports.includes(QUIC_DATAGRAM_MEDIA_V3_CAPABILITY) ||
        mediaCapabilities.includes(QUIC_DATAGRAM_MEDIA_V3_CAPABILITY));
    const supportsMediaV2 =
      mediaProtocolVersion >= 2 &&
      (transports.includes(QUIC_DATAGRAM_MEDIA_V2_CAPABILITY) ||
        mediaCapabilities.includes(QUIC_DATAGRAM_MEDIA_V2_CAPABILITY));
    return (
      transports.includes(QUIC_DATAGRAM_MEDIA_CAPABILITY) &&
      transports.includes(QUIC_2K144_MEDIA_CAPABILITY) &&
      transports.includes(MEDIA_PROFILE_CONTROL_CAPABILITY) &&
      (supportsMediaV3 || supportsMediaV2) &&
      findSupportedPlatformMediaCapabilityProfile(mediaCapabilities) !== undefined
    );
  }
  return transports.includes(requestedTransport);
}

function defaultLanMediaProfileForPeer(peer: LanPeerInfo): MediaProfile {
  if (peerSupportsMacosHevcNativeMedia(peer)) {
    return { ...DEFAULT_LAN_MACOS_HEVC_MEDIA_PROFILE };
  }
  if (peerSupportsMacosH264NativeMedia(peer)) {
    return { ...DEFAULT_LAN_MACOS_H264_MEDIA_PROFILE };
  }
  return peerSupportsHevcMain(peer)
    ? { ...DEFAULT_LAN_HEVC_MEDIA_PROFILE }
    : { ...DEFAULT_LAN_H264_FALLBACK_MEDIA_PROFILE };
}

function peerSupportsMacosHevcNativeMedia(peer: LanPeerInfo): boolean {
  return peerSupportsMacosNativeMediaProfile(peer, "macos_hevc");
}

function peerSupportsMacosH264NativeMedia(peer: LanPeerInfo): boolean {
  return peerSupportsMacosNativeMediaProfile(peer, "macos_h264");
}

function peerSupportsMacosNativeMediaProfile(
  peer: LanPeerInfo,
  profileId: RequiredPlatformMediaCapabilityProfile["id"]
): boolean {
  const mediaCapabilities = (peer.media_capabilities ?? []).map((capability) =>
    capability.toLowerCase()
  );
  return REQUIRED_PLATFORM_MEDIA_CAPABILITY_PROFILES.some(
    (profile) =>
      profile.platform === "macos" &&
      profile.id === profileId &&
      platformMediaProfileMatches(profile, mediaCapabilities)
  );
}

function peerSupportsHevcMain(peer: LanPeerInfo): boolean {
  const mediaCapabilities = (peer.media_capabilities ?? []).map((capability) =>
    capability.toLowerCase()
  );
  const hasAny = (aliases: string[]) =>
    aliases.some((capability) => mediaCapabilities.includes(capability));
  return (
    hasAny(["nvenc_hevc", "encode.nvenc_hevc"]) &&
    hasAny(["nvdec_hevc", "decode.nvdec_hevc"]) &&
    hasAny(["media.hevc_main_420_8bit"])
  );
}

function findSupportedPlatformMediaCapabilityProfile(
  mediaCapabilities: string[]
): RequiredPlatformMediaCapabilityProfile | undefined {
  return REQUIRED_PLATFORM_MEDIA_CAPABILITY_PROFILES.find((profile) =>
    platformMediaProfileMatches(profile, mediaCapabilities)
  );
}

function describeMissingPlatformMediaCapabilities(mediaCapabilities: string[]): string {
  return REQUIRED_PLATFORM_MEDIA_CAPABILITY_PROFILES.map((profile) => {
    const missing = profile.capabilities
      .filter((aliases) =>
        !aliases.some((capability) => mediaCapabilities.includes(capability.toLowerCase()))
      )
      .map((aliases) => aliases[0] ?? "unknown");
    return `${profile.label}: ${missing.length > 0 ? missing.join(", ") : "none"}`;
  }).join("; ");
}

function platformMediaProfileMatches(
  profile: RequiredPlatformMediaCapabilityProfile,
  mediaCapabilities: string[]
): boolean {
  return profile.capabilities.every((aliases) =>
    aliases.some((capability) => mediaCapabilities.includes(capability.toLowerCase()))
  );
}

function buildPeerNotReadyMessage(peer: LanPeerInfo, transportKind: string): string {
  const transportList = peer.transports.length > 0 ? peer.transports.join(", ") : "none";
  if (!peer.p2p_available) {
    return `LAN peer is discovered but not P2P available: ${peer.device_id}`;
  }
  if (transportKind.toLowerCase() === "quic") {
    const lower = peer.transports.map((transport) => transport.toLowerCase());
    const mediaCapabilities = (peer.media_capabilities ?? []).map((capability) =>
      capability.toLowerCase()
    );
    const mediaProtocolVersion = peer.media_protocol_version ?? 0;
    if (lower.includes(QUIC_DATAGRAM_MEDIA_CAPABILITY)) {
      const missing = [
        QUIC_2K144_MEDIA_CAPABILITY,
        MEDIA_PROFILE_CONTROL_CAPABILITY,
      ]
        .filter((capability) => !lower.includes(capability));
      if (missing.length > 0) {
        return `LAN peer supports ${QUIC_DATAGRAM_MEDIA_CAPABILITY} but not required media controls [${missing.join(", ")}]: ${peer.device_id} supports ${transportList}. Rebuild and restart the peer mrd-service/Rdesk from the latest main branch.`;
      }
    }
    if (lower.includes("quic") && !lower.includes(QUIC_DATAGRAM_MEDIA_CAPABILITY)) {
      return `LAN peer advertises legacy quic but not ${QUIC_DATAGRAM_MEDIA_CAPABILITY}: ${peer.device_id} supports ${transportList}. Rebuild and restart the peer mrd-service/Rdesk from the latest main branch.`;
    }
    const hasMediaV3 =
      lower.includes(QUIC_DATAGRAM_MEDIA_V3_CAPABILITY) ||
      mediaCapabilities.includes(QUIC_DATAGRAM_MEDIA_V3_CAPABILITY);
    const hasMediaV2 =
      lower.includes(QUIC_DATAGRAM_MEDIA_V2_CAPABILITY) ||
      mediaCapabilities.includes(QUIC_DATAGRAM_MEDIA_V2_CAPABILITY);
    const supportsMediaProtocol =
      (mediaProtocolVersion >= 3 && hasMediaV3) ||
      (mediaProtocolVersion >= 2 && hasMediaV2);
    if (!supportsMediaProtocol) {
      return `LAN peer is not on a compatible QUIC media protocol: ${peer.device_id} supports ${transportList}, media protocol ${mediaProtocolVersion || "unknown"}. Rebuild and restart the peer mrd-service/Rdesk from the same branch.`;
    }
    const supportedPlatformProfile =
      findSupportedPlatformMediaCapabilityProfile(mediaCapabilities);
    if (!supportedPlatformProfile) {
      return `LAN peer is missing a complete platform media capability profile: ${peer.device_id}. Missing by profile [${describeMissingPlatformMediaCapabilities(mediaCapabilities)}]. Rebuild/restart the peer and verify native capture/codec/render support.`;
    }
    return `LAN peer does not support ${QUIC_2K144_MEDIA_CAPABILITY}: ${peer.device_id} supports ${transportList}`;
  }
  return `LAN peer does not support ${transportKind}: ${peer.device_id} supports ${transportList}`;
}

function formatValidationMode(mode: LanE2EAutomationReport["validationMode"]): string {
  return mode === "webrtc_rtp" ? "WebRTC RTP data plane" : "QUIC datagram data plane";
}

function evaluateMediaProfileProbe(
  probe: ProbeSnapshot,
  requestedProfile: MediaProfile | undefined,
  captureSource: CaptureSource | undefined,
  validationMode: LanE2EAutomationReport["validationMode"]
): ProfileProbeResult | undefined {
  if (validationMode !== "quic_datagram" || !requestedProfile || probe.media_probe_valid !== true) {
    return undefined;
  }

  const result = evaluateProfileProbe(toCapabilityProfile(requestedProfile), probe);
  if (
    result.status === "failed" &&
    isExpectedProfileDowngrade(probe, requestedProfile, captureSource)
  ) {
    return {
      ...result,
      status: "degraded",
      error: `Runtime media profile downgraded: requested ${formatMediaProfile(
        requestedProfile
      )}, selected ${formatProbeProfile(probe)}`,
    };
  }

  return result;
}

function describeProfileProbeFailure(result: ProfileProbeResult | undefined): string | null {
  if (!result || result.status === "passed") {
    return null;
  }
  if (result.status === "degraded" || result.status === "skipped") {
    return null;
  }

  return result.error ?? `Runtime media profile probe failed: ${result.status}`;
}

function describeMediaPipelineProfileMismatch(
  snapshot: MediaPipelineSnapshot | undefined,
  requestedProfile: MediaProfile | undefined
): string | null {
  if (!snapshot || !requestedProfile) return null;

  const mismatches = [
    compareOptionalProfileString(
      "color_mode",
      requestedProfile.color_mode,
      snapshot.active_color_mode
    ),
    compareOptionalProfileString(
      "color_pipeline",
      requestedProfile.color_pipeline,
      snapshot.active_color_pipeline
    ),
    compareOptionalProfileBoolean(
      "hdr_enabled",
      requestedProfile.hdr_enabled,
      snapshot.active_hdr_enabled
    ),
  ].filter((entry): entry is string => Boolean(entry));

  if (mismatches.length === 0) return null;
  return `Runtime media pipeline profile mismatch: requested ${formatMediaProfile(
    requestedProfile
  )}; ${mismatches.join(", ")}`;
}

function compareOptionalProfileString(
  label: string,
  expected: string | null | undefined,
  actual: string | null | undefined
): string | null {
  if (!expected) return null;
  const normalizedExpected = expected.trim().toLowerCase();
  const normalizedActual = actual?.trim().toLowerCase();
  if (!normalizedActual && isDefaultProfileMetadataValue(label, normalizedExpected)) return null;
  if (normalizedExpected === normalizedActual) return null;
  return `${label} ${normalizedExpected}/${normalizedActual ?? "missing"}`;
}

function compareOptionalProfileBoolean(
  label: string,
  expected: boolean | null | undefined,
  actual: boolean | null | undefined
): string | null {
  if (expected == null) return null;
  if (actual == null && expected === false) return null;
  if (expected === actual) return null;
  return `${label} ${expected}/${actual ?? "missing"}`;
}

function isDefaultProfileMetadataValue(label: string, value: string): boolean {
  return (
    (label === "color_mode" && value === "full") ||
    (label === "color_pipeline" && value === "sdr8")
  );
}

function isExpectedProfileDowngrade(
  probe: ProbeSnapshot,
  requestedProfile: MediaProfile,
  captureSource: CaptureSource | undefined
): boolean {
  const actualWidth = probe.media_probe_width ?? 0;
  const actualHeight = probe.media_probe_height ?? 0;
  const actualFps = probe.media_probe_target_fps ?? 0;
  const actualBitrate = probe.media_probe_target_bitrate_mbps ?? 0;
  if (actualWidth <= 0 || actualHeight <= 0 || actualFps <= 0 || actualBitrate <= 0) {
    return false;
  }
  if (
    actualWidth > requestedProfile.width ||
    actualHeight > requestedProfile.height ||
    actualFps > requestedProfile.fps ||
    actualBitrate > requestedProfile.bitrate_mbps
  ) {
    return false;
  }

  const fit = captureSource
    ? fitSourceWithinProfile(captureSource, requestedProfile)
    : undefined;
  const dimensionsMatchSourceFit =
    !fit || (actualWidth === fit.width && actualHeight === fit.height);
  return dimensionsMatchSourceFit && isActualProfileDowngraded(probe, requestedProfile);
}

function fitSourceWithinProfile(
  source: CaptureSource,
  profile: MediaProfile
): { width: number; height: number } | undefined {
  if (source.width <= 0 || source.height <= 0) return undefined;
  const scale = Math.min(
    profile.width / source.width,
    profile.height / source.height,
    1
  );
  return {
    width: evenDimension(Math.max(2, Math.round(source.width * scale))),
    height: evenDimension(Math.max(2, Math.round(source.height * scale))),
  };
}

function evenDimension(value: number): number {
  return Math.max(2, value & ~1);
}

function isActualProfileDowngraded(
  probe: ProbeSnapshot,
  requestedProfile: MediaProfile
): boolean {
  return (
    (probe.media_probe_width ?? requestedProfile.width) !== requestedProfile.width ||
    (probe.media_probe_height ?? requestedProfile.height) !== requestedProfile.height ||
    (probe.media_probe_target_fps ?? requestedProfile.fps) !== requestedProfile.fps ||
    (probe.media_probe_target_bitrate_mbps ?? requestedProfile.bitrate_mbps) !==
      requestedProfile.bitrate_mbps
  );
}

function formatMediaProfile(profile: MediaProfile): string {
  const codec = [normalizeMediaCodec(profile.codec), profile.codec_profile]
    .filter(Boolean)
    .join(" ");
  const parts = [
    `${profile.width}x${profile.height} @ ${profile.fps} FPS / ${profile.bitrate_mbps} Mbps`,
    codec,
  ];

  if (profile.bit_depth) parts.push(`${profile.bit_depth}-bit`);
  if (profile.pixel_format) parts.push(profile.pixel_format);
  if (profile.hdr_enabled === true) parts.push("HDR");
  if (profile.color_mode) parts.push(`color=${profile.color_mode}`);
  if (profile.color_pipeline) parts.push(`pipeline=${profile.color_pipeline}`);

  return parts.filter(Boolean).join(" / ");
}

function formatProbeProfile(probe: ProbeSnapshot): string {
  return `${probe.media_probe_width ?? 0}x${probe.media_probe_height ?? 0} @ ${
    probe.media_probe_target_fps ?? 0
  } FPS / ${probe.media_probe_target_bitrate_mbps ?? 0} Mbps`;
}

function toCapabilityProfile(profile: MediaProfile): CapabilityProfile {
  return {
    id: "runtime.requested_media_profile",
    width: profile.width,
    height: profile.height,
    fps: profile.fps,
    bitrate_mbps: profile.bitrate_mbps,
    codec: normalizeMediaCodec(profile.codec),
    ...(profile.codec_profile ? { codec_profile: profile.codec_profile } : {}),
    ...(profile.bit_depth ? { bit_depth: profile.bit_depth } : {}),
    ...(profile.chroma_subsampling ? { chroma_subsampling: profile.chroma_subsampling } : {}),
    ...(profile.pixel_format ? { pixel_format: profile.pixel_format } : {}),
    ...(profile.hdr_enabled !== undefined && profile.hdr_enabled !== null
      ? { hdr_enabled: profile.hdr_enabled }
      : {}),
    ...(profile.color_mode ? { color_mode: profile.color_mode } : {}),
    ...(profile.color_pipeline ? { color_pipeline: profile.color_pipeline } : {}),
    required_capabilities: [],
  };
}

function normalizeMediaCodec(codec: string): CapabilityProfile["codec"] {
  const normalized = codec.trim().toLowerCase().replace(/\./g, "");
  if (normalized === "hevc" || normalized === "h265") return "hevc";
  if (normalized === "av1") return "av1";
  return "h264";
}

function createDefaultSessionId(peerDeviceId: string, now: number): string {
  const safePeer = peerDeviceId.replace(/[^a-zA-Z0-9_-]/g, "-");
  return `lan-e2e-${safePeer}-${now}`;
}

async function ensureLocalDeviceRegistered(
  commands: LanE2EAutomationCommands,
  runtime: RuntimeSnapshot,
  now: () => number
): Promise<string | null> {
  if (runtime.is_registered && runtime.device_id) {
    return runtime.device_id;
  }

  const hardwareInfo = await unwrap(
    commands.getHardwareInfo(),
    "local_device_registration_failed"
  );
  const deviceId = buildLocalLanDeviceId(hardwareInfo.motherboard_serial, now);
  const deviceName = hardwareInfo.hostname?.trim() || "Rdesk LAN Device";
  return await unwrap(
    commands.ipcRegisterDevice(deviceId, deviceName),
    "local_device_registration_failed"
  );
}

function buildLocalLanDeviceId(hardwareSerial: string, now: () => number): string {
  const sanitized = hardwareSerial.replace(/[^a-zA-Z0-9]/g, "").slice(-16);
  return sanitized ? `lan-${sanitized}` : `lan-local-${now()}`;
}

function lanBuildIdsMatch(actual?: string | null, expected?: string | null): boolean {
  const actualBuild = actual?.trim();
  const expectedBuild = expected?.trim();
  if (!expectedBuild) return true;
  if (!actualBuild) return false;
  return (
    actualBuild === expectedBuild ||
    actualBuild.startsWith(expectedBuild) ||
    expectedBuild.startsWith(actualBuild)
  );
}

async function unwrap<T>(
  resultPromise: Promise<AdapterResult<T>>,
  reason: LanE2EFailureReason
): Promise<T> {
  const result = await resultPromise;
  if (result.ok) return result.value;
  throw new LanE2ECommandError(reason, result.error.message);
}

class LanE2ECommandError extends Error {
  constructor(
    public readonly reason: LanE2EFailureReason,
    message: string
  ) {
    super(message);
    this.name = "LanE2ECommandError";
  }
}

function stageForFailure(reason: LanE2EFailureReason): LanE2EStageEvent["stage"] {
  switch (reason) {
    case "service_unhealthy":
    case "local_device_registration_failed":
    case "peer_not_found":
    case "peer_version_mismatch":
    case "peer_not_ready":
    case "peer_pairing_required":
      return "preflight";
    case "user_consent_required":
      return "session";
    case "session_start_failed":
      return "pairing";
    case "capture_source_failed":
      return "capture_source";
    case "display_mode_failed":
      return "display_mode";
    case "receiver_start_failed":
      return "receiver";
    case "display_window_failed":
      return "display";
    case "control_input_unsupported":
    case "control_input_failed":
      return "control";
    case "fault_injection_unsupported":
    case "fault_injection_failed":
      return "fault";
    case "stop_failed":
      return "cleanup";
    default:
      return "sample";
  }
}

function sleep(ms: number): Promise<void> {
  if (ms <= 0) return Promise.resolve();
  return new Promise((resolve) => setTimeout(resolve, ms));
}
