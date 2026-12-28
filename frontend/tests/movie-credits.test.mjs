import test from 'node:test';
import assert from 'node:assert/strict';
import { listMovieCredits } from '../src/lib/api.ts';
import { creditedPeople, leadingPeople } from '../src/lib/movie-credits.ts';

test('movie credits requests the full bounded movie collection and preserves namesakes and multiple roles', async () => {
  const original = globalThis.fetch, calls = [];
  const items = Array.from({length: 125}, (_, index) => ({id: index + 1, metadata_id: 9, credit_tmdb_id: `credit-${index}`, person_tmdb_id: index < 2 ? 7 : index + 7, person_name: 'Shared name', type: index < 110 ? 'cast' : 'crew', order: index, character: `Role ${index}`, job: null, department: null, images: []}));
  const page = {items, total: items.length, limit: 500, offset: 0};
  globalThis.fetch = async (path, options) => { calls.push([path, options.method, options.body]); return Response.json(page); };
  try {
    assert.deepEqual(await listMovieCredits(3), {ok: true, data: page});
    assert.deepEqual(calls, [['/api/v1/movies/credits?movie_id=3&limit=500', undefined, undefined]]);
  } finally { globalThis.fetch = original; }
});

test('movie credits rejects unsafe movie IDs before fetching', async () => {
  const original = globalThis.fetch;
  let calls = 0;
  globalThis.fetch = async () => { calls++; return Response.json({}); };
  try {
    for (const id of [0, -1, 1.5, NaN, Infinity, 9007199254740992, '1']) assert.equal((await listMovieCredits(id)).ok, false);
    assert.equal(calls, 0);
    await listMovieCredits(Number.MAX_SAFE_INTEGER);
    assert.equal(calls, 1);
  } finally { globalThis.fetch = original; }
});

test('movie credits preserves native errors and rejects invalid transport responses', async () => {
  const original = globalThis.fetch;
  try {
    for (const [status, code] of [[404, 'credit_not_found'], [500, 'database_error']]) {
      globalThis.fetch = async () => Response.json({error: {code, message: 'Credits unavailable'}}, {status});
      assert.deepEqual(await listMovieCredits(1), {ok: false, status, code, error: 'Credits unavailable'});
    }
    for (const response of [() => new Response('not json'), () => Response.json({person_tmdb_id: 9007199254740992})]) {
      globalThis.fetch = async () => response();
      assert.equal((await listMovieCredits(1)).ok, false);
    }
    globalThis.fetch = async () => { throw new TypeError('owned disconnect'); };
    assert.equal((await listMovieCredits(1)).ok, false);
  } finally { globalThis.fetch = original; }
});

test('one person with several roles is one entry, namesakes are not, and the short list keeps the leads', () => {
  const credit = (id, type, person, role, extra = {}) => ({id, type, person_tmdb_id: person, person_name: 'Same Name', headshot: null, department: null,
    character: type === 'cast' ? role : null, job: type === 'crew' ? role : null, ...extra});
  const credits = [
    ...Array.from({length: 12}, (_, i) => credit(i + 1, 'cast', 100 + i, `Role ${i}`)),
    credit(13, 'cast', 100, 'Second role', {headshot: '/api/v1/artwork/person/100/headshot'}),
    credit(20, 'crew', 100, 'Director', {department: 'Directing'}), credit(21, 'crew', 100, 'Writer', {department: 'Writing'}),
    credit(22, 'crew', 300, null), credit(23, 'crew', 301, 'Sound editor', {department: 'Sound'}),
  ];
  const cast = creditedPeople(credits, 'cast'), crew = creditedPeople(credits, 'crew');
  assert.equal(cast.length, 12);
  assert.deepEqual(cast[0].roles.map(r => r.name), ['Role 0', 'Second role']);
  assert.equal(cast[0].person.headshot, '/api/v1/artwork/person/100/headshot');
  assert.deepEqual(crew.map(p => p.roles.map(r => r.name)), [['Director', 'Writer'], ['Job not recorded'], ['Sound editor']]);
  assert.deepEqual(leadingPeople(cast, 'cast').map(p => p.person.id), [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
  assert.deepEqual(leadingPeople(crew, 'crew').map(p => p.person.id), [20]);
});
