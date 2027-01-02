import { watchConfirms } from './playwright.mjs';
// Self-contained Playwright browser test covering:
// - ui.002 (TV & Movie): native blocklist failures, scoped filters, details, removal & domain clear
// - ui.003 (TV & Movie): History custom-format score column & direct mark-failed confirmation
// - ui.004 (TV & Movie): Queue mark-failed & replacement recovery
// - ui.020 (TV & Movie): Backup creation, staged restore & simulated restart readback
import assert from 'node:assert/strict';
import { launchChromium } from './playwright.mjs';
import { withMockApp, defaultUiConfig, emptyPage, fulfillJson } from './mock-app-harness.mjs';

const uuid = n => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const clientId = uuid(1);
const tvReceiptId = uuid(101);
const mvReceiptId = uuid(102);
const tvQueueReceipt = uuid(201);
const mvQueueReceipt = uuid(202);
const tvCmdId = uuid(301);
const mvCmdId = uuid(302);
const backupCmdId = uuid(401);

const state = {
  blocklist: [
    {
      id: { receipt_id: tvReceiptId },
      target: { media_type: 'tv', series_id: 10, episode_ids: [101] },
      library_title: 'Harbor', episode_titles: ['The Lighthouse'], language_names: ['English'], custom_formats: ['WEB-DL'],
      source_title: 'Harbor.S01E01.1080p.WEB-DL-BAD',
      protocol: 'torrent',
      occurred_at: '2026-12-20T12:00:00Z',
      published_at: '2026-12-19T12:00:00Z',
      size_bytes: 1_500_000_000,
      quality: { quality_id: 3, revision: { version: 1, real: 0, is_repack: false } },
      languages: [1],
      failure: { manual: true, scope: 'title_from_indexer', indexer: 'Torznab One' },
    },
    {
      id: { receipt_id: mvReceiptId },
      target: { media_type: 'movies', movie_id: 20 },
      source_title: 'Arrival.2016.2160p.REMUX-BAD',
      library_title: 'Arrival', episode_titles: [], language_names: ['English'], custom_formats: ['Remux'],
      protocol: 'usenet',
      occurred_at: '2026-12-21T14:00:00Z',
      published_at: '2026-12-20T14:00:00Z',
      size_bytes: 8_000_000_000,
      quality: { quality_id: 7, revision: { version: 1, real: 0, is_repack: false } },
      languages: [1],
      failure: { manual: false, scope: 'release_from_indexer', indexer: 'Newznab Two' },
    },
  ],
  clearCommands: [],
  history: [
    {
      origin: 'native_grab',
      can_mark_failed: true,
      receipt_id: tvReceiptId,
      client_id: clientId,
      client_revision: 1,
      target: { media_type: 'episode', id: 101 },
      target_name: { title: 'Harbor', year: 2024, episodes: [{ season: 1, number: 1, title: 'Pilot' }] },
      hash: 'a'.repeat(40),
      title: 'Harbor.S01E01.1080p.WEB-DL-GRP',
      command_id: tvCmdId,
      policy_revision: 2,
      observed_at: '2026-12-20T10:00:00Z',
      failed_at: null,
      vanished: false,
      released: false,
      indexer: 'Torznab One',
      client: 'qBit',
      custom_format_score: 45,
      custom_formats: ['WEB-DL', 'HDR'],
    },
    {
      origin: 'native_grab',
      can_mark_failed: true,
      receipt_id: mvReceiptId,
      client_id: clientId,
      client_revision: 1,
      target: { media_type: 'movie', id: 20 },
      target_name: { title: 'Arrival', year: 2016, episodes: [] },
      hash: 'b'.repeat(40),
      title: 'Arrival.2016.1080p.BluRay-GRP',
      command_id: mvCmdId,
      policy_revision: 2,
      observed_at: '2026-12-21T10:00:00Z',
      failed_at: null,
      vanished: false,
      released: false,
      indexer: 'Newznab Two',
      client: 'qBit',
      custom_format_score: -10,
      custom_formats: ['LowBitrate'],
    },
  ],
  queue: {
    tv: {
      download: { hash: 'c'.repeat(40), domain: 'tv', name: 'Harbor.S01E02.1080p', status: 'downloading', progress: 0.4, category: 'tv' },
      association: { media_type: 'episode', id: 102 },
      association_name: { title: 'Harbor', year: 2024, episodes: [{ season: 1, number: 2, title: 'Storm' }] },
      receipt_id: tvQueueReceipt,
      client_actions: [],
      last_control: null,
      processing: null,
      import_reasons: [],
      failed: false,
      can_mark_failed: true,
      can_replace: false,
    },
    movies: {
      download: { hash: 'd'.repeat(40), domain: 'movies', name: 'Arrival.2016.2160p', status: 'downloading', progress: 0.8, category: 'movies' },
      association: { media_type: 'movie', id: 20 },
      association_name: { title: 'Arrival', year: 2016, episodes: [] },
      receipt_id: mvQueueReceipt,
      client_actions: [],
      last_control: null,
      processing: null,
      import_reasons: [],
      failed: false,
      can_mark_failed: true,
      can_replace: false,
    },
  },
  markedFailed: [],
  recovered: [],
  backups: [
    { id: 'a'.repeat(32), name: 'hrrdarr_manual_2026-12-20.zip', backup_type: 'manual', created_at: 1734685200, size_bytes: 65536 },
  ],
  backupSettings: { revision: 1, folder: null, effective_folder: '/var/lib/hrrdarr/backups', interval_days: 7, retention_days: 28, next_backup_at: null },
  pendingRestore: null,
  backupCommands: [],
};

const clientProvider = {
  id: clientId,
  revision: 1,
  name: 'qBit',
  enabled: true,
  priority: 1,
  has_credentials: false,
  settings: { implementation: 'qbittorrent', endpoint: 'http://127.0.0.1:8080', tv: { category: 'tv' }, movies: { category: 'movies' } },
};

await withMockApp('activity-backup', () => launchChromium(), ({ route, req, url, pathname, method }) => {
  if (pathname === '/api/v1/config/ui') return fulfillJson(route, defaultUiConfig());
  if (pathname === '/api/v1/tv/series' || pathname === '/api/v1/movies') {
    if (url.searchParams.get('limit') !== '100') return fulfillJson(route, emptyPage());
    const item = pathname.endsWith('/series') ? { id: 10, title: 'Harbor' } : { id: 20, title: 'Arrival', year: 2016 };
    return fulfillJson(route, { ...emptyPage(), items: [item], total: 1 });
  }

  // Blocklist (ui.002)
  if (pathname === '/api/v1/blocklist' && method === 'GET') {
    const media = url.searchParams.get('media_type');
    const items = state.blocklist.filter(b => !media || b.target.media_type === media);
    return fulfillJson(route, { items, total: items.length, limit: 25, offset: 0 });
  }
  const blockDelete = pathname.match(/^\/api\/v1\/blocklist\/failures\/([0-9a-f-]+)$/);
  if (blockDelete && method === 'DELETE') {
    state.blocklist = state.blocklist.filter(b => b.id.receipt_id !== blockDelete[1]);
    return fulfillJson(route, null, 204);
  }
  if (pathname === '/api/v1/blocklist/clear-commands' && method === 'GET') {
    return fulfillJson(route, { items: state.clearCommands, total: state.clearCommands.length, limit: 25, offset: 0 });
  }
  if (pathname === '/api/v1/blocklist/clear-commands' && method === 'POST') {
    const body = req.postDataJSON();
    const removed = state.blocklist.filter(b => b.target.media_type === body.target.media_type).length;
    state.blocklist = state.blocklist.filter(b => b.target.media_type !== body.target.media_type);
    const cmd = { id: uuid(500 + state.clearCommands.length), target: body.target, priority: body.priority, status: 'succeeded', attempts: 1, next_attempt_at: 1, created_at: 1, started_at: 1, completed_at: 2, error_code: null, records_removed: removed };
    state.clearCommands.unshift(cmd);
    return fulfillJson(route, cmd, 202);
  }
  const clearDetail = pathname.match(/^\/api\/v1\/blocklist\/clear-commands\/([0-9a-f-]+)$/);
  if (clearDetail && method === 'GET') {
    const found = state.clearCommands.find(c => c.id === clearDetail[1]);
    return found ? fulfillJson(route, found) : fulfillJson(route, { error: { code: 'not_found', message: 'Not found' } }, 404);
  }

  // History (ui.003)
  if (pathname === '/api/v1/history' && method === 'GET') {
    const media = url.searchParams.get('media_type');
    const items = state.history.filter(e => !media || (media === 'tv' ? e.target.media_type === 'episode' : e.target.media_type === 'movie'));
    return fulfillJson(route, { items, total: items.length, limit: 50, offset: 0 });
  }

  // Failure policy + mark-failed + recovery (ui.003 & ui.004)
  const failPolicy = pathname.match(/^\/api\/v1\/download-processing\/failure-policies\/([0-9a-f-]+)\/(tv|movies)$/);
  if (failPolicy && method === 'GET') {
    return fulfillJson(route, { provider_id: failPolicy[1], media_type: failPolicy[2], provider_revision: 1, revision: 2, blocklist: true, retry: true });
  }
  if (pathname === '/api/v1/queue/mark-failed' && method === 'POST') {
    const body = req.postDataJSON();
    state.markedFailed.push(body);
    const hist = state.history.find(e => e.receipt_id === body.receipt_id);
    if (hist) { hist.origin = 'native_failure'; hist.failed_at = '2026-12-22T01:00:00Z'; }
    const q = state.queue[body.media_type];
    if (q && q.receipt_id === body.receipt_id) {
      q.failed = true; q.can_mark_failed = false; q.can_replace = true;
    }
    return fulfillJson(route, 'marked');
  }
  if (pathname === '/api/v1/queue/recover-failure' && method === 'POST') {
    const body = req.postDataJSON();
    state.recovered.push(body);
    const q = state.queue[body.receipt.media_type];
    if (q) q.can_replace = false;
    return fulfillJson(route, 'queued');
  }

  // Queue / Activity (ui.004)
  // The queue requests optional parser details on every refresh, even for an
  // already associated download. Supply the no-match response for these jobs.
  const parse = pathname.match(/^\/api\/v1\/(tv|movies)\/parse$/);
  if (parse && method === 'GET') {
    const title = url.searchParams.get('title');
    if (title !== state.queue[parse[1]].download.name) return false;
    return fulfillJson(route, {
      title, parsed: null, languages: [], custom_formats: [], custom_format_score: 0,
      ...(parse[1] === 'tv' ? { series: null, episodes: [] } : { movie: null }),
    });
  }
  if (pathname === '/api/v1/providers') {
    return fulfillJson(route, { items: [clientProvider], total: 1, limit: 25, offset: 0 });
  }
  if (pathname === '/api/v1/queue') {
    const domain = url.searchParams.get('media_type') || 'tv';
    return fulfillJson(route, {
      target: { provider_id: clientId, media_type: domain },
      provider_revision: 1,
      items: [state.queue[domain]],
      total: 1,
      limit: 25,
      offset: 0,
      observed_at: 1700000000,
      command_id: domain === 'tv' ? tvCmdId : mvCmdId,
      failed_at: null,
      refresh_error: null,
    });
  }
  if (pathname === '/api/v1/commands' || pathname === '/api/v1/search/commands' ||
      pathname === '/api/v1/download-refresh/commands' || pathname === '/api/v1/download-refresh/schedules' ||
      pathname === '/api/v1/download-processing/commands' || pathname === '/api/v1/rss/candidates') {
    return fulfillJson(route, pathname.endsWith('/schedules') ? [] : emptyPage());
  }
  if (pathname.endsWith('/completed-download-handling')) {
    const domain = pathname.includes('/tv/') ? 'tv' : 'movies';
    return fulfillJson(route, { media_type: domain, revision: 1, enabled: true, remove_completed_downloads: false, check_for_finished_download_interval: 60 });
  }

  // Backup (ui.020)
  if (pathname === '/api/v1/system/backups' && method === 'GET') {
    return fulfillJson(route, { items: state.backups, total: state.backups.length, limit: 10, offset: 0 });
  }
  if (pathname === '/api/v1/system/backup-settings' && method === 'GET') {
    return fulfillJson(route, state.backupSettings);
  }
  if (pathname === '/api/v1/system/restore' && method === 'GET') {
    return fulfillJson(route, { pending: state.pendingRestore });
  }
  if (pathname === '/api/v1/system/backup-commands' && method === 'GET') {
    return fulfillJson(route, { items: state.backupCommands, total: state.backupCommands.length, limit: 1, offset: 0 });
  }
  if (pathname === '/api/v1/system/backup-commands' && method === 'POST') {
    const cmd = { id: backupCmdId, status: 'succeeded', backup_type: 'manual', created_at: 1734832800, started_at: 1734832801, completed_at: 1734832802, error_code: null, backup_name: 'hrrdarr_manual_2026-12-22.zip' };
    state.backupCommands.unshift(cmd);
    state.backups.unshift({ id: 'b'.repeat(32), name: 'hrrdarr_manual_2026-12-22.zip', backup_type: 'manual', created_at: 1734832802, size_bytes: 70000 });
    return fulfillJson(route, cmd, 202);
  }
  if (pathname === `/api/v1/system/backup-commands/${backupCmdId}` && method === 'GET') {
    return fulfillJson(route, state.backupCommands[0]);
  }
  const restoreById = pathname.match(/^\/api\/v1\/system\/backups\/([a-f0-9]{32})\/restore$/);
  if (restoreById && method === 'POST') {
    const bkp = state.backups.find(b => b.id === restoreById[1]);
    state.pendingRestore = { backup_name: bkp.name, staged_at: 1734833100, schema_version: 255, includes_credentials: true, source: 'saved' };
    return fulfillJson(route, state.pendingRestore, 202);
  }
  if (pathname === '/api/v1/system/restore' && method === 'DELETE') {
    state.pendingRestore = null;
    return fulfillJson(route, null, 204);
  }
  return false;
}, async ({ page, origin, errors }) => {
  void watchConfirms(page);

  // 1. ui.002: Native blocklist failures in both TV and Movies
  // A cold Vite mount under parallel shards can outlast the UI assertion timeout.
  // Bound startup separately and check the response before timing row rendering.
  const [initialBlocklist] = await Promise.all([
    page.waitForResponse(response => new URL(response.url()).pathname === '/api/v1/blocklist'
      && response.request().method() === 'GET', { timeout: 60_000 }),
    page.goto(`${origin}/#/activity/blocklist`),
  ]);
  assert.equal(initialBlocklist.status(), 200);
  await page.getByText('Harbor.S01E01.1080p.WEB-DL-BAD').waitFor();
  await page.getByText('Arrival.2016.2160p.REMUX-BAD').waitFor();
  const table = page.getByRole('table');
  await table.getByRole('link', { name: 'Harbor', exact: true }).waitFor();
  await table.getByRole('link', { name: 'Arrival', exact: true }).waitFor();
  await table.getByText('Remux', { exact: true }).waitFor();
  assert.equal(await table.getByRole('link', { name: 'Arrival' }).getAttribute('href'), '#/movies/20');
  await page.getByLabel('Blocklist media').selectOption('movies');
  const selector = page.getByRole('listbox',{name:'Library titles', exact: true });
  await selector.selectOption({ label: 'Arrival (2016)' });
  await page.getByLabel('Blocklist media').selectOption('tv');
  await selector.selectOption({ label: 'Harbor' });
  const filtered = page.waitForRequest(request => request.url().includes('/api/v1/blocklist?') && request.url().includes('series_ids='));
  await page.getByRole('button', { name: 'Apply blocklist filters' }).click();
  const params = new URL((await filtered).url()).searchParams;
  assert.equal(params.get('series_ids'), '10');
  assert.equal(params.has('movie_ids'), false);
  await page.getByRole('button', { name: 'Harbor.S01E01.1080p.WEB-DL-BAD', exact: true }).click();
  // Reasoning: #907 replaced the inline Blocklist detail region with <dialog> BlocklistDetailsModal.
  const detail = page.getByRole('dialog', { name: 'Harbor.S01E01.1080p.WEB-DL-BAD', exact: true });
  await detail.getByText('Marked as failed').first().waitFor();
  await detail.getByText('Torznab One').waitFor();
  for (const text of ['The Lighthouse', 'English', 'WEB-DL']) {
    await detail.getByText(text, { exact: true }).waitFor();
  }
  await detail.getByRole('button', { name: 'Remove this entry', exact: true }).click();
  await page.getByRole('button', { name: 'Confirm blocklist removal', exact: true }).click();
  await page.getByText('Blocklist entries removed.').waitFor();
  assert.equal(state.blocklist.length, 1);
  // Clear remaining Movies domain via clear command
  await page.getByLabel('Clear domain').selectOption('movies');
  await page.getByRole('button', { name: 'Clear entire domain', exact: true }).click();
  await page.getByRole('button', { name: 'Confirm clear Movies blocklist', exact: true }).click();
  await page.getByText('Whole Movies blocklist clear requested.').waitFor();
  assert.equal(state.blocklist.length, 0);

  // 2. ui.003: History custom-format score column & direct mark-failed (TV & Movie)
  await page.goto(`${origin}/#/activity/history`);
  const summary = page.getByRole('table', { name: 'History summary', exact: true });
  await summary.getByText('+45').waitFor();
  await summary.getByText('WEB-DL, HDR').waitFor();
  await summary.getByText('-10').waitFor();
  await summary.getByText('LowBitrate').waitFor();
  // Mark TV grab failed directly from History
  const tvRow = summary.locator('tr', { hasText: 'Harbor' });
  await tvRow.getByRole('button', { name: 'Mark as failed', exact: true }).click();
  await page.getByRole('alertdialog').getByRole('button', { name: 'Confirm mark as failed', exact: true }).click();
  await page.getByText('Marked "Harbor.S01E01.1080p.WEB-DL-GRP" as failed.').waitFor();
  // Mark Movie grab failed directly from History
  const mvRow = summary.locator('tr', { hasText: 'Arrival' });
  await mvRow.getByRole('button', { name: 'Mark as failed', exact: true }).click();
  await page.getByRole('alertdialog').getByRole('button', { name: 'Confirm mark as failed', exact: true }).click();
  await page.getByText('Marked "Arrival.2016.1080p.BluRay-GRP" as failed.').waitFor();
  assert.deepEqual(state.markedFailed.map(m => m.history_search), [false, false]);
  assert.deepEqual(state.markedFailed.map(m => m.media_type), ['tv', 'movies']);
  if (process.env.CAPTURE_ACTIVITY_SHOT) {
    await page.screenshot({ path: process.env.CAPTURE_ACTIVITY_SHOT, fullPage: true });
  }

  // 3. ui.004: Unified Queue mark-failed & replacement recovery (TV & Movie)
  // Reasoning: #907 unified per-(client, domain) Queue tables into a single Activity queue table.
  await page.goto(`${origin}/#/activity/queue`);
  const queueTable = page.getByRole('table', { name: 'Activity queue', exact: true });
  const tvQueueRow = queueTable.getByRole('row').filter({ hasText: 'Harbor.S01E02.1080p' });
  await tvQueueRow.waitFor();
  await tvQueueRow.getByRole('button', { name: 'Mark failed', exact: true }).click();
  await page.getByText('Download marked failed. Client job and files retained.').waitFor();
  await tvQueueRow.getByRole('button', { name: 'Search for a replacement for Harbor.S01E02.1080p', exact: true }).click();
  await page.getByText('Searching for a replacement for Harbor.S01E02.1080p.').waitFor();
  const mvQueueRow = queueTable.getByRole('row').filter({ hasText: 'Arrival.2016.2160p' });
  await mvQueueRow.waitFor();
  await mvQueueRow.getByRole('button', { name: 'Mark failed', exact: true }).click();
  await mvQueueRow.getByRole('button', { name: 'Search for a replacement for Arrival.2016.2160p', exact: true }).click();
  await page.getByText('Searching for a replacement for Arrival.2016.2160p.').waitFor();
  assert.equal(state.recovered.length, 2);
  assert.deepEqual(state.recovered.map(r => r.receipt.media_type), ['tv', 'movies']);

  // 4. ui.020: Backup create, stage restore, simulate restart & read back restored state
  await page.goto(`${origin}/#/system/backup`);
  await page.getByRole('button', { name: 'Back up now', exact: true }).click();
  await page.getByRole('cell', { name: 'hrrdarr_manual_2026-12-22.zip', exact: true }).waitFor();
  await page.getByRole('button', { name: 'Restore hrrdarr_manual_2026-12-22.zip', exact: true }).click();
  await page.getByRole('button', { name: 'Confirm restore', exact: true }).click();
  await page.getByText('Restore pending — applies on restart').waitFor();
  // Simulate server restart applying the pending restore (pending cleared, restored settings visible)
  state.pendingRestore = null;
  state.backupSettings = { ...state.backupSettings, revision: 2, retention_days: 14 };
  await page.reload();
  await page.getByRole('cell', { name: 'hrrdarr_manual_2026-12-22.zip', exact: true }).waitFor();
  assert.equal(await page.getByText('Restore pending — applies on restart').count(), 0);
  assert.equal(await page.getByLabel('Keep scheduled and update backups for (days)').inputValue(), '14');

  assert.deepEqual(errors, []);
  console.log('PASS ui-activity-backup-browser.mjs (ui.002, ui.003, ui.004, ui.020 for TV & Movies)');
});
