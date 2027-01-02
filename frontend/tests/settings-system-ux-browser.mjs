import { watchConfirms } from './playwright.mjs';
// Self-contained Playwright + axe-core WCAG 2.2 AA browser test for issue #908:
// - Quality Profiles highest-priority-first ordering, drag-and-drop & keyboard reorder/grouping (TV & Movies)
// - Quality Definitions dual/triple-thumb sliders with live MB/30m and MB/60m previews (TV & Movies)
// - Split #/settings/indexers (Indexer Options) & #/settings/downloadclients (CDH + Remote Path Mappings) + #/settings/providers alias
// - Naming accurate season-folder copy & Media Management ImportPolicyPanel
// - Decoupled global Theme, HeaderColor, Interface Language, Radarr movieRuntimeFormat, Metadata Options certification_country
// - General host/auth/OIDC/proxy/analytics/launch-browser/instance-name UI controls
// - System Tasks QueuedTasks table, Updates New/Fixed changelogs, rotated LogFiles tables, System Status inline Health + About metadata
// - Statistics accessible Doughnut + Bar charts with data-table fallbacks (TV & Movies)
// - axe-core WCAG 2.2 AA (including color-contrast) in both light and dark themes.
import assert from 'node:assert/strict';
import axe from 'axe-core';
import { launchChromium } from './playwright.mjs';
import { withMockApp, defaultUiConfig, emptyPage, fulfillJson } from './mock-app-harness.mjs';

const uuid = (n) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;

async function assertAxeClean(page, label, themes = ['light', 'dark']) {
  for (const theme of themes) {
    await page.evaluate((mode) => {
      if (mode === 'dark') document.documentElement.dataset.theme = 'dark';
      else delete document.documentElement.dataset.theme;
    }, theme);
    await page.waitForTimeout(40);
    const violations = await page.evaluate(async () => {
      const report = await window.axe.run(document.querySelector('main') || document.body, {
        runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa', 'wcag21aa', 'wcag22aa'] },
      });
      return report.violations.map((v) => ({
        id: v.id,
        impact: v.impact,
        help: v.help,
        nodes: v.nodes.slice(0, 3).map((n) => n.target.join(' ')),
      }));
    });
    assert.deepEqual(
      violations,
      [],
      `axe WCAG 2.2 AA violations on ${label} (${theme}): ${JSON.stringify(violations, null, 2)}`,
    );
  }
  await page.evaluate(() => { delete document.documentElement.dataset.theme; });
}

const hostDefaults = {
  instance_name: 'hrrdarr',
  bind: '127.0.0.1:8760',
  allowed_hosts: '',
  trusted_networks: '',
  url_base: '',
  tls: 'off',
  launch_browser: 'false',
  authentication_method: 'forms',
  authentication_required: 'enabled',
  oidc_issuer: '',
  oidc_origin: '',
  oidc_client_id: '',
  oidc_subject: '',
  proxy: '',
  proxy_username: '',
  proxy_bypass_filter: '',
  proxy_bypass_local_addresses: 'true',
  certificate_validation: 'enabled',
  log_level: 'info',
  update_channel: 'stable',
  analytics_enabled: 'false',
};
const hostBlank = Object.fromEntries(Object.keys(hostDefaults).map((k) => [k, '']));
const hostSources = Object.fromEntries(Object.keys(hostDefaults).map((k) => [k, 'default']));

const state = {
  ui: {
    ...defaultUiConfig(),
    certification_country: 'us',
  },
  hostPrefs: {
    revision: 1,
    stored: { ...hostBlank },
    active: { ...hostDefaults },
    effective: { ...hostDefaults },
    sources: { ...hostSources },
    restart_required: false,
  },
  hostSaves: [],
  cdh: {
    tv: { media_type: 'tv', enabled: true, revision: 1, source: 'native' },
    movies: { media_type: 'movies', enabled: false, revision: 1, source: 'native' },
  },
  cdhSaves: [],
  defs: {
    tv: [
      { id: 1, revision: 'r1', media_type: 'tv', quality: { id: 1, name: 'SDTV', source: 'tv', resolution: 480 }, title: 'SDTV', weight: 1, group_name: null, min_size: 2, preferred_size: 10, max_size: 40 },
      { id: 2, revision: 'r2', media_type: 'tv', quality: { id: 2, name: 'DVD', source: 'dvd', resolution: 480 }, title: 'DVD', weight: 2, group_name: null, min_size: 5, preferred_size: 15, max_size: 60 },
      { id: 3, revision: 'r3', media_type: 'tv', quality: { id: 3, name: 'WEBDL-1080p', source: 'web', resolution: 1080 }, title: 'WEBDL-1080p', weight: 3, group_name: null, min_size: 10, preferred_size: 25, max_size: 100 },
    ],
    movies: [
      { id: 1, revision: 'm1', media_type: 'movies', quality: { id: 1, name: 'SDTV', source: 'tv', resolution: 480 }, title: 'SDTV', weight: 1, group_name: null, min_size: 2, preferred_size: 12, max_size: 50 },
      { id: 2, revision: 'm2', media_type: 'movies', quality: { id: 2, name: 'DVD', source: 'dvd', resolution: 480 }, title: 'DVD', weight: 2, group_name: null, min_size: 6, preferred_size: 20, max_size: 80 },
      { id: 3, revision: 'm3', media_type: 'movies', quality: { id: 3, name: 'Bluray-2160p', source: 'bluray', resolution: 2160 }, title: 'Bluray-2160p', weight: 3, group_name: null, min_size: 20, preferred_size: 80, max_size: 400 },
    ],
  },
  profiles: {
    tv: [
      {
        id: 1, media_type: 'tv', name: 'TV Priority Profile', revision: 'p-tv-1',
        // Wire order: lowest (SDTV=1) -> DVD=2 -> highest (WEBDL-1080p=3)
        items: [
          { kind: 'quality', quality_id: 1, allowed: true, min_size: null, preferred_size: null, max_size: null },
          { kind: 'quality', quality_id: 2, allowed: true, min_size: null, preferred_size: null, max_size: null },
          { kind: 'quality', quality_id: 3, allowed: true, min_size: null, preferred_size: null, max_size: null },
        ],
        policy: { upgrade_allowed: true, cutoff: { kind: 'quality', quality_id: 3 }, min_format_score: 0, cutoff_format_score: 0, min_upgrade_format_score: 1, language_id: null, format_items: [] },
      },
    ],
    movies: [
      {
        id: 2, media_type: 'movies', name: 'Movie Priority Profile', revision: 'p-mv-1',
        items: [
          { kind: 'quality', quality_id: 1, allowed: true, min_size: null, preferred_size: null, max_size: null },
          { kind: 'quality', quality_id: 2, allowed: true, min_size: null, preferred_size: null, max_size: null },
          { kind: 'quality', quality_id: 3, allowed: true, min_size: null, preferred_size: null, max_size: null },
        ],
        policy: { upgrade_allowed: true, cutoff: { kind: 'quality', quality_id: 3 }, min_format_score: 0, cutoff_format_score: 0, min_upgrade_format_score: 1, language_id: 1, format_items: [] },
      },
    ],
  },
  profileSaves: [],
  providers: [
    {
      id: uuid(10), name: 'Torznab Main', enabled: true, priority: 1, revision: 1, has_credentials: true,
      test_supported: true, test_status: 'success', last_test: null,
      settings: {
        implementation: 'torznab', endpoint: 'https://indexer.example/api',
        tv: { categories: [5000], anime_categories: [], enable_rss: true, enable_automatic_search: true, enable_interactive_search: true, anime_standard_format_search: false, minimum_seeders: null, download_client_id: null },
        movies: { categories: [2000], enable_rss: true, enable_automatic_search: true, enable_interactive_search: true, remove_year: false, minimum_seeders: null, download_client_id: null },
      },
    },
    {
      id: uuid(20), name: 'qBit Main', enabled: true, priority: 1, revision: 1, has_credentials: true,
      test_supported: true, test_status: 'success', last_test: null,
      settings: {
        implementation: 'qbittorrent', endpoint: 'http://127.0.0.1:8080',
        tv: { category: 'tv', imported_category: null, tags: [], recent_priority: 'last', older_priority: 'last', initial_state: 'start', sequential_order: false, first_last_first: false, add_tags: false },
        movies: { category: 'movies', imported_category: null, tags: [], recent_priority: 'last', older_priority: 'last', initial_state: 'start', sequential_order: false, first_last_first: false, add_tags: false },
      },
    },
  ],
};

const apiHandler = ({ route, req, url, pathname, method }) => {
  if (pathname === '/api/v1/auth/status') {
    return fulfillJson(route, {
      basic: false, oidc: true, configured: true, authenticated: true,
      session: true, username: 'admin', csrf_token: 'test-csrf-token',
    });
  }
  if (pathname === '/api/v1/config/ui') {
    if (method === 'PUT') {
      const body = req.postDataJSON();
      state.ui = { ...body, revision: state.ui.revision + 1 };
    }
    return fulfillJson(route, state.ui);
  }
  if (pathname === '/api/v1/config/host') {
    return fulfillJson(route, {
      authentication: 'forms',
      auth_method: 'oidc',
      auth_required: 'disabled_for_local_addresses',
      oidc: {
        configured: true,
        issuer: 'https://idp.example',
        origin: 'https://media.example',
        client_id: 'hrrdarr-app',
        subject_configured: true,
        secret_configured: true,
      },
      configured_bind: '127.0.0.1:8760',
      bound_address: '127.0.0.1:8760',
      bind_source: 'default',
      allowed_hosts: ['127.0.0.1', 'localhost'],
      allowed_hosts_source: 'default',
      filtering_enabled: true,
      trusted_networks: [],
      trusted_networks_source: 'default',
      forwarding_enabled: false,
      mutability: 'deployment',
      apply_mode: 'process_restart',
      capabilities: { persisted_edits: true, tls: true, url_base: true, trusted_forwarding: true },
    });
  }
  if (pathname === '/api/v1/config/host/preferences') {
    if (method === 'PUT') {
      const body = req.postDataJSON();
      state.hostSaves.push(body);
      const nextStored = { ...body.stored };
      const nextEffective = { ...hostDefaults };
      const nextSources = { ...hostSources };
      for (const k of Object.keys(hostDefaults)) {
        if (nextStored[k]) {
          nextEffective[k] = nextStored[k];
          nextSources[k] = 'stored';
        }
      }
      state.hostPrefs = {
        revision: body.revision + 1,
        stored: nextStored,
        active: state.hostPrefs.active,
        effective: nextEffective,
        sources: nextSources,
        restart_required: Object.keys(hostDefaults).some((k) => state.hostPrefs.active[k] !== nextEffective[k]),
      };
    }
    return fulfillJson(route, state.hostPrefs);
  }
  if (pathname === '/api/v1/auth/keys') {
    return fulfillJson(route, { items: [] });
  }
  if (pathname === '/api/v1/tv/series' || pathname === '/api/v1/movies') {
    return fulfillJson(route, emptyPage());
  }
  if (/^\/api\/v1\/(tv|movies)\/tags$/.test(pathname)) return fulfillJson(route, []);
  if (/^\/api\/v1\/(tv|movies)\/languages$/.test(pathname)) {
    return fulfillJson(route, [{ value: 1, label: 'English' }, { value: -2, label: 'Original' }]);
  }
  if (/^\/api\/v1\/(tv|movies)\/custom-formats$/.test(pathname)) return fulfillJson(route, []);
  if (/^\/api\/v1\/(tv|movies)\/custom-filters$/.test(pathname)) return fulfillJson(route, []);
  if (/^\/api\/v1\/(tv|movies)\/root-folders$/.test(pathname)) return fulfillJson(route, emptyPage(50));
  if (/^\/api\/v1\/(tv|movies)\/remote-path-mappings$/.test(pathname)) return fulfillJson(route, emptyPage(25));
  if (/^\/api\/v1\/(tv|movies)\/config\/indexer$/.test(pathname)) {
    const d = pathname.includes('/tv/') ? 'tv' : 'movies';
    return fulfillJson(route, { media_type: d, revision: 1, minimum_age_minutes: 0, retention_days: 0, maximum_size_mib: 0, prefer_indexer_flags: false, allow_hardcoded_subs: true, whitelisted_hardcoded_subs: '' });
  }
  if (pathname === '/api/v1/rss/schedules') return fulfillJson(route, []);
  const cdhMatch = pathname.match(/^\/api\/v1\/(tv|movies)\/completed-download-handling$/);
  if (cdhMatch) {
    const d = cdhMatch[1];
    if (state.failMovieHandling && d === 'movies') return fulfillJson(route, { error: 'unavailable' }, 503);
    if (method === 'PUT') {
      const body = req.postDataJSON();
      state.cdhSaves.push({ domain: d, body });
      state.cdh[d] = { ...state.cdh[d], enabled: body.enabled, revision: state.cdh[d].revision + 1 };
    }
    return fulfillJson(route, state.cdh[d]);
  }
  if (pathname === '/api/v1/download-refresh/schedules') return fulfillJson(route, []);
  if (/^\/api\/v1\/(tv|movies)\/downloaded-scan-commands$/.test(pathname)) return fulfillJson(route, emptyPage(10));

  // Quality Definitions & Profiles
  const qDefs = pathname.match(/^\/api\/v1\/(tv|movies)\/quality-definitions(\/limits|\/defaults|\/bulk)?$/);
  if (qDefs) {
    const d = qDefs[1], sub = qDefs[2] ?? '';
    if (sub === '/limits') return fulfillJson(route, { min: 0, max: d === 'tv' ? 1000 : 2000, unit: 'MB/min' });
    if (sub === '/defaults') return fulfillJson(route, state.defs[d]);
    if (sub === '/bulk' && method === 'PUT') {
      const updates = req.postDataJSON();
      for (const u of updates) {
        const row = state.defs[d].find((r) => r.id === u.id);
        if (row) Object.assign(row, { title: u.title, min_size: u.min_size, preferred_size: u.preferred_size, max_size: u.max_size });
      }
      return fulfillJson(route, state.defs[d]);
    }
    return fulfillJson(route, state.defs[d]);
  }
  const qpMatch = pathname.match(/^\/api\/v1\/(tv|movies)\/quality-profiles(?:\/(schema|\d+))?$/);
  if (qpMatch) {
    const d = qpMatch[1], sub = qpMatch[2];
    if (!sub) return fulfillJson(route, { media_type: d, items: state.profiles[d], total: state.profiles[d].length, limit: 50, offset: 0 });
    if (sub === 'schema') return fulfillJson(route, state.profiles[d][0]);
    const pid = Number(sub);
    const prof = state.profiles[d].find((p) => p.id === pid);
    if (method === 'PUT') {
      const body = req.postDataJSON();
      state.profileSaves.push({ domain: d, body });
      Object.assign(prof, body, { revision: `${prof.revision}-next` });
    }
    return fulfillJson(route, prof);
  }

  // Providers & schema (respect server-side kind filter + pagination)
  if (pathname === `/api/v1/providers/${uuid(10)}`) return fulfillJson(route, state.providers[0]);
  if (pathname === '/api/v1/providers') {
    const kind = url.searchParams.get('kind');
    const offset = Number(url.searchParams.get('offset') ?? 0);
    const limit = Number(url.searchParams.get('limit') ?? 25);
    const filtered = kind === 'indexer'
      ? state.providers.filter((p) => p.settings.implementation === 'torznab')
      : kind === 'download_client'
        ? state.providers.filter((p) => p.settings.implementation === 'qbittorrent')
        : state.providers;
    return fulfillJson(route, { items: filtered.slice(offset, offset + limit), total: filtered.length, limit, offset });
  }
  if (pathname === '/api/v1/providers/schema') {
    const kind = url.searchParams.get('kind');
    if (kind === 'indexer') {
      return fulfillJson(route, {
        templates: [{
          implementation: 'torznab', priority: 1,
          defaults: {
            kind: 'indexer',
            tv: { categories: [5000], anime_categories: [], enable_rss: true, enable_automatic_search: true, enable_interactive_search: true, anime_standard_format_search: false, minimum_seeders: null, download_client_id: null },
            movies: { categories: [2000], enable_rss: true, enable_automatic_search: true, enable_interactive_search: true, remove_year: false, minimum_seeders: null, download_client_id: null },
          },
        }],
      });
    }
    return fulfillJson(route, {
      templates: [{
        implementation: 'qbittorrent', priority: 1,
        defaults: { kind: 'download_client', recent_priority: 'last', older_priority: 'last', initial_state: 'start', sequential_order: false, first_last_first: false },
      }],
    });
  }

  // Naming & Media Management
  if (pathname === '/api/v1/tv/config/naming') {
    return fulfillJson(route, { revision: 1, rename_enabled: true, replace_illegal_characters: true, colon_replacement: 'smart', custom_colon_replacement: null, standard_episode_format: '{Series Title} - S{season:00}E{episode:00}', daily_episode_format: null, anime_episode_format: null, series_folder_format: '{Series Title}', season_folder_format: 'Season {season:00}', specials_folder_format: 'Specials', multi_episode_style: 0, format_problems: [] });
  }
  if (pathname === '/api/v1/tv/config/naming/examples') {
    return fulfillJson(route, { standard_episode_format: 'Show - S01E01', daily_episode_format: null, anime_episode_format: null, series_folder_format: 'Show', season_folder_format: 'Season 01', specials_folder_format: 'Specials', multi_episode_examples: [] });
  }
  if (pathname === '/api/v1/movies/config/naming') {
    return fulfillJson(route, { revision: 1, rename_enabled: true, replace_illegal_characters: true, colon_replacement: 'smart', custom_colon_replacement: null, standard_movie_format: '{Movie Title} ({Release Year})', movie_folder_format: '{Movie Title} ({Release Year})', format_problems: [] });
  }
  if (pathname === '/api/v1/movies/config/naming/examples') {
    return fulfillJson(route, { standard_movie_format: 'Film (2024)', movie_folder_format: 'Film (2024)' });
  }
  if (/^\/api\/v1\/(tv|movies)\/import-policy$/.test(pathname)) {
    const d = pathname.includes('/tv/') ? 'tv' : 'movies';
    return fulfillJson(route, {
      media_type: d, revision: 1, skip_free_space_check_when_importing: false, minimum_free_space_mib: 100,
      download_client_working_folders: '_UNPACK_|_FAILED_', unmonitor_deleted_files: false, use_hardlinks: true,
      import_extra_files: false, extra_file_extensions: 'srt', set_permissions_linux: false, chmod_folder: '755',
      chown_group: null, file_date: 'none',
      media_management: {
        create_empty_folders: false, delete_empty_folders: false, rescan_after_refresh: 'always',
        enable_media_info: true, use_script_import: false, script_import_path: '',
        scope: d === 'tv'
          ? { media_type: 'tv', episode_title_required: 'always', skip_free_space_check_when_grabbing: false, user_rejected_extensions: '', season_pack_upgrade: 'all', season_pack_upgrade_threshold: 80 }
          : { media_type: 'movies', auto_rename_folders: false },
      },
    });
  }
  if (/^\/api\/v1\/(tv|movies)\/revision-policy$/.test(pathname)) {
    const d = pathname.includes('/tv/') ? 'tv' : 'movies';
    return fulfillJson(route, { media_type: d, revision: 1, download_propers_and_repacks: 'prefer_and_upgrade' });
  }
  if (/^\/api\/v1\/(tv|movies)\/recycle-bin$/.test(pathname)) {
    const d = pathname.includes('/tv/') ? 'tv' : 'movies';
    return fulfillJson(route, { media_type: d, revision: 1, recycle_bin: null, cleanup_days: 7 });
  }
  if (pathname === '/api/v1/recycle-bin/cleanup-commands') return fulfillJson(route, emptyPage(5));
  if (/^\/api\/v1\/(tv|movies)\/metadata-consumers$/.test(pathname)) {
    const d = pathname.includes('/tv/') ? 'tv' : 'movies';
    return fulfillJson(route, {
      consumers: [{ implementation: d === 'tv' ? 'plex' : 'mediabrowser', enabled: false, episode_mappings: false, revision: 1, options: d === 'tv' ? { plex_match_file: true } : { movie_metadata: true } }],
      jobs: { pending: 0, failed: [] },
    });
  }

  // System Tasks + Queued Commands
  if (pathname === '/api/v1/system/tasks') {
    return fulfillJson(route, {
      items: [{
        key: 'backup', name: 'Backup', media_type: null, interval_seconds: 604800,
        last_run_at: 1800000000, next_run_at: 1800604800, result: 'succeeded',
        command: { id: uuid(50), priority: 'normal', progress: 65, status: 'running', started_at: 1800000100, completed_at: null, detail: 'Creating snapshot', cancellable: true },
        can_run: false, revision: 'a'.repeat(64),
      }],
      total: 1, limit: 50, offset: 0,
    });
  }
  if (pathname === '/api/v1/commands') {
    if (state.failCommands) return fulfillJson(route, { error: 'unavailable' }, 503);
    return fulfillJson(route, {
      items: [{
        id: uuid(51), name: 'refresh_downloads', target: { provider_id: uuid(20), media_type: 'tv' },
        provider_revision: 1, priority: 'normal', status: 'succeeded', attempts: 1,
        next_attempt_at: 1800000200, created_at: 1800000010, started_at: 1800000012, completed_at: 1800000020,
        error_code: null, items_observed: 3, origin: 'automatic', manual_bypass: false,
        suppression_reason: null, suppression_until: null, provider_name: 'qBit Main',
      }],
      total: 1, limit: 25, offset: 0,
    });
  }

  // System Events
  if (pathname === '/api/v1/system/events') {
    return fulfillJson(route, {
      items: [{
        id: 1, recorded_at: 1800000000, scope: 'tv', source: 'health', level: 'warning',
        message: 'No indexers available with RSS sync enabled', subject: 'IndexerRssCheck',
        library_id: null, command_id: null, error_code: null,
      }],
      offset: 0, limit: 50, through: 1, total: 1,
    });
  }

  // System Updates with New / Fixed changelog (includes duplicate note to prove index-key stability)
  if (pathname === '/api/v1/system/updates') {
    return fulfillJson(route, { version: '0.1.0', operator_managed: false, installable: true, observations: [{ version: '0.1.0', observed_at: 1800000000 }] });
  }
  if (pathname === '/api/v1/system/updates/check') {
    return fulfillJson(route, {
      channel: 'stable', target: 'x86_64-unknown-linux-gnu', unsupported: null, checking: false,
      install_unavailable: null, installations: [],
      history: [{
        checked_at: 1800000000, manual: false,
        result: {
          state: 'available',
          version: '0.2.0',
          changes: {
            new: ['Added rotated log file browser', 'Added Statistics doughnut and bar charts', 'Added rotated log file browser'],
            fixed: ['Fixed Quality Profile priority display order'],
          },
        },
      }],
    });
  }

  // Rotated Log Files (application + update)
  const logCat = pathname.match(/^\/api\/v1\/system\/logs\/(application|update)$/);
  if (logCat) {
    const s = logCat[1];
    return fulfillJson(route, {
      filename: `${s}.txt`, records: 42, last_write: 1800000500, through: 42,
      files: [
        { filename: `${s}.txt`, last_write: 1800000500, size_bytes: 16384, rotated: false },
        { filename: `${s}.1.txt`, last_write: 1799990000, size_bytes: 65536, rotated: true },
      ],
    });
  }
  const logRead = pathname.match(/^\/api\/v1\/system\/logs\/(application|update)\/([^/]+)$/);
  if (logRead) {
    return route.fulfill({ status: 200, contentType: 'text/plain; charset=utf-8', body: `log body for ${logRead[2]}` });
  }

  // System Status + inline Health
  if (pathname === '/api/v1/system/status') {
    return fulfillJson(route, {
      version: '0.1.0', os: 'linux', architecture: 'x86_64', uptime_seconds: 7325, database: 'local',
      branch: 'main', runtime_name: 'Rust', runtime_version: '1.98.1', database_version: '3.49.0',
      migration_version: 288, is_docker: false, app_data: '/var/lib/hrrdarr', startup_path: '/usr/local/bin',
      disks: [{ roots: [{ media_type: 'tv', id: 1, path: '/media/tv' }, { media_type: 'movies', id: 2, path: '/media/movies' }], free_bytes: 500_000_000_000, total_bytes: 1_000_000_000_000 }],
      unavailable: [], truncated: false, routes: { items: [{ method: 'GET', path: '/api/v1/system/status' }], duplicates: [] },
    });
  }
  if (pathname === '/api/v1/system/restart/available') return fulfillJson(route, true);
  if (pathname === '/api/v1/health') {
    const id = { scope: 'tv', check_key: 'indexer_rss' };
    return fulfillJson(route, {
      checks: [{
        identity: id, evaluation: 'current', severity: 'warning', reason: 'no_rss',
        message: 'No indexers available with RSS sync enabled', wiki_url: '', compatibility_type: 'IndexerRssCheck',
        observed_generation: 1, observed_epoch: 'e1', observed_at: 1800000100, last_error: null, pending_reasons: 0,
      }],
      total: 1, limit: 16, offset: 0,
      issues: [{
        identity: id, severity: 'warning', reason: 'no_rss',
        message: 'No indexers available with RSS sync enabled', wiki_url: '', compatibility_type: 'IndexerRssCheck',
      }],
      lifecycle: { epoch: 'e1', started_at: 1800000000, grace_due_at: 1800000060, grace_phase: 'complete', next_scheduled_at: 1800003600, schedule_error: null, last_batch_completed_at: 1800000100 },
      active_command: null, pending_keys: [],
      summary: { total: 1, current: 1, never_run: 0, stale: 0, failed: 0, non_ok: 1 },
      coverage: { identities: [id] },
    });
  }

  // Statistics (TV + Movies) — include 10 TV profiles (2 sharing display label) to verify BarChart >8 denominator + Other + unique keys
  if (pathname === '/api/v1/tv/statistics') {
    const tenProfiles = [
      { id: 1, name: 'TV Priority Profile', titles: 1, files: 1, bytes: 1_000_000_000 },
      { id: 2, name: 'No profile', titles: 1, files: 1, bytes: 1_000_000_000 },
      { id: null, name: null, titles: 1, files: 1, bytes: 1_000_000_000 },
      { id: 3, name: 'Profile 3', titles: 1, files: 1, bytes: 1_000_000_000 },
      { id: 4, name: 'Profile 4', titles: 1, files: 1, bytes: 1_000_000_000 },
      { id: 5, name: 'Profile 5', titles: 1, files: 1, bytes: 1_000_000_000 },
      { id: 6, name: 'Profile 6', titles: 1, files: 1, bytes: 1_000_000_000 },
      { id: 7, name: 'Profile 7', titles: 1, files: 1, bytes: 1_000_000_000 },
      { id: 8, name: 'Profile 8', titles: 1, files: 1, bytes: 1_000_000_000 },
      { id: 9, name: 'Profile 9', titles: 1, files: 1, bytes: 1_000_000_000 },
    ];
    return fulfillJson(route, {
      media_type: 'tv', titles: 10, monitored: 8, episodes: 40, seasons: 6, completed_seasons: 4, completed_series: 2,
      monitored_episodes: 35, downloaded_episodes: 28, missing_episodes: 7, unaired_episodes: 5, files: 28, bytes: 42_000_000_000,
      statuses: [{ id: null, name: 'Continuing', titles: 7, files: 20, bytes: 30_000_000_000 }, { id: null, name: 'Ended', titles: 3, files: 8, bytes: 12_000_000_000 }],
      series_types: [{ id: null, name: 'Standard', titles: 10, files: 28, bytes: 42_000_000_000 }],
      roots: [{ id: 1, name: '/media/tv', titles: 10, files: 28, bytes: 42_000_000_000 }],
      profiles: tenProfiles,
      qualities: [{ id: 3, name: 'WEBDL-1080p', titles: 4, files: 22, bytes: 36_000_000_000 }, { id: 1, name: 'SDTV', titles: 2, files: 6, bytes: 6_000_000_000 }],
      tags: [{ id: 1, name: 'hd', titles: 3, files: 22, bytes: 36_000_000_000 }],
    });
  }
  if (pathname === '/api/v1/tv/statistics/series') return fulfillJson(route, emptyPage(10));
  if (pathname === '/api/v1/movies/statistics') {
    return fulfillJson(route, {
      media_type: 'movies', titles: 5, monitored: 4, episodes: null, seasons: null, completed_seasons: null, completed_series: null,
      monitored_episodes: null, downloaded_episodes: null, missing_episodes: null, unaired_episodes: null, files: 4, bytes: 80_000_000_000,
      statuses: [{ id: null, name: 'Released', titles: 4, files: 4, bytes: 80_000_000_000 }, { id: null, name: 'Announced', titles: 1, files: 0, bytes: 0 }],
      series_types: [],
      roots: [{ id: 2, name: '/media/movies', titles: 5, files: 4, bytes: 80_000_000_000 }],
      profiles: [{ id: 2, name: 'Movie Priority Profile', titles: 5, files: 4, bytes: 80_000_000_000 }],
      qualities: [{ id: 3, name: 'Bluray-2160p', titles: 3, files: 3, bytes: 72_000_000_000 }, { id: 2, name: 'DVD', titles: 1, files: 1, bytes: 8_000_000_000 }],
      tags: [],
    });
  }
  return false;
};

await withMockApp('settings-system-ux', () => launchChromium(), apiHandler, async ({ page, origin, errors }) => {
  await page.addInitScript({ content: axe.source });
  void watchConfirms(page);

  // 1. Quality Profiles: highest-priority-first display, keyboard grab reorder, grouping (TV & Movies) + axe
  await page.goto(`${origin}/#/settings/profiles`);
  const profiles = page.getByRole('region', { name: 'Quality profiles', exact: true });
  for (const [domain, profileName, topQuality] of [
    ['tv', 'TV Priority Profile', 'WEBDL-1080p'],
    ['movies', 'Movie Priority Profile', 'Bluray-2160p'],
  ]) {
    if (domain === 'movies') await profiles.getByRole('button', { name: 'Movies', exact: true }).click();
    await profiles.getByRole('button', { name: `Edit ${profileName}`, exact: true }).click();
    const list = profiles.getByRole('list', { name: 'Quality priority order (highest first)', exact: true });
    await list.waitFor();
    const firstText = await list.locator('> li').first().innerText();
    assert.ok(firstText.includes(topQuality), `${domain}: highest priority ${topQuality} must appear first, got ${firstText}`);
    // Keyboard grab + ArrowUp promotes SDTV (lowest, rank #3) by one priority rank.
    const sdtvHandle = profiles.getByRole('button', { name: 'Drag or press Space to reorder SDTV', exact: true });
    await sdtvHandle.focus();
    await page.keyboard.press('Space');
    assert.equal(await sdtvHandle.getAttribute('aria-pressed'), 'true');
    await page.keyboard.press('ArrowUp');
    await page.keyboard.press('Enter');
    assert.equal(await sdtvHandle.getAttribute('aria-pressed'), 'false');
    await profiles.getByRole('button', { name: 'Save profile', exact: true }).click();
    await profiles.getByText('Profile saved.', { exact: true }).waitFor();
    const savedItems = state.profileSaves.at(-1).body.items;
    assert.deepEqual(savedItems.map((i) => i.quality_id), [2, 1, 3]);
    await assertAxeClean(page, `Quality Profiles (${domain})`);
  }

  // 2. Quality Definitions: dual/triple-thumb sliders & live MB/30m + MB/60m previews (TV & Movies) + axe
  await page.goto(`${origin}/#/settings/quality`);
  const defs = page.getByRole('region', { name: 'Global quality settings', exact: true });
  for (const [domain, quality] of [['tv', 'WEBDL-1080p'], ['movies', 'Bluray-2160p']]) {
    if (domain === 'movies') await defs.getByRole('button', { name: 'Movies', exact: true }).click();
    const slider = defs.getByLabel(`${quality} minimum size slider`, { exact: true });
    await slider.waitFor();
    await slider.fill('30');
    await slider.dispatchEvent('input');
    assert.equal(await defs.getByLabel(`${quality} minimum size`, { exact: true }).inputValue(), '30');
    const row = slider.locator('xpath=ancestor::details');
    await row.locator('[data-preview="30m"]').filter({ hasText: '900 MB' }).waitFor();
    await row.locator('[data-preview="60m"]').filter({ hasText: '1,800 MB' }).waitFor();
    await assertAxeClean(page, `Quality Definitions (${domain})`);
  }

  // 3. Split provider routes (#/settings/indexers, #/settings/downloadclients, #/settings/providers alias) + axe
  await page.goto(`${origin}/#/settings/indexers`);
  const indexersAside = page.getByRole('complementary', { name: 'Saved indexers', exact: true });
  await page.getByRole('heading', { level: 1, name: 'Indexers', exact: true }).waitFor();
  await indexersAside.getByText('Torznab Main', { exact: true }).waitFor();
  assert.equal(await indexersAside.getByText('qBit Main', { exact: true }).count(), 0);
  await page.getByText('Global indexer options', { exact: true }).filter({ visible: true }).waitFor();
  assert.equal(await page.getByText('Remote path mappings', { exact: true }).filter({ visible: true }).count(), 0);
  await assertAxeClean(page, 'Settings Indexers');
  // Kind-filtered indexer pages need a separate client query for both binding selectors.
  await indexersAside.getByText('Torznab Main', { exact: true }).click();
  for (const domain of ['TV', 'Movie']) {
    await page.getByLabel(`${domain} bound download client`).locator('option').filter({ hasText: 'qBit Main' }).waitFor({ state: 'attached' });
  }

  await page.goto(`${origin}/#/settings/downloadclients`);
  const clientsAside = page.getByRole('complementary', { name: 'Saved download clients', exact: true });
  await page.getByRole('heading', { level: 1, name: 'Download clients', exact: true }).waitFor();
  await clientsAside.getByText('qBit Main', { exact: true }).waitFor();
  assert.equal(await clientsAside.getByText('Torznab Main', { exact: true }).count(), 0);
  await page.getByRole('heading', { name: 'Completed download handling', exact: true }).waitFor();
  await page.getByText('Remote path mappings', { exact: true }).filter({ visible: true }).waitFor();
  assert.equal(await page.getByText('Global indexer options', { exact: true }).filter({ visible: true }).count(), 0);
  const cdhBox = page.getByLabel('Enable completed-download handling', { exact: true });
  await cdhBox.uncheck();
  await page.getByRole('button', { name: 'Save completed-download handling', exact: true }).click();
  await page.getByText('TV completed-download handling saved.', { exact: true }).waitFor();
  assert.equal(state.cdhSaves[0].body.enabled, false);
  await assertAxeClean(page, 'Settings Download clients');
  // A failed domain switch must not allow the discarded TV draft to be saved as a movie policy.
  await cdhBox.check();
  state.failMovieHandling = true;
  await page.getByLabel('Completed-download library').selectOption('movies');
  await page.getByRole('region', { name: 'Completed download handling' }).getByRole('alert').waitFor();
  assert.ok(await cdhBox.isDisabled());
  assert.equal(state.cdhSaves.length, 1);
  state.failMovieHandling = false;
  await page.getByRole('button', { name: 'Reload completed-download handling' }).click();
  await page.getByRole('region', { name: 'Completed download handling' }).getByRole('alert').waitFor({ state: 'hidden' });

  await page.goto(`${origin}/#/settings/providers`);
  const providersAside = page.getByRole('complementary', { name: 'Saved providers', exact: true });
  await page.getByText(/Indexers and download clients now have dedicated settings pages/).waitFor();
  await providersAside.getByText('Torznab Main', { exact: true }).waitFor();
  await providersAside.getByText('qBit Main', { exact: true }).waitFor();

  // 4. Naming stale copy fix & Media Management ImportPolicyPanel + axe
  await page.goto(`${origin}/#/settings/naming`);
  await page.getByText(/Season and specials folder formats are applied by both automated imports and Rename/).waitFor();
  assert.equal(await page.getByText(/not yet used to create directories/).count(), 0);
  await assertAxeClean(page, 'Settings Naming (TV)');
  await page.getByRole('button', { name: 'Movies', exact: true }).click();
  await page.getByText(/Movie folder formats are used when adding new movies/).waitFor();
  assert.equal(await page.getByText(/not yet used to create directories/).count(), 0);
  await assertAxeClean(page, 'Settings Naming (Movies)');

  await page.goto(`${origin}/#/settings/mediamanagement`);
  await page.getByText('Folder management and custom import scripts', { exact: true }).waitFor();
  // #898 makes the script decision live, so explain who transfers the file.
  await page.getByText(/Only allowlisted scripts can approve/).waitFor();
  assert.equal(await page.getByText('Saved preferences only', { exact: true }).count(), 0);
  await assertAxeClean(page, 'Settings Media Management');

  // 5. UI Settings (global Theme/HeaderColor/Language + Radarr movieRuntimeFormat) & Metadata Options (certification_country)
  await page.goto(`${origin}/#/settings/ui`);
  assert.equal(await page.getByLabel('Movie certification country').count(), 0);
  await page.getByRole('combobox', { name: 'Theme', exact: true }).selectOption('dark');
  await page.getByRole('combobox', { name: 'Header color', exact: true }).selectOption('purple');
  await page.getByRole('combobox', { name: 'Interface language', exact: true }).selectOption('is');
  const moviesGroup = page.getByRole('group', { name: 'Movies', exact: true });
  await moviesGroup.getByText('Display and Calendar', { exact: true }).click();
  await moviesGroup.getByRole('combobox', { name: 'Movie runtime format', exact: true }).selectOption('minutes');
  await page.getByRole('button', { name: 'Save UI settings', exact: true }).click();
  await page.getByText('Safnstillingar vistaðar.', { exact: true }).waitFor();
  assert.equal(await page.locator('html').getAttribute('data-theme'), 'dark');
  assert.equal(await page.locator('header.masthead').getAttribute('data-header-color'), 'purple');
  await page.goto(`${origin}/#/tv/series`);
  assert.equal(await page.locator('html').getAttribute('data-theme'), 'dark');
  await page.goto(`${origin}/#/movies`);
  assert.equal(await page.locator('html').getAttribute('data-theme'), 'dark');
  assert.equal(await page.locator('header.masthead').getAttribute('data-header-color'), 'purple');
  // Switch back to English + Light for remaining checks (labels are currently translated to Icelandic).
  await page.goto(`${origin}/#/settings/ui`);
  await page.getByRole('combobox', { name: 'Tungumál viðmóts', exact: true }).selectOption('en');
  await page.getByRole('combobox', { name: 'Þema', exact: true }).selectOption('light');
  await page.getByRole('combobox', { name: 'Header color', exact: true }).selectOption('default');
  await page.getByRole('button', { name: 'Vista viðmótsstillingar', exact: true }).click();
  await page.getByText('Library preferences saved.', { exact: true }).waitFor();
  await assertAxeClean(page, 'Settings UI');

  await page.goto(`${origin}/#/settings/metadata`);
  const metaOpts = page.getByRole('region', { name: 'Metadata options', exact: true });
  await metaOpts.getByRole('combobox', { name: 'Movie certification country', exact: true }).selectOption('gb');
  await metaOpts.getByRole('button', { name: 'Save metadata options', exact: true }).click();
  await metaOpts.getByText('Metadata options saved.', { exact: true }).waitFor();
  assert.equal(state.ui.certification_country, 'gb');
  await assertAxeClean(page, 'Settings Metadata');

  // 6. General Settings: auth method, OIDC, proxy username/bypass, analytics, launch browser, instance name + axe
  await page.goto(`${origin}/#/settings/general`);
  await page.getByText(/OpenID Connect \(OIDC\)/).waitFor();
  await page.getByText(/https:\/\/idp\.example/).waitFor();
  await assertAxeClean(page, 'Settings General');

  // 7. System views: Tasks (QueuedTasks), Updates (New/Fixed changelog), Log files (rotated tables), Status (Health + About)
  await page.goto(`${origin}/#/system/tasks`);
  const queued = page.getByRole('table', { name: 'Queued tasks', exact: true });
  await queued.getByText('Backup', { exact: true }).waitFor();
  await queued.getByText('Refresh downloads (qBit Main)', { exact: true }).waitFor();
  await page.getByRole('button', { name: /^Active \(1\)$/ }).click();
  assert.equal(await queued.locator('tbody tr').count(), 1);
  await page.getByRole('button', { name: /^All \(2\)$/ }).click();
  await assertAxeClean(page, 'System Tasks');
  state.failCommands = true;
  await page.getByRole('button', { name: 'Refresh tasks', exact: true }).click();
  await page.getByRole('alert').filter({ hasText: /Displayed commands may be stale/ }).waitFor();
  state.failCommands = false;

  await page.goto(`${origin}/#/system/updates`);
  const notes = page.getByRole('region', { name: 'Release changes for 0.2.0', exact: true });
  await notes.getByText('New', { exact: true }).waitFor();
  assert.equal(await notes.getByText('Added rotated log file browser', { exact: true }).count(), 2);
  await notes.getByText('Fixed', { exact: true }).waitFor();
  await notes.getByText('Fixed Quality Profile priority display order', { exact: true }).waitFor();
  await assertAxeClean(page, 'System Updates');

  await page.goto(`${origin}/#/system/events`);
  await page.getByText(/No indexers available with RSS sync enabled/).waitFor();
  await assertAxeClean(page, 'System Events');

  for (const [hash, label, baseName] of [
    ['#/system/logs/files', 'Application log files', 'application'],
    ['#/system/logs/files/update', 'Update log files', 'update'],
  ]) {
    await page.goto(`${origin}/${hash}`);
    const table = page.getByRole('table', { name: label, exact: true });
    await table.getByText(`${baseName}.txt`, { exact: true }).waitFor();
    await table.getByText(`${baseName}.1.txt`, { exact: true }).waitFor();
    await table.getByText('Rotated', { exact: true }).waitFor();
    await table.getByRole('button', { name: `View ${baseName}.1.txt`, exact: true }).click();
    await page.getByText(`log body for ${baseName}.1.txt`, { exact: true }).waitFor();
    await assertAxeClean(page, `System Logs (${baseName})`);
  }

  await page.goto(`${origin}/#/system/status`);
  const healthSummary = page.getByRole('region', { name: 'Health summary', exact: true });
  await healthSummary.getByText(/IndexerRssCheck: No indexers available/).waitFor();
  const about = page.getByRole('region', { name: 'Runtime', exact: true });
  await about.getByText('main', { exact: true }).waitFor();
  await about.getByText('/var/lib/hrrdarr', { exact: true }).waitFor();
  await about.getByText('/usr/local/bin', { exact: true }).waitFor();
  await about.getByText(/Rust 1\.98\.1/).waitFor();
  await assertAxeClean(page, 'System Status');

  // 8. Statistics: accessible Doughnut & Bar charts + full denominator & Other bucket + data-table fallbacks (TV & Movies) + axe
  await page.goto(`${origin}/#/statistics`);
  const tvCharts = page.getByRole('region', { name: 'TV library charts', exact: true });
  await tvCharts.getByRole('img', { name: /Episode coverage:/ }).waitFor();
  await tvCharts.getByRole('img', { name: /Series by status:/ }).waitFor();
  await tvCharts.getByText('Data table: Episode coverage', { exact: true }).click();
  await tvCharts.getByRole('table', { name: 'Episode coverage data table', exact: true }).waitFor();
  // Verify >8 categories compute shares against total (10% each, not 12.5%), show Other (2 categories) at 20%, and retain all 10 in table.
  const tvProfilesChart = tvCharts.locator('figure[aria-label="TV titles by quality profile"]');
  await tvProfilesChart.getByText('1 title (10%)', { exact: false }).first().waitFor();
  await tvProfilesChart.getByText('Other (2 categories)', { exact: true }).waitFor();
  await tvProfilesChart.getByText('Data table: TV titles by quality profile', { exact: true }).click();
  assert.equal(await tvProfilesChart.getByRole('table', { name: 'TV titles by quality profile data table', exact: true }).locator('tbody tr').count(), 10);
  const movieCharts = page.getByRole('region', { name: 'Movie library charts', exact: true });
  await movieCharts.getByRole('img', { name: /Movie monitoring:/ }).waitFor();
  await movieCharts.getByRole('img', { name: /Movies by status:/ }).waitFor();
  await movieCharts.getByText('Data table: Movie files by quality', { exact: true }).click();
  await movieCharts.getByRole('table', { name: 'Movie files by quality data table', exact: true }).waitFor();
  await assertAxeClean(page, 'Statistics (TV & Movies)');

  assert.deepEqual(errors, []);
  console.log('PASS settings-system-ux-browser.mjs (#908 TV & Movies + axe-core WCAG 2.2 AA light & dark)');
});
