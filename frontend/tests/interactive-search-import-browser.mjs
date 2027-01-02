import { watchConfirms } from './playwright.mjs';
// Self-contained Playwright + axe-core browser test for issue #892:
// - Unified auto-running interactive search across TV & Movie detail, Wanted, and Calendar
// - Multi-indexer automatic search and search-on-add
// - RankedReleases sortable/filterable Protocol, Languages, IndexerFlags, History, CF score/badges,
//   accessible Rejection-icon/popover column, and custom release filters
// - Visual <dialog> InteractiveImportModal with folder browsing, recent/favorite folders,
//   batch multi-file table with inline Series/Movie, Season, Episode(s), Quality, Language,
//   ReleaseGroup, IndexerFlags, ReleaseType pickers, launched from Library detail
//   (Manage Episodes / Manage Files), Queue, and Wanted
// - PathPicker wired into the remaining 5 server path inputs
// - axe-core WCAG 2.2 AA accessibility audits (light + dark themes) for TV & Movie flows
import assert from 'node:assert/strict';
import axe from 'axe-core';
import { launchChromium } from './playwright.mjs';
import { withMockApp, defaultUiConfig, emptyPage, fulfillJson } from './mock-app-harness.mjs';

const uuid = n => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const idxTorrentId = uuid(101);
const idxUsenetId = uuid(102);
const clientId = uuid(103);

const idxTorrent = { id: idxTorrentId, revision: 1, name: 'Tracker Torrent', enabled: true, priority: 1, has_credentials: false, settings: { implementation: 'torznab', endpoint: 'http://127.0.0.1:9101', tv: { enable_rss: true, enable_automatic_search: true, enable_interactive_search: true, categories: [5030], anime_categories: [] }, movies: { enable_rss: true, enable_automatic_search: true, enable_interactive_search: true, categories: [2030] } } };
const idxUsenet = { id: idxUsenetId, revision: 1, name: 'Indexer Usenet', enabled: true, priority: 2, has_credentials: false, settings: { implementation: 'newznab', endpoint: 'http://127.0.0.1:9102', tv: { enable_rss: true, enable_automatic_search: true, enable_interactive_search: true, categories: [5030], anime_categories: [] }, movies: { enable_rss: true, enable_automatic_search: true, enable_interactive_search: true, categories: [2030] } } };
const qbitClient = { id: clientId, revision: 1, name: 'qBit Local', enabled: true, priority: 1, has_credentials: false, settings: { implementation: 'qbittorrent', endpoint: 'http://127.0.0.1:8080', tv: { category: 'tv', imported_category: null, recent_priority: 0, older_priority: 0, tags: [] }, movies: { category: 'movies', imported_category: null, recent_priority: 0, older_priority: 0, tags: [] } } };

const seriesItem = { id: 1, media_type: 'tv', metadata_id: null, title: 'Harbor', year: 2024, tvdb_id: 5001, tmdb_id: null, imdb_id: null, path: '/tv/Harbor', poster: null, monitored: true, tag_ids: [], is_available: true, settings: { quality_profile_id: 1, profile_name: 'HD', series_type: 'standard', season_folder: true, use_scene_numbering: false, monitor_new_items: 'all', minimum_availability: null }, statistics: { file_count: 1, known_size_file_count: 1, size_on_disk: 1000 }, seasons: [{ number: 1, monitored: true }], season_revision: 'r1' };
const movieItem = { id: 2, media_type: 'movies', metadata_id: null, title: 'Arrival', year: 2016, tvdb_id: null, tmdb_id: 329865, imdb_id: 'tt2543164', path: '/movies/Arrival (2016)', poster: null, monitored: true, tag_ids: [], is_available: true, settings: { quality_profile_id: 1, profile_name: 'HD', series_type: null, season_folder: null, use_scene_numbering: null, monitor_new_items: null, minimum_availability: 'released' }, statistics: { file_count: 1, known_size_file_count: 1, size_on_disk: 2000 } };

const tvEpisodes = [
  { id: 101, series_id: 1, season: 1, number: 1, title: 'Pilot', monitored: true, has_file: false, file_path: null, quality_name: null, air_date: '2024-01-01', air_date_utc: '2024-01-01T20:00:00Z', overview: 'Opening.' },
  { id: 102, series_id: 1, season: 1, number: 2, title: 'Storm', monitored: true, has_file: false, file_path: null, quality_name: null, air_date: '2024-01-08', air_date_utc: '2024-01-08T20:00:00Z', overview: 'Follow-up.' },
];

const state = {
  searchCommands: new Map(),
  searchInputs: [],
  wantedSearches: [],
  manualPreviews: [],
  manualBatches: [],
  nextBatchStatus: null,
  reconcileCalls: [],
  nextOp: 1,
};

function offersFor(cmd) {
  const isTv = cmd.target.media_type === 'episode';
  return [
    {
      id: uuid(isTv ? 501 : 601),
      command_id: cmd.id,
      indexer_id: idxTorrentId,
      indexer_name: 'Tracker Torrent',
      protocol: 'torrent',
      expires_at: 2100000000,
      selected_candidate_id: cmd.selected_candidate_id,
      metadata: {
        title: isTv ? 'Harbor.S01E01.1080p.WEB-DL-NTb' : 'Arrival.2016.2160p.REMUX-PTP',
        published_at: '2026-12-01T12:00:00Z',
        size_bytes: 3 * 1024 * 1024 * 1024,
        categories: [isTv ? 5030 : 2030],
        seeders: 45,
        leechers: 3,
        peers: 48,
        languages: ['English'],
      },
      decision: {
        disposition: 'accept',
        target: isTv ? { media_type: 'tv', series_id: 1, episode_ids: [101] } : { media_type: 'movies', movie_id: 2 },
        reasons: [],
        not_before: null,
        quality_id: 3,
        indexer_flags: isTv ? 1 | 8 : 1 | 8 | 32,
        parsed: {
          title: isTv ? 'Harbor' : 'Arrival',
          year: isTv ? 2024 : 2016,
          numbering: null,
          quality_name: isTv ? 'WEBDL-1080p' : 'Remux-2160p',
          edition: null,
          revision: null,
          revision_marker: false,
          technical_start: null,
          languages: ['English'],
        },
        custom_formats: { format_ids: [10], score: 150 },
        held_by: null,
        preference: [[[2, 0, 1, 150], true, 0, 0, 0], 'a'],
      },
    },
    {
      id: uuid(isTv ? 502 : 602),
      command_id: cmd.id,
      indexer_id: idxUsenetId,
      indexer_name: 'Indexer Usenet',
      protocol: 'usenet',
      expires_at: 2100000000,
      selected_candidate_id: cmd.selected_candidate_id,
      metadata: {
        title: isTv ? 'Harbor.S01E01.720p.HDTV-OLD' : 'Arrival.2016.720p.WEB-OLD',
        published_at: '2026-11-28T12:00:00Z',
        size_bytes: 900 * 1024 * 1024,
        categories: [isTv ? 5030 : 2030],
        seeders: null,
        leechers: null,
        peers: null,
        languages: ['French'],
      },
      decision: {
        disposition: 'reject',
        target: null,
        reasons: ['quality_not_allowed', 'custom_format_minimum_score'],
        not_before: null,
        quality_id: 5,
        indexer_flags: 0,
        parsed: {
          title: isTv ? 'Harbor' : 'Arrival',
          year: isTv ? 2024 : 2016,
          numbering: null,
          quality_name: 'HDTV-720p',
          edition: null,
          revision: null,
          revision_marker: false,
          technical_start: null,
          languages: ['French'],
        },
        custom_formats: { format_ids: [], score: -25 },
        held_by: null,
        preference: [[[1, 0, 1, -25], true, 0, 0, 0], 'b'],
      },
    },
  ];
}

async function runAxeAudit(page, label, themes = ['light', 'dark']) {
  for (const theme of themes) {
    const violations = await page.evaluate(async t => {
      document.documentElement.dataset.theme = t;
      const report = await window.axe.run({
        runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa', 'wcag21aa', 'wcag22aa'] },
      });
      return report.violations.map(v => ({
        id: v.id,
        impact: v.impact,
        nodes: v.nodes.map(n => n.target.join(' ')),
      }));
    }, theme);
    assert.deepEqual(violations, [], `axe-core violations in ${label} (${theme}): ${JSON.stringify(violations)}`);
  }
  await page.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
}

const todayIso = new Date().toISOString().slice(0, 10);

await withMockApp(
  'interactive-search-import',
  () => launchChromium(),
  ({ route, req, url, pathname, method }) => {
    if (pathname === '/api/v1/config/ui') return fulfillJson(route, defaultUiConfig());
    if (pathname === '/api/v1/providers') {
      return fulfillJson(route, { items: [idxTorrent, idxUsenet, qbitClient], total: 3, limit: 25, offset: 0 });
    }
    if (pathname.startsWith('/api/v1/providers/')) {
      const id = pathname.split('/').at(-1);
      const found = [idxTorrent, idxUsenet, qbitClient].find(p => p.id === id);
      return found ? fulfillJson(route, found) : fulfillJson(route, { error: { code: 'not_found', message: 'Not found' } }, 404);
    }
    if (/^\/api\/v1\/(tv|movies)\/custom-formats$/.test(pathname)) {
      return fulfillJson(route, [{ id: 10, name: 'HDR / Preferred' }]);
    }
    if (/^\/api\/v1\/(tv|movies)\/languages$/.test(pathname)) {
      return fulfillJson(route, [{ value: 1, label: 'English' }, { value: 2, label: 'French' }]);
    }
    const qDefs = pathname.match(/^\/api\/v1\/(tv|movies)\/quality-definitions$/);
    if (qDefs) {
      return fulfillJson(route, [
        { id: 1, media_type: qDefs[1], quality: { id: 3, name: 'WEBDL-1080p' }, title: 'WEBDL-1080p', min_size: 1, preferred_size: 10, max_size: 100 },
        { id: 2, media_type: qDefs[1], quality: { id: 5, name: 'HDTV-720p' }, title: 'HDTV-720p', min_size: 1, preferred_size: 10, max_size: 100 },
      ]);
    }
    const cfSchema = pathname.match(/^\/api\/v1\/(tv|movies)\/custom-formats\/schema$/);
    if (cfSchema) {
      const isTv = cfSchema[1] === 'tv';
      return fulfillJson(route, {
        media_type: cfSchema[1],
        max_formats: 100,
        max_specifications: 25,
        conditions: [],
        presets: {},
        choices: {
          language: [{ value: 1, label: 'English' }, { value: 2, label: 'French' }],
          indexer_flag: isTv
            ? [{ value: 1, label: 'Freeleech' }, { value: 8, label: 'Internal' }]
            : [{ value: 1, label: 'Freeleech' }, { value: 8, label: 'PTP Golden' }, { value: 32, label: 'Internal' }],
          ...(isTv ? { release_type: [{ value: 1, label: 'Single Episode' }, { value: 2, label: 'Multi-Episode' }, { value: 3, label: 'Season Pack' }] } : {}),
        },
      });
    }
    if (/^\/api\/v1\/(tv|movies)\/quality-profiles$/.test(pathname)) {
      return fulfillJson(route, { media_type: pathname.includes('/tv/') ? 'tv' : 'movies', items: [{ id: 1, name: 'HD' }], total: 1, limit: 50, offset: 0 });
    }
    if (/^\/api\/v1\/(tv|movies)\/root-folders$/.test(pathname)) {
      const d = pathname.includes('/tv/') ? 'tv' : 'movies';
      return fulfillJson(route, {
        items: [{ id: 1, media_type: d, path: d === 'tv' ? '/tv' : '/movies', observation: 'available', accessible: true, writable: true, free_space: 5000000000, total_space: 10000000000, unmapped_folders: [] }],
        total: 1,
        limit: 50,
        offset: 0,
      });
    }
    if (/^\/api\/v1\/(tv|movies)\/(saved-filters|tags\/detail|tags)$/.test(pathname)) return fulfillJson(route, []);
    if (pathname === '/api/v1/tv/series' && method === 'GET') return fulfillJson(route, { items: [seriesItem], total: 1, limit: 25, offset: 0 });
    if (pathname === '/api/v1/tv/series/1' || pathname === '/api/v1/tv/series/10') return fulfillJson(route, pathname.endsWith('/10') ? { ...seriesItem, id: 10, title: 'Beacon' } : seriesItem);
    if (pathname === '/api/v1/movies' && method === 'GET') return fulfillJson(route, { items: [movieItem], total: 1, limit: 25, offset: 0 });
    if (pathname === '/api/v1/movies/2') return fulfillJson(route, movieItem);
    if (pathname === '/api/v1/episodes') return fulfillJson(route, { items: tvEpisodes, total: tvEpisodes.length, limit: 25, offset: 0 });
    if (pathname === '/api/v1/movies/2/facts') {
      return fulfillJson(route, { movie_id: 2, metadata_id: 1, title: 'Arrival', collections: [], tags: [], overview: 'First contact.', runtime: 116, certification: 'PG-13', genres: ['Sci-Fi'], status: 'released', in_cinemas: '2016-11-11', digital_release: null, physical_release: null, studio: 'Paramount', ratings: [], alternative_titles: [], collection: null, artwork: [] });
    }
    if (pathname === '/api/v1/movies/credits') return fulfillJson(route, emptyPage(500));
    if (pathname === '/api/v1/tv/search/groups' || pathname === '/api/v1/metadata-refresh/schedules' || pathname.endsWith('/alternative-titles')) return fulfillJson(route, []);
    if (pathname.includes('/metadata-refresh/commands') || pathname.includes('/rescan-commands')) return fulfillJson(route, method === 'POST' ? { commands: [] } : emptyPage());
    if (pathname.startsWith('/api/v1/tv/scene-refresh/')) return fulfillJson(route, { series_id: 1, status: 'idle', last_refreshed_at: null, last_error: null });
    if (/^\/api\/v1\/(tv|movies)\/files$/.test(pathname)) return fulfillJson(route, emptyPage());
    if (/^\/api\/v1\/(tv|movies)\/rename-preview$/.test(pathname)) return fulfillJson(route, { items: [], total: 0, unchanged: 0, collisions: 0 });
    if (pathname.endsWith('/downloaded-scan-commands')) return fulfillJson(route, emptyPage());
    if (pathname.endsWith('/snapshot-preview')) return fulfillJson(route, { application: 'sonarr', status: 'none' });
    if (pathname.endsWith('/config/naming/title-folder')) return fulfillJson(route, { folder: 'Harbor (2024)' });
    if (pathname.startsWith('/api/v1/tv/metadata-source')) return fulfillJson(route, { revision: 1, languages: [{ code: 'en', name: 'English' }] });
    if (/^\/api\/v1\/(tv\/series|movies)\/lookup\/\d+$/.test(pathname)) {
      const d = pathname.includes('/tv/') ? 'tv' : 'movies';
      return fulfillJson(route, { media_type: d, external_id: 99, title: d === 'tv' ? 'Beacon' : 'Interstellar', year: 2025, imdb_id: null, overview: 'Preview.', studio: null, status: null, poster: null, library_id: null, seasons: d === 'tv' ? [{ number: 1, monitored: true, episode_count: 10 }] : undefined });
    }
    if (pathname.endsWith('/lookup') && method === 'GET') {
      const d = pathname.includes('/tv/') ? 'tv' : 'movies';
      return fulfillJson(route, [{ media_type: d, external_id: 99, title: d === 'tv' ? 'Beacon' : 'Interstellar', year: 2025, imdb_id: null, overview: null, studio: null, status: null, poster: null, library_id: null }]);
    }
    if (pathname.endsWith('/lookup') && method === 'POST') {
      const d = pathname.includes('/tv/') ? 'tv' : 'movies';
      return fulfillJson(route, d === 'tv' ? { ...seriesItem, id: 10, title: 'Beacon' } : { ...movieItem, id: 11, title: 'Interstellar' }, 201);
    }

    // History for RankedReleases History column
    if (pathname === '/api/v1/history') {
      const isTv = url.searchParams.get('media_type') === 'tv';
      return fulfillJson(route, {
        items: [
          {
            origin: 'native_failure',
            title: isTv ? 'Harbor.S01E01.720p.HDTV-OLD' : 'Arrival.2016.720p.WEB-OLD',
            observed_at: '2026-11-29T10:00:00Z',
            failed_at: '2026-11-29T11:00:00Z',
            receipt_id: uuid(701),
            client_id: clientId,
            client_revision: 1,
            target: isTv ? { media_type: 'episode', id: 101 } : { media_type: 'movie', id: 2 },
            hash: 'b'.repeat(40),
            command_id: null,
            policy_revision: null,
            can_mark_failed: false,
            vanished: false,
            released: false,
            indexer: 'Indexer Usenet',
            client: 'qBit Local',
            target_name: null,
            release_facts: { quality: 'HDTV-720p', languages: ['French'], custom_formats: [], release_group: 'OLD' },
          },
        ],
        total: 1,
        limit: 50,
        offset: 0,
      });
    }

    // Calendar & Wanted
    if (pathname === '/api/v1/tv/calendar') {
      const start = url.searchParams.get('start') || todayIso, end = url.searchParams.get('end') || todayIso;
      return fulfillJson(route, {
        media_type: 'tv', start, end, first_date: start, end_date: end, include_unmonitored: false, include_specials: false, release_types: [], tags: [],
        items: [{ event_id: 'episode:101', target: { media_type: 'episode', id: 101 }, series_id: 1, series_title: 'Harbor', series_type: 'standard', series_monitored: true, network: 'AMC', season: 1, season_monitored: true, number: 1, absolute_episode_number: null, title: 'Pilot', overview: null, finale_type: null, monitored: true, effective_monitored: true, air_date: todayIso, starts_at: `${todayIso}T20:00:00Z`, runtime_minutes: 45, runtime_source: 'series', ends_at: `${todayIso}T20:45:00Z`, has_file: false }],
        queued_ids: [], active_search_ids: [], total: 1, limit: 500, evaluated_at: 1700000000, diagnostics: { date_only_air_dates: 0, invalid_dates: 0 },
      });
    }
    if (pathname === '/api/v1/movies/calendar') {
      const start = url.searchParams.get('start') || todayIso, end = url.searchParams.get('end') || todayIso;
      return fulfillJson(route, {
        media_type: 'movies', start, end, first_date: start, end_date: end, include_unmonitored: false, include_specials: false, release_types: ['in_cinemas', 'digital', 'physical'], tags: [],
        items: [{ event_id: 'movie:2:in_cinemas', target: { media_type: 'movie', id: 2 }, metadata_id: 1, title: 'Arrival', overview: null, year: 2016, tmdb_id: 329865, imdb_id: null, release_type: 'in_cinemas', date: todayIso, released_at: `${todayIso}T00:00:00Z`, monitored: true, has_file: false, status: 'released', studio: 'Paramount', runtime_minutes: 116 }],
        queued_ids: [], active_search_ids: [], total: 1, limit: 500, evaluated_at: 1700000000, diagnostics: { date_only_air_dates: 0, invalid_dates: 0 },
      });
    }
    const wanted = pathname.match(/^\/api\/v1\/(tv|movies)\/wanted\/(missing|cutoff)$/);
    if (wanted) {
      const d = wanted[1];
      const item = d === 'tv'
        ? { target: { media_type: 'episode', id: 101 }, series_id: 1, series_title: 'Harbor', series_type: 'standard', season: 1, number: 1, absolute_episode_number: null, scene_season_number: null, scene_episode_number: null, title: 'Pilot', monitored: true, effective_monitored: true, series_monitored: true, season_monitored: true, air_date_utc: '2024-01-01T20:00:00Z', last_search_time: null, last_search_source: null, file: null, cutoff: null, held_by: null }
        : { target: { media_type: 'movie', id: 2 }, title: 'Arrival', year: 2016, monitored: true, availability: 'available', minimum_availability: 'released', in_cinemas: '2016-11-11', digital_release: null, physical_release: null, last_search_time: null, last_search_source: null, file: null, cutoff: null, held_by: null };
      return fulfillJson(route, { media_type: d, kind: wanted[2], items: [item], total: 1, limit: 50, offset: 0, sort: d === 'tv' ? 'air_date' : 'title', direction: 'asc', monitored: 'monitored', evaluated_at: 1, diagnostics: {} });
    }
    if (/^\/api\/v1\/(tv|movies)\/wanted\/search$/.test(pathname) && method === 'POST') {
      const body = req.postDataJSON();
      state.wantedSearches.push({ pathname, body });
      return fulfillJson(route, { request_id: body.request_id, media_type: pathname.includes('/tv/') ? 'tv' : 'movies', kind: body.kind, replayed: false, matched: 1, skipped_active: 0, skipped_held: 0, deferred: 0, admitted: 1, commands: [] }, 202);
    }

    // Queue / Activity
    if (pathname === '/api/v1/commands') return fulfillJson(route, emptyPage());
    if (pathname === '/api/v1/download-refresh/schedules') return fulfillJson(route, []);
    if (pathname.startsWith('/api/v1/download-processing/')) return fulfillJson(route, { media_type: 'tv', enabled: true, revision: 1, defined: true, locally_edited: false, effective_scopes: 1, observation_disabled_scopes: 0, reconciliation_pending: false, reconciliation_reason: null });
    if (/^\/api\/v1\/(tv|movies)\/completed-download-handling$/.test(pathname)) {
      const d = pathname.includes('/tv/') ? 'tv' : 'movies';
      return fulfillJson(route, { media_type: d, enabled: true, revision: 1, defined: true, locally_edited: false, effective_scopes: 1, observation_disabled_scopes: 0, reconciliation_pending: false, reconciliation_reason: null });
    }
    if (pathname === '/api/v1/completed-download-handling') {
      return fulfillJson(route, {
        settings: {
          tv: { media_type: 'tv', enabled: true, revision: 1, defined: true, locally_edited: false, effective_scopes: 1, observation_disabled_scopes: 0, reconciliation_pending: false, reconciliation_reason: null },
          movies: { media_type: 'movies', enabled: true, revision: 1, defined: true, locally_edited: false, effective_scopes: 1, observation_disabled_scopes: 0, reconciliation_pending: false, reconciliation_reason: null },
        },
        schedules: [],
        policies: {},
        provider: null,
      });
    }
    if (pathname === '/api/v1/rss/candidates') return fulfillJson(route, emptyPage());
    if (pathname === '/api/v1/queue') {
      const d = url.searchParams.get('media_type') || 'tv';
      return fulfillJson(route, {
        target: { provider_id: clientId, media_type: d },
        provider_revision: 1,
        command_id: uuid(777),
        observed_at: 1700000000,
        total: 1,
        limit: 25,
        offset: 0,
        items: [{
          download: { hash: 'c'.repeat(40), domain: d, name: d === 'tv' ? 'Harbor.Season1.Pack' : 'Arrival.2016.Pack', status: 'completed', completed: true, progress: 1, category: d, size_bytes: 2048, remaining_bytes: 0, eta_seconds: 0 },
          association: d === 'tv' ? { media_type: 'episode', id: 101 } : { media_type: 'movie', id: 2 },
          association_name: { title: d === 'tv' ? 'Harbor' : 'Arrival', year: d === 'tv' ? 2024 : 2016, episodes: [] },
          receipt_id: uuid(d === 'tv' ? 881 : 882),
          client_actions: ['remove_keep'],
          last_control: null,
          processing: 'blocked',
          import_reasons: ['ambiguous_files'],
          failed: false,
          can_mark_failed: false,
          can_replace: false,
        }],
      });
    }

    // Search commands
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
      state.searchInputs.push(body);
      const cmd = {
        id: body.request_id,
        mode: body.mode,
        target: body.target,
        season: body.season ?? null,
        source: { media_type: body.target.media_type === 'episode' ? 'tv' : 'movies', indexer_id: body.indexer_id ?? idxTorrentId, indexer_revision: 1, selection_kind: 'default', client_id: null, client_revision: null },
        indexer_name: 'Tracker Torrent',
        priority: body.priority,
        status: 'succeeded',
        attempts: 1,
        next_attempt_at: 1700000000,
        created_at: 1700000000,
        started_at: 1700000000,
        completed_at: 1700000001,
        error_code: null,
        fetched: 2,
        fetch_complete: true,
        selected_client_id: null,
        selected_client_name: null,
        selected_client_attempts: [],
        selected_candidate_id: null,
        selected_candidate_status: null,
        selected_candidate_error_code: null,
        selected_candidate_reasons: [],
        dispatch_completed_at: 1700000001,
      };
      state.searchCommands.set(cmd.id, cmd);
      return fulfillJson(route, cmd, 202);
    }
    const searchOne = pathname.match(/^\/api\/v1\/search\/commands\/([0-9a-f-]+)$/);
    if (searchOne) return fulfillJson(route, state.searchCommands.get(searchOne[1]));
    const searchRes = pathname.match(/^\/api\/v1\/search\/commands\/([0-9a-f-]+)\/results$/);
    if (searchRes) {
      const cmd = state.searchCommands.get(searchRes[1]);
      const items = offersFor(cmd);
      return fulfillJson(route, { items, total: items.length, limit: 25, offset: 0 });
    }

    // Filesystem + Parse + Manual Import
    if (pathname === '/api/v1/filesystem') {
      const reqPath = url.searchParams.get('path') || '/';
      if (reqPath === '/downloads') {
        return fulfillJson(route, {
          path: '/downloads',
          parent: '/',
          directories: [
            { type: 'folder', name: 'tv-pack', path: '/downloads/tv-pack', extension: null, size: null, last_modified: null },
            { type: 'folder', name: 'movie-pack', path: '/downloads/movie-pack', extension: null, size: null, last_modified: null },
          ],
          files: [{ type: 'file', name: 'post-import.sh', path: '/downloads/post-import.sh', extension: '.sh', size: 120, last_modified: null }],
        });
      }
      if (reqPath !== '/') {
        const parent = reqPath.split('/').slice(0, -1).join('/') || '/';
        return fulfillJson(route, { path: reqPath, parent, directories: [], files: [] });
      }
      return fulfillJson(route, {
        path: '/',
        parent: null,
        directories: [
          { type: 'folder', name: 'downloads', path: '/downloads', extension: null, size: null, last_modified: null },
          { type: 'folder', name: 'tv', path: '/tv', extension: null, size: null, last_modified: null },
          { type: 'folder', name: 'movies', path: '/movies', extension: null, size: null, last_modified: null },
        ],
        files: [],
      });
    }
    if (pathname === '/api/v1/filesystem/media-files') {
      const d = url.searchParams.get('media_type');
      const folder = url.searchParams.get('path');
      const files = d === 'tv'
        ? [
            { path: `${folder}/Harbor.S01E01.1080p.WEB-DL-NTb.mkv`, relative_path: 'Harbor.S01E01.1080p.WEB-DL-NTb.mkv', name: 'Harbor.S01E01.1080p.WEB-DL-NTb.mkv' },
            { path: `${folder}/Harbor.S01E02.1080p.WEB-DL-NTb.mkv`, relative_path: 'Harbor.S01E02.1080p.WEB-DL-NTb.mkv', name: 'Harbor.S01E02.1080p.WEB-DL-NTb.mkv' },
          ]
        : [
            { path: `${folder}/Arrival.2016.1080p.WEB-DL-GRP.mkv`, relative_path: 'Arrival.2016.1080p.WEB-DL-GRP.mkv', name: 'Arrival.2016.1080p.WEB-DL-GRP.mkv' },
            { path: `${folder}/Arrival.2016.Bonus.720p-GRP.mkv`, relative_path: 'Arrival.2016.Bonus.720p-GRP.mkv', name: 'Arrival.2016.Bonus.720p-GRP.mkv' },
          ];
      return fulfillJson(route, { path: folder, media_type: d, files });
    }
    if (/^\/api\/v1\/(tv|movies)\/parse$/.test(pathname)) {
      const d = pathname.includes('/tv/') ? 'tv' : 'movies';
      const title = url.searchParams.get('title') || '';
      if (d === 'tv') {
        const ep = title.includes('E02') ? tvEpisodes[1] : tvEpisodes[0];
        return fulfillJson(route, {
          parsed: { quality_name: 'WEBDL-1080p', languages: ['English'] },
          series: { id: 1, title: 'Harbor' },
          episodes: [{ id: ep.id, season: ep.season, number: ep.number, title: ep.title }],
          custom_formats: [],
          custom_format_score: 0,
        });
      }
      return fulfillJson(route, {
        parsed: { quality_name: title.includes('720p') ? 'HDTV-720p' : 'WEBDL-1080p', languages: ['English'] },
        movie: { id: 2, title: 'Arrival', year: 2016 },
        custom_formats: [],
        custom_format_score: 0,
      });
    }
    if (pathname === '/api/v1/manual-import/commands/reconcile' && method === 'POST') {
      const body = req.postDataJSON();
      state.reconcileCalls.push(body);
      return fulfillJson(
        route,
        body.operation_ids.map(opId => ({
          operation_id: opId,
          operation: { id: opId, target: { media_type: 'movie', id: 2 }, source: '/downloads/movie-pack/Arrival.2016.1080p.WEB-DL-GRP.mkv', destination: '/movies/Arrival (2016)/Arrival.2016.1080p.WEB-DL-GRP.mkv', mode: 'move', status: 'preview', message: 'Ready', error_code: null, path_failure_code: null, recovery_required: false },
          active_command: null,
        })),
      );
    }
    if (pathname === '/api/v1/imports' && method === 'POST') {
      const body = req.postDataJSON();
      const id = uuid(900 + state.nextOp++);
      state.manualPreviews.push({ id, ...body });
      return fulfillJson(route, { id, target: body.target, status: 'preview', message: 'Ready', error_code: null, path_failure_code: null, recovery_required: false }, 202);
    }
    if (pathname === '/api/v1/manual-import/commands' && method === 'POST') {
      const body = req.postDataJSON();
      state.manualBatches.push(body);
      if (state.nextBatchStatus) {
        const st = state.nextBatchStatus;
        state.nextBatchStatus = null;
        return fulfillJson(route, { error: { code: st === 429 ? 'command_history_full' : 'internal_error', message: st === 429 ? 'Command history is full.' : 'Server timeout.' } }, st);
      }
      const batchId = uuid(990);
      return fulfillJson(
        route,
        body.operation_ids.map((opId, i) => ({
          id: uuid(950 + i),
          batch_id: batchId,
          operation_id: opId,
          priority: body.priority,
          status: 'queued',
          attempts: 0,
          next_attempt_at: 1700000000,
          created_at: 1700000000,
          started_at: null,
          completed_at: null,
          error_code: null,
        })),
        202,
      );
    }

    // Import policy & Recycle bin for Media management PathPicker check
    if (/^\/api\/v1\/(tv|movies)\/import-policy$/.test(pathname)) {
      const d = pathname.includes('/tv/') ? 'tv' : 'movies';
      return fulfillJson(route, {
        media_type: d,
        revision: 1,
        skip_free_space_check_when_importing: false,
        minimum_free_space_mib: 100,
        download_client_working_folders: '_UNPACK_|_FAILED_',
        unmonitor_deleted_files: false,
        use_hardlinks: true,
        import_extra_files: false,
        extra_file_extensions: 'srt',
        set_permissions_linux: false,
        chmod_folder: '755',
        chown_group: '',
        file_date: 'none',
        media_management: {
          enable_media_info: true,
          create_empty_folders: false,
          delete_empty_folders: false,
          rescan_after_refresh: 'always',
          use_script_import: false,
          script_import_path: '',
          scope: d === 'tv'
            ? { media_type: 'tv', skip_free_space_check_when_grabbing: false, user_rejected_extensions: '', episode_title_required: 'always', season_pack_upgrade: 'all', season_pack_upgrade_threshold: 80 }
            : { media_type: 'movies', auto_rename_folders: false },
        },
      });
    }
    if (/^\/api\/v1\/(tv|movies)\/(revision-policy|recycle-bin)$/.test(pathname)) {
      const d = pathname.includes('/tv/') ? 'tv' : 'movies';
      return fulfillJson(route, pathname.endsWith('revision-policy') ? { media_type: d, revision: 1, prefer_propers_and_repacks: 'do_not_prefer' } : { media_type: d, revision: 1, path: '', cleanup_days: 7 });
    }
    if (pathname === '/api/v1/recycle-bin/cleanup-commands') return fulfillJson(route, emptyPage());
    return false;
  },
  async ({ page, origin, errors }) => {
    await page.addInitScript({ content: axe.source });
    const dialogMessages = [];
    void watchConfirms(page, message => {
      dialogMessages.push(message);
      return true;
    });

    // 1. TV & Movie unified auto-running interactive search + RankedReleases columns, filters, popover + axe-core
    for (const [domain, hash, openBtn, acceptedTitle, rejectedTitle, flagLabel] of [
      ['tv', '#/tv/series/1', 'Search releases for Pilot', 'Harbor.S01E01.1080p.WEB-DL-NTb', 'Harbor.S01E01.720p.HDTV-OLD', 'Internal'],
      ['movies', '#/movies/2', 'Search movie releases', 'Arrival.2016.2160p.REMUX-PTP', 'Arrival.2016.720p.WEB-OLD', 'PTP Golden'],
    ]) {
      const beforeCount = state.searchInputs.length;
      await page.goto(`${origin}/${hash}`);
      await page.getByRole('button', { name: openBtn, exact: true }).click();
      const panel = page.getByRole('region', { name: 'Release search', exact: true });
      await panel.getByText(acceptedTitle, { exact: true }).waitFor();
      assert.equal(state.searchInputs.length, beforeCount + 1, `${domain} interactive search must auto-run on open`);
      assert.equal(state.searchInputs.at(-1).mode, 'interactive');
      assert.equal(state.searchInputs.at(-1).indexer_id, undefined, 'Auto-run must query all enabled indexers');
      assert.equal(state.searchInputs.at(-1).indexers, undefined, 'Auto-run must omit explicit indexers list');
      assert.equal(await panel.getByRole('heading', { name: 'Review only' }).count(), 0);

      // Verify new columns render Protocol, Languages, Indexer flags, History, CF score/badges, Rejections.
      await panel.getByText('HDR / Preferred').waitFor();
      await panel.getByRole('cell', { name: new RegExp(flagLabel) }).waitFor();
      await panel.getByRole('cell', { name: /Failed/ }).waitFor();
      await panel.getByRole('button', { name: `Rejection details for ${rejectedTitle}`, exact: true }).click();
      await panel.getByRole('region', { name: `Rejection reasons for ${rejectedTitle}`, exact: true }).getByText(/quality_not_allowed/).waitFor();

      // Open custom release filter builder, run axe-core audit with popover + custom filters visible.
      await panel.locator('details.custom-filters summary').click();
      await panel.getByRole('button', { name: 'Add filter rule', exact: true }).click();
      await runAxeAudit(page, `${domain}-interactive-search`);

      // Apply custom release filter rule (Score >= 100) and verify filtering works.
      await panel.getByLabel('Rule 1 field', { exact: true }).selectOption('score');
      await panel.getByLabel('Rule 1 operator', { exact: true }).selectOption('gte');
      await panel.getByLabel('Rule 1 value', { exact: true }).fill('100');
      assert.deepEqual(await panel.locator('tbody td:first-child strong').allTextContents(), [acceptedTitle]);
      await panel.getByRole('button', { name: 'Clear custom filters', exact: true }).click();

      // Verify multi-indexer automatic search button is enabled for All enabled indexers.
      const autoBefore = state.searchInputs.length;
      await panel.getByRole('button', { name: 'Search and download best match', exact: true }).click();
      await panel.getByText('Search accepted. This is not a download confirmation.').waitFor();
      assert.equal(state.searchInputs.length, autoBefore + 1);
      assert.equal(state.searchInputs.at(-1).mode, 'automatic');
      assert.equal(state.searchInputs.at(-1).indexer_id, undefined);
      assert.equal(state.searchInputs.at(-1).indexers, undefined);
    }

    // 2. Auto-run from Wanted & Calendar (switch back to TV workspace first)
    await page.goto(`${origin}/#/tv/series`);
    await page.goto(`${origin}/#/wanted/missing`);
    const wantedAutoBefore = state.searchInputs.length;
    await page.getByRole('button', { name: 'Interactive search for Harbor S01E01 Pilot', exact: true }).click();
    await page.getByRole('region', { name: 'Release search', exact: true }).getByText('Harbor.S01E01.1080p.WEB-DL-NTb', { exact: true }).waitFor();
    assert.equal(state.searchInputs.length, wantedAutoBefore + 1);

    await page.goto(`${origin}/#/calendar`);
    await page.getByRole('navigation', { name: 'Calendar view' }).getByRole('button', { name: 'Agenda', exact: true }).click();
    const calAutoBefore = state.searchInputs.length;
    await page.getByRole('button', { name: /Search releases for Harbor/ }).click();
    await page.getByRole('region', { name: 'Release search', exact: true }).getByText('Harbor.S01E01.1080p.WEB-DL-NTb', { exact: true }).waitFor();
    assert.equal(state.searchInputs.length, calAutoBefore + 1);

    // 3. Multi-indexer search-on-add (LibraryDestination) + PathPicker on Library root path
    await page.goto(`${origin}/#/add/tv`);
    await page.getByLabel('Search catalogue', { exact: true }).fill('Beacon');
    await page.getByRole('button', { name: 'Search', exact: true }).click();
    await page.getByRole('button', { name: /^Beacon/ }).click();
    await page.getByText('Add a library root', { exact: true }).click();
    await page.getByRole('button', { name: 'Browse library root folders', exact: true }).click();
    const rootPicker = page.getByRole('dialog', { name: 'Choose a server folder', exact: true });
    await rootPicker.getByRole('button', { name: 'tv/' }).click();
    await rootPicker.getByRole('status').filter({ hasText: /^\/tv$/ }).waitFor();
    await rootPicker.getByRole('button', { name: 'Use this folder', exact: true }).click();
    assert.equal(await page.getByLabel('Library root path', { exact: true }).inputValue(), '/tv');
    await page.getByLabel(/Start search for missing/).check();
    await page.getByLabel('Automatic search indexer').locator('option:checked').filter({ hasText: 'All enabled indexers' }).waitFor({ state: 'attached' });
    await page.getByRole('button', { name: 'Add to library', exact: true }).click();
    await page.getByRole('status').filter({ hasText: 'Missing: 1 search queued.' }).waitFor();
    assert.equal(state.wantedSearches.at(-1).body.indexer_id, undefined, 'Search-on-add must default to multi-indexer');

    // 4. Visual <dialog> InteractiveImportModal (TV via Manage Episodes, Movie via Manage Files) + axe-core
    for (const [domain, hash, launchBtn, folderName, file1] of [
      ['tv', '#/tv/series/1', 'Manage Episodes', 'tv-pack', 'Harbor.S01E01.1080p.WEB-DL-NTb.mkv'],
      ['movies', '#/movies/2', 'Manage Files', 'movie-pack', 'Arrival.2016.1080p.WEB-DL-GRP.mkv'],
    ]) {
      await page.goto(`${origin}/${hash}`);
      await page.getByRole('button', { name: launchBtn, exact: true }).click();
      const modal = page.getByRole('dialog', { name: new RegExp(launchBtn) });
      await modal.waitFor();

      // Browse folder via PathPicker + favorite it
      await modal.getByRole('button', { name: 'Browse server folders', exact: true }).click();
      const picker = page.getByRole('dialog', { name: 'Choose a server folder', exact: true });
      await picker.getByRole('button', { name: 'downloads/' }).click();
      await picker.getByRole('button', { name: `${folderName}/` }).click();
      await picker.getByRole('status').filter({ hasText: `/downloads/${folderName}` }).waitFor();
      await picker.getByRole('button', { name: 'Use this folder', exact: true }).click();
      assert.equal(await modal.getByLabel('Folder path', { exact: true }).inputValue(), `/downloads/${folderName}`);
      await modal.getByRole('button', { name: 'Favorite folder', exact: true }).click();
      await modal.getByRole('list', { name: 'Favorite folders' }).getByText(`/downloads/${folderName}`, { exact: true }).waitFor();
      await runAxeAudit(page, `${domain}-interactive-import-folder`);

      // Scan folder into multi-file batch table
      await modal.getByRole('button', { name: 'Interactive Import', exact: true }).click();
      const table = modal.getByRole('table', { name: 'Interactive import files', exact: true });
      await table.getByText(file1, { exact: true }).waitFor();

      // Exercise inline pickers on row 1
      await table.getByLabel(`Quality for ${file1}`, { exact: true }).selectOption('3');
      await table.getByLabel(`Release group for ${file1}`, { exact: true }).fill('CustomGrp');
      await table.locator('summary', { hasText: /None/ }).first().click();
      await table.getByRole('group', { name: `Indexer flag choices for ${file1}` }).getByLabel('Freeleech', { exact: true }).check();
      if (domain === 'tv') {
        await table.getByLabel(`Release type for ${file1}`, { exact: true }).selectOption('2');
      }
      await runAxeAudit(page, `${domain}-interactive-import-table`);

      const previewsBefore = state.manualPreviews.length;
      const batchesBefore = state.manualBatches.length;
      await modal.getByRole('button', { name: 'Import 2 selected files', exact: true }).click();
      await modal.getByText('Queued 2 files for import.').waitFor();
      assert.equal(state.manualPreviews.length, previewsBefore + 2);
      assert.equal(state.manualBatches.length, batchesBefore + 1);
      assert.equal(state.manualPreviews[previewsBefore].release_group, 'CustomGrp');
      assert.equal(state.manualPreviews[previewsBefore].indexer_flags, 1);
      if (domain === 'tv') assert.equal(state.manualPreviews[previewsBefore].release_type, 2);

      // Reopen folder stage and confirm Recent folder recorded
      await modal.getByRole('button', { name: 'Change folder', exact: true }).click();
      await modal.getByRole('list', { name: 'Recent folders' }).getByText(`/downloads/${folderName}`, { exact: true }).waitFor();
      await modal.getByRole('button', { name: 'Close', exact: true }).click();
      await modal.waitFor({ state: 'hidden' });
    }

    // 4b. Changing transfer mode after a definite 429 rejection must NEVER reuse the older Move preview,
    // and preview-only reconciliation must retain pendingBatch until explicit operator unlock.
    await page.goto(`${origin}/#/movies/2`);
    await page.getByRole('button', { name: 'Manage Files', exact: true }).click();
    const retryModal = page.getByRole('dialog', { name: /Manage Files/ });
    await retryModal.waitFor();
    await retryModal.getByLabel('Folder path', { exact: true }).fill('/downloads/movie-pack');
    await retryModal.getByRole('button', { name: 'Interactive Import', exact: true }).click();
    await retryModal.getByRole('table', { name: 'Interactive import files', exact: true }).waitFor();
    await retryModal.getByRole('combobox', { name: 'Import mode', exact: true }).selectOption('move');
    state.nextBatchStatus = 429;
    const beforeMovePreviews = state.manualPreviews.length;
    await retryModal.getByRole('button', { name: 'Import 2 selected files', exact: true }).click();
    await retryModal.getByText(/Command history is full\. Nothing in this batch was queued\./).waitFor();
    assert.equal(state.manualPreviews.length, beforeMovePreviews + 2);
    assert.equal(state.manualPreviews[beforeMovePreviews].mode, 'move');
    const movePreviewIds = [state.manualPreviews[beforeMovePreviews].id, state.manualPreviews[beforeMovePreviews + 1].id];
    const moveBatchOpIds = [...state.manualBatches.at(-1).operation_ids];
    assert.deepEqual(moveBatchOpIds, movePreviewIds, 'Move batch must submit exact Move preview IDs');

    // Switch mode from Move to Copy on the failed rows and retry -> must create fresh Copy previews.
    await retryModal.getByRole('combobox', { name: 'Import mode', exact: true }).selectOption('copy');
    const beforeCopyPreviews = state.manualPreviews.length;
    state.nextBatchStatus = 500;
    await retryModal.getByRole('button', { name: 'Import 2 selected files', exact: true }).click();
    await retryModal.getByRole('button', { name: 'Reconcile queued imports', exact: true }).waitFor();
    assert.equal(state.manualPreviews.length, beforeCopyPreviews + 2);
    assert.equal(state.manualPreviews[beforeCopyPreviews].mode, 'copy');
    assert.equal(state.manualPreviews[beforeCopyPreviews + 1].mode, 'copy');
    const copyPreviewIds = [state.manualPreviews[beforeCopyPreviews].id, state.manualPreviews[beforeCopyPreviews + 1].id];
    const copyBatchOpIds = [...state.manualBatches.at(-1).operation_ids];
    assert.deepEqual(copyBatchOpIds, copyPreviewIds, 'Copy retry must submit exact newly created Copy preview IDs');
    for (const id of copyBatchOpIds) {
      assert.equal(moveBatchOpIds.includes(id), false, 'Copy retry must never reuse a Move preview operation ID');
    }

    // Reconcile returning preview + active_command:null MUST retain pendingBatch until explicit operator unlock.
    await retryModal.getByRole('button', { name: 'Reconcile queued imports', exact: true }).click();
    const unlockBtn = retryModal.getByRole('button', { name: 'Confirm earlier request settled & unlock', exact: true });
    await unlockBtn.waitFor();
    assert.equal(await retryModal.getByRole('button', { name: /Import .* selected/ }).isDisabled(), true);
    const dialogsBeforeUnlock = dialogMessages.length;
    await unlockBtn.click();
    await retryModal.getByText(/Unlocked 2 preview operation/).waitFor();
    assert.equal(dialogMessages.length, dialogsBeforeUnlock + 1, 'Unlock must prompt operator before unlocking');
    assert.match(dialogMessages.at(-1), /Confirm that the earlier import request has finished without queueing/);
    await retryModal.getByRole('button', { name: 'Import 2 selected files', exact: true }).click();
    await retryModal.getByText('Queued 2 files for import.').waitFor();
    assert.deepEqual(state.manualBatches.at(-1).operation_ids, copyPreviewIds, 'Unlocked matching Copy request reuses exact Copy preview IDs');
    await retryModal.getByRole('button', { name: 'Close', exact: true }).click();
    await retryModal.waitFor({ state: 'hidden' });

    // 5. InteractiveImportModal launchable from Queue & Wanted
    await page.goto(`${origin}/#/activity/queue`);
    await page.getByRole('button', { name: 'Interactive Import', exact: true }).first().click();
    const queueModal = page.getByRole('dialog', { name: 'Interactive Import', exact: true });
    await queueModal.waitFor();
    await queueModal.getByRole('button', { name: 'Close', exact: true }).click();

    await page.goto(`${origin}/#/wanted/missing`);
    await page.getByRole('button', { name: 'Interactive Import', exact: true }).click();
    const wantedModal = page.getByRole('dialog', { name: 'Interactive Import', exact: true });
    await wantedModal.waitFor();
    await wantedModal.getByRole('button', { name: 'Close', exact: true }).click();

    // 6. PathPicker wired into the remaining 4 server path inputs (LibraryDestination already tested above)
    await page.goto(`${origin}/#/add/import`);
    await page.getByRole('button', { name: 'Browse root folders', exact: true }).click();
    const impExistingPicker = page.getByRole('dialog', { name: 'Choose a server folder', exact: true });
    await impExistingPicker.getByRole('button', { name: 'tv/' }).click();
    await impExistingPicker.getByRole('status').filter({ hasText: /^\/tv$/ }).waitFor();
    await impExistingPicker.getByRole('button', { name: 'Use this folder', exact: true }).click();
    assert.equal(await page.getByLabel('Add a root folder', { exact: true }).inputValue(), '/tv');

    await page.goto(`${origin}/#/movies/2`);
    const manualDetails = page.locator('details', { hasText: 'Manual import' }).first();
    if (!(await manualDetails.evaluate(el => el.open))) await manualDetails.locator('summary').first().click();
    await manualDetails.getByLabel('Source file', { exact: true }).fill('/downloads/Arrival.mkv');
    await manualDetails.getByRole('button', { name: 'Browse destination folders', exact: true }).click();
    const destPicker = page.getByRole('dialog', { name: 'Choose a server folder', exact: true });
    await destPicker.getByRole('button', { name: 'movies/' }).click();
    await destPicker.getByRole('status').filter({ hasText: /^\/movies$/ }).waitFor();
    await destPicker.getByRole('button', { name: 'Use this folder', exact: true }).click();
    assert.equal(await manualDetails.getByLabel('Destination file', { exact: true }).inputValue(), '/movies/Arrival.mkv');

    const scanDetails = page.locator('details', { hasText: 'Downloaded scan' }).first();
    if (!(await scanDetails.evaluate(el => el.open))) await scanDetails.locator('summary').first().click();
    await scanDetails.getByRole('button', { name: 'Browse downloaded files or folders', exact: true }).click();
    const scanPicker = page.getByRole('dialog', { name: 'Choose a server file or folder', exact: true });
    await scanPicker.getByRole('button', { name: 'downloads/' }).click();
    await scanPicker.getByRole('status').filter({ hasText: /^\/downloads$/ }).waitFor();
    await scanPicker.getByRole('button', { name: 'Use this folder', exact: true }).click();
    assert.equal(await scanDetails.getByLabel('Downloaded file or folder', { exact: true }).inputValue(), '/downloads');

    await page.goto(`${origin}/#/settings/mediamanagement`);
    const policy = page.getByRole('region', { name: 'Import policy', exact: true });
    await policy.getByRole('button', { name: 'Browse import scripts', exact: true }).click();
    const scriptPicker = page.getByRole('dialog', { name: 'Choose a server file', exact: true });
    await scriptPicker.getByRole('button', { name: 'downloads/' }).click();
    await scriptPicker.getByRole('button', { name: 'post-import.sh' }).click();
    assert.equal(await policy.getByLabel('Absolute import script path', { exact: true }).inputValue(), '/downloads/post-import.sh');

    assert.deepEqual(errors, []);
    console.log('PASS #892 unified interactive search, RankedReleases columns/filters/popover, InteractiveImportModal (TV+Movie), 5 PathPickers, and axe-core WCAG 2.2 AA audits.');
  },
);
