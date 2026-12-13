// Self-contained browser regression: starts its own loopback Vite server and answers every
// /api request from an in-process stateful mock, so it needs no backend fixture.
// Covers ambiguous-write locking and explicit readback in Connect (#53) and Import lists (#72),
// failed tag/delivery reads in Connect (#54), and root-folder creation and paging in the
// existing-library importer (#73, #74).
// Evidence limit: transport faults (lost responses, 5xx after commit, held requests) are injected
// at the browser network boundary against a mock; they exercise the real rendered components,
// not real server commits or filesystem checks.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import { launchChromium } from './playwright.mjs';

const frontendDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const VITE_START_MS = 30_000;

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
};
const writes = [], unknown = [], reads = [];
const queued = new Map(), sticky = new Map();
const fault = (key, behaviour) => { if (!queued.has(key)) queued.set(key, []); queued.get(key).push(behaviour); };
const takeFault = (key) => sticky.get(key) ?? queued.get(key)?.shift();
const writeCount = (prefix) => writes.filter((w) => w.startsWith(prefix)).length;

const NOTIF_SCHEMA = { items: [{ implementation: 'webhook', label: 'Webhook', description: 'HTTP webhook', kind: 'structured', domains: ['tv', 'movies'],
  fields: [{ name: 'url', label: 'URL', kind: 'url', required: true, secret: false, help: '', default: null, options: [], min: null, max: null, max_length: 2048 }] }] };
const LIST_SCHEMA = { items: [{ implementation: 'rss', label: 'RSS list', description: 'Generic RSS list', domains: ['tv', 'movies'], default_interval_minutes: 360, min_interval_minutes: 60,
  fields: [{ name: 'url', label: 'URL', kind: 'url', required: true, secret: false, help: '', default: null, options: [], min: null, max: null, max_length: 2048 }] }] };

const json = (route, body, status = 200) => route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });
async function serveRead(route, key, produce) {
  const f = takeFault(key);
  if (f?.hold) await f.hold;
  if (f?.kind === 'lose') return route.abort('failed');
  if (f?.kind === 'invalid') return json(route, { unexpected: true });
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
  if (p === '/api/v1/importlist/exclusions') return json(route, { items: [], total: 0, limit: Number(url.searchParams.get('limit') ?? 50), offset: 0 });
  if (/^\/api\/v1\/importlist\/[0-9a-f-]{36}\/runs$/.test(p)) return json(route, { items: [] });
  if ((match = p.match(/^\/api\/v1\/importlist\/([0-9a-f-]{36})$/))) {
    if (m === 'PUT') return serveWrite(route, 'PUT list', () => updateList(match[1], req.postDataJSON()));
    if (m === 'DELETE') return serveWrite(route, 'DELETE list', () => remove(api.lists, match[1]));
  }
  if (/^\/api\/v1\/(tv|movies)\/quality-profiles$/.test(p)) return json(route, { items: [], total: 0, limit: 50, offset: 0 });
  if ((match = p.match(/^\/api\/v1\/(tv|movies)\/root-folders$/))) {
    const domain = match[1], list = api.roots[domain];
    if (m === 'GET') {
      const limit = Number(url.searchParams.get('limit')), offset = Number(url.searchParams.get('offset'));
      assert.ok(limit >= 1 && limit <= 100, `root page limit ${limit} outside the backend contract`);
      return serveRead(route, `GET roots:${domain}`, () => ({ items: list.slice(offset, offset + limit), total: list.length, limit, offset }));
    }
    if (m === 'POST') {
      return serveWrite(route, `POST roots:${domain}`, () => {
        const body = req.postDataJSON(), id = Math.max(0, ...list.map((r) => r.id)) + 1, root = rootFolder(id, domain, body.path);
        list.push(root);
        return { status: 201, body: root };
      });
    }
  }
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
  page.on('dialog', (d) => d.accept());
  const pageErrors = [];
  page.on('pageerror', (e) => pageErrors.push(e.message));
  await page.route((u) => new URL(u).pathname.startsWith('/api/'), handle);
  const nav = page.getByRole('navigation', { name: 'Workspace' });
  const go = (label) => nav.getByRole('button', { name: label, exact: true }).click();
  const settle = () => page.waitForTimeout(250); // only used to prove that no request follows

  // ===== #53: Connect locks writes after ambiguous outcomes and reconciles explicitly =====
  await page.goto(`${origin}/#/settings/connect`);
  const notif = page.getByRole('region', { name: 'Notifications', exact: true });
  const unknownOutcome = notif.getByText('Write outcome unknown. Reload before another write.');
  const reloadNotif = notif.getByRole('button', { name: 'Reload notifications', exact: true });
  const notifSave = notif.getByRole('button', { name: 'Save', exact: true });
  await notif.getByText('grab (tv): delivered, 1 attempt').waitFor();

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
  await page.getByRole('region', { name: 'Tags settings', exact: true }).getByText('Tags reloaded.', { exact: false }).waitFor();
  await go('Connect');
  await page.waitForFunction((n) => performance.getEntriesByType('resource').filter((e) => new URL(e.name).pathname === '/api/v1/tv/tags').length > n, tagReadsBefore);
  assert.ok(reads.filter((r) => r === '/api/v1/tv/tags').length > tagReadsBefore, 'the catalog change must reload tags');
  await unknownOutcome.waitFor();
  assert.equal(await notifSave.isDisabled(), true);
  assert.equal(await notif.getByLabel('Name', { exact: true }).inputValue(), 'Hook One');

  step('#53 failed readback keeps the lock and the draft');
  fault('GET notifications', { status: 503, code: 'storage_unavailable', message: 'Notification store unavailable.' });
  await reloadNotif.click();
  await notif.getByText('Notification store unavailable.').waitFor();
  await unknownOutcome.waitFor();
  assert.equal(await notifSave.isDisabled(), true);
  assert.equal(await notif.getByLabel('Name', { exact: true }).inputValue(), 'Hook One');

  step('#53 successful readback finds the committed create by name');
  await reloadNotif.click();
  await notif.getByText('Notification "Hook One" was saved.', { exact: false }).waitFor();
  assert.equal(await unknownOutcome.count(), 0);
  assert.equal(await notif.getByRole('button', { name: 'Edit Hook One', exact: true }).isEnabled(), true);
  assert.equal(api.notifications.length, 1);
  assert.equal(writeCount('POST /api/v1/notifications'), 2, 'readback must not retry the write');

  step('#53 uncertain update that did not commit keeps the edits for an explicit retry');
  await notif.getByRole('button', { name: 'Edit Hook One', exact: true }).click();
  await notif.getByLabel('URL *').fill('https://hook.example.invalid/v2');
  fault('PUT notification', { kind: 'lose-before-commit' });
  await notifSave.click();
  await unknownOutcome.waitFor();
  assert.equal(await notifSave.isDisabled(), true);
  await reloadNotif.click();
  await notif.getByText('Saved notification "Hook One" is unchanged. Your edits are kept', { exact: false }).waitFor();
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
  assert.equal(await notifSave.count(), 0, 'the stale draft is closed');
  assert.equal(api.notifications[0].revision, 3);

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

  // ===== #54: failed tag/delivery reads are errors, not empty states =====
  step('#54 independent TV-tag and delivery failures with retries');
  sticky.set('GET tags:tv', { status: 503, code: 'storage_unavailable', message: 'Tag storage unavailable.' });
  sticky.set('GET deliveries', { status: 503, code: 'storage_unavailable', message: 'Delivery journal unavailable.' });
  await page.reload();
  await notif.getByText('Recent deliveries could not be loaded: Delivery journal unavailable.').waitFor();
  assert.equal(await notif.getByText('No deliveries yet.').count(), 0);
  sticky.delete('GET deliveries');
  await notif.getByRole('button', { name: 'Retry recent deliveries', exact: true }).click();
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
  fault('GET tags:movies', { kind: 'invalid' });
  fault('GET deliveries', { status: 500, code: 'storage_error', message: 'Delivery read failed.' });
  await notifSave.click(); // a successful save reloads every section
  await notif.getByText('Notification "Tagged hook" saved.').waitFor();
  await notif.getByText('Recent deliveries could not be loaded: Delivery read failed. Showing deliveries loaded earlier.').waitFor();
  await notif.getByText('grab (tv): delivered, 1 attempt').waitFor();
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

  // ===== #72: Import lists lock writes after ambiguous outcomes and reconcile explicitly =====
  await go('Import lists');
  const lists = page.getByRole('region', { name: 'Import lists', exact: true });
  const listUnknown = lists.getByText('Write outcome unknown. Reload before another write.');
  const reloadLists = lists.getByRole('button', { name: 'Reload import lists', exact: true });
  const listSave = lists.getByRole('button', { name: 'Save', exact: true });
  const listName = lists.getByLabel('Name', { exact: true });
  const tvItem = lists.locator('li:has(span[aria-label="Media type TV"])');

  step('#72 a definite rejection stays recoverable without a lock');
  await lists.getByRole('button', { name: 'Add list', exact: true }).click();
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
  fault('GET lists', { status: 503, code: 'storage_unavailable', message: 'List store unavailable.' });
  await reloadLists.click();
  await lists.getByText('List store unavailable.').waitFor();
  await listUnknown.waitFor();
  assert.equal(await listName.inputValue(), 'Shared feed');
  await reloadLists.click();
  await lists.getByText('Import list "Shared feed" was saved.', { exact: false }).waitFor();
  assert.equal(await tvItem.count(), 1);
  assert.equal(api.lists.length, 2);
  assert.equal(writeCount('POST /api/v1/importlist'), 3);

  step('#72 an uncertain update that committed closes the stale draft');
  await tvItem.getByRole('button', { name: 'Edit Shared feed', exact: true }).click();
  await lists.getByLabel('URL *').fill('https://feeds.example.invalid/tv-v2.xml');
  fault('PUT list', { kind: 'commit-then-502' });
  await listSave.click();
  await listUnknown.waitFor();
  await reloadLists.click();
  await lists.getByText('Import list "Shared feed" has a newer saved revision.', { exact: false }).waitFor();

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

  // ===== #74: root folders are paginated through the backend page contract =====
  await go('Import existing');
  const importer = page.getByRole('region', { name: 'Import existing library' });
  const rootItems = importer.getByRole('list', { name: 'Root folders' }).getByRole('listitem');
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
  fault('POST roots:movies', { hold: heldMovieRoot.promise, status: 422, code: 'root_unavailable_or_not_writable', message: 'Unwritable.' });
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
  await rootItems.filter({ hasText: '/library/tv-66' }).getByRole('button').click();
  await importer.getByRole('heading', { name: '/library/tv-66' }).waitFor();

  step('#74 a failed page retries the requested page; an emptied last page clamps');
  await domainNav.getByRole('button', { name: 'Movies', exact: true }).click();
  await domainNav.getByRole('button', { name: 'TV', exact: true }).click();
  await importer.getByText('Page 1 of 2 (66 root folders)').waitFor();
  fault('GET roots:tv', { status: 503, code: 'root_library_limit', message: 'Root listing unavailable.' });
  await next.click();
  await importer.getByText('Root listing unavailable.').waitFor();
  await importer.getByRole('button', { name: 'Retry loading root folders' }).click();
  await importer.getByText('Page 2 of 2 (66 root folders)').waitFor();
  await previous.click();
  await importer.getByText('Page 1 of 2 (66 root folders)').waitFor();
  api.roots.tv = api.roots.tv.slice(0, 50); // roots removed elsewhere: page 2 no longer exists
  await next.click();
  await pager.waitFor({ state: 'detached' });
  await importer.getByText('/library/tv-50').waitFor();
  assert.equal(await rootItems.count(), 50);
  assert.equal(await importer.getByRole('alert').count(), 0);

  const unexpectedWrites = unknown.filter((u) => !u.startsWith('GET '));
  assert.deepEqual(unexpectedWrites, [], 'no unmocked writes');
  assert.deepEqual(pageErrors, [], 'no page errors');
  console.log('UX recovery browser regression passed: Connect and Import lists ambiguous-write locks and readback (#53, #72), tag/delivery read failures (#54), root creation and paging (#73, #74).');
} finally {
  await browser?.close();
  vite.kill('SIGTERM');
}
