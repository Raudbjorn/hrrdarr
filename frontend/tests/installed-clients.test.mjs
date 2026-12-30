import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import { expectedOperations, manifest, routeGraph } from './installed-clients.mjs';

test('inventory separates pinned V3 operations from the base routes and feeds', async () => {
  const ledger = await readFile(new URL('../../docs/parity-ledger.md', import.meta.url), 'utf8');
  const tvApp = { domain: 'TV', operations: 226, paths: 155, compatExtras: ['PUT /api/v3/series'] };
  const movieApp = { domain: 'Movie', operations: 228, paths: 156, compatExtras: ['PUT /api/v3/movie'] };
  const tv = manifest(ledger, tvApp);
  const movies = manifest(ledger, movieApp);
  for (const [own, other, detail] of [[tv, movies, 'series'], [movies, tv, 'movie']]) {
    const endpoint = 'GET /api/v3/' + detail + '/{id}';
    assert.ok(own.has(endpoint));
    assert.ok(!other.has(endpoint));
    assert.ok(!own.has('PUT /api/v3/' + detail));
    assert.ok([...own].every((entry) => entry.includes(' /api/v3/')));
  }
  // Reasoning: b97348aa (#400) intentionally adds id-less PUT /api/v3/series and
  // PUT /api/v3/movie alongside the 226/228 pinned OpenAPI manifest operations.
  const tvExpected = expectedOperations(ledger, tvApp);
  const movieExpected = expectedOperations(ledger, movieApp);
  assert.equal(tvExpected.size, 227);
  assert.equal(movieExpected.size, 229);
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
