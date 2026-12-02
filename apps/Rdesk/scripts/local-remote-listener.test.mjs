import assert from 'node:assert/strict';
import { access, chmod, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { request } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { createApi } from './local-remote-api.mjs';
import { apiPort, startLocalListeners } from './local-remote-listener.mjs';

async function workspace(t) {
  const directory = await mkdtemp(join(tmpdir(), 'rdesk-api-test-'));
  t.after(() => rm(directory, { recursive: true, force: true }));
  return directory;
}

function call(options, path = '/health', headers = {}, method = 'GET', body) {
  return new Promise((resolve, reject) => {
    const req = request({ ...options, method, path, headers, agent: false }, async res => {
      try {
        const chunks = [];
        for await (const chunk of res) chunks.push(chunk);
        resolve({ status: res.statusCode, body: Buffer.concat(chunks).toString() });
      } catch (error) { reject(error); }
    });
    req.on('error', reject);
    req.end(body);
  });
}

const handle = (_req, res) => res.end('handled');

test('authenticates loopback HTTP and limits access to the private Unix socket', async t => {
  const directory = await workspace(t);
  const api = await startLocalListeners(handle, { port: 0, directory });
  try {
    const url = new URL(api.url);
    assert.equal(url.hostname, '127.0.0.1');
    const tcp = { hostname: url.hostname, port: url.port };
    for (const path of [api.socket, api.tokenFile]) assert.equal((await stat(path)).mode & 0o777, 0o600);
    const token = (await readFile(api.tokenFile, 'utf8')).trim();
    const auth = { Authorization: 'Bearer ' + token };
    for (const path of ['/health', '/openapi.json', '/sessions', '/sessions/id/input']) {
      assert.equal((await call(tcp, path)).status, 401);
    }
    assert.equal((await call(tcp, '/health', { Authorization: 'Bearer ' + 'x'.repeat(token.length) })).status, 401);
    assert.equal((await call(tcp, '/health', { ...auth, Host: 'other.test:' + url.port })).status, 403);
    for (const Origin of ['null', 'https://other.test', 'http://127.0.0.1:9531']) {
      assert.equal((await call(tcp, '/health', { ...auth, Origin })).status, 403);
    }
    assert.equal((await call(tcp, '/health', { ...auth, Origin: url.origin })).body, 'handled');
    assert.equal((await call(tcp, '/health', { ...auth, Host: 'localhost:' + url.port })).body, 'handled');
    assert.equal((await call({ socketPath: api.socket })).body, 'handled');
    const schema = await call(tcp, '/openapi.json', auth);
    assert.equal(JSON.parse(schema.body).openapi, '3.1.0');
    assert.equal((await call({ socketPath: api.socket }, '/openapi.json')).body, schema.body);
    await assert.rejects(startLocalListeners(handle, { port: 0, directory }), /already uses/);
    assert.equal((await call(tcp, '/health', auth)).body, 'handled');
  } finally {
    await api.close();
  }
  for (const path of [api.socket, api.tokenFile]) await assert.rejects(access(path), { code: 'ENOENT' });
});

test('both transports operate on the same session throughout its lifecycle', async t => {
  const session = {
    id: 'fixture',
    state: async () => ({ phase: 'streaming', frameWidth: 20, frameHeight: 10, frameCount: 1,
      grantedScopes: ['screen.view', 'input.pointer'] }),
    frame: async () => Buffer.from('fixture frame'),
    input: t.mock.fn(), release: t.mock.fn(), close: t.mock.fn(),
  };
  const directory = await workspace(t);
  const api = await startLocalListeners(createApi({ openSession: async () => session }), { port: 0, directory });
  try {
    const unix = { socketPath: api.socket };
    const tcp = { hostname: '127.0.0.1', port: new URL(api.url).port };
    const headers = { Authorization: 'Bearer ' + (await readFile(api.tokenFile, 'utf8')).trim(),
      'Content-Type': 'application/json' };
    const body = JSON.stringify({ deviceId: 'fixture-target', temporaryPassword: 'ABCD2345' });
    const created = await call(tcp, '/sessions', headers, 'POST', body);
    assert.equal(created.status, 201);
    const path = '/sessions/' + JSON.parse(created.body).id;
    const list = JSON.parse((await call(unix, '/sessions')).body);
    assert.deepEqual(list.sessions, [JSON.parse(created.body)]);
    assert.equal((await call(tcp, path + '/frame', headers)).body, 'fixture frame');
    const input = { kind: 'button', x: 1, y: 2, button: 'left', pressed: true };
    assert.equal((await call(tcp, path + '/input', headers, 'POST', JSON.stringify(input))).status, 200);
    assert.deepEqual(session.input.mock.calls[0].arguments, [input]);
    assert.equal((await call(unix, path + '/release', {}, 'POST')).status, 200);
    assert.equal(session.release.mock.callCount(), 1);
    assert.equal((await call(tcp, path, headers, 'DELETE')).status, 200);
    assert.equal(session.close.mock.callCount(), 1);
    assert.deepEqual(JSON.parse((await call(unix, '/sessions')).body), { sessions: [] });
  } finally {
    await api.close();
  }
});

test('rejects unsafe directories and preserves a pre-existing non-socket file', async t => {
  const directory = await workspace(t);
  await chmod(directory, 0o755);
  await assert.rejects(startLocalListeners(handle, { directory, port: 0 }), /private directory/);
  await chmod(directory, 0o700);
  const path = join(directory, 'control.sock');
  await writeFile(path, 'existing data');
  await assert.rejects(startLocalListeners(handle, { directory, port: 0 }), /Expected a Unix socket/);
  assert.equal(await readFile(path, 'utf8'), 'existing data');
  await assert.rejects(access(join(directory, 'http-token')), { code: 'ENOENT' });
});

test('accepts an explicit TCP port only in the valid range', () => {
  for (const value of ['0', '65536', '-1', '1e2', '', '9540junk']) assert.throws(() => apiPort(value));
  for (const value of ['1', '9540', '65535']) assert.equal(apiPort(value), Number(value));
});
