import assert from 'node:assert/strict';
import test from 'node:test';
import {
  addRecentFolder,
  buildInteractiveImportRequest,
  decodeSavedFolders,
  deleteRecentFolder,
  extractReleaseGroup,
  formatBitmaskLabels,
  formatEpisodeSelection,
  MAX_RECENT_FOLDERS,
  normalizeFolderPath,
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
