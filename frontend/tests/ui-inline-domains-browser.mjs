import { watchConfirms } from './playwright.mjs';
// Self-contained Playwright browser test covering per-domain inline workflows (TV & Movies):
// - ui.026-027 & ui.042: Wanted per-row interactive search + interactive match overrides (target/quality/language)
// - ui.043: Manual import multi-episode selection & explicit replacement confirmation
// - ui.041: Naming inline examples & save (TV & Movies)
// - ui.044: Downloaded scan inline submission & status (TV & Movies)
// - ui.046: Rename preview & organize inline execution (TV & Movies)
// - ui.047: Auto-tagging inline condition setup & reapply preview (TV & Movies)
// - ui.048: RSS sync admission & receipt inspection (TV & Movies)
import assert from 'node:assert/strict';
import { launchChromium } from './playwright.mjs';
import { withMockApp, defaultUiConfig, emptyPage, fulfillJson } from './mock-app-harness.mjs';

const uuid = n => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const indexerId = uuid(801);
const clientId = uuid(802);
const tvResultId = uuid(811);
const mvResultId = uuid(812);
const renameCmdId = uuid(821);
const rssCmdId = uuid(831);
const rssCandId = uuid(832);

const indexer = {
  id: indexerId, revision: 1, name: 'Torznab Main', enabled: true, priority: 1, has_credentials: false,
  settings: { implementation: 'torznab', endpoint: 'http://127.0.0.1:9001', tv: { enable_rss: true, enable_automatic_search: true, enable_interactive_search: true, categories: [5000], anime_categories: [] }, movies: { enable_rss: true, enable_automatic_search: true, enable_interactive_search: true, categories: [2000] } },
};
const client = {
  id: clientId, revision: 1, name: 'qBit Main', enabled: true, priority: 1, has_credentials: false,
  settings: { implementation: 'qbittorrent', endpoint: 'http://127.0.0.1:8080', tv: { category: 'tv' }, movies: { category: 'movies' } },
};

const state = {
  searchCommands: new Map(),
  grabs: [],
  manualImports: [],
  namingSaves: [],
  scans: { tv: [], movies: [] },
  renames: [],
  autoTags: { tv: [], movies: [] },
  rssCommands: { tv: [], movies: [] },
};

const seriesItem = {
  id: 1, media_type: 'tv', metadata_id: null, title: 'Harbor', year: 2024, tvdb_id: 5001, tmdb_id: null, imdb_id: null,
  path: '/tv/Harbor', poster: null, monitored: true, tag_ids: [], is_available: true,
  settings: { quality_profile_id: 1, profile_name: 'HD', series_type: 'standard', season_folder: true, use_scene_numbering: false, monitor_new_items: 'all', minimum_availability: null },
  statistics: { file_count: 1, known_size_file_count: 1, size_on_disk: 1000 },
  seasons: [{ number: 1, monitored: true }], season_revision: 'r1',
};
const movieItem = {
  id: 1, media_type: 'movies', metadata_id: null, title: 'Arrival', year: 2016, tvdb_id: null, tmdb_id: 329865, imdb_id: 'tt2543164',
  path: '/movies/Arrival (2016)', poster: null, monitored: true, tag_ids: [], is_available: true,
  settings: { quality_profile_id: 1, profile_name: 'HD', series_type: null, season_folder: null, use_scene_numbering: null, monitor_new_items: null, minimum_availability: 'released' },
  statistics: { file_count: 1, known_size_file_count: 1, size_on_disk: 2000 },
};

await withMockApp('inline-domains', () => launchChromium(), ({ route, req, url, pathname, method }) => {
  if (pathname === '/api/v1/config/ui') return fulfillJson(route, defaultUiConfig());
  if (pathname === '/api/v1/providers') return fulfillJson(route, { items: [indexer, client], total: 2, limit: 25, offset: 0 });
  if (pathname.match(/^\/api\/v1\/providers\/([0-9a-f-]+)$/)) {
    const id = pathname.split('/').at(-1);
    return fulfillJson(route, id === indexerId ? indexer : client);
  }
  if (/^\/api\/v1\/(tv|movies)\/custom-formats$/.test(pathname)) return fulfillJson(route, []);
  if (/^\/api\/v1\/(tv|movies)\/languages$/.test(pathname)) return fulfillJson(route, [{ value: 1, label: 'English' }, { value: 2, label: 'French' }]);
  const qDefs = pathname.match(/^\/api\/v1\/(tv|movies)\/quality-definitions$/);
  if (qDefs) return fulfillJson(route, [{ id: 1, media_type: qDefs[1], quality: { id: 3, name: 'WEBDL-1080p' }, title: 'WEBDL-1080p', min_size: 1, preferred_size: 10, max_size: 100 }]);
  const cfSchema = pathname.match(/^\/api\/v1\/(tv|movies)\/custom-formats\/schema$/);
  if (cfSchema) return fulfillJson(route, { media_type: cfSchema[1], max_formats: 100, max_specifications: 25, conditions: [], presets: {}, choices: { language: [{ value: 1, label: 'English' }], indexer_flag: [{ value: 1, label: 'Freeleech' }], ...(cfSchema[1] === 'tv' ? { release_type: [{ value: 1, label: 'Single' }] } : {}) } });
  if (/^\/api\/v1\/(tv|movies)\/quality-profiles$/.test(pathname)) return fulfillJson(route, { media_type: pathname.includes('/tv/') ? 'tv' : 'movies', items: [{ id: 1, name: 'HD' }], total: 1, limit: 50, offset: 0 });
  if (/^\/api\/v1\/(tv|movies)\/(saved-filters|tags\/detail)$/.test(pathname)) return fulfillJson(route, []);
  if (/^\/api\/v1\/(tv|movies)\/tags$/.test(pathname)) return fulfillJson(route, [{ id: 1, media_type: pathname.includes('/tv/') ? 'tv' : 'movies', label: 'auto-tag' }]);
  if (pathname === '/api/v1/tv/series') return fulfillJson(route, { items: [seriesItem], total: 1, limit: 25, offset: 0 });
  if (pathname === '/api/v1/tv/series/1') return fulfillJson(route, seriesItem);
  if (pathname === '/api/v1/movies') return fulfillJson(route, { items: [movieItem], total: 1, limit: 25, offset: 0 });
  if (pathname === '/api/v1/movies/1') return fulfillJson(route, movieItem);
  if (pathname === '/api/v1/episodes') {
    return fulfillJson(route, {
      items: [
        { id: 101, series_id: 1, season: 1, number: 1, title: 'Pilot', monitored: true, has_file: true, file_path: '/tv/Harbor/S01E01.mkv', quality_name: 'WEBDL-1080p', air_date: '2024-01-01', air_date_utc: '2024-01-01T00:00:00Z', overview: null },
        { id: 102, series_id: 1, season: 1, number: 2, title: 'Storm', monitored: true, has_file: false, file_path: null, quality_name: null, air_date: '2024-01-08', air_date_utc: '2024-01-08T00:00:00Z', overview: null },
      ],
      total: 2, limit: 25, offset: 0,
    });
  }
  if (pathname === '/api/v1/history') return fulfillJson(route, emptyPage(10));
  if (pathname === '/api/v1/movies/1/facts') return fulfillJson(route, { movie_id: 1, metadata_id: 1, title:'Arrival', collections:[], tags:[], overview: 'First contact.', runtime: 116, certification: 'PG-13', genres: ['Sci-Fi'], status: 'released', in_cinemas: '2016-11-11', digital_release: null, physical_release: null, studio: 'Paramount', ratings: [], alternative_titles: [], collection: null, artwork: [] });
  if (pathname === '/api/v1/movies/credits') return fulfillJson(route, emptyPage(500));
  if (pathname === '/api/v1/tv/search/groups') return fulfillJson(route, []);
  if (pathname.includes('/metadata-refresh/commands') || pathname.includes('/rescan-commands')) return fulfillJson(route, method === 'POST' ? { commands: [] } : emptyPage());
  if (pathname === '/api/v1/metadata-refresh/schedules' || pathname.endsWith('/alternative-titles')) return fulfillJson(route, []);
  if (/^\/api\/v1\/tv\/scene-refresh\/\d+$/.test(pathname)) return fulfillJson(route, { series_id: 1, status: 'idle', last_refreshed_at: null, last_error: null });
  if (/^\/api\/v1\/(tv|movies)\/files$/.test(pathname)) return fulfillJson(route, emptyPage());

  // Wanted + interactive search + match overrides (ui.026-027, ui.042)
  const wanted = pathname.match(/^\/api\/v1\/(tv|movies)\/wanted\/(missing|cutoff)$/);
  if (wanted) {
    const d = wanted[1], kind = wanted[2];
    const item = d === 'tv'
      ? { target: { media_type: 'episode', id: 102 }, series_id: 1, series_title: 'Harbor', series_type: 'standard', season: 1, number: 2, absolute_episode_number: null, scene_season_number: null, scene_episode_number: null, title: 'Storm', monitored: true, effective_monitored: true, series_monitored: true, season_monitored: true, air_date_utc: '2024-01-08T00:00:00Z', last_search_time: null, last_search_source: null, file: null, cutoff: null, held_by: null }
      : { target: { media_type: 'movie', id: 1 }, title: 'Arrival', year: 2016, monitored: true, availability: 'available', minimum_availability: 'released', in_cinemas: '2016-11-11', digital_release: null, physical_release: null, last_search_time: null, last_search_source: null, file: null, cutoff: null, held_by: null };
    return fulfillJson(route, { media_type: d, kind, items: [item], total: 1, limit: 50, offset: 0, sort: d === 'tv' ? 'air_date' : 'title', direction: 'asc', monitored: 'monitored', evaluated_at: 1, diagnostics: {} });
  }
  if (pathname === '/api/v1/search/commands' && method === 'GET') {
    const mt = url.searchParams.get('media_type');
    const tid = url.searchParams.get('target_id');
    const items = [...state.searchCommands.values()].filter(
      c => (!mt || c.target.media_type === mt) && (!tid || String(c.target.id) === tid),
    );
    return fulfillJson(route, { items, total: items.length, limit: 25, offset: 0 });
  }
  if (pathname === '/api/v1/search/commands' && method === 'POST') {
    const body = req.postDataJSON();
    const cmd = { id: body.request_id, mode: body.mode, target: body.target, indexer_id: body.indexer_id, indexer_name: 'Torznab Main', status: 'succeeded', attempts: 1, created_at: 1700000000, fetch_complete: true, fetched: 1, error_code: null, selected_candidate_id: null, selected_candidate_status: null, selected_candidate_error_code: null, selected_candidate_reasons: [], selected_client_id: null, selected_client_name: null, selected_client_attempts: [] };
    state.searchCommands.set(cmd.id, cmd);
    return fulfillJson(route, cmd, 202);
  }
  const searchOne = pathname.match(/^\/api\/v1\/search\/commands\/([0-9a-f-]+)$/);
  if (searchOne) return fulfillJson(route, state.searchCommands.get(searchOne[1]));
  const searchRes = pathname.match(/^\/api\/v1\/search\/commands\/([0-9a-f-]+)\/results$/);
  if (searchRes) {
    const cmd = state.searchCommands.get(searchRes[1]);
    const isTv = cmd.target.media_type === 'episode';
    return fulfillJson(route, {
      items: [{
        id: isTv ? tvResultId : mvResultId, command_id: cmd.id, expires_at: 2100000000, selected_candidate_id: cmd.selected_candidate_id,
        metadata: { title: isTv ? 'Harbor.S01E01E02.UnknownQual' : 'Arrival.2016.UnknownQual', published_at: '2026-12-01T00:00:00Z', size_bytes: 1000, seeders: 5, leechers: 1, peers: 6, categories: [] },
        decision: { disposition: 'reject', target: null, quality_id: null, parsed: null, reasons: ['quality_not_allowed'], held_by: null, not_before: null, custom_formats: null, preference: [[[1, 0, 1, 0], true, 0, 0, 0], ''] },
      }],
      total: 1, limit: 25, offset: 0,
    });
  }
  const grabMatch = pathname.match(/^\/api\/v1\/search\/results\/([0-9a-f-]+)\/grab$/);
  if (grabMatch && method === 'POST') {
    const body = req.postDataJSON();
    state.grabs.push({ id: grabMatch[1], body });
    const candId = uuid(900 + state.grabs.length);
    for (const cmd of state.searchCommands.values()) cmd.selected_candidate_id = candId;
    return fulfillJson(route, { id: candId, origin: { kind: 'search', mode: 'interactive', command_id: uuid(1) }, status: 'pending' }, 202);
  }

  // Manual import multi-episode + replacement (ui.043)
  if (pathname === '/api/v1/imports' && method === 'POST') {
    const body = req.postDataJSON();
    state.manualImports.push(body);
    return fulfillJson(route, { id: uuid(950 + state.manualImports.length), target: body.target, status: 'preview', message: 'Preview ready', error_code: null, path_failure_code: null, recovery_required: false }, 201);
  }
  if (pathname === '/api/v1/manual-import/commands/reconcile' && method === 'POST') {
    const { operation_ids } = req.postDataJSON();
    return fulfillJson(route, operation_ids.map((opId, i) => ({ operation_id: opId, operation: { id: opId, target: state.manualImports[i]?.target ?? { media_type: 'episode', id: 101 }, status: 'preview', message: 'Preview ready', error_code: null, path_failure_code: null, recovery_required: false }, active_command: null })));
  }

  // Naming (ui.041)
  const naming = pathname.match(/^\/api\/v1\/(tv|movies)\/config\/naming$/);
  if (naming) {
    const d = naming[1];
    if (method === 'PUT') {
      const body = req.postDataJSON();
      state.namingSaves.push({ domain: d, body });
      return fulfillJson(route, { ...body, revision: body.revision + 1 });
    }
    return fulfillJson(route, d === 'tv'
      ? { revision: 1, rename_enabled: true, replace_illegal_characters: true, colon_replacement: 'delete', custom_colon_replacement: null, standard_episode_format: '{Series Title} - S{season:00}E{episode:00}', daily_episode_format: null, anime_episode_format: null, series_folder_format: '{Series Title}', season_folder_format: 'Season {season:00}', specials_folder_format: 'Specials', multi_episode_style: 0 }
      : { revision: 1, rename_enabled: true, replace_illegal_characters: true, colon_replacement: 'delete', custom_colon_replacement: null, standard_movie_format: '{Movie Title} ({Release Year})', movie_folder_format: '{Movie Title} ({Release Year})' });
  }
  if (/^\/api\/v1\/(tv|movies)\/config\/naming\/examples$/.test(pathname)) {
    const d = pathname.includes('/tv/') ? 'tv' : 'movies';
    return fulfillJson(route, d === 'tv'
      ? { standard_episode_format: 'Harbor - S01E01.mkv', daily_episode_format: null, anime_episode_format: null, series_folder_format: 'Harbor', season_folder_format: 'Season 01', specials_folder_format: 'Specials', multi_episode_examples: [] }
      : { standard_movie_format: 'Arrival (2016).mkv', movie_folder_format: 'Arrival (2016)' });
  }

  // Downloaded scan (ui.044)
  const scanCmds = pathname.match(/^\/api\/v1\/(tv|movies)\/downloaded-scan-commands$/);
  if (scanCmds) {
    const d = scanCmds[1];
    if (method === 'POST') {
      const body = req.postDataJSON();
      const cmd = {
        id: body.id, media_type: d, path: body.path, mode: body.mode, priority: body.priority,
        status: 'succeeded', phase: 'settled', outcome: 'success', cancel_requested: false,
        inventory_revision: 1, attempts: 1,
        counts: { entries: 1, ready: 0, importing: 0, imported: 1, already_imported: 0, rejected: 0, failed: 0, cancelled: 0, recovery_required: 0 },
        successor_allowed: false, supersedes_command_id: null, successor_command_id: null,
        tracking: 'untracked', source: 'found', error_code: null, held_by: null,
        completed_at: 1700000002, created_at: 1700000000, next_attempt_at: 1700000000,
        receipt_id: null, predecessor_operation_id: null,
        coverage: { state: 'untracked', expected: 0, covered: 0, missing: 0 },
        cleanup: { state: 'not_needed', phase: null, reason: null, removed: 0, error_code: null, resume_generation: 0, resume_requested: false, recovery_required: false },
        tracked: null,
      };
      state.scans[d].unshift(cmd);
      return fulfillJson(route, cmd, 202);
    }
    return fulfillJson(route, { items: state.scans[d], total: state.scans[d].length, limit: 10, offset: 0 });
  }
  const scanOne = pathname.match(/^\/api\/v1\/(tv|movies)\/downloaded-scan-commands\/([0-9a-f-]+)(\/children)?$/);
  if (scanOne) {
    const [, d, id, children] = scanOne;
    if (children) return fulfillJson(route, emptyPage(25));
    return fulfillJson(route, state.scans[d].find(s => s.id === id));
  }

  // Rename preview & organize (ui.046)
  if (pathname === '/api/v1/tv/rename-preview') {
    return fulfillJson(route, { series_id: 1, naming_revision: 1, rename_enabled: true, files_considered: 1, unchanged_count: 0, unavailable_count: 0, items: [{ episode_file_id: 11, season_number: 1, episode_numbers: [1], existing_path: 'S01E01.mkv', new_path: 'Season 01/Harbor - S01E01.mkv', status: 'change', reasons: [] }] });
  }
  if (pathname === '/api/v1/movies/rename-preview') {
    return fulfillJson(route, { movie_id: 1, naming_revision: 1, rename_enabled: true, standard_movie_format: '{Movie Title} ({Release Year})', files_considered: 1, unchanged_count: 0, unavailable_count: 0, items: [{ movie_file_id: 21, existing_path: 'old.mkv', new_path: 'Arrival (2016).mkv', status: 'change', reasons: [] }] });
  }
  if (/^\/api\/v1\/(tv|movies)\/rename-folder-preview$/.test(pathname)) {
    const d = pathname.includes('/tv/') ? 'tv' : 'movies';
    return fulfillJson(route, { media_type: d, naming_revision: 1, folder_format: '{Title}', ids: [1], unchanged_count: 1, items: [] });
  }
  if (pathname === '/api/v1/rename/commands' && method === 'POST') {
    const body = req.postDataJSON();
    state.renames.push(body);
    return fulfillJson(route, { id: renameCmdId, name: body.name, target: body.target, status: 'succeeded', attempts: 1, created_at: 1, started_at: 1, completed_at: 2, next_attempt_at: 1, error_code: null, items_renamed: 1, items_unchanged: 0, items_failed: 0, bounded: false }, 202);
  }
  if (pathname === `/api/v1/rename/commands/${renameCmdId}`) {
    const last = state.renames.at(-1);
    return fulfillJson(route, { id: renameCmdId, name: last?.name ?? 'rename_files', target: last?.target ?? { media_type: 'tv', series_ids: [1], movie_ids: [], file_ids: [11] }, status: 'succeeded', attempts: 1, created_at: 1, started_at: 1, completed_at: 2, next_attempt_at: 1, error_code: null, items_renamed: 1, items_unchanged: 0, items_failed: 0, bounded: false, items: [] });
  }

  // AutoTagging (ui.047)
  const autoSchema = pathname.match(/^\/api\/v1\/(tv|movies)\/autotagging\/schema$/);
  if (autoSchema) {
    return fulfillJson(route, [{ implementation: 'genre', label: 'Genres', description: 'Match genres', fields: [{ name: 'value', label: 'Genres', kind: 'text_list', required: true, options: [] }] }]);
  }
  const autoReapply = pathname.match(/^\/api\/v1\/(tv|movies)\/autotagging\/reapply$/);
  if (autoReapply && method === 'GET') return fulfillJson(route, { revision: 'r1', through_id: 1, total: 1, rules: state.autoTags[autoReapply[1]] });
  const autoList = pathname.match(/^\/api\/v1\/(tv|movies)\/autotagging$/);
  if (autoList) {
    const d = autoList[1];
    if (method === 'POST') {
      const body = req.postDataJSON();
      const created = {
        id: state.autoTags[d].length + 1, media_type: d, name: body.name,
        remove_tags_automatically: body.remove_tags_automatically, tag_ids: body.tag_ids,
        specifications: body.specifications.map((s, i) => ({ id: i + 1, ...s })),
      };
      state.autoTags[d].push(created);
      return fulfillJson(route, created, 201);
    }
    return fulfillJson(route, state.autoTags[d]);
  }

  // RSS (ui.048)
  if (pathname === '/api/v1/rss/schedules') return fulfillJson(route, []);
  if (pathname === '/api/v1/rss/commands' && method === 'GET') {
    const d = url.searchParams.get('media_type') || 'tv';
    return fulfillJson(route, { items: state.rssCommands[d], total: state.rssCommands[d].length, limit: 25, offset: 0 });
  }
  if (pathname === '/api/v1/rss/commands' && method === 'POST') {
    const body = req.postDataJSON();
    const d = body.target.media_type;
    const cmd = { id: rssCmdId, target: body.target, status: 'succeeded', attempts: 1, created_at: 1, started_at: 1, completed_at: 2, next_attempt_at: 1, error_code: null, fetched: 2, evaluated: 2, rejected: 1, pending: 0, observed: 1, uncertain: 0 };
    state.rssCommands[d].unshift(cmd);
    return fulfillJson(route, cmd, 202);
  }
  if (pathname === '/api/v1/rss/candidates') {
    const d = url.searchParams.get('media_type') || 'tv';
    return fulfillJson(route, {
      items: [{
        id: rssCandId, origin: { kind: 'rss', command_id: rssCmdId }, command_id: rssCmdId,
        source: { media_type: d, indexer_id: indexerId, indexer_revision: 1, selection_kind: 'default', client_id: clientId, client_revision: 1 },
        indexer_name: 'Torznab Main', client_name: 'qBit Main',
        title: d === 'tv' ? 'Harbor.S01E02.Rejected' : 'Arrival.2016.Rejected',
        target: d === 'tv' ? { media_type: 'tv', series_id: 1, episode_ids: [102] } : { media_type: 'movies', movie_id: 1 },
        target_name: { title: d === 'tv' ? 'Harbor' : 'Arrival', year: d === 'tv' ? 2024 : 2016, episodes: [] },
        status: 'rejected', reasons: ['quality_not_allowed'], not_before: null, attempts: 1, created_at: 1, updated_at: 2, error_code: null, queue_grab_requested: false, client_attempts: [],
      }],
      total: 1, limit: 25, offset: 0,
    });
  }
  return false;
}, async ({ page, origin, errors }) => {
  void watchConfirms(page);

  // 1. ui.026-027 & ui.042: Wanted per-row interactive search + interactive match overrides (TV & Movies)
  await page.goto(`${origin}/#/wanted/missing`);
  for (const [domain, btnName, releaseName] of [
    ['tv', 'Interactive search for Harbor S01E02 Storm', 'Harbor.S01E01E02.UnknownQual'],
    ['movies', 'Interactive search for Arrival (2016)', 'Arrival.2016.UnknownQual'],
  ]) {
    if (domain === 'movies') await page.getByRole('navigation', { name: 'Wanted media type' }).getByRole('button', { name: 'Movies', exact: true }).click();
    await page.getByRole('button', { name: btnName, exact: true }).click();
    const grabPanel = page.getByRole('region', { name: 'Release search', exact: true });
    // Opening interactive search from Wanted auto-runs across all enabled indexers.
    await grabPanel.getByRole('button', { name: `Override match for ${releaseName}`, exact: true }).click();
    const overrideForm = grabPanel.getByRole('form', { name: 'Override match and grab', exact: true });
    await overrideForm.getByLabel(/Override target/).check();
    // Pick library targets by title and season. The request assertions below still check exact IDs.
    await overrideForm.getByPlaceholder('Search your library').fill(domain==='tv'?'Harbor':'Arrival');
    await overrideForm.getByRole('button',{name:domain==='tv'?'Harbor (2024)':'Arrival (2016)'}).click();
    if (domain === 'tv') {
      await overrideForm.getByLabel(/^Season/).selectOption({label:'1'});
      await overrideForm.getByLabel('E1 Pilot').check();
      await overrideForm.getByLabel('E2 Storm').check();
    }
    await overrideForm.getByLabel('Override quality').selectOption('3');
    await overrideForm.getByLabel('English', { exact: true }).check();
    await overrideForm.getByRole('button', { name: 'Download with overrides', exact: true }).click();
    await grabPanel.getByText(/Download selection recorded/).waitFor();
    await page.getByRole('button', { name: 'Close interactive search', exact: true }).click();
  }
  // Both offers are rejected for quality, so the grab must explicitly authorize that override.
  assert.deepEqual(state.grabs[0].body, { should_override: true, target: { media_type: 'tv', series_id: 1, episode_ids: [101, 102] }, quality_id: 3, languages: [1] });
  assert.deepEqual(state.grabs[1].body, { should_override: true, target: { media_type: 'movies', movie_id: 1 }, quality_id: 3, languages: [1] });

  // 2. ui.043 (TV & Movies): Manual import multi-episode selection + replacement confirmation
  // + ui.044 (Downloaded scan) + ui.046 (Rename preview & organize) on TV and Movies
  for (const [domain, hash, replaceBtn, previewBtn] of [
    ['tv', '#/tv/series/1', 'Replace Pilot file', 'Preview renames'],
    ['movies', '#/movies/1', 'Replace movie file', 'Preview filenames'],
  ]) {
    await page.goto(`${origin}/${hash}`);
    const detail = page.getByRole('article', { name: 'Library detail' });
    // ui.046 Rename preview & organize
    await detail.getByRole('button', { name: previewBtn, exact: true }).click();
    await detail.getByRole('button', { name: 'Rename selected (1)', exact: true }).click();
    await detail.getByText('Rename finished. 1 renamed, 0 unchanged, 0 failed').waitFor();
    // ui.043 Manual import (multi-episode on TV + replace on both)
    await detail.getByRole('button', { name: replaceBtn, exact: true }).click();
    const imp = page.getByRole('region', { name: 'Manual import', exact: true });
    await imp.getByLabel('Source file').fill(`/dl/${domain}.mkv`);
    await imp.getByLabel('Destination file').fill(`/${domain}/dest.mkv`);
    if (domain === 'tv') await imp.getByLabel(/S01E02 · Storm/).check();
    await imp.getByLabel('Replace existing file if present', { exact: true }).check();
    // The previous domain's preview notice can still be visible while confirmation is pending.
    const preview = page.waitForResponse(r => r.url() === origin + '/api/v1/imports' && r.request().method() === 'POST');
    await imp.getByRole('button', { name: 'Preview import', exact: true }).click();
    await preview;
    await imp.getByText('Preview added.').waitFor();
    // ui.044 Downloaded scan
    const scanDetails = page.locator('details', { hasText: 'Downloaded scan' });
    if (!(await scanDetails.evaluate(el => el.open))) await scanDetails.locator('summary').click();
    await scanDetails.getByLabel('Downloaded file or folder', { exact: true }).fill(`/dl/${domain}-folder`);
    await scanDetails.getByRole('button', { name: 'Scan and import', exact: true }).click();
    await scanDetails.getByRole('button', { name: new RegExp(`/dl/${domain}-folder`) }).waitFor();
    await page.waitForFunction(() => {
      const btn = [...document.querySelectorAll('button')].find(b => b.textContent?.trim() === 'Scan and import');
      return !!btn && !btn.disabled;
    });
  }
  assert.deepEqual(state.manualImports[0].episode_ids, [101, 102]);
  assert.equal(state.manualImports[0].replace, true);
  assert.equal(state.manualImports[1].replace, true);
  assert.equal(state.renames.length, 2);
  assert.equal(state.scans.tv.length, 1);
  assert.equal(state.scans.movies.length, 1);

  // 3. ui.041: Naming inline examples & save (TV & Movies)
  await page.goto(`${origin}/#/settings/naming`);
  await page.getByText('Example: Harbor - S01E01.mkv', { exact: true }).waitFor();
  await page.getByLabel('Standard episode format').fill('{Series Title} - S{season:00}E{episode:00} - {Episode Title}');
  await page.getByRole('button', { name: 'Save naming settings', exact: true }).click();
  await page.getByRole('navigation', { name: 'Naming domain' }).getByRole('button', { name: 'Movies', exact: true }).click();
  await page.getByText('Example: Arrival (2016).mkv', { exact: true }).waitFor();
  await page.getByLabel('Standard movie format').fill('{Movie Title} ({Release Year}) {Edition Tags}');
  await page.getByRole('button', { name: 'Save naming settings', exact: true }).click();
  assert.equal(state.namingSaves.length, 2);

  // 4. ui.047: Auto-tagging inline condition configuration & preview reapply (TV & Movies)
  await page.goto(`${origin}/#/settings/autotagging`);
  const auto = page.getByRole('region', { name: 'Auto tagging settings', exact: true });
  for (const domain of ['tv', 'movies']) {
    if (domain === 'movies') await auto.getByRole('button', { name: 'Movies', exact: true }).click();
    await auto.getByRole('button', { name: 'New rule', exact: true }).click();
    await auto.getByLabel('Rule name', { exact: true }).fill(`Rule ${domain}`);
    await auto.getByLabel('auto-tag', { exact: true }).check();
    const spec1 = auto.getByRole('group', { name: 'Specification 1', exact: true });
    await spec1.getByLabel('Specification name', { exact: true }).fill('Sci-Fi match');
    await spec1.getByRole('textbox', { name: /Genres/ }).fill('Sci-Fi');
    await auto.getByRole('button', { name: 'Create rule', exact: true }).click();
    await auto.getByRole('button', { name: 'Preview reapply', exact: true }).click();
    await auto.getByRole('button', { name: /Reapply to 1/ }).waitFor();
  }
  assert.equal(state.autoTags.tv.length, 1);
  assert.equal(state.autoTags.movies.length, 1);

  // 5. ui.048: RSS sync & receipt inspection (TV & Movies)
  await page.goto(`${origin}/#/system/rss`);
  const rss = page.getByRole('region', { name: 'RSS automation', exact: true });
  for (const [domain, title] of [['tv', 'Harbor.S01E02.Rejected'], ['movies', 'Arrival.2016.Rejected']]) {
    if (domain === 'movies') await rss.getByLabel('RSS media').selectOption('movies');
    await rss.getByLabel('RSS indexer').selectOption(indexerId);
    await rss.getByRole('button', { name: 'Run RSS now', exact: true }).click();
    await rss.getByText('RSS run requested.').waitFor();
    await rss.getByText(title).waitFor();
  }
  assert.equal(state.rssCommands.tv.length, 1);
  assert.equal(state.rssCommands.movies.length, 1);

  assert.deepEqual(errors, []);
  console.log('PASS ui-inline-domains-browser.mjs (ui.026-027, ui.041, ui.042, ui.043, ui.044, ui.046, ui.047, ui.048)');
});
