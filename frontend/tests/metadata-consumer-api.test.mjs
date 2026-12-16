import assert from 'node:assert/strict';
import test from 'node:test';
import { listConsumers, saveConsumer, previewConsumer, writeConsumer } from '../src/lib/api.ts';

test('metadata settings, previews and explicit writes bind each domain to its revision and proof', async (t) => {
  const requests = [];
  t.mock.method(globalThis, 'fetch', async (path, options) => {
    assert.ok(options.signal instanceof AbortSignal);
    requests.push([options.method ?? 'GET', path, options.body && JSON.parse(options.body)]);
    if (path.endsWith('/write'))
      return Response.json(
        { error: { code: 'metadata_consumer_changed', message: 'changed' } },
        { status: 409 },
      );
    return Response.json({});
  });
  for (const [domain, implementation] of [
    ['tv', 'plex'],
    ['movies', 'mediabrowser'],
  ]) {
    const path = '/api/v1/' + domain + '/metadata-consumers';
    const base = path + '/' + implementation;
    const settings = { enabled: true, episode_mappings: domain === 'tv', revision: 6 };
    const target = { library_id: 9, root_folder_id: 8, revision: 7 };
    const write = { target, proof: domain + '-proof' };
    await listConsumers(domain);
    await saveConsumer(domain, settings);
    await previewConsumer(domain, target);
    const result = await writeConsumer(domain, write);
    assert.equal(result.status, 409);
    assert.equal(result.code, 'metadata_consumer_changed');
    assert.deepEqual(requests.splice(0), [
      ['GET', path, undefined],
      ['PUT', base, settings],
      ['POST', base + '/preview', target],
      ['POST', base + '/write', write],
    ]);
    const invalid = await writeConsumer(domain, {
      ...write,
      target: { ...target, library_id: Number.MAX_SAFE_INTEGER + 1 },
    });
    assert.equal(invalid.ok, false);
    assert.equal(requests.length, 0);
  }
});
