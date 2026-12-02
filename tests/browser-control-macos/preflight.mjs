#!/usr/bin/env node

import { createHash } from "node:crypto";
import { execFile as execFileCallback } from "node:child_process";
import { createReadStream } from "node:fs";
import { access } from "node:fs/promises";
import { userInfo } from "node:os";
import { createConnection } from "node:net";
import { dirname, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { promisify } from "node:util";

const execFile = promisify(execFileCallback);

export const MAX_IPC_MESSAGE_SIZE = 16 * 1024 * 1024;
export const DEFAULT_IPC_TIMEOUT_MS = 3_000;
export const IPC_ALLOWED_REQUESTS = Object.freeze([
  "GetPublicServerStatus",
  "GetShellStatus",
]);

const REPOSITORY_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const SAFE_DEVICE_ID = /^[A-Za-z0-9_-]{1,128}$/;
const SAFE_GIT_HEAD = /^[0-9a-f]{40}$/i;
const SAFE_SIGNALING_STATES = new Set([
  "disabled",
  "connecting",
  "authenticated",
  "backoff",
  "stopped",
]);

export class IpcPreflightError extends Error {
  constructor(code, message = code) {
    super(message);
    this.name = "IpcPreflightError";
    this.code = code;
  }
}

function fail(code, message = code) {
  return new IpcPreflightError(code, message);
}

function environment(options) {
  return options?.env ?? process.env;
}

function currentUid() {
  if (typeof process.getuid === "function") return process.getuid();
  return userInfo().uid;
}

export function defaultServiceEndpoint(env = process.env) {
  const configured = typeof env.MRD_SERVICE_IPC_ENDPOINT === "string"
    ? env.MRD_SERVICE_IPC_ENDPOINT.trim()
    : "";
  return configured || `/tmp/mrd-service-${currentUid()}/service.sock`;
}

function normalizeReadArguments(request, options = {}) {
  if (!request || typeof request !== "object" || Array.isArray(request)) {
    throw fail("IPC_REQUEST_INVALID");
  }
  if (typeof request.type !== "string" || !IPC_ALLOWED_REQUESTS.includes(request.type)) {
    throw fail("IPC_REQUEST_NOT_ALLOWED");
  }
  if (Object.keys(request).some((key) => key !== "type")) {
    throw fail("IPC_REQUEST_NOT_ALLOWED");
  }

  const env = environment(options);
  const endpoint = typeof options.endpoint === "string" && options.endpoint.trim()
    ? options.endpoint.trim()
    : defaultServiceEndpoint(env);
  const timeoutMs = Number(options.timeoutMs ?? DEFAULT_IPC_TIMEOUT_MS);
  if (!Number.isFinite(timeoutMs) || timeoutMs <= 0) throw fail("IPC_TIMEOUT_INVALID");
  return { request, endpoint, timeoutMs };
}

function encodeMessage(value) {
  const body = Buffer.from(JSON.stringify(value), "utf8");
  if (body.length > MAX_IPC_MESSAGE_SIZE) throw fail("IPC_FRAME_TOO_LARGE");
  const prefix = Buffer.allocUnsafe(4);
  prefix.writeUInt32LE(body.length, 0);
  return Buffer.concat([prefix, body]);
}

function decodeMessage(buffer) {
  try {
    return JSON.parse(buffer.toString("utf8"));
  } catch {
    throw fail("IPC_RESPONSE_INVALID_JSON");
  }
}

/**
 * Send one bounded, read-only IPC request and read one bounded response.
 * Callers pass `{ type }` plus optional `{ endpoint, timeoutMs, env }`.
 * Only GetPublicServerStatus and GetShellStatus are accepted by design.
 */
export async function readIpcRequest(request, options = {}) {
  const { request: normalizedRequest, endpoint, timeoutMs } = normalizeReadArguments(request, options);
  const encoded = encodeMessage(normalizedRequest);

  return new Promise((resolveResponse, rejectResponse) => {
    let settled = false;
    let received = Buffer.alloc(0);
    let expectedLength = null;
    let socket;
    let deadlineTimer;

    const finish = (error, value) => {
      if (settled) return;
      settled = true;
      if (deadlineTimer) clearTimeout(deadlineTimer);
      if (socket) socket.destroy();
      if (error) rejectResponse(error);
      else resolveResponse(value);
    };

    const onData = (chunk) => {
      if (settled) return;
      received = Buffer.concat([received, chunk]);
      if (expectedLength === null && received.length >= 4) {
        expectedLength = received.readUInt32LE(0);
        if (expectedLength > MAX_IPC_MESSAGE_SIZE) {
          finish(fail("IPC_FRAME_TOO_LARGE"));
          return;
        }
      }
      if (expectedLength !== null && received.length > expectedLength + 4) {
        finish(fail("IPC_RESPONSE_TRAILING_DATA"));
        return;
      }
      if (expectedLength !== null && received.length >= expectedLength + 4) {
        const body = received.subarray(4, expectedLength + 4);
        try {
          finish(null, decodeMessage(body));
        } catch (error) {
          finish(error instanceof IpcPreflightError ? error : fail("IPC_RESPONSE_INVALID_JSON"));
        }
      }
    };

    // Socket#setTimeout is an inactivity timer. A peer can otherwise keep
    // this read alive forever by dribbling one byte before each idle period.
    // The preflight deadline covers connect, write, and the complete response.
    deadlineTimer = setTimeout(() => finish(fail("IPC_TIMEOUT")), timeoutMs);
    try {
      socket = createConnection({ path: endpoint });
    } catch {
      finish(fail("IPC_CONNECT"));
      return;
    }
    socket.once("connect", () => {
      // Keep the connection open until the response arrives. The service
      // accepts more requests on the same stream; finish() destroys this
      // read-only preflight connection after one response.
      socket.write(encoded);
    });
    socket.on("data", onData);
    socket.once("error", () => finish(fail("IPC_CONNECT")));
    socket.once("end", () => {
      if (!settled) finish(fail("IPC_EOF"));
    });
    socket.once("close", () => {
      if (!settled) finish(fail("IPC_EOF"));
    });
  });
}

function responseBody(response, expectedType) {
  if (!response || typeof response !== "object" || Array.isArray(response)) {
    throw fail("IPC_RESPONSE_INVALID");
  }
  if (response.type === "Error") {
    throw fail("IPC_RESPONSE_ERROR");
  }
  if (response.type !== expectedType || !response.status || typeof response.status !== "object") {
    throw fail("IPC_RESPONSE_INVALID");
  }
  return response.status;
}

function safeInteger(value) {
  return Number.isSafeInteger(value) ? value : null;
}

function safeDeviceId(value) {
  return typeof value === "string" && SAFE_DEVICE_ID.test(value) ? value : null;
}

function safeSignalingState(value) {
  return typeof value === "string" && SAFE_SIGNALING_STATES.has(value) ? value : null;
}

function isIpv4Loopback(hostname) {
  const octets = hostname.split(".");
  if (octets.length !== 4 || octets.some((octet) => !/^\d{1,3}$/.test(octet))) return false;
  const values = octets.map(Number);
  return values.every((octet) => octet >= 0 && octet <= 255) && values[0] === 127;
}

function isHttpLoopback(hostname) {
  const normalized = hostname.toLowerCase();
  return normalized === "localhost"
    || normalized === "[::1]"
    || isIpv4Loopback(normalized);
}

/**
 * Keep only the configured public API origin/path needed by a browser driver.
 * HTTP is accepted exclusively for loopback development servers; HTTPS is
 * accepted for any host, but credentials, query strings, and fragments are
 * never returned to the caller or written to evidence.
 */
function safePublicApiUrl(value) {
  if (typeof value !== "string" || value.length === 0 || value.length > 2_048 || value.trim() !== value) {
    return null;
  }
  let parsed;
  try {
    parsed = new URL(value);
  } catch {
    return null;
  }
  if (parsed.username || parsed.password || value.includes("?") || value.includes("#")) return null;
  if (parsed.protocol === "http:") {
    if (!isHttpLoopback(parsed.hostname)) return null;
  } else if (parsed.protocol !== "https:") {
    return null;
  }
  return value;
}

function safePublicStatus(status) {
  return {
    service_running: status?.service_running === true,
    api_url: safePublicApiUrl(status?.api_url),
    device_registered: status?.device_registered === true,
    device_id: safeDeviceId(status?.device_id),
    signaling_state: safeSignalingState(status?.signaling_state),
    reconnect_attempt: safeInteger(status?.reconnect_attempt) ?? 0,
    last_connected_at_ms: safeInteger(status?.last_connected_at_ms),
  };
}

function safeShellStatus(status) {
  return {
    service_pid: safeInteger(status?.service_pid),
    ui_pid: safeInteger(status?.ui_pid),
    tray_available: status?.tray_available === true,
    autostart_enabled: typeof status?.autostart_enabled === "boolean" ? status.autostart_enabled : null,
    active_session_count: safeInteger(status?.active_session_count) ?? 0,
  };
}

async function processExecutablePath(pid) {
  try {
    const result = await execFile("ps", ["-p", String(pid), "-o", "comm="], {
      timeout: 2_000,
      maxBuffer: 16 * 1024,
      encoding: "utf8",
    });
    const executable = String(result.stdout ?? "").trim().split(/\r?\n/)[0]?.trim();
    return executable || null;
  } catch {
    return null;
  }
}

async function sha256File(path) {
  try {
    await access(path);
    return await new Promise((resolveHash, rejectHash) => {
      const hash = createHash("sha256");
      const stream = createReadStream(path);
      stream.on("data", (chunk) => hash.update(chunk));
      stream.once("error", () => rejectHash(fail("BINARY_HASH_UNAVAILABLE")));
      stream.once("end", () => resolveHash(hash.digest("hex")));
    });
  } catch {
    return null;
  }
}

async function gitHead(repoRoot) {
  try {
    const result = await execFile("git", ["-C", repoRoot, "rev-parse", "HEAD"], {
      timeout: 2_000,
      maxBuffer: 4 * 1024,
      encoding: "utf8",
    });
    const head = String(result.stdout ?? "").trim();
    return SAFE_GIT_HEAD.test(head) ? head.toLowerCase() : null;
  } catch {
    return null;
  }
}

function safeChecks({ publicStatus, shellStatus, expectedDeviceId }) {
  const servicePid = safeInteger(shellStatus.service_pid);
  return {
    service_running: publicStatus.service_running,
    api_url_safe: publicStatus.api_url !== null,
    device_registered: publicStatus.device_registered,
    signaling_authenticated: publicStatus.signaling_state === "authenticated",
    pid_positive: servicePid !== null && servicePid > 0,
    no_active_sessions: shellStatus.active_session_count === 0,
    device_id_match: Boolean(expectedDeviceId)
      && publicStatus.device_id !== null
      && publicStatus.device_id === expectedDeviceId,
  };
}

/**
 * Read the local target's secret-free readiness projection and process identity.
 * This function never sends a session, consent, input, shutdown, or credential
 * request. `expectedDeviceId` defaults to MRD_BROWSER_DEVICE_ID.
 */
export async function inspectLocalTarget(options = {}) {
  const env = environment(options);
  const endpoint = typeof options.endpoint === "string" && options.endpoint.trim()
    ? options.endpoint.trim()
    : defaultServiceEndpoint(env);
  const expectedDeviceId = safeDeviceId(
    options.expectedDeviceId ?? options.deviceId ?? env.MRD_BROWSER_DEVICE_ID,
  );
  const repoRoot = resolve(options.repoRoot ?? REPOSITORY_ROOT);
  const timeoutMs = options.timeoutMs ?? DEFAULT_IPC_TIMEOUT_MS;

  let publicStatus;
  let shellStatus;
  let error = null;
  try {
    const publicResponse = await readIpcRequest({ type: "GetPublicServerStatus" }, { endpoint, timeoutMs, env });
    publicStatus = safePublicStatus(responseBody(publicResponse, "PublicServerStatus"));
    const shellResponse = await readIpcRequest({ type: "GetShellStatus" }, { endpoint, timeoutMs, env });
    shellStatus = safeShellStatus(responseBody(shellResponse, "ShellStatus"));
  } catch (caught) {
    error = { code: caught instanceof IpcPreflightError ? caught.code : "IPC_PREFLIGHT_FAILED" };
  }

  publicStatus ??= {
    service_running: false,
    api_url: null,
    device_registered: false,
    device_id: null,
    signaling_state: null,
    reconnect_attempt: 0,
    last_connected_at_ms: null,
  };
  shellStatus ??= {
    service_pid: null,
    ui_pid: null,
    tray_available: false,
    autostart_enabled: null,
    active_session_count: 0,
  };

  const checks = safeChecks({ publicStatus, shellStatus, expectedDeviceId });
  const servicePid = shellStatus.service_pid;
  const executablePath = servicePid && servicePid > 0
    ? await processExecutablePath(servicePid)
    : null;
  const binarySha256 = executablePath ? await sha256File(executablePath) : null;
  const sourceGitHead = await gitHead(repoRoot);
  const processEvidence = {
    pid: servicePid,
    executable_path: executablePath,
    binary_sha256: binarySha256,
    source_git_head: sourceGitHead,
  };

  return {
    schema_version: 1,
    ok: error === null && Object.values(checks).every(Boolean),
    endpoint,
    configured_device_id: expectedDeviceId,
    local_device_id: publicStatus.device_id,
    checks,
    public_server: publicStatus,
    shell: shellStatus,
    process: processEvidence,
    error,
  };
}

function parseCli(argv) {
  const options = {};
  for (let index = 0; index < argv.length; index += 1) {
    const flag = argv[index];
    const value = argv[index + 1];
    if (flag === "--endpoint" && value) {
      options.endpoint = value;
      index += 1;
    } else if (flag === "--device-id" && value) {
      options.expectedDeviceId = value;
      index += 1;
    } else if (flag === "--repo-root" && value) {
      options.repoRoot = value;
      index += 1;
    } else if (flag === "--timeout-ms" && value) {
      options.timeoutMs = Number(value);
      index += 1;
    } else {
      throw fail("CLI_ARGUMENT_INVALID");
    }
  }
  return options;
}

function isMainModule() {
  if (!process.argv[1]) return false;
  return pathToFileURL(resolve(process.argv[1])).href === import.meta.url;
}

if (isMainModule()) {
  try {
    const report = await inspectLocalTarget(parseCli(process.argv.slice(2)));
    process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);
    process.exitCode = report.ok ? 0 : 1;
  } catch (error) {
    const report = {
      schema_version: 1,
      ok: false,
      checks: {},
      error: { code: error instanceof IpcPreflightError ? error.code : "CLI_PREFLIGHT_FAILED" },
    };
    process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);
    process.exitCode = 2;
  }
}
