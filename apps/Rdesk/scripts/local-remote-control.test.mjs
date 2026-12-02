import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer } from 'node:http';
import test from 'node:test';
import { createApi } from './local-remote-api.mjs';
import { installSession } from './local-remote-browser.mjs';

const guest = { deviceId: 'test-device', temporaryPassword: 'ABCD2345' };

async function apiFixture(t, { create = true } = {}) {
  const state = { phase: 'streaming', frameWidth: 80, frameHeight: 60, frameCount: 1,
    grantedScopes: ['screen.view', 'input.pointer', 'input.keyboard'] };
  const session = {
    id: 'session-1', state: async () => state, input: t.mock.fn(async () => {}),
    release: t.mock.fn(async () => {}), close: t.mock.fn(async () => {}),
    frame: t.mock.fn(() => Buffer.from('fixture')),
  };
  const openSession = t.mock.fn(async () => session);
  const server = createServer(createApi({ openSession }));
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  t.after(() => new Promise(resolve => server.close(resolve)));
  const request = (method, path, body, signal) => fetch(`http://127.0.0.1:${server.address().port}${path}`, {
    method, signal,
    ...(body === undefined ? {} : { headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }),
  });
  let created;
  if (create) {
    const response = await request('POST', '/sessions', guest);
    assert.equal(response.status, 201);
    created = await response.json();
  }
  return { state, session, server, openSession, request, created, input: body => request('POST', '/sessions/session-1/input', body) };
}

test('lists session IDs and targets for recovery, including unavailable browser pages', async t => {
  const { session, request, created } = await apiFixture(t);
  assert.equal(created.deviceId, guest.deviceId);
  assert.deepEqual(await (await request('GET', '/sessions')).json(), { sessions: [created] });
  assert.deepEqual(await (await request('GET', '/sessions/session-1')).json(), created);
  assert.ok(!JSON.stringify(created).includes(guest.temporaryPassword));
  session.state = async () => { throw Error('page closed'); };
  const [failed] = (await (await request('GET', '/sessions')).json()).sessions;
  assert.equal(failed.id, session.id);
  assert.equal(failed.phase, 'failed');
  for (let i = 0; i < 2; i++) assert.equal((await request('DELETE', '/sessions/session-1')).status, 200);
  assert.equal(session.close.mock.callCount(), 1);
  assert.deepEqual(await (await request('GET', '/sessions')).json(), { sessions: [] });
});

test('restricts frames, keyboard and pointer separately before dispatch', async t => {
  const { state, session, request, input } = await apiFixture(t);
  state.grantedScopes = ['input.keyboard'];
  assert.equal((await request('GET', '/sessions/session-1/frame')).status, 403);
  assert.equal(session.frame.mock.callCount(), 0);
  for (const action of [{ kind: 'move' }, { kind: 'click' }, { kind: 'scroll', delta: 1 }, { kind: 'button', pressed: true }]) {
    assert.equal((await input({ ...action, x: 0, y: 0 })).status, 403);
  }
  state.grantedScopes = ['screen.view', 'input.pointer'];
  assert.equal((await input({ kind: 'key', code: 13 })).status, 403);
  assert.equal((await input({ kind: 'button', x: 80, y: 0, pressed: true })).status, 400);
  assert.equal((await input({ kind: 'button', x: 0, y: 0, pressed: 'true' })).status, 400);
  assert.equal((await input({ kind: 'button', x: 0, y: 0, button: 'invalid', pressed: false })).status, 400);
  state.phase = 'denied';
  assert.equal((await input({ kind: 'button', x: 0, y: 0, pressed: true })).status, 409);
  assert.equal(session.input.mock.callCount(), 0);
});

test('returns success after each drag transition, releases on dispatch error', async t => {
  const { session, input } = await apiFixture(t);
  const started = Promise.withResolvers();
  const firstAck = Promise.withResolvers();
  session.input.mock.mockImplementationOnce(async () => { started.resolve(); await firstAck.promise; });
  const down = input({ kind: 'button', x: 0, y: 0, pressed: true });
  await started.promise;
  const motion = input({ kind: 'move', x: 10, y: 10 });
  firstAck.resolve();
  assert.deepEqual(await (await down).json(), { acknowledged: true });
  assert.deepEqual(await (await motion).json(), { acknowledged: true });
  assert.deepEqual(await (await input({ kind: 'button', x: 10, y: 10, pressed: false })).json(), { acknowledged: true });
  assert.deepEqual(session.input.mock.calls.map(call => call.arguments[0]), [
    { kind: 'button', x: 0, y: 0, button: 'left', pressed: true },
    { kind: 'move', x: 10, y: 10 },
    { kind: 'button', x: 10, y: 10, button: 'left', pressed: false },
  ]);
  session.input.mock.mockImplementationOnce(async () => { throw Error('ACK rejected'); });
  const rejected = await input({ kind: 'button', x: 10, y: 10, button: 'x2', pressed: true });
  assert.equal(rejected.status, 502);
  assert.equal((await rejected.json()).acknowledged, undefined);
  assert.equal(session.release.mock.callCount(), 1);
});

test('revokes a newly created session if the client disconnects while waiting for it', async t => {
  const { session, server, openSession, request } = await apiFixture(t, { create: false });
  const started = Promise.withResolvers(), allowOpen = Promise.withResolvers(), closed = Promise.withResolvers();
  openSession.mock.mockImplementation(async () => { started.resolve(); await allowOpen.promise; return session; });
  session.close.mock.mockImplementation(async () => closed.resolve());
  const received = once(server, 'request');
  const abort = new AbortController();
  const client = request('POST', '/sessions', guest, abort.signal);
  const [, response] = await received;
  await started.promise;
  const disconnected = once(response, 'close');
  abort.abort();
  await assert.rejects(client, { name: 'AbortError' });
  await disconnected;
  allowOpen.resolve();
  await closed.promise;
  assert.deepEqual(await (await request('GET', '/sessions')).json(), { sessions: [] });
});

test('releases in-flight input on a lost HTTP reply and closes if release cannot be confirmed', async t => {
  const { session, server, request } = await apiFixture(t);
  const started = Promise.withResolvers(), remoteAck = Promise.withResolvers(), closed = Promise.withResolvers();
  session.input.mock.mockImplementation(async () => { started.resolve(); await remoteAck.promise; });
  session.release.mock.mockImplementation(async () => { throw Error('control channel closed'); });
  session.close.mock.mockImplementation(async () => closed.resolve());
  const received = once(server, 'request');
  const abort = new AbortController();
  const client = request('POST', '/sessions/session-1/input', { kind: 'key', code: 13, pressed: true }, abort.signal);
  const [, response] = await received;
  await started.promise;
  const disconnected = once(response, 'close');
  abort.abort();
  await assert.rejects(client, { name: 'AbortError' });
  await disconnected;
  remoteAck.resolve();
  await closed.promise;
  assert.equal(session.release.mock.callCount(), 1);
  assert.deepEqual(await (await request('GET', '/sessions')).json(), { sessions: [] });
});

test('browser translates held buttons to positioned actions and releases on blur and hide', async t => {
  let nextFrame;
  const video = { style: {}, videoWidth: 80, videoHeight: 60, setAttribute() {}, play: async () => {},
    requestVideoFrameCallback: callback => { nextFrame = callback; return 1; }, cancelVideoFrameCallback() {} };
  const handle = { markVideoReady() {}, sendPointerAction: t.mock.fn(), sendInput: t.mock.fn(),
    releaseInputs: t.mock.fn(async () => {}), close: t.mock.fn(async () => {}) };
  globalThis.window = new EventTarget();
  globalThis.document = Object.assign(new EventTarget(), { visibilityState: 'hidden', body: { append() {} }, createElement: () => video });
  globalThis.testBrowserHandle = handle;
  t.after(() => { delete globalThis.testBrowserHandle; delete globalThis.document; delete globalThis.window; });
  const modulePath = 'data:text/javascript,' + encodeURIComponent(`
    export async function createBrowserRemoteSession() { return { sessionId: 'test' }; }
    export function attachBrowserRemoteSession(id, observer) {
      window.publishState = observer.onState;
      observer.onState({ phase: 'streaming', grantedScopes: ['input.pointer', 'screen.view'] });
      observer.onVideoStream({});
      return globalThis.testBrowserHandle;
    }`);
  await installSession({ modulePath, options: { ...guest } });
  nextFrame();
  const session = window.rdeskLocalSession;
  const point = { x: 10, y: 12 };
  for (const pressed of [true, false]) await session.input({ kind: 'button', ...point, button: 'x2', pressed });
  assert.deepEqual(handle.sendPointerAction.mock.calls.map(call => call.arguments), [
    [point, { kind: 'mouse_button', button: 'x2', pressed: true }],
    [point, { kind: 'mouse_button', button: 'x2', pressed: false }],
  ]);
  window.dispatchEvent(new Event('blur'));
  document.dispatchEvent(new Event('visibilitychange'));
  await session.release();
  assert.deepEqual(handle.releaseInputs.mock.calls.map(call => call.arguments[0]), ['window_blur', 'document_hidden', 'local_api_release']);
  await session.input({ kind: 'button', ...point, button: 'left', pressed: true });
  window.publishState({ phase: 'closed', grantedScopes: [] });
  await assert.rejects(session.release(), /could not be confirmed/);
  const closingRelease = Promise.withResolvers();
  handle.releaseInputs.mock.mockImplementationOnce(() => closingRelease.promise);
  const closed = session.close();
  assert.deepEqual(handle.releaseInputs.mock.calls.at(-1).arguments, ['local_api_close']);
  assert.equal(handle.close.mock.callCount(), 0);
  closingRelease.reject(new Error('connection lost'));
  await closed;
  window.dispatchEvent(new Event('blur'));
  assert.equal(handle.releaseInputs.mock.callCount(), 5);
  assert.equal(handle.close.mock.callCount(), 1);
});
