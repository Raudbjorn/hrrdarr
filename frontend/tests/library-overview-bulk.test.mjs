import test from 'node:test';
import assert from 'node:assert/strict';
import {
  LIBRARY_EDITOR_CHUNK_SIZE,
  captureAllMatches,
  chunkArray,
  formatBulkPartialFailure,
  runChunked,
} from '../src/lib/bulk-runner.ts';
import {
  JUMP_LETTERS,
  buildJumpMap,
  defaultLibraryViewOptions,
  effectiveColumns,
  filterPresetsFor,
  isValidPreset,
  libraryItemProgress,
  loadLibraryViewOptions,
  overviewColumnsFor,
  presetLabel,
  sanitizeViewOptions,
  saveLibraryViewOptions,
  sortTitleBucket,
  summarizeFromPage,
  summarizeFromTotals,
} from '../src/lib/library-index-state.ts';
import {
  DISCOVERY_SORTS,
  discoveryParams,
  emptyDiscoveryFilter,
  filterToQuery,
  hasDiscoveryFilter,
  loadDiscoveryLayout,
  loadSavedDiscoveryFilters,
  sanitizeSavedDiscoveryFilter,
  saveDiscoveryLayout,
  saveSavedDiscoveryFilters,
  validateDiscoveryFilterDraft,
} from '../src/lib/discovery-view.ts';
import {
  COLLECTION_FILTERS,
  COLLECTION_SORTS,
  listQuery,
  loadCollectionOverviewOptions,
  policyComplete,
  saveCollectionOverviewOptions,
  summarizeCollections,
} from '../src/lib/collections-view.ts';

test('chunkArray splits arbitrarily large selections into bounded chunks', () => {
  assert.deepEqual(chunkArray([], 50), []);
  assert.deepEqual(chunkArray([1, 2, 3, 4, 5], 2), [[1, 2], [3, 4], [5]]);
  assert.equal(chunkArray(Array.from({ length: 451 }, (_, i) => i + 1), LIBRARY_EDITOR_CHUNK_SIZE).length, 3);
});

test('runChunked reports progress, continues on deterministic 4xx failure, and halts on uncertain failure', async () => {
  const seenProgress = [];
  const res = await runChunked({
    items: [1, 2, 3, 4, 5],
    chunkSize: 2,
    onProgress: p => seenProgress.push({ ...p }),
    execute: async (chunk, idx) =>
      idx === 1 ? { ok: false, error: 'Conflict on batch 2', uncertain: false } : { ok: true, data: chunk },
  });
  assert.deepEqual(res.succeededItems, [1, 2, 5]);
  assert.deepEqual(res.remainingItems, [3, 4]);
  assert.equal(res.failedChunks.length, 1);
  assert.equal(res.uncertain, false);
  assert.ok(seenProgress.length >= 3);
  assert.match(formatBulkPartialFailure('Updated', 'titles', res), /Updated 3 of 5 titles\. Batch 2 failed \(2 titles not confirmed\): Conflict on batch 2 2 titles remain selected\./);

  const uncertain = await runChunked({
    items: [1, 2, 3, 4, 5, 6],
    chunkSize: 2,
    execute: async (_chunk, idx) =>
      idx === 0 ? { ok: false, error: 'Network dropped', uncertain: true } : { ok: true, data: true },
  });
  assert.equal(uncertain.uncertain, true);
  assert.deepEqual(uncertain.remainingItems, [1, 2, 3, 4, 5, 6]);
  assert.match(formatBulkPartialFailure('Saved', 'items', uncertain), /outcome is unknown/);
});

test('captureAllMatches paginates >200 matches and verifies alignment and integrity', async () => {
  const all = Array.from({ length: 240 }, (_, i) => ({ id: i + 1, media_type: 'tv' }));
  const requests = [];
  const captured = await captureAllMatches({
    visible: { items: all.slice(25, 50), offset: 25, total: 240, limit: 25 },
    identity: item => item.id,
    isCurrent: () => true,
    fetchPage: async (offset, limit) => {
      requests.push({ offset, limit });
      return { ok: true, data: { items: all.slice(offset, offset + limit), offset, total: 240, limit } };
    },
  });
  assert.equal(captured.ok, true);
  assert.equal(captured.ids.length, 240);
  assert.deepEqual(requests, [
    { offset: 0, limit: 200 },
    { offset: 200, limit: 200 },
  ]);

  const drifted = await captureAllMatches({
    visible: { items: all.slice(0, 25), offset: 0, total: 240, limit: 25 },
    identity: item => item.id,
    isCurrent: () => true,
    fetchPage: async (offset, limit) => ({
      ok: true,
      data: { items: all.slice(offset, offset + limit - 1), offset, total: 240, limit },
    }),
  });
  assert.equal(drifted.ok, false);
});

test('library filter presets are domain-scoped and JumpBar ignores leading articles', () => {
  assert.ok(filterPresetsFor('tv').some(p => p.value === 'continuing'));
  assert.equal(isValidPreset('tv', 'released'), false);
  assert.ok(filterPresetsFor('movies').some(p => p.value === 'wanted'));
  assert.equal(isValidPreset('movies', 'continuing'), false);
  assert.equal(presetLabel('tv', 'cutoff'), 'Cutoff Unmet');
  assert.equal(JUMP_LETTERS.length, 27);
  assert.equal(sortTitleBucket('The Bear'), 'B');
  assert.equal(sortTitleBucket('A Quiet Place'), 'Q');
  assert.equal(sortTitleBucket('An American Tail'), 'A');
  assert.equal(sortTitleBucket('1899'), '#');

  const map = buildJumpMap(
    [{ title: '1899' }, { title: 'The Bear' }, { title: 'Severance' }],
    { '#': 0, B: 10, S: 50 },
    0,
  );
  assert.deepEqual(map, { '#': 0, B: 10, S: 50 });

  const fallback = buildJumpMap([{ title: 'The Bear' }, { title: 'Severance' }], null, 25);
  assert.deepEqual(fallback, { B: 25, S: 26 });
});

test('library view options sanitize columns/sizes and overview columns follow domain', () => {
  const sanitized = sanitizeViewOptions('tv', {
    columnsOverride: ['year', 'studio', 'network', 'network'],
    pageSizeOverride: 50,
    posterSize: 'large',
    overviewSize: 'bogus',
    showGenres: true,
  });
  assert.deepEqual(sanitized.columnsOverride, ['year', 'network']);
  assert.equal(sanitized.pageSizeOverride, 50);
  assert.equal(sanitized.posterSize, 'large');
  assert.equal(sanitized.overviewSize, 'medium');
  assert.deepEqual(effectiveColumns('tv', ['profile'], sanitized), ['year', 'network']);
  assert.ok(overviewColumnsFor('tv', sanitized).includes('network'));
  assert.ok(overviewColumnsFor('tv', sanitized).includes('genres'));
  assert.ok(overviewColumnsFor('movies', defaultLibraryViewOptions()).includes('studio'));
});

test('item progress and IndexFooter summaries handle totals and page fallback', () => {
  const tvProgress = libraryItemProgress({
    media_type: 'tv',
    monitored: true,
    statistics: { file_count: 4, episode_file_count: 4, episode_count: 8, total_episode_count: 10, known_size_file_count: 4, size_on_disk: 4000, season_count: 1 },
  });
  assert.equal(tvProgress.percent, 50);
  assert.equal(tvProgress.tone, 'partial');
  assert.equal(tvProgress.label, '4 / 8 episodes');

  const summary = summarizeFromTotals('tv', {
    media_type: 'tv',
    titles: 5,
    monitored: 4,
    episodes: 50,
    seasons: 8,
    completed_seasons: 5,
    completed_series: 2,
    monitored_episodes: 45,
    downloaded_episodes: 40,
    missing_episodes: 5,
    unaired_episodes: 0,
    files: 40,
    bytes: 1024,
    profiles: [],
    qualities: [],
    tags: [],
    statuses: [
      { id: null, name: 'continuing', titles: 3, files: 20, bytes: 512 },
      { id: null, name: 'ended', titles: 2, files: 20, bytes: 512 },
    ],
    series_types: [],
    roots: [],
  });
  assert.equal(summary.unmonitored, 1);
  assert.equal(summary.continuing, 3);
  assert.equal(summary.ended, 2);
  assert.equal(summary.episodesMissing, 5);
  assert.equal(summary.exact, true);

  const pageSummary = summarizeFromPage('movies', {
    total: 10,
    limit: 2,
    offset: 0,
    items: [
      { monitored: true, statistics: { file_count: 1, size_on_disk: 500 } },
      { monitored: false, statistics: { file_count: 0, size_on_disk: 0 } },
    ],
  });
  assert.equal(pageSummary.titles, 10);
  assert.equal(pageSummary.exact, false);
  assert.equal(pageSummary.bytes, 500);
});

test('discovery extended sorts and custom filters serialize cleanly without disturbing defaults', () => {
  assert.ok(DISCOVERY_SORTS.some(s => s.value === 'popularity'));
  assert.ok(DISCOVERY_SORTS.some(s => s.value === 'rating'));
  assert.ok(DISCOVERY_SORTS.some(s => s.value === 'in_cinemas'));
  assert.ok(DISCOVERY_SORTS.some(s => s.value === 'runtime'));

  const filter = {
    ...emptyDiscoveryFilter(),
    minYear: 2020,
    maxYear: 2026,
    minRating: 7.5,
    minRuntime: 90,
    maxRuntime: 180,
    status: 'in_cinemas',
    genre: 'Sci-Fi',
    certification: 'PG-13',
  };
  assert.equal(hasDiscoveryFilter(emptyDiscoveryFilter()), false);
  assert.equal(hasDiscoveryFilter(filter), true);
  const qs = discoveryParams({ sort: 'rating', descending: true, ...filterToQuery(filter) });
  assert.equal(qs.get('sort'), 'rating');
  assert.equal(qs.get('descending'), 'true');
  assert.equal(qs.get('min_rating'), '7.5');
  assert.equal(qs.get('status'), 'in_cinemas');
  assert.equal(qs.get('genre'), 'Sci-Fi');
  assert.equal(qs.get('certification'), 'PG-13');
});

test('collections extended filters, sorts, and footer summary preserve backward compatibility', () => {
  assert.ok(COLLECTION_FILTERS.some(f => f.value === 'missing'));
  assert.ok(COLLECTION_FILTERS.some(f => f.value === 'complete'));
  assert.ok(COLLECTION_FILTERS.some(f => f.value === 'incomplete_policy'));
  assert.ok(COLLECTION_SORTS.some(s => s.value === 'missing_count'));

  assert.deepEqual(listQuery('missing', 'saga', 0, 'movie_count', true), {
    limit: 25,
    offset: 0,
    q: 'saga',
    filter: 'missing',
    sort: 'movie_count',
    descending: true,
  });

  const summary = summarizeCollections(
    [
      {
        monitored: true,
        movie_count: 4,
        library_movie_count: 3,
        missing_movie_count: 1,
        searches_pending: 1,
        quality_profile_id: 1,
        root_folder_id: 1,
        minimum_availability: 'released',
        progress: { downloaded: 2 },
      },
      {
        monitored: false,
        movie_count: 3,
        library_movie_count: 1,
        missing_movie_count: 2,
        searches_pending: 0,
        quality_profile_id: null,
        root_folder_id: null,
        minimum_availability: null,
        progress: { downloaded: 1 },
      },
    ],
    2,
  );
  assert.equal(summary.totalCollections, 2);
  assert.equal(summary.monitoredCollections, 1);
  assert.equal(summary.inLibraryMovies, 4);
  assert.equal(summary.missingMovies, 3);
  assert.equal(summary.downloadedMovies, 3);
  assert.equal(summary.incompletePolicyCount, 1);
  assert.equal(summary.pendingSearches, 1);
});

test('review regressions: storage SecurityError fallback, empty columns, filter validation, policy_complete, and non-preserved wording', () => {
  // 1. Explicitly empty server display.columns=[] is preserved rather than replaced by defaults.
  assert.deepEqual(effectiveColumns('tv', [], defaultLibraryViewOptions()), []);

  // 2. formatBulkPartialFailure distinguishes preserved vs non-preserved remaining items.
  const partial = {
    succeededItems: [1, 2],
    failedChunks: [{ chunkIndex: 1, items: [3], error: 'conflict', uncertain: false }],
    remainingItems: [3],
    cancelled: false,
    uncertain: false,
  };
  assert.match(formatBulkPartialFailure('Removed', 'titles', partial, { selectionPreserved: false }), /1 titles were not processed/);
  assert.doesNotMatch(formatBulkPartialFailure('Removed', 'titles', partial, { selectionPreserved: false }), /remain selected/);

  // 3. Discovery filter validation and strict saved-filter sanitization.
  assert.ok(validateDiscoveryFilterDraft({ ...emptyDiscoveryFilter(), minRating: 11 }));
  assert.ok(validateDiscoveryFilterDraft({ ...emptyDiscoveryFilter(), minYear: 2020.5 }));
  assert.equal(validateDiscoveryFilterDraft({ ...emptyDiscoveryFilter(), minRating: 7.5, minYear: 2020 }), null);
  assert.equal(sanitizeSavedDiscoveryFilter({ id: 'x', name: 'X' }), null);
  assert.equal(sanitizeSavedDiscoveryFilter({ ...emptyDiscoveryFilter(), id: 'x', name: 'X', minRating: 11 }), null);
  const clean = sanitizeSavedDiscoveryFilter({ ...emptyDiscoveryFilter(), id: 'ok', name: 'Good', minRating: 7 });
  assert.equal(clean?.name, 'Good');
  assert.equal(clean?.minRating, 7);

  // 4. Authoritative server policy_complete overrides heuristic field checks when search_on_add is NULL.
  assert.equal(
    policyComplete({
      quality_profile_id: 1,
      root_folder_id: 1,
      minimum_availability: 'released',
      policy_complete: false,
    }),
    false,
  );

  // 5. Storage getter throwing SecurityError must never escape view-option helpers.
  const origDesc = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    get() {
      throw new DOMException('Storage blocked', 'SecurityError');
    },
  });
  try {
    assert.deepEqual(loadLibraryViewOptions('tv'), defaultLibraryViewOptions());
    assert.doesNotThrow(() => saveLibraryViewOptions('tv', defaultLibraryViewOptions()));
    assert.equal(loadDiscoveryLayout(), 'overview');
    assert.doesNotThrow(() => saveDiscoveryLayout('table'));
    assert.deepEqual(loadSavedDiscoveryFilters(), []);
    assert.doesNotThrow(() => saveSavedDiscoveryFilters([]));
    assert.equal(loadCollectionOverviewOptions().posterSize, 'medium');
    assert.doesNotThrow(() => saveCollectionOverviewOptions(loadCollectionOverviewOptions()));
  } finally {
    if (origDesc) Object.defineProperty(globalThis, 'localStorage', origDesc);
    else delete globalThis.localStorage;
  }
});
