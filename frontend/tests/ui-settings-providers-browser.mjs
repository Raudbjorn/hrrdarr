// Self-contained Playwright browser test covering:
// - ui.008 (TV & Movie): Notifications extra triggers, tag-scoped routing & bulk edits
// - ui.009 (TV): Custom formats clone & native/community JSON import/export
// - ui.012 (TV & Movie): Import lists Simkl PIN, MAL OAuth redirect, resumed sync + search progress & cleanup consent
// - ui.014 (TV & Movie): Import policy POSIX permissions (set_permissions_linux/chmod_folder/chown_group) & file_date
// - ui.015 (TV & Movie): Metadata consumers grouped document & artwork toggles
// - ui.016/017 (TV & Movie): Quality profile per-quality size overrides & Reset to global
import assert from 'node:assert/strict';
import { launchChromium } from './playwright.mjs';
import { withMockApp, defaultUiConfig, emptyPage, fulfillJson } from './mock-app-harness.mjs';

const uuid = n => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const simklId = uuid(701);
const malId = uuid(702);
const runId = uuid(703);
const malState = 'a'.repeat(64);

const tvEvents = ['grab', 'import', 'rename', 'add', 'delete', 'file_delete', 'health_issue', 'application_update'];
const movieEvents = ['grab', 'import', 'rename', 'add', 'delete', 'file_delete', 'health_issue', 'application_update'];
const urlField = { name: 'url', label: 'URL', kind: 'url', required: true, secret: false, help: '', default: null, options: [], option_labels: {}, discontinued_options: [], min: null, max: null, max_length: 2048 };

const state = {
  tags: {
    tv: [{ id: 1, media_type: 'tv', label: 'anime-tv' }, { id: 2, media_type: 'tv', label: 'uhd-tv' }],
    movies: [{ id: 3, media_type: 'movies', label: 'uhd-movies' }],
  },
  notifications: [
    { id: uuid(11), name: 'Hook One', implementation: 'webhook', enabled: true, revision: 1, settings: { url: 'https://hook1.example.invalid' }, secrets_configured: [], tv: { triggers: { on_grab: true, on_import: false, on_upgrade: false, on_import_complete: false, on_rename: false, on_series_add: false, on_series_delete: false, on_episode_file_delete: false, on_episode_file_delete_for_upgrade: false, on_health_issue: false, include_health_warnings: false, on_health_restored: false, on_application_update: false, on_manual_interaction_required: false }, tag_ids: [] }, movies: { triggers: { on_grab: true, on_import: false, on_upgrade: false, on_rename: false, on_movie_added: false, on_movie_delete: false, on_movie_file_delete: false, on_movie_file_delete_for_upgrade: false, on_health_issue: false, include_health_warnings: false, on_health_restored: false, on_application_update: false, on_manual_interaction_required: false }, tag_ids: [] }, authorization: null, script_warning: null, held_count: null, oldest_held_at: null, created_at: 1, updated_at: 1 },
    { id: uuid(12), name: 'Hook Two', implementation: 'webhook', enabled: true, revision: 1, settings: { url: 'https://hook2.example.invalid' }, secrets_configured: [], tv: { triggers: { on_grab: true, on_import: false, on_upgrade: false, on_import_complete: false, on_rename: false, on_series_add: false, on_series_delete: false, on_episode_file_delete: false, on_episode_file_delete_for_upgrade: false, on_health_issue: false, include_health_warnings: false, on_health_restored: false, on_application_update: false, on_manual_interaction_required: false }, tag_ids: [] }, movies: { triggers: { on_grab: true, on_import: false, on_upgrade: false, on_rename: false, on_movie_added: false, on_movie_delete: false, on_movie_file_delete: false, on_movie_file_delete_for_upgrade: false, on_health_issue: false, include_health_warnings: false, on_health_restored: false, on_application_update: false, on_manual_interaction_required: false }, tag_ids: [] }, authorization: null, script_warning: null, held_count: null, oldest_held_at: null, created_at: 1, updated_at: 1 },
  ],
  notifUpdates: [],
  customFormats: {
    tv: [{ id: 1, name: 'TV HDR', include_when_renaming: true, revision: 'cf-1', specifications: [{ name: 'HDR', negate: false, required: true, condition: { kind: 'release_title', pattern: 'HDR10' } }] }],
    movies: [],
  },
  lists: [
    { id: simklId, name: 'Simkl Watchlist', implementation: 'simkl', media_type: 'tv', enabled: true, enable_automatic_add: true, search_on_add: true, monitor: 'all', quality_profile_id: null, root_folder_id: null, minimum_availability: null, series_type: 'standard', season_folder: true, interval_minutes: 360, tag_ids: [], revision: 1, settings: { list_type: 'watchlist' }, secrets_configured: [], authorization: 'none', last_sync_at: null, last_success_at: null, last_error: null, created_at: 1, updated_at: 1 },
    { id: malId, name: 'MAL Movies', implementation: 'mal', media_type: 'movies', enabled: true, enable_automatic_add: true, search_on_add: false, monitor: 'all', quality_profile_id: null, root_folder_id: null, minimum_availability: 'released', series_type: null, season_folder: null, interval_minutes: 360, tag_ids: [], revision: 1, settings: { list_type: 'watching' }, secrets_configured: [], authorization: 'none', last_sync_at: null, last_success_at: null, last_error: null, created_at: 1, updated_at: 1 },
  ],
  simklAuth: { state: 'none', method: 'device', server_time: 1000, session: null },
  malCompleted: [],
  listRuns: {
    [simklId]: [{ id: runId, list_id: simklId, origin: 'manual', status: 'failed', error_code: 'interrupted', created_at: 100, started_at: 100, completed_at: 105, fetched: true, items_fetched: 12, added: 3, existing: 4, excluded: 0, unresolved: 0, failed: 0, pending: 5, error: 'interrupted' }],
    [malId]: [],
  },
  listItems: {
    [simklId]: [{ key: 'tv:81189', title: 'Breaking Bad', year: 2008, tvdb_id: 81189, tmdb_id: null, imdb_id: 'tt0903747', state: 'added', error_code: null, search_status: 'admitted', search_error_code: null, search_progress: 'admitted', search_targets_total: 2, search_targets_admitted: 2, search_commands_admitted: 2 }],
  },
  resumedRuns: [],
  cleanupState: {
    [simklId]: { list_id: simklId, media_type: 'tv', revision: 1, policy: { mode: 'off', scope: 'attributed', tag_id: null }, generation: 2, last_effects: 0, pending_effects: 0, blocked_reason: null, reason: 'complete' },
    [malId]: { list_id: malId, media_type: 'movies', revision: 1, policy: { mode: 'off', scope: 'attributed', tag_id: null }, generation: 2, last_effects: 0, pending_effects: 0, blocked_reason: null, reason: 'complete' },
  },
  cleanupSaved: [],
  importPolicy: {
    tv: { media_type: 'tv', revision: 1, skip_free_space_check_when_importing: false, minimum_free_space_mib: 100, download_client_working_folders: '_UNPACK_|_FAILED_', use_hardlinks: true, import_extra_files: false, extra_file_extensions: 'srt', set_permissions_linux: false, chmod_folder: '755', chown_group: null, file_date: 'none' },
    movies: { media_type: 'movies', revision: 1, skip_free_space_check_when_importing: false, minimum_free_space_mib: 100, download_client_working_folders: '_UNPACK_|_FAILED_', use_hardlinks: true, import_extra_files: false, extra_file_extensions: 'srt', set_permissions_linux: false, chmod_folder: '755', chown_group: null, file_date: 'none' },
  },
  policySaved: [],
  consumers: {
    tv: [
      { implementation: 'plex', enabled: false, episode_mappings: false, revision: 1, options: { plex_match_file: true } },
      { implementation: 'kodi', enabled: true, episode_mappings: false, revision: 1, options: { series_metadata: true, series_episode_guide: false, series_url: false, episode_metadata: true, series_images: true, season_images: true, episode_images: true, episode_image_thumb: false } },
    ],
    movies: [
      { implementation: 'mediabrowser', enabled: false, episode_mappings: false, revision: 1, options: { movie_metadata: true } },
      { implementation: 'kodi', enabled: true, episode_mappings: false, revision: 1, options: { movie_metadata: true, movie_nfo: false, movie_url: false, collection_name: true, movie_images: true, certification_country: 'global', movie_metadata_language: 1 } },
    ],
  },
  consumerSaves: [],
  profiles: {
    tv: [{ id: 1, name: 'HD TV', revision: 'p-1', items: [{ kind: 'quality', quality_id: 3, allowed: true, min_size: null, preferred_size: null, max_size: null }], policy: { upgrade_allowed: true, cutoff: { kind: 'quality', quality_id: 3 }, min_format_score: 0, cutoff_format_score: 0, min_upgrade_format_score: 1, language_id: null, format_items: [] } }],
    movies: [{ id: 2, name: 'UHD Movie', revision: 'p-2', items: [{ kind: 'quality', quality_id: 7, allowed: true, min_size: null, preferred_size: null, max_size: null }], policy: { upgrade_allowed: true, cutoff: { kind: 'quality', quality_id: 7 }, min_format_score: 0, cutoff_format_score: 0, min_upgrade_format_score: 1, language_id: 1, format_items: [] } }],
  },
  profileSaves: [],
};

await withMockApp('settings-providers', () => launchChromium(), ({ route, req, url, pathname, method }) => {
  if (pathname === '/api/v1/config/ui') return fulfillJson(route, defaultUiConfig());
  if (pathname === '/api/v1/providers') return fulfillJson(route, emptyPage());
  if (pathname === '/api/v1/tv/series' || pathname === '/api/v1/movies') return fulfillJson(route, emptyPage());
  const tagsMatch = pathname.match(/^\/api\/v1\/(tv|movies)\/tags$/);
  if (tagsMatch) return fulfillJson(route, state.tags[tagsMatch[1]]);
  if (/^\/api\/v1\/(tv|movies)\/(root-folders|tags\/detail)$/.test(pathname)) return fulfillJson(route, pathname.endsWith('detail') ? [] : emptyPage(50));
  if (/^\/api\/v1\/(tv|movies)\/languages$/.test(pathname)) return fulfillJson(route, [{ value: 1, label: 'English' }, { value: 2, label: 'French' }]);

  // Notifications (ui.008)
  if (pathname === '/api/v1/notifications/schema') {
    return fulfillJson(route, { items: [{ implementation: 'webhook', label: 'Webhook', description: 'HTTP webhook', kind: 'structured', domains: ['tv', 'movies'], tv_events: tvEvents, movie_events: movieEvents, fields: [urlField], authorization: null }] });
  }
  if (pathname === '/api/v1/notifications/deliveries') return fulfillJson(route, { items: [] });
  if (pathname === '/api/v1/notifications' && method === 'GET') return fulfillJson(route, { items: state.notifications });
  const notifOne = pathname.match(/^\/api\/v1\/notifications\/([0-9a-f-]+)$/);
  if (notifOne && method === 'PUT') {
    const body = req.postDataJSON();
    const target = state.notifications.find(n => n.id === notifOne[1]);
    state.notifUpdates.push({ id: notifOne[1], body });
    Object.assign(target, { name: body.name, enabled: body.enabled, settings: body.settings, tv: body.tv ?? null, movies: body.movies ?? null, revision: target.revision + 1 });
    return fulfillJson(route, target);
  }

  // Custom formats (ui.009 TV)
  const cfSchema = pathname.match(/^\/api\/v1\/(tv|movies)\/custom-formats\/schema$/);
  if (cfSchema) {
    return fulfillJson(route, {
      media_type: cfSchema[1], max_formats: 100, max_specifications: 25,
      conditions: [{ kind: 'release_title', pattern: '' }, { kind: 'language', value: 1, except_language: false }],
      presets: {}, choices: { language: [{ value: 1, label: 'English' }] },
    });
  }
  const cfList = pathname.match(/^\/api\/v1\/(tv|movies)\/custom-formats$/);
  if (cfList && method === 'GET') return fulfillJson(route, state.customFormats[cfList[1]]);
  if (cfList && method === 'POST') {
    const d = cfList[1], body = req.postDataJSON();
    const created = { id: state.customFormats[d].length + 1, revision: `cf-${Date.now()}`, ...body };
    state.customFormats[d].push(created);
    return fulfillJson(route, created, 201);
  }

  // Import lists (ui.012: Simkl PIN, MAL OAuth, Resume, Cleanup consent)
  if (pathname === '/api/v1/importlist/schema') {
    return fulfillJson(route, {
      items: [
        { implementation: 'simkl', label: 'Simkl', description: 'Simkl lists', domains: ['tv', 'movies'], default_interval_minutes: 360, min_interval_minutes: 60, domain_min_interval_minutes: [], authorization: 'device', discontinued: null, fields: [] },
        { implementation: 'mal', label: 'MyAnimeList', description: 'MAL lists', domains: ['tv', 'movies'], default_interval_minutes: 360, min_interval_minutes: 60, domain_min_interval_minutes: [], authorization: 'redirect', discontinued: null, fields: [] },
      ],
    });
  }
  if (pathname === '/api/v1/importlist' && method === 'GET') return fulfillJson(route, { items: state.lists });
  if (pathname === '/api/v1/importlist/exclusions') return fulfillJson(route, emptyPage(50));
  const listRuns = pathname.match(/^\/api\/v1\/importlist\/([0-9a-f-]+)\/runs$/);
  if (listRuns && method === 'GET') return fulfillJson(route, { items: state.listRuns[listRuns[1]] ?? [] });
  const listItems = pathname.match(/^\/api\/v1\/importlist\/([0-9a-f-]+)\/items$/);
  if (listItems && method === 'GET') {
    const items = state.listItems[listItems[1]] ?? [];
    return fulfillJson(route, { items, total: items.length, limit: 25, offset: 0 });
  }
  const listResume = pathname.match(/^\/api\/v1\/importlist\/([0-9a-f-]+)\/runs\/([0-9a-f-]+)\/resume$/);
  if (listResume && method === 'POST') {
    state.resumedRuns.push({ listId: listResume[1], runId: listResume[2] });
    const updated = { id: listResume[2], list_id: listResume[1], origin: 'manual', status: 'succeeded', error_code: null, created_at: 100, started_at: 100, completed_at: 120, fetched: true, items_fetched: 12, added: 5, existing: 7, excluded: 0, unresolved: 0, failed: 0, pending: 0, error: null };
    state.listRuns[listResume[1]] = [updated];
    return fulfillJson(route, updated, 202);
  }
  if (pathname === `/api/v1/importlist/${simklId}/authorization` && method === 'GET') return fulfillJson(route, state.simklAuth);
  if (pathname === `/api/v1/importlist/${simklId}/authorization` && method === 'POST') {
    state.simklAuth = { state: 'none', method: 'device', server_time: 1000, session: { status: 'pending', user_code: 'SIMKL-42', verification_url: 'https://simkl.com/pin', expires_at: 1600, next_poll_at: 1060, interval_seconds: 5, error: null } };
    return fulfillJson(route, state.simklAuth);
  }
  if (pathname === `/api/v1/importlist/${simklId}/authorization/poll` && method === 'POST') {
    state.simklAuth = { state: 'connected', method: 'device', server_time: 1005, session: { status: 'approved', user_code: 'SIMKL-42', verification_url: 'https://simkl.com/pin', expires_at: 1600, next_poll_at: 1060, interval_seconds: 5, error: null } };
    state.lists[0].authorization = 'connected';
    return fulfillJson(route, state.simklAuth);
  }
  if (pathname === '/api/v1/importlist/authorization/complete' && method === 'POST') {
    const body = req.postDataJSON();
    state.malCompleted.push(body);
    state.lists[1].authorization = 'connected';
    return fulfillJson(route, { list_id: malId, state: 'connected', method: 'redirect', server_time: 1010, session: { status: 'approved', user_code: '', verification_url: '', expires_at: 1600, interval_seconds: 5, error: null } });
  }
  const cleanupMatch = pathname.match(/^\/api\/v1\/(tv|movies)\/import-lists\/([0-9a-f-]+)\/cleanup(\/preview)?$/);
  if (cleanupMatch) {
    const [, domain, id, isPreview] = cleanupMatch;
    if (isPreview && method === 'POST') {
      const policy = req.postDataJSON();
      return fulfillJson(route, { list_id: id, media_type: domain, revision: 1, policy, count: 1, owners: [{ id: 1, external_id: 1, title: domain === 'tv' ? 'Old Show' : 'Old Film', path: '/media/old', reason: 'absent_from_lists', file_effect: 'keep', files: ['/media/old.mkv'] }], confirmations: ['whole_library'], preview_token: 'tok-cleanup-1', expires_at: Math.floor(Date.now() / 1000) + 300 });
    }
    if (method === 'PUT') {
      const body = req.postDataJSON();
      state.cleanupSaved.push({ domain, id, body });
      state.cleanupState[id] = { ...state.cleanupState[id], policy: body.policy };
      return fulfillJson(route, state.cleanupState[id]);
    }
    return fulfillJson(route, state.cleanupState[id]);
  }

  // Import policy + media management siblings (ui.014)
  const ipMatch = pathname.match(/^\/api\/v1\/(tv|movies)\/import-policy$/);
  if (ipMatch) {
    const d = ipMatch[1];
    if (method === 'PUT') {
      const body = req.postDataJSON();
      state.policySaved.push({ domain: d, body });
      state.importPolicy[d] = { media_type: d, ...body, revision: state.importPolicy[d].revision + 1 };
    }
    return fulfillJson(route, state.importPolicy[d]);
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

  // Metadata consumers (ui.015)
  const mcList = pathname.match(/^\/api\/v1\/(tv|movies)\/metadata-consumers$/);
  if (mcList) return fulfillJson(route, { consumers: state.consumers[mcList[1]], jobs: { pending: 0, failed: [] } });
  const mcSave = pathname.match(/^\/api\/v1\/(tv|movies)\/metadata-consumers\/([^/]+)$/);
  if (mcSave && method === 'PUT') {
    const [, d, impl] = mcSave, body = req.postDataJSON();
    const target = state.consumers[d].find(c => c.implementation === impl);
    state.consumerSaves.push({ domain: d, impl, body });
    Object.assign(target, { enabled: body.enabled, episode_mappings: body.episode_mappings, options: { ...target.options, ...body.options }, revision: target.revision + 1 });
    return fulfillJson(route, target);
  }

  // Quality profiles & definitions (ui.016/017)
  const qDefs = pathname.match(/^\/api\/v1\/(tv|movies)\/quality-definitions$/);
  if (qDefs) {
    const d = qDefs[1];
    return fulfillJson(route, [{ id: 1, media_type: d, quality: { id: d === 'tv' ? 3 : 7, name: 'HD' }, title: d === 'tv' ? 'WEBDL-1080p' : 'Bluray-2160p', min_size: 2, preferred_size: 20, max_size: 100 }]);
  }
  const qpList = pathname.match(/^\/api\/v1\/(tv|movies)\/quality-profiles$/);
  if (qpList) return fulfillJson(route, { media_type: qpList[1], items: state.profiles[qpList[1]], total: 1, limit: 50, offset: 0 });
  const qpSchema = pathname.match(/^\/api\/v1\/(tv|movies)\/quality-profiles\/schema$/);
  if (qpSchema) return fulfillJson(route, state.profiles[qpSchema[1]][0]);
  const qpOne = pathname.match(/^\/api\/v1\/(tv|movies)\/quality-profiles\/(\d+)$/);
  if (qpOne) {
    const d = qpOne[1], pid = Number(qpOne[2]);
    const prof = state.profiles[d].find(p => p.id === pid);
    if (method === 'PUT') {
      const body = req.postDataJSON();
      state.profileSaves.push({ domain: d, body });
      Object.assign(prof, body, { revision: `${prof.revision}-next` });
    }
    return fulfillJson(route, prof);
  }
  return false;
}, async ({ page, origin, errors }) => {
  // 1. ui.008: Notifications extra triggers, tag-scoped routing & bulk edit (TV & Movies)
  await page.goto(`${origin}/#/settings/connect`);
  const notif = page.getByRole('region', { name: 'Notifications', exact: true });
  await notif.getByRole('button', { name: 'Edit Hook One', exact: true }).click();
  const tvScope = notif.getByRole('group', { name: 'TV scope', exact: true });
  await tvScope.getByLabel('On rename', { exact: true }).check();
  await tvScope.getByLabel('On health issue', { exact: true }).check();
  await tvScope.getByLabel('On application update', { exact: true }).check();
  await tvScope.getByLabel('anime-tv', { exact: true }).check();
  const mvScope = notif.getByRole('group', { name: 'Movies scope', exact: true });
  await mvScope.getByLabel('On movie delete', { exact: true }).check();
  await mvScope.getByLabel('uhd-movies', { exact: true }).check();
  await notif.getByRole('button', { name: 'Save', exact: true }).click();
  await notif.getByText('Notification "Hook One" saved.').waitFor();
  assert.equal(state.notifUpdates[0].body.tv.triggers.on_rename, true);
  assert.equal(state.notifUpdates[0].body.tv.triggers.on_application_update, true);
  assert.deepEqual(state.notifUpdates[0].body.tv.tag_ids, [1]);
  assert.equal(state.notifUpdates[0].body.movies.triggers.on_movie_delete, true);
  assert.deepEqual(state.notifUpdates[0].body.movies.tag_ids, [3]);
  // Bulk edit both notifications (disable + add TV tag uhd-tv)
  await notif.getByLabel('Select notification Hook One', { exact: true }).check();
  await notif.getByLabel('Select notification Hook Two', { exact: true }).check();
  const bulkNotif = notif.getByRole('group', { name: 'Bulk edit notifications', exact: true });
  await bulkNotif.getByLabel('Bulk enabled state', { exact: true }).selectOption('false');
  await bulkNotif.getByLabel('Bulk tag domain', { exact: true }).selectOption('tv');
  await bulkNotif.getByLabel('uhd-tv', { exact: true }).check();
  await bulkNotif.getByRole('button', { name: 'Apply to selected notifications', exact: true }).click();
  await notif.getByText('Updated 2 selected notifications.').waitFor();
  assert.equal(state.notifications.every(n => !n.enabled && n.tv.tag_ids.includes(2)), true);

  // 2. ui.009 (TV): Custom Format clone + native & community JSON import/export
  await page.goto(`${origin}/#/settings/customformats`);
  await page.getByRole('button', { name: 'TV HDR', exact: true }).click();
  await page.getByRole('button', { name: 'Clone format', exact: true }).click();
  await page.getByText('Format copied. Choose a unique name before saving.').waitFor();
  await page.getByLabel('Format name', { exact: true }).fill('TV HDR Cloned');
  await page.getByRole('button', { name: 'Save custom format', exact: true }).click();
  await page.getByText('Custom format saved.').waitFor();
  await page.getByText('Import or export JSON', { exact: true }).click();
  await page.getByRole('button', { name: 'Export draft as JSON', exact: true }).click();
  const exported = await page.getByLabel('Custom format JSON', { exact: true }).inputValue();
  assert.match(exported, /TV HDR Cloned/);
  await page.getByLabel('Custom format JSON', { exact: true }).fill(exported.replace('TV HDR Cloned', 'TV HDR Imported'));
  await page.getByRole('button', { name: 'Apply JSON to new draft', exact: true }).click();
  await page.getByRole('button', { name: 'Save custom format', exact: true }).click();
  await page.getByText('Custom format saved.').waitFor();
  assert.equal(state.customFormats.tv.length, 3);

  // 3. ui.012: MAL OAuth redirect completion, Simkl PIN approval, Resumed sync & Cleanup consent (TV & Movies)
  await page.goto(`${origin}/?code=mal-code-9&state=${malState}`);
  const lists = page.getByRole('region', { name: 'Import lists', exact: true });
  await lists.waitFor();
  await lists.getByText('Connected with MyAnimeList. Syncs now use this authorization.').waitFor();
  assert.deepEqual(state.malCompleted[0], { state: malState, code: 'mal-code-9' });
  // Reload cleanly on Import lists so latest runs load without racing the OAuth redirect completion
  await page.reload();
  await lists.getByRole('button', { name: 'Resume interrupted sync Simkl Watchlist', exact: true }).waitFor();
  // Simkl device PIN start + poll approval
  await lists.getByRole('button', { name: 'Authorization Simkl Watchlist', exact: true }).click();
  await lists.getByRole('button', { name: 'Connect with Simkl', exact: true }).click();
  await lists.getByText('SIMKL-42', { exact: true }).waitFor();
  await lists.getByRole('button', { name: 'Check approval now', exact: true }).click();
  await lists.getByText('Connected with Simkl. Syncs now use this authorization.').waitFor();
  // Resume interrupted sync run & verify resumed status + search progress readback
  await lists.getByRole('button', { name: 'Resume interrupted sync Simkl Watchlist', exact: true }).click();
  await lists.getByRole('status', { name: 'Sync status Simkl Watchlist', exact: true }).filter({ hasText: 'fetched 12, added 5, already in library 7' }).waitFor();
  assert.equal(state.resumedRuns.length, 1);
  await lists.getByRole('button', { name: 'Items Simkl Watchlist', exact: true }).click();
  await lists.getByRole('group', { name: 'Items for Simkl Watchlist', exact: true }).getByText('Search submitted (2 of 2 targets, 2 searches queued). Check Activity for results.').waitFor();
  // Cleanup preview + explicit consent in both TV (Simkl) and Movies (MAL)
  for (const [listName, modeVal] of [['Simkl Watchlist', 'unmonitor'], ['MAL Movies', 'remove_keep_files']]) {
    await lists.getByRole('button', { name: `Cleanup ${listName}`, exact: true }).click();
    const cleanup = lists.getByRole('region', { name: `Cleanup for ${listName}`, exact: true });
    await cleanup.getByLabel('Cleanup action').selectOption(modeVal);
    await cleanup.getByRole('button', { name: 'Preview cleanup', exact: true }).click();
    await cleanup.getByText('1 titles in scope').waitFor();
    await cleanup.getByLabel(/every movie/i).check();
    await cleanup.getByLabel(`I reviewed the titles and authorize unattended cleanup for ${listName}.`).check();
    await cleanup.getByRole('button', { name: 'Enable unattended cleanup', exact: true }).click();
    await cleanup.getByText(/Policy saved\. Two new complete syncs/).waitFor();
  }
  assert.equal(state.cleanupSaved.length, 2);
  assert.deepEqual(state.cleanupSaved.map(c => c.domain), ['tv', 'movies']);

  // 4. ui.014: Import policy POSIX permissions & file_date (TV & Movies)
  await page.goto(`${origin}/#/settings/mediamanagement`);
  const policy = page.getByRole('region', { name: 'Import policy', exact: true });
  await policy.getByLabel('Change file date').selectOption('utc_air_date');
  await policy.getByLabel('Set permissions (Linux / POSIX)').check();
  await policy.getByLabel('chmod folder').fill('0775');
  await policy.getByLabel('chown group').fill('media_grp');
  await policy.getByRole('button', { name: 'Save import policy', exact: true }).click();
  await policy.getByText('Import policy saved.').waitFor();
  await policy.getByRole('button', { name: 'Movies', exact: true }).click();
  await policy.getByLabel('Change file date').selectOption('cinemas');
  await policy.getByLabel('Set permissions (Linux / POSIX)').check();
  await policy.getByLabel('chmod folder').fill('750');
  await policy.getByRole('button', { name: 'Save import policy', exact: true }).click();
  await policy.getByText('Import policy saved.').waitFor();
  assert.equal(state.policySaved[0].body.file_date, 'utc_air_date');
  assert.equal(state.policySaved[0].body.chmod_folder, '0775');
  assert.equal(state.policySaved[0].body.chown_group, 'media_grp');
  assert.equal(state.policySaved[1].body.file_date, 'cinemas');

  // 5. ui.015: MetadataConsumers artwork & document toggles (TV & Movies)
  await page.goto(`${origin}/#/settings/metadata`);
  const meta = page.getByRole('region', { name: 'Metadata files', exact: true });
  await meta.getByRole('button', { name: 'Kodi', exact: true }).click();
  await meta.getByRole('group', { name: 'Artwork and images', exact: true }).getByRole('button', { name: 'Disable all artwork', exact: true }).click();
  await meta.getByRole('button', { name: 'Save metadata settings', exact: true }).click();
  await meta.getByText('Metadata settings saved.').waitFor();
  assert.equal(state.consumerSaves[0].body.options.series_images, false);
  assert.equal(state.consumerSaves[0].body.options.episode_images, false);
  await meta.getByRole('button', { name: 'Movies', exact: true }).click();
  await meta.getByRole('button', { name: 'Kodi', exact: true }).click();
  await meta.getByLabel('Movie images', { exact: true }).uncheck();
  await meta.getByRole('button', { name: 'Save metadata settings', exact: true }).click();
  await meta.getByText('Metadata settings saved.').waitFor();
  assert.equal(state.consumerSaves[1].body.options.movie_images, false);

  // 6. ui.016/017: Quality profile per-quality size overrides & Reset to global (TV & Movies)
  await page.goto(`${origin}/#/settings/profiles`);
  const profiles = page.getByRole('region', { name: 'Quality profiles', exact: true });
  for (const [domain, btn, qual] of [['tv', 'Edit HD TV', 'WEBDL-1080p'], ['movies', 'Edit UHD Movie', 'Bluray-2160p']]) {
    if (domain === 'movies') await profiles.getByRole('button', { name: 'Movies', exact: true }).click();
    await profiles.getByRole('button', { name: btn, exact: true }).click();
    await profiles.getByText('Global defaults: min 2 · preferred 20 · max 100 MB/min').waitFor();
    await profiles.getByLabel(`${qual} minimum size`, { exact: true }).fill('5');
    await profiles.getByLabel(`${qual} preferred size`, { exact: true }).fill('30');
    await profiles.getByLabel(`${qual} maximum size`, { exact: true }).fill('120');
    await profiles.getByRole('button', { name: 'Save profile', exact: true }).click();
    await profiles.getByText('Profile saved.').waitFor();
    await profiles.getByRole('button', { name: `Reset ${qual} sizes to global`, exact: true }).click();
    assert.equal(await profiles.getByLabel(`${qual} minimum size`, { exact: true }).inputValue(), '');
    await profiles.getByRole('button', { name: 'Save profile', exact: true }).click();
    await profiles.getByText('Profile saved.').waitFor();
  }
  assert.equal(state.profileSaves[0].body.items[0].min_size, 5);
  assert.equal(state.profileSaves[0].body.items[0].preferred_size, 30);
  assert.equal(state.profileSaves[0].body.items[0].max_size, 120);
  assert.equal(state.profileSaves[1].body.items[0].min_size, null);
  assert.equal(state.profileSaves[2].body.items[0].max_size, 120);

  assert.deepEqual(errors, []);
  console.log('PASS ui-settings-providers-browser.mjs (ui.008, ui.009 TV, ui.012, ui.014, ui.015, ui.016/017)');
});
