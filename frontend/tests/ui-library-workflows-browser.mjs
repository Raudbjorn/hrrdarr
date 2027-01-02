import { watchConfirms } from './playwright.mjs';
// Self-contained Playwright browser test covering:
// - ui.005 (Movie add defaults + TV individual per-season monitoring checkboxes)
// - ui.031 (TV) & ui.040 (Movie): multi-page selection & bulk editing across pages
// - ui.032 (TV) & ui.038 (Movie): clean slug routes (#/series/:slug, #/movies/:slug) + per-title History tab
// - cmd.009 & ui.045: Delete all series files confirmation command & editable scene_name (TV & Movies)
import assert from 'node:assert/strict';
import { launchChromium } from './playwright.mjs';
import { withMockApp, defaultUiConfig, emptyPage, fulfillJson } from './mock-app-harness.mjs';

const uuid = n => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const seriesDeleteCmdId = uuid(601);

const makeSeries = (id, title, year, tvdbId, fileCount = 1) => ({
  id, media_type: 'tv', metadata_id: null, title, year, tvdb_id: tvdbId, tmdb_id: null, imdb_id: null,
  path: `/tv/${title}`, poster: null, monitored: true, tag_ids: [], is_available: true,
  settings: { quality_profile_id: 1, profile_name: 'HD-1080p', series_type: 'standard', season_folder: true, use_scene_numbering: false, monitor_new_items: 'all', minimum_availability: null },
  statistics: { file_count: fileCount, known_size_file_count: fileCount, size_on_disk: fileCount * 1_000_000_000 },
  seasons: [{ number: 0, monitored: false }, { number: 1, monitored: true }],
  season_revision: 'rev-1',
});

const makeMovie = (id, title, year, tmdbId, fileCount = 1) => ({
  id, media_type: 'movies', metadata_id: null, title, year, tvdb_id: null, tmdb_id: tmdbId, imdb_id: 'tt0133093',
  path: `/movies/${title} (${year})`, poster: null, monitored: true, tag_ids: [], is_available: true,
  settings: { quality_profile_id: 2, profile_name: 'UHD-2160p', series_type: null, season_folder: null, use_scene_numbering: null, monitor_new_items: null, minimum_availability: 'released' },
  statistics: { file_count: fileCount, known_size_file_count: fileCount, size_on_disk: fileCount * 2_000_000_000 },
});

const state = {
  tv: [
    makeSeries(1, 'Breaking Bad', 2008, 81189, 2),
    makeSeries(2, 'Andor', 2022, 393189, 1),
    makeSeries(3, 'Severance', 2022, 371980, 1),
  ],
  movies: [
    makeMovie(1, 'The Matrix', 1999, 603, 1),
    makeMovie(2, 'Arrival', 2016, 329865, 1),
    makeMovie(3, 'Dune', 2021, 438631, 1),
  ],
  files: {
    tv: [
      { id: 11, series_id: 1, season_number: 1, release_type: 1, path: '/tv/Breaking Bad/S01E01.mkv', relative_path: 'S01E01.mkv', quality: { quality_id: 3, revision: null }, languages: [1], size: 1000, date_added: '2026-12-01T00:00:00Z', release_group: 'GRP', indexer_flags: 0, scene_name: 'Breaking.Bad.S01E01.1080p', media_info: null, custom_formats: [1], custom_format_score: 25, quality_cutoff_not_met: false },
      { id: 12, series_id: 1, season_number: 1, release_type: 1, path: '/tv/Breaking Bad/S01E02.mkv', relative_path: 'S01E02.mkv', quality: { quality_id: 3, revision: null }, languages: [1], size: 1000, date_added: '2026-12-01T00:00:00Z', release_group: 'GRP', indexer_flags: 0, scene_name: null, media_info: null, custom_formats: null, custom_format_score: null, quality_cutoff_not_met: false },
    ],
    movies: [
      { id: 21, movie_id: 1, edition: null, original_file_path: null, path: '/movies/The Matrix (1999)/The Matrix.mkv', relative_path: 'The Matrix.mkv', quality: { quality_id: 7, revision: null }, languages: [1], size: 2000, date_added: '2026-12-01T00:00:00Z', release_group: 'REMUX', indexer_flags: 0, scene_name: 'The.Matrix.1999.2160p', media_info: null, custom_formats: [1], custom_format_score: 50, quality_cutoff_not_met: false },
    ],
  },
  addedPayloads: [],
  editorPayloads: [],
  filePatches: [],
  seriesDeleteCalls: [],
  seriesDeleteCmd: null,
};

await withMockApp('library-workflows', () => launchChromium(), ({ route, req, url, pathname, method }) => {
  if (pathname === '/api/v1/config/ui') {
    return fulfillJson(route, defaultUiConfig({
      tv: { limit: 2, root_folder_id: 10, quality_profile_id: 1 },
      movies: { limit: 2, root_folder_id: 20, quality_profile_id: 2 },
    }));
  }
  const roots = pathname.match(/^\/api\/v1\/(tv|movies)\/root-folders$/);
  if (roots && method === 'GET') {
    const d = roots[1];
    return fulfillJson(route, { items: [{ id: d === 'tv' ? 10 : 20, media_type: d, path: d === 'tv' ? '/tv' : '/movies', observation: 'available', accessible: true, writable: true, free_space: 1000, total_space: 2000, unmapped_folders: [] }], total: 1, limit: 50, offset: 0 });
  }
  const profiles = pathname.match(/^\/api\/v1\/(tv|movies)\/quality-profiles$/);
  if (profiles && method === 'GET') {
    const d = profiles[1];
    const items = d === 'tv' ? [{ id: 1, name: 'HD-1080p' }, { id: 3, name: 'Anime-1080p' }] : [{ id: 2, name: 'UHD-2160p' }, { id: 4, name: 'HD-Bluray' }];
    return fulfillJson(route, { media_type: d, items, total: items.length, limit: 50, offset: 0 });
  }
  if (/^\/api\/v1\/(tv|movies)\/(tags|saved-filters)(\/detail)?$/.test(pathname)) return fulfillJson(route, []);
  if (/^\/api\/v1\/(tv|movies)\/config\/naming\/title-folder$/.test(pathname)) {
    const title = url.searchParams.get('title') || 'Title';
    const year = url.searchParams.get('year');
    return fulfillJson(route, { folder: year ? `${title} (${year})` : title });
  }
  if (pathname === '/api/v1/providers' || /^\/api\/v1\/(tv|movies)\/downloaded-scan-commands$/.test(pathname) || pathname === '/api/v1/metadata-refresh/commands') {
    return fulfillJson(route, emptyPage());
  }
  if (pathname === '/api/v1/metadata-refresh/schedules' || pathname.endsWith('/alternative-titles')) {
    return fulfillJson(route, []);
  }
  if (/^\/api\/v1\/tv\/scene-refresh\/\d+$/.test(pathname)) {
    return fulfillJson(route, { series_id: 4, status: 'idle', last_refreshed_at: null, last_error: null });
  }

  // Lookup & add (ui.005)
  if (pathname === '/api/v1/tv/series/lookup' && method === 'GET') {
    return fulfillJson(route, [{ media_type: 'tv', external_id: 999, title: 'Silo', year: 2023, imdb_id: null, overview: 'Bunker mystery.', studio: 'Apple', status: 'continuing', poster: null, library_id: null }]);
  }
  if (pathname === '/api/v1/tv/series/lookup/999' && method === 'GET') {
    return fulfillJson(route, { tvdb_id: 999, title: 'Silo', year: 2023, imdb_id: null, seasons: [0, 1, 2] });
  }
  if (pathname === '/api/v1/tv/series/lookup' && method === 'POST') {
    const body = req.postDataJSON();
    state.addedPayloads.push({ domain: 'tv', body });
    const created = makeSeries(4, 'Silo', 2023, 999, 0);
    state.tv.push(created);
    return fulfillJson(route, created, 201);
  }
  if (pathname === '/api/v1/movies/lookup' && method === 'GET') {
    return fulfillJson(route, [{ media_type: 'movies', external_id: 888, title: 'Interstellar', year: 2014, imdb_id: 'tt0816692', overview: 'Space voyage.', studio: 'Paramount', status: 'released', poster: null, library_id: null }]);
  }
  if (pathname === '/api/v1/movies/lookup' && method === 'POST') {
    const body = req.postDataJSON();
    state.addedPayloads.push({ domain: 'movies', body });
    const created = makeMovie(4, 'Interstellar', 2014, 888, 0);
    state.movies.push(created);
    return fulfillJson(route, created, 201);
  }

  // Library list, detail & bulk editor (ui.031, ui.032, ui.038, ui.040)
  for (const [domain, base] of [['tv', '/api/v1/tv/series'], ['movies', '/api/v1/movies']]) {
    if (pathname === base && method === 'GET') {
      const requestedLimit = Number(url.searchParams.get('limit') || 2);
      const limit = requestedLimit >= 200 ? requestedLimit : 2;
      const offset = Number(url.searchParams.get('offset') || 0);
      const q = (url.searchParams.get('q') || '').toLowerCase();
      const filtered = state[domain].filter(item => !q || item.title.toLowerCase().includes(q));
      return fulfillJson(route, { items: filtered.slice(offset, offset + limit), total: filtered.length, limit, offset });
    }
    if (pathname === `${base}/editor` && method === 'PUT') {
      const body = req.postDataJSON();
      state.editorPayloads.push({ domain, body });
      const updated = state[domain].filter(item => body.ids.includes(item.id)).map(item => {
        if (body.patch.quality_profile_id !== undefined) item.settings.quality_profile_id = body.patch.quality_profile_id;
        if (body.patch.minimum_availability !== undefined) item.settings.minimum_availability = body.patch.minimum_availability;
        if (body.patch.series_type !== undefined) item.settings.series_type = body.patch.series_type;
        if (body.patch.monitored !== undefined) item.monitored = body.patch.monitored;
        return item;
      });
      return fulfillJson(route, updated);
    }
    const detail = pathname.match(new RegExp(`^${base}/(\\d+)$`));
    if (detail && method === 'GET') {
      const found = state[domain].find(item => item.id === Number(detail[1]));
      return found ? fulfillJson(route, found) : fulfillJson(route, { error: { code: 'not_found', message: 'Not found' } }, 404);
    }
  }

  // Episodes, facts, credits, rename, metadata commands, search groups
  if (pathname === '/api/v1/episodes') return fulfillJson(route, { items: [{ id: 101, series_id: 1, season: 1, number: 1, title: 'Pilot', monitored: true, has_file: true, file_path: '/tv/Breaking Bad/S01E01.mkv', quality_name: 'WEBDL-1080p', air_date: '2008-01-20', air_date_utc: '2008-01-20T02:00:00Z', overview: 'Walter begins.' }], total: 1, limit: 25, offset: 0 });
  if (pathname.endsWith('/facts')) return fulfillJson(route, { movie_id: 1, overview: 'Simulation.', runtime: 136, certification: 'R', genres: ['Sci-Fi'], status: 'released', in_cinemas: '1999-03-31', digital_release: null, physical_release: null, studio: 'Warner', ratings: [], alternative_titles: [], collection: null, artwork: [] });
  if (pathname === '/api/v1/movies/credits') return fulfillJson(route, emptyPage(500));
  if (pathname === '/api/v1/tv/search/groups') return fulfillJson(route, []);
  if (pathname.includes('/rescan-commands')) return fulfillJson(route, method === 'POST' ? { commands: [] } : emptyPage());
  if (pathname.includes('/rename') || pathname.includes('/metadata/commands')) return fulfillJson(route, emptyPage());

  // Title history (ui.032, ui.038)
  if (pathname === '/api/v1/history') {
    const isTv = url.searchParams.get('media_type') === 'tv';
    return fulfillJson(route, {
      items: [{
        origin: 'native_import', id: isTv ? 'op-tv-1' : 'op-mv-1', event_type: 'file_imported',
        target: isTv ? { media_type: 'episode', id: 101 } : { media_type: 'movie', id: 1 },
        target_name: isTv ? { title: 'Breaking Bad', year: 2008, episodes: [{ season: 1, number: 1, title: 'Pilot' }] } : { title: 'The Matrix', year: 1999, episodes: [] },
        file: { media_type: isTv ? 'tv' : 'movies', id: isTv ? 11 : 21 },
        source: '/dl/file.mkv', destination: '/lib/file.mkv', size_bytes: 1024, sha256: 'a'.repeat(64),
        imported_at: '2026-12-10T10:00:00Z', import_anyway: false, custom_format_score: isTv ? 25 : 50, custom_formats: ['HDR'],
      }],
      total: 1, limit: 25, offset: 0,
    });
  }

  // Media files, catalogs, recycle bin, series-file-delete-commands (ui.045, cmd.009)
  const qDefs = pathname.match(/^\/api\/v1\/(tv|movies)\/quality-definitions$/);
  if (qDefs) return fulfillJson(route, [{ id: 1, media_type: qDefs[1], quality: { id: qDefs[1] === 'tv' ? 3 : 7, name: 'HD' }, title: qDefs[1] === 'tv' ? 'WEBDL-1080p' : 'Bluray-2160p', min_size: 1, preferred_size: 50, max_size: 100 }]);
  const cfSchema = pathname.match(/^\/api\/v1\/(tv|movies)\/custom-formats\/schema$/);
  if (cfSchema) return fulfillJson(route, { media_type: cfSchema[1], max_formats: 100, max_specifications: 25, conditions: [], presets: {}, choices: { language: [{ value: 1, label: 'English' }], indexer_flag: [{ value: 1, label: 'Freeleech' }], ...(cfSchema[1] === 'tv' ? { release_type: [{ value: 1, label: 'Single episode' }] } : {}) } });
  const filesList = pathname.match(/^\/api\/v1\/(tv|movies)\/files$/);
  if (filesList && method === 'GET') {
    const d = filesList[1];
    const ids = url.searchParams.get('file_ids')?.split(',').map(Number);
    const items = ids ? state.files[d].filter(f => ids.includes(f.id)) : state.files[d];
    return fulfillJson(route, { items, total: items.length, limit: 25, offset: 0 });
  }
  const fileDetail = pathname.match(/^\/api\/v1\/(tv|movies)\/files\/(\d+)$/);
  if (fileDetail) {
    const d = fileDetail[1], fid = Number(fileDetail[2]);
    const file = state.files[d].find(f => f.id === fid);
    if (!file) return fulfillJson(route, { error: { code: 'not_found', message: 'Not found' } }, 404);
    if (method === 'PUT') {
      const body = req.postDataJSON();
      state.filePatches.push({ domain: d, fileId: fid, body });
      if ('scene_name' in body) file.scene_name = body.scene_name;
    }
    return fulfillJson(route, file);
  }
  if (/^\/api\/v1\/(tv|movies)\/files\/\d+\/extras$/.test(pathname)) {
    const [, , , d, , id] = pathname.split('/');
    return fulfillJson(route, { media_type: d, owner_id: 1, file_id: Number(id), items: [] });
  }
  const recycle = pathname.match(/^\/api\/v1\/(tv|movies)\/recycle-bin$/);
  if (recycle) return fulfillJson(route, { media_type: recycle[1], revision: 1, recycle_bin: '/recycle', cleanup_days: 7 });
  if (pathname === '/api/v1/tv/series-file-delete-commands' && method === 'POST') {
    const body = req.postDataJSON();
    state.seriesDeleteCalls.push(body);
    const deleted = state.files.tv.length;
    state.files.tv = [];
    state.tv[0].statistics.file_count = 0;
    state.seriesDeleteCmd = { id: seriesDeleteCmdId, series_id: body.series_id, priority: body.priority || 'normal', status: 'succeeded', attempts: 1, next_attempt_at: 1, created_at: 1, started_at: 1, completed_at: 2, error_code: null, files_deleted: deleted };
    return fulfillJson(route, state.seriesDeleteCmd, 202);
  }
  if (pathname === `/api/v1/tv/series-file-delete-commands/${seriesDeleteCmdId}`) {
    return fulfillJson(route, state.seriesDeleteCmd);
  }
  return false;
}, async ({ page, origin, errors }) => {
  void watchConfirms(page);

  // 1. ui.005 (Movie defaults): saved default root (/movies) & quality profile (UHD-2160p)
  await page.goto(`${origin}/#/add/movies`);
  await page.getByLabel('Search catalogue', { exact: true }).fill('Interstellar');
  await page.getByRole('button', { name: 'Search', exact: true }).click();
  await page.getByRole('list', { name: 'Catalogue results' }).getByRole('button').first().click();
  const rootSelect = page.getByRole('combobox', { name: 'Library root', exact: true });
  const profileSelect = page.getByRole('combobox', { name: 'Quality profile for new title', exact: true });
  await rootSelect.locator('option[value="20"]').waitFor({ state: 'attached' });
  await profileSelect.locator('option[value="2"]').waitFor({ state: 'attached' });
  assert.equal(await rootSelect.inputValue(), '20');
  assert.equal(await profileSelect.inputValue(), '2');
  await page.getByRole('button', { name: 'Add to library', exact: true }).click();
  await page.getByText('Added to library. Import folder checked.').waitFor();
  assert.equal(state.addedPayloads[0].body.root_folder_id, 20);
  assert.equal(state.addedPayloads[0].body.settings.quality_profile_id, 2);

  // 2. ui.005 (TV per-season monitoring checkboxes)
  await page.goto(`${origin}/#/add/tv`);
  await page.getByLabel('Search catalogue', { exact: true }).fill('Silo');
  await page.getByRole('button', { name: 'Search', exact: true }).click();
  await page.getByRole('list', { name: 'Catalogue results' }).getByRole('button').first().click();
  const seasonPicker = page.getByRole('group', { name: 'Monitor individual seasons', exact: true });
  await seasonPicker.waitFor();
  assert.equal(await seasonPicker.getByLabel('Specials', { exact: true }).isChecked(), false);
  assert.equal(await seasonPicker.getByLabel('Season 1', { exact: true }).isChecked(), true);
  await seasonPicker.getByLabel('Specials', { exact: true }).check();
  await seasonPicker.getByLabel('Season 2', { exact: true }).uncheck();
  await page.getByRole('button', { name: 'Add to library', exact: true }).click();
  await page.getByText('Added to library. Import folder checked.').waitFor();
  const tvAdd = state.addedPayloads[1].body;
  assert.equal(tvAdd.settings.episode_monitor, undefined);
  assert.deepEqual(tvAdd.settings.seasons, [
    { number: 0, monitored: true },
    { number: 1, monitored: true },
    { number: 2, monitored: false },
  ]);

  // 3. ui.031 (TV) & ui.040 (Movie): multi-page selection & bulk editing across page 1 and page 2
  for (const [domain, hash, firstTitle, page2Title] of [
    ['tv', '#/tv/series', 'Breaking Bad', 'Severance'],
    ['movies', '#/movies', 'The Matrix', 'Dune'],
  ]) {
    await page.goto(`${origin}/${hash}`);
    const list = page.getByRole('complementary', { name: 'Library collection' });
    await list.getByLabel(`Select ${firstTitle}`, { exact: true }).check();
    await list.getByRole('button', { name: 'Next library page', exact: true }).click();
    await list.getByLabel(`Select ${page2Title}`, { exact: true }).check();
    await list.getByText('2 selected (1 on other pages)', { exact: true }).waitFor();
    await list.getByText('Edit selected titles', { exact: true }).click();
    const bulk = list.getByRole('group', { name: /2 selected/ });
    await bulk.getByRole('button', { name: 'Load profiles', exact: true }).click();
    await bulk.getByLabel('Quality profile').selectOption(domain === 'tv' ? '3' : '4');
    if (domain === 'tv') await bulk.getByLabel('Series type').selectOption('anime');
    else await bulk.getByLabel('Minimum availability').selectOption('in_cinemas');
    await bulk.getByRole('button', { name: 'Save selected titles', exact: true }).click();
    await page.getByText('Saved settings for 2 selected titles.', { exact: true }).waitFor();
  }
  assert.deepEqual(state.editorPayloads[0].body.ids, [1, 3]);
  assert.equal(state.editorPayloads[0].body.patch.series_type, 'anime');
  assert.deepEqual(state.editorPayloads[1].body.ids, [1, 3]);
  assert.equal(state.editorPayloads[1].body.patch.minimum_availability, 'in_cinemas');

  // 4. ui.032 (TV slug route + History tab) & ui.045 + cmd.009 (scene_name edit + Delete all series files)
  await page.goto(`${origin}/#/series/breaking-bad`);
  const detail = page.getByRole('article', { name: 'Library detail' });
  await detail.getByRole('heading', { name: 'Breaking Bad', exact: true }).waitFor();
  assert.equal(await detail.getByRole('link', { name: 'Permalink', exact: true }).getAttribute('href'), '#/series/breaking-bad');
  // Edit scene_name on TV file 11
  const filesRegion = detail.getByRole('region', { name: 'File metadata', exact: true });
  await filesRegion.getByRole('button', { name: 'Edit file 11', exact: true }).click();
  await filesRegion.getByLabel('Scene name action', { exact: true }).selectOption('set');
  await filesRegion.getByLabel('Scene name', { exact: true }).fill('Breaking.Bad.S01E01.REPACK.1080p');
  await filesRegion.getByRole('button', { name: 'Save file metadata', exact: true }).click();
  await filesRegion.getByText('Saved and read back metadata for 1 file.').waitFor();
  assert.equal(state.filePatches[0].body.scene_name, 'Breaking.Bad.S01E01.REPACK.1080p');
  // Delete all series files (cmd.009)
  await filesRegion.getByRole('button', { name: 'Delete all series files', exact: true }).click();
  await filesRegion.getByRole('alertdialog').getByText(/The series, seasons, and episode records will be kept/).waitFor();
  await filesRegion.getByRole('button', { name: 'Confirm delete all series files', exact: true }).click();
  await filesRegion.getByText('Deleted 2 series files. Series, seasons and episodes were kept.').waitFor();
  assert.equal(state.seriesDeleteCalls[0].series_id, 1);
  // Open TV per-title History tab
  await detail.getByRole('tab', { name: 'History', exact: true }).click();
  await detail.getByRole('region', { name: 'History for Breaking Bad', exact: true }).getByText('+25').waitFor();
  if (process.env.CAPTURE_LIBRARY_SHOT) {
    await page.screenshot({ path: process.env.CAPTURE_LIBRARY_SHOT, fullPage: true });
  }

  // 5. ui.038 (Movie slug route + History tab) & ui.045 (Movie scene_name clear)
  await page.goto(`${origin}/#/movies/the-matrix`);
  await detail.getByRole('heading', { name: 'The Matrix', exact: true }).waitFor();
  await filesRegion.getByRole('button', { name: 'Edit file 21', exact: true }).click();
  await filesRegion.getByLabel('Scene name action', { exact: true }).selectOption('clear');
  await filesRegion.getByRole('button', { name: 'Save file metadata', exact: true }).click();
  await filesRegion.getByText('Saved and read back metadata for 1 file.').waitFor();
  assert.equal(state.filePatches[1].body.scene_name, null);
  await detail.getByRole('tab', { name: 'History', exact: true }).click();
  await detail.getByRole('region', { name: 'History for The Matrix', exact: true }).getByText('+50').waitFor();

  assert.deepEqual(errors, []);
  console.log('PASS ui-library-workflows-browser.mjs (ui.005, ui.031, ui.032, ui.038, ui.040, ui.045, cmd.009)');
});
