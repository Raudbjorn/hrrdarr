import test, { mock } from 'node:test';
import assert from 'node:assert/strict';
import { enableInstalledSession, loadSeries, openHealthEvents, previewImport } from '../src/lib/api.ts';
import { onReconnect, watchConnection } from '../src/lib/connection.ts';

const PROBE = '/api/v1/auth/status';
const LOST = { ok: false, error: 'The connection to hrrdarr was lost before it answered.' };
const settle = () => new Promise(resolve => setImmediate(resolve));
const flush = async () => { for (let i = 0; i < 20; i++) await settle(); };

/** Runs `run` against a server that `state.up` turns on and off. Records requests and notices. */
async function outage(run, down = () => { throw new TypeError('Failed to fetch'); }) {
  const state = { up: false, requests: [], notices: [], returned: 0, answer: () => Response.json([]) };
  const original = globalThis.fetch;
  globalThis.fetch = async (path, options) => {
    state.requests.push(path);
    if (!state.up) return down();
    return path === PROBE ? new Response('{}') : state.answer(path, options);
  };
  mock.timers.enable({ apis: ['setTimeout'] });
  const stop = [watchConnection(away => state.notices.push(away)), onReconnect(() => { state.returned++; })];
  state.wait = async ms => { mock.timers.tick(ms); await flush(); };
  try { await run(state); } finally {
    stop.forEach(end => end());
    mock.timers.reset();
    globalThis.fetch = original;
  }
}

test('reads wait for the server and share one notice and one probe', () => outage(async state => {
  const reads = [loadSeries(), loadSeries()];
  await flush();
  assert.deepEqual(state.notices, [false, true]);
  assert.equal(state.requests.filter(path => path === PROBE).length, 1);
  // Delays double: 1 s, then 2 s. The read itself is not repeated meanwhile.
  await state.wait(1_000);
  await state.wait(1_999);
  assert.equal(state.requests.filter(path => path === PROBE).length, 2);
  assert.equal(state.requests.length, 4);
  state.up = true;
  await state.wait(1);
  assert.deepEqual(await Promise.all(reads), [{ ok: true, data: [] }, { ok: true, data: [] }]);
  assert.deepEqual(state.notices, [false, true, false]);
  assert.equal(state.returned, 1);
}));

test('a proxy error page counts as an absent server', () => outage(async state => {
  const read = loadSeries();
  await flush();
  assert.deepEqual(state.notices, [false, true]);
  state.up = true;
  await state.wait(1_000);
  assert.equal((await read).ok, true);
}, () => new Response('<html>Bad Gateway</html>', { status: 502, headers: { 'content-type': 'text/html' } })));

test('a write reports its unknown outcome at once and is never sent again', () => outage(async state => {
  assert.deepEqual(await previewImport({ episode_id: 1, source: '/a', destination: '/b', mode: 'copy' }), LOST);
  await flush();
  assert.deepEqual(state.notices, [false, true]);
  state.up = true;
  await state.wait(1_000);
  assert.deepEqual(state.notices, [false, true, false]);
  assert.equal(state.requests.filter(path => path === '/api/v1/imports').length, 1);
}));

test('one interrupted read fails without a notice while the server still answers', () => outage(async state => {
  state.up = true;
  state.answer = () => { throw new TypeError('Failed to fetch'); };
  assert.deepEqual(await loadSeries(), { ok: false, error: 'The connection to hrrdarr was interrupted. Try again.' });
  assert.deepEqual(state.notices, [false]);
}));

test('a cancelled read stops waiting', () => outage(async state => {
  const abort = new AbortController();
  const events = openHealthEvents(0, abort.signal);
  await flush();
  abort.abort();
  assert.equal((await events).ok, false);
  state.up = true;
  await state.wait(1_000);
  assert.equal(state.requests.filter(path => path.startsWith('/api/v1/health/events')).length, 1);
}));

test('a session that ended during the outage opens sign-in', () => outage(async state => {
  let expired = 0;
  enableInstalledSession('proof', () => { expired++; });
  const read = loadSeries();
  await flush();
  state.up = true;
  state.answer = () => new Response('{}', { status: 401 });
  await state.wait(1_000);
  assert.deepEqual(await read, { ok: false, status: 401, error: 'Your session ended. Sign in again.' });
  assert.equal(expired, 1);
}));
