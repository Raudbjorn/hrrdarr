import assert from 'node:assert/strict';
import test from 'node:test';
import {
  addRecentFolder,
  buildInteractiveImportRequest,
  canonicalImportRequestKey,
  classifyReconciliation,
  decodePendingBatch,
  decodeSavedFolders,
  deleteRecentFolder,
  extractReleaseGroup,
  fetchAllSeasonEpisodes,
  formatBitmaskLabels,
  formatEpisodeSelection,
  isDefiniteAdmissionRejection,
  isRowLocked,
  loadPendingBatch,
  MAX_INTERACTIVE_IMPORT_BATCH,
  MAX_PENDING_BATCH_STORAGE_CHARS,
  MAX_RECENT_FOLDERS,
  normalizeFolderPath,
  persistPendingBatch,
  persistPendingBatchChecked,
  readPendingBatchRaw,
  resolveLanguageIds,
  resolveQualityId,
  rowValidationErrors,
  suggestedDestination,
  toggleFavorite,
} from '../src/lib/interactive-import-state.ts';

test('folder normalization, recent LRU cap, and favorite toggling', () => {
  assert.equal(normalizeFolderPath('/downloads/tv/'), '/downloads/tv');
  assert.equal(normalizeFolderPath('/'), '/');
  assert.equal(normalizeFolderPath('relative/path'), null);
  assert.equal(normalizeFolderPath('/downloads/../etc'), null);
  assert.equal(normalizeFolderPath('/downloads/\0bad'), null);

  let state = { recent: [], favorites: [] };
  for (let i = 0; i < MAX_RECENT_FOLDERS + 3; i++) {
    state = addRecentFolder(state, `/downloads/job-${i}`, `2026-12-01T00:${String(i).padStart(2, '0')}:00Z`);
  }
  assert.equal(state.recent.length, MAX_RECENT_FOLDERS);
  assert.equal(state.recent[0].path, `/downloads/job-${MAX_RECENT_FOLDERS + 2}`);

  state = toggleFavorite(state, '/downloads/fav-b/');
  state = toggleFavorite(state, '/downloads/fav-a');
  assert.deepEqual(state.favorites, ['/downloads/fav-a', '/downloads/fav-b']);
  state = toggleFavorite(state, '/downloads/fav-a');
  assert.deepEqual(state.favorites, ['/downloads/fav-b']);

  state = deleteRecentFolder(state, `/downloads/job-${MAX_RECENT_FOLDERS + 2}`);
  assert.equal(state.recent.length, MAX_RECENT_FOLDERS - 1);

  const roundtrip = decodeSavedFolders(JSON.stringify(state));
  assert.deepEqual(roundtrip, state);
});

test('extractReleaseGroup, quality/language resolution, and formatting helpers', () => {
  assert.equal(extractReleaseGroup('Harbor.S01E01.1080p.WEB-DL-NTb.mkv'), 'NTb');
  assert.equal(extractReleaseGroup('NoGroupFile.mkv'), '');
  assert.equal(suggestedDestination('/library/tv/Harbor/', 'Harbor.S01E01.mkv'), '/library/tv/Harbor/Harbor.S01E01.mkv');

  const qualities = [
    { value: 3, label: 'WEBDL-1080p' },
    { value: 5, label: 'HDTV-720p' },
  ];
  assert.equal(resolveQualityId('WEBDL-1080p', qualities), 3);
  assert.equal(resolveQualityId('hdtv 720p', qualities), 5);
  assert.equal(resolveQualityId('Unknown', qualities), null);

  const langs = [
    { value: 1, label: 'English' },
    { value: 2, label: 'French' },
  ];
  assert.deepEqual(resolveLanguageIds(['english', 'French', 'English'], langs), [1, 2]);

  assert.equal(
    formatEpisodeSelection(
      [
        { id: 10, season: 1, number: 1, title: 'Pilot' },
        { id: 11, season: 1, number: 2, title: 'Storm' },
      ],
      [11, 10],
    ),
    'S01E01, S01E02',
  );
  assert.equal(
    formatBitmaskLabels(1 | 8, [
      { value: 1, label: 'Freeleech' },
      { value: 8, label: 'Internal' },
    ]),
    'Freeleech, Internal',
  );
});

test('buildInteractiveImportRequest validates and emits TV multi-episode and Movie payloads', () => {
  const baseFile = { path: '/dl/Harbor.S01E01E02-NTb.mkv', relative_path: 'Harbor.S01E01E02-NTb.mkv', name: 'Harbor.S01E01E02-NTb.mkv' };
  const tvRow = {
    key: baseFile.path,
    file: baseFile,
    selected: true,
    parsedQualityName: 'WEBDL-1080p',
    parsedLanguages: ['English'],
    parsedReleaseGroup: 'NTb',
    matchNote: '',
    ownerId: 1,
    ownerTitle: 'Harbor',
    ownerPath: '/library/tv/Harbor',
    season: 1,
    episodeIds: [102, 101],
    qualityId: 3,
    languageIds: [1],
    releaseGroup: 'NTb',
    indexerFlags: 1 | 8,
    releaseType: 2,
    replaceExisting: true,
    status: 'ready',
    operationId: null,
    previewRequestKey: null,
    statusMessage: '',
  };

  assert.deepEqual(rowValidationErrors('tv', tvRow), []);
  assert.deepEqual(buildInteractiveImportRequest('tv', tvRow, 'hardlink', 'cand-1'), {
    target: { media_type: 'episode', id: 101 },
    source: '/dl/Harbor.S01E01E02-NTb.mkv',
    destination: '/library/tv/Harbor/Harbor.S01E01E02-NTb.mkv',
    mode: 'hardlink',
    episode_ids: [101, 102],
    quality_id: 3,
    languages: [1],
    release_group: 'NTb',
    indexer_flags: 9,
    release_type: 2,
    replace: true,
    download_id: 'cand-1',
  });

  const incompleteTv = { ...tvRow, season: null, episodeIds: [] };
  assert.equal(rowValidationErrors('tv', incompleteTv).length, 2);
  assert.equal(buildInteractiveImportRequest('tv', incompleteTv, 'copy'), null);

  const movieRow = {
    ...tvRow,
    file: { path: '/dl/Arrival.2016.mkv', relative_path: 'Arrival.2016.mkv', name: 'Arrival.2016.mkv' },
    ownerId: 7,
    ownerTitle: 'Arrival',
    ownerPath: '/library/movies/Arrival (2016)',
    season: null,
    episodeIds: [],
    indexerFlags: 32,
    releaseType: 1, // ignored for movies
    replaceExisting: false,
    selectionGen: 0,
  };
  assert.deepEqual(buildInteractiveImportRequest('movies', movieRow, 'move'), {
    target: { media_type: 'movie', id: 7 },
    source: '/dl/Arrival.2016.mkv',
    destination: '/library/movies/Arrival (2016)/Arrival.2016.mkv',
    mode: 'move',
    quality_id: 3,
    languages: [1],
    release_group: 'NTb',
    indexer_flags: 32,
  });
});

test('extractReleaseGroup ignores technical suffixes like WEB-DL and Blu-Ray while keeping real groups', () => {
  assert.equal(extractReleaseGroup('Harbor.S01E01.1080p.WEB-DL.mkv'), '');
  assert.equal(extractReleaseGroup('Arrival.2016.1080p.Blu-Ray.mkv'), '');
  assert.equal(extractReleaseGroup('Harbor.S01E01.1080p.WEB-DL-NTb.mkv'), 'NTb');
  assert.equal(extractReleaseGroup('Arrival.2016.2160p.REMUX-FraMeSToR.mkv'), 'FraMeSToR');
  assert.equal(extractReleaseGroup('Show.S01E01.1080p.x264-10bit.mkv'), '');
});

test('pending batch recovery distinguishes definite rejection from unknown outcomes and reconciles rows', () => {
  assert.equal(MAX_INTERACTIVE_IMPORT_BATCH, 100);
  assert.equal(isDefiniteAdmissionRejection(409), true);
  assert.equal(isDefiniteAdmissionRejection(400), true);
  assert.equal(isDefiniteAdmissionRejection(500), false);
  assert.equal(isDefiniteAdmissionRejection(undefined), false);

  const op1 = '00000000-0000-4000-8000-000000000001';
  const op2 = '00000000-0000-4000-8000-000000000002';
  const batch = decodePendingBatch(
    JSON.stringify({
      domain: 'tv',
      folder: '/downloads/pack',
      downloadId: '00000000-0000-4000-8000-000000000099',
      operations: [
        { operationId: op1, key: '/downloads/pack/ep1.mkv', fileName: 'ep1.mkv', destination: '/tv/Show/ep1.mkv' },
        { operationId: op2, key: '/downloads/pack/ep2.mkv', fileName: 'ep2.mkv', destination: '/tv/Show/ep2.mkv' },
        { operationId: 'not-a-uuid', key: '/bad', fileName: 'bad.mkv', destination: '/tv/bad.mkv' },
      ],
      recordedAt: '2026-12-01T00:00:00Z',
    }),
  );
  assert.equal(batch?.operations.length, 2);
  const outcomes = classifyReconciliation(batch, [
    { operation_id: op1, operation: { id: op1, status: 'complete', error_code: null, path_failure_code: null, recovery_required: false }, active_command: null },
    { operation_id: op2, operation: { id: op2, status: 'preview', error_code: null, path_failure_code: null, recovery_required: false }, active_command: null },
  ]);
  // A preview-only snapshot does not settle an in-flight admission HTTP request; it remains retained.
  assert.deepEqual(outcomes.map(o => [o.status, o.selected, o.category, o.keepOperationId]), [
    ['imported', false, 'complete', true],
    ['uncertain', false, 'preview_only', true],
  ]);

  // Absent server operation is explicitly classified not_found without auto-selecting.
  const missingOpOutcomes = classifyReconciliation(batch, [
    { operation_id: op1, operation: { id: op1, status: 'complete', error_code: null, path_failure_code: null, recovery_required: false }, active_command: null },
    { operation_id: op2, operation: null, active_command: null },
  ]);
  assert.deepEqual(missingOpOutcomes[1], {
    key: '/downloads/pack/ep2.mkv',
    operationId: op2,
    status: 'ready',
    selected: false,
    statusMessage: 'Operation not found on server; review before authorizing.',
    keepOperationId: false,
    category: 'not_found',
  });

  // Omitted, duplicated, or unrecognized server records remain inconclusive so caller retains pendingBatch.
  const partialOutcomes = classifyReconciliation(batch, [
    { operation_id: op1, operation: { id: op1, status: 'complete', error_code: null, path_failure_code: null, recovery_required: false }, active_command: null },
  ]);
  assert.deepEqual(partialOutcomes.map(o => [o.status, o.selected, o.category, o.keepOperationId]), [
    ['imported', false, 'complete', true],
    ['uncertain', false, 'inconclusive', true],
  ]);
  const unknownStatusOutcomes = classifyReconciliation(batch, [
    { operation_id: op1, operation: { id: op1, status: 'future_phase', error_code: null, path_failure_code: null, recovery_required: false }, active_command: null },
    { operation_id: op2, operation: { id: op2, status: 'preview', error_code: null, path_failure_code: null, recovery_required: false }, active_command: null },
  ]);
  assert.equal(unknownStatusOutcomes[0].category, 'inconclusive');
  assert.equal(unknownStatusOutcomes[0].status, 'uncertain');
  assert.equal(unknownStatusOutcomes[1].category, 'preview_only');

  // canonicalImportRequestKey distinguishes transfer modes so a Move preview can never match Copy.
  const moveReq = { target: { media_type: 'movie', id: 7 }, source: '/dl/a.mkv', destination: '/movies/a.mkv', mode: 'move' };
  const copyReq = { ...moveReq, mode: 'copy' };
  assert.notEqual(canonicalImportRequestKey(moveReq), canonicalImportRequestKey(copyReq));
  assert.equal(
    canonicalImportRequestKey({ ...copyReq, languages: [2, 1] }),
    canonicalImportRequestKey({ ...copyReq, languages: [1, 2] }),
  );

  // persistPendingBatch must return false when localStorage throws or fails readback, and true on round-trip.
  const prevStorage = globalThis.localStorage;
  try {
    const store = new Map();
    globalThis.localStorage = {
      getItem: k => (store.has(k) ? store.get(k) : null),
      setItem: (k, v) => {
        store.set(k, String(v));
      },
      removeItem: k => {
        store.delete(k);
      },
    };
    assert.equal(persistPendingBatch(batch), true);
    assert.equal(loadPendingBatch()?.operations.length, 2);
    // Cross-tab CAS guard rejects stale expectedRaw and reports conflict.
    const savedRaw = readPendingBatchRaw();
    assert.equal(savedRaw.ok, true);
    const staleWrite = persistPendingBatchChecked(null, null);
    assert.equal(staleWrite.ok, false);
    assert.equal(staleWrite.conflict, true);
    // Concurrent tab writing a second batch with expectedRaw=null cannot overwrite an existing pending batch.
    const concurrentOverwrite = persistPendingBatchChecked({ ...batch, folder: '/downloads/other' }, null);
    assert.equal(concurrentOverwrite.ok, false);
    assert.equal(concurrentOverwrite.conflict, true);
    const cleanClear = persistPendingBatchChecked(null, savedRaw.raw);
    assert.equal(cleanClear.ok, true);
    assert.equal(loadPendingBatch(), null);

    // Recovery-required reconciliation produces locked 'recovery' status so mode change cannot abandon it.
    assert.equal(isRowLocked('recovery'), true);
    assert.equal(isRowLocked('failed'), false);
    const recOutcomes = classifyReconciliation(batch, [
      { operation_id: op1, operation: { id: op1, status: 'staging', error_code: 'disk_full', path_failure_code: null, recovery_required: true }, active_command: null },
      { operation_id: op2, operation: { id: op2, status: 'complete', error_code: null, path_failure_code: null, recovery_required: false }, active_command: null },
    ]);
    assert.deepEqual(recOutcomes[0], {
      key: '/downloads/pack/ep1.mkv',
      operationId: op1,
      status: 'recovery',
      selected: false,
      statusMessage: 'Needs recovery (disk_full)',
      keepOperationId: true,
      category: 'recovery',
    });

    // Oversized payload is refused before touching storage.
    const huge = {
      ...batch,
      operations: [{ ...batch.operations[0], destination: 'x'.repeat(MAX_PENDING_BATCH_STORAGE_CHARS + 10) }],
    };
    assert.equal(persistPendingBatch(huge), false);

    // Storage quota error returns false so caller can refuse admission.
    globalThis.localStorage = {
      getItem: () => null,
      setItem: () => {
        throw new Error('QuotaExceededError');
      },
      removeItem: () => {},
    };
    assert.equal(persistPendingBatch(batch), false);
  } finally {
    if (prevStorage === undefined) delete globalThis.localStorage;
    else globalThis.localStorage = prevStorage;
  }
});

test('fetchAllSeasonEpisodes paginates beyond 500 episodes before marking season complete', async () => {
  const calls = [];
  const res = await fetchAllSeasonEpisodes(
    7,
    1,
    async (_seriesId, _season, offset) => {
      calls.push(offset);
      if (offset === 0) {
        return { ok: true, data: { total: 502, items: [{ id: 1, series_id: 7, season: 1, number: 1, title: 'Ep 1' }, { id: 2, series_id: 7, season: 1, number: 2, title: 'Ep 2' }] } };
      }
      return { ok: true, data: { total: 502, items: Array.from({ length: 500 }, (_, i) => ({ id: i + 3, series_id: 7, season: 1, number: i + 3, title: `Ep ${i + 3}` })) } };
    },
    () => true,
  );
  assert.deepEqual(calls, [0, 2]);
  assert.equal(res.complete, true);
  assert.equal(res.items.length, 502);

  const partial = await fetchAllSeasonEpisodes(
    7,
    1,
    async (_s, _se, offset) => (offset === 0 ? { ok: true, data: { total: 600, items: [{ id: 1, series_id: 7, season: 1, number: 1, title: 'Ep 1' }] } } : { ok: false }),
    () => true,
  );
  assert.equal(partial.complete, false);
  assert.deepEqual(partial.items, []);
});
