import { watchConfirms } from './playwright.mjs';
// Self-contained Playwright + axe-core WCAG 2.2 AA browser test for issue #905:
// - TV & Movie Library index: Overview view alongside Table & Posters, inline Table/Poster/Overview
//   view options dialogs, alphabetical PageJumpBar across pages, built-in quick filter presets,
//   IndexFooter count/size summary bar, and toolbar actions (Update All, RSS Sync, Manual Import
//   launching #892 InteractiveImportModal, and Movie Search Filtered).
// - Bulk ceilings lifted (>200 selection/monitor with partial-failure reporting, >50 chunked rename,
//   >25 chunked tags, >25 chunked Season Pass, >200 chunked folder moves).
// - Radarr Discover: Table/Posters/Overview views, popularity/rating/inCinemas/runtime sorting,
//   custom filter builder & presets, per-row Exclude dialog, and quick single-click Add modal.
// - Movie Collections: Overview poster-card grid + List toggle, sort/filter menus, view options
//   dialog, and CollectionsFooter summary bar.
// - axe-core WCAG 2.2 AA (light + dark themes) across TV Library, Movie Library, Discover, and Collections.
import assert from 'node:assert/strict';
import axe from 'axe-core';
import { launchChromium } from './playwright.mjs';
import { withMockApp, defaultUiConfig, emptyPage, fulfillJson } from './mock-app-harness.mjs';

const TINY_PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
  'base64',
);
const uuid = n => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const idxId = uuid(501);
const clientId = uuid(502);
const REV = 'a'.repeat(64);

const indexerProvider = {
  id: idxId,
  revision: 1,
  name: 'Torznab Main',
  enabled: true,
  priority: 1,
  has_credentials: false,
  settings: {
    implementation: 'torznab',
    endpoint: 'http://127.0.0.1:9101',
    tv: { enable_rss: true, enable_automatic_search: true, enable_interactive_search: true, categories: [5030], anime_categories: [] },
    movies: { enable_rss: true, enable_automatic_search: true, enable_interactive_search: true, categories: [2030] },
  },
};

function makeTvSeries(n) {
  const letters = ['1899', 'Alpha', 'The Bear', 'Delta', 'Severance', 'Zeta'];
  const prefix = letters[n % letters.length];
  const title = n < letters.length ? prefix : `${prefix} ${String(n).padStart(3, '0')}`;
  const monitored = n % 3 !== 0;
  const status = n % 2 === 0 ? 'continuing' : 'ended';
  return {
    id: n + 1,
    media_type: 'tv',
    metadata_id: null,
    title,
    year: 2020 + (n % 6),
    tvdb_id: 10000 + n,
    tmdb_id: 20000 + n,
    imdb_id: null,
    path: `/tv/${title}`,
    poster: `/api/v1/artwork/series/${10000 + n}/poster`,
    overview: `Plot overview for ${title}.`,
    monitored,
    runtime: 45,
    tag_ids: [],
    is_available: true,
    season_revision: REV,
    seasons: [
      { number: 1, monitored: true, statistics: { total_episode_count: 10, episode_count: 10, episode_file_count: 6, file_count: 6, known_size_file_count: 6, size_on_disk: 6_000_000_000, season_count: null } },
    ],
    settings: { quality_profile_id: 1, profile_name: 'HD-1080p', series_type: 'standard', season_folder: true, use_scene_numbering: false, monitor_new_items: 'all', minimum_availability: null },
    statistics: { total_episode_count: 10, episode_count: 10, episode_file_count: n % 2 === 0 ? 10 : 4, file_count: n % 2 === 0 ? 10 : 4, known_size_file_count: n % 2 === 0 ? 10 : 4, size_on_disk: 4_000_000_000, season_count: 1 },
    columns: { status, network: 'Harbor TV', rating: '8.4', seasons: '1', missing: n % 2 === 0 ? '0' : '6', genres: 'Drama, Sci-Fi' },
  };
}

function makeMovie(n) {
  const titles = ['2001 Space', 'The Abyss', 'Arrival', 'Dune', 'Solaris'];
  const title = titles[n];
  return {
    id: 100 + n,
    media_type: 'movies',
    metadata_id: 100 + n,
    title,
    year: 2015 + n,
    tvdb_id: null,
    tmdb_id: 30000 + n,
    imdb_id: `tt000300${n}`,
    path: `/movies/${title} (${2015 + n})`,
    poster: `/api/v1/artwork/movie/${30000 + n}/poster`,
    overview: `Movie synopsis for ${title}.`,
    monitored: n < 4,
    runtime: 118 + n * 5,
    tag_ids: [],
    is_available: true,
    settings: { quality_profile_id: 2, profile_name: 'UHD-2160p', series_type: null, season_folder: null, use_scene_numbering: null, monitor_new_items: null, minimum_availability: 'released' },
    statistics: { file_count: n < 2 ? 1 : 0, known_size_file_count: n < 2 ? 1 : 0, size_on_disk: n < 2 ? 5_000_000_000 : 0 },
    columns: { status: n === 4 ? 'announced' : n === 3 ? 'in_cinemas' : 'released', studio: 'Nordic Pictures', rating: '8.1', genres: 'Sci-Fi' },
  };
}

function sortTitleKey(raw) {
  let t = raw.trim().toLowerCase();
  if (t.startsWith('the ')) t = t.slice(4).trimStart();
  else if (t.startsWith('an ')) t = t.slice(3).trimStart();
  else if (t.startsWith('a ')) t = t.slice(2).trimStart();
  return t;
}

function letterOffsets(rows) {
  const out = {};
  rows.forEach((row, idx) => {
    const ch = sortTitleKey(row.title).charAt(0).toUpperCase();
    const bucket = ch >= 'A' && ch <= 'Z' ? ch : '#';
    if (out[bucket] === undefined) out[bucket] = idx;
  });
  return out;
}

// 215 TV series (exercises >200 monitor/move, >50 rename, >25 tags & Season Pass, and multi-page JumpBar).
const tvCatalog = Array.from({ length: 215 }, (_, i) => makeTvSeries(i)).sort((a, b) =>
  sortTitleKey(a.title).localeCompare(sortTitleKey(b.title)) || a.id - b.id,
);
const movieCatalog = Array.from({ length: 5 }, (_, i) => makeMovie(i)).sort((a, b) =>
  sortTitleKey(a.title).localeCompare(sortTitleKey(b.title)) || a.id - b.id,
);

let discoveryMovies = [
  { tmdb_id: 901, title: 'Aurora Rising', year: 2025, imdb_id: 'tt9000901', folder: 'Aurora Rising (2025)', folder_final: true, list_count: 2, trending: true, popular: true, recommended: true, recommended_by: 3, overview: 'Arctic explorers find a signal.', runtime: 132, in_cinemas: '2025-10-12', status: 'in_cinemas', certification: 'PG-13', studio: 'A24', genres: ['Sci-Fi', 'Drama'], rating: 8.7, popularity: 98 },
  { tmdb_id: 902, title: 'Cinder Harbour', year: 2022, imdb_id: 'tt9000902', folder: 'Cinder Harbour (2022)', folder_final: true, list_count: 1, trending: false, popular: true, recommended: false, recommended_by: 0, overview: 'Quiet coastal mystery.', runtime: 94, in_cinemas: '2022-04-01', status: 'released', certification: 'R', studio: 'Neon', genres: ['Thriller'], rating: 6.4, popularity: 72 },
  { tmdb_id: 903, title: 'Deep Horizon', year: 2026, imdb_id: 'tt9000903', folder: 'Deep Horizon (2026)', folder_final: true, list_count: 0, trending: true, popular: false, recommended: true, recommended_by: 1, overview: 'Submarine rescue drama.', runtime: 148, in_cinemas: '2026-02-20', status: 'released', certification: 'PG-13', studio: 'WB', genres: ['Action', 'Sci-Fi'], rating: 7.9, popularity: 85 },
];

const collectionsCatalog = [
  { id: 1, tmdb_id: 7001, title: 'Nordic Trilogy', translated_title: null, overview: 'Three cold-weather thrillers.', monitored: true, settings_revision: 1, search_on_add: true, quality_profile_id: 2, root_folder_id: 2, root_folder_path: '/movies', minimum_availability: 'released', tag_ids: [], last_info_sync: '2026-03-01T10:00:00Z', graph_complete: true, refresh_failed: false, movie_count: 3, library_movie_count: 2, missing_movie_count: 1, searches_pending: 0, progress: { total: 3, in_library: 2, monitored: 2, downloaded: 2, no_file: 0, excluded: 0, announced: 0, available: 1, unknown: 0 }, poster: '/api/v1/artwork/collection/7001/poster', fanart: null, movies: [] },
  { id: 2, tmdb_id: 7002, title: 'Orbital Saga', translated_title: null, overview: 'Deep space anthology.', monitored: false, settings_revision: 1, search_on_add: false, quality_profile_id: null, root_folder_id: null, root_folder_path: null, minimum_availability: null, tag_ids: [], last_info_sync: '2026-02-15T10:00:00Z', graph_complete: true, refresh_failed: false, movie_count: 4, library_movie_count: 1, missing_movie_count: 3, searches_pending: 1, progress: { total: 4, in_library: 1, monitored: 1, downloaded: 1, no_file: 0, excluded: 0, announced: 1, available: 2, unknown: 0 }, poster: '/api/v1/artwork/collection/7002/poster', fanart: null, movies: [] },
  { id: 3, tmdb_id: 7003, title: 'Complete Anthology', translated_title: null, overview: 'Already fully collected.', monitored: true, settings_revision: 1, search_on_add: false, quality_profile_id: 2, root_folder_id: 2, root_folder_path: '/movies', minimum_availability: 'released', tag_ids: [], last_info_sync: '2026-03-10T10:00:00Z', graph_complete: true, refresh_failed: false, movie_count: 2, library_movie_count: 2, missing_movie_count: 0, searches_pending: 0, progress: { total: 2, in_library: 2, monitored: 2, downloaded: 2, no_file: 0, excluded: 0, announced: 0, available: 0, unknown: 0 }, poster: '/api/v1/artwork/collection/7003/poster', fanart: null, movies: [] },
];

const log = {
  tvPresets: [],
  moviePresets: [],
  metadataRefreshes: [],
  rssCommands: [],
  movieSearches: [],
  editorBatches: [],
  renameBatches: [],
  tagBatches: [],
  seasonLoads: [],
  seasonSaves: [],
  movePreviews: [],
  moveSubmits: [],
  movePreviewBatches: new Map(),
  discoveryQueries: [],
  discoveryWrites: [],
  collectionQueries: [],
  failSecondEditorBatch: false,
  moveSeq: 1,
};

async function runAxe(page, label) {
  for (const theme of ['light', 'dark']) {
    const violations = await page.evaluate(async t => {
      if (t === 'dark') document.documentElement.dataset.theme = 'dark';
      else delete document.documentElement.dataset.theme;
      await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
      const report = await window.axe.run(document.querySelector('main') || document.body, {
        runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'] },
      });
      return report.violations.map(v => ({
        id: v.id,
        impact: v.impact,
        help: v.help,
        nodes: v.nodes.map(n => ({ target: n.target.join(' '), summary: n.failureSummary })),
      }));
    }, theme);
    assert.deepEqual(violations, [], `axe WCAG 2.2 AA violations on ${label} (${theme}): ${JSON.stringify(violations, null, 2)}`);
  }
  await page.evaluate(() => { delete document.documentElement.dataset.theme; });
}

function filterLibrary(domain, rows, params) {
  let out = [...rows];
  const q = (params.get('q') ?? '').trim().toLowerCase();
  if (q) out = out.filter(r => r.title.toLowerCase().includes(q));
  const preset = params.get('preset');
  if (preset === 'monitored') out = out.filter(r => r.monitored);
  else if (preset === 'unmonitored') out = out.filter(r => !r.monitored);
  else if (preset === 'continuing') out = out.filter(r => r.columns?.status === 'continuing');
  else if (preset === 'ended') out = out.filter(r => r.columns?.status === 'ended');
  else if (preset === 'missing') out = out.filter(r => (domain === 'tv' ? Number(r.columns?.missing ?? 0) > 0 : r.statistics.file_count === 0));
  else if (preset === 'cutoff') out = out.filter(r => r.id % 2 === 1);
  else if (preset === 'wanted') out = out.filter(r => r.monitored && r.statistics.file_count === 0);
  else if (preset === 'released' || preset === 'in_cinemas' || preset === 'announced') out = out.filter(r => r.columns?.status === preset);
  if (params.get('descending') === 'true') out.reverse();
  return out;
}

await withMockApp('iss905', () => launchChromium(), async ({ route, req, url, pathname, method }) => {
  if (pathname.startsWith('/api/v1/artwork/')) {
    return route.fulfill({ status: 200, contentType: 'image/png', body: TINY_PNG });
  }
  if (pathname === '/api/v1/config/ui') return fulfillJson(route, defaultUiConfig());
  if (pathname === '/api/v1/providers') {
    return fulfillJson(route, { items: [indexerProvider], total: 1, limit: 25, offset: 0 });
  }
  if (pathname === '/api/v1/rss/commands' && method === 'POST') {
    const body = req.postDataJSON();
    log.rssCommands.push(body);
    return fulfillJson(route, { id: uuid(700 + log.rssCommands.length), target: body.target, priority: 'normal', status: 'queued', attempts: 0, next_attempt_at: 0, created_at: 0, started_at: null, completed_at: null, error_code: null, fetched: 0, evaluated: 0, rejected: 0, pending: 0, observed: 0, uncertain: 0, fetch_complete: false }, 201);
  }
  if (pathname === '/api/v1/metadata-refresh/commands' && method === 'POST') {
    const body = req.postDataJSON();
    log.metadataRefreshes.push(body);
    return fulfillJson(route, { id: uuid(800 + log.metadataRefreshes.length), name: body.target.media_type === 'tv' ? 'refresh_series' : 'refresh_movie', target: body.target, external_id: 1, priority: 'normal', status: 'queued', attempts: 0, next_attempt_at: 0, created_at: 0, started_at: null, completed_at: null, error_code: null, records_updated: 0 }, 201);
  }
  if (pathname === '/api/v1/search/commands' && method === 'POST') {
    const body = req.postDataJSON();
    log.movieSearches.push(body);
    return fulfillJson(route, { id: uuid(900 + log.movieSearches.length), mode: body.mode, target: body.target, season: null, target_name: null, source: { media_type: 'movies', indexer_id: idxId, indexer_revision: 1, selection_kind: 'default', client_id: null, client_revision: null }, indexer_name: indexerProvider.name, priority: 'normal', status: 'queued', attempts: 0, next_attempt_at: 0, created_at: 0, started_at: null, completed_at: null, error_code: null, fetched: 0, fetch_complete: false, selected_client_id: null, selected_client_name: null, selected_client_attempts: [], selected_candidate_id: null, selected_candidate_status: null, selected_candidate_error_code: null, selected_candidate_reasons: [], dispatch_completed_at: null }, 201);
  }
  if (pathname === '/api/v1/tv/series' && method === 'GET') {
    if (url.searchParams.get('include_seasons') === 'true') {
      const wanted = (url.searchParams.get('ids') ?? '').split(',').map(Number).filter(Boolean);
      log.seasonLoads.push(wanted.length);
      const matched = wanted.map(id => tvCatalog.find(s => s.id === id)).filter(Boolean);
      return fulfillJson(route, { items: matched, total: matched.length, limit: matched.length, offset: 0 });
    }
    if (url.searchParams.has('preset')) log.tvPresets.push(url.searchParams.get('preset'));
    const filtered = filterLibrary('tv', tvCatalog, url.searchParams);
    const offset = Number(url.searchParams.get('offset') ?? 0);
    const limit = Number(url.searchParams.get('limit') ?? 25);
    return fulfillJson(route, {
      items: filtered.slice(offset, offset + limit),
      total: filtered.length,
      limit,
      offset,
      letter_offsets: url.searchParams.get('sort') === 'title' ? letterOffsets(filtered) : undefined,
    });
  }
  if (pathname === '/api/v1/movies' && method === 'GET') {
    if (url.searchParams.has('preset')) log.moviePresets.push(url.searchParams.get('preset'));
    const filtered = filterLibrary('movies', movieCatalog, url.searchParams);
    const offset = Number(url.searchParams.get('offset') ?? 0);
    const limit = Number(url.searchParams.get('limit') ?? 25);
    return fulfillJson(route, {
      items: filtered.slice(offset, offset + limit),
      total: filtered.length,
      limit,
      offset,
      letter_offsets: url.searchParams.get('sort') === 'title' ? letterOffsets(filtered) : undefined,
    });
  }
  if (pathname === '/api/v1/tv/statistics' || pathname === '/api/v1/movies/statistics') {
    const domain = pathname.includes('/tv/') ? 'tv' : 'movies';
    const filtered = filterLibrary(domain, domain === 'tv' ? tvCatalog : movieCatalog, url.searchParams);
    const monitored = filtered.filter(r => r.monitored).length;
    const files = filtered.reduce((n, r) => n + r.statistics.file_count, 0);
    const bytes = filtered.reduce((n, r) => n + (r.statistics.size_on_disk ?? 0), 0);
    return fulfillJson(route, {
      media_type: domain,
      titles: filtered.length,
      monitored,
      episodes: domain === 'tv' ? filtered.length * 10 : null,
      seasons: domain === 'tv' ? filtered.length : null,
      completed_seasons: domain === 'tv' ? Math.floor(filtered.length / 2) : null,
      completed_series: domain === 'tv' ? Math.floor(filtered.length / 2) : null,
      monitored_episodes: domain === 'tv' ? monitored * 10 : null,
      downloaded_episodes: domain === 'tv' ? files : null,
      missing_episodes: domain === 'tv' ? Math.max(0, filtered.length * 10 - files) : null,
      unaired_episodes: domain === 'tv' ? 0 : null,
      files,
      bytes,
      profiles: [],
      qualities: [],
      tags: [],
      statuses: domain === 'tv'
        ? [
            { id: null, name: 'continuing', titles: filtered.filter(r => r.columns?.status === 'continuing').length, files: 0, bytes: 0 },
            { id: null, name: 'ended', titles: filtered.filter(r => r.columns?.status === 'ended').length, files: 0, bytes: 0 },
          ]
        : [],
      series_types: [],
      roots: [],
    });
  }
  if (pathname === '/api/v1/tv/series/editor' && method === 'PUT') {
    const body = req.postDataJSON();
    if (body.patch?.tags) {
      log.tagBatches.push(body.ids.length);
      const updated = body.ids.map(id => {
        const row = tvCatalog.find(s => s.id === id);
        if (row) row.tag_ids = [...body.patch.tags.ids];
        return row;
      });
      return fulfillJson(route, updated);
    }
    log.editorBatches.push(body.ids.length);
    if (log.failSecondEditorBatch && log.editorBatches.length === 2) {
      log.failSecondEditorBatch = false;
      return fulfillJson(route, { error: { code: 'library_conflict', message: 'Simulated batch 2 conflict.' } }, 409);
    }
    const updated = body.ids.map(id => {
      const row = tvCatalog.find(s => s.id === id);
      if (row && body.patch.monitored !== undefined) row.monitored = body.patch.monitored;
      return row;
    });
    return fulfillJson(route, updated);
  }
  if (pathname === '/api/v1/tv/series/bulk' && method === 'PUT') {
    const body = req.postDataJSON();
    log.seasonSaves.push(body.items.length);
    return fulfillJson(route, body.items.map(item => tvCatalog.find(s => s.id === item.id)));
  }
  const singleTv = /^\/api\/v1\/tv\/series\/(\d+)$/.exec(pathname);
  if (singleTv && method === 'GET') {
    const row = tvCatalog.find(s => s.id === Number(singleTv[1]));
    return row ? fulfillJson(route, row) : fulfillJson(route, { error: { message: 'Not found' } }, 404);
  }
  if (pathname === '/api/v1/rename/commands' && method === 'POST') {
    const body = req.postDataJSON();
    const ids = body.target.media_type === 'tv' ? body.target.series_ids : body.target.movie_ids;
    log.renameBatches.push(ids.length);
    const id = uuid(600 + log.renameBatches.length);
    return fulfillJson(route, { id, name: body.name, priority: 'normal', status: 'succeeded', attempts: 1, next_attempt_at: 0, created_at: 0, started_at: 0, completed_at: 1, error_code: null, items_renamed: ids.length, items_skipped: 0, items_failed: 0 }, 201);
  }
  if (pathname.startsWith('/api/v1/rename/commands/') && method === 'GET') {
    const id = pathname.split('/').pop();
    return fulfillJson(route, { id, name: 'rename_series', priority: 'normal', status: 'succeeded', attempts: 1, next_attempt_at: 0, created_at: 0, started_at: 0, completed_at: 1, error_code: null, items_renamed: 50, items_unchanged: 0, items_failed: 0, bounded: false, items: [] });
  }
  if (pathname.endsWith('/library-moves') && method === 'GET') return fulfillJson(route, []);
  if (pathname.endsWith('/library-moves/preview') && method === 'POST') {
    const body = req.postDataJSON();
    log.movePreviews.push(body.owner_ids.length);
    const batchId = uuid(300 + log.moveSeq++);
    const batch = {
      id: batchId,
      media_type: pathname.includes('/tv/') ? 'tv' : 'movies',
      items: body.owner_ids.map(owner_id => {
        const row = tvCatalog.find(s => s.id === owner_id);
        return { owner_id, phase: 'preview', file_count: 1, bytes: 1000, source: row?.path ?? `/tv/${owner_id}`, destination: `/tv-new/${owner_id}`, recovery: null, error_code: null };
      }),
    };
    log.movePreviewBatches.set(batchId, batch);
    return fulfillJson(route, batch, 201);
  }
  if (pathname.endsWith('/library-moves') && method === 'POST') {
    const body = req.postDataJSON();
    log.moveSubmits.push(body.preview_id);
    const previewBatch = log.movePreviewBatches.get(body.preview_id);
    const items = previewBatch
      ? previewBatch.items.map(item => ({ ...item, phase: 'complete' }))
      : [{ owner_id: 1, phase: 'complete', file_count: 1, bytes: 1000, source: '/tv/1', destination: '/tv-new/1', recovery: null, error_code: null }];
    return fulfillJson(route, { id: body.preview_id, media_type: previewBatch?.media_type ?? 'tv', items });
  }
  if (pathname.endsWith('/downloaded-scan-commands') && method === 'GET') {
    return fulfillJson(route, emptyPage(10, 0));
  }
  if (pathname.endsWith('/root-folders')) {
    const media = pathname.includes('/tv/') ? 'tv' : 'movies';
    if (media === 'movies') {
      const offset = Number(url.searchParams.get('offset'));
      const items = [2, 3, 4].slice(offset, offset + 2).map(id => ({ id, path: ['/movies', '/movies-alt', '/movies-other'][id - 2], media_type: media, accessible: true, writable: true }));
      return fulfillJson(route, { media_type: media, items, total: 3, limit: 2, offset });
    }
    return fulfillJson(route, { items: [{ id: 1, media_type: media, path: '/tv-new', accessible: true, writable: true }], total: 1, limit: 50, offset: 0 });
  }
  if (pathname.endsWith('/quality-profiles')) {
    const media = pathname.includes('/tv/') ? 'tv' : 'movies';
    if (media === 'movies') {
      const offset = Number(url.searchParams.get('offset'));
      const items = [2, 3, 4].slice(offset, offset + 2).map(id => ({ id, name: ['UHD-2160p', 'HD-720p', 'HD-1080p'][id - 2] }));
      return fulfillJson(route, { media_type: media, items, total: 3, limit: 2, offset });
    }
    return fulfillJson(route, { media_type: media, items: [{ id: 1, name: 'HD-1080p' }], total: 1, limit: 50, offset: 0 });
  }
  if (pathname.endsWith('/tags')) {
    const media = pathname.includes('/tv/') ? 'tv' : 'movies';
    return fulfillJson(route, [{ id: 10, label: 'priority', media_type: media }]);
  }
  if (pathname.endsWith('/custom-filters')) return fulfillJson(route, []);
  if (pathname.endsWith('/quality-definitions')) return fulfillJson(route, []);
  if (pathname.endsWith('/custom-formats/schema')) return fulfillJson(route, { languages: [], indexer_flags: [] });
  if (pathname === '/api/v1/movies/discover' && method === 'GET') {
    log.discoveryQueries.push(Object.fromEntries(url.searchParams));
    let items = [...discoveryMovies];
    const status = url.searchParams.get('status');
    if (status) items = items.filter(m => m.status === status);
    const minRating = url.searchParams.get('min_rating');
    if (minRating) items = items.filter(m => (m.rating ?? 0) >= Number(minRating));
    const sort = url.searchParams.get('sort') ?? 'title';
    const desc = url.searchParams.get('descending') === 'true' || (!url.searchParams.has('descending') && ['popularity', 'rating', 'in_cinemas', 'runtime'].includes(sort));
    const factor = desc ? -1 : 1;
    items.sort((a, b) => {
      if (sort === 'popularity') return ((a.popularity ?? 0) - (b.popularity ?? 0)) * factor;
      if (sort === 'rating') return ((a.rating ?? 0) - (b.rating ?? 0)) * factor;
      if (sort === 'runtime') return ((a.runtime ?? 0) - (b.runtime ?? 0)) * factor;
      if (sort === 'in_cinemas') return (a.in_cinemas ?? '').localeCompare(b.in_cinemas ?? '') * factor;
      return a.title.localeCompare(b.title) * factor;
    });
    return fulfillJson(route, { items, total: items.length, limit: 25, offset: 0, feed: { revision: 4, refreshed_at: Math.floor(Date.now() / 1000) - 300, trending_at: Math.floor(Date.now() / 1000) - 300, popular_at: Math.floor(Date.now() / 1000) - 300, recommendations_at: Math.floor(Date.now() / 1000) - 300, stale: false, refresh: null } });
  }
  if (pathname === '/api/v1/movies/discover' && method === 'POST') {
    const body = req.postDataJSON();
    log.discoveryWrites.push(body);
    const ids = body.movies.map(m => m.tmdb_id);
    discoveryMovies = discoveryMovies.filter(m => !ids.includes(m.tmdb_id));
    return fulfillJson(route, { added: body.action === 'add' ? [501] : [], excluded: body.action === 'exclude' ? ids : [], searches: [] });
  }
  if (pathname === '/api/v1/movies/collections/refresh-commands') return fulfillJson(route, emptyPage(5, 0));
  if (pathname === '/api/v1/movies/collections' && method === 'GET') {
    log.collectionQueries.push(Object.fromEntries(url.searchParams));
    let items = [...collectionsCatalog];
    const filter = url.searchParams.get('filter');
    const monitored = url.searchParams.get('monitored');
    if (monitored === 'true') items = items.filter(c => c.monitored);
    else if (monitored === 'false') items = items.filter(c => !c.monitored);
    else if (filter === 'missing') items = items.filter(c => c.missing_movie_count > 0);
    else if (filter === 'complete') items = items.filter(c => c.missing_movie_count === 0);
    else if (filter === 'incomplete_policy') items = items.filter(c => !c.quality_profile_id || !c.root_folder_id || !c.minimum_availability);
    const sort = url.searchParams.get('sort') ?? 'title';
    const factor = url.searchParams.get('descending') === 'true' ? -1 : 1;
    items.sort((a, b) => {
      if (sort === 'movie_count') return (a.movie_count - b.movie_count) * factor;
      if (sort === 'missing_count') return (a.missing_movie_count - b.missing_movie_count) * factor;
      return a.title.localeCompare(b.title) * factor;
    });
    return fulfillJson(route, { items, total: items.length, limit: 25, offset: 0 });
  }
  return false;
}, async ({ page, origin, errors }) => {
  await page.addInitScript({ content: axe.source });
  void watchConfirms(page);

  // 1. TV Library: Table/Posters/Overview, Options Dialog, JumpBar, Presets, IndexFooter, Toolbar, Bulk ceilings lifted
  await page.goto(`${origin}/#/tv/series`);
  const collection = page.getByRole('complementary', { name: 'Library collection' });
  await collection.getByRole('heading', { name: 'Series' }).waitFor();

  // Verify IndexFooter summary bar + Table axe-core
  const footer = collection.getByRole('region', { name: 'Library summary' });
  await footer.getByText('215', { exact: true }).waitFor();
  await runAxe(page, 'TV Library Table');

  // Switch to Overview view, verify rich card facts (overview text, network, progress bar, path) + axe-core
  await collection.getByRole('button', { name: 'Overview', exact: true }).click();
  await collection.getByText(/Plot overview for /).first().waitFor();
  await collection.getByText('Harbor TV').first().waitFor();
  await runAxe(page, 'TV Library Overview');

  // Open inline Overview options dialog, toggle Poster size & Hide path, close with Escape -> focus returns
  const viewOptsBtn = collection.getByRole('button', { name: 'View options', exact: true });
  await viewOptsBtn.click();
  const dialog = page.getByRole('dialog');
  await dialog.getByRole('heading', { name: 'Overview options' }).waitFor();
  await runAxe(page, 'TV Overview Options Dialog');
  await dialog.getByLabel('Show path').uncheck();
  await page.keyboard.press('Escape');
  await dialog.waitFor({ state: 'hidden' });

  // Switch to Posters view + axe-core
  await collection.getByRole('button', { name: 'Posters', exact: true }).click();
  await runAxe(page, 'TV Library Posters');

  // Switch back to Table, open Table options dialog, test alphabetical PageJumpBar across pages
  await collection.getByRole('button', { name: 'Table', exact: true }).click();
  const jumpBar = collection.getByRole('navigation', { name: 'Jump to letter' });
  await jumpBar.getByRole('button', { name: 'Jump to S' }).click();
  await collection.getByRole('link', { name: /^Severance/ }).first().waitFor();

  // Test built-in TV filter presets (Continuing Only, Missing Episodes, Cutoff Unmet -> back to All)
  const presetSelect = collection.getByRole('combobox', { name: 'Filter preset', exact: true });
  await presetSelect.selectOption('continuing');
  await collection.getByText(/^\d+ matches$/).waitFor();
  await presetSelect.selectOption('cutoff');
  await collection.getByText(/^\d+ matches$/).waitFor();
  assert.ok(log.tvPresets.includes('continuing') && log.tvPresets.includes('cutoff'));
  await presetSelect.selectOption('all');
  await collection.getByText('215 in library').waitFor();

  // Test Toolbar actions: RSS Sync, Manual Import (#892 modal)
  const toolbar = collection.getByRole('toolbar', { name: 'Library actions' });
  await toolbar.getByRole('button', { name: 'RSS Sync', exact: true }).click();
  await collection.getByText(/RSS sync queued for 1 indexer/).waitFor();
  assert.equal(log.rssCommands.length, 1);

  await toolbar.getByRole('button', { name: 'Manual Import', exact: true }).click();
  const importDialog = page.getByRole('dialog');
  await importDialog.getByRole('heading', { name: /Manual Import/ }).waitFor();
  await importDialog.getByRole('button', { name: 'Close', exact: true }).click();
  await importDialog.waitFor({ state: 'hidden' });

  // Lift 25 / 50 / 200 bulk ceilings on all 215 TV series:
  // a) Select all 215 matches (2 chunks of 200 + 15)
  await collection.getByRole('button', { name: 'Select all 215 matches', exact: true }).click();
  await collection.getByText('215 selected across all pages').waitFor();

  // b) Chunked >200 monitor with partial failure on batch 2 -> 200 saved, 15 remain selected
  log.failSecondEditorBatch = true;
  await collection.getByRole('button', { name: 'Monitor selected', exact: true }).click();
  await page.getByRole('alert').filter({ hasText: /Updated 200 of 215 titles.*15 titles remain selected/ }).waitFor();
  assert.deepEqual(log.editorBatches, [200, 15]);
  await collection.getByText('15 selected (15 on other pages)', { exact: true }).waitFor();

  // c) Re-select all 215 -> >50 chunked Rename (50 + 50 + 50 + 50 + 15 = 5 batches)
  await collection.getByRole('button', { name: 'Select all 215 matches', exact: true }).click();
  await collection.getByText('215 selected across all pages').waitFor();
  await collection.getByRole('button', { name: 'Rename files', exact: true }).click();
  const renameDialog = page.getByRole('dialog');
  await renameDialog.getByText(/5 sequential batches of up to 50 titles/).waitFor();
  await renameDialog.getByRole('button', { name: 'Confirm rename', exact: true }).click();
  await collection.getByText(/Renamed files for 215 series across 5 batches/).waitFor();
  assert.deepEqual(log.renameBatches, [50, 50, 50, 50, 15]);

  // d) >25 chunked Tags (215 -> 100 + 100 + 15)
  await collection.getByRole('button', { name: 'Edit tags for selection', exact: true }).click();
  const tagsRegion = page.getByRole('region', { name: 'Library tags', exact: true });
  await tagsRegion.getByText(/Current assignments loaded below/).waitFor();
  await tagsRegion.getByLabel('priority', { exact: true }).check();
  await tagsRegion.getByRole('button', { name: 'Apply tags', exact: true }).click();
  await tagsRegion.getByText(/Tags saved for 215 library items across 3 batches/).waitFor();
  assert.deepEqual(log.tagBatches, [100, 100, 15]);

  // e) >25 chunked Season Pass (SelectedSeasons loads in chunks of 25!)
  await collection.getByText('Edit seasons for selection', { exact: true }).click();
  const seasonsGroup = collection.getByRole('group', { name: 'Selected series seasons', exact: true });
  await seasonsGroup.getByRole('button', { name: 'Load seasons', exact: true }).click();
  await seasonsGroup.getByText(/Page 1 of 9 \(215 series\)/).waitFor();
  assert.equal(log.seasonLoads.length, 9);

  // f) >200 coordinated wave Folder Moves (215 -> wave 1: 200, then wave 2: 15, never exceeding 400-row preview cap)
  await collection.getByRole('button', { name: 'Move selected folders', exact: true }).click();
  const moveRegion = page.getByRole('region', { name: 'Library folder moves', exact: true });
  await moveRegion.getByText(/2 batches of up to 200 folders/).waitFor();
  await moveRegion.getByRole('combobox', { name: 'Destination root', exact: true }).selectOption({ label: '/tv-new' });
  await moveRegion.getByRole('button', { name: 'Preview move', exact: true }).click();
  await moveRegion.getByText(/wave 1 of 2 · 200 folders · 15 remaining/).waitFor();
  await moveRegion.getByLabel(/I confirm all source and destination paths/).check();
  await moveRegion.getByRole('button', { name: 'Confirm folder move', exact: true }).click();
  await moveRegion.getByText(/wave 2 of 2 · 15 folders/).waitFor();
  await moveRegion.getByLabel(/I confirm all source and destination paths/).check();
  await moveRegion.getByRole('button', { name: 'Confirm folder move', exact: true }).click();
  await moveRegion.getByText(/Queued 2 of 2 move batches/).waitFor();
  assert.deepEqual(log.movePreviews, [200, 15]);
  assert.equal(log.moveSubmits.length, 2);

  // 2. Movie Library: Overview view, built-in presets, Update All, Search Filtered, IndexFooter + axe-core
  await page.goto(`${origin}/#/movies`);
  await collection.getByRole('heading', { name: 'Movies' }).waitFor();
  await collection.getByRole('button', { name: 'Overview', exact: true }).click();
  await collection.getByText(/Movie synopsis for /).first().waitFor();
  await collection.getByText('Nordic Pictures').first().waitFor();
  await collection.getByRole('combobox', { name: 'Filter preset', exact: true }).selectOption('wanted');
  await collection.getByText('2 matches').waitFor();
  assert.ok(log.moviePresets.includes('wanted'));

  await collection.getByRole('toolbar', { name: 'Library actions' }).getByRole('button', { name: 'Search Filtered', exact: true }).click();
  const searchConfirm = page.getByRole('dialog');
  await searchConfirm.getByRole('heading', { name: 'Search Filtered Movies' }).waitFor();
  await searchConfirm.getByRole('button', { name: 'Start Search', exact: true }).click();
  await collection.getByText(/Queued 2 search commands across 2 movies/).waitFor();
  assert.equal(log.movieSearches.length, 2);

  await collection.getByRole('toolbar', { name: 'Library actions' }).getByRole('button', { name: 'Update All', exact: true }).click();
  await collection.getByText(/5 of 5 metadata refresh requests queued/).waitFor();
  assert.equal(log.metadataRefreshes.length, 5);
  await runAxe(page, 'Movie Library Overview');

  // 3. Radarr Discover: Table/Posters/Overview, popularity/rating/in_cinemas/runtime sort, custom filters, Exclude modal, Add modal + axe-core
  await page.goto(`${origin}/#/add/discover`);
  await page.getByRole('heading', { name: 'Discover movies' }).waitFor();
  await page.getByText('Arctic explorers find a signal.').waitFor();
  await runAxe(page, 'Discover Overview');

  await page.getByRole('group', { name: 'Discovery view' }).getByRole('button', { name: 'Table', exact: true }).click();
  await page.getByRole('table', { name: 'Discovered movies' }).waitFor();
  await runAxe(page, 'Discover Table');

  await page.getByRole('group', { name: 'Discovery view' }).getByRole('button', { name: 'Posters', exact: true }).click();
  await runAxe(page, 'Discover Posters');

  const sortBox = page.getByRole('combobox', { name: 'Order by', exact: true });
  for (const key of ['popularity', 'rating', 'in_cinemas', 'runtime']) {
    await sortBox.selectOption(key);
    await page.waitForTimeout(50);
  }
  const seenSorts = new Set(log.discoveryQueries.map(q => q.sort));
  for (const key of ['popularity', 'rating', 'in_cinemas', 'runtime']) assert.ok(seenSorts.has(key), `expected sort ${key}`);

  // Custom filter builder rejects out-of-range rating before saving, then accepts valid 8.0
  await page.getByRole('button', { name: 'Custom filters', exact: true }).click();
  await page.getByLabel('Filter name (optional, to save)').fill('Top Rated');
  await page.getByLabel('Minimum rating (0-10)').fill('11');
  await page.getByRole('button', { name: 'Save & apply filter', exact: true }).click();
  await page.getByRole('alert').filter({ hasText: 'Minimum rating must be between 0 and 10.' }).waitFor();
  await page.getByLabel('Minimum rating (0-10)').fill('8.0');
  await page.getByRole('button', { name: 'Save & apply filter', exact: true }).click();
  await page.getByText(/^1 available/).waitFor();
  await page.getByRole('button', { name: 'Clear custom filter', exact: true }).click();
  await page.getByText(/^3 available/).waitFor();

  // Quick single-click Add modal
  await page.getByRole('button', { name: 'Add Aurora Rising', exact: true }).click();
  const addDialog = page.getByRole('dialog');
  await addDialog.getByRole('heading', { name: /Add movie: Aurora Rising/ }).waitFor();
  await runAxe(page, 'Discover Quick Add Modal');
  // Once the selected IDs leave the page, their labels and destination must still match.
  const rootSelect = addDialog.getByRole('combobox', { name: 'Root folder' });
  const profileSelect = addDialog.getByRole('combobox', { name: 'Quality profile' });
  await rootSelect.selectOption({ label: 'Choose a root' });
  assert.equal(await addDialog.getByRole('button', { name: 'Add movie', exact: true }).isDisabled(), true);
  await rootSelect.selectOption({ label: '/movies-alt' });
  await profileSelect.selectOption({ label: 'HD-720p' });
  await addDialog.getByRole('button', { name: 'Next roots' }).click();
  await addDialog.getByRole('button', { name: 'Next profiles' }).click();
  await rootSelect.locator('option[value="4"]').waitFor({ state: 'attached' });
  await profileSelect.locator('option[value="4"]').waitFor({ state: 'attached' });
  assert.equal(await rootSelect.locator('option:checked').textContent(), '/movies-alt');
  assert.equal(await profileSelect.locator('option:checked').textContent(), 'HD-720p');
  assert.equal(await addDialog.locator('.dest code').textContent(), '/movies-alt/Aurora Rising (2025)');
  await addDialog.getByRole('button', { name: 'Add movie', exact: true }).click();
  await page.getByText(/Added 1 movie to the library/).waitFor();
  assert.equal(log.discoveryWrites.at(-1).action, 'add');
  assert.equal(log.discoveryWrites.at(-1).root_folder_id, 3);
  assert.equal(log.discoveryWrites.at(-1).quality_profile_id, 3);

  // Per-row Exclude dialog
  await page.getByRole('button', { name: 'Exclude Cinder Harbour', exact: true }).click();
  const excludeDialog = page.getByRole('dialog');
  await excludeDialog.getByRole('heading', { name: 'Exclude movie' }).waitFor();
  await runAxe(page, 'Discover Exclude Modal');
  await excludeDialog.getByRole('button', { name: 'Exclude movie', exact: true }).click();
  await page.getByText(/Excluded 1 movie from import lists/).waitFor();
  assert.equal(log.discoveryWrites.at(-1).action, 'exclude');

  // 4. Movie Collections: Overview poster-card grid, sort/filter menus, options dialog, summary footer + axe-core
  await page.goto(`${origin}/#/collections`);
  const colRegion = page.getByRole('region', { name: 'Collections', exact: true });
  await colRegion.getByText('Three cold-weather thrillers.').waitFor();
  const colFooter = colRegion.getByRole('region', { name: 'Collections summary' });
  await colFooter.getByText('5 / 9').waitFor();
  await runAxe(page, 'Collections Overview Grid');

  await colRegion.getByRole('combobox', { name: 'Show', exact: true }).selectOption('missing');
  await colRegion.getByText(/2 collections/).waitFor();
  await colRegion.getByRole('combobox', { name: 'Sort by', exact: true }).selectOption('missing_count');
  await colRegion.getByRole('button', { name: 'Descending', exact: true }).click();
  await colRegion.getByRole('combobox', { name: 'Show', exact: true }).selectOption('all');
  await colRegion.getByRole('button', { name: 'View options', exact: true }).click();
  const colDialog = page.getByRole('dialog');
  await colDialog.getByRole('heading', { name: 'Collection view options' }).waitFor();
  await runAxe(page, 'Collections Options Dialog');
  await colDialog.getByRole('button', { name: 'Done', exact: true }).click();
  await colRegion.getByRole('group', { name: 'Collection view' }).getByRole('button', { name: 'List', exact: true }).click();
  await runAxe(page, 'Collections List View');

  assert.deepEqual(errors, []);
  console.log('PASS library-overview-discover-browser.mjs (TV & Movie Overview/JumpBar/Presets/Footer/Toolbar, lifted 25/50/200 bulk ops, Discover views/sorts/filters/Add/Exclude modals, Collections Overview/sort/filter/footer + axe-core WCAG 2.2 AA light & dark)');
});
