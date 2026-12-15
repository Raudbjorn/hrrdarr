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

test('only a complete ordered page sequence can release a missing root for review', () => {
  const row = (id) => ({ id, media_type: 'movies', path: '/movies/' + id });
  const first = { items: [row(1), row(2)], offset: 0, limit: 2, total: 3 };
  const last = { ...first, offset: 2, items: [row(4)] };
  const check = (page, cursor) => checkRootPage(page, 'movies', '/movies//4/', 2, cursor);
  const partial = check(first);
  assert.equal(partial.kind, 'more');
  assert.deepEqual(check(last, partial.next), { kind: 'found', root: row(4) });
  assert.equal(check({ ...last, items: [row(5)] }, partial.next).kind, 'absent');
  assert.equal(check({ ...first, items: [], total: 0 }).kind, 'absent');
  for (const invalid of [
    first,
    { ...last, offset: 0 },
    { ...last, total: 4 },
    { ...last, limit: 1 },
    { ...last, items: [] },
    { ...last, items: [row(2)] },
    { ...last, items: [{ ...row(4), media_type: 'tv' }] },
    { ...last, items: [null] },
  ]) {
    assert.equal(check(invalid, partial.next).kind, 'incomplete');
  }
});
