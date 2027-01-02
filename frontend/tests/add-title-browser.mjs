import { watchConfirms } from './playwright.mjs';
// Self-contained: the real App served by an owned Vite server, with every /api request answered
// here. Covers choosing a title among many catalogue results (#436): the form must open in view
// with focus, and the results must say enough to tell titles apart.
import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createServer } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { launchChromium } from './playwright.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const cacheDir = await mkdtemp(join(tmpdir(), 'hrr-add-title-'));
const server = await createServer({ root, cacheDir, configFile: false, logLevel: 'error', plugins: [svelte()], server: { host: '127.0.0.1', port: 0, hmr: false } });
const results = domain => Array.from({ length: 20 }, (_, i) => ({
  media_type: domain, external_id: 700 + i, title: `Same name ${i + 1}`, year: 2000 + i, imdb_id: null,
  overview: i === 19 ? 'The one about the harbor.' : 'x '.repeat(200), studio: i === 19 ? 'Harbor Net' : null, status: i === 19 ? 'in_cinemas' : null,
  poster: i === 19 ? `/api/v1/artwork/${domain === 'tv' ? 'series' : 'movie'}/719/poster` : null, library_id: i === 3 ? 44 : null,
}));
let browser;
try {
  await server.listen();
  const origin = `http://127.0.0.1:${server.httpServer.address().port}`;
  browser = await launchChromium();
  const page = await browser.newPage();
  page.setDefaultTimeout(15_000);
  const errors = [];
  // Leaving a used add form asks first; that prompt is not under test here.
  void watchConfirms(page);
  page.on('pageerror', error => errors.push(error.message));
  await page.route(url => url.pathname.startsWith('/api/'), route => {
    const { pathname } = new URL(route.request().url());
    if (pathname === '/api/v1/config/ui') {
      const view = { layout: 'table', sort: 'title', descending: false, limit: 25, filters: [] };
      return route.fulfill({ json: { revision: 1, library: { default_domain: 'tv', tv: view, movies: view } } });
    }
    const lookup = pathname.match(/^\/api\/v1\/(tv\/series|movies)\/lookup$/);
    if (lookup) return route.fulfill({ json: results(lookup[1] === 'movies' ? 'movies' : 'tv') });
    if (pathname.startsWith('/api/v1/artwork/')) return route.fulfill({ contentType: 'image/svg+xml', body: '<svg xmlns="http://www.w3.org/2000/svg" width="2" height="3"/>' });
    if (/\/tags(\/detail)?$/.test(pathname)) return route.fulfill({ json: [] });
    return route.fulfill({ json: { items: [], total: 0, limit: 50, offset: 0 } });
  });
  await page.goto(origin);
  const inView = locator => locator.evaluate(node => { const box = node.getBoundingClientRect(); return box.top >= 0 && box.bottom <= innerHeight; });
  for (const [width, height] of [[1400, 1000], [390, 844]]) {
    await page.setViewportSize({ width, height });
    for (const [domain, button] of [['TV', 'Add series'], ['Movies', 'Add movie']]) {
      await page.getByRole('navigation', { name: 'Library type' }).getByRole('button', { name: domain, exact: true }).click();
      await page.getByRole('button', { name: button, exact: true }).click();
      await page.getByLabel('Search catalogue', { exact: true }).fill('Same name');
      await page.getByRole('button', { name: 'Search', exact: true }).click();
      const list = page.getByRole('list', { name: 'Catalogue results' });
      const last = list.locator('li[data-result="719"]');
      await last.waitFor();
      assert.equal(await list.locator('li[data-result]').count(), 20);
      await last.getByText('Harbor Net · in cinemas', { exact: true }).waitFor();
      await last.getByText('The one about the harbor.', { exact: true }).waitFor();
      assert.match(await last.locator('img').getAttribute('src'), /\/artwork\/(series|movie)\/719\/thumbnail/);
      const owned = list.getByRole('link', { name: /^Already in your library/ });
      assert.equal(await owned.count(), 1);
      assert.match(await owned.getAttribute('href'), domain === 'TV' ? /tv.*44/ : /movies.*44/);

      await last.getByRole('button').click();
      const heading = page.getByRole('heading', { name: 'Same name 20', exact: true });
      await heading.and(page.locator(':focus')).waitFor();
      assert.ok(await inView(heading), `${width}px ${domain}: the form heading is in view`);
      assert.ok(await inView(page.getByRole('combobox', { name: 'Library root', exact: true })), `${width}px ${domain}: the first field is in view`);
      assert.equal(await list.count(), 0);
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), true, 'no sideways overflow');

      // Back to the same results, without another search, on the title that was chosen.
      await page.getByRole('button', { name: 'Back to results', exact: true }).click();
      await last.getByRole('button').and(page.locator(':focus')).waitFor();
      assert.equal(await list.locator('li[data-result]').count(), 20);
    }
  }
  assert.deepEqual(errors, []);
  console.log('add-title-browser.mjs: all assertions passed');
} finally {
  await browser?.close();
  await server.close();
  await rm(cacheDir, { recursive: true, force: true });
}
