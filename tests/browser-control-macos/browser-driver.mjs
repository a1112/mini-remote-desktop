#!/usr/bin/env node

import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { TERMINAL_GUEST_PHASES } from "./browser-driver-phase.mjs";
import { inspectLocalTarget } from "./preflight.mjs";

const reportDir = resolve(process.env.MRD_MACOS_BROWSER_CONTROL_REPORT_DIR ?? resolve(process.cwd(), "artifacts/e2e/browser-control-macos"));
mkdirSync(reportDir, { recursive: true });
const reportPath = resolve(reportDir, "browser-driver.json");
const browserUrl = process.env.MRD_BROWSER_URL ?? "http://127.0.0.1:9531";
const sessionModule = process.env.MRD_BROWSER_SESSION_MODULE ?? "/src/app/services/browserRemoteSessionService.ts";
const targetReadyPath = process.env.MRD_MACOS_CONTROL_TARGET_READY;
const targetActivatePath = process.env.MRD_MACOS_CONTROL_TARGET_ACTIVATE;
const serverConfigModule = process.env.MRD_BROWSER_SERVER_CONFIG_MODULE ?? "/src/app/services/serverConfig.ts";
const timeoutMs = Number(process.env.MRD_MACOS_BROWSER_CONTROL_TIMEOUT_MS ?? 120_000);
const targetDeviceId = process.env.MRD_BROWSER_DEVICE_ID?.trim();
const passwordFile = process.env.MRD_BROWSER_PASSWORD_FILE;
const directPassword = process.env.MRD_BROWSER_PASSWORD;
const NORMAL_CLOSE_TIMEOUT_MS = 12_000;
const SIGNAL_CLOSE_TIMEOUT_MS = 1_500;
const BROWSER_CLOSE_TIMEOUT_MS = 1_500;

function writeJson(path, value) {
  writeFileSync(path, `${JSON.stringify(value, null, 2)}\n`, "utf8");
}

function bounded(operation, timeoutMs, label) {
  return new Promise((resolvePromise, rejectPromise) => {
    let settled = false;
    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      const error = new Error(`${label} timed out after ${timeoutMs}ms`);
      error.timedOut = true;
      rejectPromise(error);
    }, timeoutMs);
    Promise.resolve().then(operation).then(value => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolvePromise(value);
    }, error => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      rejectPromise(error);
    });
  });
}

function safeError(error, secret = "") {
  const message = error instanceof Error ? error.message : String(error);
  return secret && message.includes(secret) ? message.split(secret).join("[redacted]") : message;
}

function redactTimeline(timeline, secret) {
  return (Array.isArray(timeline) ? timeline : []).map(state => ({
    ...state,
    error: state?.error ? safeError(state.error, secret) : null,
  }));
}

function redactState(state, secret) {
  if (!state || typeof state !== "object" || Array.isArray(state)) return null;
  return {
    at: Number.isFinite(state.at) ? state.at : Date.now(),
    phase: typeof state.phase === "string" ? state.phase : null,
    grantedScopes: Array.isArray(state.grantedScopes) ? [...state.grantedScopes] : [],
    frameWidth: Number.isFinite(state.frameWidth) ? state.frameWidth : null,
    frameHeight: Number.isFinite(state.frameHeight) ? state.frameHeight : null,
    route: state.route === "direct" || state.route === "relay" ? state.route : null,
    error: state.error ? safeError(state.error, secret) : null,
  };
}

function normalizedUrl(value) {
  if (typeof value !== "string" || !value || value.includes("?") || value.includes("#")) return null;
  try {
    const parsed = new URL(value);
    if (parsed.username || parsed.password) return null;
    return `${parsed.protocol}//${parsed.host}${parsed.pathname.replace(/\/+$/, "")}`;
  } catch {
    return null;
  }
}

function blockedError(message) {
  const error = new Error(message);
  error.blocked = true;
  return error;
}

function isBlocked(error) {
  if (error?.blocked) return true;
  const message = safeError(error).toLowerCase();
  return /consent|同意|permission|权限|accessibility|screen recording|playwright|browser.*(not|unavailable)|cannot find package|module not found|target.*ready|未找到|超时/.test(message);
}

function readPassword() {
  if (passwordFile) {
    if (!existsSync(passwordFile)) throw blockedError("MRD_BROWSER_PASSWORD_FILE does not exist");
    const value = readFileSync(passwordFile, "utf8").trim();
    if (!value) throw blockedError("MRD_BROWSER_PASSWORD_FILE is empty");
    return { value, source: "file" };
  }
  if (typeof directPassword === "string" && directPassword.length > 0) return { value: directPassword, source: "environment" };
  throw blockedError("MRD_BROWSER_PASSWORD_FILE or MRD_BROWSER_PASSWORD is required");
}

function readTargetReady() {
  if (!targetReadyPath) throw blockedError("the runner did not provide MRD_MACOS_CONTROL_TARGET_READY");
  if (!existsSync(targetReadyPath)) throw blockedError("the native AppKit control target is not ready");
  let value;
  try { value = JSON.parse(readFileSync(targetReadyPath, "utf8")); } catch { throw blockedError("the native AppKit control target readiness is invalid"); }
  const point = value?.controlPoint;
  const display = value?.quartzDisplayBounds ?? value?.display;
  const displayX = display?.x ?? display?.frameX;
  const displayY = display?.y ?? display?.frameY;
  const displayWidth = display?.width ?? display?.frameWidth;
  const displayHeight = display?.height ?? display?.frameHeight;
  const numeric = [point?.x, point?.y, displayX, displayY, displayWidth, displayHeight];
  if (!numeric.every(Number.isFinite) || displayWidth <= 0 || displayHeight <= 0) throw blockedError("the native AppKit control target has invalid geometry");
  return value;
}

async function activateNativeTarget(timeout) {
  if (!targetActivatePath) throw blockedError("the runner did not provide MRD_MACOS_CONTROL_TARGET_ACTIVATE");
  writeFileSync(targetActivatePath, `${Date.now()}\n`, "utf8");
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    const outputPath = process.env.MRD_MACOS_CONTROL_TARGET_OUTPUT;
    if (outputPath && existsSync(outputPath)) {
      try {
        const state = JSON.parse(readFileSync(outputPath, "utf8"));
        if (state.activationCount > 0 && state.isKeyWindow === true && state.isFirstResponder === true) return state;
      } catch {
        // The target writes atomically; keep polling if a caller reads during a rename.
      }
    }
    await new Promise(resolvePromise => setTimeout(resolvePromise, 25));
  }
  throw blockedError("the native AppKit target did not become the key window and first responder");
}

function controlPointInVideo(target, videoWidth, videoHeight) {
  const display = target.quartzDisplayBounds ?? target.display;
  const point = target.controlPoint;
  // MacosControlTarget writes a quartz-global-top-left point. mrd-service
  // scales this frame coordinate into the selected capture bounds; do not
  // apply a second AppKit Y flip here.
  const displayX = display.x ?? display.frameX;
  const displayY = display.y ?? display.frameY;
  const displayWidth = display.width ?? display.frameWidth;
  const displayHeight = display.height ?? display.frameHeight;
  const x = (point.x - displayX) / displayWidth * videoWidth;
  const y = (point.y - displayY) / displayHeight * videoHeight;
  if (![x, y].every(Number.isFinite)) throw blockedError("the native AppKit control target point is not finite");
  return {
    x: Math.max(0, Math.min(videoWidth - 1, Math.round(x))),
    y: Math.max(0, Math.min(videoHeight - 1, Math.round(y))),
  };
}

async function loadPlaywright() {
  const specifier = process.env.MRD_PLAYWRIGHT_MODULE ?? "playwright";
  try {
    const imported = await import(specifier);
    const module = imported.default && imported.default.chromium ? imported.default : imported;
    if (!module?.chromium?.launch) throw new Error("the configured Playwright module does not export chromium");
    return { module, specifier };
  } catch (error) {
    throw blockedError(`unable to load Playwright module: ${safeError(error)}`);
  }
}

async function installGuestFlow(page, { password, deviceId }) {
  return page.evaluate(async ({ modulePath, targetDeviceId, temporaryPassword }) => {
    const video = document.createElement("video");
    video.muted = true;
    video.autoplay = true;
    video.playsInline = true;
    video.setAttribute("aria-hidden", "true");
    document.body.style.cssText = "margin:0;background:#08111f;color:#e5eefb;font-family:system-ui,sans-serif";
    // Keep the real React app mounted for authentication/session lifecycle,
    // but put the evidence surface in its own viewport-level stacking layer.
    // The app's #root owns the normal 100vh layout and would otherwise push
    // this video below the fold in a viewport screenshot.
    const stage = document.createElement("section");
    stage.dataset.mrdBrowserControlStage = "true";
    stage.setAttribute("aria-label", "Rdesk browser-control decoded frame");
    stage.style.cssText = "position:fixed;inset:0;z-index:2147483647;display:flex;flex-direction:column;align-items:center;overflow:hidden;box-sizing:border-box;padding:0;background:#08111f;isolation:isolate;pointer-events:none";
    const title = document.createElement("div");
    title.textContent = "Rdesk browser-control decoded frame";
    title.style.cssText = "flex:0 0 auto;box-sizing:border-box;width:100%;padding:12px 16px;font-size:16px;font-weight:600;text-align:center";
    video.style.cssText = "display:block;flex:0 1 auto;width:min(100vw,1280px);height:auto;max-height:calc(100vh - 52px);object-fit:contain;background:#000";
    stage.append(title, video);
    document.body.append(stage);
    const timeline = [];
    let frameCount = 0;
    let handle;
    let sessionId;
    let stopped = false;
    const reportState = entry => {
      const callback = window.__mrdBrowserControlProgress;
      if (typeof callback === "function") void Promise.resolve(callback(entry)).catch(() => undefined);
    };
    const waiters = [];
    const notify = () => {
      for (let index = waiters.length - 1; index >= 0; index -= 1) {
        const waiter = waiters[index];
        if (waiter.done()) { waiters.splice(index, 1); waiter.resolve(); }
      }
    };
    const waitUntil = (predicate, timeout) => new Promise((resolve, reject) => {
      const timer = setTimeout(() => { const index = waiters.findIndex(waiter => waiter.resolve === resolve); if (index >= 0) waiters.splice(index, 1); reject(new Error("browser guest flow timed out")); }, timeout);
      waiters.push({
        resolve: () => { clearTimeout(timer); resolve(); },
        done: predicate,
      });
      notify();
    });
    const state = { phase: "waiting_consent", grantedScopes: [] };
    const stateError = { value: null };
    let frameResolve;
    let frameReject;
    const frameReady = new Promise((resolve, reject) => { frameResolve = resolve; frameReject = reject; });
    const markFrame = () => {
      if (stopped || video.videoWidth <= 0 || video.videoHeight <= 0) return;
      frameCount += 1;
      if (frameCount === 1) handle?.markVideoReady(video.videoWidth, video.videoHeight);
      frameResolve?.({ width: video.videoWidth, height: video.videoHeight, frameCount });
      frameResolve = undefined;
      frameReject = undefined;
    };
    const scheduleFrame = () => {
      if (typeof video.requestVideoFrameCallback === "function") video.requestVideoFrameCallback(() => { markFrame(); if (!stopped) scheduleFrame(); });
      else if (video.readyState >= 2) { markFrame(); if (!stopped) setTimeout(scheduleFrame, 50); }
      else if (!stopped) setTimeout(scheduleFrame, 50);
    };
    const onState = next => {
      Object.assign(state, next, { grantedScopes: [...(next.grantedScopes ?? [])] });
      const entry = { at: Date.now(), phase: state.phase, grantedScopes: [...state.grantedScopes], frameWidth: state.frameWidth ?? null, frameHeight: state.frameHeight ?? null, route: state.route ?? null, error: state.error ?? null };
      timeline.push(entry);
      reportState(entry);
      if (state.phase === "failed" || state.phase === "denied") stateError.value = state.error || "browser guest flow was not authorized";
      notify();
    };
    const onVideoStream = stream => {
      video.srcObject = stream;
      void video.play().catch(error => { frameReject?.(error); frameReject = undefined; });
      scheduleFrame();
    };
    const cleanupInputs = reason => handle?.releaseInputs(reason).catch(() => undefined);
    window.addEventListener("blur", () => cleanupInputs("window_blur"), { once: false });
    window.addEventListener("pagehide", () => cleanupInputs("page_hidden"), { once: false });
    try {
      const service = await import(modulePath);
      const created = await service.createBrowserRemoteSession(targetDeviceId, {
        temporaryPassword,
        targetDeviceName: "macOS browser-control acceptance",
        targetOs: "macos",
        requestedProfile: { codec: "h264", width: 1280, height: 720, fps: 30, bitrate_mbps: 8 },
      });
      sessionId = created.sessionId;
      handle = service.attachBrowserRemoteSession(sessionId, { onState, onVideoStream });
      window.__mrdBrowserControlDriver = {
        sessionId, handle, state, timeline, frameReady, waitUntil, stopping: false,
        snapshot: () => ({ sessionId, state: { ...state, grantedScopes: [...state.grantedScopes] }, timeline: [...timeline], frameCount }),
      };
      return { sessionId };
    } catch (error) {
      frameReject?.(error);
      throw error;
    }
  }, { modulePath: sessionModule, targetDeviceId: deviceId, temporaryPassword: password });
}

async function waitForStreaming(page, timeout) {
  return page.evaluate(async ({ timeoutMs, terminalPhases }) => {
    const isTerminal = phase => terminalPhases.includes(phase);
    const driver = window.__mrdBrowserControlDriver;
    if (!driver) throw new Error("browser guest flow was not installed");
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      if (isTerminal(driver.state.phase)) throw new Error(driver.state.error || `browser guest flow ended in ${driver.state.phase}`);
      if (driver.state.phase === "streaming" && driver.state.grantedScopes.includes("input.pointer") && driver.state.grantedScopes.includes("input.keyboard")) return driver.snapshot();
      await new Promise(resolve => setTimeout(resolve, 100));
    }
    throw new Error("waiting for browser guest consent, WebRTC streaming, or input scopes timed out");
  }, { timeoutMs: timeout, terminalPhases: TERMINAL_GUEST_PHASES });
}

async function waitForDecodedFrames(page, timeout, minimum = 2) {
  return page.evaluate(async ({ timeoutMs, minimumFrames, terminalPhases }) => {
    const isTerminal = phase => terminalPhases.includes(phase);
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      const snapshot = window.__mrdBrowserControlDriver?.snapshot?.();
      if (isTerminal(snapshot?.state?.phase)) throw new Error(snapshot.state.error || `browser guest flow ended in ${snapshot.state.phase}`);
      if (snapshot?.frameCount >= minimumFrames) return snapshot;
      await new Promise(resolvePromise => setTimeout(resolvePromise, 25));
    }
    throw new Error(`decoded video frame count stayed below ${minimumFrames}`);
  }, { timeoutMs: timeout, minimumFrames: minimum, terminalPhases: TERMINAL_GUEST_PHASES });
}

async function screenshotStageEvidence(page) {
  return page.evaluate(() => {
    const stage = document.querySelector("[data-mrd-browser-control-stage]");
    const video = stage?.querySelector("video");
    if (!stage || !video) throw new Error("browser screenshot stage is unavailable");
    const rectangle = node => {
      const rect = node.getBoundingClientRect();
      return { x: rect.x, y: rect.y, width: rect.width, height: rect.height };
    };
    const stageRect = rectangle(stage);
    const videoRect = rectangle(video);
    if (stageRect.width <= 0 || stageRect.height <= 0 || videoRect.width <= 0 || videoRect.height <= 0) {
      throw new Error("browser screenshot stage or decoded video has no visible bounds");
    }
    return {
      stage: stageRect,
      video: videoRect,
      ready_state: video.readyState,
      video_width: video.videoWidth,
      video_height: video.videoHeight,
    };
  });
}

async function sendActions(page, { point, keyCode, timeout }) {
  return page.evaluate(async ({ actionPoint, actionKeyCode, actionTimeout }) => {
    const driver = window.__mrdBrowserControlDriver;
    if (!driver?.handle) throw new Error("browser guest handle is unavailable");
    if (driver.state.phase !== "streaming") throw new Error("browser guest flow is not streaming");
    const actionResults = [];
    const timed = async (name, operation) => {
      if (driver.stopping) throw new Error("browser driver is stopping before input action");
      const started = performance.now();
      await Promise.race([
        operation(),
        new Promise((_, reject) => setTimeout(() => reject(new Error(`${name} acknowledgement timed out`)), actionTimeout)),
      ]);
      actionResults.push({ name, duration_ms: Math.round(performance.now() - started) });
    };
    await timed("pointer_down", () => driver.handle.sendPointerAction(actionPoint, { kind: "mouse_button", button: "left", pressed: true }));
    await timed("pointer_up", () => driver.handle.sendPointerAction(actionPoint, { kind: "mouse_button", button: "left", pressed: false }));
    await timed("key_down", () => driver.handle.sendInput({ kind: "key", key: { kind: "virtual_key", code: actionKeyCode }, pressed: true }));
    await timed("key_up", () => driver.handle.sendInput({ kind: "key", key: { kind: "virtual_key", code: actionKeyCode }, pressed: false }));
    // Hold a second pointer/key pair until releaseInputs. This distinguishes
    // the authenticated cleanup barrier from ordinary key/button-up events.
    await timed("pointer_hold_down", () => driver.handle.sendPointerAction(actionPoint, { kind: "mouse_button", button: "left", pressed: true }));
    await timed("key_hold_down", () => driver.handle.sendInput({ kind: "key", key: { kind: "virtual_key", code: actionKeyCode }, pressed: true }));
    await timed("wheel", () => driver.handle.sendPointerAction(actionPoint, { kind: "mouse_wheel", delta: 120 }));
    // Leave A and the left button held until the authenticated release-all
    // barrier. This proves cleanup emits the native key/button-up events.
    await timed("release_inputs", () => driver.handle.releaseInputs("driver_complete"));
    return { actionResults, releaseAcknowledged: true, snapshot: driver.snapshot() };
  }, { actionPoint: point, actionKeyCode: keyCode, actionTimeout: timeout });
}

async function closeGuestFlow(page, bestEffort = false) {
  if (!page) return;
  const close = page.evaluate(async () => {
    const driver = window.__mrdBrowserControlDriver;
    if (!driver?.handle) return { released: true, closed: driver?.state?.phase === "closed", phase: driver?.state?.phase ?? null };
    driver.stopping = true;
    await driver.handle.releaseInputs("driver_close");
    await driver.handle.close("driver_close");
    driver.handle = undefined;
    await new Promise(resolve => setTimeout(resolve, 0));
    return { released: true, closed: driver.state.phase === "closed", phase: driver.state.phase };
  });
  if (bestEffort) return close.catch(() => null);
  const result = await close;
  if (!result?.released || !result.closed || result.phase !== "closed") throw new Error("browser guest handle did not complete release and close cleanup");
  return result;
}

function killBrowserServerProcess(browserServer) {
  try {
    const child = browserServer?.process?.();
    const pid = child?.pid;
    if (!pid) return false;
    try { process.kill(-pid, "SIGKILL"); return true; } catch { /* not a process-group leader */ }
    try { child.kill("SIGKILL"); return true; } catch { return false; }
  } catch {
    return false;
  }
}

async function closeBrowserResources(browser, browserServer) {
  if (browser) {
    try { await bounded(() => browser.close(), BROWSER_CLOSE_TIMEOUT_MS, "Playwright browser disconnect"); }
    catch { /* server termination below is authoritative */ }
  }
  if (!browserServer) return;
  try {
    await bounded(() => browserServer.close(), BROWSER_CLOSE_TIMEOUT_MS, "Playwright browser server close");
  } catch {
    try { await bounded(() => browserServer.kill(), BROWSER_CLOSE_TIMEOUT_MS, "Playwright browser server kill"); }
    catch { killBrowserServerProcess(browserServer); }
  }
}

async function main() {
  const startedAt = new Date();
  const report = {
    schema_version: 1,
    status: "running",
    started_at: startedAt.toISOString(),
    finished_at: null,
    stage: "initializing",
    stage_history: [{ stage: "initializing", at: startedAt.toISOString() }],
    interrupted_stage: null,
    error_stage: null,
    stage_errors: [],
    browser_url: normalizedUrl(browserUrl),
    session_module: sessionModule,
    target_device_id_present: Boolean(targetDeviceId),
    password_source: passwordFile ? "file" : directPassword ? "environment" : null,
    target_ready: targetReadyPath ? resolve(targetReadyPath) : null,
    preflight: null,
    api_url: { local: null, browser: null, match: false },
    session_id: null,
    video: { decoded_frame: false, width: null, height: null, frame_count: 0 },
    state_timeline: [],
    actions: [],
    cleanup: null,
    screenshot: null,
    screenshot_stage: null,
    final_screenshot: null,
    final_screenshot_stage: null,
    target_activation: null,
    error: null,
    blocked_reason: null,
  };
  let browser;
  let browserServer;
  let page;
  let password = "";
  let normalClosed = false;
  let browserResourcesClosed = false;
  let signalStopRequested = false;
  let signalCleanupPromise;
  let stage = "initializing";
  let finalized = false;
  const persistProgress = () => {
    if (finalized) return;
    report.stage = stage;
    try { writeJson(reportPath, report); } catch { /* final report remains authoritative */ }
  };
  const setStage = nextStage => {
    stage = nextStage;
    report.stage = nextStage;
    if (report.stage_history.at(-1)?.stage !== nextStage) {
      report.stage_history.push({ stage: nextStage, at: new Date().toISOString() });
    }
    persistProgress();
  };
  const noteStageError = (error, errorStage = stage) => {
    const message = safeError(error, password);
    if (!report.error_stage) report.error_stage = errorStage;
    report.stage_errors.push({ stage: errorStage, message, at: new Date().toISOString() });
    report.error ??= `${errorStage}: ${message}`;
    persistProgress();
    return message;
  };
  const recordBrowserState = state => {
    if (finalized) return;
    const entry = redactState(state, password);
    if (!entry) return;
    report.state_timeline.push(entry);
    report.last_state = entry;
    // State callbacks are the durable source of truth. A timed-out page may
    // be gone before a final snapshot can be evaluated.
    persistProgress();
  };
  persistProgress();
  const requestSignalCleanup = () => {
    signalStopRequested = true;
    const interruptedStage = stage;
    report.interrupted_stage = interruptedStage;
    setStage("signal_cleanup");
    if (!report.error_stage) noteStageError(new Error("browser driver interrupted by signal"), interruptedStage);
    signalCleanupPromise ??= (async () => {
      // The runner's grace is five seconds. Stop an unresponsive owned browser
      // before that deadline even if a WebSocket close request never resolves.
      const forceBrowser = setTimeout(() => killBrowserServerProcess(browserServer), 3_000);
      try {
        try { await bounded(() => closeGuestFlow(page, true), SIGNAL_CLOSE_TIMEOUT_MS, "signal input cleanup"); }
        catch (error) { noteStageError(error, "signal_cleanup"); }
        await closeBrowserResources(browser, browserServer);
        browserResourcesClosed = true;
      } finally { clearTimeout(forceBrowser); }
    })();
  };
  process.once("SIGTERM", requestSignalCleanup);
  process.once("SIGINT", requestSignalCleanup);
  try {
    setStage("preflight");
    if (!targetDeviceId) throw blockedError("MRD_BROWSER_DEVICE_ID is required");
    if (!Number.isSafeInteger(timeoutMs) || timeoutMs < 1_000) throw blockedError("MRD_MACOS_BROWSER_CONTROL_TIMEOUT_MS must be at least 1000");
    const preflight = await inspectLocalTarget({ expectedDeviceId: targetDeviceId, timeoutMs: Math.min(timeoutMs, 5_000) });
    report.preflight = {
      ok: preflight.ok,
      endpoint: preflight.endpoint,
      checks: preflight.checks,
      public_server: { api_url: preflight.public_server.api_url, device_registered: preflight.public_server.device_registered, device_id: preflight.public_server.device_id, signaling_state: preflight.public_server.signaling_state },
      process: preflight.process,
      error: preflight.error,
    };
    if (!preflight.ok) throw blockedError("local mrd-service preflight did not prove a healthy registered target");
    const target = readTargetReady();
    setStage("loading_playwright");
    const { module: playwright, specifier } = await loadPlaywright();
    report.playwright_module = specifier;
    const launchOptions = {
      headless: process.env.MRD_BROWSER_HEADLESS !== "false",
      args: ["--autoplay-policy=no-user-gesture-required"],
      handleSIGHUP: false,
      handleSIGINT: false,
      handleSIGTERM: false,
    };
    if (process.env.MRD_BROWSER_EXECUTABLE_PATH) launchOptions.executablePath = process.env.MRD_BROWSER_EXECUTABLE_PATH;
    else launchOptions.channel = process.env.MRD_BROWSER_CHANNEL ?? "chrome";
    setStage("launching_browser");
    browserServer = await playwright.chromium.launchServer(launchOptions);
    browser = await playwright.chromium.connect(browserServer.wsEndpoint());
    page = await browser.newPage({ viewport: { width: 1280, height: 720 } });
    await page.exposeFunction("__mrdBrowserControlProgress", recordBrowserState);
    setStage("navigating_vite");
    await page.goto(browserUrl, { waitUntil: "domcontentloaded", timeout: Math.min(timeoutMs, 30_000) });
    if (signalStopRequested) throw new Error("browser driver interrupted during startup");
    setStage("checking_api_url");
    const browserApiUrl = await page.evaluate(async modulePath => {
      const module = await import(modulePath);
      return typeof module.SERVER_API_URL === "string" ? module.SERVER_API_URL : null;
    }, serverConfigModule);
    const localApiUrl = normalizedUrl(preflight.public_server.api_url);
    const configuredApiUrl = normalizedUrl(browserApiUrl);
    report.api_url = { local: localApiUrl, browser: configuredApiUrl, match: localApiUrl !== null && configuredApiUrl === localApiUrl };
    if (!report.api_url.match) throw blockedError("browser Vite API URL does not match the local mrd-service API URL");
    setStage("reading_credentials");
    const credentials = readPassword();
    password = credentials.value;
    setStage("creating_guest_session");
    const created = await installGuestFlow(page, { password, deviceId: targetDeviceId });
    report.session_id = created.sessionId;
    if (signalStopRequested) throw new Error("browser driver interrupted before input");
    setStage("waiting_streaming");
    const streaming = await waitForStreaming(page, timeoutMs);
    setStage("waiting_decoded_frames");
    const frame = await waitForDecodedFrames(page, timeoutMs, 2);
    const width = frame.state.frameWidth || frame.videoWidth || streaming.state?.frameWidth;
    const height = frame.state.frameHeight || frame.videoHeight || streaming.state?.frameHeight;
    if (!Number.isSafeInteger(width) || !Number.isSafeInteger(height) || width <= 0 || height <= 0) throw blockedError("decoded video frame dimensions are unavailable");
    report.video = { decoded_frame: true, width, height, frame_count: frame.frameCount };
    setStage("capturing_screenshot");
    const screenshotPath = resolve(reportDir, "browser-decoded-frame.png");
    report.screenshot_stage = await screenshotStageEvidence(page);
    await page.screenshot({ path: screenshotPath, fullPage: false });
    report.screenshot = screenshotPath;
    setStage("activating_native_target");
    const activation = await activateNativeTarget(Math.min(timeoutMs, 5_000));
    report.target_activation = { activation_count: activation.activationCount, is_key_window: activation.isKeyWindow, is_first_responder: activation.isFirstResponder };
    if (signalStopRequested) throw new Error("browser driver interrupted before input");
    const point = controlPointInVideo(target, width, height);
    setStage("sending_input");
    const actions = await sendActions(page, { point, keyCode: 65, timeout: Math.min(timeoutMs, 5_000) });
    report.actions = actions.actionResults;
    report.input_point = point;
    if (!report.state_timeline.length) report.state_timeline = redactTimeline(actions.snapshot.timeline, password);
    report.last_state = report.state_timeline.at(-1) ?? null;
    report.video.frame_count = actions.snapshot.frameCount;
    setStage("capturing_final_screenshot");
    await page.waitForTimeout(500);
    const finalScreenshotPath = resolve(reportDir, "browser-decoded-frame-with-native-text.png");
    report.final_screenshot_stage = await screenshotStageEvidence(page);
    await page.screenshot({ path: finalScreenshotPath, fullPage: false });
    report.final_screenshot = finalScreenshotPath;
    setStage("closing_guest_session");
    const cleanup = await bounded(() => closeGuestFlow(page), NORMAL_CLOSE_TIMEOUT_MS, "normal browser guest cleanup");
    report.cleanup = {
      release_acknowledged: actions.releaseAcknowledged === true,
      close_completed: cleanup.closed === true,
      final_phase: cleanup.phase,
    };
    normalClosed = true;
    if (signalStopRequested) throw new Error("browser driver was interrupted before completion");
    report.status = "passed";
  } catch (error) {
    const message = safeError(error, password);
    noteStageError(error);
    if (isBlocked(error)) { report.status = "blocked"; report.blocked_reason = message; }
    else report.status = "failed";
    persistProgress();
  } finally {
    if (signalCleanupPromise) {
      await signalCleanupPromise.catch(error => { noteStageError(error, "signal_cleanup"); });
    }
    if (page && !report.state_timeline.length) {
      await bounded(() => page.evaluate(() => window.__mrdBrowserControlDriver?.snapshot?.()), 500, "final browser snapshot").then(snapshot => {
        if (snapshot) {
          report.state_timeline = redactTimeline(snapshot.timeline, password);
          report.video.frame_count = snapshot.frameCount;
          report.last_state = report.state_timeline.at(-1) ?? null;
        }
      }).catch(() => undefined);
    }
    if (!normalClosed) {
      setStage(signalStopRequested ? "signal_failure_cleanup" : "failure_cleanup");
      try { await bounded(() => closeGuestFlow(page, true), SIGNAL_CLOSE_TIMEOUT_MS, "failure input cleanup"); }
      catch (error) { noteStageError(error, stage); }
    }
    if (!browserResourcesClosed) {
      setStage("closing_browser");
      try { await closeBrowserResources(browser, browserServer); }
      catch (error) { noteStageError(error, stage); }
      browserResourcesClosed = true;
    }
    if (signalStopRequested) {
      report.status = "failed";
      report.blocked_reason = null;
      if (!report.error) noteStageError(new Error("browser driver interrupted by signal"), "signal_cleanup");
    }
    password = "";
    report.finished_at = new Date().toISOString();
    report.stage = report.status === "passed" ? "completed" : (report.error_stage ?? report.stage);
    finalized = true;
    writeJson(reportPath, report);
  }
  process.stdout.write(`browser-driver ${report.status}\n`);
  if (report.status === "passed") return;
  process.exitCode = report.status === "blocked" ? 2 : 1;
}

main().catch(error => {
  process.stderr.write(`browser-driver failed: ${safeError(error)}\n`);
  process.exitCode = isBlocked(error) ? 2 : 1;
});
