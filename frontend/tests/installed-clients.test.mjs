import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import { expectedOperations, manifest, routeGraph } from './installed-clients.mjs';

test('inventory separates pinned V3 operations from the base routes and feeds', async () => {
  const ledger = await readFile(new URL('../../docs/parity-ledger.md', import.meta.url), 'utf8');
  const tvApp = { domain: 'TV', operations: 226, paths: 155 };
  const movieApp = { domain: 'Movie', operations: 228, paths: 156 };
  const tv = manifest(ledger, tvApp);
  const movies = manifest(ledger, movieApp);
  for (const [own, other, detail] of [[tv, movies, 'series'], [movies, tv, 'movie']]) {
    const endpoint = 'GET /api/v3/' + detail + '/{id}';
    assert.ok(own.has(endpoint));
    assert.ok(!other.has(endpoint));
    assert.ok(!own.has('PUT /api/v3/' + detail));
    assert.ok([...own].every((entry) => entry.includes(' /api/v3/')));
  }
  // #820 adds 26 TV and 25 movie body-ID aliases outside the pinned manifest.
  const tvExpected = expectedOperations(ledger, tvApp);
  const movieExpected = expectedOperations(ledger, movieApp);
  assert.equal(tvExpected.size, 252);
  assert.equal(movieExpected.size, 253);
  assert.ok(tvExpected.has('PUT /api/v3/episode'));
  assert.ok(movieExpected.has('PUT /api/v3/moviefile'));
  assert.ok(tvExpected.has('PUT /api/v3/series'));
  assert.ok(!tvExpected.has('PUT /api/v3/movie'));
  assert.ok(movieExpected.has('PUT /api/v3/movie'));
  assert.ok(!movieExpected.has('PUT /api/v3/series'));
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
