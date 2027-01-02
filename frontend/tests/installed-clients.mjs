// Operate only on an installation started by the browser fixtures. The ledger
// is the same operation manifest checked against both OpenAPI files by Rust.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';

const applications = [
  { name: 'Sonarr', domain: 'TV', operations: 226, paths: 155 },
  { name: 'Radarr', domain: 'Movie', operations: 228, paths: 156 },
];

function unique(set, operation) {
  assert.ok(!set.has(operation), 'duplicate operation ' + operation);
  set.add(operation);
}

export function manifest(ledger, app) {
  const section = ledger.split('## December client contract crosswalk\n')[1]
    .split('## December domain crosswalks\n')[0];
  const expected = new Set();
  for (const line of section.split('\n').filter((s) => s.startsWith('| api.'))) {
    const fields = line.split('|').map((s) => s.trim());
    if (fields[2] !== app.domain) continue;
    for (const entry of fields[8].split('; ')) {
      const [, methods, path] = /^`([A-Z,]+) ([\w/{}.-]+)`$/.exec(entry);
      for (const method of methods.split(',')) unique(expected, method + ' /api/v3/' + path);
    }
  }
  assert.equal(expected.size, app.operations);
  assert.equal(new Set([...expected].map((entry) => entry.split(' ')[1])).size, app.paths);
  return expected;
}

// #820 extends body-ID PUT to collections with a GET and a PUT /{id}.
// Derive those aliases from the pinned manifest, not the server under test.
export function expectedOperations(ledger, app) {
  const expected = manifest(ledger, app);
  for (const entry of expected) {
    const collection = /^PUT (.+)\/\{id\}$/.exec(entry)?.[1];
    if (collection && expected.has('GET ' + collection)) expected.add('PUT ' + collection);
  }
  return expected;
}

export function routeGraph(graph, prefix) {
  const lines = graph.trim().split('\n');
  assert.equal(lines.shift(), 'digraph routes {');
  assert.equal(lines.pop(), '}');
  const advertised = new Set();
  for (const line of lines) {
    const edge = /^\s*"([^"]+)" -> "([A-Z]+) (\/\w+)(\/[^"]+)";$/.exec(line);
    assert.ok(edge);
    assert.equal(edge[1], prefix);
    assert.equal(edge[3], prefix);
    unique(advertised, edge[2] + ' ' + edge[4]);
  }
  return advertised;
}

function client(origin, key, inspect) {
  assert.match(origin, /^http:\/\/127\.0\.0\.1:\d+$/);
  assert.ok(key);
  return async (path, method = 'GET') => {
    const reply = await fetch(origin + path, {
      method, headers: { 'X-Api-Key': key }, redirect: 'error', signal: AbortSignal.timeout(15_000),
    });
    const text = await reply.text();
    inspect(text);
    assert.equal(reply.headers.get('cache-control'), 'no-store');
    return { status: reply.status, headers: reply.headers, text };
  };
}

async function get(request, path) {
  const reply = await request(path);
  assert.equal(reply.status, 200, path);
  return JSON.parse(reply.text);
}

// Count each operation only once. An advertised route alone does not show that
// the installed router allows the claimed method, or that a handler succeeds.
export async function checkInstalledRoutes(origin, keys, inspect, step, page) {
  const ledger = await readFile(new URL('../../docs/parity-ledger.md', import.meta.url), 'utf8');
  for (const app of applications) {
    const prefix = '/' + app.name.toLowerCase();
    const own = client(origin, keys.get(app.name), inspect);
    const other = client(origin, keys.get(app.name === 'Sonarr' ? 'Radarr' : 'Sonarr'), inspect);
    step('check ' + app.name + ' installed route inventory');
    const expected = expectedOperations(ledger, app);
    const graph = await own(prefix + '/api/v3/system/routes');
    assert.equal(graph.status, 200);
    const advertised = routeGraph(graph.text, prefix);
    assert.deepEqual(await get(own, prefix + '/api/v3/system/routes/duplicate'), {});
    assert.deepEqual(await get(own, prefix + '/api'), { current: 'v3', deprecated: [] });
    assert.deepEqual(await get(own, prefix + '/ping'), { status: 'OK' });
    // Ping is anonymous liveness, as in both references (#304), so a sibling key does not matter there.
    const siblingBase = [];
    for (const path of ['/api', '/ping']) siblingBase.push((await other(prefix + path)).status);
    assert.deepEqual(siblingBase, [401, 200]);
    assert.ok(advertised.delete('GET /api'));
    assert.ok(advertised.delete('GET /ping'));
    // Application discovery and cover routes live outside the pinned V3 operations.
    for (const route of ['/initialize.json', '/docs/v3/openapi.json', '/MediaCoverProxy/{id}/{filename}']) {
      assert.ok(advertised.delete('GET ' + route));
    }
    assert.equal((await get(own, prefix + '/initialize.json')).appName, app.name);
    assert.ok((await get(own, prefix + '/docs/v3/openapi.json')).paths['/system/status'].get);
    const feed = '/feed/v3/calendar/' + app.name + '.ics';
    // Both subscriptions are mounted now. A 404 is a regression, even
    // though these routes are separate from the 454 OpenAPI operations.
    step('check ' + app.name + ' calendar feed and key scope');
    assert.ok(advertised.delete('GET ' + feed));
    const calendar = await own(prefix + feed);
    assert.equal(calendar.status, 200);
    assert.match(calendar.headers.get('content-type'), /^text\/calendar/);
    assert.ok(calendar.text.startsWith('BEGIN:VCALENDAR\r\n'));
    assert.ok(calendar.text.includes('X-WR-CALNAME:' + app.name + '\r\n'));
    assert.ok(calendar.text.endsWith('END:VCALENDAR\r\n'));
    const siblingFeed = await other(prefix + feed);
    assert.equal(siblingFeed.status, 401);

    step('check ' + app.name + ' advertised operations against the manifest');
    const allowed = new Set();
    // Probe only advertised templates. A missing literal (e.g. /update)
    // can otherwise hit an existing /{id} and report the wrong methods.
    for (const entry of advertised) assert.ok(expected.has(entry), entry);
    const paths = new Set([...advertised].map((op) => op.split(' ')[1]));
    for (const path of paths) {
      step('check ' + app.name + ' method bindings for ' + path);
      const concrete = prefix + path.replace(/\{\w+\}/g, '1');
      let reply = await own(concrete, 'OPTIONS');
      if (path === '/api/v3/system/restart' || path === '/api/v3/system/shutdown') {
        // The shared process requires the signed-in operator even for method discovery.
        assert.equal(reply.status, 403);
        const confirmed = await page.request.fetch(origin + concrete, {
          method: 'OPTIONS', timeout: 10000, maxRedirects: 0,
          headers: {
            Origin: origin,
            'X-Api-Key': keys.get(app.name),
            'X-CSRF-Token': await page.evaluate(() => localStorage.getItem('hrrdarr.session-proof')),
          },
        });
        inspect(await confirmed.text());
        reply = { status: confirmed.status(), headers: new Headers(confirmed.headers()) };
        assert.equal(reply.headers.get('cache-control'), 'no-store');
      }
      assert.equal(reply.status, 405);
      for (const method of reply.headers.get('allow').split(',').map((s) => s.trim())) {
        if (method === 'HEAD') continue;
        const entry = method + ' ' + path;
        assert.ok(expected.has(entry), entry);
        unique(allowed, entry);
        // These are temporary test keys and an empty fixture database. A
        // sibling application must be refused before handling any operation.
        step('check ' + app.name + ' key scope for ' + entry);
        assert.equal((await other(concrete, method)).status, 401);
      }
    }
    step('compare ' + app.name + ' mounted and advertised operations');
    assert.deepEqual(allowed, advertised);

    const pages = ['queue', 'history', 'blocklist', 'wanted/missing', 'wanted/cutoff'];
    const reads = [
      app.domain === 'TV' ? 'series' : 'movie', 'system/task', 'system/backup', 'health', 'rootfolder',
      'language', 'tag', 'qualitydefinition', 'remotepathmapping', 'calendar', 'config/naming', ...pages,
    ];
    for (const path of ['qualityprofile', 'customformat', 'delayprofile', 'indexer', 'downloadclient',
      'importlist', 'metadata', 'notification', 'indexer/schema', 'downloadclient/schema',
      'importlist/schema', 'metadata/schema', 'notification/schema']) {
      if (allowed.has('GET /api/v3/' + path)) reads.push(path);
    }
    for (const path of reads) {
      step('validate ' + app.name + ' installed read ' + path);
      assert.ok(allowed.has('GET /api/v3/' + path));
      const value = await get(own, prefix + '/api/v3/' + path);
      if (pages.includes(path)) {
        assert.deepEqual(value.records, []);
        assert.equal(value.totalRecords, 0);
      } else if (path === 'config/naming') {
        assert.equal(typeof value.id, 'number');
      } else assert.ok(Array.isArray(value));
    }
    // Retain operation templates only. Never log actual request URLs, bodies or keys.
    const missing = [...expected].filter((op) => !allowed.has(op)).sort();
    console.log('Installed inventory ' + JSON.stringify({
      application: app.name, expected: expected.size, mounted: allowed.size,
      bindings: [...allowed].sort(), siblingDenied: allowed.size, reads, missing,
      base: ['api', 'ping'], siblingBase,
      feed: calendar.status, siblingFeed: siblingFeed.status,
    }));
  }
}

// Compare independent clients against the very same receipts the UI checked.
// Never infer ownership from a file ID shared by the two domains.
export async function checkInstalledFiles(origin, keys, inspect, item, imported) {
  const tv = item.category === 'tv';
  const app = tv ? 'Sonarr' : 'Radarr';
  const prefix = '/' + app.toLowerCase() + '/api/v3/';
  const native = client(origin, keys.get('Native'), inspect);
  const scoped = client(origin, keys.get(app), inspect);
  const owner = tv ? 'seriesId' : 'movieId';
  const detail = await get(scoped, prefix + (tv ? 'series/' : 'movie/') + item.id);
  assert.equal(detail.id, item.id);
  assert.equal(detail.title, item.show.title);
  assert.equal(detail.path, item.destination);
  const id = tv ? 'tvdbId' : 'tmdbId';
  assert.equal(detail[id], item.show[id]);
  // The V3 lookup must reach the same owned metadata source as native Add.
  const lookup = prefix + (tv ? 'series' : 'movie') + '/lookup?term=' + encodeURIComponent(item.show.title);
  const matches = (await get(scoped, lookup)).filter((row) => row[id] === item.show[id]);
  assert.equal(matches.length, 1);
  assert.equal(matches[0].title, item.show.title);
  // The title is already in the library, and lookups say so by its ID (#400).
  assert.equal(matches[0].id, item.id);
  const path = '/api/v1/' + item.category + '/files?' + (tv ? 'series_id=' : 'movie_ids=') + item.id;
  const page = await get(native, path);
  const files = await get(scoped, prefix + (tv ? 'episodefile?' : 'moviefile?') + owner + '=' + item.id);
  assert.equal(page.total, imported ? 1 : 0);
  assert.equal(page.items.length, page.total);
  assert.equal(files.length, page.total);
  const recordCheck = () => console.log('Installed files ' + JSON.stringify({
    domain: item.category, application: app, imported, nativeCount: page.total, scopedCount: files.length,
  }));
  if (!imported) return recordCheck();
  const [record] = page.items;
  const [file] = files;
  assert.equal(record[tv ? 'series_id' : 'movie_id'], item.id);
  assert.equal(file[owner], item.id);
  assert.equal(file.id, record.id);
  assert.equal(file.path, join(item.fileFolder, item.name));
  assert.equal(record.path, file.path);
  assert.equal(file.size, item.bytes.length);
  assert.equal(record.size, file.size);
  if (tv) {
    const episodes = await get(scoped, prefix + 'episode?episodeFileId=' + file.id);
    assert.equal(episodes.length, 1);
    assert.equal(episodes[0].seriesId, item.id);
    assert.equal(episodes[0].episodeFileId, file.id);
    assert.equal(episodes[0].episodeNumber, 1);
  } else assert.equal(detail.movieFileId, file.id);
  recordCheck();
}
