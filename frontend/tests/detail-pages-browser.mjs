import { answerConfirm } from './playwright.mjs';
// Self-contained Playwright + axe-core browser test for issue #904:
// - Series detail: complete per-season collapsible accordions (multi-season + specials, >25 eps),
//   per-season monitor toggle, episode file progress bar, per-season auto-search and interactive
//   search in each season header, poster + fanart backdrop header, SeriesAlternateTitles,
//   all 6 external ID links (TVDB, IMDb, TVmaze, Trakt, MDBList, TMDB) + copy-ID buttons,
//   Manage Episodes modal trigger, and axe-core WCAG 2.2 AA audits (light + dark themes).
// - Movie detail: poster + fanart backdrop header, all 7 external ID links (IMDb, TMDb, Trakt,
//   Letterboxd, MDBList, Blu-ray.com, YouTube) + copy-ID buttons, NO duplicated history in
//   MovieFactsPanel, unified accessible tabs (Files, Extra Files, Cast & Crew, History, Search)
//   with keyboard navigation, one-click Search Movie auto-search button, Manage Files modal
//   trigger, and axe-core WCAG 2.2 AA audits (light + dark themes).
import assert from 'node:assert/strict';
import axe from 'axe-core';
import { launchChromium } from './playwright.mjs';
import { withMockApp, defaultUiConfig, emptyPage, fulfillJson } from './mock-app-harness.mjs';

const TINY_PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
  'base64',
);
const uuid = n => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const idxId = uuid(101);
const clientId = uuid(102);

const indexerProvider = {
  id: idxId,
  revision: 1,
  name: 'Fixture Torznab',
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
const downloadClient = {
  id: clientId,
  revision: 1,
  name: 'qBit Fixture',
  enabled: true,
  priority: 1,
  has_credentials: false,
  settings: {
    implementation: 'qbittorrent',
    endpoint: 'http://127.0.0.1:8080',
    tv: { category: 'tv', imported_category: null, recent_priority: 0, older_priority: 0, tags: [] },
    movies: { category: 'movies', imported_category: null, recent_priority: 0, older_priority: 0, tags: [] },
  },
};

const stats = (files, total) => ({
  total_episode_count: total,
  episode_count: total,
  episode_file_count: files,
  file_count: files,
  known_size_file_count: files,
  size_on_disk: files * 1_000_000_000,
  season_count: null,
});

// 107 total episodes across Specials (2), Season 1 (15), Season 2 (90) — proves seasons are never
// sliced at 25, tests 409 pagination_required adaptive step-down, and tests >100-ID monitor batching.
const allEpisodes = [
  { id: 1001, series_id: 1, season: 0, number: 1, title: 'Special Prelude', monitored: false, episode_file_id: 501, has_file: true, file_path: '/tv/Severance/Specials/S00E01.mkv', quality_name: 'WEBDL-1080p', air_date: '2022-01-01', air_date_utc: '2022-01-01T00:00:00Z', overview: 'Bonus prologue.' },
  { id: 1002, series_id: 1, season: 0, number: 2, title: 'Behind the Scenes', monitored: false, episode_file_id: null, has_file: false, file_path: null, quality_name: null, air_date: '2022-01-02', air_date_utc: '2022-01-02T00:00:00Z', overview: 'Making of.' },
  ...Array.from({ length: 15 }, (_, i) => ({
    id: 1100 + i,
    series_id: 1,
    season: 1,
    number: i + 1,
    title: `Season One Ep ${i + 1}`,
    monitored: true,
    episode_file_id: i < 10 ? 600 + i : null,
    has_file: i < 10,
    file_path: i < 10 ? `/tv/Severance/Season 01/S01E${String(i + 1).padStart(2, '0')}.mkv` : null,
    quality_name: i < 10 ? 'WEBDL-1080p' : null,
    air_date: `2022-02-${String(i + 1).padStart(2, '0')}`,
    air_date_utc: `2022-02-${String(i + 1).padStart(2, '0')}T08:00:00Z`,
    overview: `Episode ${i + 1} overview.`,
  })),
  ...Array.from({ length: 90 }, (_, i) => ({
    id: 1200 + i,
    series_id: 1,
    season: 2,
    number: i + 1,
    title: `Season Two Ep ${i + 1}`,
    monitored: true,
    episode_file_id: i < 5 ? 700 + i : null,
    has_file: i < 5,
    file_path: i < 5 ? `/tv/Severance/Season 02/S02E${String(i + 1).padStart(2, '0')}.mkv` : null,
    quality_name: i < 5 ? 'WEBDL-2160p' : null,
    air_date: `2025-01-${String((i % 28) + 1).padStart(2, '0')}`,
    air_date_utc: `2025-01-${String((i % 28) + 1).padStart(2, '0')}T08:00:00Z`,
    overview: `Season two chapter ${i + 1}.`,
  })),
];

const state = {
  series: {
    id: 1,
    media_type: 'tv',
    metadata_id: null,
    title: 'Severance',
    year: 2022,
    tvdb_id: 371980,
    tmdb_id: 95396,
    tvmaze_id: 44933,
    imdb_id: 'tt11280740',
    path: '/tv/Severance',
    poster: '/api/v1/artwork/series/371980/poster',
    fanart: '/api/v1/artwork/series/371980/fanart',
    monitored: true,
    runtime: 50,
    tag_ids: [],
    is_available: true,
    settings: {
      quality_profile_id: 1,
      profile_name: 'HD-1080p',
      episode_order: 'aired',
      dvd_available: false,
      series_type: 'standard',
      season_folder: true,
      use_scene_numbering: false,
      monitor_new_items: 'all',
      minimum_availability: null,
    },
    statistics: { ...stats(16, 107), season_count: 3 },
    seasons: [
      { number: 0, monitored: false, statistics: stats(1, 2) },
      { number: 1, monitored: true, statistics: stats(10, 15) },
      { number: 2, monitored: true, statistics: stats(5, 90) },
    ],
    season_revision: 'rev-1',
    series_facts: {
      overview: 'Office employees undergo a surgical memory split.',
      first_aired: '2022-02-18',
      next_airing: null,
      network: 'Apple TV+',
      status: 'continuing',
      genres: ['Drama', 'Sci-Fi', 'Thriller'],
      alternate_titles: [
        { title: 'Severance (2022)', source: 'xem' },
        { title: 'Lumon Industries', scene_season: 2, source: 'manual' },
      ],
    },
  },
  movie: {
    id: 2,
    media_type: 'movies',
    metadata_id: 20,
    title: 'Arrival',
    year: 2016,
    tvdb_id: null,
    tmdb_id: 329865,
    imdb_id: 'tt2543164',
    path: '/movies/Arrival (2016)',
    poster: '/api/v1/artwork/movie/329865/poster',
    fanart: '/api/v1/artwork/movie/329865/fanart',
    monitored: true,
    runtime: 116,
    tag_ids: [],
    is_available: true,
    settings: {
      quality_profile_id: 2,
      profile_name: 'UHD-2160p',
      series_type: null,
      season_folder: null,
      use_scene_numbering: null,
      monitor_new_items: null,
      minimum_availability: 'released',
    },
    statistics: { file_count: 1, known_size_file_count: 1, size_on_disk: 4_200_000_000 },
  },
  seasonPatches: [],
  monitorBatches: [],
  episodeLimitsRequested: [],
  tvSearchGroups: [],
  tvSearchGroupStarts: [],
  searchCommands: new Map(),
  searchInputs: [],
  historyCalls: [],
  extraFileCalls: 0,
};

async function runAxeAudit(page, label) {
  for (const theme of ['light', 'dark']) {
    const violations = await page.evaluate(async currentTheme => {
      if (currentTheme === 'dark') document.documentElement.dataset.theme = 'dark';
      else delete document.documentElement.dataset.theme;
      const report = await window.axe.run({
        runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'] },
      });
      return report.violations.map(v => ({
        id: v.id,
        impact: v.impact,
        help: v.help,
        nodes: v.nodes.map(n => ({ target: n.target, summary: n.failureSummary })),
      }));
    }, theme);
    assert.deepEqual(violations, [], `axe-core violations on ${label} (${theme}): ${JSON.stringify(violations, null, 2)}`);
  }
  await page.evaluate(() => { delete document.documentElement.dataset.theme; });
}

await withMockApp(
  'detail-pages-904',
  () => launchChromium(),
  ({ route, req, url, pathname, method }) => {
    if (pathname.startsWith('/api/v1/artwork/')) {
      return route.fulfill({ status: 200, contentType: 'image/png', body: TINY_PNG });
    }
    if (pathname === '/api/v1/config/ui') return fulfillJson(route, defaultUiConfig());
    if (pathname === '/api/v1/providers' && method === 'GET') {
      return fulfillJson(route, { items: [indexerProvider, downloadClient], total: 2, limit: 25, offset: 0 });
    }
    if (/^\/api\/v1\/(tv|movies)\/quality-profiles$/.test(pathname)) {
      return fulfillJson(route, { items: [{ id: 1, name: 'HD-1080p' }, { id: 2, name: 'UHD-2160p' }], total: 2, limit: 50, offset: 0 });
    }
    if (/^\/api\/v1\/(tv|movies)\/quality-definitions$/.test(pathname)) {
      const d = pathname.includes('/tv/') ? 'tv' : 'movies';
      return fulfillJson(route, [
        { id: 1, media_type: d, quality: { id: 3, name: 'HD' }, title: d === 'tv' ? 'WEBDL-1080p' : 'Bluray-2160p', min_size: 1, preferred_size: 50, max_size: 100 },
      ]);
    }
    if (/^\/api\/v1\/(tv|movies)\/custom-formats\/schema$/.test(pathname)) {
      const d = pathname.includes('/tv/') ? 'tv' : 'movies';
      return fulfillJson(route, {
        media_type: d,
        max_formats: 100,
        max_specifications: 25,
        conditions: [],
        presets: {},
        choices: {
          language: [{ value: 1, label: 'English' }],
          indexer_flag: [{ value: 1, label: 'Freeleech' }],
          ...(d === 'tv' ? { release_type: [{ value: 1, label: 'Single episode' }] } : {}),
        },
      });
    }
    if (/^\/api\/v1\/(tv|movies)\/(custom-formats|tags|saved-filters|custom-filters)(\/detail)?$/.test(pathname)) {
      return fulfillJson(route, []);
    }
    if (pathname === '/api/v1/tv/series' && method === 'GET') {
      return fulfillJson(route, { items: [state.series], total: 1, limit: 25, offset: 0 });
    }
    if (pathname === '/api/v1/tv/series/1' && method === 'GET') {
      return fulfillJson(route, state.series);
    }
    if (pathname === '/api/v1/tv/series/1' && method === 'PUT') {
      const body = req.postDataJSON();
      state.seasonPatches.push(body);
      if (Array.isArray(body.seasons)) {
        for (const change of body.seasons) {
          const target = state.series.seasons.find(s => s.number === change.number);
          if (target) target.monitored = change.monitored;
          for (const ep of allEpisodes) {
            if (ep.season === change.number) ep.monitored = change.monitored;
          }
        }
      }
      return fulfillJson(route, state.series);
    }
    if (pathname === '/api/v1/movies' && method === 'GET') {
      return fulfillJson(route, { items: [state.movie], total: 1, limit: 25, offset: 0 });
    }
    if (pathname === '/api/v1/movies/2' && method === 'GET') {
      return fulfillJson(route, state.movie);
    }
    if (pathname === '/api/v1/episodes' && method === 'GET') {
      const seasonParam = url.searchParams.get('season');
      const descending = url.searchParams.get('descending') === 'true';
      const limit = Number(url.searchParams.get('limit') || 25);
      const offset = Number(url.searchParams.get('offset') || 0);
      state.episodeLimitsRequested.push(limit);
      // Simulate 8 MiB byte-budget refusal at limit=500 to verify adaptive step-down recovery.
      if (seasonParam === null && limit >= 500) {
        return fulfillJson(
          route,
          { error: { code: 'pagination_required', message: 'Episode response exceeds byte budget; request a smaller page' } },
          409,
        );
      }
      let rows = allEpisodes.filter(ep => seasonParam === null || ep.season === Number(seasonParam));
      rows = [...rows].sort((a, b) =>
        descending ? (b.season - a.season || b.number - a.number) : (a.season - b.season || a.number - b.number),
      );
      return fulfillJson(route, { items: rows.slice(offset, offset + limit), total: rows.length, limit, offset });
    }
    if (pathname === '/api/v1/episodes/monitor' && method === 'PUT') {
      const body = req.postDataJSON();
      state.monitorBatches.push(body);
      assert.ok(body.episode_ids.length >= 1 && body.episode_ids.length <= 100, 'Batch size must respect 100-ID client limit');
      const updated = [];
      for (const id of body.episode_ids) {
        const ep = allEpisodes.find(e => e.id === id);
        if (ep) {
          ep.monitored = body.monitored;
          updated.push(ep);
        }
      }
      return fulfillJson(route, updated);
    }
    if (pathname === '/api/v1/tv/search/groups' && method === 'GET') {
      return fulfillJson(route, state.tvSearchGroups);
    }
    if (pathname === '/api/v1/tv/search/groups' && method === 'POST') {
      const body = req.postDataJSON();
      state.tvSearchGroupStarts.push(body);
      const group = {
        id: uuid(300 + state.tvSearchGroupStarts.length),
        request_id: body.request_id,
        series_id: body.series_id,
        season: body.season ?? null,
        indexer_id: idxId,
        indexer_revision: 1,
        created_at: 1700000000,
        status: 'queued',
        total: 5,
        completed: 0,
        failed: 0,
        cancelled: 0,
        commands: [],
        skipped_sources: [],
      };
      state.tvSearchGroups = [group, ...state.tvSearchGroups];
      return fulfillJson(route, group, 202);
    }
    if (pathname === '/api/v1/search/commands' && method === 'GET') {
      const items = [...state.searchCommands.values()];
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
        target_name: null,
        source: { media_type: body.target.media_type === 'movie' ? 'movies' : 'tv', indexer_id: idxId, indexer_revision: 1, selection_kind: 'default', client_id: null, client_revision: null },
        indexer_name: 'Fixture Torznab',
        priority: 'normal',
        status: 'succeeded',
        attempts: 1,
        next_attempt_at: 0,
        created_at: 1700000000,
        started_at: 1700000001,
        completed_at: 1700000002,
        error_code: null,
        fetched: 0,
        fetch_complete: true,
        selected_client_id: null,
        selected_client_name: null,
        selected_client_attempts: [],
        selected_candidate_id: null,
        selected_candidate_status: null,
        selected_candidate_error_code: null,
        selected_candidate_reasons: [],
        dispatch_completed_at: null,
      };
      state.searchCommands.set(cmd.id, cmd);
      return fulfillJson(route, cmd, 202);
    }
    const cmdGet = pathname.match(/^\/api\/v1\/search\/commands\/([^/]+)$/);
    if (cmdGet && method === 'GET') {
      const found = state.searchCommands.get(cmdGet[1]);
      return found ? fulfillJson(route, found) : fulfillJson(route, { error: { code: 'search_command_not_found', message: 'Not found' } }, 404);
    }
    if (/^\/api\/v1\/search\/commands\/[^/]+\/results$/.test(pathname)) {
      return fulfillJson(route, emptyPage(100));
    }
    if (pathname === '/api/v1/movies/2/facts') {
      return fulfillJson(route, {
        movie_id: 2,
        metadata_id: 20,
        tmdb_id: 329865,
        title: 'Arrival',
        original_title: 'Story of Your Life',
        original_language: 'English',
        collections: [],
        tags: ['sci-fi'],
        translated_title: null,
        language: 'en',
        overview: 'A linguist works with the military to communicate with alien lifeforms.',
        certification: 'PG-13',
        studio: 'Paramount Pictures',
        runtime: 116,
        status: 'released',
        in_cinemas: '2016-11-11T00:00:00Z',
        digital_release: '2017-01-31T00:00:00Z',
        physical_release: '2017-02-14T00:00:00Z',
        genres: ['Drama', 'Sci-Fi'],
        ratings: [{ source: 'tmdb', value: 7.6, votes: 18000 }],
        poster: '/api/v1/artwork/movie/329865/poster',
        fanart: '/api/v1/artwork/movie/329865/fanart',
      });
    }
    if (pathname === '/api/v1/movies/2/alternative-titles') {
      return fulfillJson(route, ['L\'Arrivee', 'The Arrival']);
    }
    if (pathname === '/api/v1/movies/credits') {
      return fulfillJson(route, {
        items: [
          { id: 1, metadata_id: 20, credit_tmdb_id: 'c1', person_tmdb_id: 9273, person_name: 'Amy Adams', type: 'cast', character: 'Louise Banks', department: null, job: null, order: 0, headshot: null },
          { id: 2, metadata_id: 20, credit_tmdb_id: 'c2', person_tmdb_id: 137427, person_name: 'Denis Villeneuve', type: 'crew', character: null, department: 'Directing', job: 'Director', order: 0, headshot: null },
        ],
        total: 2,
        limit: 500,
        offset: 0,
      });
    }
    if (pathname === '/api/v1/tv/files') {
      return fulfillJson(route, {
        items: [{ id: 501, series_id: 1, season_number: 0, release_type: 1, path: '/tv/Severance/Specials/S00E01.mkv', relative_path: 'Specials/S00E01.mkv', quality: { quality_id: 3, revision: null }, languages: [1], size: 900_000_000, date_added: '2026-12-01T00:00:00Z', release_group: 'NTb', indexer_flags: 0, scene_name: null, media_info: null, custom_formats: [], custom_format_score: 0, quality_cutoff_not_met: false }],
        total: 1,
        limit: 25,
        offset: 0,
      });
    }
    if (pathname === '/api/v1/movies/files') {
      return fulfillJson(route, {
        items: [{ id: 801, movie_id: 2, edition: null, original_file_path: null, path: '/movies/Arrival (2016)/Arrival.2016.2160p.mkv', relative_path: 'Arrival.2016.2160p.mkv', quality: { quality_id: 3, revision: null }, languages: [1], size: 4_200_000_000, date_added: '2026-12-01T00:00:00Z', release_group: 'PTP', indexer_flags: 0, scene_name: 'Arrival.2016.2160p.UHD.BluRay', media_info: null, custom_formats: [1], custom_format_score: 40, quality_cutoff_not_met: false }],
        total: 1,
        limit: 25,
        offset: 0,
      });
    }
    if (pathname === '/api/v1/movies/files/801/extras') {
      state.extraFileCalls += 1;
      return fulfillJson(route, {
        media_type: 'movies',
        owner_id: 2,
        file_id: 801,
        items: [
          { kind: 'subtitle', relative_path: 'Arrival.2016.2160p.en.srt', extension: '.srt', language_tags: ['en'], size: 84210 },
          { kind: 'metadata', relative_path: 'Arrival.2016.2160p.nfo', extension: '.nfo', language_tags: [], size: 4120 },
        ],
      });
    }
    if (pathname === '/api/v1/history') {
      state.historyCalls.push(url.search);
      const isTv = url.searchParams.get('media_type') === 'tv';
      return fulfillJson(route, {
        items: [{
          origin: 'native_import',
          id: isTv ? 'op-tv-904' : 'op-mv-904',
          event_type: 'file_imported',
          target: isTv ? { media_type: 'episode', id: 1100 } : { media_type: 'movie', id: 2 },
          target_name: isTv ? { title: 'Severance', year: 2022, episodes: [{ season: 1, number: 1, title: 'Season One Ep 1' }] } : { title: 'Arrival', year: 2016, episodes: [] },
          file: { media_type: isTv ? 'tv' : 'movies', id: isTv ? 600 : 801 },
          source: '/dl/file.mkv',
          destination: isTv ? '/tv/Severance/Season 01/S01E01.mkv' : '/movies/Arrival (2016)/Arrival.2016.2160p.mkv',
          size_bytes: 4_200_000_000,
          sha256: 'a'.repeat(64),
          imported_at: '2026-12-15T10:00:00Z',
          import_anyway: false,
          custom_format_score: 40,
          custom_formats: ['HDR'],
        }],
        total: 1,
        limit: 25,
        offset: 0,
      });
    }
    if (pathname === '/api/v1/filesystem') {
      return fulfillJson(route, { path: '/', parent: null, directories: [{ name: 'downloads', path: '/downloads/' }], files: [] });
    }
    if (pathname === '/api/v1/metadata-refresh/schedules') return fulfillJson(route, []);
    if (/^\/api\/v1\/tv\/scene-refresh\/\d+$/.test(pathname)) {
      return fulfillJson(route, { series_id: 1, status: 'idle', last_refreshed_at: null, last_error: null });
    }
    if (pathname === '/api/v1/tv/rescan-commands' && method === 'POST') {
      return fulfillJson(
        route,
        {
          commands: [
            {
              id: uuid(950),
              media_type: 'tv',
              series_id: 1,
              movie_id: null,
              status: 'succeeded',
              matched: 1,
              unmatched: [],
              created_at: 1700000000,
              completed_at: 1700000001,
              error_code: null,
            },
          ],
        },
        202,
      );
    }
    if (pathname === '/api/v1/metadata-refresh/commands' || pathname.includes('rename') || pathname.includes('rescan') || pathname.includes('downloaded-scan-commands')) {
      return fulfillJson(route, emptyPage());
    }
    return false;
  },
  async ({ page, origin, errors }) => {
    await page.addInitScript({ content: axe.source });
    // Capture clipboard writes deterministically in headless Chromium.
    await page.addInitScript(() => {
      window.__copied = [];
      Object.defineProperty(navigator, 'clipboard', {
        configurable: true,
        value: {
          writeText: async text => {
            window.__copied.push(text);
          },
        },
      });
    });

    // ===== 1. SERIES DETAIL (multi-season + specials, 37 episodes, no flat pagination) =====
    await page.goto(`${origin}/#/tv/series/1`);
    const detail = page.getByRole('article', { name: 'Library detail' });
    await detail.getByRole('heading', { name: 'Severance', level: 2, exact: true }).waitFor();

    // Poster + Fanart backdrop header rendered.
    const hero = detail.locator('header.detail-hero');
    assert.equal(await hero.getAttribute('data-has-fanart'), 'true');
    await hero.locator('.hero-poster img').waitFor();
    await hero.locator('.hero-backdrop img').waitFor();

    // SeriesAlternateTitles renders and expands cleanly.
    await hero.locator('.alt-titles').getByText('Severance (2022)', { exact: true }).waitFor();
    await hero.getByRole('button', { name: 'Show all 2 alternate titles', exact: true }).click();
    const altList = hero.getByRole('list', { name: 'Series alternate titles', exact: true });
    await altList.getByText('Lumon Industries', { exact: true }).waitFor();
    await altList.getByText('Season 2', { exact: true }).waitFor();

    // All 6 TV external ID links + copy-ID buttons.
    const tvLinks = hero.getByRole('navigation', { name: 'External links', exact: true });
    for (const [label, pattern] of [
      ['TVDB', /thetvdb\.com\/dereferrer\/series\/371980$/],
      ['IMDb', /imdb\.com\/title\/tt11280740\/$/],
      ['TVmaze', /tvmaze\.com\/shows\/44933$/],
      ['Trakt', /trakt\.tv\/search\/tvdb\/371980\?id_type=show$/],
      ['MDBList', /mdblist\.com\/show\/tt11280740$/],
      ['TMDB', /themoviedb\.org\/tv\/95396$/],
    ]) {
      const link = tvLinks.getByRole('link', { name: label, exact: true });
      assert.match(await link.getAttribute('href'), pattern);
      assert.match(await link.getAttribute('rel'), /noopener/);
    }
    await tvLinks.getByRole('button', { name: 'Copy 371980 (TVDB ID)', exact: true }).click();
    await tvLinks.getByRole('button', { name: 'Copy tt11280740 (IMDb ID)', exact: true }).click();
    await tvLinks.getByRole('button', { name: 'Copy 44933 (TVmaze ID)', exact: true }).click();
    await tvLinks.getByRole('button', { name: 'Copy 95396 (TMDB ID)', exact: true }).click();
    assert.deepEqual(await page.evaluate(() => window.__copied), ['371980', 'tt11280740', '44933', '95396']);

    // Complete per-season collapsible accordions (all 107 episodes across Specials, Season 1, Season 2)
    // recovered automatically after 409 pagination_required at limit=500.
    assert.ok(state.episodeLimitsRequested.includes(500) && state.episodeLimitsRequested.includes(200), 'Loader must step down from 500 on 409 pagination_required');
    const episodeRegion = detail.getByRole('region', { name: 'Episode list', exact: true });
    assert.equal(await episodeRegion.locator('.season-card').count(), 3);
    assert.equal(await episodeRegion.getByRole('checkbox').count(), 107, 'All 107 episodes must render without 25-row flat slicing');
    await episodeRegion.getByRole('progressbar', { name: 'Specials', exact: true }).waitFor();
    await episodeRegion.getByRole('progressbar', { name: 'Season 1', exact: true }).waitFor();
    await episodeRegion.getByRole('progressbar', { name: 'Season 2', exact: true }).waitFor();
    await episodeRegion.getByText('1 / 2', { exact: true }).waitFor();
    await episodeRegion.getByText('10 / 15', { exact: true }).waitFor();
    await episodeRegion.getByText('5 / 90', { exact: true }).waitFor();

    // Selecting all 107 episodes batches monitoring into 100 + 7 requests without failing locally.
    await detail.getByRole('button', { name: 'Select all episodes', exact: true }).click();
    await detail.getByRole('button', { name: 'Monitor selected episodes', exact: true }).click();
    await page.getByText('Saved monitoring for 107 episodes.', { exact: true }).waitFor();
    assert.deepEqual(state.monitorBatches.map(b => b.episode_ids.length), [100, 7]);

    // Dirty file metadata disables season search actions to match TvSearchGroups eligibility.
    const tvFiles = detail.getByRole('region', { name: 'File metadata', exact: true });
    await tvFiles.getByRole('button', { name: 'Edit file 501', exact: true }).click();
    await tvFiles.getByLabel('Release group action', { exact: true }).selectOption('clear');
    assert.equal(await episodeRegion.getByRole('button', { name: 'Search Season 1', exact: true }).isDisabled(), true);
    assert.equal(await episodeRegion.getByRole('button', { name: 'Interactive search Season 2', exact: true }).isDisabled(), true);
    await tvFiles.getByRole('button', { name: 'Close metadata edit', exact: true }).click();
    await answerConfirm(page);
    assert.equal(await episodeRegion.getByRole('button', { name: 'Search Season 1', exact: true }).isDisabled(), false);

    // Per-season monitor toggle in season header.
    await episodeRegion.getByRole('button', { name: 'Specials: unmonitored', exact: true }).click();
    await episodeRegion.getByRole('button', { name: 'Specials: monitored', exact: true }).waitFor();
    assert.deepEqual(state.seasonPatches.at(-1), { seasons: [{ number: 0, monitored: true }] });

    // Per-season auto-search action in season header.
    await episodeRegion.getByRole('button', { name: 'Search Season 1', exact: true }).click();
    await detail.getByRole('region', { name: 'Series searches', exact: true }).getByText('Season 1 · queued', { exact: true }).waitFor();
    assert.equal(state.tvSearchGroupStarts.at(-1).season, 1);

    // Per-season interactive-search action in season header.
    const beforeInteractive = state.searchInputs.length;
    const seasonSearchPosted = page.waitForResponse(
      r => r.url().endsWith('/api/v1/search/commands') && r.request().method() === 'POST',
    );
    await episodeRegion.getByRole('button', { name: 'Interactive search Season 2', exact: true }).click();
    await episodeRegion.getByRole('region', { name: 'Release search', exact: true }).waitFor();
    assert.equal((await seasonSearchPosted).status(), 202);
    await episodeRegion.getByRole('region', { name: 'Release search', exact: true }).getByText('Search accepted. This is not a download confirmation.').waitFor();
    assert.equal(state.searchInputs.length, beforeInteractive + 1);
    assert.equal(state.searchInputs.at(-1).mode, 'interactive');
    assert.equal(state.searchInputs.at(-1).season, 2);

    // Same-series refresh (e.g. after folder scan / 10s poll replacing `selected`) must preserve
    // collapsed season state and keep the open interactive season search mounted.
    await episodeRegion.locator('.season-card[data-season="1"] summary.season-summary').click();
    assert.equal(await episodeRegion.getByRole('button', { name: 'Details for Season One Ep 1', exact: true }).isHidden(), true);
    const refreshDone = page.waitForResponse(
      r => r.url().includes('/api/v1/tv/series/1') && r.request().method() === 'GET',
    );
    await detail.getByRole('button', { name: 'Scan folder for files', exact: true }).click();
    assert.equal((await refreshDone).status(), 200);
    await episodeRegion.getByRole('region', { name: 'Release search', exact: true }).waitFor();
    assert.equal(await episodeRegion.getByRole('button', { name: 'Details for Season One Ep 1', exact: true }).isHidden(), true, 'Same-series refresh must not reset collapsed season state');
    await episodeRegion.locator('.season-card[data-season="1"] summary.season-summary').click();

    await episodeRegion.getByRole('button', { name: 'Close interactive search Season 2', exact: true }).click();

    // Collapsible accordions collapse/expand cleanly.
    await detail.getByRole('button', { name: 'Collapse all seasons', exact: true }).click();
    assert.equal(await episodeRegion.getByRole('button', { name: 'Details for Season Two Ep 90', exact: true }).isHidden(), true);
    await detail.getByRole('button', { name: 'Expand all seasons', exact: true }).click();
    await episodeRegion.getByRole('button', { name: 'Details for Season Two Ep 90', exact: true }).waitFor();

    // Manage Episodes toolbar button opens InteractiveImportModal from #892.
    await hero.getByRole('button', { name: 'Manage Episodes', exact: true }).click();
    const tvImportModal = page.getByRole('dialog', { name: /Manage Episodes/ });
    await tvImportModal.waitFor();
    await tvImportModal.getByRole('button', { name: 'Close', exact: true }).click();
    await tvImportModal.waitFor({ state: 'hidden' });

    // Accessibility audit on Series detail (light + dark) + 390px mobile overflow check.
    await runAxeAudit(page, 'series-detail');
    await page.setViewportSize({ width: 390, height: 844 });
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), true, 'Series detail overflows 390px viewport');
    await page.setViewportSize({ width: 1280, height: 900 });

    // ===== 2. MOVIE DETAIL (header, 7 links, no duplicate history, 5 unified tabs, Search Movie) =====
    state.historyCalls = [];
    await page.evaluate(() => { window.__copied = []; });
    await page.goto(`${origin}/#/movies/2`);
    await detail.getByRole('heading', { name: 'Arrival', level: 2, exact: true }).waitFor();

    // Poster + Fanart backdrop header rendered.
    const movieHero = detail.locator('header.detail-hero');
    assert.equal(await movieHero.getAttribute('data-has-fanart'), 'true');
    await movieHero.locator('.hero-poster img').waitFor();
    await movieHero.locator('.hero-backdrop img').waitFor();

    // All 7 Movie external links + Copy ID buttons.
    const movieLinks = movieHero.getByRole('navigation', { name: 'External links', exact: true });
    for (const [label, pattern] of [
      ['IMDb', /imdb\.com\/title\/tt2543164\/$/],
      ['TMDb', /themoviedb\.org\/movie\/329865$/],
      ['Trakt', /trakt\.tv\/search\/tmdb\/329865\?id_type=movie$/],
      ['Letterboxd', /letterboxd\.com\/tmdb\/329865\/$/],
      ['MDBList', /mdblist\.com\/movie\/tt2543164$/],
      ['Blu-ray.com', /blu-ray\.com\/search\/\?.*Arrival%202016/],
      ['YouTube', /youtube\.com\/results\?search_query=Arrival%202016%20trailer$/],
    ]) {
      const link = movieLinks.getByRole('link', { name: label, exact: true });
      assert.match(await link.getAttribute('href'), pattern);
      assert.match(await link.getAttribute('rel'), /noopener/);
    }
    await movieLinks.getByRole('button', { name: 'Copy tt2543164 (IMDb ID)', exact: true }).click();
    await movieLinks.getByRole('button', { name: 'Copy 329865 (TMDb ID)', exact: true }).click();
    assert.deepEqual(await page.evaluate(() => window.__copied), ['tt2543164', '329865']);

    // Verify duplicated Movie history is GONE from MovieFactsPanel.
    await detail.getByRole('region', { name: 'Movie details', exact: true }).getByText('Paramount Pictures', { exact: true }).waitFor();
    assert.equal(await detail.getByRole('region', { name: 'Movie history' }).count(), 0, 'MovieFactsPanel must not render duplicated inline history');
    assert.equal(state.historyCalls.length, 0, 'History must not be eagerly fetched before opening History tab');

    // Verify unified 5 accessible tabs with keyboard navigation + content + axe-core audits.
    const tablist = detail.getByRole('tablist', { name: 'Movie views', exact: true });
    const tabNames = ['Files', 'Extra Files', 'Cast & Crew', 'History', 'Search'];
    assert.deepEqual(await tablist.getByRole('tab').allTextContents(), tabNames);

    // Tab 1: Files (default active)
    await detail.getByRole('region', { name: 'File metadata', exact: true }).getByText('Arrival.2016.2160p.mkv', { exact: true }).waitFor();
    await runAxeAudit(page, 'movie-tab-files');

    // Keyboard ArrowRight -> Tab 2: Extra Files
    await tablist.getByRole('tab', { name: 'Files', exact: true }).focus();
    await page.keyboard.press('ArrowRight');
    const extrasRegion = detail.getByRole('region', { name: 'Extra files for Arrival', exact: true });
    await extrasRegion.getByText('Arrival.2016.2160p.en.srt', { exact: true }).waitFor();
    await extrasRegion.getByText('Arrival.2016.2160p.nfo', { exact: true }).waitFor();
    assert.ok(state.extraFileCalls >= 1);
    await runAxeAudit(page, 'movie-tab-extras');

    // Keyboard ArrowRight -> Tab 3: Cast & Crew
    await page.keyboard.press('ArrowRight');
    await detail.getByRole('region', { name: 'Alternative titles', exact: true }).getByText('The Arrival', { exact: true }).waitFor();
    await detail.getByRole('region', { name: 'Movie credits', exact: true }).getByText('Amy Adams (TMDb)', { exact: true }).waitFor();
    await detail.getByRole('region', { name: 'Movie credits', exact: true }).getByText('Denis Villeneuve (TMDb)', { exact: true }).waitFor();
    await runAxeAudit(page, 'movie-tab-cast');

    // Keyboard ArrowRight -> Tab 4: History (single canonical History rendering)
    await page.keyboard.press('ArrowRight');
    await detail.getByRole('region', { name: 'History for Arrival', exact: true }).getByText('+40', { exact: true }).waitFor();
    assert.equal(state.historyCalls.length, 1, 'History must be fetched exactly once via TitleHistoryTab');
    await runAxeAudit(page, 'movie-tab-history');

    // One-click Search Movie toolbar button triggers automatic search across all enabled indexers.
    const beforeAutoMovie = state.searchInputs.length;
    await movieHero.getByRole('button', { name: 'Search Movie', exact: true }).click();
    assert.equal(await tablist.getByRole('tab', { name: 'Search', exact: true }).getAttribute('aria-selected'), 'true');
    await detail.getByRole('region', { name: 'Release search', exact: true }).getByText('Search accepted. This is not a download confirmation.').waitFor();
    assert.equal(state.searchInputs.length, beforeAutoMovie + 1);
    assert.equal(state.searchInputs.at(-1).mode, 'automatic');
    assert.deepEqual(state.searchInputs.at(-1).target, { media_type: 'movie', id: 2 });
    assert.equal(state.searchInputs.at(-1).indexer_id, undefined);
    await runAxeAudit(page, 'movie-tab-search');

    // Leaving and returning to the Search tab must NOT replay the automatic movie search.
    const countAfterAuto = state.searchInputs.length;
    await tablist.getByRole('tab', { name: 'Files', exact: true }).click();
    await detail.getByRole('region', { name: 'File metadata', exact: true }).getByText('Arrival.2016.2160p.mkv', { exact: true }).waitFor();
    await tablist.getByRole('tab', { name: 'Search', exact: true }).click();
    await page.waitForTimeout(300);
    assert.equal(state.searchInputs.length, countAfterAuto, 'Revisiting Search tab must never replay automatic movie search');

    // Manage Files toolbar button opens InteractiveImportModal from #892.
    await movieHero.getByRole('button', { name: 'Manage Files', exact: true }).click();
    const movieImportModal = page.getByRole('dialog', { name: /Manage Files/ });
    await movieImportModal.waitFor();
    await movieImportModal.getByRole('button', { name: 'Close', exact: true }).click();
    await movieImportModal.waitFor({ state: 'hidden' });

    // Mobile 390px overflow check on Movie detail.
    await page.setViewportSize({ width: 390, height: 844 });
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), true, 'Movie detail overflows 390px viewport');

    assert.deepEqual(errors, []);
    console.log('PASS detail-pages-browser.mjs (#904: Series multi-season/specials accordions + Movie unified tabs + headers + external links + axe-core WCAG 2.2 AA)');
  },
);
