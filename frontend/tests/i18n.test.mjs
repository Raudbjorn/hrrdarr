import assert from 'node:assert/strict';
import test from 'node:test';
import { createServer } from 'vite';
import { translate, languageKey } from '../src/lib/i18n.ts';
import icelandic from '../src/lib/is.json' with { type: 'json' };

test('translations preserve every interpolation slot, including reordered values', () => {
  const slots = text => (text.match(/\{\w+\}/g) ?? []).sort();
  for (const [key, value] of Object.entries(icelandic)) {
    assert.deepEqual(slots(value), slots(key), key);
  }
  assert.equal(translate('is', 'Sync now {0}', { 0: 'TV {0}' }), 'Samstilla TV {0} núna');
});

test('interface text falls back to English and inserts values only once', () => {
  assert.equal(translate('is', 'Save'), 'Vista');
  assert.equal(translate('is', 'toString'), 'toString');
  assert.equal(translate('is', 'An unknown message'), 'An unknown message');
  for (const language of ['en', undefined, 'fr']) {
    assert.equal(translate(language, 'Remove filter {filter}', { filter: '$& {filter}' }), 'Remove filter $& {filter}');
  }
  assert.equal(translate('is', 'Remove filter {filter}', { filter: 'Save' }), 'Fjarlægja síuna Save');
});

test('settings index translates accessible names, links and descriptions together', async t => {
  const server = await createServer({ server: { middlewareMode: true, hmr: false }, appType: 'custom' });
  t.after(() => server.close());
  const { render } = await server.ssrLoadModule('svelte/server');
  const { default: Settings } = await server.ssrLoadModule('/src/lib/SettingsIndex.svelte');
  const { body } = render(Settings, { context: new Map([[languageKey, () => 'is']]) });
  assert.match(body, /aria-label="Stillingaflokkar"/);
  assert.match(body, /Viðmótsstillingar/);
  assert.match(body, /Safnsýn og vistaðar titilsíur/);
  assert.match(render(Settings).body, /Library views and saved title filters/);
});
