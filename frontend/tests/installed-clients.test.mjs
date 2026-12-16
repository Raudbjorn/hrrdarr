import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import { manifest, routeGraph } from './installed-clients.mjs';

test('inventory separates pinned V3 operations from the base routes and feeds', async () => {
  const ledger = await readFile(new URL('../../docs/parity-ledger.md', import.meta.url), 'utf8');
  const tv = manifest(ledger, { domain: 'TV', operations: 226, paths: 155 });
  const movies = manifest(ledger, { domain: 'Movie', operations: 228, paths: 156 });
  for (const [own, other, detail] of [[tv, movies, 'series'], [movies, tv, 'movie']]) {
    const endpoint = 'GET /api/v3/' + detail + '/{id}';
    assert.ok(own.has(endpoint));
    assert.ok(!other.has(endpoint));
    assert.ok([...own].every((entry) => entry.includes(' /api/v3/')));
  }
});

test('graph parser rejects malformed declarations, mixed applications and duplicates', () => {
  const edge = '  "/sonarr" -> "GET /sonarr/api/v3/series";';
  const graph = (row) => 'digraph routes {\n' + row + '\n}\n';
  const read = (row) => routeGraph(graph(row), '/sonarr');
  assert.deepEqual(read(edge), new Set(['GET /api/v3/series']));
  assert.throws(() => read(edge.replace('->', '???')));
  assert.throws(() => read(edge.replace('/sonarr', '/radarr')));
  assert.throws(() => read(edge.replace('GET /sonarr', 'GET /radarr')));
  assert.throws(() => read(edge + '\n' + edge));
});
