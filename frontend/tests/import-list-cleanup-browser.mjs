// Installed server, temporary credentials and record-only loopback feeds. Every movie and series
// lives in this run's scratch root; no remote metadata or real library is involved. Files are
// adopted through the production rescan command and read back from disk.
import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { cp, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { existsSync } from 'node:fs';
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
const password = randomBytes(24).toString('hex');
// Both lists are record-only, so whole-library scope is what lets cleanup act on these movies.
const movies = { 81: 'Leaving', 82: 'Kept', 83: 'Overlap', 84: 'Returning' };
const feeds = { a: [81, 82, 83, 84], b: [83], missing: false };
const feed = createServer((request, response) => {
  const name = request.url?.slice(1);
  if (!(name === 'a' || name === 'b') || (name === 'a' && feeds.missing)) return response.writeHead(404).end();
  const items = feeds[name].map(tmdb_id => ({ tmdb_id, title: movies[tmdb_id] }));
  response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(items));
});
// Rescan adopts only names it can parse, which needs a year.
const named = id => movies[id] + ' (20' + id.toString().slice(-2) + ')';
const movieFile = id => join(root, 'media', 'movies', named(id), named(id) + ' 1080p.mkv');
const episode = join(root, 'media', 'tv', 'Shared number', 'S01E01.mkv');
const bytes = id => 'scratch bytes of tmdb ' + id;
let browser;
let phase = 'prepare isolated installation';
try {
  await cp(process.env.HRRDARR_TEST_BINARY ?? new URL('../../target/release/hrrdarr', import.meta.url), executable);
  await cp(new URL('../dist/', import.meta.url), join(root, 'web'), { recursive: true });
  for (const id of Object.keys(movies)) {
    await mkdir(join(movieFile(id), '..'), { recursive: true });
    await writeFile(movieFile(id), bytes(id));
  }
  await mkdir(join(episode, '..'), { recursive: true });
  await writeFile(episode, 'episode bytes of tvdb 81');
  feed.listen(0, '127.0.0.1');
  await once(feed, 'listening');
  const feedBase = 'http://127.0.0.1:' + feed.address().port + '/';
  process.env.TMPDIR = root;
  browser = await launchChromium();
  const lists = {};

  // One installed process; `first` creates the administrator, later ones sign in.
  async function session(origin, first) {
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
    if (first) {
      await field('Setup token').fill((await readFile(database + '.setup', 'utf8')).trim());
      await field('Administrator username').fill('fixture');
      await field('New password').fill(password);
      await button('Create administrator').click();
    } else {
      await field('Username').fill('fixture');
      await field('Password').fill(password);
      await button('Sign in').click();
    }
    await button('Sign out').waitFor();
    // Authenticated JSON through the page's own session and CSRF proof.
    const api = (method, path, data) => page.evaluate(async ({ method, path, data }) => {
      const proof = sessionStorage.getItem('hrrdarr.session-proof');
      if (!proof) throw Error('Fixture needs an installed session');
      const response = await fetch(path, { method, headers: { 'content-type': 'application/json', 'x-csrf-token': proof },
        ...(data === undefined ? {} : { body: JSON.stringify(data) }) });
      const text = await response.text();
      return { status: response.status, body: text ? JSON.parse(text) : null };
    }, { method, path, data });
    const ok = async (method, path, data, expected = [200, 201, 202]) => {
      const result = await api(method, path, data);
      if (!expected.includes(result.status)) throw Error(method + ' ' + path + ' answered ' + result.status);
      return result.body;
    };
    const status = () => ok('GET', '/api/v1/movies/import-lists/' + lists.a + '/cleanup');
    const library = async () => (await ok('GET', '/api/v1/movies?limit=100')).items.map(m => m.tmdb_id).sort();
    async function until(read, accept, what, ms = 45_000) {
      const deadline = Date.now() + ms;
      for (;;) {
        const value = await read();
        if (accept(value)) return value;
        if (Date.now() > deadline) throw Error('Timed out waiting for ' + what);
        await page.waitForTimeout(250);
      }
    }
    // Syncs every enabled movie list once and waits for each run to finish.
    async function syncList(id) {
      const run = await ok('POST', '/api/v1/importlist/' + id + '/sync', {});
      return until(async () => (await ok('GET', '/api/v1/importlist/' + id + '/runs?limit=5')).items.find(r => r.id === run.id),
        r => r && (r.status === 'succeeded' || r.status === 'failed'), 'list run');
    }
    async function round() {
      for (const id of Object.values(lists)) await syncList(id);
      // A file removal is admitted by the sync and finished by the worker shortly after.
      return until(status, s => s.pending_effects === 0, 'pending removals to settle');
    }
    async function openPanel() {
      await page.reload();
      await button('Cleanup Catalog A').click();
      const panel = page.getByRole('region', { name: 'Cleanup for Catalog A' });
      await panel.getByText(/Saved action/).waitFor();
      return panel;
    }
    const finish = async () => {
      assert.deepEqual(errors, []);
      await context.close();
    };
    return { page, button, api, ok, status, library, until, syncList, round, openPanel, finish };
  }

  // Previews delete-files over the whole library and grants it with both checkboxes.
  async function grantDeletion(s, panel) {
    await panel.getByRole('combobox', { name: 'Cleanup scope', exact: true }).selectOption('whole_library');
    await panel.getByRole('combobox', { name: 'Cleanup action', exact: true }).selectOption('remove_delete_files');
    await s.button('Preview cleanup').click();
    await panel.getByRole('checkbox', { name: /covers every movie/ }).check();
    await panel.getByRole('checkbox', { name: /I reviewed the titles/ }).check();
    await s.button('Enable unattended cleanup').click();
    await panel.getByText(/Policy saved/).waitFor();
    const saved = await s.status();
    assert.equal(saved.policy.mode, 'remove_delete_files');
    assert.deepEqual(saved.confirmations, ['whole_library']);
  }
  const untouched = ids => {
    for (const id of ids) assert.equal(existsSync(movieFile(id)), true, 'file of ' + id);
  };

  await withInstalledServer({ root, executable, database, key, inspect() {} }, async origin => {
    phase = 'local administrator setup';
    const s = await session(origin, true);

    phase = 'seed scratch library and two record-only lists';
    for (const [id, title] of Object.entries(movies)) {
      const movie = await s.ok('POST', '/api/v1/movies', { title, tmdb_id: Number(id), path: join(movieFile(id), '..') });
      const batch = await s.ok('POST', '/api/v1/movies/rescan-commands', { target_id: movie.id, priority: 'normal' });
      const command = batch.commands[0].id;
      const done = await s.until(() => s.ok('GET', '/api/v1/movies/rescan-commands/' + command),
        c => ['succeeded', 'skipped', 'failed'].includes(c.status), 'rescan');
      assert.equal(done.status, 'succeeded');
      assert.equal(done.files_adopted, 1);
    }
    await s.ok('POST', '/api/v1/tv/series', { title: 'Shared number', tvdb_id: 81, path: join(episode, '..') });
    for (const name of ['a', 'b']) {
      lists[name] = (await s.ok('POST', '/api/v1/importlist', {
        name: 'Catalog ' + name.toUpperCase(), implementation: 'custom', media_type: 'movies',
        enable_automatic_add: false, settings: { url: feedBase + name }
      })).id;
    }
    assert.equal((await s.round()).reason, 'complete');

    phase = 'review display and separate whole-library confirmation';
    let panel = await s.openPanel();
    await panel.getByText('Off', { exact: true }).waitFor();
    await panel.getByRole('combobox', { name: 'Cleanup scope', exact: true }).selectOption('whole_library');
    await panel.getByRole('combobox', { name: 'Cleanup action', exact: true }).selectOption('remove_delete_files');
    await s.button('Preview cleanup').click();
    await panel.getByText(/background task deletes/).waitFor();
    await panel.getByText(movieFile(81), { exact: true }).waitFor();
    assert.ok(await panel.getByText('Permanent deletion').count() >= 4);
    const whole = panel.getByRole('checkbox', { name: /covers every movie/ });
    const reviewed = panel.getByRole('checkbox', { name: /I reviewed the titles/ });
    assert.equal(await s.button('Enable unattended cleanup').isDisabled(), true);
    await reviewed.check();
    assert.equal(await s.button('Enable unattended cleanup').isDisabled(), true, 'whole-library confirmation is separate');
    await whole.check();
    assert.equal(await s.button('Enable unattended cleanup').isDisabled(), false);
    await panel.getByRole('combobox', { name: 'Cleanup scope', exact: true }).selectOption('attributed');
    assert.equal(await s.button('Enable unattended cleanup').count(), 0);
    await panel.getByRole('combobox', { name: 'Cleanup action', exact: true }).selectOption('unmonitor');
    await panel.getByRole('combobox', { name: 'Cleanup scope', exact: true }).selectOption('whole_library');
    await s.button('Preview cleanup').click();
    assert.equal(await whole.isChecked(), false);
    assert.equal(await reviewed.isChecked(), false);
    await whole.check();
    await reviewed.check();

    phase = 'explicit enable and readback';
    await s.button('Enable unattended cleanup').click();
    await panel.getByText(/Policy saved/).waitFor();
    let saved = await s.status();
    assert.equal(saved.policy.mode, 'unmonitor');
    assert.deepEqual(saved.confirmations, ['whole_library']);

    phase = 'lost disable acknowledgement';
    const url = '/api/v1/movies/import-lists/' + lists.a + '/cleanup';
    await s.page.route(origin + url, async route => {
      assert.equal(route.request().method(), 'PUT');
      const upstream = await route.fetch();
      assert.equal(upstream.status(), 200);
      await route.fulfill({ status: 503, json: { error: { message: 'Lost acknowledgement' } } });
    }, { times: 1 });
    await s.button('Disable cleanup').click();
    await panel.getByRole('alert').filter({ hasText: 'could not be confirmed' }).waitFor();
    await s.button('Reload policy').click();
    await panel.getByText('Off', { exact: true }).waitFor();
    assert.equal((await s.status()).policy.mode, 'off');

    phase = 'delete-files consent';
    await s.round();
    panel = await s.openPanel();
    await grantDeletion(s, panel);

    phase = 'overlapping list keeps its title';
    feeds.a = [81, 82, 84];
    await s.round();
    saved = await s.round();
    assert.equal(saved.last_effects, 0);
    assert.deepEqual(await s.library(), [81, 82, 83, 84]);
    untouched([81, 82, 83, 84]);

    phase = 'missing page vetoes and restarts the absence count';
    feeds.a = [81, 82];
    await s.round();
    feeds.missing = true;
    assert.equal((await s.syncList(lists.a)).status, 'failed');
    assert.equal((await s.status()).reason, 'incomplete_run');
    await s.syncList(lists.b);
    feeds.missing = false;
    await s.round();
    assert.deepEqual(await s.library(), [81, 82, 83, 84], 'first absence after a veto never acts');
    untouched([84]);

    phase = 're-add between absent generations';
    feeds.a = [81, 82, 84];
    await s.round();
    feeds.a = [81, 82];
    await s.round();
    assert.deepEqual(await s.library(), [81, 82, 83, 84], 'a re-add restarts the absence count');
    untouched([84]);

    phase = 'cancellation between absent generations';
    panel = await s.openPanel();
    await s.button('Disable cleanup').click();
    await panel.getByText('Unattended cleanup disabled.').waitFor();
    await s.round();
    await s.round();
    assert.equal((await s.status()).policy.mode, 'off');
    assert.deepEqual(await s.library(), [81, 82, 83, 84]);
    untouched([84]);

    phase = 'first absent generation before restart';
    panel = await s.openPanel();
    await grantDeletion(s, panel);
    feeds.a = [82, 84];
    await s.round();
    assert.deepEqual(await s.library(), [81, 82, 83, 84]);
    untouched([81]);
    await s.finish();
  });

  phase = 'stopped installation';
  untouched([81, 82, 83, 84]);

  await withInstalledServer({ root, executable, database, key, inspect() {} }, async origin => {
    phase = 'sign in after restart';
    const s = await session(origin, false);
    assert.equal((await s.status()).policy.mode, 'remove_delete_files');

    phase = 'second absent generation removes files after restart';
    const settled = await s.round();
    assert.equal(settled.pending_effects, 0);
    assert.deepEqual(await s.library(), [82, 83, 84]);
    assert.equal(existsSync(movieFile(81)), false, 'absent owner file deleted');
    for (const id of [82, 83, 84]) assert.equal(await readFile(movieFile(id), 'utf8'), bytes(id));
    assert.equal(await readFile(episode, 'utf8'), 'episode bytes of tvdb 81');
    const series = (await s.ok('GET', '/api/v1/tv/series?limit=100')).items;
    assert.deepEqual(series.map(x => x.tvdb_id), [81]);
    await s.finish();
  });
  console.log('Installed cleanup review, separate confirmations, lost disable, overlap, missing page, re-add, cancellation and restart file removal passed.');
} catch (error) {
  if (process.env.CLEANUP_BROWSER_DEBUG === '1') console.error(error);
  // Raw Playwright errors can contain the one-use operator setup form.
  throw Error('Cleanup browser fixture failed during ' + phase);
} finally {
  await browser?.close();
  feed.close();
  await rm(root, { recursive: true, force: true });
}
