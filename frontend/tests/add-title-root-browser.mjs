// Self-contained: the real App served by an owned Vite server, with every /api request answered
// here. Covers which library root the add form starts on, and choosing Catalog only (#457).
import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createServer } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { launchChromium } from './playwright.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const cacheDir = await mkdtemp(join(tmpdir(), 'hrr-add-root-'));
const server = await createServer({ root, cacheDir, configFile: false, logLevel: 'error', plugins: [svelte()], server: { host: '127.0.0.1', port: 0, hmr: false } });
const folder = (domain, id, path, works = true) => ({
  id, media_type: domain, path, observation: 'complete', accessible: works, writable: works ? true : null,
  free_space: null, total_space: null, unmapped_folders: [],
});
const library = domain => domain === 'tv' ? '/api/v1/tv/series' : '/api/v1/movies';
const item = domain => ({
  id: 9, media_type: domain, title: 'Harbor', year: 2017, path: '/media/b/Harbor (2017)', monitored: true, tags: [], seasons: [],
  settings: { quality_profile_id: null }, statistics: { file_count: 0 },
});
let browser;
try {
  await server.listen();
  const origin = `http://127.0.0.1:${server.httpServer.address().port}`;
  browser = await launchChromium();
  for (const [domain, tab, open] of [['tv', 'TV', 'Add series'], ['movies', 'Movies', 'Add movie']]) {
    // Each case gets its own context, so browser storage starts empty.
    const scenario = async (roots, { last, saved, accept } = {}, check) => {
      const context = await browser.newContext();
      const page = await context.newPage();
      page.setDefaultTimeout(15_000);
      const errors = [], added = [];
      page.on('dialog', dialog => dialog.accept());
      page.on('pageerror', error => errors.push(error.message));
      if (last) await page.addInitScript(([key, id]) => localStorage.setItem(key, id), [`hrrdarr.add.root.${domain}`, String(last)]);
      await page.route(url => url.pathname.startsWith('/api/'), route => {
        const request = route.request(), { pathname } = new URL(request.url());
        if (pathname === '/api/v1/config/ui') {
          const view = { layout: 'table', sort: 'title', descending: false, limit: 25, filters: [] };
          const own = saved ? { ...view, root_folder_id: saved } : view;
          return route.fulfill({ json: { revision: 1, library: { default_domain: 'tv', tv: domain === 'tv' ? own : view, movies: domain === 'movies' ? own : view } } });
        }
        if (request.method() === 'POST') {
          added.push({ pathname, body: request.postDataJSON() });
          if (accept) return route.fulfill({ status: 201, json: item(domain) });
          return route.fulfill({ status: 422, json: {} });
        }
        if (pathname === `${library(domain)}/9`) return route.fulfill({ json: item(domain) });
        if (/\/lookup$/.test(pathname)) return route.fulfill({ json: [{ media_type: domain, external_id: 7, title: 'Harbor', year: 2017, imdb_id: null, overview: null, studio: null, status: null, poster: null, library_id: null }] });
        if (/\/tags(\/detail)?$/.test(pathname)) return route.fulfill({ json: [] });
        const one = pathname.match(/\/root-folders\/(\d+)$/);
        if (one) {
          const found = roots.find(item => item.id === Number(one[1]));
          return found ? route.fulfill({ json: found }) : route.fulfill({ status: 404, json: { code: 'not_found', message: 'Not found' } });
        }
        if (pathname === `/api/v1/${domain}/root-folders`) return route.fulfill({ json: { items: roots, total: roots.length, limit: 50, offset: 0 } });
        return route.fulfill({ json: { items: [], total: 0, limit: 50, offset: 0 } });
      });
      await page.goto(origin);
      await page.getByRole('navigation', { name: 'Library type' }).getByRole('button', { name: tab, exact: true }).click();
      await page.getByRole('button', { name: open, exact: true }).click();
      await page.getByLabel('Search catalogue', { exact: true }).fill('Harbor');
      await page.getByRole('button', { name: 'Search', exact: true }).click();
      await page.getByRole('button', { name: /^Harbor/ }).click();
      const select = page.getByRole('combobox', { name: 'Library root', exact: true });
      await check({
        page, select, added,
        path: page.getByLabel('Existing library directory', { exact: true }),
        monitor: page.getByRole('checkbox', { name: 'Monitor new title', exact: true }),
        submit: page.getByRole('button', { name: 'Add to library', exact: true }),
        chosen: text => select.locator('option:checked').filter({ hasText: text }).waitFor({ state: 'attached' }),
      });
      assert.deepEqual(errors, []);
      await context.close();
    };
    const a = folder(domain, 1, '/media/a'), b = folder(domain, 2, '/media/b'), gone = folder(domain, 3, '/media/gone', false);

    // No root: the form asks for one first, and nothing is submitted by default.
    await scenario([], {}, async ({ page, select, submit, added, path }) => {
      await page.getByText(/^No library root exists yet\./).waitFor();
      const box = async locator => (await locator.boundingBox()).y;
      const rootPath = page.getByLabel('Library root path', { exact: true });
      assert.ok(await box(rootPath) < await box(select), 'adding a root comes before the root choice');
      assert.equal(await select.inputValue(), '');
      assert.equal(await path.count(), 0);
      await submit.click();
      assert.equal(await select.evaluate(node => node.validity.valueMissing), true);
      assert.deepEqual(added, []);
    });

    // One root: preselected with the title folder, monitored, and submitted as a checked root.
    await scenario([a], {}, async ({ page, chosen, path, monitor, submit, added }) => {
      await chosen('/media/a');
      assert.equal(await path.inputValue(), '/media/a/Harbor (2017)');
      assert.equal(await monitor.isChecked(), true);
      await submit.click();
      await page.getByRole('alert').filter({ hasText: '422' }).waitFor();
      assert.equal(added.length, 1);
      assert.equal(added[0].body.root_folder_id, 1);
    });

    // Several roots: last used, then the saved default, then the first that works.
    await scenario([gone, a, b], {}, ({ chosen }) => chosen('/media/a'));
    await scenario([a, b], { saved: 2 }, ({ chosen }) => chosen('/media/b'));
    await scenario([a, b], { saved: 1, last: 2 }, ({ chosen }) => chosen('/media/b'));

    // The last used root is unavailable: another one is chosen, and the form says so.
    await scenario([gone, a], { last: 3 }, async ({ page, chosen }) => {
      await chosen('/media/a');
      await page.getByText('/media/gone is unavailable or read-only, so another root is selected.').waitFor();
    });

    // Adding remembers the root for the next title.
    await scenario([a, b], { accept: true }, async ({ page, select, chosen, submit }) => {
      await chosen('/media/a');
      await select.selectOption('2');
      await submit.click();
      await page.waitForFunction(key => localStorage.getItem(key) === '2', `hrrdarr.add.root.${domain}`);
    });

    // Catalog only is an explicit choice, starts unmonitored, and offers the root a path is in.
    await scenario([a, b], {}, async ({ page, select, chosen, path, monitor }) => {
      await chosen('/media/a');
      await select.selectOption('catalog');
      assert.equal(await monitor.isChecked(), false);
      assert.equal(await path.inputValue(), '');
      await page.getByText(/finished downloads cannot be imported until that folder exists/).waitFor();
      await monitor.check();
      await page.getByText(/^Automatic searches can download this title/).waitFor();
      await path.fill('/media/b/Harbor');
      await page.getByRole('button', { name: 'Use this root', exact: true }).click();
      await chosen('/media/b');
      assert.equal(await path.inputValue(), '/media/b/Harbor');
      assert.equal(await monitor.isChecked(), true);
    });
  }
  console.log('add-title-root-browser.mjs: all assertions passed');
} finally {
  await browser?.close();
  await server.close();
  await rm(cacheDir, { recursive: true, force: true });
}
