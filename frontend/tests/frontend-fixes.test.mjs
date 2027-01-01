import test from 'node:test';
import assert from 'node:assert/strict';
import { formatPageRange } from '../src/lib/pagination.ts';
import {
  findConflictingLibraryItem,
  findLibraryItemBySlug,
  normalizeLibraryPath,
  SLUG_SCAN_MAX_ITEMS,
} from '../src/lib/library-lookup.ts';
import { UnresolvedWriteRegistry } from '../src/lib/unresolved-writes.ts';
import {
  defaultRssIntervalMinutes,
  planRssIntervalUpdates,
  rssTargetToInput,
  summarizeDomainRssSchedules,
  validateRssIntervalMinutes,
} from '../src/lib/rss-options.ts';

test('formatPageRange never emits inverted ranges like 1–0 even when total is 0 or offset exceeds total', () => {
  assert.equal(formatPageRange(0, 0, 0), '0 of 0');
  assert.equal(formatPageRange(0, 25, 0), '0 of 0');
  assert.equal(formatPageRange(25, 25, 0), '0 of 0');
  assert.equal(formatPageRange(25, 25, 10), '0 of 10');
  assert.equal(formatPageRange(10, 10, 10), '0 of 10');
  assert.equal(formatPageRange(0, 0, 12), '0 of 12');
  assert.equal(formatPageRange(0, 25, 12), '1–12 of 12');
  assert.equal(formatPageRange(0, 10, 25), '1–10 of 25');
  assert.equal(formatPageRange(20, 10, 25), '21–25 of 25');
  assert.equal(formatPageRange(-5, 10, 3), '1–3 of 3');
});

const item = (media_type, id, title, path = `/media/${media_type}/${id}`, year = 2024) => ({
  id,
  media_type,
  title,
  year,
  path,
  tvdb_id: media_type === 'tv' ? 1000 + id : null,
  tmdb_id: media_type === 'movies' ? 2000 + id : null,
});

test('findLibraryItemBySlug paginates past 200 items up to the bounded scan limit', async () => {
  const catalog = Array.from({ length: 450 }, (_, i) =>
    item('movies', i + 1, i === 411 ? 'Deep Catalog Film' : `Filler Movie ${i + 1}`),
  );
  const calls = [];
  const fetchPage = async (scope, offset, filter = {}) => {
    calls.push({ scope, offset, filter });
    if (filter.q) return { ok: true, data: { items: [], total: 0, limit: filter.limit ?? 100, offset: 0 } };
    const limit = filter.limit ?? 200;
    return {
      ok: true,
      data: { items: catalog.slice(offset, offset + limit), total: catalog.length, limit, offset },
    };
  };

  const found = await findLibraryItemBySlug('movies', 'deep-catalog-film', fetchPage);
  assert.equal(found.aborted, false);
  assert.equal(found.error, '');
  assert.equal(found.match?.id, 412);
  assert.deepEqual(
    calls.map((c) => [c.offset, c.filter.q ?? null, c.filter.limit]),
    [
      [0, 'deep catalog film', 100],
      [0, null, 200],
      [200, null, 200],
      [400, null, 200],
    ],
  );
});

test('findLibraryItemBySlug respects upper scan bound, abort signal, and mid-scan errors', async () => {
  let scanned = 0;
  const bounded = await findLibraryItemBySlug(
    'tv',
    'missing-series',
    async (_scope, offset, filter = {}) => {
      if (filter.q) return { ok: true, data: { items: [], total: 0, limit: 100, offset: 0 } };
      scanned += filter.limit;
      const items = Array.from({ length: filter.limit }, (_, i) =>
        item('tv', offset + i + 1, `Show ${offset + i + 1}`),
      );
      return { ok: true, data: { items, total: 5000, limit: filter.limit, offset } };
    },
  );
  assert.equal(bounded.match, null);
  assert.equal(bounded.error, '');
  assert.equal(scanned, SLUG_SCAN_MAX_ITEMS);

  let current = true;
  const aborted = await findLibraryItemBySlug(
    'tv',
    'aborted-show',
    async () => {
      current = false;
      return { ok: true, data: { items: [], total: 0, limit: 100, offset: 0 } };
    },
    () => current,
  );
  assert.equal(aborted.aborted, true);

  let pageCalls = 0;
  const errored = await findLibraryItemBySlug('tv', 'broken-scan', async (_scope, offset, filter = {}) => {
    if (filter.q) return { ok: true, data: { items: [], total: 0, limit: 100, offset: 0 } };
    pageCalls++;
    if (pageCalls === 1) {
      return { ok: true, data: { items: [item('tv', 1, 'Other')], total: 400, limit: 200, offset } };
    }
    return { ok: false, error: 'Database unavailable.' };
  });
  assert.equal(errored.match, null);
  assert.equal(errored.error, 'Database unavailable.');
});

test('findConflictingLibraryItem falls back to the sibling domain on cross-domain 409 path collisions', async () => {
  assert.equal(normalizeLibraryPath('/media//shared/'), '/media/shared');
  const tvOwner = item('tv', 77, 'Shared Series', '/media/shared');
  const movieOwner = item('movies', 88, 'Shared Movie', '/media/film');
  const queries = [];
  const fetchPage = async (domain, _offset, filter) => {
    queries.push([domain, filter.path]);
    const list = domain === 'tv' ? [tvOwner] : [movieOwner];
    const normalized = normalizeLibraryPath(filter.path);
    return {
      ok: true,
      data: { items: list.filter((entry) => entry.path === normalized), total: 1, limit: 25, offset: 0 },
    };
  };

  // Adding a movie whose path belongs to a TV series resolves the TV series.
  const crossFromMovie = await findConflictingLibraryItem('movies', '/media//shared/', fetchPage);
  assert.deepEqual(crossFromMovie, tvOwner);
  assert.deepEqual(queries, [
    ['movies', '/media//shared/'],
    ['tv', '/media//shared/'],
  ]);

  // Adding a TV series whose path belongs to a movie resolves the movie.
  queries.length = 0;
  const crossFromTv = await findConflictingLibraryItem('tv', '/media/film/', fetchPage);
  assert.deepEqual(crossFromTv, movieOwner);
  assert.deepEqual(queries, [
    ['tv', '/media/film/'],
    ['movies', '/media/film/'],
  ]);

  // Same-domain match stops without querying the sibling domain.
  queries.length = 0;
  const sameDomain = await findConflictingLibraryItem('tv', '/media/shared', fetchPage);
  assert.deepEqual(sameDomain, tvOwner);
  assert.deepEqual(queries, [['tv', '/media/shared']]);
});

test('UnresolvedWriteRegistry tracks stable UUIDs, dismisses without retrying, and resolves cleanly', () => {
  let seq = 0;
  const nextUuid = () => `11111111-1111-4111-8111-${String(++seq).padStart(12, '0')}`;
  const registry = new UnresolvedWriteRegistry(nextUuid);
  const snapshots = [];
  const unsubscribe = registry.subscribe((items) => snapshots.push(items.map((x) => x.requestId)));

  const first = registry.record({
    key: 'settings:providers',
    kind: 'settings',
    summary: 'Provider write outcome unknown.',
    routeHash: '#/settings/providers',
  });
  assert.equal(first.requestId, '11111111-1111-4111-8111-000000000001');
  assert.equal(registry.visible().length, 1);

  // Re-recording the same key keeps the same UUID.
  const updated = registry.record({
    key: 'settings:providers',
    kind: 'settings',
    summary: 'Provider write outcome unknown.',
    routeHash: '#/settings/providers',
  });
  assert.equal(updated.requestId, first.requestId);

  // Explicit request UUID is preserved verbatim (lowercased).
  const explicitId = '2c4c6bd4-f9e4-4cf9-836c-4af99fe19da7';
  const grab = registry.record({
    key: 'search:movie:1:',
    requestId: explicitId.toUpperCase(),
    kind: 'grab',
    summary: 'Release grab outcome unknown.',
    routeHash: '#/movies/1',
  });
  assert.equal(grab.requestId, explicitId);
  assert.equal(registry.visible().length, 2);

  // Dismissing hides the entry from visible() while keeping the underlying key tracked.
  assert.equal(registry.dismiss('settings:providers'), true);
  assert.deepEqual(registry.visible().map((x) => x.key), ['search:movie:1:']);
  // Re-syncing the same key while still uncertain stays dismissed until reconciled or given a new UUID.
  registry.sync(true, {
    key: 'settings:providers',
    kind: 'settings',
    summary: 'Provider write outcome unknown.',
    routeHash: '#/settings/providers',
  });
  assert.deepEqual(registry.visible().map((x) => x.key), ['search:movie:1:']);

  // Resolving clears the slot so a future uncertain write receives a fresh UUID and is visible.
  registry.sync(false, {
    key: 'settings:providers',
    kind: 'settings',
    summary: 'Provider write outcome unknown.',
  });
  const second = registry.record({
    key: 'settings:providers',
    kind: 'settings',
    summary: 'Provider write outcome unknown.',
  });
  assert.equal(second.requestId, '11111111-1111-4111-8111-000000000002');
  assert.equal(registry.visible().length, 2);

  unsubscribe();
  assert.ok(snapshots.length >= 4);
});

test('rss-options computes domain defaults, converts target kinds, and preserves enabled flags', () => {
  assert.equal(defaultRssIntervalMinutes('tv'), 15);
  assert.equal(defaultRssIntervalMinutes('movies'), 30);
  assert.equal(validateRssIntervalMinutes(10), '');
  assert.equal(validateRssIntervalMinutes(1440), '');
  assert.notEqual(validateRssIntervalMinutes(9), '');
  assert.notEqual(validateRssIntervalMinutes(1441), '');
  assert.notEqual(validateRssIntervalMinutes(15.5), '');

  const indexerId = '00000000-0000-4000-8000-000000000001';
  const clientId = '00000000-0000-4000-8000-000000000002';
  const schedules = [
    {
      id: '00000000-0000-4000-8000-000000000010',
      target: {
        media_type: 'tv',
        indexer_id: indexerId,
        indexer_revision: 2,
        selection_kind: 'default',
        client_id: null,
        client_revision: null,
      },
      revision: 3,
      interval_seconds: 900,
      enabled: true,
      next_run_at: 1000,
      last_run_at: null,
      error_code: null,
      created_at: 1,
    },
    {
      id: '00000000-0000-4000-8000-000000000011',
      target: {
        media_type: 'tv',
        indexer_id: indexerId,
        indexer_revision: 2,
        selection_kind: 'explicit',
        client_id: clientId,
        client_revision: 4,
      },
      revision: 5,
      interval_seconds: 1800,
      enabled: false,
      next_run_at: 2000,
      last_run_at: null,
      error_code: null,
      created_at: 2,
    },
    {
      id: '00000000-0000-4000-8000-000000000012',
      target: {
        media_type: 'movies',
        indexer_id: indexerId,
        indexer_revision: 2,
        selection_kind: 'legacy_fixed',
        client_id: clientId,
        client_revision: 4,
      },
      revision: 7,
      interval_seconds: 1800,
      enabled: true,
      next_run_at: 3000,
      last_run_at: null,
      error_code: null,
      created_at: 3,
    },
  ];

  const emptySummary = summarizeDomainRssSchedules('movies', []);
  assert.equal(emptySummary.intervalMinutes, 30);
  assert.equal(emptySummary.schedules.length, 0);

  const tvSummary = summarizeDomainRssSchedules('tv', schedules);
  assert.equal(tvSummary.enabledCount, 1);
  assert.equal(tvSummary.disabledCount, 1);
  assert.equal(tvSummary.intervalMinutes, 15);
  assert.equal(tvSummary.mixed, true);
  assert.equal(tvSummary.minMinutes, 15);
  assert.equal(tvSummary.maxMinutes, 30);

  assert.deepEqual(rssTargetToInput(schedules[0].target), {
    media_type: 'tv',
    indexer_id: indexerId,
    indexer_revision: 2,
    client_selection: { kind: 'default' },
  });
  assert.deepEqual(rssTargetToInput(schedules[1].target), {
    media_type: 'tv',
    indexer_id: indexerId,
    indexer_revision: 2,
    client_selection: { kind: 'explicit', provider_id: clientId, provider_revision: 4 },
  });
  assert.deepEqual(rssTargetToInput(schedules[2].target), {
    media_type: 'movies',
    indexer_id: indexerId,
    indexer_revision: 2,
    client_id: clientId,
    client_revision: 4,
  });

  const tvUpdates = planRssIntervalUpdates('tv', schedules, 25);
  assert.deepEqual(tvUpdates, [
    {
      target: {
        media_type: 'tv',
        indexer_id: indexerId,
        indexer_revision: 2,
        client_selection: { kind: 'default' },
      },
      revision: 3,
      interval_seconds: 1500,
      enabled: true,
    },
    {
      target: {
        media_type: 'tv',
        indexer_id: indexerId,
        indexer_revision: 2,
        client_selection: { kind: 'explicit', provider_id: clientId, provider_revision: 4 },
      },
      revision: 5,
      interval_seconds: 1500,
      enabled: false,
    },
  ]);
});
