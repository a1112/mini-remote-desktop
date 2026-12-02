import assert from "node:assert/strict";
import { createServer } from "node:net";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import {
  MAX_IPC_MESSAGE_SIZE,
  inspectLocalTarget,
  readIpcRequest,
} from "./preflight.mjs";

function frame(value) {
  const body = Buffer.from(JSON.stringify(value), "utf8");
  const prefix = Buffer.allocUnsafe(4);
  prefix.writeUInt32LE(body.length, 0);
  return Buffer.concat([prefix, body]);
}

function decodeRequests(socket, onRequest) {
  let pending = Buffer.alloc(0);
  socket.on("data", (chunk) => {
    pending = Buffer.concat([pending, chunk]);
    while (pending.length >= 4) {
      const length = pending.readUInt32LE(0);
      if (pending.length < length + 4) return;
      const body = pending.subarray(4, length + 4);
      pending = pending.subarray(length + 4);
      onRequest(JSON.parse(body.toString("utf8")), socket);
    }
  });
}

function writeFragmented(socket, value) {
  const bytes = frame(value);
  const split = [1, 3, 7, bytes.length];
  let offset = 0;
  const writeNext = () => {
    if (offset >= bytes.length) {
      socket.end();
      return;
    }
    const end = Math.min(bytes.length, offset + split.shift());
    socket.write(bytes.subarray(offset, end), writeNext);
    offset = end;
  };
  writeNext();
}

test("readIpcRequest handles fragmented framing", async () => {
  const requests = [];
  const directory = await mkdtemp(join(tmpdir(), "mrd-browser-preflight-"));
  const endpoint = join(directory, "service.sock");
  const server = createServer((socket) => {
    decodeRequests(socket, (request, connection) => {
      requests.push(request);
      writeFragmented(connection, {
        type: "PublicServerStatus",
        status: {
          service_running: true,
          device_registered: true,
          device_id: "local-device",
          signaling_state: "authenticated",
        },
      });
    });
  });
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(endpoint, resolve);
  });
  try {
    const result = await readIpcRequest({ type: "GetPublicServerStatus" }, { endpoint, timeoutMs: 1_000 });
    assert.equal(result.type, "PublicServerStatus");
    assert.equal(result.status.device_id, "local-device");
    assert.deepEqual(requests, [{ type: "GetPublicServerStatus" }]);
  } finally {
    await new Promise((resolve) => server.close(() => resolve()));
    await rm(directory, { recursive: true, force: true });
  }
});

test("readIpcRequest reports invalid JSON after a complete response frame", async () => {
  const directory = await mkdtemp(join(tmpdir(), "mrd-browser-preflight-"));
  const endpoint = join(directory, "service.sock");
  const server = createServer((socket) => {
    decodeRequests(socket, (_request, connection) => {
      const body = Buffer.from("{not-json", "utf8");
      const prefix = Buffer.allocUnsafe(4);
      prefix.writeUInt32LE(body.length, 0);
      connection.end(Buffer.concat([prefix, body]));
    });
  });
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(endpoint, resolve);
  });
  try {
    await assert.rejects(
      readIpcRequest({ type: "GetPublicServerStatus" }, { endpoint, timeoutMs: 1_000 }),
      (error) => error?.code === "IPC_RESPONSE_INVALID_JSON",
    );
  } finally {
    await new Promise((resolve) => server.close(() => resolve()));
    await rm(directory, { recursive: true, force: true });
  }
});

test("readIpcRequest applies a total deadline to a dribbling invalid JSON frame", async () => {
  const directory = await mkdtemp(join(tmpdir(), "mrd-browser-preflight-"));
  const endpoint = join(directory, "service.sock");
  const server = createServer((socket) => {
    decodeRequests(socket, (_request, connection) => {
      const body = Buffer.from("{not-json", "utf8");
      const prefix = Buffer.allocUnsafe(4);
      prefix.writeUInt32LE(body.length, 0);
      connection.write(prefix);
      let offset = 0;
      const interval = setInterval(() => {
        if (connection.destroyed || offset >= body.length) return;
        connection.write(body.subarray(offset, offset + 1));
        offset += 1;
      }, 10);
      connection.on("error", () => undefined);
      connection.once("close", () => clearInterval(interval));
    });
  });
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(endpoint, resolve);
  });
  try {
    await assert.rejects(
      readIpcRequest({ type: "GetPublicServerStatus" }, { endpoint, timeoutMs: 55 }),
      (error) => error?.code === "IPC_TIMEOUT",
    );
  } finally {
    await new Promise((resolve) => server.close(() => resolve()));
    await rm(directory, { recursive: true, force: true });
  }
});

test("readIpcRequest rejects an oversized response before allocating its body", async () => {
  const directory = await mkdtemp(join(tmpdir(), "mrd-browser-preflight-"));
  const endpoint = join(directory, "service.sock");
  const server = createServer((socket) => {
    decodeRequests(socket, (_request, connection) => {
      const prefix = Buffer.allocUnsafe(4);
      prefix.writeUInt32LE(MAX_IPC_MESSAGE_SIZE + 1, 0);
      connection.end(prefix);
    });
  });
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(endpoint, resolve);
  });
  try {
    await assert.rejects(
      readIpcRequest({ type: "GetShellStatus" }, { endpoint, timeoutMs: 1_000 }),
      (error) => error?.code === "IPC_FRAME_TOO_LARGE",
    );
  } finally {
    await new Promise((resolve) => server.close(() => resolve()));
    await rm(directory, { recursive: true, force: true });
  }
});

test("readIpcRequest times out when the protected socket does not answer", async () => {
  const directory = await mkdtemp(join(tmpdir(), "mrd-browser-preflight-"));
  const endpoint = join(directory, "service.sock");
  const server = createServer((socket) => {
    decodeRequests(socket, () => undefined);
  });
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(endpoint, resolve);
  });
  try {
    await assert.rejects(
      readIpcRequest({ type: "GetPublicServerStatus" }, { endpoint, timeoutMs: 40 }),
      (error) => error?.code === "IPC_TIMEOUT",
    );
  } finally {
    await new Promise((resolve) => server.close(() => resolve()));
    await rm(directory, { recursive: true, force: true });
  }
});

test("inspectLocalTarget fails closed when MRD_BROWSER_DEVICE_ID mismatches local status", async () => {
  const requests = [];
  const directory = await mkdtemp(join(tmpdir(), "mrd-browser-preflight-"));
  const endpoint = join(directory, "service.sock");
  const server = createServer((socket) => {
    decodeRequests(socket, (request, connection) => {
      requests.push(request);
      if (request.type === "GetPublicServerStatus") {
        writeFragmented(connection, {
          type: "PublicServerStatus",
          status: {
            service_running: true,
            api_url: "https://api.example/rdesk/api/v1",
            device_registered: true,
            device_id: "local-device",
            signaling_state: "authenticated",
            reconnect_attempt: 0,
          },
        });
      } else {
        writeFragmented(connection, {
          type: "ShellStatus",
          status: {
            service_pid: process.pid,
            ui_pid: null,
            tray_available: true,
            active_session_count: 0,
          },
        });
      }
    });
  });
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(endpoint, resolve);
  });
  try {
    const report = await inspectLocalTarget({
      endpoint,
      expectedDeviceId: "configured-but-different",
      repoRoot: process.cwd(),
      timeoutMs: 1_000,
    });
    assert.equal(report.ok, false);
    assert.equal(report.checks.service_running, true);
    assert.equal(report.checks.api_url_safe, true);
    assert.equal(report.checks.device_registered, true);
    assert.equal(report.checks.signaling_authenticated, true);
    assert.equal(report.checks.pid_positive, true);
    assert.equal(report.checks.device_id_match, false);
    assert.equal(report.error, null);
    assert.equal(report.public_server.api_url, "https://api.example/rdesk/api/v1");
    assert.equal(report.process.pid, process.pid);
    assert.match(report.process.binary_sha256, /^[0-9a-f]{64}$/);
    assert.match(report.process.source_git_head, /^[0-9a-f]{40}$/);
    assert.deepEqual(requests, [
      { type: "GetPublicServerStatus" },
      { type: "GetShellStatus" },
    ]);
  } finally {
    await new Promise((resolve) => server.close(() => resolve()));
    await rm(directory, { recursive: true, force: true });
  }
});

test("inspectLocalTarget blocks when the local service already has an active session", async () => {
  const directory = await mkdtemp(join(tmpdir(), "mrd-browser-preflight-"));
  const endpoint = join(directory, "service.sock");
  const server = createServer((socket) => {
    decodeRequests(socket, (request, connection) => {
      if (request.type === "GetPublicServerStatus") {
        writeFragmented(connection, {
          type: "PublicServerStatus",
          status: {
            service_running: true,
            api_url: "https://api.example/rdesk/api/v1",
            device_registered: true,
            device_id: "local-device",
            signaling_state: "authenticated",
          },
        });
      } else {
        writeFragmented(connection, {
          type: "ShellStatus",
          status: {
            service_pid: process.pid,
            active_session_count: 1,
          },
        });
      }
    });
  });
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(endpoint, resolve);
  });
  try {
    const report = await inspectLocalTarget({
      endpoint,
      expectedDeviceId: "local-device",
      repoRoot: process.cwd(),
      timeoutMs: 1_000,
    });
    assert.equal(report.checks.service_running, true);
    assert.equal(report.checks.device_registered, true);
    assert.equal(report.checks.signaling_authenticated, true);
    assert.equal(report.checks.pid_positive, true);
    assert.equal(report.checks.device_id_match, true);
    assert.equal(report.checks.no_active_sessions, false);
    assert.equal(report.ok, false);
    assert.equal(report.error, null);
  } finally {
    await new Promise((resolve) => server.close(() => resolve()));
    await rm(directory, { recursive: true, force: true });
  }
});

test("inspectLocalTarget omits unsafe public API URL material", async () => {
  const directory = await mkdtemp(join(tmpdir(), "mrd-browser-preflight-"));
  const endpoint = join(directory, "service.sock");
  const server = createServer((socket) => {
    decodeRequests(socket, (request, connection) => {
      if (request.type === "GetPublicServerStatus") {
        writeFragmented(connection, {
          type: "PublicServerStatus",
          status: {
            service_running: true,
            api_url: "https://user:password@example.invalid/rdesk/api/v1?token=secret",
            device_registered: true,
            device_id: "local-device",
            signaling_state: "secret-signaling-detail",
          },
        });
      } else {
        writeFragmented(connection, {
          type: "ShellStatus",
          status: { service_pid: process.pid },
        });
      }
    });
  });
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(endpoint, resolve);
  });
  try {
    const report = await inspectLocalTarget({
      endpoint,
      expectedDeviceId: "local-device",
      repoRoot: process.cwd(),
      timeoutMs: 1_000,
    });
    assert.equal(report.public_server.api_url, null);
    assert.equal(report.public_server.signaling_state, null);
    assert.equal(report.checks.api_url_safe, false);
    assert.equal(report.ok, false);
  } finally {
    await new Promise((resolve) => server.close(() => resolve()));
    await rm(directory, { recursive: true, force: true });
  }
});

test("readIpcRequest refuses native control requests", async () => {
  await assert.rejects(
    readIpcRequest({ type: "SendControlInput" }, { endpoint: "/tmp/never-opened.sock" }),
    (error) => error?.code === "IPC_REQUEST_NOT_ALLOWED",
  );
});
