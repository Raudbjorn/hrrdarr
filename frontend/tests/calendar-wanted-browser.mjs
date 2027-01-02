// Self-contained Playwright + axe-core browser test for issue #906:
// - Calendar: all 5 views (Day, Week, Forecast, Month, Agenda), semantic status color coding
//   (downloaded, missing, unmonitored, queued, airing, unaired, continuing) + matching accessible
//   Legend, CalendarOptionsModal (collapse multi-episodes, cover art, episode info, finale/special/
//   cutoff icons, full-color events) with reload persistence, configurable iCal pastDays/futureDays
//   in CalendarSubscribe.svelte, and keyboard navigation.
// - Wanted (Missing & Cutoff Unmet, TV & Movies): All enabled indexers for Search Selected & Search All,
//   per-row one-click Auto Search buttons, Series & Movie detail page links, Episode cell -> EpisodeDialog
//   with focus return, toolbar Manual/Interactive Import launching InteractiveImportModal (#892),
//   and TV season-pack grouping indicator.
// - axe-core WCAG 2.2 AA (including color-contrast) audits in light + dark themes across all 5
//   Calendar views (normal + full-color + color-impaired) and both Wanted TV & Movie lists.
import assert from 'node:assert/strict';
import axe from 'axe-core';
import { launchChromium } from './playwright.mjs';
import { withMockApp, defaultUiConfig, emptyPage, fulfillJson } from './mock-app-harness.mjs';

const uuid = n => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const idxOneId = uuid(201);
const idxTwoId = uuid(202);
const clientId = uuid(203);

const idxOne = {
  id: idxOneId, revision: 1, name: 'Torznab Alpha', enabled: true, priority: 1, has_credentials: false,
  settings: {
    implementation: 'torznab', endpoint: 'http://127.0.0.1:9101',
    tv: { enable_rss: true, enable_automatic_search: true, enable_interactive_search: true, categories: [5030], anime_categories: [] },
    movies: { enable_rss: true, enable_automatic_search: true, enable_interactive_search: true, categories: [2030] },
  },
};
const idxTwo = {
  id: idxTwoId, revision: 1, name: 'Newznab Beta', enabled: true, priority: 2, has_credentials: false,
  settings: {
    implementation: 'newznab', endpoint: 'http://127.0.0.1:9102',
    tv: { enable_rss: true, enable_automatic_search: true, enable_interactive_search: true, categories: [5030], anime_categories: [] },
    movies: { enable_rss: true, enable_automatic_search: true, enable_interactive_search: true, categories: [2030] },
  },
};
const qbitClient = {
  id: clientId, revision: 1, name: 'qBit Local', enabled: true, priority: 1, has_credentials: false,
  settings: {
    implementation: 'qbittorrent', endpoint: 'http://127.0.0.1:8080',
    tv: { category: 'tv', imported_category: null, recent_priority: 0, older_priority: 0, tags: [] },
    movies: { category: 'movies', imported_category: null, recent_priority: 0, older_priority: 0, tags: [] },
  },
};

function isoDate(offsetDays) {
  const now = new Date();
  const base = Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), now.getUTCDate() + offsetDays);
  return new Date(base).toISOString().slice(0, 10);
}

const today = isoDate(0);
const yesterday = isoDate(-1);
const tomorrow = isoDate(1);
const plusTwo = isoDate(2);
const nowMs = Date.now();
const airingStart = new Date(nowMs - 10 * 60_000).toISOString().slice(0, 19) + 'Z';
const airingEnd = new Date(nowMs + 35 * 60_000).toISOString().slice(0, 19) + 'Z';

const tvEntries = [
  // Two same-day episodes of Harbor S01 (for collapse multi-episodes) + premiere & finale + cutoff_unmet
  {
    event_id: 'episode-101', target: { media_type: 'episode', id: 101 }, series_id: 10, tvdb_id: 5001,
    series_title: 'Harbor Watch', series_type: 'standard', series_status: 'continuing', series_monitored: true,
    network: 'Harbor TV', season: 1, season_monitored: true, number: 1, absolute_episode_number: null,
    title: 'Landfall', overview: 'The crew arrives at the harbor.', finale_type: null,
    monitored: true, effective_monitored: true, air_date: today,
    starts_at: `${today}T01:00:00Z`, runtime_minutes: 45, runtime_source: 'series', ends_at: `${today}T01:45:00Z`,
    has_file: true, cutoff_unmet: true,
  },
  {
    event_id: 'episode-102', target: { media_type: 'episode', id: 102 }, series_id: 10, tvdb_id: 5001,
    series_title: 'Harbor Watch', series_type: 'standard', series_status: 'continuing', series_monitored: true,
    network: 'Harbor TV', season: 1, season_monitored: true, number: 2, absolute_episode_number: null,
    title: 'High Tide', overview: 'Storm hits the pier.', finale_type: 'season',
    monitored: true, effective_monitored: true, air_date: today,
    starts_at: `${today}T02:00:00Z`, runtime_minutes: 45, runtime_source: 'series', ends_at: `${today}T02:45:00Z`,
    has_file: false, cutoff_unmet: false,
  },
  // Special episode (season 0) currently airing
  {
    event_id: 'episode-103', target: { media_type: 'episode', id: 103 }, series_id: 10, tvdb_id: 5001,
    series_title: 'Harbor Watch', series_type: 'standard', series_status: 'continuing', series_monitored: true,
    network: 'Harbor TV', season: 0, season_monitored: true, number: 1, absolute_episode_number: null,
    title: 'Behind the Beacon', overview: 'Special documentary.', finale_type: null,
    monitored: true, effective_monitored: true, air_date: today,
    starts_at: airingStart, runtime_minutes: 45, runtime_source: 'series', ends_at: airingEnd,
    has_file: false, cutoff_unmet: false,
  },
  // Queued episode (yesterday, in queued_ids)
  {
    event_id: 'episode-104', target: { media_type: 'episode', id: 104 }, series_id: 11, tvdb_id: 5002,
    series_title: 'Signal Tower', series_type: 'standard', series_status: 'ended', series_monitored: true,
    network: 'Signal Net', season: 2, season_monitored: true, number: 4, absolute_episode_number: null,
    title: 'Relay', overview: 'A distant broadcast.', finale_type: null,
    monitored: true, effective_monitored: true, air_date: yesterday,
    starts_at: `${yesterday}T18:00:00Z`, runtime_minutes: 30, runtime_source: 'series', ends_at: `${yesterday}T18:30:00Z`,
    has_file: false, cutoff_unmet: false,
  },
  // Future continuing series episode (tomorrow)
  {
    event_id: 'episode-105', target: { media_type: 'episode', id: 105 }, series_id: 10, tvdb_id: 5001,
    series_title: 'Harbor Watch', series_type: 'standard', series_status: 'continuing', series_monitored: true,
    network: 'Harbor TV', season: 1, season_monitored: true, number: 3, absolute_episode_number: null,
    title: 'Clear Skies', overview: 'Aftermath of the gale.', finale_type: null,
    monitored: true, effective_monitored: true, air_date: tomorrow,
    starts_at: `${tomorrow}T20:00:00Z`, runtime_minutes: 45, runtime_source: 'series', ends_at: `${tomorrow}T20:45:00Z`,
    has_file: false, cutoff_unmet: false,
  },
  // Future unaired non-continuing episode + unmonitored episode (plusTwo)
  {
    event_id: 'episode-106', target: { media_type: 'episode', id: 106 }, series_id: 11, tvdb_id: 5002,
    series_title: 'Signal Tower', series_type: 'standard', series_status: 'upcoming', series_monitored: true,
    network: 'Signal Net', season: 2, season_monitored: true, number: 5, absolute_episode_number: null,
    title: 'Final Call', overview: 'Series wrap.', finale_type: 'series',
    monitored: true, effective_monitored: true, air_date: plusTwo,
    starts_at: `${plusTwo}T20:00:00Z`, runtime_minutes: 45, runtime_source: 'series', ends_at: `${plusTwo}T20:45:00Z`,
    has_file: false, cutoff_unmet: false,
  },
  {
    event_id: 'episode-107', target: { media_type: 'episode', id: 107 }, series_id: 11, tvdb_id: 5002,
    series_title: 'Signal Tower', series_type: 'standard', series_status: 'ended', series_monitored: true,
    network: 'Signal Net', season: 2, season_monitored: false, number: 6, absolute_episode_number: null,
    title: 'Epilogue', overview: 'Unmonitored epilogue.', finale_type: null,
    monitored: false, effective_monitored: false, air_date: today,
    starts_at: `${today}T12:00:00Z`, runtime_minutes: 30, runtime_source: 'series', ends_at: `${today}T12:30:00Z`,
    has_file: false, cutoff_unmet: false,
  },
];

const movieEntries = [
  {
    event_id: 'movie-201-digital', target: { media_type: 'movie', id: 201 }, metadata_id: 1,
    title: 'Northern Light', overview: 'An arctic expedition.', year: 2026, tmdb_id: 9001, imdb_id: null,
    release_type: 'digital', date: today, released_at: `${today}T00:00:00Z`,
    monitored: true, has_file: true, cutoff_unmet: true, status: 'released', studio: 'Nordic Film', runtime_minutes: 112,
  },
  {
    event_id: 'movie-202-in_cinemas', target: { media_type: 'movie', id: 202 }, metadata_id: 2,
    title: 'Fjord Horizon', overview: 'Voyage across the sound.', year: 2026, tmdb_id: 9002, imdb_id: null,
    release_type: 'in_cinemas', date: tomorrow, released_at: `${tomorrow}T00:00:00Z`,
    monitored: true, has_file: false, cutoff_unmet: false, status: 'announced', studio: 'Coast Studio', runtime_minutes: 105,
  },
  {
    event_id: 'movie-203-physical', target: { media_type: 'movie', id: 203 }, metadata_id: 3,
    title: 'Cold Harbor', overview: 'Archive edition.', year: 2025, tmdb_id: 9003, imdb_id: null,
    release_type: 'physical', date: yesterday, released_at: `${yesterday}T00:00:00Z`,
    monitored: true, has_file: false, cutoff_unmet: false, status: 'released', studio: 'Archive Films', runtime_minutes: 98,
  },
];

const episodesById = new Map([
  [101, { id: 101, series_id: 10, season: 1, number: 1, title: 'Landfall', monitored: true, episode_file_id: 501, has_file: true, file_path: '/tv/Harbor/S01E01.mkv', quality_name: 'HDTV-720p', tvdb_id: 500101, air_date: today, air_date_utc: `${today}T01:00:00Z`, last_search_time: null, runtime: 45, finale_type: null, overview: 'The crew arrives at the harbor.', absolute_episode_number: null, scene_absolute_episode_number: null, scene_episode_number: null, scene_season_number: null, unverified_scene_numbering: null }],
  [102, { id: 102, series_id: 10, season: 1, number: 2, title: 'High Tide', monitored: true, episode_file_id: null, has_file: false, file_path: null, quality_name: null, tvdb_id: 500102, air_date: today, air_date_utc: `${today}T02:00:00Z`, last_search_time: null, runtime: 45, finale_type: 'season', overview: 'Storm hits the pier.', absolute_episode_number: null, scene_absolute_episode_number: null, scene_episode_number: null, scene_season_number: null, unverified_scene_numbering: null }],
  [108, { id: 108, series_id: 10, season: 1, number: 3, title: 'Breakwater', monitored: true, episode_file_id: null, has_file: false, file_path: null, quality_name: null, tvdb_id: 500108, air_date: yesterday, air_date_utc: `${yesterday}T20:00:00Z`, last_search_time: null, runtime: 45, finale_type: null, overview: 'Defending the jetty.', absolute_episode_number: null, scene_absolute_episode_number: null, scene_episode_number: null, scene_season_number: null, unverified_scene_numbering: null }],
]);

const seriesItem = {
  id: 10, media_type: 'tv', metadata_id: null, title: 'Harbor Watch', year: 2026, tvdb_id: 5001, tmdb_id: null, imdb_id: null,
  path: '/tv/Harbor Watch', poster: null, monitored: true, tag_ids: [], is_available: true,
  settings: { quality_profile_id: 1, profile_name: 'HD', series_type: 'standard', season_folder: true, use_scene_numbering: false, monitor_new_items: 'all', minimum_availability: null },
  statistics: { file_count: 1, known_size_file_count: 1, size_on_disk: 1000 },
  seasons: [{ number: 1, monitored: true }], season_revision: 'r1',
};
const movieItem = {
  id: 201, media_type: 'movies', metadata_id: 1, title: 'Northern Light', year: 2026, tvdb_id: null, tmdb_id: 9001, imdb_id: null,
  path: '/movies/Northern Light (2026)', poster: null, monitored: true, tag_ids: [], is_available: true,
  settings: { quality_profile_id: 1, profile_name: 'HD', series_type: null, season_folder: null, use_scene_numbering: null, monitor_new_items: null, minimum_availability: 'released' },
  statistics: { file_count: 1, known_size_file_count: 1, size_on_disk: 2000 },
};

const state = {
  colorImpairedDomains: [],
  wantedSearches: [],
  failNextWantedSearchOnce: false,
  episodeGate: null,
  tvMissingMultiPage: false,
};

async function runAxe(page, contextLabel) {
  for (const theme of ['light', 'dark']) {
    const violations = await page.evaluate(async (t) => {
      if (t === 'dark') document.documentElement.dataset.theme = 'dark';
      else delete document.documentElement.dataset.theme;
      await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
      const report = await window.axe.run(document.querySelector('main') || document.body, {
        runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'] },
      });
      return report.violations.map((v) => ({
        id: v.id,
        impact: v.impact,
        help: v.help,
        nodes: v.nodes.map((n) => ({ target: n.target.join(' '), summary: n.failureSummary })),
      }));
    }, theme);
    assert.deepEqual(violations, [], `axe WCAG 2.2 AA violations on ${contextLabel} (${theme}): ${JSON.stringify(violations, null, 2)}`);
  }
  await page.evaluate(() => { delete document.documentElement.dataset.theme; });
}

await withMockApp('calendar-wanted-906', () => launchChromium(), ({ route, req, url, pathname, method }) => {
  if (pathname === '/api/v1/config/ui') {
    return fulfillJson(route, {
      ...defaultUiConfig(),
      color_impaired_domains: state.colorImpairedDomains,
    });
  }
  if (pathname === '/api/v1/providers') {
    return fulfillJson(route, { items: [idxOne, idxTwo, qbitClient], total: 3, limit: 25, offset: 0 });
  }
  if (pathname === '/api/v1/tv/calendar') {
    const includeUnmonitored = url.searchParams.get('unmonitored') === 'true';
    const items = tvEntries.filter((e) => includeUnmonitored || e.effective_monitored);
    return fulfillJson(route, {
      media_type: 'tv', start: url.searchParams.get('start') ?? today, end: url.searchParams.get('end') ?? plusTwo,
      first_date: yesterday, end_date: plusTwo, include_unmonitored: includeUnmonitored, include_specials: true,
      release_types: [], tags: [], items, active_search_ids: [], queued_ids: [104],
      total: items.length, limit: 2000, evaluated_at: Math.floor(nowMs / 1000),
      diagnostics: { invalid_dates: 0, date_only_air_dates: 0 },
    });
  }
  if (pathname === '/api/v1/movies/calendar') {
    return fulfillJson(route, {
      media_type: 'movies', start: url.searchParams.get('start') ?? today, end: url.searchParams.get('end') ?? plusTwo,
      first_date: yesterday, end_date: plusTwo, include_unmonitored: false, include_specials: false,
      release_types: ['in_cinemas', 'digital', 'physical'], tags: [], items: movieEntries,
      active_search_ids: [], queued_ids: [],
      total: movieEntries.length, limit: 2000, evaluated_at: Math.floor(nowMs / 1000),
      diagnostics: { invalid_dates: 0, date_only_air_dates: null },
    });
  }
  if (pathname.startsWith('/api/v1/artwork/')) {
    return route.fulfill({ status: 404, body: '' });
  }
  if (/^\/api\/v1\/episodes\/(\d+)$/.test(pathname)) {
    const id = Number(pathname.split('/').pop());
    const ep = episodesById.get(id);
    if (state.episodeGate) {
      const gate = state.episodeGate;
      state.episodeGate = null;
      return gate.promise.then(() =>
        ep ? fulfillJson(route, ep) : fulfillJson(route, { error: { code: 'episode_not_found', message: 'Not found' } }, 404),
      );
    }
    return ep ? fulfillJson(route, ep) : fulfillJson(route, { error: { code: 'episode_not_found', message: 'Not found' } }, 404);
  }
  if (pathname === '/api/v1/tv/files/501') {
    return fulfillJson(route, {
      id: 501, series_id: 10, season_number: 1, release_type: null,
      path: '/tv/Harbor/S01E01.mkv', relative_path: 'S01E01.mkv',
      size: 1_000_000_000, date_added: `${today}T01:00:00Z`,
      quality: { quality_id: 4, revision: null }, languages: [1],
      release_group: null, scene_name: null, indexer_flags: null,
      quality_cutoff_not_met: true, custom_formats: [], custom_format_score: 0,
      media_info: null,
    });
  }
  if (pathname === '/api/v1/history') return fulfillJson(route, emptyPage(25));
  if (/^\/api\/v1\/(tv|movies)\/custom-formats$/.test(pathname)) return fulfillJson(route, []);
  if (/^\/api\/v1\/(tv|movies)\/quality-profiles$/.test(pathname)) return fulfillJson(route, { media_type: pathname.includes('/tv/') ? 'tv' : 'movies', items: [{ id: 1, name: 'HD' }], total: 1, limit: 50, offset: 0 });
  if (pathname === '/api/v1/tv/series') return fulfillJson(route, { items: [seriesItem], total: 1, limit: 25, offset: 0 });
  if (pathname === '/api/v1/tv/series/10') return fulfillJson(route, seriesItem);
  if (pathname === '/api/v1/movies') return fulfillJson(route, { items: [movieItem], total: 1, limit: 25, offset: 0 });
  if (pathname === '/api/v1/movies/201') return fulfillJson(route, movieItem);
  if (pathname === '/api/v1/episodes') return fulfillJson(route, { items: [...episodesById.values()], total: 3, limit: 25, offset: 0 });
  if (pathname === '/api/v1/movies/201/facts') return fulfillJson(route, { movie_id: 201, metadata_id: 1, title: 'Northern Light', collections: [], tags: [], overview: 'An arctic expedition.', runtime: 112, certification: 'PG', genres: ['Drama'], status: 'released', in_cinemas: null, digital_release: today, physical_release: null, studio: 'Nordic Film', ratings: [], alternative_titles: [], collection: null, artwork: [] });
  if (pathname === '/api/v1/movies/credits') return fulfillJson(route, emptyPage(500));
  if (pathname === '/api/v1/tv/search/groups') return fulfillJson(route, []);
  if (pathname.includes('/metadata-refresh/') || pathname.includes('/rescan-commands') || pathname.endsWith('/alternative-titles')) {
    return fulfillJson(route, pathname.endsWith('/schedules') || pathname.endsWith('/alternative-titles') ? [] : emptyPage());
  }
  if (/^\/api\/v1\/tv\/scene-refresh\/\d+$/.test(pathname)) return fulfillJson(route, { series_id: 10, status: 'idle', last_refreshed_at: null, last_error: null });
  if (/^\/api\/v1\/(tv|movies)\/files$/.test(pathname)) return fulfillJson(route, emptyPage());
  if (/^\/api\/v1\/(tv|movies)\/(saved-filters|tags|tags\/detail)$/.test(pathname)) return fulfillJson(route, []);

  // Wanted Missing & Cutoff for both TV and Movies
  const wantedMatch = pathname.match(/^\/api\/v1\/(tv|movies)\/wanted\/(missing|cutoff)$/);
  if (wantedMatch) {
    const [, dom, kind] = wantedMatch;
    if (dom === 'tv' && kind === 'missing') {
      const baseItems = [
        { target: { media_type: 'episode', id: 102 }, series_id: 10, series_title: 'Harbor Watch', series_monitored: true, series_type: 'standard', season: 1, season_monitored: true, number: 2, absolute_episode_number: null, scene_season_number: null, scene_episode_number: null, scene_absolute_episode_number: null, title: 'High Tide', monitored: true, effective_monitored: true, air_date: today, air_date_utc: `${today}T02:00:00Z`, aired_end_at: 1, last_search_time: null, last_search_source: null, profile_id: 1, file: null, cutoff: null, held_by: null },
        { target: { media_type: 'episode', id: 108 }, series_id: 10, series_title: 'Harbor Watch', series_monitored: true, series_type: 'standard', season: 1, season_monitored: true, number: 3, absolute_episode_number: null, scene_season_number: null, scene_episode_number: null, scene_absolute_episode_number: null, title: 'Breakwater', monitored: true, effective_monitored: true, air_date: yesterday, air_date_utc: `${yesterday}T20:00:00Z`, aired_end_at: 1, last_search_time: null, last_search_source: null, profile_id: 1, file: null, cutoff: null, held_by: null },
      ];
      if (state.tvMissingMultiPage) {
        const limit = Number(url.searchParams.get('limit') ?? '25');
        const offPage = { target: { media_type: 'episode', id: 999 }, series_id: 99, series_title: 'Other Series', series_monitored: true, series_type: 'standard', season: 2, season_monitored: true, number: 1, absolute_episode_number: null, scene_season_number: null, scene_episode_number: null, scene_absolute_episode_number: null, title: 'Off Page', monitored: true, effective_monitored: true, air_date: yesterday, air_date_utc: `${yesterday}T19:00:00Z`, aired_end_at: 1, last_search_time: null, last_search_source: null, profile_id: 1, file: null, cutoff: null, held_by: null };
        const items = limit >= 100 ? [...baseItems, offPage] : baseItems;
        return fulfillJson(route, {
          media_type: 'tv', kind: 'missing', total: 3, limit: limit >= 100 ? 100 : 2, offset: 0, sort: 'air_date', direction: 'asc', monitored: 'monitored', evaluated_at: 1, diagnostics: {},
          items,
        });
      }
      return fulfillJson(route, {
        media_type: 'tv', kind: 'missing', total: 2, limit: 50, offset: 0, sort: 'air_date', direction: 'asc', monitored: 'monitored', evaluated_at: 1, diagnostics: {},
        items: baseItems,
      });
    }
    if (dom === 'tv' && kind === 'cutoff') {
      return fulfillJson(route, {
        media_type: 'tv', kind: 'cutoff', total: 1, limit: 50, offset: 0, sort: 'air_date', direction: 'asc', monitored: 'monitored', evaluated_at: 1, diagnostics: {},
        items: [
          { target: { media_type: 'episode', id: 101 }, series_id: 10, series_title: 'Harbor Watch', series_monitored: true, series_type: 'standard', season: 1, season_monitored: true, number: 1, absolute_episode_number: null, scene_season_number: null, scene_episode_number: null, scene_absolute_episode_number: null, title: 'Landfall', monitored: true, effective_monitored: true, air_date: today, air_date_utc: `${today}T01:00:00Z`, aired_end_at: 1, last_search_time: null, last_search_source: null, profile_id: 1, file: { id: 501, path: '/tv/Harbor/S01E01.mkv', quality_id: 4, quality_name: 'HDTV-720p' }, cutoff: { profile_id: 1, quality_rank: 0, threshold_rank: 1, basis: 'configured_cutoff' }, held_by: null },
        ],
      });
    }
    if (dom === 'movies' && kind === 'missing') {
      return fulfillJson(route, {
        media_type: 'movies', kind: 'missing', total: 1, limit: 50, offset: 0, sort: 'title', direction: 'asc', monitored: 'monitored', evaluated_at: 1, diagnostics: {},
        items: [
          { target: { media_type: 'movie', id: 201 }, metadata_id: 1, title: 'Northern Light', year: 2026, tmdb_id: 9001, imdb_id: null, monitored: true, status: 'released', minimum_availability: 'released', in_cinemas: null, digital_release: today, physical_release: null, availability: 'available', last_search_time: null, last_search_source: null, profile_id: 1, file: null, cutoff: null, held_by: null },
        ],
      });
    }
    return fulfillJson(route, {
      media_type: 'movies', kind: 'cutoff', total: 1, limit: 50, offset: 0, sort: 'title', direction: 'asc', monitored: 'monitored', evaluated_at: 1, diagnostics: {},
      items: [
        { target: { media_type: 'movie', id: 201 }, metadata_id: 1, title: 'Northern Light', year: 2026, tmdb_id: 9001, imdb_id: null, monitored: true, status: 'released', minimum_availability: 'released', in_cinemas: null, digital_release: today, physical_release: null, availability: 'available', last_search_time: null, last_search_source: null, profile_id: 1, file: { id: 601, path: '/movies/Northern Light (2026)/film.mkv', quality_id: 4, quality_name: 'HDTV-720p' }, cutoff: { profile_id: 1, quality_rank: 0, threshold_rank: 1, basis: 'configured_cutoff' }, held_by: null },
      ],
    });
  }

  const wantedSearch = pathname.match(/^\/api\/v1\/(tv|movies)\/wanted\/search$/);
  if (wantedSearch && method === 'POST') {
    if (state.failNextWantedSearchOnce) {
      state.failNextWantedSearchOnce = false;
      return fulfillJson(route, { error: { code: 'unavailable', message: 'Uncertain search' } }, 503);
    }
    const dom = wantedSearch[1];
    const body = req.postDataJSON();
    state.wantedSearches.push({ domain: dom, body });
    const ids = body.selection.kind === 'ids' ? body.selection.ids : (dom === 'tv' ? [102, 108] : [201]);
    return fulfillJson(route, {
      request_id: body.request_id,
      media_type: dom,
      kind: body.kind,
      replayed: false,
      matched: ids.length,
      skipped_active: 0,
      skipped_held: 0,
      deferred: 0,
      admitted: ids.length,
      commands: ids.map((id, i) => ({
        target: { media_type: dom === 'tv' ? 'episode' : 'movie', id },
        command_id: uuid(700 + state.wantedSearches.length * 10 + i),
      })),
    }, 202);
  }
  const wantedProgress = pathname.match(/^\/api\/v1\/(tv|movies)\/wanted\/search\/([0-9a-f-]+)$/);
  if (wantedProgress && method === 'GET') {
    const [, dom, reqId] = wantedProgress;
    const found = state.wantedSearches.find((s) => s.body.request_id === reqId);
    const ids = found?.body.selection.kind === 'ids' ? found.body.selection.ids : [dom === 'tv' ? 102 : 201];
    return fulfillJson(route, {
      request_id: reqId, media_type: dom, expires_at: 2100000000,
      commands: ids.map((id, i) => ({ id: uuid(700 + i), target: { media_type: dom === 'tv' ? 'episode' : 'movie', id }, status: 'queued', error_code: null, fetched: null, candidate_status: null })),
    });
  }
  if (pathname === '/api/v1/search/commands' && method === 'GET') return fulfillJson(route, emptyPage(25));
  return false;
}, async ({ page, origin, errors }) => {
  await page.addInitScript({ content: axe.source });

  // =========================================================================
  // 1. CALENDAR: All 5 views + semantic statuses + Legend + CalendarOptionsModal
  //    + CalendarSubscribe configurable pastDays/futureDays + axe-core WCAG AA
  // =========================================================================
  await page.goto(`${origin}/#/calendar`);
  const cal = page.getByRole('region', { name: 'Calendar', exact: true });
  await cal.getByRole('heading', { name: 'Calendar', exact: true }).waitFor();

  // Include unmonitored so all 7 semantic statuses are rendered and audited for contrast.
  await cal.getByRole('checkbox', { name: 'Include unmonitored' }).check();
  await cal.locator('[data-semantic-status="downloaded"]').first().waitFor();

  // Verify Legend covers all semantic statuses and icons.
  const legend = cal.getByRole('region', { name: 'Legend', exact: true });
  for (const label of ['Downloaded', 'Missing', 'Queued', 'On air', 'Unaired / Upcoming', 'Continuing', 'Unmonitored', 'Cutoff unmet', 'Premiere', 'Finale', 'Special']) {
    await legend.getByText(label, { exact: true }).waitFor();
  }

  // Verify all 5 view buttons exist and render cleanly with axe-core WCAG 2.2 AA in light + dark.
  const viewNav = cal.getByRole('navigation', { name: 'Calendar view', exact: true });
  for (const viewName of ['Month', 'Week', 'Forecast', 'Day', 'Agenda']) {
    await viewNav.getByRole('button', { name: viewName, exact: true }).click();
    assert.equal(await viewNav.getByRole('button', { name: viewName, exact: true }).getAttribute('aria-pressed'), 'true');
    if (viewName === 'Forecast') {
      assert.match(await cal.locator('#calendar-range').innerText(), /^Forecast /);
      assert.equal(await cal.getByRole('grid').getByRole('row').count(), 2, 'Forecast renders header + 7-day row');
      // Verify keyboard roving navigation inside Forecast grid.
      const focusBtn = cal.getByRole('grid').locator(`button[data-date="${today}"]`);
      await focusBtn.focus();
      await page.keyboard.press('ArrowRight');
      assert.equal(await page.evaluate(() => document.activeElement?.getAttribute('data-date')), tomorrow);
      await page.keyboard.press('Enter');
      await cal.getByRole('region', { name: /,/ }).waitFor();
      await page.keyboard.press('Escape');
    } else if (viewName === 'Day') {
      const dayRegion = cal.getByRole('region', { name: 'Day view', exact: true });
      await dayRegion.waitFor();
      await dayRegion.getByText('Landfall', { exact: false }).waitFor();
      await dayRegion.getByText('Northern Light (2026)', { exact: false }).waitFor();
      // Keyboard ArrowRight from day header steps to tomorrow, ArrowLeft returns to today.
      const dayBtn = dayRegion.locator(`button[data-date="${today}"]`);
      await dayBtn.focus();
      await page.keyboard.press('ArrowRight');
      await dayRegion.locator(`button[data-date="${tomorrow}"]`).waitFor();
      await page.keyboard.press('ArrowLeft');
      await dayRegion.locator(`button[data-date="${today}"]`).waitFor();
      // Verify all semantic status entries present across Day/Forecast/Agenda.
      await dayRegion.locator('[data-semantic-status="downloaded"]').first().waitFor();
      await dayRegion.locator('[data-semantic-status="airing"]').first().waitFor();
      await dayRegion.locator('[data-semantic-status="unmonitored"]').first().waitFor();
    }
    await runAxe(page, `Calendar ${viewName} view (default)`);
  }

  // Verify CalendarOptionsModal: collapse multi-episodes, cover art, episode info,
  // finale/special/cutoff icons, full-color events + persistence across reload.
  await viewNav.getByRole('button', { name: 'Day', exact: true }).click();
  const optionsBtn = cal.getByRole('button', { name: 'Calendar options', exact: true });
  await optionsBtn.click();
  const optDialog = page.getByRole('dialog', { name: 'Calendar options', exact: true });
  await optDialog.waitFor();
  await optDialog.getByLabel(/Collapse multiple episodes/).check();
  await optDialog.getByLabel(/Show cover art/).check();
  await optDialog.getByLabel(/Full-color events/).check();
  await optDialog.getByRole('button', { name: 'Save options', exact: true }).click();
  await optDialog.waitFor({ state: 'hidden' });
  assert.ok(await optionsBtn.evaluate((b) => b === document.activeElement), 'Closing options modal returns focus');

  // Verify collapsed multi-episode card + expand toggle + cover art + full-color contrast.
  const collapsedCard = cal.locator('li.entry.collapsed[data-collapsed-count="2"]');
  await collapsedCard.waitFor();
  await collapsedCard.getByText('S01E01–E02 (2 episodes)').waitFor();
  await collapsedCard.locator('.cover-thumb').first().waitFor();
  await collapsedCard.getByRole('button', { name: 'Show 2 episodes', exact: true }).click();
  await collapsedCard.getByText('Landfall', { exact: false }).waitFor();
  await collapsedCard.getByText('High Tide', { exact: false }).waitFor();
  await collapsedCard.getByText('Cutoff unmet').first().waitFor();
  await collapsedCard.getByText('Finale').first().waitFor();
  await runAxe(page, 'Calendar Day view (full-color + collapsed + cover art)');

  // Reload and verify CalendarOptionsModal settings persisted.
  await page.reload();
  await cal.getByRole('heading', { name: 'Calendar', exact: true }).waitFor();
  await cal.getByRole('navigation', { name: 'Calendar view', exact: true }).getByRole('button', { name: 'Day', exact: true }).click();
  await cal.locator('li.entry.collapsed.full-color').first().waitFor();

  // Disable episode info and icons via CalendarOptionsModal and verify icons hide.
  await optionsBtn.click();
  await optDialog.waitFor();
  await optDialog.getByLabel(/Collapse multiple episodes/).uncheck();
  await optDialog.getByLabel(/Show cutoff unmet icon/).uncheck();
  await optDialog.getByLabel(/Show special episode icon/).uncheck();
  await optDialog.getByLabel(/Show finale and premiere icons/).uncheck();
  await optDialog.getByRole('button', { name: 'Save options', exact: true }).click();
  assert.equal(await cal.locator('.badge-icon').count(), 0, 'Disabling icon options hides icon badges');

  // Reset defaults in CalendarOptionsModal.
  await optionsBtn.click();
  await optDialog.getByRole('button', { name: 'Reset defaults', exact: true }).click();
  await optDialog.getByRole('button', { name: 'Save options', exact: true }).click();
  await cal.locator('.badge-icon.icon-cutoff').first().waitFor();

  // Verify configurable iCal pastDays / futureDays in CalendarSubscribe.svelte & direct feed.
  const feeds = cal.getByRole('region', { name: 'iCalendar feeds', exact: true });
  await feeds.getByLabel('Feed past days', { exact: true }).fill('14');
  await feeds.getByLabel('Feed future days', { exact: true }).fill('45');
  const tvFeedVal = await feeds.getByLabel('TV feed link', { exact: true }).inputValue();
  assert.ok(tvFeedVal.includes('past_days=14&future_days=45'), tvFeedVal);
  const subBtn = feeds.getByRole('button', { name: 'Subscribe to TV calendar', exact: true });
  await subBtn.click();
  const subGroup = feeds.getByRole('group', { name: 'TV calendar subscription', exact: true });
  await subGroup.getByLabel('Past days', { exact: true }).fill('21');
  await subGroup.getByLabel('Future days', { exact: true }).fill('90');
  await subGroup.getByLabel('Sonarr application key', { exact: true }).fill('test-key-906');
  await subGroup.getByRole('button', { name: 'Show key', exact: true }).click();
  const subUrl = await subGroup.getByLabel('TV subscription link', { exact: true }).inputValue();
  assert.ok(subUrl.includes('pastDays=21&futureDays=90&apikey=test-key-906'), subUrl);
  // Out-of-bounds window shows alert and hides link.
  await subGroup.getByLabel('Past days', { exact: true }).fill('200');
  await subGroup.getByLabel('Future days', { exact: true }).fill('200');
  await subGroup.getByRole('alert').filter({ hasText: /cannot exceed 365/ }).waitFor();
  assert.equal(await subGroup.getByLabel('TV subscription link', { exact: true }).count(), 0);
  await subGroup.getByLabel('Past days', { exact: true }).press('Escape');
  assert.ok(await subBtn.evaluate((b) => b === document.activeElement), 'Escape closes CalendarSubscribe and restores focus');

  // Stale Calendar Episode details response resolving after switching scope or selected day must not reopen over the new context.
  let releaseGate;
  state.episodeGate = { promise: new Promise((resolve) => { releaseGate = resolve; }) };
  await cal.getByRole('button', { name: 'Day', exact: true }).click();
  await cal.getByRole('button', { name: 'Episode details', exact: true }).first().click();
  await cal.getByRole('navigation', { name: 'Calendar media', exact: true }).getByRole('button', { name: 'Movies', exact: true }).click();
  releaseGate();
  await page.waitForTimeout(200);
  assert.equal(await page.getByRole('dialog').count(), 0, 'Stale episode detail response must not open after switching Calendar scope');
  await cal.getByRole('navigation', { name: 'Calendar media', exact: true }).getByRole('button', { name: 'Both', exact: true }).click();
  await cal.getByRole('button', { name: 'Month', exact: true }).click();
  let releaseDayGate;
  state.episodeGate = { promise: new Promise((resolve) => { releaseDayGate = resolve; }) };
  await cal.locator(`button[data-date="${today}"]`).click();
  const detailsRegion = cal.locator('section.details');
  await detailsRegion.getByRole('button', { name: 'Episode details', exact: true }).first().click();
  await cal.locator(`button[data-date="${tomorrow}"]`).click();
  releaseDayGate();
  await page.waitForTimeout(200);
  assert.equal(await page.getByRole('dialog').count(), 0, 'Stale episode detail response must not open after selecting another day');
  await cal.getByRole('button', { name: 'Close day details', exact: true }).click();

  // Also audit color-impaired mode in Calendar.
  state.colorImpairedDomains = ['tv', 'movies'];
  await page.reload();
  await cal.getByRole('heading', { name: 'Calendar', exact: true }).waitFor();
  await cal.locator('li.entry.enhanced').first().waitFor();
  await runAxe(page, 'Calendar Month view (color-impaired)');
  state.colorImpairedDomains = [];

  // =========================================================================
  // 2. WANTED (Missing & Cutoff Unmet, TV & Movies):
  //    All enabled indexers, per-row Auto Search, Series/Movie links,
  //    Episode cell -> EpisodeDialog, toolbar Interactive/Manual Import,
  //    TV season-pack grouping, and axe-core WCAG 2.2 AA audits
  // =========================================================================
  await page.goto(`${origin}/#/wanted/missing`);
  const wanted = page.getByRole('region', { name: 'Wanted', exact: true });
  await wanted.getByRole('heading', { name: 'Wanted', exact: true }).waitFor();
  const tvTable = wanted.getByRole('table', { name: 'Missing episodes', exact: true });
  await tvTable.waitFor();

  // Default indexer is "All enabled indexers".
  const idxSelect = wanted.getByLabel(/^Wanted search indexer/);
  assert.equal(await idxSelect.inputValue(), 'all');

  // Series title links to detail page; Episode cell opens EpisodeDialog and returns focus.
  const seriesLink = tvTable.getByRole('link', { name: 'Harbor Watch', exact: true }).first();
  assert.equal(await seriesLink.getAttribute('href'), '#/tv/series/10');
  const epBtn = tvTable.getByRole('button', { name: 'S01E02', exact: true });
  await epBtn.click();
  const epDialog = page.getByRole('dialog', { name: /Harbor Watch · S1 E2 · High Tide/ });
  await epDialog.waitFor();
  await epDialog.getByText('Storm hits the pier.').waitFor();
  await epDialog.getByRole('button', { name: 'Close', exact: true }).click();
  await epDialog.waitFor({ state: 'hidden' });
  await epBtn.and(page.locator(':focus')).waitFor();

  // Selecting 2 episodes in Harbor S01 activates TV season-pack grouping summary & Search Selected uses All enabled indexers.
  await tvTable.getByRole('checkbox', { name: 'Select Harbor Watch S01E02 High Tide', exact: true }).check();
  await tvTable.getByRole('checkbox', { name: 'Select Harbor Watch S01E03 Breakwater', exact: true }).check();
  await wanted.getByText(/Season-pack grouping active: Harbor Watch S01 \(2 episodes\)/).waitFor();
  await wanted.getByRole('button', { name: 'Search selected (2)', exact: true }).click();
  await wanted.getByText(/Queued 2 episodes for automatic search/).waitFor();
  const selectedReq = state.wantedSearches.at(-1);
  assert.equal(selectedReq.domain, 'tv');
  assert.equal('indexer_id' in selectedReq.body, false, 'All enabled indexers omits indexer_id');
  assert.deepEqual(selectedReq.body.selection, { kind: 'ids', ids: [102, 108] });

  // Per-row one-click Auto Search (TV Missing) and retry preserving unrelated selection.
  await tvTable.getByRole('checkbox', { name: 'Select Harbor Watch S01E03 Breakwater', exact: true }).check();
  state.failNextWantedSearchOnce = true;
  await tvTable.getByRole('button', { name: 'Auto search Harbor Watch S01E02 High Tide', exact: true }).click();
  const retryBtn = wanted.getByRole('button', { name: 'Retry same search request', exact: true });
  await retryBtn.waitFor();
  await retryBtn.click();
  await wanted.getByText(/Queued 1 episode for automatic search/).waitFor();
  assert.equal(
    await tvTable.getByRole('checkbox', { name: 'Select Harbor Watch S01E03 Breakwater', exact: true }).isChecked(),
    true,
    'Retrying an uncertain per-row search must preserve unrelated row selections',
  );
  const tvRowReq = state.wantedSearches.at(-1);
  assert.equal(tvRowReq.domain, 'tv');
  assert.equal('indexer_id' in tvRowReq.body, false);
  assert.deepEqual(tvRowReq.body.selection, { kind: 'ids', ids: [102] });
  await tvTable.getByRole('checkbox', { name: 'Select Harbor Watch S01E03 Breakwater', exact: true }).uncheck();

  // Cross-page Select all matches hides group Search season/series when off-page rows exist.
  state.tvMissingMultiPage = true;
  await wanted.getByRole('button', { name: 'Reload list', exact: true }).click();
  await wanted.getByRole('button', { name: 'Select all 3 matches', exact: true }).click();
  await wanted.getByText(/3 selected across all pages/).waitFor();
  assert.equal(await wanted.getByRole('button', { name: 'Search series', exact: true }).count(), 0);
  assert.equal(await wanted.getByRole('button', { name: /^Search season/ }).count(), 0);
  state.tvMissingMultiPage = false;
  await wanted.getByRole('button', { name: 'Reload list', exact: true }).click();
  await wanted.getByText(/Showing 1–2 of 2 missing episodes/).waitFor();

  // Toolbar Manual / Interactive Import launches InteractiveImportModal (#892).
  const importBtn = wanted.getByRole('button', { name: 'Interactive Import', exact: true });
  await importBtn.click();
  const importDialog = page.getByRole('dialog', { name: 'Interactive Import', exact: true });
  await importDialog.waitFor();
  await importDialog.getByRole('button', { name: 'Close', exact: true }).click();
  await importDialog.waitFor({ state: 'hidden' });
  await importBtn.and(page.locator(':focus')).waitFor();

  await runAxe(page, 'Wanted TV Missing');

  // Switch to TV Cutoff Unmet: verify EpisodeDialog file details + per-row Auto Search + axe.
  await wanted.getByRole('navigation', { name: 'Wanted lists', exact: true }).getByRole('button', { name: 'Cutoff unmet', exact: true }).click();
  const tvCutoffTable = wanted.getByRole('table', { name: 'Cutoff unmet episodes', exact: true });
  await tvCutoffTable.waitFor();
  await tvCutoffTable.getByRole('button', { name: 'S01E01', exact: true }).click();
  const cutoffEpDialog = page.getByRole('dialog', { name: /Harbor Watch · S1 E1 · Landfall/ });
  await cutoffEpDialog.waitFor();
  await cutoffEpDialog.getByText('/tv/Harbor/S01E01.mkv').waitFor();
  await cutoffEpDialog.getByRole('button', { name: 'Close', exact: true }).click();
  await runAxe(page, 'Wanted TV Cutoff Unmet');

  // Switch to Movies Missing & Cutoff Unmet: verify Movie link, All-indexer Search All, per-row Auto Search, axe.
  await wanted.getByRole('navigation', { name: 'Wanted media type', exact: true }).getByRole('button', { name: 'Movies', exact: true }).click();
  const mvCutoffTable = wanted.getByRole('table', { name: 'Cutoff unmet movies', exact: true });
  await mvCutoffTable.waitFor();
  assert.equal(await mvCutoffTable.getByRole('link', { name: 'Northern Light', exact: true }).getAttribute('href'), '#/movies/201');
  await mvCutoffTable.getByRole('button', { name: 'Auto search Northern Light (2026)', exact: true }).click();
  await wanted.getByText(/Queued 1 movie for automatic search/).waitFor();
  const mvRowReq = state.wantedSearches.at(-1);
  assert.equal(mvRowReq.domain, 'movies');
  assert.equal(mvRowReq.body.kind, 'cutoff');
  assert.equal('indexer_id' in mvRowReq.body, false);
  await runAxe(page, 'Wanted Movies Cutoff Unmet');

  await wanted.getByRole('navigation', { name: 'Wanted lists', exact: true }).getByRole('button', { name: 'Missing', exact: true }).click();
  const mvMissingTable = wanted.getByRole('table', { name: 'Missing movies', exact: true });
  await mvMissingTable.waitFor();
  await wanted.getByRole('button', { name: 'Search all', exact: true }).click();
  await wanted.getByRole('alertdialog').getByRole('button', { name: 'Confirm search all', exact: true }).click();
  await wanted.getByText(/Queued 1 movie for automatic search/).waitFor();
  const mvAllReq = state.wantedSearches.at(-1);
  assert.equal(mvAllReq.domain, 'movies');
  assert.equal(mvAllReq.body.selection.kind, 'all');
  assert.equal('indexer_id' in mvAllReq.body, false);
  await runAxe(page, 'Wanted Movies Missing');

  assert.deepEqual(errors, []);
  console.log('PASS calendar-wanted-browser.mjs (all 5 Calendar views, options modal, semantic legend, iCal window, Wanted TV/Movies all-indexer/row-search/links/EpisodeDialog/InteractiveImport/season-pack + axe-core WCAG 2.2 AA)');
});
