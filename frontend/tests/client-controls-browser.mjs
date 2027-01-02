// Fresh library_ui_fixture only. Real search, queue, import and control endpoints;
// only the fixture's loopback qBittorrent peer simulates transfer and file removal.
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { basename, isAbsolute, join } from 'node:path';
import { launchChromium } from './playwright.mjs';

const origin = process.env.UI_URL;
const { api: backend, provider_origin: peer, scratch } = JSON.parse(process.env.UI_FIXTURE_JSON);
for (const url of [origin, backend, peer]) assert.equal(new URL(url).hostname, '127.0.0.1');
assert.ok(isAbsolute(scratch) && basename(scratch).startsWith('hrrdarr-library-ui-'));
const browser = await launchChromium();
try {
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, serviceWorkers: 'block' });
  page.setDefaultTimeout(20000);
  const errors = [], requests = [];
  page.on('pageerror', error => errors.push(error.message));
  async function http(method, path, data, status = 200) {
    const url = path.startsWith('/fixture-') ? peer + path : origin + '/api/v1' + path;
    const response = await page.request.fetch(url, { method, data, timeout: 15000 });
    assert.equal(response.status(), status, `${method} ${path}: ${await response.text()}`);
    return status === 204 ? null : response.json();
  }
  const get = path => http('GET', path);
  const create = (path, data) => http('POST', path, data, 201);
  async function until(read, ready, description) {
    const deadline = Date.now() + 30000;
    while (Date.now() < deadline) {
      const result = await read();
      if (ready(result)) return result;
      await page.waitForTimeout(150);
    }
    assert.fail(description);
  }
  await http('POST', '/fixture-search', undefined, 204);
  const scope = category => ({ category, imported_category: null, recent_priority: 0, older_priority: 0, tags: [] });
  const client = await create('/providers', {
    name: 'Shared client', enabled: true, priority: 1,
    settings: { implementation: 'qbittorrent', endpoint: peer, tv: scope('tv'), movies: scope('movies') },
    credentials: { kind: 'username_password', username: 'fixture-user', password: 'fixture-good' }
  });
  const indexer = await create('/providers', {
    name: 'Control indexer', enabled: true, priority: 1,
    settings: { implementation: 'torznab', endpoint: peer + '/torznab', tv: { categories: [5030], anime_categories: [5070] }, movies: { categories: [2000] } },
    credentials: { kind: 'api_key', api_key: 'fixture-good' }
  });
  const target = media_type => ({ provider_id: client.id, media_type });
  const snapshot = domain => get(`/queue?provider_id=${client.id}&media_type=${domain}`);
  // Keep the observed command stable until the operator requests another one.
  const schedules = await get('/download-refresh/schedules');
  for (const domain of ['tv', 'movies']) {
    const existing = schedules.find(s => s.target.provider_id === client.id && s.target.media_type === domain);
    await http('PUT', '/download-refresh/schedules', { target: target(domain), provider_revision: client.revision,
      revision: existing?.revision ?? null, enabled: true, interval_seconds: 86400 });
    await create(`/${domain}/remote-path-mappings`, { host: '127.0.0.1', remote_path: '/remote', local_path: join(scratch, 'incoming') });
  }
  async function add(domain) {
    const tv = domain === 'tv';
    const profile = await create(`/${domain}/quality-profiles`, {
      name: `Control ${domain}`, items: [5, 3].map(quality_id => ({ kind: 'quality', quality_id, allowed: true, min_size: 0 })),
      policy: { upgrade_allowed: true, cutoff: { kind: 'quality', quality_id: 3 }, min_format_score: 0,
        cutoff_format_score: 0, min_upgrade_format_score: 1, language_id: tv ? null : -2, format_items: [] }
    });
    const path = join(scratch, `search-${domain}-203`);
    const settings = { monitored: true, quality_profile_id: profile.id };
    const owner = tv
      ? await create('/tv/series/lookup', { tvdb_id: 203, path, settings: { ...settings, series_type: 'standard', season_folder: false, use_scene_numbering: false } })
      : await create('/movies/lookup', { tmdb_id: 203, path, settings: { ...settings, minimum_availability: 'released' } });
    const association = tv ? { media_type: 'episode', id: (await get(`/episodes?series_id=${owner.id}`)).items[0].id }
      : { media_type: 'movie', id: owner.id };
    const search = await http('POST', '/search/commands', {
      request_id: randomUUID(), target: association, mode: 'automatic', priority: 'normal',
      indexer_id: indexer.id, indexer_revision: indexer.revision,
      client_selection: { kind: 'explicit', provider_id: client.id, provider_revision: client.revision }
    }, 202);
    const receipt = await until(() => get(`/search/commands/${search.id}`),
      row => row.selected_candidate_status === 'observed', `${domain} grab was not observed`);
    // The confirmation shows the episode's number too, so the two libraries cannot be mixed up.
    const label = tv ? `${owner.title} · S01E01` : owner.title;
    return { domain, association, label, path, receipt: receipt.selected_candidate_id, hash: (tv ? '6' : '8').repeat(40), media: tv ? 'TV' : 'Movies' };
  }
  const tv = await add('tv'), movie = await add('movies');
  assert.equal(tv.association.id, movie.association.id);
  assert.notEqual(tv.receipt, movie.receipt);
  const queue = page.getByRole('region', { name: 'Client downloads', exact: true });
  const button = (where, name) => where.getByRole('button', { name, exact: true });
  const row = item => queue.getByRole('row').filter({ has: page.locator(`a[href="#/activity/queue/receipts/${item.receipt}"]`) });
  async function refresh(item) {
    const admitted = page.waitForResponse(r => new URL(r.url()).pathname === '/api/v1/commands' && r.request().method() === 'POST');
    await button(queue, `Refresh ${item.media} downloads for ${client.name}`).click();
    const reply = await admitted;
    assert.equal(reply.status(), 202);
    const command = await reply.json();
    assert.deepEqual(command.target, target(item.domain));
    assert.equal(command.provider_revision, client.revision);
    await until(() => get('/commands/' + command.id), value => value.status === 'succeeded', 'Refresh failed');
    await button(queue, 'Reload client downloads').click();
    const observed = await snapshot(item.domain);
    assert.equal(observed.command_id, command.id);
    const owned = observed.items.find(value => value.receipt_id === item.receipt);
    if (owned) {
      assert.deepEqual(owned.association, item.association);
      assert.equal(owned.download.hash, item.hash);
      item.name = owned.download.name;
    }
    item.command = command.id;
  }
  async function confirm(item, label, accept = true) {
    let message;
    page.once('dialog', async dialog => {
      message = dialog.message();
      await (accept ? dialog.accept() : dialog.dismiss());
    });
    const trigger = button(row(item), label);
    await until(() => trigger.isEnabled(), Boolean, 'Client control stayed disabled');
    await trigger.press('Enter');
    // Names replace the internal IDs here (#326); the queue row links to the receipt that has them.
    assert.ok(!message.includes(item.receipt) && !message.includes(item.hash));
    for (const detail of [client.name, item.name, item.label]) {
      assert.ok(message.includes(detail), `Confirmation missing ${detail}`);
    }
    return message;
  }
  const bodies = (item, action) => ({
    path: `/api/v1/queue/${item.receipt}/control`,
    body: { target: target(item.domain), provider_revision: client.revision, command_id: item.command, action }
  });
  const held = Promise.withResolvers();
  await page.route('**/api/v1/queue/*/control', route => {
    const request = route.request();
    requests.push({ path: new URL(request.url()).pathname, body: request.postDataJSON() });
    if (requests.length === 1) { held.resolve(route); return; }
    return route.continue();
  });
  await page.goto(origin + '/#/activity/queue');
  await refresh(tv);
  await refresh(movie);
  await button(row(tv), 'Pause').waitFor();
  // Active transfers offer removal, but must require explicit confirmation before client I/O.
  await button(row(tv), 'Remove and delete files').click();
  await button(row(tv), 'Cancel removal').click();
  assert.deepEqual(requests, [], 'cancelling removal must preserve an active transfer');
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  // Reasoning: #907 removed the duplicate "Selected scope observations" snapshot table from ActivityPanel;
  // pause fencing is now verified directly on the single unified Queue table.
  await confirm(tv, 'Pause');
  const intercepted = await held.promise;
  await row(tv).getByText(/Sending/).waitFor();
  assert.equal(await button(row(tv), 'Pause').count(), 0, 'pending action cannot be replayed on the same row');
  assert.ok(await button(row(movie), 'Pause').isDisabled());
  const pending = await intercepted.fetch();
  assert.equal(pending.status(), 200);
  assert.deepEqual(await pending.json(), { action: 'pause', status: 'pending' });
  await intercepted.abort('failed');
  await row(tv).getByRole('alert').filter({ hasText: /may have/ }).waitFor();
  assert.deepEqual(requests, [bodies(tv, 'pause')]);
  await page.reload();
  await until(() => get('/fixture-completed'), rows => rows.some(r => r.hash === tv.hash && r.state === 'pausedDL'), 'Pause did not reach client');
  await button(queue, 'Reload client downloads').click();
  await row(tv).getByText(/Pause: confirmed/).waitFor();
  await row(tv).getByText(/Refresh downloads before another action/).waitFor();
  assert.equal(await row(tv).getByRole('button', { name: /Pause|Resume/ }).count(), 0, 'GET alone must not authorize another action');
  assert.deepEqual(requests, [bodies(tv, 'pause')]);
  await refresh(tv);
  await confirm(tv, 'Resume');
  await row(tv).getByText(/Resume: confirmed/).waitFor();
  assert.deepEqual(requests[1], bodies(tv, 'resume'));
  const transfers = await get('/fixture-completed');
  assert.deepEqual(transfers.map(t => [t.hash, t.state]), [[tv.hash, 'downloading'], [movie.hash, 'downloading']]);

  // A real import must precede either removal choice.
  async function complete(item) {
    await http('POST', '/fixture-complete-search?hash=' + item.hash, undefined, 204);
    await refresh(item);
    await until(() => get(`/download-processing?receipt_id=${item.receipt}`),
      page => page.items.some(r => r.status === 'imported'), `${item.domain} was not imported`);
    const source = await readFile(join(scratch, 'incoming', item.name));
    assert.equal(source.length, 1048576);
    assert.deepEqual(await readFile(join(item.path, item.name)), source);
    await refresh(item);
    return source;
  }
  const source = await complete(movie);
  await page.setViewportSize({ width: 1440, height: 900 });
  const warning = await confirm(movie, 'Remove and delete files', false);
  assert.match(warning, /cannot be undone/i);
  assert.equal(requests.length, 2, 'declining deletion must not submit');
  const keep = await confirm(movie, 'Remove and keep files');
  assert.match(keep, /keep.*files/i);
  await until(() => get('/fixture-completed'), rows => rows.length === 1 && rows[0].hash === tv.hash, 'Wrong transfer removed');
  assert.deepEqual(requests[2], bodies(movie, 'remove_keep'));
  await refresh(movie);
  await row(movie).waitFor({ state: 'hidden' });
  await row(tv).waitFor();
  assert.deepEqual(await readFile(join(scratch, 'incoming', movie.name)), source);
  assert.deepEqual(await readFile(join(movie.path, movie.name)), source);
  // The loopback peer records the delete-files flag but never deletes a disk path.
  const episode = await complete(tv);
  await confirm(tv, 'Remove and delete files');
  await until(() => get('/fixture-completed'), rows => rows.length === 0, 'TV job was not removed');
  assert.deepEqual(requests[3], bodies(tv, 'remove_delete'));
  assert.deepEqual(await readFile(join(tv.path, tv.name)), episode);
  const observations = await get('/fixture-observations');
  assert.ok(observations.length < 256);
  assert.deepEqual(observations.filter(r => /\/(pause|resume|delete)$/.test(r.path)).map(r => [r.path, r.hash, r.delete_files]), [
    ['/api/v2/torrents/pause', tv.hash, null], ['/api/v2/torrents/resume', tv.hash, null],
    ['/api/v2/torrents/delete', movie.hash, 'false'], ['/api/v2/torrents/delete', tv.hash, 'true']
  ]);
  assert.equal(requests.length, 4);
  assert.deepEqual(errors, []);
  console.log('PASS shared loopback client: TV pause/lost reply, refresh and resume; TV/movie imports, declined deletion and both removal flags.');
} finally {
  await browser.close();
}
