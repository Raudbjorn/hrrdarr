// Run after a fresh Vite build with HRRDARR_TEST_BINARY set to a debug build.
// All setup, selection and receipt transitions use the installed UI. Only the
// in-memory peers control catalogue data, release offers and download progress.
import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { cp, mkdir, mkdtemp, readFile, rename, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { launchChromium } from './playwright.mjs';
import { checkInstalledFiles } from './installed-clients.mjs';
import { withInstalledServer } from './installed-loopback.mjs';
import { startPeers } from './automation-fixture.mjs';
import { navigate } from './workspace.mjs';
import { exportMetadata } from './metadata-consumer-ui.mjs';

// A second run with --manual-tv swaps which target uses interactive selection.
const manualDomain = process.argv.includes('--manual-tv') ? 'tv' : 'movies';
process.umask(0o077);
const root = await mkdtemp(join(tmpdir(), 'hrr-journey-'));
const executable = join(root, 'hrrdarr'),
  database = join(root, 'library.db');
const key = randomBytes(32).toString('hex');
const password = randomBytes(24).toString('hex');
let peers, browser, page, origin, token;
const clientKeys = new Map();
let failed = false,
  phase = 'copy debug installation';
const step = (name) => {
  phase = name;
  console.log(name);
};
function inspect(text) {
  if ([key, password, token, peers?.password, peers?.session, ...clientKeys.values()].some((value) => value && text.includes(value)))
    failed = true;
}
const button = (parent, name) => parent.getByRole('button', { name, exact: true });
const label = (parent, name) => parent.getByLabel(name, { exact: true });
async function submit(control, path, status = 201, method = 'POST') {
  const response = page.waitForResponse(
    (r) => new URL(r.url()).pathname === path && r.request().method() === method,
  );
  await control.click();
  const result = await response;
  assert.equal(result.status(), status);
  return status === 204 ? undefined : result.json();
}
async function login(current, first) {
  origin = current;
  page = await browser.newPage({ serviceWorkers: 'block', viewport: { width: 1280, height: 900 } });
  page.setDefaultTimeout(12000);
  page.on('console', (message) => inspect(message.text()));
  page.on('pageerror', () => {
    failed = true;
  });
  await page.route('**/*', (route) => {
    const url = route.request().url();
    inspect(url);
    if (new URL(url).origin === origin) return route.continue();
    failed = true;
    return route.abort();
  });
  await page.goto(origin + '/');
  if (first) {
    token = (await readFile(database + '.setup', 'utf8')).trim();
    await label(page, 'Setup token').fill(token);
  }
  await label(page, first ? 'Administrator username' : 'Username').fill('owner');
  await label(page, first ? 'New password' : 'Password').fill(password);
  await button(page, first ? 'Create administrator' : 'Sign in').click();
  await button(page, 'Sign out').waitFor();
  // A new installation opens the setup wizard. This journey configures everything by hand.
  if (first) await button(page, 'Skip setup').click();
}
// Route changes intentionally focus the new heading, so the skip link is
// earlier in tab order. Use the keyboard to get there without forcing focus.
async function tabTo(control, key) {
  for (let count = 0; count < 48; count++) {
    if (await control.evaluate((element) => element === document.activeElement)) return;
    await page.keyboard.press(key);
  }
  throw Error('Control could not be reached using the keyboard');
}
async function checkNavigation() {
  step('empty library and keyboard skip link');
  await page.getByRole('heading', { name: 'No series yet' }).waitFor();
  await tabTo(page.getByRole('link', { name: 'Skip to content' }), 'Shift+Tab');
  await page.keyboard.press('Enter');
  assert.ok(await page.getByRole('main').evaluate((main) => main === document.activeElement));
  step('unknown route, settings, back and forward with 200% CSS zoom');
  await page.evaluate(() => { document.documentElement.style.zoom = '200%'; });
  const unknownPath = '<b>missing' + 'x'.repeat(100);
  await page.goto(origin + '/#/' + encodeURIComponent(unknownPath));
  const unknown = page.getByRole('heading', { name: 'Page not found' });
  await unknown.waitFor();
  const displayed = page.getByRole('alert').filter({ has: unknown }).locator('code');
  assert.equal(await displayed.textContent(), ('/' + unknownPath).slice(0, 80) + '…');
  assert.equal(await displayed.locator('*').count(), 0);
  const recovery = page.getByRole('link', { name: 'Go to Settings' });
  await tabTo(recovery, 'Tab');
  await page.keyboard.press('Enter');
  const settings = page.getByRole('navigation', { name: 'Settings sections' });
  // Reasoning (#908): Providers split into dedicated Indexers and Download clients settings routes.
  await settings.getByRole('link', { name: 'Indexers' }).waitFor();
  await settings.getByRole('link', { name: 'Download clients' }).waitFor();
  // The index hides the unavailable section once the last view ships.
  // Confirm keyboard recovery reached two actual settings destinations.
  await page.getByRole('heading', { name: 'Settings', exact: true }).waitFor();
  await settings.getByRole('link', { name: 'Connect', exact: true }).waitFor();
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
  await page.goBack();
  await unknown.waitFor();
  await page.goForward();
  await settings.waitFor();
  await page.evaluate(() => { document.documentElement.style.zoom = ''; });
}
async function provider(type) {
  step('configure ' + type);
  const isIndexer = type === 'torznab';
  await navigate(page, isIndexer ? 'Indexers' : 'Download clients');
  await button(page, isIndexer ? 'New indexer' : 'New download client').click();
  const editor = page.getByRole('article', { name: 'Provider editor' });
  await editor.getByLabel('Provider type').selectOption(type);
  await label(editor, 'Name').fill('Loopback ' + type);
  await label(editor, 'Endpoint').fill(peers.url + (type === 'torznab' ? '/torznab' : ''));
  for (const domain of ['TV', 'Movie']) await label(editor, domain + ' scope').check();
  await editor.getByLabel('Credential action').selectOption('replace');
  if (type === 'torznab') {
    await label(editor, 'TV categories').fill('5030');
    await label(editor, 'Anime categories').fill('5070');
    await label(editor, 'Movie categories').fill('2999');
    await label(editor, 'API key').fill(peers.password);
    step('reject an unsupported draft category');
    const rejected = await submit(button(editor, 'Test draft'), '/api/v1/providers/test-draft', 422);
    assert.equal(rejected.error.code, 'unsupported');
    await label(editor, 'Movie categories').fill('2000');
  } else {
    await editor.getByLabel('TV download category').fill('tv');
    await editor.getByLabel('Movie download category').fill('movies');
    await label(editor, 'Username').fill('fixture');
    await label(editor, 'Password').fill(peers.password);
  }
  step('validate ' + type + ' draft without enabling it');
  await submit(button(editor, 'Test draft'), '/api/v1/providers/test-draft', 200);
  await page.getByText('Draft test passed. No settings were saved or enabled.', { exact: true }).waitFor();
  step('test disabled ' + type);
  const disabled = await submit(button(editor, 'Save disabled'), '/api/v1/providers');
  assert.equal(disabled.enabled, false);
  await button(editor, 'Test saved provider').click();
  await editor.getByText(/Saved test: success/).waitFor();
  await editor.getByText('Saved status: Disabled.', { exact: true }).waitFor();
  step('explicitly enable ' + type);
  const saved = await submit(
    button(editor, 'Save and enable'),
    '/api/v1/providers/' + disabled.id,
    200,
    'PUT',
  );
  assert.equal(saved.id, disabled.id);
  assert.ok(saved.enabled && saved.has_credentials);
  await editor.getByText('Saved status: Enabled.', { exact: true }).waitFor();
  return saved.id;
}
async function mappings(item) {
  const tv = item.category === 'tv';
  const path = '/api/v1/' + item.category + '/remote-path-mappings';
  const incoming = join(root, 'incoming');
  step('configure ' + item.category + ' path mapping in Download clients');
  await navigate(page, 'Download clients');
  const summary = page.locator('summary').filter({ hasText: 'Remote path mappings' });
  await summary.click();
  const panel = page.getByRole('region', { name: 'Remote path mappings', exact: true });
  if (!tv) await button(panel, 'Movie mappings').click();
  await panel.getByText(tv ? 'No saved mappings for TV.' : 'No saved mappings for movies.').waitFor();
  const save = button(panel, 'Save mapping');
  async function draft(remote, local) {
    await label(panel, 'Client host').fill('127.0.0.1');
    await label(panel, 'Remote directory').fill(remote);
    await label(panel, 'Local directory').fill(local);
  }
  if (tv) {
    step('reject unavailable folder and exercise revision-checked mapping updates and removal');
    await draft('/remote', join(root, 'unavailable'));
    await submit(save, path, 422);
    await panel.getByText('The local folder must exist and be accessible to hrrdarr.').waitFor();
    await draft('/remote', incoming);
    const first = await submit(save, path);
    const key = path + '/' + first.id;
    await button(panel, 'Edit mapping ' + first.id).click();
    await label(panel, 'Remote directory').fill('/renamed');
    const updated = await submit(save, key, 200, 'PUT');
    assert.equal(updated.revision, first.revision + 1);
    await label(panel, 'Test path').fill('/renamed/test.mkv');
    await button(panel, 'Preview translation').click();
    await panel
      .getByRole('status')
      .filter({ hasText: join(incoming, 'test.mkv') })
      .waitFor();
    step('reject an ambiguous reverse path and keep the TV draft on a declined library change');
    await button(panel, 'New mapping').click();
    await draft('/alternative', incoming + '//');
    const collision = await submit(save, path, 409);
    assert.equal(collision.error.code, 'mapping_conflict');
    await panel.getByRole('alert').filter({ hasText: /remote or local directory/ }).waitFor();
    page.once('dialog', (dialog) => dialog.dismiss());
    await button(panel, 'Movie mappings').click();
    assert.equal(await button(panel, 'TV mappings').getAttribute('aria-pressed'), 'true');
    assert.equal(await label(panel, 'Remote directory').inputValue(), '/alternative');
    page.once('dialog', (dialog) => dialog.accept());
    await button(panel, 'Edit mapping ' + first.id).click();
    assert.equal(await label(panel, 'Remote directory').inputValue(), '/renamed');

    step('reconcile a lost TV deletion without a second delete');
    let deletes = 0;
    await page.route('**' + key + '?revision=*', async (route) => {
      if (route.request().method() !== 'DELETE') return route.continue();
      deletes++;
      assert.equal((await route.fetch()).status(), 204);
      return route.abort('failed');
    });
    page.once('dialog', (dialog) => dialog.accept());
    await button(panel, 'Remove mapping').click();
    await button(panel, 'Check mapping outcome').click();
    await panel.getByText('The mapping is absent.').waitFor();
    await panel.getByText('No saved mappings for TV.').waitFor();
    assert.equal(deletes, 1);
    await page.unroute('**' + key + '?revision=*');
    await draft(incoming, incoming);
    await submit(save, path);
    await panel.getByText('Mapping saved.', { exact: true }).waitFor();
  } else {
    step('recover an acknowledged movie mapping with the response discarded');
    // A lost reply must recover the server's canonical paths, including a Windows client.
    await draft('d:/incoming/', incoming + '/');
    await label(panel, 'Client host').fill('CLIENT.Example');
    let writes = 0,
      status;
    await page.route('**' + path, async (route) => {
      if (route.request().method() !== 'POST') return route.continue();
      writes++;
      status = (await route.fetch()).status();
      return route.abort('failed');
    });
    await save.click();
    await button(panel, 'Check mapping outcome').waitFor();
    assert.ok(await save.isDisabled());
    assert.ok(await button(panel, 'TV mappings').isDisabled());
    assert.equal(status, 201);
    // Use the authenticated UI readback to identify the committed mapping.
    const readback = page.waitForResponse(r => r.request().method() === 'GET' && new URL(r.url()).pathname === path);
    await button(panel, 'Check mapping outcome').click();
    await panel.getByText('Matching saved mapping loaded.').waitFor();
    assert.equal(writes, 1);
    await page.unroute('**' + path);
    assert.equal(await label(panel, 'Client host').inputValue(), 'client.example');
    assert.equal(await label(panel, 'Remote directory').inputValue(), 'D:\\incoming');
    assert.equal(await label(panel, 'Local directory').inputValue(), incoming);
    assert.ok(await save.isDisabled());
    const {items} = await (await readback).json();
    assert.equal(items.length, 1);
    await draft(incoming + '/', incoming);
    const key = path + '/' + items[0].id;
    await page.route('**' + key, async (route) => {
      if (route.request().method() !== 'PUT') return route.continue();
      writes++;
      status = (await route.fetch()).status();
      return route.abort('failed');
    });
    await save.click();
    await button(panel, 'Check mapping outcome').click();
    await panel.getByText('Matching saved mapping loaded.').waitFor();
    assert.equal(status, 200);
    assert.equal(writes, 2);
    assert.equal(await label(panel, 'Remote directory').inputValue(), incoming);
    await page.unroute('**' + key);
    // The saved configuration already matches this normalized draft, so only
    // the revision can tell whether the client actually reached the server.
    await draft(incoming, incoming + '/');
    await page.route('**' + key, (route) => route.abort('failed'), { times: 1 });
    await save.click();
    await button(panel, 'Check mapping outcome').click();
    await panel.getByText(/Could not confirm the requested change/).waitFor();
    assert.equal(await label(panel, 'Local directory').inputValue(), incoming + '/');
    // An explicit retry must use the revision recovered from the previous update.
    const next = await submit(save, key, 200, 'PUT');
    assert.equal(next.revision, items[0].revision + 2);
  }
  await summary.click();
}

async function add(item) {
  const tv = item.category === 'tv';
  step('create ' + item.category + ' quality profile');
  await navigate(page, 'Profiles');
  await button(page.getByRole('navigation', { name: 'Profile sections' }), 'Quality profiles').click();
  const panel = page.getByRole('region', { name: 'Quality profiles', exact: true });
  await button(panel, tv ? 'TV' : 'Movies').click();
  await button(panel, 'New profile').click();
  await label(panel, 'Profile name').fill('Fixture WEB');
  for (const quality of ['WEBDL-720p', 'WEBDL-1080p']) {
    await label(panel, 'Allow ' + quality).check();
    await label(panel, quality + ' minimum size').fill('0');
  }
  await panel.getByLabel('Quality cutoff').selectOption({ label: 'WEB 1080p' });
  await label(panel, 'Allow upgrades').check();
  if (!tv) await panel.getByLabel('Movie language').selectOption({ label: 'Original' });
  const profile = await submit(
    button(panel, 'Save profile'),
    '/api/v1/' + item.category + '/quality-profiles',
  );
  await panel.getByText('Profile saved.', { exact: true }).waitFor();
  step('look up ' + item.category + ' and create library root');
  await page.goto(origin + '/#/add/' + item.category);
  await page.getByLabel('Search catalogue').fill(tv ? 'tvdb:203' : 'tmdb:203');
  await button(page, 'Search').click();
  await page.getByRole('button', { name: new RegExp('^' + item.show.title + ' ') }).click();
  step(
    tv ? 'reconcile a root save while offline' : 'recover a committed root after malformed and lost replies',
  );
  const roots = '/api/v1/' + item.category + '/root-folders';
  const pattern = '**' + roots;
  const saveRoot = button(page, 'Save library root');
  const draft = label(page, 'Library root path');
  await draft.fill(item.root + '//');
  let attempts = 0,
    published;
  await page.route(pattern, async (route) => {
    attempts++;
    if (!tv) {
      const response = await route.fetch();
      if (response.status() === 201) published = await response.json();
    }
    return route.abort('internetdisconnected');
  });
  await saveRoot.click();
  const checkRoot = button(page, 'Check saved roots');
  await checkRoot.waitFor();
  assert.ok(await saveRoot.isDisabled());
  if (!tv) {
    // An empty partial read is not proof that the write failed.
    await page.route(
      pattern + '?*',
      (route) => route.fulfill({ json: { items: [], offset: 0, limit: 50, total: 1 } }),
      { times: 1 },
    );
    await checkRoot.click();
    await page.getByRole('alert').filter({ hasText: 'Incomplete root lookup. Check again before saving.' }).waitFor();
    assert.ok(await saveRoot.isDisabled());
  }
  await checkRoot.click();
  await page
    .getByRole('status')
    .filter({ hasText: tv ? 'No matching saved root.' : 'Matching library root selected.' })
    .waitFor();
  assert.equal(attempts, 1);
  await page.unroute(pattern);
  if (tv) assert.equal(await draft.inputValue(), item.root + '//');
  const folder = tv ? await submit(saveRoot, roots) : published;
  assert.equal(folder.path, item.root);
  const selectedRoot = page.getByRole('combobox', { name: 'Library root', exact: true });
  await selectedRoot.locator('option:checked').filter({ hasText: item.root }).waitFor({ state: 'attached' });
  assert.equal(await selectedRoot.inputValue(), String(folder.id));
  await page
    .getByRole('combobox', { name: 'Quality profile for new title', exact: true })
    .selectOption(String(profile.id));
  await label(page, 'Monitor new title').check();
  item.destination = join(item.root, 'title');
  // Reasoning: since #769 (#648) episodes import into the season folder by default; movies do not.
  item.fileFolder = tv ? join(item.destination, 'Season 1') : item.destination;
  const path = label(page, 'Existing library directory');
  const save = button(page, 'Add to library');
  const lookup = '/api/v1/' + (tv ? 'tv/series' : 'movies') + '/lookup';
  await path.fill(item.destination);
  const create = label(page, 'Create folder if missing');
  if (tv) {
    step('reject a missing directory before creating it');
    await create.uncheck();
    assert.equal((await submit(save, lookup, 422)).error.code, 'library_folder_missing');
    await assert.rejects(stat(item.destination), { code: 'ENOENT' });
  }
  await create.check();
  if (tv) {
    step('reconcile an offline TV add before retrying');
    const pattern = '**' + lookup;
    let writes = 0;
    await page.route(pattern, (route) => {
      writes++;
      return route.abort('internetdisconnected');
    });
    await save.click();
    await page.getByRole('alert').filter({ hasText: 'Add outcome unknown.' }).waitFor();
    assert.ok(await save.isDisabled());
    await button(page, 'Check creation outcome').click();
    await page.getByRole('status').filter({ hasText: 'No matching library item found.' }).waitFor();
    assert.equal(writes, 1);
    await page.unroute(pattern);
    assert.equal(await path.inputValue(), item.destination);
    await assert.rejects(stat(item.destination), { code: 'ENOENT' });
  }
  step('add monitored ' + item.category + ' title');
  const record = await submit(save, lookup);
  assert.equal(record.media_type, item.category);
  assert.equal(record.path, item.destination);
  assert.equal(record.settings.quality_profile_id, profile.id);
  assert.ok(record.monitored && (await stat(item.destination)).isDirectory());
  item.id = record.id;
  await page
    .getByRole('article', { name: 'Library detail' })
    .getByRole('heading', { name: item.show.title, exact: true })
    .waitFor();
}
async function loseAcknowledgement(panel, control, pattern) {
  let writes = 0,
    status;
  await page.route(pattern, async (route) => {
    if (route.request().method() !== 'POST') return route.continue();
    writes++;
    status = (await route.fetch()).status();
    return route.abort('failed');
  });
  await control.click();
  await panel
    .getByText('The request may have committed. Check search status before another action.', { exact: true })
    .waitFor();
  assert.ok(status >= 200 && status < 300);
  await button(panel, 'Check search status').click();
  assert.equal(writes, 1);
  await page.unroute(pattern);
}
async function grab(item, indexer, client) {
  const tv = item.category === 'tv';
  const manual = item.category === manualDomain;
  step(item.category + (manual ? ' interactive selection with lost acknowledgements' : ' best-match acquisition'));
  await button(page, tv ? 'Search releases for Search pilot' : 'Search movie releases').click();
  const panel = page.getByRole('region', { name: 'Release search', exact: true });
  await panel.getByText(/Selected search from .*: succeeded\./).waitFor({ timeout: 30000 });
  const indexerSelect = panel.getByLabel(/^Search indexer/);
  await page.waitForFunction(() => {
    const sel = document.querySelector('section[aria-label="Release search"] select');
    return !!sel && !sel.disabled;
  });
  await indexerSelect.selectOption(indexer);
  await panel.getByLabel('Search download client').selectOption(client);
  if (manual)
    await loseAcknowledgement(
      panel,
      button(panel, 'Interactive search'),
      '**/api/v1/search/commands',
    );
  else await submit(button(panel, 'Search and download best match'), '/api/v1/search/commands', 202);
  await panel.getByText(/The indexer category does not match this target/).waitFor({ timeout: 30000 });
  if (manual) {
    assert.equal(item.submissions, 0);
    step('recover ' + item.category + ' selection after losing its acknowledgement');
    // Reasoning: PR #875 (#655) added "Download anyway <title>" on rejected offers;
    // exclude that override button so Playwright clicks only the accepted offer.
    await loseAcknowledgement(
      panel,
      panel.getByRole('button', { name: `Download ${item.name.slice(0, -4)}`, exact: true }),
      '**/api/v1/search/results/*/grab',
    );
  }
  step('open ' + item.category + ' receipt before completion');
  const link = panel.getByRole('link', { name: 'View receipt', exact: true });
  await link.waitFor({ timeout: 30000 });
  item.receipt = await link.getAttribute('href');
  assert.match(item.receipt, /^#\/activity\/queue\/receipts\/[\da-f-]{36}$/);
  await link.click();
  await page.reload();
  await page
    .getByRole('status')
    .filter({ hasText: 'Observed in the download client. No import confirmed.' })
    .waitFor({ timeout: 30000 });
  assert.equal(item.submissions, 1);
  step('find the ' + item.category + ' receipt through Queue');
  await page.getByRole('link', { name: 'Back to Queue' }).click();
  await page.reload();
  // Reasoning: #907 unified Queue into one table with per-scope refresh controls and moved
  // the separate Download refresh settings panel to Settings -> Providers (#908).
  const queue = page.getByRole('region', { name: 'Client downloads' });
  const scopeMedia = item.category === 'tv' ? 'TV' : 'Movies';
  await submit(
    queue.getByRole('button', { name: `Refresh ${scopeMedia} downloads for Loopback qbittorrent`, exact: true }),
    '/api/v1/commands',
    202,
  );
  const row = queue.getByRole('row').filter({ hasText: item.name });
  const receipt = row.getByRole('link');
  await receipt.waitFor({ timeout: 30000 });
  assert.equal(await receipt.getAttribute('href'), item.receipt);
  await receipt.click();
  await page.getByRole('region', { name: 'Download receipt' }).waitFor();
  assert.equal(item.submissions, 1);
}
async function recoverImportRoots() {
  await page.setViewportSize({ width: 390, height: 844 });
  await navigate(page, 'Import existing');
  const panel = page.getByRole('region', { name: 'Import existing library' });
  const scope = panel.getByRole('navigation', { name: 'Import domain' });
  for (const domain of ['tv', 'movies']) {
    const tv = domain === 'tv';
    step('check import wizard root recovery for ' + domain);
    if (!tv) await button(scope, 'Movies').click();
    const extra = join(root, 'additional-' + domain);
    await mkdir(extra);
    const draft = label(panel, 'Add a root folder');
    const save = button(panel, 'Add root folder');
    await draft.fill(extra + '//');
    const pattern = '**/api/v1/' + domain + '/root-folders';
    let attempts = 0,
      status;
    await page.route(pattern, async (route) => {
      attempts++;
      if (tv) status = (await route.fetch()).status();
      return route.abort('failed');
    });
    await save.click();
    const check = button(panel, 'Check saved roots');
    await check.waitFor();
    assert.ok(await draft.isDisabled());
    assert.ok(await save.isDisabled());
    assert.ok(await button(scope, tv ? 'Movies' : 'TV').isDisabled());
    await navigate(page, 'Settings');
    await navigate(page, 'Import existing');
    await check.click();
    await panel
      .getByText(
        tv
          ? 'Matching root folder found at ' + extra + '.'
          : 'No matching saved root. Review the path before saving again.',
        { exact: true },
      )
      .waitFor();
    assert.equal(attempts, 1);
    assert.equal(status, tv ? 201 : undefined);
    assert.equal(await draft.inputValue(), tv ? '' : extra + '//');
    assert.ok(await save.isEnabled());
    await page.unroute(pattern);
  }
  await page.setViewportSize({ width: 1280, height: 900 });
}

async function importExisting(domain) {
  const tv = domain === 'tv';
  const folder = join(root, 'additional-' + domain);
  const title = tv ? 'Archive series' : 'Archive movie';
  const source = join(folder, 'Archive', tv ? 'Archive.series.S01E01.mkv' : 'Archive.movie.2020.1080p.WEB-DL.mkv');
  const bytes = Buffer.alloc(65536, tv ? 5 : 7);
  await mkdir(join(folder, 'Archive'));
  await writeFile(source, bytes, { flag: 'wx' });
  const panel = page.getByRole('region', { name: 'Import existing library' });
  const scope = panel.getByRole('navigation', { name: 'Import domain' });
  const choose = panel.getByRole('list', { name: 'Root folders' }).getByRole('button').filter({ hasText: folder });
  step('temporarily unavailable ' + domain + ' root and ambiguous folder');
  // TV was committed before losing its acknowledgement. Movie was offline.
  if (!tv) {
    await navigate(page, 'Import existing');
    await button(scope, 'Movies').click();
    await label(panel, 'Add a root folder').fill(folder);
    await submit(button(panel, 'Add root folder'), '/api/v1/movies/root-folders');
    await choose.waitFor();
  }
  await rename(folder, folder + '-offline');
  await page.reload();
  await button(scope, tv ? 'TV' : 'Movies').click();
  await choose.filter({ hasText: 'not accessible' }).waitFor();
  assert.ok(await choose.isDisabled());
  await rename(folder + '-offline', folder);
  await page.reload();
  await button(scope, tv ? 'TV' : 'Movies').click();
  await choose.click();
  const heading = panel.getByRole('heading', { name: folder, exact: true });
  await heading.waitFor();
  const hash = new URL(page.url()).hash;
  assert.match(hash, new RegExp('^#/add/import/' + domain + '/[1-9][0-9]*$'));
  step('reopen the scoped ' + domain + ' root without submitting an import');
  await page.goBack();
  await choose.waitFor();
  await page.goForward();
  await heading.waitFor();
  await page.reload();
  await heading.waitFor();
  assert.equal(await button(scope, tv ? 'TV' : 'Movies').getAttribute('aria-pressed'), 'true');
  assert.equal(new URL(page.url()).hash, hash);
  const row = panel.locator('li.row').filter({ hasText: 'Archive' });
  await button(row, 'Search for Archive').click();
  await row.getByRole('button', { name: /^Search (series|movie) 203 / }).waitFor();
  await row.getByRole('button', { name: new RegExp('^' + title + ' ') }).click();
  await panel.getByRole('button', { name: /^Review 1 selected folder/ }).click();
  step('retry failed ' + domain + ' lookup and adopt the existing file');
  await button(panel, 'Start import').click();
  await row.getByText('Failed to create', { exact: true }).waitFor();
  peers.allowLookup(domain);
  await button(row, 'Retry create for Archive').click();
  await row.getByText('Done', { exact: true }).waitFor({ timeout: 30000 });
  await row.getByText("Scan finished. 1 file added to the library.", { exact: true }).waitFor();
  assert.ok((await readFile(source)).equals(bytes));
}

async function readback(item) {
  const tv = item.category === 'tv';
  step('wait for ' + item.category + ' import after restart');
  await page.goto(origin + '/' + item.receipt);
  const receipt = page.getByRole('region', { name: 'Download receipt' });
  await receipt.getByRole('status').filter({ hasText: 'Imported.' }).waitFor({ timeout: 120000 });
  await receipt
    .getByText(tv ? /^Import history: Episode file / : /^Import history: Movie file /)
    .filter({ hasText: item.name })
    .waitFor();
  step('confirm the exact ' + item.category + ' destination through History');
  await receipt.getByRole('link', { name: 'View History' }).click();
  await page.reload();
  // Reasoning: #907 removed the duplicate <ol aria-label="History events"> list from History;
  // full event/path metadata now opens in the accessible <dialog> HistoryDetailsModal.
  const historyRow = page.getByRole('table', { name: 'History summary', exact: true })
    .getByRole('row')
    .filter({ hasText: 'File imported' })
    .filter({ hasText: 'Recorded by hrrdarr' })
    .filter({ hasText: item.name });
  await historyRow.getByRole('button', { name: /^Details for File imported:/ }).click();
  const detailDialog = page.getByRole('dialog');
  await detailDialog.getByText(join(item.fileFolder, item.name), { exact: true }).waitFor();
  await detailDialog.getByRole('button', { name: 'Close', exact: true }).click();
  await detailDialog.waitFor({ state: 'hidden' });
  await page.goBack();
  await receipt
    .getByRole('link', { name: tv ? 'View series files' : 'View movie files', exact: true })
    .click();
  const files = page.getByRole('region', { name: 'File metadata', exact: true });
  await files
    .getByRole('row')
    .filter({ hasText: item.name })
    .filter({ hasText: '1048576 stored bytes' })
    .waitFor();
  assert.equal(new URL(page.url()).hash, '#/' + (tv ? 'tv/series' : 'movies') + '/' + item.id);
  assert.ok((await readFile(join(item.fileFolder, item.name))).equals(item.bytes));
  assert.ok((await readFile(item.source)).equals(item.bytes));
  assert.equal(item.submissions, 1);
}

try {
  await cp(
    process.env.HRRDARR_TEST_BINARY ?? new URL('../../target/debug/hrrdarr', import.meta.url),
    executable,
  );
  await cp(new URL('../dist/', import.meta.url), join(root, 'web'), { recursive: true });
  process.env.TMPDIR = root;
  peers = await startPeers(root);
  browser = await launchChromium();
  const local = { root, executable, database, key, inspect, metadata: peers.url + '/' };
  step('start fresh installed process with owned catalogue');
  await withInstalledServer(local, async (current) => {
    await login(current, true);
    await checkNavigation();
    const indexer = await provider('torznab');
    const client = await provider('qbittorrent');
    for (const item of peers.items) {
      await mappings(item);
      await add(item);
      await grab(item, indexer, client);
    }
    const [series, movie] = peers.items;
    assert.equal(series.id, movie.id);
    assert.notEqual(series.receipt, movie.receipt);
    step('compare native and scoped clients before either download finishes');
    await page.goto(origin + '/#/settings/general');
    for (const name of ['Native', 'Sonarr', 'Radarr']) {
      await button(page, 'Generate ' + name + ' key').click();
      await button(page, 'Confirm generation').click();
      const value = await label(page, 'New ' + name + ' key').inputValue();
      assert.ok(/^[a-f0-9]{32}$/.test(value));
      clientKeys.set(name, value);
      await button(page, 'Hide key').click();
    }
    for (const item of peers.items) await checkInstalledFiles(origin, clientKeys, inspect, item, false);
    await recoverImportRoots();
    for (const domain of ['tv', 'movies']) await importExisting(domain);
    await page.close();
  });
  step('finish both transfers while the service is stopped');
  await peers.complete();
  await withInstalledServer(local, async (current) => {
    await login(current, false);
    for (const item of peers.items) {
      await readback(item);
      step('compare native and scoped ' + item.category + ' files after restart');
      await checkInstalledFiles(origin, clientKeys, inspect, item, true);
    }
    const exports = process.env.HRRDARR_TEST_METADATA_EXPORT;
    if (exports === '1' || exports === 'wdtv' || exports === 'roksbox') {
      for (const item of peers.items) {
        // WDTV and Roksbox share the XML basename. Exercise them on separate
        // fresh installations, keeping the do-not-overwrite guarantee intact.
        const primary = item.category === 'tv' ? 'plex' : 'mediabrowser';
        const writers = exports === '1' ? [primary] : [primary, 'kodi', exports];
        for (const writer of writers) {
          step('export ' + item.category + ' ' + writer + ' metadata and check exact bytes');
          const { name, content } = await exportMetadata(page, item, writer);
          assert.equal(await readFile(join(item.destination, name), 'utf8'), content);
        }
      }
    }
    await page.close();
  });
  assert.equal(failed, false);
  console.log('PASS fresh TV and movie downloads, restart, typed history and exact file contents');
} catch (error) {
  // Playwright errors and raw requests can contain credentials.
  console.error(
    'Failed during ' + phase,
    error.name,
    error.stack?.match(/installed-automation-browser\.mjs:\d+/)?.[0],
  );
  process.exitCode = 1;
} finally {
  try {
    await browser?.close();
  } finally {
    try {
      await peers?.close();
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  }
}
