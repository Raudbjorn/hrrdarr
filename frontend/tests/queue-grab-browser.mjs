// Installed app shell and session. Pending fixtures intercept only queue grabs and receipt reads.
import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { cp, mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { withInstalledServer } from './installed-loopback.mjs';
import { launchChromium } from './playwright.mjs';

process.umask(0o077);
const root = await mkdtemp(join(tmpdir(), 'hrr-queue-grab-'));
const executable = join(root, 'hrrdarr');
const database = join(root, 'scratch.db');
const key = randomBytes(32).toString('hex');
let browser;
let phase = 'prepare isolated installation';
try {
  await cp(process.env.HRRDARR_TEST_BINARY ?? new URL('../../target/release/hrrdarr', import.meta.url), executable);
  await cp(new URL('../dist/', import.meta.url), join(root, 'web'), { recursive: true });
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
    const calls = [];
    const requested = new Set();
    const fixture = (domain, n) => {
      const id = '01000000-0000-4000-8000-00000000000' + n;
      return { id, status: 'pending', title: domain + ' release ' + n, client_attempts: [], attempts: 0,
        error_code: null, reasons: ['configured_delay'], origin: { kind: n === 3 ? 'search' : 'rss' },
        target: { media_type: domain, episode_ids: [n] }, source: { media_type: domain },
        queue_grab_requested: requested.has(id) };
    };
    await page.route('**/api/v1/rss/candidates?**', route => {
      const query = new URL(route.request().url()).searchParams;
      if (query.get('status') !== 'pending') return route.fallback();
      const items = [1, 2, 3].map(n => fixture(query.get('media_type'), n));
      return route.fulfill({ json: { items, total: items.length, offset: 0, limit: 25 } });
    });
    await page.route('**/api/v1/*/queue/grab/*', route => {
      const request = route.request();
      const path = new URL(request.url()).pathname;
      if (request.method() !== 'POST' || !request.headers()['x-csrf-token']) errors.push('missing authenticated POST');
      const ids = path.endsWith('/bulk') ? request.postDataJSON().ids : [path.split('/').pop()];
      calls.push({ path, ids });
      if (path.includes('/movies/')) return route.fulfill({ status: 503, json: {} });
      for (const id of ids) requested.add(id);
      return route.fulfill({ status: 202, json: ids.length });
    });
    await page.goto(origin + '/#/activity/queue');
    const button = name => page.getByRole('button', { name, exact: true });
    const field = name => page.getByLabel(name, { exact: true });
    await field('Setup token').fill((await readFile(database + '.setup', 'utf8')).trim());
    await field('Administrator username').fill('fixture');
    await field('New password').fill(randomBytes(24).toString('hex'));
    await button('Create administrator').click();
    await button('Sign out').waitFor();

    phase = 'decline a single grab';
    const tv = page.getByRole('region', { name: 'TV pending releases' });
    const movies = page.getByRole('region', { name: 'Movie pending releases' });
    await tv.getByText('tv release 3').waitFor();
    assert.equal(await tv.getByRole('checkbox').count(), 2);
    page.once('dialog', dialog => dialog.dismiss());
    await tv.getByRole('button', { name: 'Grab now' }).first().click();
    assert.deepEqual(calls, []);

    phase = 'submit selected TV releases and reread receipt state';
    page.on('dialog', dialog => dialog.accept());
    await tv.getByLabel('tv release 1').check();
    await tv.getByLabel('tv release 2').check();
    await tv.getByRole('button', { name: 'Grab selected (2)' }).click();
    await tv.getByText(/Requested 2/).waitFor();
    assert.equal(await tv.getByRole('checkbox').count(), 0);
    assert.deepEqual(calls, [{ path: '/api/v1/tv/queue/grab/bulk', ids: [fixture('tv', 1).id, fixture('tv', 2).id] }]);

    phase = 'unknown movie grab outcome';
    await movies.getByRole('button', { name: 'Grab now' }).first().click();
    await movies.getByText(/may have committed/).waitFor();
    assert.equal(await movies.getByRole('checkbox').count(), 0);
    assert.equal(calls.length, 2);
    assert.equal(calls[1].path, '/api/v1/movies/queue/grab/' + fixture('movies', 1).id);
    assert.deepEqual(errors, []);
    await context.close();
  });
  console.log('Queue grab confirmation, scoped batch, readback and uncertain response passed.');
} catch {
  // Raw Playwright errors can contain the one-use operator setup form.
  throw Error('Queue grab browser fixture failed during ' + phase);
} finally {
  await browser?.close();
  await rm(root, { recursive: true, force: true });
}
