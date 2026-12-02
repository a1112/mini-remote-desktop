import { once } from 'node:events';
import { resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createServer as createViteServer } from 'vite';
import { createBrowserController } from './local-remote-browser.mjs';
import { apiPort, startLocalListeners } from './local-remote-listener.mjs';

const HOST = '127.0.0.1';
const PORT = 9531;
const MAX_JSON_BYTES = 8192;
const MAX_SESSIONS = 4;
const MAX_INPUT_REQUESTS = 16;
const TEMPORARY_PASSWORD = /^[ABCDEFGHJKLMNPQRSTUVWXYZ23456789]{8}$/;

class ApiError extends Error {
  constructor(status, message) {
    super(message);
    this.status = status;
  }
}

function respond(response, status, body) {
  const png = Buffer.isBuffer(body);
  const data = png ? body : JSON.stringify(body);
  response.writeHead(status, {
    'Content-Type': png ? 'image/png' : 'application/json; charset=utf-8',
    'Cache-Control': 'no-store',
    'X-Content-Type-Options': 'nosniff',
    'Content-Length': Buffer.byteLength(data),
  });
  response.end(data);
}

// A successful local write makes the result recoverable by listing sessions. A socket
// that closed before the write finished cannot be relied on to have delivered an ID or ACK.
async function deliverReply(response, status, body) {
  if (response.destroyed) return false;
  const closed = once(response, 'close').catch(() => undefined);
  respond(response, status, body);
  await closed;
  return response.writableFinished;
}

async function jsonBody(request) {
  if (request.headers['content-type']?.split(';')[0].trim().toLowerCase() !== 'application/json') {
    throw new ApiError(415, 'Expected application/json');
  }
  if (Number(request.headers['content-length']) > MAX_JSON_BYTES) {
    throw new ApiError(413, 'Request body is too large');
  }
  const chunks = [];
  let length = 0;
  for await (const chunk of request.iterator({ destroyOnReturn: false })) {
    length += chunk.length;
    if (length > MAX_JSON_BYTES) throw new ApiError(413, 'Request body is too large');
    chunks.push(chunk);
  }
  try {
    const body = JSON.parse(Buffer.concat(chunks, length));
    if (body && typeof body === 'object' && !Array.isArray(body)) return body;
  } catch {
    // JSON syntax errors may include part of the submitted body.
  }
  throw new ApiError(400, 'Expected a JSON object');
}

function validateCreate(body) {
  const { deviceId, temporaryPassword, routePreference = 'auto' } = body;
  if (typeof deviceId !== 'string' || !/^[A-Za-z0-9_-]{1,128}$/.test(deviceId)) {
    throw new ApiError(400, 'Invalid Rdesk device ID');
  }
  if (typeof temporaryPassword !== 'string' || !TEMPORARY_PASSWORD.test(temporaryPassword)) {
    throw new ApiError(400, 'Expected an eight-character Rdesk temporary password');
  }
  if (!['auto', 'wan_relay'].includes(routePreference)) {
    throw new ApiError(400, 'Expected routePreference auto or wan_relay');
  }
  return { deviceId, temporaryPassword, routePreference };
}

function validateInput(body, state) {
  if (state.phase !== 'streaming') throw new ApiError(409, 'Remote control is not streaming');
  switch (body.kind) {
    case 'key': {
      const { code, pressed } = body;
      if (!Number.isInteger(code) || code < 1 || code > 254 ||
          (pressed !== undefined && typeof pressed !== 'boolean')) break;
      requireScope(state, 'input.keyboard');
      return { kind: 'key', code, pressed };
    }
    case 'move':
    case 'button':
    case 'click':
    case 'scroll': {
      const { kind, x, y } = body;
      if (!Number.isInteger(x) || !Number.isInteger(y) || x < 0 || y < 0 ||
          !(x < state.frameWidth && y < state.frameHeight)) break;
      requireScope(state, 'input.pointer');
      if (kind === 'move') return { kind, x, y };
      if (kind === 'click' || kind === 'button') {
        const { button = 'left', pressed } = body;
        if (!['left', 'middle', 'right', 'x1', 'x2'].includes(button)) break;
        if (kind === 'click') return { kind, x, y, button };
        if (typeof pressed === 'boolean') return { kind, x, y, button, pressed };
        break;
      }
      const { delta, axis = 'vertical' } = body;
      if (Number.isInteger(delta) && delta !== 0 && Math.abs(delta) <= 1200 &&
          ['vertical', 'horizontal'].includes(axis)) return { kind, x, y, delta, axis };
      break;
    }
  }
  throw new ApiError(400, 'Invalid remote input or out-of-bounds coordinates');
}

function requireScope(state, scope) {
  if (!state.grantedScopes.includes(scope)) throw new ApiError(403, `Remote session has not granted ${scope}`);
}

function enqueue(entry, operation) {
  if (entry.closing) throw new ApiError(409, 'Remote session is closing');
  if (entry.pending >= MAX_INPUT_REQUESTS) throw new ApiError(429, 'Remote input queue is full');
  entry.pending += 1;
  const result = entry.queue.then(() => {
    if (entry.releaseFailed) throw new ApiError(409, 'Input release was not confirmed. The session is closing.');
    return operation();
  }).finally(() => { entry.pending -= 1; });
  entry.queue = result.catch(() => undefined);
  return result;
}

export function createApi(controller) {
  const sessions = new Map();
  let pending = 0;

  function closeEntry(entry) {
    entry.closing ??= entry.queue.then(() => entry.session.close()).finally(() => sessions.delete(entry.session.id));
    return entry.closing;
  }

  async function releaseInputs(entry) {
    try {
      await entry.session.release();
    } catch {
      entry.releaseFailed = true;
      // Close after this queue item settles; waiting for it here would wait on ourselves.
      void closeEntry(entry).catch(() => undefined);
      throw new ApiError(502, 'Remote input release could not be confirmed. The session is closing.');
    }
  }

  return async function handle(request, response) {
    const method = request.method;
    const path = request.url;
    try {
      if (method === 'GET' && path === '/health') {
        return respond(response, 200, { ready: true, sessions: sessions.size });
      }
      if (method === 'GET' && path === '/sessions') {
        const listed = await Promise.all([...sessions.values()].map(async ({ session, deviceId }) => {
          const identity = { id: session.id, deviceId };
          try {
            return { ...identity, ...await session.state() };
          } catch {
            // Keep the ID available for cleanup even if its browser page has crashed.
            return {
              ...identity, phase: 'failed', grantedScopes: [], frameWidth: null, frameHeight: null,
              frameCount: 0, route: null, error: 'Unable to read the browser session state',
            };
          }
        }));
        return respond(response, 200, { sessions: listed });
      }
      if (method === 'POST' && path === '/sessions') {
        const create = validateCreate(await jsonBody(request));
        if (sessions.size + pending >= MAX_SESSIONS) throw new ApiError(409, 'Close an existing session first');
        pending += 1;
        let session;
        let state;
        try {
          session = await controller.openSession(create);
          state = await session.state();
        } catch (error) {
          if (session) await session.close().catch(() => undefined);
          const message = error instanceof Error ? error.message : 'Guest session creation failed';
          throw new ApiError(502, message.replaceAll(create.temporaryPassword, '[redacted]'));
        } finally {
          create.temporaryPassword = '';
          pending -= 1;
        }
        const entry = { session, deviceId: create.deviceId, queue: Promise.resolve(), pending: 0, closing: null, releaseFailed: false };
        sessions.set(session.id, entry);
        if (!await deliverReply(response, 201, { id: session.id, deviceId: create.deviceId, ...state })) await closeEntry(entry);
        return;
      }

      const match = /^\/sessions\/([A-Za-z0-9_-]{1,128})(?:\/(frame|input|release))?$/.exec(path);
      const entry = match && sessions.get(match[1]);
      if (!match) throw new ApiError(404, 'Endpoint not found');
      const [, id, resource] = match;
      if (method === 'DELETE' && !resource) {
        if (entry) await closeEntry(entry);
        return respond(response, 200, { closed: true });
      }
      if (!entry) throw new ApiError(404, 'Remote session not found');
      const { session } = entry;
      if (method === 'GET' && !resource) return respond(response, 200, { id, deviceId: entry.deviceId, ...await session.state() });
      if (method === 'GET' && resource === 'frame') {
        const state = await session.state();
        if (state.phase !== 'streaming' || !state.frameCount) throw new ApiError(409, 'No decoded video frame is ready');
        requireScope(state, 'screen.view');
        return respond(response, 200, await session.frame());
      }
      if (method === 'POST' && resource === 'input') {
        const body = await jsonBody(request);
        await enqueue(entry, async () => {
          const input = validateInput(body, await session.state());
          if (!response.destroyed) {
            try {
              await session.input(input);
            } catch (error) {
              await releaseInputs(entry);
              throw error;
            }
            if (await deliverReply(response, 200, { acknowledged: true })) return;
          }
          await releaseInputs(entry);
        });
        return;
      }
      if (method === 'POST' && resource === 'release') {
        await enqueue(entry, () => releaseInputs(entry));
        return respond(response, 200, { released: true });
      }
      throw new ApiError(404, 'Endpoint not found');
    } catch (error) {
      if (response.destroyed || response.headersSent) return;
      const expected = error instanceof ApiError;
      respond(response, expected ? error.status : 502, {
        error: expected ? error.message : 'Remote operation failed. Read the session state and retry if it is still streaming.',
      });
    }
  };
}

async function main() {
  process.umask(0o077);
  const port = apiPort();
  const vite = await createViteServer({
    root: fileURLToPath(new URL('../', import.meta.url)),
    server: { host: HOST, port: PORT, strictPort: true },
  });
  let controller;
  let api;
  try {
    await vite.listen();
    controller = await createBrowserController({
      url: `http://${HOST}:${PORT}`,
      playwrightModule: process.env.MRD_PLAYWRIGHT_MODULE,
    });
    api = await startLocalListeners(createApi(controller), { port });
    console.log(`Rdesk local API is ready at ${api.socket}`);
    console.log(`HTTP: ${api.url}\nBearer token file: ${api.tokenFile}`);
    await Promise.race([once(process, 'SIGINT'), once(process, 'SIGTERM')]);
  } finally {
    try {
      await api?.close();
    } finally {
      try { await controller?.close(); } finally { await vite.close(); }
    }
  }
}

if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url) {
  main().catch(error => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
