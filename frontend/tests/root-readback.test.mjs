import assert from 'node:assert/strict';
import test from 'node:test';
import { checkRootPage, matchesRoot } from '../src/lib/root-readback.ts';

test('root reconciliation matches only the submitted domain and POSIX spelling', () => {
  const root = { id: 4, media_type: 'tv', path: '/library/TV' };
  assert.ok(matchesRoot(root, 'tv', ' /library//TV/// '));
  for (const input of ['/library/tv', '/library/../TV', '/library/TV/show', 'TV'])
    assert.equal(matchesRoot(root, 'tv', input), false);
  assert.equal(matchesRoot(root, 'movies', root.path), false);
  assert.equal(matchesRoot({ ...root, id: 0 }, 'tv', root.path), false);
});

test('absence needs a complete exact-path response, never the tail of a changing offset scan', () => {
  const row = { id: 4, media_type: 'movies', path: '/movies/4' };
  const page = { items: [row], total: 1, offset: 0, limit: 2 };
  const check = (changes = {}) => checkRootPage({ ...page, ...changes }, 'movies', '/movies//4/', 2);
  assert.equal(check(), row);
  assert.equal(check({ total: 0, items: [] }), 'absent');
  for (const invalid of [
    { offset: 2 }, { total: 2 }, { limit: 1 }, { items: [] }, { items: [null] },
    { items: [row, row], total: 2 }, { items: [{ ...row, path: '/movies/5' }] },
    { items: [{ ...row, media_type: 'tv' }] },
  ]) assert.equal(check(invalid), 'incomplete');
});
