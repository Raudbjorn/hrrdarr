import assert from 'node:assert/strict';

const uiDefaults = { layout: 'table', sort: 'title', descending: false, limit: 25, filters: [] };
const stats = (file_count = 0, total_episode_count = 1) => ({
  episode_file_count: file_count,
  total_episode_count,
  file_count,
  size_on_disk: 0,
});
const makeItem = (media_type, id, title, itemPath, year = 2024) => ({
  id,
  media_type,
  title,
  translated_title: null,
  year,
  path: itemPath,
  monitored: true,
  is_available: true,
  runtime: 45,
  tvdb_id: media_type === 'tv' ? 10000 + id : null,
  tmdb_id: media_type === 'movies' ? 20000 + id : null,
  imdb_id: null,
  poster: null,
  tag_ids: [],
  collection_metadata_pending: false,
  series_facts: null,
  seasons: media_type === 'tv' ? [{ number: 1, monitored: true, statistics: stats(0, 1) }] : null,
  settings: {
    quality_profile_id: 1,
    profile_name: 'HD',
    episode_order: media_type === 'tv' ? 'aired' : null,
    dvd_available: false,
    series_type: media_type === 'tv' ? 'standard' : null,
    season_folder: media_type === 'tv' ? true : null,
    use_scene_numbering: media_type === 'tv' ? false : null,
    monitor_new_items: media_type === 'tv' ? 'all' : null,
    minimum_availability: media_type === 'movies' ? 'released' : null,
  },
  statistics: stats(0, media_type === 'tv' ? 1 : null),
});

export const INDEXER_ID = '00000000-0000-4000-8000-000000000101';
const CLIENT_ID = '00000000-0000-4000-8000-000000000102';
export const OP_ID = '00000000-0000-4000-8000-000000000901';

export async function mockFrontendApi(page) {
  // Build 450 movies so item #412 ("Deep Catalog Film") sits on page 3 (offset 400).
  const tvItems = [
    makeItem('tv', 1, 'Breaking Bad', '/media/tv/breaking-bad', 2008),
    makeItem('tv', 77, 'Shared TV Show', '/media/shared-folder', 2022),
    ...Array.from({ length: 10 }, (_, i) => makeItem('tv', 100 + i, `Stat Series ${i + 1}`, `/media/tv/stat-${i + 1}`, 2020)),
  ];
  const movieItems = Array.from({ length: 450 }, (_, i) => {
    const id = i + 1;
    if (id === 1) return makeItem('movies', 1, 'The Matrix', '/media/movies/the-matrix', 1999);
    if (id === 412) return makeItem('movies', 412, 'Deep Catalog Film', '/media/movies/deep-catalog-film', 2025);
    return makeItem('movies', id, `Catalog Movie ${String(id).padStart(3, '0')}`, `/media/movies/m-${id}`, 2020);
  });

  const state = {
    providersMode: 'empty', // 'empty' | 'many' | 'single'
    seriesStatsEmpty: false,
    tagWriteFail502: false,
    searchWriteFail502: false,
    importExecuteFail502: false,
    importReconcileFail503: false,
    importStatus: 'preview',
    importExecuteCalls: 0,
    importReconcileCalls: 0,
    tags: { tv: [], movies: [] },
    customFormats: {
      tv: [
        {
          id: 1,
          media_type: 'tv',
          revision: 'rev-1',
          name: 'CF Alpha',
          include_when_renaming: false,
          specifications: [{ name: 'Title', negate: false, required: false, condition: { kind: 'release_title', pattern: 'alpha' } }],
        },
        {
          id: 2,
          media_type: 'tv',
          revision: 'rev-1',
          name: 'CF Beta',
          include_when_renaming: false,
          specifications: [{ name: 'Title', negate: false, required: false, condition: { kind: 'release_title', pattern: 'beta' } }],
        },
      ],
      movies: [],
    },
    cfCalls: [],
    rssSchedules: [
      {
        id: '00000000-0000-4000-8000-000000000201',
        target: {
          media_type: 'tv',
          indexer_id: INDEXER_ID,
          indexer_revision: 1,
          selection_kind: 'default',
          client_id: null,
          client_revision: null,
        },
        revision: 1,
        interval_seconds: 900,
        enabled: true,
        next_run_at: 1700000900,
        last_run_at: null,
        error_code: null,
        created_at: 1700000000,
      },
      {
        id: '00000000-0000-4000-8000-000000000202',
        target: {
          media_type: 'movies',
          indexer_id: INDEXER_ID,
          indexer_revision: 1,
          selection_kind: 'default',
          client_id: null,
          client_revision: null,
        },
        revision: 1,
        interval_seconds: 1800,
        enabled: true,
        next_run_at: 1700001800,
        last_run_at: null,
        error_code: null,
        created_at: 1700000000,
      },
    ],
    rssSaves: [],
    indexerOptions: {
      tv: { revision: 1, minimum_age_minutes: 0, retention_days: 0, maximum_size_mib: 0, prefer_indexer_flags: false, allow_hardcoded_subs: false, whitelisted_hardcoded_subs: '' },
      movies: { revision: 1, minimum_age_minutes: 0, retention_days: 0, maximum_size_mib: 0, prefer_indexer_flags: false, allow_hardcoded_subs: true, whitelisted_hardcoded_subs: '' },
    },
    movieSlugOffsets: [],
    searchRequests: [],
  };

  const indexerProvider = {
    id: INDEXER_ID,
    name: 'Mock Torznab',
    enabled: true,
    priority: 1,
    revision: 1,
    has_credentials: true,
    test_supported: true,
    test_status: 'success',
    last_test: null,
    settings: {
      implementation: 'torznab',
      endpoint: 'http://127.0.0.1:9999/api',
      tv: { categories: [5000], anime_categories: [], anime_standard_format_search: false, enable_rss: true, enable_automatic_search: true, enable_interactive_search: true, download_client_id: null },
      movies: { categories: [2000], remove_year: false, enable_rss: true, enable_automatic_search: true, enable_interactive_search: true, download_client_id: null },
    },
  };
  const clientProvider = {
    id: CLIENT_ID,
    name: 'Mock qBit',
    enabled: true,
    priority: 1,
    revision: 1,
    has_credentials: true,
    test_supported: true,
    test_status: 'success',
    last_test: null,
    settings: {
      implementation: 'qbittorrent',
      endpoint: 'http://127.0.0.1:9998',
      tv: { category: 'tv', imported_category: null, recent_priority: 0, older_priority: 0, initial_state: 'started', content_layout: 'default', sequential_order: false, first_last_first: false, add_tags: false, tags: [] },
      movies: { category: 'movies', imported_category: null, recent_priority: 0, older_priority: 0, initial_state: 'started', content_layout: 'default', sequential_order: false, first_last_first: false, add_tags: false, tags: [] },
    },
  };

  const cdh = (media_type) => ({
    media_type, enabled: true, defined: false, locally_edited: false, revision: 1,
    effective_scopes: 0, observation_disabled_scopes: 0, reconciliation_pending: false, reconciliation_reason: null,
  });

  await page.route('**/api/**', async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const p = url.pathname;
    const m = req.method();
    const send = (body, status = 200) =>
      route.fulfill({
        status,
        contentType: status === 204 ? undefined : 'application/json',
        body: status === 204 ? '' : JSON.stringify(body),
      });

    if (p === '/api/v1/config/ui') return send({ revision: 1, library: { default_domain: 'tv', tv: uiDefaults, movies: uiDefaults } });
    const saved={id:INDEXER_ID,revision:1,enabled:true,created_at:1,updated_at:1,secrets_configured:[],settings:{}};
    if(p==='/api/v1/notifications')return send({items:[{...saved,name:'Demo hook',implementation:'webhook',tv:null,movies:null}]});
    if(p==='/api/v1/notifications/testall' && m==='POST')return send({items:[{id:INDEXER_ID,name:'Demo hook',results:[{media_type:'tv',status:'delivered'}]}]});
    if(p==='/api/v1/importlist')return send({items:[{...saved,name:'Demo feed',implementation:'rss',media_type:'tv',monitor:'all',interval_minutes:60,enable_automatic_add:false,search_on_add:false,quality_profile_id:null,root_folder_id:null,tag_ids:[],minimum_availability:null,series_type:null,season_folder:null,last_sync_at:null,last_success_at:null,last_error:null}]});
    if(p===`/api/v1/importlist/${INDEXER_ID}/test`&&m==='POST')return send({ok:true,item_count:8});
    if(p==='/api/v1/providers/testall' && m==='POST')return send({items:[{provider_id:INDEXER_ID,revision:1,outcome:{status:'success',tested_at:1}}]});
    if(p==='/api/v1/workspace-counts')return send({downloads:6,health_issues:2});
    if(p==='/api/v1/filesystem'){
      const path=url.searchParams.get('path');
      const files=url.searchParams.get('include_files')==='true';
      if(path==='/')return send({path,parent:null,directories:[{name:'incoming',path:'/incoming/'}],files:[]});
      if(path==='/incoming/')return send({path,parent:'/',directories:[],files:files?[{name:'deep.mkv',path:'/incoming/deep.mkv'}]:[]});
      return send({},400);
    }
    if (p === '/api/v1/providers/schema') return send({ templates: [] });

    if (p === '/api/v1/providers' && m === 'GET') {
      const offset = Number(url.searchParams.get('offset') ?? 0);
      const limit = Number(url.searchParams.get('limit') ?? 25);
      if (state.providersMode === 'empty') return send({ items: [], total: 0, offset, limit });
      if (state.providersMode === 'many') {
        const items = Array.from({ length: 30 }, (_, i) => ({
          ...clientProvider,
          id: `00000000-0000-4000-8000-${String(500 + i).padStart(12, '0')}`,
          name: `Client ${i + 1}`,
        }));
        return send({ items: items.slice(offset, offset + limit), total: items.length, offset, limit });
      }
      return send({ items: [indexerProvider, clientProvider], total: 2, offset: 0, limit });
    }
    if (p.startsWith('/api/v1/providers/') && m === 'GET') {
      return send(p.endsWith(INDEXER_ID) ? indexerProvider : clientProvider);
    }

    // Release profiles
    const rpMatch = p.match(/^\/api\/v1\/(tv|movies)\/release-profiles$/);
    if (rpMatch && m === 'GET') return send({ revision: 1, profiles: [] });
    if (/^\/api\/v1\/(tv|movies)\/release-profiles\/schema$/.test(p)) {
      return send({ name: null, enabled: true, required: [], ignored: [], tag_ids: [], excluded_tag_ids: [], air_date_restriction: false, air_date_grace_days: 0, allow_season_pack_without_all_episodes_aired: false, indexers: [] });
    }

    // Tags
    const tagMatch = p.match(/^\/api\/v1\/(tv|movies)\/tags$/);
    if (tagMatch) {
      const d = tagMatch[1];
      if (m === 'GET') return send(state.tags[d]);
      if (m === 'POST') {
        if (state.tagWriteFail502) {
          state.tagWriteFail502 = false;
          return send({ error: { code: 'bad_gateway', message: 'Tag write failed after commit' } }, 502);
        }
        const created = { id: state.tags[d].length + 1, media_type: d, label: req.postDataJSON().label };
        state.tags[d].push(created);
        return send(created, 201);
      }
    }
    if (/^\/api\/v1\/(tv|movies)\/tags\/detail$/.test(p)) {
      const d = p.includes('/tv/') ? 'tv' : 'movies';
      return send(state.tags[d].map((tag) => ({ tag, usage: { series: 0, movies: 0, delay_profiles: 0, release_profiles: 0, providers: 0, auto_tags: 0, collections: 0, import_lists: 0, notifications: 0 } })));
    }

    // Activity / commands / download handling
    if (p === '/api/v1/commands') return send({ items: [], total: 0, offset: 0, limit: 25 });
    if (p === '/api/v1/tv/completed-download-handling') return send(cdh('tv'));
    if (p === '/api/v1/movies/completed-download-handling') return send(cdh('movies'));
    if (p === '/api/v1/download-refresh/schedules') return send([]);

    // Statistics
    const statMatch = p.match(/^\/api\/v1\/(tv|movies)\/statistics$/);
    if (statMatch) {
      const isTv = statMatch[1] === 'tv';
      const count = isTv ? tvItems.length : movieItems.length;
      return send({
        media_type: statMatch[1],
        titles: count,
        monitored: count,
        episodes: isTv ? count : null,
        seasons: isTv ? count : null,
        completed_seasons: isTv ? 0 : null,
        completed_series: isTv ? 0 : null,
        monitored_episodes: isTv ? count : null,
        downloaded_episodes: isTv ? 0 : null,
        missing_episodes: isTv ? count : null,
        unaired_episodes: isTv ? 0 : null,
        files: 0,
        bytes: 0,
        profiles: [],
        qualities: [],
        tags: [],
        statuses: [],
        series_types: [],
        roots: [],
      });
    }
    if (p === '/api/v1/tv/statistics/series') {
      const offset = Number(url.searchParams.get('offset') ?? 0);
      const limit = Number(url.searchParams.get('limit') ?? 10);
      if (state.seriesStatsEmpty) return send({ items: [], total: 0, offset, limit });
      return send({ items: tvItems.slice(offset, offset + limit), total: tvItems.length, offset, limit });
    }
    if (/^\/api\/v1\/(tv|movies)\/custom-filters$/.test(p)) return send([]);

    // Library list / detail / lookup / add
    if (p === '/api/v1/tv/series' && m === 'GET') {
      const offset = Number(url.searchParams.get('offset') ?? 0);
      const limit = Number(url.searchParams.get('limit') ?? 25);
      const pathParam = url.searchParams.get('path');
      const q = url.searchParams.get('q');
      let list = tvItems;
      if (pathParam) {
        const norm = pathParam.replace(/\/{2,}/g, '/').replace(/\/$/, '');
        list = tvItems.filter((item) => item.path === norm);
      } else if (q) {
        list = tvItems.filter((item) => item.title.toLowerCase().includes(q.toLowerCase()));
      }
      return send({ items: list.slice(offset, offset + limit), total: list.length, offset, limit });
    }
    if (p === '/api/v1/movies' && m === 'GET') {
      const offset = Number(url.searchParams.get('offset') ?? 0);
      const limit = Number(url.searchParams.get('limit') ?? 25);
      const pathParam = url.searchParams.get('path');
      const q = url.searchParams.get('q');
      if (pathParam) {
        const norm = pathParam.replace(/\/{2,}/g, '/').replace(/\/$/, '');
        const matches = movieItems.filter((item) => item.path === norm);
        return send({ items: matches, total: matches.length, offset: 0, limit });
      }
      if (q) {
        // Simulate search miss for 'deep catalog film' so selectBySlug must paginate past 200 items!
        if (q.toLowerCase().includes('deep catalog film')) {
          return send({ items: [], total: 0, offset: 0, limit });
        }
        const matches = movieItems.filter((item) => item.title.toLowerCase().includes(q.toLowerCase()));
        return send({ items: matches.slice(offset, offset + limit), total: matches.length, offset, limit });
      }
      if (limit === 200) state.movieSlugOffsets.push(offset);
      return send({ items: movieItems.slice(offset, offset + limit), total: movieItems.length, offset, limit });
    }
    if (p === '/api/v1/movies/lookup' && m === 'GET') {
      return send([{
        media_type: 'movies',
        external_id: 99999,
        title: 'Colliding Film',
        year: 2025,
        imdb_id: null,
        overview: 'Collides with existing TV folder',
        studio: null,
        status: 'released',
        poster: null,
        library_id: null,
      }]);
    }
    if (p === '/api/v1/movies/lookup' && m === 'POST') {
      return send({ error: { code: 'library_conflict', message: 'Library path is already in use.' } }, 409);
    }
    const tvDetail = p.match(/^\/api\/v1\/tv\/series\/(\d+)$/);
    if (tvDetail && m === 'GET') {
      const found = tvItems.find((item) => item.id === Number(tvDetail[1]));
      return found ? send(found) : send({ error: { code: 'not_found', message: 'Not found' } }, 404);
    }
    const movieDetail = p.match(/^\/api\/v1\/movies\/(\d+)$/);
    if (movieDetail && m === 'GET') {
      const found = movieItems.find((item) => item.id === Number(movieDetail[1]));
      return found ? send(found) : send({ error: { code: 'not_found', message: 'Not found' } }, 404);
    }
    if (p === '/api/v1/episodes') return send({ items: [{id:91, series_id:1, season:1, number:1, title:'Pilot', overview:'Opening episode', has_file:false, monitored:true}], total: 1, offset: 0, limit: 25 });
    if (/^\/api\/v1\/(tv|movies)\/quality-profiles$/.test(p)) return send({ items: [{ id: 1, name: 'HD' }], total: 1, offset: 0, limit: 50 });
    if (/^\/api\/v1\/(tv|movies)\/root-folders$/.test(p)) return send({ items: [], total: 0, offset: 0, limit: 50 });
    if (/^\/api\/v1\/(tv|movies)\/files$/.test(p)) return send({ items: [], total: 0, offset: 0, limit: 25 });
    if (/^\/api\/v1\/movies\/\d+\/(facts|credits|alternative-titles)$/.test(p)) {
      if (p.endsWith('/credits')) return send({ items: [], total: 0, offset: 0, limit: 500 });
      if (p.endsWith('/alternative-titles')) return send([]);
      return send({
        movie_id: 412,
        metadata_id: 1,
        tmdb_id: 20412,
        title: 'Deep Catalog Film',
        original_title: null,
        original_language: null,
        collections: [],
        tags: [],
        translated_title: null,
        language: 'en',
        overview: null,
        certification: null,
        studio: null,
        runtime: null,
        status: null,
        in_cinemas: null,
        digital_release: null,
        physical_release: null,
        genres: [],
        ratings: [],
        poster: null,
        fanart: null,
      });
    }
    if (/^\/api\/v1\/(tv|movies)\/rename-preview$/.test(p) || p === '/api/v1/movies/rename-preview') {
      return send({ items: [], total: 0, unchanged: 0, collisions: 0 });
    }
    if (p === '/api/v1/metadata-refresh/schedules') return send([]);
    if (p === '/api/v1/metadata-refresh/commands') return send({ items: [], total: 0, offset: 0, limit: 25 });
    if (p === '/api/v1/tv/search/groups') return send([]);

    // Search commands (SearchGrabPanel)
    if (p === '/api/v1/search/commands' && m === 'GET') {
      return send({ items: [], total: 0, offset: 0, limit: 25 });
    }
    if (p === '/api/v1/search/commands' && m === 'POST') {
      const body = req.postDataJSON();
      state.searchRequests.push(body);
      if (state.searchWriteFail502) {
        state.searchWriteFail502 = false;
        return send({ error: { code: 'bad_gateway', message: 'Search response lost' } }, 502);
      }
      return send({ id: body.request_id, mode: body.mode, status: 'queued', target: body.target, attempts: 0, fetched: 0, fetch_complete: false, created_at: 1700000000, error_code: null, selected_candidate_id: null, selected_candidate_status: null, selected_candidate_error_code: null, selected_candidate_reasons: [], selected_client_id: null, selected_client_name: null, selected_client_attempts: [] }, 202);
    }
    if (p.startsWith('/api/v1/search/commands/') && m === 'GET') {
      return send({ error: { code: 'search_command_not_found', message: 'Not found' } }, 404);
    }

    // Manual import (ImportPanel)
    if (/^\/api\/v1\/(tv|movies)\/quality-definitions$/.test(p)) return send([]);
    if (p === '/api/v1/imports' && m === 'POST') {
      const body = req.postDataJSON();
      state.importStatus = 'preview';
      return send({
        id: OP_ID,
        target: body.target,
        source: body.source,
        destination: body.destination,
        mode: body.mode,
        status: 'preview',
        message: 'Ready',
        error_code: null,
        path_failure_code: null,
        recovery_required: false,
      }, 201);
    }
    if (p === `/api/v1/imports/${OP_ID}/execute` && m === 'POST') {
      state.importExecuteCalls++;
      state.importStatus = 'complete';
      if (state.importExecuteFail502) {
        state.importExecuteFail502 = false;
        return send({ error: { code: 'bad_gateway', message: 'Execute response lost after commit' } }, 502);
      }
      return send({
        id: OP_ID,
        target: { media_type: 'movie', id: 412 },
        source: '/incoming/deep.mkv',
        destination: '/media/movies/deep-catalog-film/deep.mkv',
        mode: 'copy',
        status: 'complete',
        message: 'Done',
        error_code: null,
        path_failure_code: null,
        recovery_required: false,
      });
    }
    if (p === '/api/v1/manual-import/commands/reconcile' && m === 'POST') {
      state.importReconcileCalls++;
      if (state.importReconcileFail503) {
        return send({ error: { code: 'unavailable', message: 'Import service temporarily unavailable' } }, 503);
      }
      return send([{
        operation_id: OP_ID,
        operation: {
          id: OP_ID,
          target: { media_type: 'movie', id: 412 },
          source: '/incoming/deep.mkv',
          destination: '/media/movies/deep-catalog-film/deep.mkv',
          mode: 'copy',
          status: state.importStatus,
          message: state.importStatus === 'complete' ? 'Done' : 'Ready',
          error_code: null,
          path_failure_code: null,
          recovery_required: false,
        },
        active_command: null,
      }]);
    }

    // Custom formats
    const cfSchema = p.match(/^\/api\/v1\/(tv|movies)\/custom-formats\/schema$/);
    if (cfSchema) {
      return send({
        version: 1,
        media_type: cfSchema[1],
        conditions: [{ kind: 'release_title', pattern: '.+' }],
        presets: { release_title: [] },
        choices: { language: [{ value: 1, label: 'English' }] },
        max_formats: 1024,
        max_specifications: 64,
        regex: 'test',
      });
    }
    const cfBulk = p.match(/^\/api\/v1\/(tv|movies)\/custom-formats\/bulk$/);
    if (cfBulk) {
      const d = cfBulk[1];
      const body = req.postDataJSON();
      state.cfCalls.push({ method: m, path: p, body });
      if (m === 'PUT') {
        for (const f of state.customFormats[d]) {
          if (body.ids.includes(f.id)) {
            f.include_when_renaming = body.include_when_renaming;
            f.revision = `${f.revision}-updated`;
          }
        }
        return send(state.customFormats[d].filter((f) => body.ids.includes(f.id)));
      }
      if (m === 'DELETE') {
        state.customFormats[d] = state.customFormats[d].filter((f) => !body.ids.includes(f.id));
        return send(null, 204);
      }
    }
    const cfItem = p.match(/^\/api\/v1\/(tv|movies)\/custom-formats\/(\d+)$/);
    if (cfItem) {
      state.cfCalls.push({ method: m, path: p });
      return send({ error: { code: 'unexpected_per_item', message: 'Expected atomic bulk endpoint' } }, 500);
    }
    const cfList = p.match(/^\/api\/v1\/(tv|movies)\/custom-formats$/);
    if (cfList && m === 'GET') return send(state.customFormats[cfList[1]]);

    // Indexer options + RSS schedules
    const ioMatch = p.match(/^\/api\/v1\/(tv|movies)\/config\/indexer$/);
    if (ioMatch) {
      const d = ioMatch[1];
      if (m === 'GET') return send(state.indexerOptions[d]);
      if (m === 'PUT') {
        const next = { ...req.postDataJSON(), revision: state.indexerOptions[d].revision + 1 };
        state.indexerOptions[d] = next;
        return send(next);
      }
    }
    if (p === '/api/v1/rss/schedules' && m === 'GET') return send(state.rssSchedules);
    if (p === '/api/v1/rss/schedules' && m === 'POST') {
      const body = req.postDataJSON();
      state.rssSaves.push(body);
      const existing = state.rssSchedules.find(
        (s) => s.target.media_type === body.target.media_type && s.target.indexer_id === body.target.indexer_id,
      );
      assert.ok(existing, 'Expected matching schedule');
      assert.equal(body.revision, existing.revision);
      existing.interval_seconds = body.interval_seconds;
      existing.enabled = body.enabled;
      existing.revision += 1;
      return send(existing);
    }
    if (p === '/api/v1/rss/commands' || p === '/api/v1/rss/candidates') {
      return send({ items: [], total: 0, offset: 0, limit: 25 });
    }

    return send({ items: [], total: 0, offset: 0, limit: 25 });
  });

  return state;
}
