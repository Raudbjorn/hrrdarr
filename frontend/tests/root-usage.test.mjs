import test from 'node:test';
import assert from 'node:assert/strict';
import { freeSpace, overlapWarning, removalEffects } from '../src/lib/root-usage.ts';

const usage = { media_type: 'tv', path: '/media/tv', titles: 0, title_folder: null, overlapping_root: null, import_lists: [], collections: [] };

test('an ordinary root needs no warning and has no removal effects', () => {
  assert.equal(overlapWarning(usage), '');
  assert.deepEqual(removalEffects(usage), []);
});

test('a title folder and an overlapping root are both named', () => {
  const text = overlapWarning({ ...usage, title_folder: 'The Expanse', overlapping_root: '/media' });
  assert.match(text, /“The Expanse”/);
  assert.match(text, /root folder \/media\./);
});

test('removal names dependants and shortens long lists', () => {
  const effects = removalEffects({ ...usage, titles: 3, import_lists: ['a', 'b', 'c', 'd', 'e', 'f', 'g'], collections: ['Saga'] });
  assert.equal(effects.length, 3);
  assert.match(effects[0], /stay in the library: 3\./);
  assert.match(effects[1], /a, b, c, d, e and 2 more\./);
});

test('unmeasured free space stays silent', () => {
  assert.equal(freeSpace({ free_space: null }), '');
  assert.equal(freeSpace({ free_space: 2048 }), '2.0 KiB free');
});
