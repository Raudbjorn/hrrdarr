import assert from 'node:assert/strict';
import test from 'node:test';
import {
  createMapping,
  deleteMapping,
  fetchMapping,
  fetchMappings,
  lookupMapping,
  previewMapping,
  updateMapping,
} from '../src/lib/api.ts';

test('mapping clients scope every call and preserve update and delete revision conflicts', async (t) => {
  const seen = [];
  t.mock.method(globalThis, 'fetch', async (path, options) => {
    assert.ok(options.signal instanceof AbortSignal);
    seen.push([options.method ?? 'GET', path, options.body && JSON.parse(options.body)]);
    if (options.method === 'PUT' || options.method === 'DELETE') {
      return Response.json(
        { error: { code: 'mapping_conflict', message: 'Mapping changed' } },
        { status: 409 },
      );
    }
    return Response.json({});
  });
  for (const domain of ['tv', 'movies']) {
    const base = '/api/v1/' + domain + '/remote-path-mappings';
    const input = { host: 'downloads.example', remote_path: 'D:\\incoming', local_path: '/mnt/incoming' };
    const row = { ...input, id: 12, revision: 7, media_type: domain };
    const preview = { host: input.host, path: input.local_path, direction: 'local_to_remote' };
    await fetchMappings(domain, 10);
    await fetchMapping(domain, row.id);
    await createMapping(domain, input);
    await lookupMapping(domain, input);
    await previewMapping(domain, preview);
    const update = { ...input, revision: row.revision };
    for (const response of [await updateMapping(domain, row.id, update), await deleteMapping(row)]) {
      assert.equal(response.status, 409);
      assert.equal(response.code, 'mapping_conflict');
    }
    assert.deepEqual(seen.splice(0), [
      ['GET', base + '?limit=10&offset=10', undefined],
      ['GET', base + '/12', undefined],
      ['POST', base, input],
      ['POST', base + '/lookup', input],
      ['POST', base + '/resolve', preview],
      ['PUT', base + '/12', update],
      ['DELETE', base + '/12?revision=7', undefined],
    ]);
  }
});
