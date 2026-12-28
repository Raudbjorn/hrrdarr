import assert from 'node:assert/strict';
import test from 'node:test';
import { chooseRoot, rootContaining } from '../src/lib/library-root.ts';

const root = (id, path, accessible = true, writable = true) => ({ id, path, accessible, writable });
const a = root(1, '/media/a'), b = root(2, '/media/b'), gone = root(3, '/media/gone', false, null);

test('the add form starts on a preferred root, then on the first usable one', () => {
  assert.equal(chooseRoot([a, b], [b]), b);
  assert.equal(chooseRoot([gone, a, b], []), a);
  assert.equal(chooseRoot([gone, a, b], [gone, b]), b);
  assert.equal(chooseRoot([root(4, '/ro', true, false), b], []), b);
  assert.equal(chooseRoot([], []), null);
});
test('with no usable root the preferred one is still chosen so its warning shows', () => {
  const unknown = root(5, '/slow', null, null);
  assert.equal(chooseRoot([gone, unknown], [unknown]), unknown);
  assert.equal(chooseRoot([gone], []), gone);
});
test('a typed path belongs to the deepest root above it', () => {
  const nested = root(6, '/media/a/kids');
  assert.equal(rootContaining('/media/a/Title', [a, nested]), a);
  assert.equal(rootContaining('/media//a/kids/Title', [a, nested]), nested);
  assert.equal(rootContaining('/media/ab/Title', [a]), null);
  assert.equal(rootContaining('/media/a', [a]), null);
  assert.equal(rootContaining('/media/a/../b/Title', [a]), null);
});
