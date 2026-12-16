// Installed server, temporary credentials and a record-only loopback feed.
// No remote metadata, real library or destructive cleanup is involved.
import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { cp, mkdtemp, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { withInstalledServer } from './installed-loopback.mjs';
import { launchChromium } from './playwright.mjs';

process.umask(0o077);
const root = await mkdtemp(join(tmpdir(), 'hrr-list-review-'));
const executable = join(root, 'hrrdarr');
const database = join(root, 'scratch.db');
const key = randomBytes(32).toString('hex');
const feed = createServer((request, response) => {
  if (request.url !== '/titles') return response.writeHead(404).end();
  response.writeHead(200, { 'content-type': 'application/json' }).end('[{"tmdb_id":81,"title":"Local fixture"}]');
});
let browser;
let phase = 'prepare isolated installation';
try {
  await cp(process.env.HRRDARR_TEST_BINARY ?? new URL('../../target/release/hrrdarr', import.meta.url), executable);
  await cp(new URL('../dist/', import.meta.url), join(root, 'web'), { recursive: true });
  feed.listen(0, '127.0.0.1');
  await once(feed, 'listening');
  process.env.TMPDIR = root;
  browser = await launchChromium();
  await withInstalledServer({ root, executable, database, key, inspect() {} }, async origin => {
    phase = 'local administrator setup';
    const context = await browser.newContext({ viewport: { width: 390, height: 844 }, serviceWorkers: 'block' });
    const page = await context.newPage();
    page.setDefaultTimeout(20_000);
    const errors = [];
    page.on('pageerror', () => errors.push('page'));
    await page.route('**/*', route => {
      if (new URL(route.request().url()).origin === origin) return route.continue();
      errors.push('external');
      return route.abort();
    });
    await page.goto(origin + '/#/settings/lists');
    const button = name => page.getByRole('button', { name, exact: true });
    const field = name => page.getByLabel(name, { exact: true });
    await field('Setup token').fill((await readFile(database + '.setup', 'utf8')).trim());
    await field('Administrator username').fill('fixture');
    await field('New password').fill(randomBytes(24).toString('hex'));
    await button('Create administrator').click();
    await button('Sign out').waitFor();

    phase = 'seed record-only list and complete one sync';
    const id = await page.evaluate(async ({ path, feed }) => {
      const proof = sessionStorage.getItem('hrrdarr.session-proof');
      if (!proof) throw Error('Fixture needs an installed session');
      async function post(endpoint, data) {
        const response = await fetch(endpoint, { method: 'POST', headers: {
          'content-type': 'application/json', 'x-csrf-token': proof
        }, body: JSON.stringify(data) });
        if (!response.ok) throw Error('Fixture rejected');
        return response.json();
      }
      await post('/api/v1/movies', { title: 'Local fixture', tmdb_id: 81, path });
      const list = await post('/api/v1/importlist', {
        name: 'Local list', implementation: 'custom', media_type: 'movies',
        enable_automatic_add: false, settings: { url: feed }
      });
      await post('/api/v1/importlist/' + list.id + '/sync', {});
      return list.id;
    }, { path: join(root, 'Local fixture'), feed: 'http://127.0.0.1:' + feed.address().port + '/titles' });
    const url = '/api/v1/movies/import-lists/' + id + '/cleanup';
    await page.waitForFunction(async path => (await (await fetch(path, {headers:{'x-csrf-token':sessionStorage.getItem('hrrdarr.session-proof')}})).json()).generation > 0, url,
      { timeout: 45_000, polling: 400 });
    await page.reload();
    await button('Cleanup Local list').click();
    const panel = page.getByRole('region', { name: 'Cleanup for Local list' });
    await panel.getByText('Off', { exact: true }).waitFor();
    phase = 'review display and deletion veto';
    await panel.getByRole('combobox', { name: 'Cleanup scope', exact: true }).selectOption('whole_library');
    await panel.getByRole('combobox', { name: 'Cleanup action', exact: true }).selectOption('remove_delete_files');
    await button('Preview cleanup').click();
    await panel.getByText(/Deleting files is unavailable/).waitFor();
    assert.equal(await button('Enable unattended cleanup').count(), 0);
    await panel.getByRole('combobox', { name: 'Cleanup action', exact: true }).selectOption('unmonitor');
    await button('Preview cleanup').click();
    await panel.getByText('Local fixture', { exact: true }).waitFor();
    await panel.getByText('Still listed', { exact: false }).first().waitFor();
    assert.equal(await button('Enable unattended cleanup').isDisabled(), true);
    await panel.getByRole('checkbox').check();
    await panel.getByRole('combobox', { name: 'Cleanup scope', exact: true }).selectOption('attributed');
    assert.equal(await button('Enable unattended cleanup').count(), 0);
    await panel.getByRole('combobox', { name: 'Cleanup scope', exact: true }).selectOption('whole_library');
    await button('Preview cleanup').click();
    assert.equal(await panel.getByRole('checkbox').isChecked(), false);
    await panel.getByRole('checkbox').check();
    phase = 'explicit enable and readback';
    await button('Enable unattended cleanup').click();
    await panel.getByText(/Policy saved/).waitFor();
    const read = () => page.evaluate(async path => (await (await fetch(path, {headers:{'x-csrf-token':sessionStorage.getItem('hrrdarr.session-proof')}})).json()).policy, url);
    assert.equal((await read()).mode, 'unmonitor');
    phase = 'lost disable acknowledgement';
    await page.route(origin + url, async route => {
      assert.equal(route.request().method(), 'PUT');
      const upstream = await route.fetch();
      assert.equal(upstream.status(), 200);
      await route.fulfill({ status: 503, json: {error:{message:'Lost acknowledgement'}} });
    }, { times: 1 });
    await button('Disable cleanup').click();
    await panel.getByRole('alert').filter({hasText:'could not be confirmed'}).waitFor();
    await button('Reload policy').click();
    await panel.getByText('Off', { exact: true }).waitFor();
    assert.equal((await read()).mode, 'off');
    assert.deepEqual(errors, []);
    await context.close();
  });
  console.log('Installed cleanup review, explicit consent, deletion veto, failed acknowledgement and disable readback passed.');
} catch {
  // Raw Playwright errors can contain the one-use operator setup form.
  throw Error('Cleanup browser fixture failed during ' + phase);
} finally {
  await browser?.close();
  feed.close();
  await rm(root, { recursive: true, force: true });
}
