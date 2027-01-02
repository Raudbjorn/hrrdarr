import assert from 'node:assert/strict';
import { launchChromium } from './playwright.mjs';
import { withMockApp, defaultUiConfig, emptyPage, fulfillJson } from './mock-app-harness.mjs';
import { BLOCKLIST_CUSTOM_FILTERS_KEY } from '../src/lib/blocklist-options.ts';

const releaseSearch = Promise.withResolvers();
const releaseSort = Promise.withResolvers();
const requests = [];
const entries = ['Harbor', 'Arrival'].map((title, index) => ({
  id: { receipt_id: `00000000-0000-4000-8000-00000000000${index}` },
  origin: 'failed_download',
  target: index ? { media_type: 'movies', movie_id: 2 } : { media_type: 'tv', series_id: 1, episode_ids: [1] },
  library_title: title, episode_titles: index ? [] : ['Pilot'], source_title: title,
  protocol: 'torrent', occurred_at: '2026-12-20T12:00:00Z', published_at: null,
  size_bytes: 100, quality: null, languages: [], language_names: [], custom_formats: [],
  failure: { manual: true, scope: 'title_from_indexer', indexer: 'Test' },
}));

await withMockApp('blocklist-filters', () => launchChromium(),
  async ({ route, url, pathname }) => {
    if (pathname === '/api/v1/config/ui') return fulfillJson(route, defaultUiConfig());
    if (['/api/v1/providers', '/api/v1/tv/series', '/api/v1/blocklist/clear-commands'].includes(pathname)) {
      return fulfillJson(route, emptyPage());
    }
    if (pathname !== '/api/v1/blocklist') return false;
    const q = url.searchParams.get('q') || '';
    requests.push(q);
    if (q === 'Harbor') {
      await releaseSearch.promise;
    }
    if (url.searchParams.get('sort') === 'source_title') await releaseSort.promise;
    const items = entries.filter(item => item.library_title.includes(q));
    return fulfillJson(route, { items, total: q ? items.length : 50, limit: 25, offset: 0 });
  },
  async ({ page, origin, errors }) => {
    await page.addInitScript(key => {
      localStorage.setItem(key, JSON.stringify(Array.from({ length: 32 }, (_, i) => ({
        id: `f${i}`, name: `Filter ${i}`,
        conditions: [{ field: 'library_title', operator: 'equals', value: 'Harbor' }],
      }))));
    }, BLOCKLIST_CUSTOM_FILTERS_KEY);
    await page.goto(`${origin}/#/activity/blocklist`);
    const search = page.getByLabel('Search blocklist', { exact: true });
    const harbor = page.getByLabel('Select tv Harbor');
    const arrival = page.getByLabel('Select movies Arrival');
    await harbor.waitFor();
    const pending = page.waitForRequest(req => new URL(req.url()).searchParams.get('q') === 'Harbor');
    await search.fill('Harbor');
    await pending;
    // The active read outlasts debounce. Input must retain focus and the new term must resume.
    assert.ok(await search.isEnabled());
    assert.ok(await search.evaluate(el => document.activeElement === el));
    await search.fill('Arrival');
    await page.waitForTimeout(350);
    releaseSearch.resolve();
    await harbor.waitFor({ state: 'detached' });
    await arrival.waitFor();
    assert.equal(requests.at(-1), 'Arrival');
    // Submit a sort synchronously before the search timer can fire. The sort must use the
    // committed term, and the draft must be submitted once the slow sort completes.
    const sorted = page.waitForRequest(req => new URL(req.url()).searchParams.get('sort') === 'source_title');
    await search.evaluate(input => {
      input.value = 'Harbor';
      input.dispatchEvent(new Event('input', { bubbles: true }));
      document.querySelector('table[aria-label="Blocklist entries"] .sort-btn').click();
    });
    assert.equal(new URL((await sorted).url()).searchParams.get('q'), 'Arrival');
    await page.waitForTimeout(350);
    releaseSort.resolve();
    await harbor.waitFor();
    await arrival.waitFor({ state: 'detached' });
    await search.clear();
    await arrival.check();
    const filters = page.getByRole('button', { name: /^Custom filters/ });
    const dialog = page.getByRole('dialog', { name: 'Blocklist custom filters' });
    await filters.click();
    await dialog.getByLabel('Custom filter name').fill('Overflow');
    await dialog.getByLabel('Value', { exact: true }).fill('Other');
    await dialog.getByRole('button', { name: 'Save custom filter' }).click();
    await dialog.getByRole('alert').filter({ hasText: /up to 32/ }).waitFor();
    await dialog.getByRole('radio').first().check();
    await dialog.getByRole('button', { name: 'Apply custom filters' }).click();
    const remove = page.getByRole('button', { name: 'Remove selected entries (0)' });
    assert.ok(await remove.isDisabled());
    await harbor.check();
    await filters.click();
    await dialog.getByRole('button', { name: 'Edit', exact: true }).first().click();
    await dialog.getByLabel('Value', { exact: true }).fill('Other');
    await dialog.getByRole('button', { name: 'Update custom filter' }).click();
    await dialog.getByRole('button', { name: 'Delete', exact: true }).last().click();
    assert.equal(await dialog.getByRole('radio').count(), 31);
    await page.keyboard.press('Escape');
    await page.getByText('No matching entries on this page.').waitFor();
    await page.getByText(/50 entries before page filters/).waitFor();
    assert.ok(await remove.isDisabled());
    assert.deepEqual(errors, []);
  });
