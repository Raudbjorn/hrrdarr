import { watchConfirms } from './playwright.mjs';
// Self-contained browser regression: starts its own loopback Vite server and answers every
// /api request from an in-process stateful mock, so it needs no backend fixture.
// Covers ambiguous-write locking and explicit readback in Connect (#53) and Import lists (#72),
// failed tag/delivery reads (#54), root lookups in Import lists and Collections, and
// root-folder creation and paging in the existing-library importer (#73, #74).
// Evidence limit: transport faults (lost responses, 5xx after commit, held requests) are injected
// at the browser network boundary against a mock; they exercise the real rendered components,
// not real server commits or filesystem checks.
import assert from 'node:assert/strict';
import { navigate, workspaceLink } from './workspace.mjs';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import { launchChromium, REQUEST_SETTLE_MS } from './playwright.mjs';

const frontendDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const VITE_START_MS = 30_000;
const READBACK_TIMEOUT_MS = 3_000; // Must finish before the API's 10 s timeout can release a stalled read.

function startVite() {
  const env = { ...process.env };
  delete env.HRRDARR_API_ORIGIN; // never proxy to a real API
  const child = spawn(process.execPath, [path.join(frontendDir, 'node_modules/vite/bin/vite.js'), '--host', '127.0.0.1', '--port', '0'],
    { cwd: frontendDir, stdio: ['ignore', 'pipe', 'pipe'], env });
  return new Promise((resolve, reject) => {
    let out = '';
    const timer = setTimeout(() => { child.kill('SIGTERM'); reject(new Error(`Vite did not start in time:\n${out}`)); }, VITE_START_MS);
    const onData = (chunk) => {
      out += chunk.toString().replace(/\x1b\[[0-9;]*m/g, '');
      const match = out.match(/http:\/\/127\.0\.0\.1:(\d+)\//);
      if (match) { clearTimeout(timer); resolve({ child, url: `http://127.0.0.1:${match[1]}` }); }
    };
    child.stdout.on('data', onData);
    child.stderr.on('data', onData);
    child.on('exit', (code) => { clearTimeout(timer); reject(new Error(`Vite exited early (${code}):\n${out}`)); });
  });
}

// ---------------------------------------------------------------------------------------------
// Stateful mock API with injectable faults.
const uuid = (n) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const nameKey = (name) => name.replace(/[A-Z]/g, (c) => c.toLowerCase());
const envelope = ({ code = 'injected', message }) => ({ error: { code, message } });
const deferred = () => { let release; const promise = new Promise((r) => { release = r; }); return { promise, release }; };
const rootFolder = (id, media, path) => ({
  id, media_type: media, path, observation: 'available', accessible: true, writable: true, free_space: 1, total_space: 2,
  unmapped_folders: [{ name: 'Example', path: `${path}/Example`, relative_path: 'Example' }],
});
const tvRoot = (i) => rootFolder(i, 'tv', `/library/tv-${String(i).padStart(2, '0')}`);
const movieRoot = (i) => rootFolder(100 + i, 'movies', `/library/movie-${String(i).padStart(2, '0')}`);

let seq = 100;
const api = {
  notifications: [],
  tags: { tv: [{ id: 1, media_type: 'tv', label: 'kids-tv' }], movies: [{ id: 2, media_type: 'movies', label: 'uhd-movies' }] },
  deliveries: [{ id: 1, event_sequence: 1, notification_id: uuid(1), event_kind: 'grab', media_type: 'tv', state: 'delivered', attempts: 1, next_attempt_at: 0, last_error: null, created_at: 0, completed_at: 0 }],
  lists: [{
    id: uuid(50), name: 'Shared feed', implementation: 'rss', media_type: 'movies', enabled: true, enable_automatic_add: false, search_on_add: false,
    monitor: 'all', quality_profile_id: null, root_folder_id: null, minimum_availability: 'released', series_type: null, season_folder: null,
    interval_minutes: 360, tag_ids: [], revision: 1, settings: { url: 'https://feeds.example.invalid/movies.xml' }, secrets_configured: [],
    last_sync_at: null, last_success_at: null, last_error: null, created_at: 0, updated_at: 0,
  }],
  roots: { tv: Array.from({ length: 65 }, (_, i) => tvRoot(i + 1)), movies: Array.from({ length: 50 }, (_, i) => movieRoot(i + 1)) },
  collection: { id: 1, tmdb_id: 1, title: 'Example saga', translated_title: null, overview: null, monitored: false, settings_revision: null, search_on_add: false,
    quality_profile_id: null, root_folder_id: null, root_folder_path: null, minimum_availability: null, tag_ids: [], last_info_sync: null,
    movie_count: 0, library_movie_count: 0, missing_movie_count: 0, searches_pending: 0, movies: [],
    progress: { total: 0, in_library: 0, monitored: 0, downloaded: 0, no_file: 0, excluded: 0, announced: 0, available: 0, unknown: 0 } },
};
const writes = [], unknown = [], reads = [];
const queued = new Map(), sticky = new Map();
const fault = (key, behaviour) => { if (!queued.has(key)) queued.set(key, []); queued.get(key).push(behaviour); };
const takeFault = (key) => sticky.get(key) ?? queued.get(key)?.shift();
const writeCount = (prefix) => writes.filter((w) => w.startsWith(prefix)).length;

const urlField = { name: 'url', label: 'URL', kind: 'url', required: true, secret: false, help: '', default: null, options: [], option_labels: {}, discontinued_options: [], min: null, max: null, max_length: 2048 };
const presetField = { name: 'preset', label: 'Source', kind: 'select', required: false, secret: false, help: '', default: 'custom', options: ['custom', 'imdb_list', 'imdb_watchlist'], option_labels: { custom: 'Custom RSS URL' }, discontinued_options: ['imdb_list', 'imdb_watchlist'], min: null, max: null, max_length: null };
const secretField = (name, label) => ({ name, label, kind: 'text', required: false, secret: true, help: '', default: null, options: [], option_labels: {}, discontinued_options: [], min: null, max: null, max_length: 1024 });
const NOTIF_SCHEMA = { items: [{ implementation: 'webhook', label: 'Webhook', description: 'HTTP webhook', kind: 'structured', domains: ['tv', 'movies'], tv_events: ['grab', 'import'], movie_events: ['grab', 'import'],
  fields: [urlField, secretField('password', 'Password')] }] };
const LIST_SCHEMA = { items: [{ implementation: 'rss', label: 'RSS list', description: 'Generic RSS list', domains: ['tv', 'movies'], default_interval_minutes: 360, min_interval_minutes: 60, domain_min_interval_minutes: [], authorization: null, discontinued: null,
  fields: [presetField, urlField, secretField('bearer_token', 'Bearer token')] }] };

const json = (route, body, status = 200) => route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });
async function serveRead(route, key, produce) {
  const f = takeFault(key);
  if (f?.hold) await f.hold;
  if (f?.kind === 'lose') return route.abort('failed');
  if (f?.body !== undefined) return json(route, f.body);
  if (f?.status) return json(route, envelope(f), f.status);
  return json(route, produce());
}
// Faults model where a transport failure happens relative to the server-side commit.
async function serveWrite(route, key, commit) {
  const f = takeFault(key);
  if (f?.hold) await f.hold;
  if (f?.kind === 'lose-before-commit') return route.abort('failed');
  if (f?.status) return json(route, envelope(f), f.status); // definite rejection: nothing committed
  const outcome = commit();
  if (outcome.status === 409 && f?.kind === 'lose-conflict') return route.abort('failed');
  if (outcome.status >= 400) return json(route, outcome.body, outcome.status);
  if (f?.kind === 'lose-after-commit') return route.abort('failed');
  if (f?.kind === 'commit-then-502') return json(route, envelope({ code: 'bad_gateway', message: 'Bad gateway after commit' }), 502);
  if (outcome.status === 204) return route.fulfill({ status: 204, body: '' });
  return json(route, outcome.body, outcome.status);
}

function createNotification(body) {
  if (api.notifications.some((n) => nameKey(n.name) === nameKey(body.name))) return { status: 409, body: envelope({ code: 'notification_name_conflict', message: 'Name in use.' }) };
  const n = { id: uuid(++seq), name: body.name, implementation: body.implementation, enabled: body.enabled, revision: 1, settings: body.settings,
    secrets_configured: [], tv: body.tv ?? null, movies: body.movies ?? null, created_at: 0, updated_at: 0 };
  api.notifications.push(n);
  return { status: 201, body: n };
}
function updateNotification(id, body) {
  const n = api.notifications.find((x) => x.id === id);
  if (!n) return { status: 404, body: envelope({ code: 'notification_not_found', message: 'Not found.' }) };
  if (body.revision !== n.revision) return { status: 409, body: envelope({ code: 'notification_revision_conflict', message: 'Revision conflict.' }) };
  Object.assign(n, { name: body.name, enabled: body.enabled, settings: body.settings, tv: body.tv ?? null, movies: body.movies ?? null, revision: n.revision + 1 });
  return { status: 200, body: n };
}
function createList(body) {
  if (api.lists.some((l) => l.media_type === body.media_type && nameKey(l.name) === nameKey(body.name))) return { status: 409, body: envelope({ code: 'import_list_name_conflict', message: 'Name in use for this media type.' }) };
  const l = { id: uuid(++seq), name: body.name, implementation: body.implementation, media_type: body.media_type, enabled: body.enabled,
    enable_automatic_add: body.enable_automatic_add, search_on_add: body.search_on_add, monitor: body.monitor, quality_profile_id: body.quality_profile_id ?? null,
    root_folder_id: body.root_folder_id ?? null, minimum_availability: body.minimum_availability ?? null, series_type: body.series_type ?? null,
    season_folder: body.season_folder ?? null, interval_minutes: body.interval_minutes, tag_ids: body.tag_ids, revision: 1, settings: body.settings,
    secrets_configured: [], last_sync_at: null, last_success_at: null, last_error: null, created_at: 0, updated_at: 0 };
  api.lists.push(l);
  return { status: 201, body: l };
}
function updateList(id, body) {
  const l = api.lists.find((x) => x.id === id);
  if (!l) return { status: 404, body: envelope({ code: 'import_list_not_found', message: 'Not found.' }) };
  if (body.revision !== l.revision) return { status: 409, body: envelope({ code: 'import_list_revision_conflict', message: 'Revision conflict.' }) };
  Object.assign(l, { name: body.name, enabled: body.enabled, settings: body.settings, interval_minutes: body.interval_minutes, revision: l.revision + 1 });
  return { status: 200, body: l };
}
const remove = (collection, id) => {
  const index = collection.findIndex((x) => x.id === id);
  if (index < 0) return { status: 404, body: envelope({ code: 'not_found', message: 'Not found.' }) };
  collection.splice(index, 1);
  return { status: 204 };
};

async function handle(route) {
  const req = route.request(), url = new URL(req.url()), p = url.pathname, m = req.method();
  if (m === 'GET') reads.push(p); else writes.push(`${m} ${p}`);
  let match;
  if (p === '/api/v1/notifications/schema') return json(route, NOTIF_SCHEMA);
  if (p === '/api/v1/notifications/deliveries') return serveRead(route, 'GET deliveries', () => ({ items: api.deliveries }));
  if (p === '/api/v1/notifications' && m === 'GET') return serveRead(route, 'GET notifications', () => ({ items: api.notifications }));
  if (p === '/api/v1/notifications' && m === 'POST') return serveWrite(route, 'POST notification', () => createNotification(req.postDataJSON()));
  if ((match = p.match(/^\/api\/v1\/notifications\/([0-9a-f-]{36})$/))) {
    if (m === 'PUT') return serveWrite(route, 'PUT notification', () => updateNotification(match[1], req.postDataJSON()));
    if (m === 'DELETE') return serveWrite(route, 'DELETE notification', () => remove(api.notifications, match[1]));
  }
  if ((match = p.match(/^\/api\/v1\/(tv|movies)\/tags$/)) && m === 'GET') return serveRead(route, `GET tags:${match[1]}`, () => api.tags[match[1]]);
  if (/^\/api\/v1\/(tv|movies)\/tags\/detail$/.test(p)) return json(route, []);
  if (p === '/api/v1/importlist/schema') return json(route, LIST_SCHEMA);
  if (p === '/api/v1/importlist' && m === 'GET') return serveRead(route, 'GET lists', () => ({ items: api.lists }));
  if (p === '/api/v1/importlist' && m === 'POST') return serveWrite(route, 'POST list', () => createList(req.postDataJSON()));
  if (p === '/api/v1/importlist/exclusions') return serveRead(route, 'GET exclusions', () => ({ items: [], total: 0, limit: Number(url.searchParams.get('limit')), offset: Number(url.searchParams.get('offset')) }));
  if (m === 'POST' && (match = p.match(/^\/api\/v1\/importlist\/([0-9a-f-]{36})\/sync$/))) {
    return serveWrite(route, 'POST sync', () => {
      const list = api.lists.find(l => l.id === match[1]);
      list.last_sync_at = list.last_success_at = 1700000000;
      return { status: 200, body: { id: uuid(++seq), list_id: list.id, status: 'succeeded', items_fetched: 0,
        added: 0, existing: 0, excluded: 0, unresolved: 0, failed: 0, pending: 0 } };
    });
  }
  if (/^\/api\/v1\/importlist\/[0-9a-f-]{36}\/runs$/.test(p)) return serveRead(route, 'GET runs', () => ({ items: [] }));
  if ((match = p.match(/^\/api\/v1\/importlist\/([0-9a-f-]{36})$/))) {
    if (m === 'PUT') return serveWrite(route, 'PUT list', () => updateList(match[1], req.postDataJSON()));
    if (m === 'DELETE') return serveWrite(route, 'DELETE list', () => remove(api.lists, match[1]));
  }
  if (m === 'GET' && p === '/api/v1/movies/collections') return json(route, { items: [api.collection], total: 1, limit: 25, offset: 0 });
  if (m === 'GET' && p === `/api/v1/movies/collections/${api.collection.id}`) return json(route, api.collection);
  if (/^\/api\/v1\/(tv|movies)\/quality-profiles$/.test(p)) return json(route, { items: [], total: 0, limit: 50, offset: 0 });
  if (m === 'GET' && p === '/api/v1/movies/root-folders/101') {
    return serveRead(route, 'GET movie root', () => movieRoot(1));
  }
  if ((match = p.match(/^\/api\/v1\/(tv|movies)\/root-folders$/))) {
    const domain = match[1], list = api.roots[domain];
    if (m === 'GET') {
      const limit = Number(url.searchParams.get('limit')), offset = Number(url.searchParams.get('offset'));
      assert.ok(limit >= 1 && limit <= 100, `root page limit ${limit} outside the backend contract`);
      const path = url.searchParams.get('path');
      const matches = path === null ? list : list.filter(root => root.path === path);
      return serveRead(route, `GET roots:${domain}`, () => ({ items: matches.slice(offset, offset + limit), total: matches.length, limit, offset }));
    }
    if (m === 'POST') {
      return serveWrite(route, `POST roots:${domain}`, () => {
        const body = req.postDataJSON(), id = Math.max(0, ...list.map((r) => r.id)) + 1, root = rootFolder(id, domain, body.path);
        list.push(root);
        return { status: 201, body: root };
      });
    }
  }
  if (m === 'GET' && p === '/api/v1/tv/series/lookup') return serveRead(route, 'GET series lookup', () => []);
  if (m === 'GET' && p === '/api/v1/movies/lookup') return serveRead(route, 'GET lookup', () => []);
  unknown.push(`${m} ${p}`);
  return json(route, { items: [], total: 0, limit: 50, offset: 0 });
}

// ---------------------------------------------------------------------------------------------
const step = (name) => console.error(`- ${name}`);
const { child: vite, url: origin } = await startVite();
assert.equal(new URL(origin).hostname, '127.0.0.1');
let browser;
try {
  browser = await launchChromium();
  const page = await browser.newPage();
  page.setDefaultTimeout(15_000);
  void watchConfirms(page);
  const pageErrors = [];
  page.on('pageerror', (e) => pageErrors.push(e.message));
  await page.route((u) => new URL(u).pathname.startsWith('/api/'), handle);
  const go = (label) => navigate(page, label);
  const settle = () => page.waitForTimeout(REQUEST_SETTLE_MS);
  const focused = (control) => control.and(page.locator(':focus')).waitFor({ state: 'attached' });

  async function reloadWhileStalled(reload, notice, action, optionalReads) {
    const gate = deferred();
    for (const [key] of optionalReads) fault(key, { hold: gate.promise });
    try {
      // Prove each optional request actually started. None can complete until editing is restored.
      const deadline = { timeout: READBACK_TIMEOUT_MS };
      await Promise.all([
        ...optionalReads.map(([, url]) => page.waitForRequest(`**/api/v1/${url}`, deadline)),
        notice.waitFor(deadline), reload.click(),
      ]);
      assert.equal(await action.isEnabled(), true, 'readback must unlock before optional reads finish');
    } finally {
      gate.release();
    }
  }

  async function checkDuplicateDraft(panel, reload, key, name, secretLabel, replaced) {
    const secret = panel.getByLabel(secretLabel, { exact: true });
    const field = panel.getByLabel('Name', { exact: true });
    const save = panel.getByRole('button', { name: 'Save', exact: true });
    await field.fill(name);
    await panel.getByLabel('URL *').fill('https://draft.example.invalid/unsaved');
    await secret.fill('draft-only-secret');
    // Another tab can delete and recreate the record after the panel loaded its ID.
    if (replaced) replaced.id = uuid(++seq);
    fault(key, { kind: 'lose-conflict' }); // Only drop the actual same-name 409, not a successful create.
    await save.click();
    await reload.click();
    await panel.getByText(replaced ? /can’t confirm this draft created it/ : /already in use/i).waitFor();
    assert.equal(await panel.getByText(/was saved\./i).count(), 0);
    assert.equal(await field.inputValue(), name);
    assert.equal(await secret.inputValue(), 'draft-only-secret');
    assert.equal(await save.isEnabled(), true);
    await panel.getByRole('button', { name: 'Cancel', exact: true }).click();
  }

  async function checkRevisionConflict(panel, edit, reload, key, record, secretLabel, lost) {
    await edit.click();
    const url = panel.getByLabel('URL *');
    const secret = panel.getByLabel(secretLabel, { exact: true });
    const save = panel.getByRole('button', { name: 'Save', exact: true });
    await url.fill('https://draft.example.invalid/update');
    await secret.fill('unsaved-update');
    // A concurrent save wins. Both returned and dropped conflicts must protect the stale draft.
    record.revision++;
    record.settings.url = `https://other.example.invalid/update-${record.revision}`;
    if (lost) fault(key, { kind: 'lose-conflict' });
    else fault(key === 'PUT list' ? 'GET lists' : 'GET notifications', { status: 503, message: 'Conflict refresh failed.' });
    await save.click();
    if (!lost) {
      await panel.getByText('Conflict refresh failed.').waitFor();
      assert.equal(await save.isDisabled(), true);
      assert.equal(await panel.getByRole('button', { name: 'Test', exact: true }).isDisabled(), true);
      assert.equal(await secret.inputValue(), 'unsaved-update');
    }
    await reload.click();
    await panel.getByText(/has a newer saved revision/).waitFor();
    assert.equal(await url.inputValue(), 'https://draft.example.invalid/update');
    assert.equal(await secret.inputValue(), 'unsaved-update');
    assert.equal(await save.isDisabled(), true);
    assert.equal(await panel.getByRole('button', { name: 'Test', exact: true }).isDisabled(), true);
    const before = writes.length;
    await save.evaluate(button => button.form.requestSubmit());
    await settle();
    assert.equal(writes.length, before, 'a stale draft must not submit over the other writer');
    const cancel = panel.getByRole('button', { name: 'Cancel', exact: true });
    await cancel.click();
    await edit.click();
    assert.equal(await url.inputValue(), record.settings.url);
    assert.equal(await save.isEnabled(), true);
    await cancel.click();
  }

  async function rejectMalformedReadback(panel, reload, key, rows) {
    for (const items of [[{}], [rows[0], rows[0]], [{ ...rows[0], revision: 0 }], [{ ...rows[0], name: null }]]) {
      fault(key, { body: { items } });
      await reload.click();
      await panel.getByText(/could not be read: invalid API response/).waitFor();
      assert.equal(await panel.getByRole('button', { name: 'Save', exact: true }).isDisabled(), true);
    }
  }

  async function checkRenamedCreate(panel, reload, key, records) {
    const name = panel.getByLabel('Name', { exact: true });
    await name.fill('Original name');
    await panel.getByLabel('URL *').fill('https://draft.example.invalid/renamed');
    fault(key, { kind: 'lose-after-commit' });
    const save = panel.getByRole('button', { name: 'Save', exact: true });
    await save.click();
    await reload.waitFor();
    const created = records.find(r => r.name === 'Original name');
    created.name = 'Renamed elsewhere';
    created.revision++;
    await reload.click();
    await panel.getByText(/under another name/).waitFor();
    assert.equal(await name.inputValue(), 'Original name');
    assert.equal(await save.isDisabled(), true);
    assert.equal(await panel.getByRole('button', { name: 'Test', exact: true }).isDisabled(), true);
    await panel.getByRole('button', { name: 'Cancel', exact: true }).click();
    await panel.getByRole('button', { name: 'Edit Renamed elsewhere' }).waitFor();
  }

  // A server may return fewer rows than requested. Lookups must not assume a stride of 50.
  function shortRootPage(domain) {
    const roots = api.roots[domain], limit = 25;
    fault(`GET roots:${domain}`, { body: { items: roots.slice(0, limit), total: roots.length, limit, offset: 0 } });
  }
  async function checkRootOptions(panel, domain) {
    const options = panel.getByLabel('Root folder').locator('option');
    await options.nth(1).waitFor({ state: 'attached' });
    assert.deepEqual((await options.allTextContents()).slice(1), api.roots[domain].map((root) => root.path), 'no skipped or duplicate roots');
  }

  // ===== #53: Connect locks writes after ambiguous outcomes and reconciles explicitly =====
  await page.goto(`${origin}/#/settings/connect`);
  const notif = page.getByRole('region', { name: 'Notifications', exact: true });
  const unknownOutcome = notif.getByText('Write outcome unknown. Reload before another write.');
  const reloadNotif = notif.getByRole('button', { name: 'Reload notifications', exact: true });
  const notifSave = notif.getByRole('button', { name: 'Save', exact: true });
  await notif.getByText('grab (tv): delivered, 1 attempt').waitFor();

  step('Workspace links and the settings index preserve focus, titles and browser history');
  const mainHeading = page.getByRole('heading', { level: 1 });
  const currentPage = async (label, hash) => {
    await page.waitForURL(origin + '/' + hash);
    await workspaceLink(page, label).and(page.locator('[aria-current="page"]')).waitFor();
    await focused(mainHeading);
    assert.equal(await mainHeading.count(), 1);
    return page.title();
  };
  assert.equal(await workspaceLink(page, 'Connect').getAttribute('aria-current'), 'page');
  const connectTitle = await page.title();
  await go('Settings');
  const settingsTitle = await currentPage('Settings', '#/settings');
  assert.notEqual(settingsTitle, connectTitle);
  await page.getByRole('navigation', { name: 'Settings sections', exact: true })
    .getByRole('link', { name: 'Connect', exact: true }).press('Enter');
  assert.equal(await currentPage('Connect', '#/settings/connect'), connectTitle);
  await page.goBack();
  assert.equal(await currentPage('Settings', '#/settings'), settingsTitle);
  await page.goForward();
  assert.equal(await currentPage('Connect', '#/settings/connect'), connectTitle);

  step('#53 a definite rejection stays recoverable without a lock');
  await notif.getByLabel('Add notification').selectOption('webhook');
  await notif.getByLabel('Name', { exact: true }).fill('Hook One');
  await notif.getByLabel('URL *').fill('https://hook.example.invalid/notify');
  fault('POST notification', { status: 422, code: 'notification_invalid', message: 'Receiver URL rejected.' });
  await notifSave.click();
  await notif.getByText('Receiver URL rejected.').waitFor();
  assert.equal(await unknownOutcome.count(), 0);
  assert.equal(await notifSave.isEnabled(), true);

  step('#53 committed create with a lost response locks controls and handlers');
  fault('POST notification', { kind: 'lose-after-commit' });
  await notifSave.click();
  await unknownOutcome.waitFor();
  assert.equal(writeCount('POST /api/v1/notifications'), 2);
  for (const name of ['Save', 'Test', 'Cancel']) assert.equal(await notif.getByRole('button', { name, exact: true }).isDisabled(), true, `${name} must be locked`);
  assert.equal(await notif.getByLabel('Name', { exact: true }).isDisabled(), true);
  await notif.locator('form').evaluate((form) => form.requestSubmit());
  await settle();
  assert.equal(writeCount('POST /api/v1/notifications'), 2, 'the save handler must refuse while the outcome is unknown');

  step('#53 navigation and a tag catalog change keep the lock');
  const tagReadsBefore = reads.filter((r) => r === '/api/v1/tv/tags').length;
  await go('Tags'); // a successful Tags load bumps the shared tag catalog version
  const tagSettings = page.getByRole('region', { name: 'Tags settings', exact: true });
  await tagSettings.getByText('No tags in this media type.').waitFor();
  assert.equal(await tagSettings.getByText('Tags reloaded', { exact: false }).count(), 0, 'nobody asked for a reload (#285)');
  await tagSettings.getByRole('button', { name: 'Reload tags', exact: true }).click();
  await tagSettings.getByText('Tags reloaded.', { exact: true }).waitFor();
  await tagSettings.getByLabel('Tag label').fill('kept');
  await tagSettings.getByRole('button', { name: 'Reload tags', exact: true }).click();
  await tagSettings.getByText('Tags reloaded. Review the retained label before saving.').waitFor();
  await tagSettings.getByRole('button', { name: 'Movies', exact: true }).click();
  await tagSettings.getByText('No tags in this media type.').waitFor();
  assert.equal(await tagSettings.getByText('Tags reloaded', { exact: false }).count(), 0, 'a switch is not a reload');
  await tagSettings.getByRole('button', { name: 'TV', exact: true }).click();
  await tagSettings.getByText('No tags in this media type.').waitFor();
  await go('Connect');
  // The browser keeps only its first 250 resource timings, so count requests here instead.
  const tagReads = () => reads.filter((r) => r === '/api/v1/tv/tags').length;
  for (let waited = 0; waited < 15_000 && tagReads() <= tagReadsBefore; waited += 100) await page.waitForTimeout(100);
  assert.ok(tagReads() > tagReadsBefore, 'the catalog change must reload tags');
  await unknownOutcome.waitFor();
  assert.equal(await notifSave.isDisabled(), true);
  assert.equal(await notif.getByLabel('Name', { exact: true }).inputValue(), 'Hook One');

  step('#53 failed readback keeps the lock and the draft');
  await rejectMalformedReadback(notif, reloadNotif, 'GET notifications', api.notifications);
  fault('GET notifications', { status: 503, code: 'storage_unavailable', message: 'Notification store unavailable.' });
  await reloadNotif.click();
  await notif.getByText('Notification store unavailable.').waitFor();
  await unknownOutcome.waitFor();
  assert.equal(await notifSave.isDisabled(), true);
  assert.equal(await notif.getByLabel('Name', { exact: true }).inputValue(), 'Hook One');

  step('#53 refreshing Tags during Reload cannot supersede the saved-state readback');
  const heldNotifications = deferred();
  fault('GET notifications', { hold: heldNotifications.promise });
  await Promise.all([page.waitForRequest('**/api/v1/notifications'), reloadNotif.click()]);
  assert.equal(await reloadNotif.isDisabled(), true);
  await go('Tags');
  api.tags.tv.push({ id: 3, media_type: 'tv', label: 'added-during-readback' });
  await page.getByRole('region', { name: 'Tags settings' }).getByRole('button', { name: 'Reload tags' }).click();
  await go('Connect');
  await notif.getByRole('checkbox', { name: 'added-during-readback' }).waitFor({ timeout: READBACK_TIMEOUT_MS });
  assert.equal(await reloadNotif.isDisabled(), true, 'only the outstanding readback owns the lock');
  heldNotifications.release();
  // Even a committed create is indistinguishable from a lost conflict to this client.
  await notif.getByText('Notification "Hook One" exists.', { exact: false }).waitFor();
  assert.equal(await notifSave.isEnabled(), true);
  await notif.getByRole('button', { name: 'Cancel', exact: true }).click();
  assert.equal(await unknownOutcome.count(), 0);
  assert.equal(await notif.getByRole('button', { name: 'Edit Hook One', exact: true }).isEnabled(), true);
  assert.equal(api.notifications.length, 1);
  assert.equal(writeCount('POST /api/v1/notifications'), 2, 'readback must not retry the write');

  step('#53 a lost duplicate-name rejection keeps the notification draft and its password');
  await notif.getByLabel('Add notification').selectOption('webhook');
  await checkDuplicateDraft(notif, reloadNotif, 'POST notification', 'hook one', 'Password');
  assert.equal(writeCount('POST /api/v1/notifications'), 3, 'no automatic duplicate retry');

  step('#53 a lost conflict against an unseen ID cannot discard the password');
  await notif.getByLabel('Add notification').selectOption('webhook');
  await checkDuplicateDraft(notif, reloadNotif, 'POST notification', 'hook one', 'Password', api.notifications[0]);
  assert.equal(writeCount('POST /api/v1/notifications'), 4);

  step('#53 uncertain update that did not commit keeps the edits for an explicit retry');
  await notif.getByRole('button', { name: 'Edit Hook One', exact: true }).click();
  await notif.getByLabel('URL *').fill('https://hook.example.invalid/v2');
  fault('PUT notification', { kind: 'lose-before-commit' });
  await notifSave.click();
  await unknownOutcome.waitFor();
  assert.equal(await notifSave.isDisabled(), true);
  await reloadWhileStalled(reloadNotif, notif.getByText('Saved notification "Hook One" is unchanged. Your edits are kept'), notifSave,
    [['GET tags:tv', 'tv/tags'], ['GET tags:movies', 'movies/tags'], ['GET deliveries', 'notifications/deliveries*']]);
  assert.equal(await notif.getByLabel('URL *').inputValue(), 'https://hook.example.invalid/v2');
  assert.equal(api.notifications[0].revision, 1);
  await notifSave.click();
  await notif.getByText('Notification "Hook One" saved.').waitFor();
  assert.equal(api.notifications[0].revision, 2);
  assert.equal(api.notifications[0].settings.url, 'https://hook.example.invalid/v2');

  step('#53 uncertain update that committed (502) is recognised by its newer revision');
  await notif.getByRole('button', { name: 'Edit Hook One', exact: true }).click();
  await notif.getByLabel('URL *').fill('https://hook.example.invalid/v3');
  fault('PUT notification', { kind: 'commit-then-502' });
  await notifSave.click();
  await unknownOutcome.waitFor();
  await reloadNotif.click();
  await notif.getByText('Notification "Hook One" has a newer saved revision.', { exact: false }).waitFor();
  assert.equal(await notifSave.isDisabled(), true, 'keep unconfirmed edits without rebasing them');
  assert.equal(await notif.getByLabel('URL *').inputValue(), 'https://hook.example.invalid/v3');
  await notif.getByRole('button', { name: 'Cancel', exact: true }).click();
  assert.equal(api.notifications[0].revision, 3);

  for (const lost of [true, false]) {
    step(`#53 ${lost ? 'lost' : 'returned'} revision conflict keeps the password and protects the other writer`);
    await checkRevisionConflict(notif, notif.getByRole('button', { name: 'Edit Hook One' }),
      reloadNotif, 'PUT notification', api.notifications[0], 'Password', lost);
  }

  step('#53 uncertain delete locks every write until readback');
  fault('DELETE notification', { kind: 'lose-after-commit' });
  await notif.getByRole('button', { name: 'Delete Hook One', exact: true }).click();
  await unknownOutcome.waitFor();
  for (const name of ['Edit Hook One', 'Test Hook One', 'Delete Hook One']) assert.equal(await notif.getByRole('button', { name, exact: true }).isDisabled(), true, `${name} must be locked`);
  assert.equal(await notif.getByLabel('Add notification').isDisabled(), true);
  await reloadNotif.click();
  await notif.getByText('Notification "Hook One" was deleted.').waitFor();
  await notif.getByText('No notifications are configured.').waitFor();
  assert.equal(writeCount('DELETE /api/v1/notifications/'), 1);

  step('#53 a renamed create cannot be duplicated after Reload');
  await notif.getByLabel('Add notification').selectOption('webhook');
  await checkRenamedCreate(notif, reloadNotif, 'POST notification', api.notifications);

  // ===== #54: failed tag/delivery reads are errors, not empty states =====
  step('#54 independent TV-tag and delivery failures with retries');
  sticky.set('GET tags:tv', { status: 503, code: 'storage_unavailable', message: 'Tag storage unavailable.' });
  sticky.set('GET deliveries', { status: 503, code: 'storage_unavailable', message: 'Delivery journal unavailable.' });
  await page.reload();
  await notif.getByText('Recent deliveries could not be loaded: Delivery journal unavailable.').waitFor();
  assert.equal(await notif.getByText('No deliveries yet.').count(), 0);
  const retryDeliveries = notif.getByRole('button', { name: 'Retry recent deliveries', exact: true });
  sticky.delete('GET deliveries');
  fault('GET deliveries', { body: { items: [api.deliveries[0], { ...api.deliveries[0], id: 2, attempts: 'invalid' }] } });
  await retryDeliveries.click();
  await notif.getByText('Recent deliveries could not be loaded: invalid API response.').waitFor();
  assert.equal(await notif.getByText('No deliveries yet.').count(), 0);
  assert.equal(await notif.getByText('grab (tv): delivered, 1 attempt').count(), 0, 'a malformed row invalidates the whole read');
  await retryDeliveries.click();
  await notif.getByText('grab (tv): delivered, 1 attempt').waitFor();
  assert.equal(await notif.getByText('Recent deliveries could not be loaded', { exact: false }).count(), 0);

  await notif.getByLabel('Add notification').selectOption('webhook');
  await notif.getByLabel('Name', { exact: true }).fill('Tagged hook');
  await notif.getByLabel('URL *').fill('https://hook.example.invalid/tagged');
  await notif.getByRole('checkbox', { name: 'Movies', exact: true }).check();
  const tvTags = notif.getByRole('group', { name: 'TV tags', exact: true }), movieTags = notif.getByRole('group', { name: 'Movies tags', exact: true });
  await tvTags.getByText('TV tags could not be loaded: Tag storage unavailable.').waitFor();
  assert.equal(await tvTags.getByText('No TV tags exist.').count(), 0);
  await movieTags.getByRole('checkbox', { name: 'uhd-movies', exact: true }).check(); // the movie catalog loaded independently
  sticky.delete('GET tags:tv');
  await tvTags.getByRole('button', { name: 'Retry TV tags', exact: true }).click();
  await tvTags.getByRole('checkbox', { name: 'kids-tv', exact: true }).check();
  assert.equal(await movieTags.getByRole('checkbox', { name: 'uhd-movies', exact: true }).isChecked(), true, 'retry must not reset other sections');
  assert.equal(await notif.getByLabel('Name', { exact: true }).inputValue(), 'Tagged hook', 'retry must keep the unsaved draft');

  step('#54 a failed refresh keeps earlier data marked stale; invalid payloads are failures');
  fault('GET tags:movies', { body: { unexpected: true } });
  fault('GET deliveries', { status: 500, code: 'storage_error', message: 'Delivery read failed.' });
  await notifSave.click(); // a successful save reloads every section
  await notif.getByText('Notification "Tagged hook" saved.').waitFor();
  await notif.getByText('Recent deliveries could not be loaded: Delivery read failed. Showing deliveries loaded earlier.').waitFor();
  await notif.getByText('grab (tv): delivered, 1 attempt').waitFor();
  fault('GET deliveries', { body: { items: [null] } });
  await retryDeliveries.click();
  await notif.getByText('Recent deliveries could not be loaded: invalid API response. Showing deliveries loaded earlier.').waitFor();
  await notif.getByText('grab (tv): delivered, 1 attempt').waitFor();
  fault('GET deliveries', { body: { items: [] } });
  await retryDeliveries.click();
  await notif.getByText('No deliveries yet.').waitFor();
  assert.equal(await retryDeliveries.count(), 0, 'a genuine empty response clears the error');
  const saved = api.notifications.find((n) => n.name === 'Tagged hook');
  assert.deepEqual([saved.tv.tag_ids, saved.movies.tag_ids], [[1], [2]]);
  await notif.getByRole('button', { name: 'Edit Tagged hook', exact: true }).click();
  await movieTags.getByText('Movie tags could not be loaded: invalid API response. Showing the tags loaded earlier.').waitFor();
  assert.equal(await movieTags.getByRole('checkbox', { name: 'uhd-movies', exact: true }).isChecked(), true);
  await movieTags.getByRole('button', { name: 'Retry movie tags', exact: true }).click();
  await movieTags.getByText('Movie tags could not be loaded', { exact: false }).waitFor({ state: 'detached' });
  await notif.getByRole('button', { name: 'Cancel', exact: true }).click();

  step('#54 a catalog that never loaded keeps saved tag IDs and says so');
  sticky.set('GET tags:movies', { kind: 'lose' });
  await page.reload();
  await notif.getByRole('button', { name: 'Edit Tagged hook', exact: true }).click();
  await movieTags.getByText('1 selected tag is kept unchanged.').waitFor();
  assert.equal(await movieTags.getByText('No Movies tags exist.').count(), 0);
  sticky.delete('GET tags:movies');
  await notif.getByRole('button', { name: 'Cancel', exact: true }).click();

  step('#74 Collections offers every root after a short first lookup page');
  shortRootPage('movies');
  await go('Collections');
  const collections = page.getByRole('region', { name: 'Collections', exact: true });
  await collections.getByRole('button', { name: 'Details for Example saga' }).click();
  await checkRootOptions(collections, 'movies');

  // ===== #72: Import lists lock writes after ambiguous outcomes and reconcile explicitly =====
  api.lists[0].tag_ids = [2, 77];
  sticky.set('GET tags:movies', { status: 503, message: 'List tags unavailable.' });
  shortRootPage('tv');
  await go('Import lists');
  const lists = page.getByRole('region', { name: 'Import lists', exact: true });
  const listUnknown = lists.getByText('Write outcome unknown. Reload before another write.');
  const reloadLists = lists.getByRole('button', { name: 'Reload import lists', exact: true });
  const listSave = lists.getByRole('button', { name: 'Save', exact: true });
  const listName = lists.getByLabel('Name', { exact: true });
  const tvItem = lists.locator('li:has(span[aria-label="Media type TV"])');

  step('#72 retrying import-list tags resolves known selections and keeps missing IDs and draft edits');
  await lists.getByRole('button', { name: 'Edit Shared feed', exact: true }).click();
  const listTags = lists.getByRole('group', { name: 'Tags', exact: true });
  await listTags.getByRole('alert').getByText('Movie tags could not be loaded: List tags unavailable.', { exact: true }).waitFor();
  assert.equal(await listTags.getByText(/No Movies tags exist/i).count(), 0);
  await listTags.getByText('2 selected tags are kept unchanged. IDs: 2, 77.', { exact: true }).waitFor();
  await listName.fill('Unsaved edit');
  sticky.delete('GET tags:movies');
  await listTags.getByRole('button', { name: 'Retry movie tags', exact: true }).click();
  await listTags.getByText('1 selected tag is kept unchanged. IDs: 77.', { exact: true }).waitFor();
  assert.equal(await listTags.getByRole('checkbox', { name: 'uhd-movies', exact: true }).isChecked(), true);
  assert.equal(await listTags.getByRole('alert').count(), 0);
  assert.equal(await listName.inputValue(), 'Unsaved edit');
  await lists.getByRole('button', { name: 'Cancel', exact: true }).click();

  step('#72 a definite rejection stays recoverable without a lock');
  await lists.getByRole('button', { name: 'Add list', exact: true }).click();
  await checkRootOptions(lists, 'tv');
  await listName.fill('Shared feed'); // the same name already exists for movies only
  await lists.getByLabel('Enable automatic add').uncheck();
  await lists.getByLabel('URL *').fill('https://feeds.example.invalid/tv.xml');
  fault('POST list', { status: 409, code: 'import_list_name_conflict', message: 'Injected name conflict.' });
  await listSave.click();
  await lists.getByText('Injected name conflict.').waitFor();
  assert.equal(await listUnknown.count(), 0);
  assert.equal(await listSave.isEnabled(), true);

  step('#72 a lost create that never committed: readback is domain-scoped and keeps the draft');
  fault('POST list', { kind: 'lose-before-commit' });
  await listSave.click();
  await listUnknown.waitFor();
  assert.equal(await listSave.isDisabled(), true);
  await lists.getByRole('form', { name: 'Add RSS list' }).evaluate((form) => form.requestSubmit());
  await settle();
  assert.equal(writeCount('POST /api/v1/importlist'), 2, 'the save handler must refuse while the outcome is unknown');
  await reloadLists.click();
  await lists.getByText('No saved TV import list is named "Shared feed". Your draft is kept', { exact: false }).waitFor();
  assert.equal(await listName.inputValue(), 'Shared feed');
  assert.equal(await listSave.isEnabled(), true);

  step('#72 a committed create with a lost response survives navigation and failed readback');
  fault('POST list', { kind: 'lose-after-commit' });
  await listSave.click();
  await listUnknown.waitFor();
  await go('Library');
  await go('Import lists');
  await listUnknown.waitFor();
  assert.equal(await listSave.isDisabled(), true);
  await rejectMalformedReadback(lists, reloadLists, 'GET lists', api.lists);
  fault('GET lists', { body: { items: [{ ...api.lists[0], media_type: 'invalid' }] } });
  await reloadLists.click();
  await lists.getByText(/Saved import lists could not be read: invalid API response/).waitFor();
  const heldLists = deferred();
  fault('GET lists', { hold: heldLists.promise, status: 503, code: 'storage_unavailable', message: 'List store unavailable.' });
  await Promise.all([page.waitForRequest('**/api/v1/importlist'), reloadLists.click()]);
  assert.equal(await reloadLists.isDisabled(), true, 'a second reload cannot overlap readback');
  heldLists.release();
  await lists.getByText('List store unavailable.').waitFor();
  await listUnknown.waitFor();
  assert.equal(await listName.inputValue(), 'Shared feed');
  await reloadWhileStalled(reloadLists, lists.getByText('Import list "Shared feed" exists for TV.'),
    listSave, [['GET runs', 'importlist/*/runs*']]);
  await lists.getByRole('button', { name: 'Cancel', exact: true }).click();
  assert.equal(await tvItem.getByRole('button', { name: 'Edit Shared feed' }).isEnabled(), true);
  assert.equal(await tvItem.count(), 1);
  assert.equal(api.lists.length, 2);
  assert.equal(writeCount('POST /api/v1/importlist'), 3);

  step('#72 a lost duplicate-name rejection keeps the list draft and bearer token');
  await lists.getByRole('button', { name: 'Add list', exact: true }).click();
  await lists.getByLabel('Enable automatic add').uncheck();
  await checkDuplicateDraft(lists, reloadLists, 'POST list', 'SHARED FEED', 'Bearer token');
  assert.equal(writeCount('POST /api/v1/importlist'), 4, 'no automatic duplicate retry');

  step('#72 a lost conflict against an unseen TV list ID cannot discard the token');
  await lists.getByRole('button', { name: 'Add list', exact: true }).click();
  await lists.getByLabel('Enable automatic add').uncheck();
  await checkDuplicateDraft(lists, reloadLists, 'POST list', 'SHARED FEED', 'Bearer token', api.lists.find(l => l.media_type === 'tv'));
  assert.equal(writeCount('POST /api/v1/importlist'), 5);

  for (const [revision, kind] of [[2, 'commit-then-502'], [3, 'lose-after-commit']]) {
    step(`#72 a committed update (${kind}) preserves the unconfirmed draft without a second PUT`);
    await tvItem.getByRole('button', { name: 'Edit Shared feed', exact: true }).click();
    const url = `https://feeds.example.invalid/tv-v${revision}.xml`;
    await lists.getByLabel('URL *').fill(url);
    fault('PUT list', { kind });
    await listSave.click();
    await listUnknown.waitFor();
    assert.equal(await listSave.isDisabled(), true);
    await reloadLists.click();
    await lists.getByText('Import list "Shared feed" has a newer saved revision.').waitFor();
    assert.equal(await listSave.isDisabled(), true, 'a newer revision does not identify its writer');
    assert.equal(await lists.getByLabel('URL *').inputValue(), url);
    await lists.getByRole('button', { name: 'Cancel', exact: true }).click();
    assert.equal(writeCount('PUT /api/v1/importlist/'), revision - 1);
    await tvItem.getByRole('button', { name: 'Edit Shared feed', exact: true }).click();
    assert.equal(await lists.getByLabel('URL *').inputValue(), url, 'reopening shows the committed update');
    await lists.getByRole('button', { name: 'Cancel', exact: true }).click();
  }

  for (const lost of [true, false]) {
    step(`#72 ${lost ? 'lost' : 'returned'} revision conflict keeps the token and protects the other writer`);
    await checkRevisionConflict(lists, tvItem.getByRole('button', { name: 'Edit Shared feed' }),
      reloadLists, 'PUT list', api.lists.find(l => l.media_type === 'tv'), 'Bearer token', lost);
  }

  step('#72 an uncertain delete locks list actions until readback');
  fault('DELETE list', { kind: 'lose-after-commit' });
  await tvItem.getByRole('button', { name: 'Delete Shared feed', exact: true }).click();
  await listUnknown.waitFor();
  assert.equal(await lists.getByRole('button', { name: 'Sync all', exact: true }).isDisabled(), true);
  const deleteButtons = await lists.getByRole('button', { name: 'Delete Shared feed', exact: true }).all();
  assert.equal(deleteButtons.length, 2, 'TV and movie lists share the name');
  for (const button of deleteButtons) assert.equal(await button.isDisabled(), true, 'every list write is locked');
  assert.equal(await lists.getByRole('button', { name: 'Add list', exact: true }).isDisabled(), true);
  await reloadLists.click();
  await lists.getByText('Import list "Shared feed" was deleted.').waitFor();
  assert.equal(await tvItem.count(), 0);
  assert.deepEqual(api.lists.map((l) => [l.media_type, l.revision]), [['movies', 1]], 'the movie list is untouched');

  step('#72 sync completion during a rejected save refreshes the summary after settlement');
  const syncGate = deferred(), saveGate = deferred();
  fault('POST sync', { hold: syncGate.promise });
  await Promise.all([page.waitForRequest('**/api/v1/importlist/*/sync'), lists.getByRole('button', { name: 'Sync now Shared feed' }).click()]);
  await lists.getByRole('button', { name: 'Edit Shared feed' }).click();
  fault('PUT list', { hold: saveGate.promise, status: 422, message: 'Rejected during sync.' });
  await Promise.all([page.waitForRequest(r => r.method() === 'PUT'), listSave.click()]);
  const syncDone = page.waitForResponse('**/api/v1/importlist/*/sync');
  syncGate.release();
  await syncDone;
  await settle();
  const summary = page.waitForResponse('**/api/v1/importlist');
  saveGate.release();
  await lists.getByText('Rejected during sync.').waitFor();
  await summary;
  await lists.getByRole('button', { name: 'Cancel', exact: true }).click();
  await lists.getByText(/Last sync .* succeeded/).waitFor();

  step('#72 failed exclusion filters do not display stale totals or false empty states');
  const exclusions = lists.getByRole('region', { name: 'Import list exclusions' });
  const filter = exclusions.getByLabel('Exclusion media type filter');
  fault('GET exclusions', { body: { items: [{ id: 1, media_type: 'movies', title: 'Movie', external_id: 9, year: null }], total: 1, offset: 0 } });
  await filter.selectOption('movies');
  await exclusions.getByText('Page 1 of 1 (1 exclusion)').waitFor();
  fault('GET exclusions', { status: 503, message: 'Exclusions unavailable.' });
  await filter.selectOption('tv');
  await exclusions.getByText('Exclusions unavailable.').waitFor();
  assert.equal(await exclusions.getByText(/No exclusions\.|Page 1 of/).count(), 0);
  await exclusions.getByRole('button', { name: 'Retry loading exclusions' }).click();
  await exclusions.getByText('No exclusions.').waitFor();
  assert.equal(await filter.inputValue(), 'tv');

  step('#72 a renamed list cannot be duplicated after Reload');
  await lists.getByRole('button', { name: 'Add list', exact: true }).click();
  await lists.getByLabel('Enable automatic add').uncheck();
  await checkRenamedCreate(lists, reloadLists, 'POST list', api.lists);

  // ===== #74: root folders are paginated through the backend page contract =====
  await go('Import existing');
  const importer = page.getByRole('region', { name: 'Import existing library' });
  const rootList = importer.getByRole('list', { name: 'Root folders' });
  const rootItems = rootList.getByRole('listitem');
  const pager = importer.getByRole('navigation', { name: 'Root folder pages' });
  const domainNav = importer.getByRole('navigation', { name: 'Import domain' });
  const next = pager.getByRole('button', { name: 'Next root folders' }), previous = pager.getByRole('button', { name: 'Previous root folders' });
  const activeText = () => page.evaluate(() => document.activeElement?.textContent ?? '');

  step('#74 51+ roots: every page is reachable by keyboard');
  await importer.getByText('Page 1 of 2 (65 root folders)').waitFor();
  assert.equal(await rootItems.count(), 50);
  assert.equal(await importer.getByText('/library/tv-51').count(), 0);
  assert.equal(await previous.isDisabled(), true);
  await next.focus();
  await page.keyboard.press('Enter');
  await importer.getByText('Page 2 of 2 (65 root folders)').waitFor();
  await importer.getByText('/library/tv-65').waitFor();
  assert.equal(await rootItems.count(), 15);
  await page.waitForFunction(() => document.activeElement?.textContent === 'Previous root folders');
  await page.keyboard.press('Enter');
  await importer.getByText('Page 1 of 2 (65 root folders)').waitFor();
  await page.waitForFunction(() => document.activeElement?.textContent === 'Next root folders');
  assert.equal(await activeText(), 'Next root folders');

  step('#74 exactly 50 roots need no pager');
  await domainNav.getByRole('button', { name: 'Movies', exact: true }).click();
  await importer.getByText('/library/movie-50').waitFor();
  assert.equal(await rootItems.count(), 50);
  assert.equal(await pager.count(), 0);

  step('#74 a delayed TV page cannot overwrite the movie list');
  const heldTvPage = deferred();
  fault('GET roots:tv', { hold: heldTvPage.promise });
  await domainNav.getByRole('button', { name: 'TV', exact: true }).click();
  await domainNav.getByRole('button', { name: 'Movies', exact: true }).click();
  await importer.getByText('/library/movie-01').waitFor();
  heldTvPage.release();
  await settle();
  assert.equal(await importer.getByText('/library/tv-01').count(), 0);
  assert.equal(await importer.getByText('/library/movie-01').count(), 1);

  step('#74 51 movie roots: the 51st is reachable in the movie domain too');
  api.roots.movies = Array.from({ length: 51 }, (_, i) => movieRoot(i + 1));
  await domainNav.getByRole('button', { name: 'TV', exact: true }).click();
  await importer.getByText('Page 1 of 2 (65 root folders)').waitFor();
  await domainNav.getByRole('button', { name: 'Movies', exact: true }).click();
  await importer.getByText('Page 1 of 2 (51 root folders)').waitFor();
  await next.click();
  await importer.getByText('Page 2 of 2 (51 root folders)').waitFor();
  assert.equal(await rootItems.count(), 1);
  await rootItems.filter({ hasText: '/library/movie-51' }).waitFor();

  step('#74 zero roots show the empty state');
  api.roots.movies = [];
  await domainNav.getByRole('button', { name: 'TV', exact: true }).click();
  await importer.getByText('Page 1 of 2 (65 root folders)').waitFor();
  await domainNav.getByRole('button', { name: 'Movies', exact: true }).click();
  await importer.getByText('No root folders registered for movies yet. Add one below.').waitFor();
  assert.equal(await pager.count(), 0);

  // ===== #73: root creation blocks domain switches and always settles =====
  const rootInput = importer.getByLabel('Add a root folder');
  const checking = importer.getByRole('button', { name: 'Checking folder…' });
  const addRoot = importer.getByRole('button', { name: 'Add root folder', exact: true });

  step('#73 delayed failure: the domain switch is blocked, then the control is released');
  const heldMovieRoot = deferred();
  fault('POST roots:movies', { hold: heldMovieRoot.promise, status: 422, code: 'root_unavailable_or_not_writable', message: 'That path could not be confirmed as an accessible, writable directory.' });
  await rootInput.fill('/library/new-movies');
  await addRoot.click();
  await checking.waitFor();
  assert.equal(await domainNav.getByRole('button', { name: 'TV', exact: true }).isDisabled(), true);
  await domainNav.getByRole('button', { name: 'TV', exact: true }).click({ force: true });
  assert.equal(await domainNav.getByRole('button', { name: 'Movies', exact: true }).getAttribute('aria-pressed'), 'true');
  heldMovieRoot.release();
  await importer.getByText('That path could not be confirmed as an accessible, writable directory.').waitFor();
  assert.equal(await addRoot.isEnabled(), true);
  assert.equal(await domainNav.getByRole('button', { name: 'TV', exact: true }).isEnabled(), true);
  assert.equal(writeCount('POST /api/v1/movies/root-folders'), 1);

  step('#73/#74 delayed success while page 1 is full: the new root is reachable and selectable');
  await domainNav.getByRole('button', { name: 'TV', exact: true }).click();
  await importer.getByText('Page 1 of 2 (65 root folders)').waitFor();
  const heldTvRoot = deferred();
  fault('POST roots:tv', { hold: heldTvRoot.promise });
  await rootInput.fill('/library/tv-66');
  await addRoot.click();
  await checking.waitFor();
  assert.equal(await domainNav.getByRole('button', { name: 'Movies', exact: true }).isDisabled(), true);
  heldTvRoot.release();
  await importer.getByText('Added root folder /library/tv-66.').waitFor();
  await importer.getByText('Page 2 of 2 (66 root folders)').waitFor();
  assert.equal(await addRoot.isEnabled(), true);
  assert.equal(writeCount('POST /api/v1/tv/root-folders'), 1, 'exactly one root write');
  assert.equal(writeCount('POST /api/v1/movies/root-folders'), 1, 'no write leaked into the other domain');
  step('#284 resubmitting a saved path clears the earlier success notice');
  fault('POST roots:tv', { status: 409, code: 'root_exists', message: 'This path is already registered as a root folder.' });
  await rootInput.fill('/library/tv-66');
  await addRoot.click();
  await importer.getByText('This path is already registered as a root folder.').waitFor();
  assert.equal(await importer.getByText('Added root folder').count(), 0);
  step('#74 a busy page observation keeps the usable root returned by Add selectable');
  const direct = importer.getByRole('button', { name: 'Select /library/tv-66', exact: true });
  assert.equal(await direct.count(), 0, 'no duplicate action when the page has usable folders');
  await previous.click();
  await importer.getByText('Page 1 of 2 (66 root folders)').waitFor();
  const busyPage = api.roots.tv.slice(50);
  busyPage[busyPage.length - 1] = { ...busyPage.at(-1), observation: 'busy', unmapped_folders: null };
  fault('GET roots:tv', { body: { items: busyPage, total: 66, offset: 50, limit: 50 } });
  await next.click();
  await importer.getByText('Page 2 of 2 (66 root folders)').waitFor();
  assert.equal(await rootItems.filter({ hasText: '/library/tv-66' }).getByRole('button').isDisabled(), true);
  assert.equal(await direct.isEnabled(), true);
  await previous.click();
  await importer.getByText('Page 1 of 2 (66 root folders)').waitFor();
  await next.click();
  await importer.getByText('Page 2 of 2 (66 root folders)').waitFor();
  assert.equal(await direct.count(), 0);
  await rootItems.filter({ hasText: '/library/tv-66' }).getByRole('button').click();
  await importer.getByRole('heading', { name: '/library/tv-66' }).waitFor();

  step('#74 a failed page retries the requested page; an emptied last page clamps');
  await domainNav.getByRole('button', { name: 'Movies', exact: true }).click();
  await domainNav.getByRole('button', { name: 'TV', exact: true }).click();
  await importer.getByText('Page 1 of 2 (66 root folders)').waitFor();
  fault('GET roots:tv', { status: 503, code: 'root_library_limit', message: 'Root listing unavailable.' });
  const retryRoots = importer.getByRole('button', { name: 'Retry loading root folders' });
  await next.press('Enter');
  await importer.getByText('Root listing unavailable.').waitFor();
  await focused(retryRoots);
  await page.keyboard.press('Enter');
  await importer.getByText('Page 2 of 2 (66 root folders)').waitFor();
  await focused(previous);
  await previous.click();
  await importer.getByText('Page 1 of 2 (66 root folders)').waitFor();
  api.roots.tv = api.roots.tv.slice(0, 50); // roots removed elsewhere: page 2 no longer exists
  await next.press('Enter');
  await pager.waitFor({ state: 'detached' });
  await importer.getByText('/library/tv-50').waitFor();
  await focused(rootList);
  assert.equal(await rootItems.count(), 50);
  assert.equal(await importer.getByRole('alert').count(), 0);

  step('#74 an inconsistent last page stops after one correction and focuses Retry');
  api.roots.tv = Array.from({ length: 101 }, (_, i) => tvRoot(i + 1));
  await domainNav.getByRole('button', { name: 'Movies', exact: true }).click();
  await domainNav.getByRole('button', { name: 'TV', exact: true }).click();
  await importer.getByText('Page 1 of 3 (101 root folders)').waitFor();
  await next.press('Enter');
  await importer.getByText('Page 2 of 3 (101 root folders)').waitFor();
  await focused(next);
  const tvReads = () => reads.filter((p) => p === '/api/v1/tv/root-folders').length;
  const beforeCorrection = tvReads();
  // The first empty page can be explained by removals. The corrected page cannot.
  for (const offset of [100, 50]) fault('GET roots:tv', { body: { items: [], total: 51, limit: 50, offset } });
  await page.keyboard.press('Enter');
  await importer.getByRole('alert').filter({ hasText: 'invalid API response.' }).waitFor();
  await focused(retryRoots);
  assert.equal(tvReads() - beforeCorrection, 2, 'only one correction is allowed');

  step('Import root offline save unlocks only after an explicit complete read');
  const useMovies = domainNav.getByRole('button', { name: 'Movies', exact: true });
  const useTv = domainNav.getByRole('button', { name: 'TV', exact: true });
  const checkRoots = importer.getByRole('button', { name: 'Check saved roots', exact: true });
  await useMovies.click();
  await importer.getByText('No root folders registered for movies yet. Add one below.').waitFor();
  await rootInput.fill('/library/offline');
  fault('POST roots:movies', { kind: 'lose-before-commit' });
  await addRoot.click();
  await importer.getByRole('alert').waitFor();
  assert.ok(await addRoot.isDisabled(), 'A lost acknowledgement cannot authorize another root write');
  await addRoot.evaluate(button => button.form.requestSubmit());
  await settle();
  assert.equal(writeCount('POST /api/v1/movies/root-folders'), 2);
  assert.ok(await useTv.isDisabled());
  await checkRoots.click();
  await importer.getByText('No matching saved root. Review the path before saving again.').waitFor();
  assert.ok(await addRoot.isEnabled());
  assert.equal(await rootInput.inputValue(), '/library/offline');

  step('A lost root reply remains locked across navigation and an inconsistent exact-path read');
  await useTv.click();
  await importer.getByText('Page 1 of 3 (101 root folders)').waitFor();
  fault('POST roots:tv', { kind: 'commit-then-502' });
  await rootInput.fill('/library/tv-102');
  await addRoot.click();
  await checkRoots.waitFor();
  await go('Settings');
  await go('Import existing');
  assert.ok(await useMovies.isDisabled());
  assert.ok(await rootItems.first().getByRole('button').isDisabled());
  assert.ok(await next.isDisabled());
  // The list can change between pages. Only a consistent exact-path answer settles this write.
  fault('GET roots:tv', { body: { items: [], total: 1, offset: 0, limit: 50 } });
  await checkRoots.click();
  await importer.getByText('Incomplete root lookup. Check again before saving.').waitFor();
  assert.ok(await addRoot.isDisabled());
  await checkRoots.click();
  await importer.getByText('Matching root folder found at /library/tv-102.').waitFor();
  assert.equal(writeCount('POST /api/v1/tv/root-folders'), 3, 'tv-66, its rejected duplicate (#284) and tv-102');
  await rootItems.filter({ hasText: '/library/tv-102' }).getByRole('button').click();
  await importer.getByRole('heading', { name: '/library/tv-102' }).waitFor();

  step('A root link rejects the other library even with the same numeric ID');
  const beforeRootLink = writes.length;
  fault('GET movie root', { body: tvRoot(101) });
  await page.goto(`${origin}/#/add/import/movies/101`);
  await importer.getByText('The server did not return the requested root folder.').waitFor();
  assert.equal(await importer.getByText('/library/tv-101').count(), 0);
  await importer.getByRole('button', { name: 'Retry loading root folder', exact: true }).click();
  await importer.getByRole('heading', { name: '/library/movie-01' }).waitFor();
  await go('Settings');
  await go('Import existing');
  await importer.getByRole('heading', { name: '/library/movie-01' }).waitFor();
  assert.equal(new URL(page.url()).hash, '#/add/import/movies/101');
  assert.equal(writes.length, beforeRootLink, 'Opening a root never starts an import');

  step('Phone Workspace starts collapsed and closes after following a link');
  await page.setViewportSize({ width: 390, height: 844 });
  const closedWorkspace = page.locator('details:not([open]) > summary').filter({ hasText: /^\s*Workspace\s*$/ });
  await closedWorkspace.waitFor();
  assert.equal(await workspaceLink(page, 'Settings').isVisible(), false);
  const beforeNavigation = writes.length;
  await go('Settings');
  await page.getByRole('navigation', { name: 'Settings sections', exact: true }).waitFor();
  await closedWorkspace.waitFor();
  await focused(mainHeading);
  assert.equal(writes.length, beforeNavigation, 'Navigating must never submit a form');

  step('An immediate link activation still closes the mobile Workspace');
  // The native disclosure opens synchronously, but its toggle event is queued.
  // Exercise both activations in one task to reproduce the keyboard race reliably.
  await closedWorkspace.evaluate(summary => {
    summary.click();
    summary.closest('details').querySelector('a[href="#/movies"]').click();
  });
  await page.getByRole('heading', { name: 'Movies', level: 1, exact: true }).waitFor();
  await focused(mainHeading);
  await closedWorkspace.waitFor({ timeout: 3000 });
  assert.equal(writes.length, beforeNavigation, 'A quick keyboard transition must not submit a form');

  step('#287 only an answered catalogue search says that nothing matched');
  await page.goto(`${origin}/#/add/movies`);
  // The hidden import panel may also have empty folder lookups. Check only Add.
  const noMatches = page.getByText('No matches. Try a different title or catalogue ID.', { exact: true });
  const search = page.getByRole('button', { name: 'Search', exact: true });
  await page.getByRole('textbox', { name: 'Search catalogue' }).fill('imdb:tt0');
  fault('GET lookup', { status: 400, code: 'invalid_metadata_input', message: 'Use a title or a valid scoped catalog identifier' });
  await search.click();
  await page.getByText('Use a title or a valid scoped catalog identifier').waitFor();
  await page.waitForFunction(() => !document.body.innerText.includes('Searching catalogue'));
  assert.equal(await noMatches.count(), 0, 'a failed search did not answer');
  fault('GET lookup', { body: { items: [] } });
  await search.click();
  await page.getByText('Invalid catalogue response.').waitFor();
  await search.click();
  await noMatches.waitFor();

  const unexpectedWrites = unknown.filter((u) => !u.startsWith('GET '));
  assert.deepEqual(unexpectedWrites, [], 'no unmocked writes');
  assert.deepEqual(pageErrors, [], 'no page errors');
  console.log('UX recovery browser regression passed: Connect and Import lists ambiguous-write locks and readback (#53, #72), tag/delivery read failures (#54), root creation and paging (#73, #74).');
} finally {
  await browser?.close();
  vite.kill('SIGTERM');
}
