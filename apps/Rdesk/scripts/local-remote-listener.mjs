import { randomBytes, timingSafeEqual } from 'node:crypto';
import { once } from 'node:events';
import { chmod, lstat, mkdir, readFile, realpath, rename, unlink, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createConnection } from 'node:net';
import { tmpdir } from 'node:os';
import { isAbsolute, join, relative, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const LOOPBACK = '127.0.0.1';
const DEFAULT_API_PORT = 9540;
const REPO_ROOT = fileURLToPath(new URL('../../../', import.meta.url));
const CONTRACT = new URL('../docs/local-remote-api.openapi.json', import.meta.url);

export function apiPort(value = process.env.RDESK_LOCAL_API_PORT) {
  if (value === undefined) return DEFAULT_API_PORT;
  const port = Number(value);
  if (!/^[1-9]\d{0,4}$/.test(value) || port > 65535) {
    throw new Error('RDESK_LOCAL_API_PORT must be a port between 1 and 65535');
  }
  return port;
}

async function privateDirectory(configured) {
  const uid = process.getuid?.();
  if (uid === undefined) throw new Error('The local Rdesk API requires a Unix user account');
  const path = configured || join(tmpdir(), `rdesk-local-${uid}`);
  if (!isAbsolute(path)) throw new Error('RDESK_LOCAL_SOCKET_DIR must be an absolute path');
  await mkdir(path, { mode: 0o700 }).catch(error => {
    if (error.code !== 'EEXIST') throw error;
  });
  const stats = await lstat(path);
  if (!stats.isDirectory() || stats.uid !== uid || (stats.mode & 0o077)) {
    throw new Error('Use a private directory owned by the current user (mode 0700)');
  }
  const directory = await realpath(path);
  const fromRepo = relative(await realpath(REPO_ROOT), directory);
  if (fromRepo !== '..' && !fromRepo.startsWith(`..${sep}`)) {
    throw new Error('Keep the local API credential directory outside the served repository');
  }
  return path;
}

function reject(response, status, error) {
  response.writeHead(status, {
    'Content-Type': 'application/json; charset=utf-8',
    'Cache-Control': 'no-store',
    ...(status === 401 && { 'WWW-Authenticate': 'Bearer realm="Rdesk local API"' }),
  });
  response.end(JSON.stringify({ error }));
}

function authenticated(handle, token) {
  const expected = Buffer.from(token);
  return (request, response) => {
    const { host, origin, authorization } = request.headers;
    const port = request.socket.localPort;
    const hosts = [`${LOOPBACK}:${port}`, `localhost:${port}`];
    if (port === 80) hosts.push(LOOPBACK, 'localhost');
    if (!hosts.includes(host) ||
        (origin !== undefined && origin !== new URL(`http://${host}`).origin)) {
      return reject(response, 403, 'Expected a local API host and same-origin request');
    }
    const actual = Buffer.from(/^Bearer (\S+)$/i.exec(authorization ?? '')?.[1] ?? '');
    if (actual.length !== expected.length || !timingSafeEqual(actual, expected)) {
      return reject(response, 401, 'A local API bearer token is required');
    }
    return handle(request, response);
  };
}

async function removeStaleSocket(socket) {
  const stats = await lstat(socket).catch(error => {
    if (error.code !== 'ENOENT') throw error;
  });
  if (!stats) return;
  if (!stats.isSocket() || stats.uid !== process.getuid()) {
    throw new Error('Expected a Unix socket owned by the current user at ' + socket);
  }
  const probe = createConnection(socket);
  try {
    await once(probe, 'connect');
    throw new Error('A local Rdesk API already uses ' + socket);
  } catch (error) {
    if (error.code !== 'ECONNREFUSED') throw error;
  } finally {
    probe.destroy();
  }
  await unlink(socket);
}

async function closeServer(server) {
  if (server.listening) await new Promise(resolve => server.close(resolve));
}

export async function startLocalListeners(handle, {
  port = apiPort(),
  directory = process.env.RDESK_LOCAL_SOCKET_DIR,
} = {}) {
  directory = await privateDirectory(directory);
  const socket = join(directory, 'control.sock');
  const tokenFile = join(directory, 'http-token');
  const token = randomBytes(32).toString('hex');
  const tokenTemp = join(directory, '.http-token-' + randomBytes(8).toString('hex'));
  const contract = await readFile(CONTRACT);
  const route = (req, res) => {
    if (req.method !== 'GET' || req.url !== '/openapi.json') return handle(req, res);
    res.writeHead(200, { 'Content-Type': 'application/json', 'Cache-Control': 'no-store' });
    res.end(contract);
  };
  const options = { requestTimeout: 15_000, headersTimeout: 5_000 };
  const http = createServer(options, authenticated(route, token));
  const unix = createServer(options, route);
  try {
    http.listen(port, LOOPBACK);
    await once(http, 'listening');
    await removeStaleSocket(socket);
    unix.listen(socket);
    await once(unix, 'listening');
    await chmod(socket, 0o600);
    await writeFile(tokenTemp, token + '\n', { flag: 'wx', mode: 0o600 });
    await rename(tokenTemp, tokenFile);
  } catch (error) {
    await Promise.allSettled([closeServer(unix), closeServer(http), unlink(tokenTemp)]);
    throw error;
  }
  return {
    url: `http://${LOOPBACK}:${http.address().port}`, socket, tokenFile,
    close: async () => {
      try {
        await unlink(tokenFile).catch(error => { if (error.code !== 'ENOENT') throw error; });
      } finally {
        await Promise.all([closeServer(unix), closeServer(http)]);
      }
    },
  };
}
