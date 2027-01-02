// Run against an installed bundle and binary. No Vite server or mocked responses.
import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { cp, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { withInstalledServer } from './installed-loopback.mjs';
import { launchChromium } from './playwright.mjs';

process.umask(0o077);
const root = await mkdtemp(join(tmpdir(), 'hrr-nav-'));
const executable = join(root, 'hrrdarr');
const database = join(root, 'library.db');
const key = randomBytes(32).toString('hex');
const password = randomBytes(24).toString('hex');
let token, phase = 'copy installation', failed = false;
function inspect(text) {
  if ([key, password, token].some(secret => secret && text.includes(secret))) failed = true;
}

const link = (scope, name) => scope.getByRole('link', { name, exact: true });
const heading = (page, name) => page.getByRole('heading', { name, exact: true });

async function tab(page, target, backwards = false) {
  await target.waitFor();
  for (let i = 0; i < 64; i++) {
    if (await target.evaluate(node => node === document.activeElement)) return;
    await page.keyboard.press(backwards ? 'Shift+Tab' : 'Tab');
  }
  throw Error('Keyboard target unreachable');
}

async function enter(page, target, backwards = false) {
  await tab(page, target, backwards);
  await page.keyboard.press('Enter');
}

async function signIn(page, setup) {
  if (setup) token = (await readFile(database + '.setup', 'utf8')).trim();
  const fields = setup
    ? [['Setup token', token], ['Administrator username', 'owner'], ['New password', password]]
    : [['Username', 'owner'], ['Password', password]];
  for (const [label, text] of fields) {
    await tab(page, page.getByLabel(label, { exact: true }));
    await page.keyboard.type(text);
  }
  await enter(page, page.getByRole('button', { name: setup ? 'Create administrator' : 'Sign in', exact: true }));
  // A new installation opens the setup wizard. Leaving it must also work from the keyboard.
  if (setup) await enter(page, page.getByRole('button', { name: 'Skip setup', exact: true }));
  await heading(page, 'No series yet').waitFor();
}

async function checkPage(page, title) {
  const h1 = page.getByRole('heading', { level: 1 });
  await page.getByRole('heading', { level: 1, name: title, exact: true }).waitFor();
  await page.waitForFunction(() => {
    const active = document.activeElement;
    if (!active?.matches('main h1')) return false;
    const rect = active.getBoundingClientRect();
    // Chromium scrolls to a physical pixel while layout retains fractional CSS
    // coordinates (e.g. top = -0.125px at 200%). Compare the painted edges.
    return Math.round(rect.top * devicePixelRatio) >= 0
      && Math.round((rect.bottom - innerHeight) * devicePixelRatio) <= 0;
  });
  assert.equal(await h1.textContent(), title);
  assert.equal(await page.title(), title + ' · hrrdarr');
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
}

async function settings(page) {
  const list = page.getByRole('navigation', { name: 'Settings sections' });
  const sections = await list.getByRole('link').evaluateAll(links => links.map(a => [a.innerText, a.hash]));
  // Reasoning (#908): Providers split into dedicated Indexers and Download clients sections.
  assert.deepEqual(sections.map(([label]) => label), [
    'Indexers', 'Download clients', 'Quality', 'Profiles', 'Naming', 'Media management', 'Custom formats', 'Tags',
    'Auto tagging', 'Metadata', 'TV metadata source', 'Connect', 'Import lists', 'UI settings', 'General',
  ]);
  for (const [name, hash] of sections) {
    phase = 'keyboard settings ' + name;
    await enter(page, link(list, name));
    await page.waitForURL(url => url.hash === hash);
    await checkPage(page, name);
    await page.goBack();
    await checkPage(page, 'Settings');
  }
}

async function library(page, origin, movies) {
  const title = movies ? 'Movies' : 'TV series';
  const empty = movies ? 'No movies yet' : 'No series yet';
  const route = movies ? '/movies' : '/tv/series';
  phase = 'keyboard workspace ' + title;
  const workspace = page.getByRole('navigation', { name: 'Workspace' });
  const summary = workspace.locator('summary');
  const compact = await summary.isVisible();
  if (compact) await enter(page, summary, true);
  await enter(page, link(workspace, movies ? 'Movies' : 'TV'), !compact);
  // Key delivery can finish before the browser fires the link's activation event.
  if (compact) await workspace.locator('details:not([open])').waitFor({ state: 'attached' });
  await page.waitForURL(url => url.hash === '#' + route);
  await heading(page, empty).waitFor();
  await checkPage(page, title);
  phase = 'missing title ' + title;
  const [read] = await Promise.all([
    page.waitForResponse(r => new URL(r.url()).pathname === '/api/v1' + route + '/1'),
    page.goto(origin + '/#' + route + '/1'),
  ]);
  assert.equal(read.status(), 404);
  await heading(page, 'Title unavailable').waitFor();
  await enter(page, link(page, 'Return to Library'));
  await page.waitForURL(url => url.hash === '#' + route);
  await heading(page, 'Title unavailable').waitFor({ state: 'hidden' });
  await checkPage(page, title);

  phase = 'unknown route ' + title;
  const path = route + '/<b>' + 'x'.repeat(100);
  await page.goto(origin + '/#' + encodeURI(path));
  await checkPage(page, 'Page not found');
  const displayed = page.getByRole('alert').locator('code');
  assert.equal(await displayed.textContent(), path.slice(0, 80) + '…');
  assert.equal(await displayed.locator('*').count(), 0);
  await enter(page, link(page, 'Go to Library'));
  await checkPage(page, title);
  await heading(page, empty).waitFor();
  await page.goBack();
  await checkPage(page, 'Page not found');
  await enter(page, link(page, 'Go to Settings'));
  await checkPage(page, 'Settings');
  await page.goBack();
  await checkPage(page, 'Page not found');
  await page.goForward();
  await checkPage(page, 'Settings');
  await page.reload();
  await checkPage(page, 'Settings');
}

async function exercise(origin, width, zoom, setup) {
  const description = width + 'px at ' + zoom * 100 + '%';
  console.log('Keyboard navigation', description);
  phase = 'launch ' + description;
  const profile = await mkdtemp(join(root, 'profile-'));
  if (zoom !== 1) {
    // Chromium stores a per-host zoom level in 1.2x steps. Assert the actual
    // browser metrics below so a profile format change cannot silently pass.
    await mkdir(join(profile, 'Default'));
    const zoom_level = Math.log(zoom) / Math.log(1.2);
    const partition = { per_host_zoom_levels: { x: { '127.0.0.1': { zoom_level } } } };
    await writeFile(join(profile, 'Default', 'Preferences'), JSON.stringify({ partition }));
  }
  const context = await launchChromium({
    channel: 'chromium', viewport: { width, height: 900 }, serviceWorkers: 'block',
    isMobile: width === 390, hasTouch: width === 390,
  }, profile);
  try {
    const page = context.pages()[0];
    page.setDefaultTimeout(10_000);
    page.on('pageerror', () => { failed = true; });
    const pendingLibraries = new Set(['/api/v1/tv/series', '/api/v1/movies']);
    page.on('response', response => {
      const path = new URL(response.url()).pathname;
      if (response.status() === 200 && response.request().method() === 'GET') pendingLibraries.delete(path);
      if (response.status() === 404 && ['/api/v1/tv/series/1', '/api/v1/movies/1'].includes(path)) return;
      if (response.status() >= 400) {
        console.error('Unexpected HTTP status', response.status(), 'during', phase);
        failed = true;
      }
    });
    page.on('console', message => inspect(message.text()));
    await page.route('**/*', route => {
      const url = route.request().url();
      inspect(url);
      if (new URL(url).origin === origin) return route.continue();
      failed = true;
      return route.abort();
    });
    phase = 'keyboard access';
    assert.equal((await page.goto(origin)).status(), 200);
    await signIn(page, setup);
    assert.deepEqual(await page.evaluate(() => [innerWidth, devicePixelRatio, visualViewport.scale]), [width / zoom, zoom, 1]);
    await checkPage(page, 'TV series');
    phase = 'skip link';
    await enter(page, link(page, 'Skip to content'), true);
    assert.ok(await page.getByRole('main').evaluate(main => main === document.activeElement));
    await library(page, origin, false);
    await library(page, origin, true);
    assert.equal(pendingLibraries.size, 0);
    await settings(page);
    phase = 'non-hash path';
    // Empty HTTP 404 documents cause navigation errors in Chromium. Read the wire response directly.
    const missing = await page.request.get(origin + '/unknown', { maxRedirects: 0 });
    assert.equal(missing.status(), 404);
    assert.doesNotMatch(missing.headers()['content-type'] ?? '', /text\/html/);
  } finally {
    await context.close();
  }
}

try {
  await cp(process.env.HRRDARR_TEST_BINARY ?? new URL('../../target/debug/hrrdarr', import.meta.url), executable);
  await cp(new URL('../dist/', import.meta.url), join(root, 'web'), { recursive: true });
  await withInstalledServer({ root, executable, database, key, inspect }, async origin => {
    await exercise(origin, 1280, 1, true);
    await exercise(origin, 390, 1, false);
    await exercise(origin, 1280, 2, false);
  });
  assert.equal(failed, false);
  console.log('PASS installed keyboard navigation, mobile and native browser zoom');
} catch (error) {
  // Browser errors can include input values, including the one-time setup token.
  console.error('Failed during ' + phase, error.name, error.stack?.match(/installed-navigation-browser\.mjs:\d+/)?.[0]);
  process.exitCode = 1;
} finally {
  await rm(root, { recursive: true, force: true });
}
