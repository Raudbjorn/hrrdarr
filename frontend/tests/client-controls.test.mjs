import assert from 'node:assert/strict';
import test from 'node:test';
import { controlDownload, deleteProviders, testAllProviders, updateProviders } from '../src/lib/api.ts';

const provider = 'bace4fb8-99ab-44ae-9584-019ff843302f';
const receipt = '050da1da-217d-4dfb-93d2-6b5d166bc8c9';
const input = {
  target: { provider_id: provider, media_type: 'movies' }, provider_revision: 12,
  command_id: '421fbc3d-e7ab-411e-84b8-977171eaeb51', action: 'remove_keep'
};

test('client action requires a real receipt and scoped observation, never a hash or path', async t => {
  const fetch = t.mock.method(globalThis, 'fetch', async () => Response.json({ action: 'remove_keep', status: 'pending' }));
  for (const [id, patch] of [
    ['../other', {}], ['a'.repeat(40), {}], [receipt, { command_id: null }],
    [receipt, { target: { ...input.target, provider_id: 'client' } }],
    [receipt, { target: { ...input.target, media_type: 'movie' } }],
    [receipt, { provider_revision: 0 }], [receipt, { action: 'remove' }]
  ]) assert.equal((await controlDownload(id, { ...input, ...patch })).ok, false);
  assert.equal(fetch.mock.callCount(), 0);
  assert.deepEqual(await controlDownload(receipt, input), { ok: true, data: { action: 'remove_keep', status: 'pending' } });
  const [url, init] = fetch.mock.calls[0].arguments;
  assert.equal(url, `/api/v1/queue/${receipt}/control`);
  assert.equal(init.method, 'POST');
  assert.deepEqual(JSON.parse(init.body), input);
});

test('an unrelated acknowledgement or a lost reply is not success and does not resend', async t => {
  const fetch = t.mock.method(globalThis, 'fetch', async () => Response.json({ action: 'remove_delete', status: 'confirmed' }));
  assert.equal((await controlDownload(receipt, input)).ok, false);
  fetch.mock.mockImplementation(async () => Response.json({ action: 'remove_keep', status: 'done' }));
  assert.equal((await controlDownload(receipt, input)).ok, false);
  fetch.mock.mockImplementation(async () => { throw new TypeError('Connection closed'); });
  assert.equal((await controlDownload(receipt, input)).ok, false);
  assert.equal(fetch.mock.callCount(), 3);
});

test('provider batches keep the selected media, kind and revisions, including deletion', async t => {
  const filter = { media_type: 'tv', kind: 'download_client' };
  const selection = { ...filter, items: [{ id: provider, revision: 12 }] };
  const update = { ...selection, changes: { enabled: false } };
  const calls = [];
  t.mock.method(globalThis, 'fetch', async (path, options) => {
    calls.push([path, options.method, JSON.parse(options.body)]);
    return options.method === 'DELETE' ? new Response(null, { status: 204 }) : Response.json({ items: [] });
  });
  assert.equal((await testAllProviders(filter)).ok, true);
  assert.equal((await updateProviders(update)).ok, true);
  assert.equal((await deleteProviders(selection)).ok, true);
  assert.deepEqual(calls, [
    ['/api/v1/providers/testall', 'POST', filter],
    ['/api/v1/providers/bulk', 'PUT', update],
    ['/api/v1/providers/bulk', 'DELETE', selection]
  ]);
});
