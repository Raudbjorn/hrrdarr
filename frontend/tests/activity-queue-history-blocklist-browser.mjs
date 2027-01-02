// Self-contained Playwright + axe-core browser test for issue #907:
// - Unified Activity Queue (/activity/queue): single sortable/filterable table across multiple
//   download clients (qBittorrent/torrent + SABnzbd/usenet) and both TV & Movie domains,
//   status/protocol/warning icons, TransferProgress progress/ETA, QueueOptionsModal
//   (showUnknownSeriesItems, showUnknownMovieItems, pageSize, column toggles + reload persistence),
//   QueueFilterModal (presets + saved custom filters), inline Manual Import launch (#892),
//   and verification that CDH/refresh settings moved out of Queue to Settings -> Providers (#908).
// - History (/activity/history): no duplicate <ol>, accessible event-type icons, <dialog>
//   HistoryDetailsModal for TV and Movie events with Escape focus return.
// - Blocklist (/activity/blocklist): free-text search (q), per-row quick delete, custom filters
//   modal, Table Options modal (columns + page size + reload persistence), and <dialog>
//   BlocklistDetailsModal for TV and Movie entries.
// - axe-core WCAG 2.2 AA audits (including color-contrast) in both light and dark themes across
//   Queue, History, Blocklist, all new modals, and Download Handling settings.
import assert from 'node:assert/strict';
import axe from 'axe-core';
import { launchChromium } from './playwright.mjs';
import { withMockApp, defaultUiConfig, emptyPage, fulfillJson } from './mock-app-harness.mjs';
import {
  uuid, sabId, tvReceiptFail, mvReceiptBlocked, qbitProvider, sabProvider,
  queueSnapshots, historyItems, state,
} from './activity-queue-history-blocklist-fixtures.mjs';

let singleQueueScope = false;
let refreshRequests = 0;

async function runAxe(page, label, theme = 'light') {
  await page.evaluate(next => {
    if (next === 'dark') document.documentElement.dataset.theme = 'dark';
    else delete document.documentElement.dataset.theme;
  }, theme);
  const hasAxe = await page.evaluate(() => Boolean(window.axe));
  if (!hasAxe) await page.addScriptTag({ content: axe.source });
  const results = await page.evaluate(async () => {
    const scope = document.querySelector('dialog[open]') || document.querySelector('main') || document.body;
    return window.axe.run(scope, {
      runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'] },
    });
  });
  const violations = results.violations.map(v => ({
    id: v.id,
    impact: v.impact,
    help: v.help,
    nodes: v.nodes.slice(0, 3).map(n => ({ target: n.target, failureSummary: n.failureSummary })),
  }));
  assert.deepEqual(
    violations,
    [],
    `axe-core WCAG 2.2 AA violations on ${label} (${theme}): ${JSON.stringify(violations, null, 2)}`,
  );
}

await withMockApp(
  'activity-907',
  () => launchChromium(),
  ({ route, url, pathname, method }) => {
    if (pathname === '/api/v1/config/ui') return fulfillJson(route, defaultUiConfig());
    if (pathname === '/api/v1/workspace-counts') return fulfillJson(route, { downloads: 6, health_issues: 0 });
    if (pathname === '/api/v1/providers/schema') return fulfillJson(route, { templates: [] });
    if (pathname === '/api/v1/providers') {
      const items = singleQueueScope
        ? [{ ...sabProvider, settings: { ...sabProvider.settings, movies: null } }]
        : [qbitProvider, sabProvider];
      return fulfillJson(route, { items, total: items.length, limit: 25, offset: 0 });
    }
    if (pathname === '/api/v1/commands' && method === 'POST') {
      if (++refreshRequests === 1) return fulfillJson(route, { error: { code: 'revision_conflict', message: 'Stale settings' } }, 409);
      return fulfillJson(route, { id: uuid(400 + refreshRequests) });
    }
    if (pathname === '/api/v1/queue') {
      const providerId = url.searchParams.get('provider_id');
      const domain = url.searchParams.get('media_type');
      const q = (url.searchParams.get('q') || '').toLowerCase();
      const base = queueSnapshots[`${providerId}:${domain}`];
      if (!base) return fulfillJson(route, { error: { code: 'queue_snapshot_unavailable', message: 'None' } }, 404);
      const filtered = base.items.filter(
        row =>
          !q ||
          row.download.name.toLowerCase().includes(q) ||
          (row.download.category || '').toLowerCase().includes(q) ||
          (row.download.status || '').toLowerCase().includes(q),
      );
      const offset = Number(url.searchParams.get('offset') || 0);
      const limit = Number(url.searchParams.get('limit') || 25);
      return fulfillJson(route, { ...base, items: filtered.slice(offset, offset + limit), total: filtered.length, limit, offset });
    }
    if (pathname.endsWith('/parse')) {
      const title = url.searchParams.get('title') || '';
      const is4k = title.includes('2160p');
      return fulfillJson(route, {
        parsed: { quality_name: is4k ? 'WEBDL-2160p' : 'WEBDL-1080p', languages: ['English'] },
        custom_formats: is4k ? [{ id: 1, name: 'HDR' }] : [],
        custom_format_score: is4k ? 50 : 0,
      });
    }
    if (pathname === '/api/v1/history' && method === 'GET') {
      const media = url.searchParams.get('media_type');
      const items = historyItems.filter(
        e => !media || (media === 'tv' ? e.target.media_type === 'episode' : e.target.media_type === 'movie'),
      );
      return fulfillJson(route, { items, total: items.length, limit: 50, offset: 0 });
    }
    if (pathname === '/api/v1/blocklist' && method === 'GET') {
      const q = (url.searchParams.get('q') || '').trim().toLowerCase();
      const media = url.searchParams.get('media_type');
      const protocols = url.searchParams.get('protocols');
      const limit = Number(url.searchParams.get('limit') || 25);
      const offset = Number(url.searchParams.get('offset') || 0);
      state.blocklistQueries.push({ q, media, protocols, limit, offset });
      const items = state.blocklist.filter(entry => {
        if (media && entry.target.media_type !== media) return false;
        if (protocols && !protocols.split(',').includes(entry.protocol || 'unknown')) return false;
        if (q) {
          const hay = [entry.source_title, entry.library_title, entry.failure?.indexer || ''].join(' ').toLowerCase();
          if (!hay.includes(q)) return false;
        }
        return true;
      });
      return fulfillJson(route, { items: items.slice(offset, offset + limit), total: items.length, limit, offset });
    }
    const blockDelete = pathname.match(/^\/api\/v1\/blocklist\/failures\/([0-9a-f-]+)$/);
    if (blockDelete && method === 'DELETE') {
      state.blocklistDeletes.push(blockDelete[1]);
      state.blocklist = state.blocklist.filter(b => b.id.receipt_id !== blockDelete[1]);
      return fulfillJson(route, null, 204);
    }
    if (pathname.endsWith('/completed-download-handling')) {
      const domain = pathname.includes('/tv/') ? 'tv' : 'movies';
      return fulfillJson(route, {
        media_type: domain,
        enabled: true,
        defined: true,
        revision: 1,
        locally_edited: true,
        reconciliation_pending: false,
        reconciliation_reason: null,
        effective_scopes: 2,
        observation_disabled_scopes: 0,
      });
    }
    if (pathname === '/api/v1/download-refresh/schedules') return fulfillJson(route, []);
    if (
      pathname === '/api/v1/commands' ||
      pathname === '/api/v1/search/commands' ||
      pathname === '/api/v1/blocklist/clear-commands' ||
      pathname === '/api/v1/rss/candidates' ||
      pathname === '/api/v1/tv/series' ||
      pathname === '/api/v1/movies'
    ) {
      return fulfillJson(route, emptyPage());
    }
    if (pathname.endsWith('/tags') || pathname.endsWith('/remote-path-mappings')) {
      return fulfillJson(route, pathname.endsWith('/tags') ? [] : emptyPage());
    }
    if (pathname.endsWith('/config/indexer')) {
      return fulfillJson(route, {
        revision: 1,
        minimum_age_minutes: 0,
        retention_days: 0,
        maximum_size_mib: 0,
        prefer_indexer_flags: false,
        allow_hardcoded_subs: false,
        whitelisted_hardcoded_subs: '',
      });
    }
    return false;
  },
  async ({ page, origin, errors }) => {
    // 1. Unified Activity Queue (/activity/queue)
    await page.goto(`${origin}/#/activity/queue`);
    const queueTable = page.getByRole('table', { name: 'Activity queue', exact: true });
    await queueTable.waitFor();
    assert.equal(await page.getByRole('table', { name: 'Activity queue', exact: true }).count(), 1);

    // Both clients and both TV + Movie domains appear in the single unified table.
    for (const title of [
      'Harbor.S01E02.1080p.WEB-DL-GRP',
      'Mystery.Show.S02E03.720p',
      'Arrival.2016.2160p.REMUX-GRP',
      'Harbor.S01E01.1080p.BAD-NZB',
      'Dune.2021.2160p.WEB-DL-NZB',
      'Untracked.Film.2025.1080p',
    ]) {
      await queueTable.getByRole('rowheader', { name: new RegExp(title.replace(/\./g, '\\.')) }).waitFor();
    }

    // CDH & refresh schedule settings no longer clutter /activity/queue.
    assert.equal(await page.getByRole('heading', { name: 'Completed-download handling', exact: true }).count(), 0);
    assert.equal(await page.getByRole('heading', { name: 'Refresh schedules', exact: true }).count(), 0);

    // Status, protocol, and warning icons + TransferProgress bars are present.
    assert.ok((await queueTable.locator('svg.activity-icon[aria-hidden="true"]').count()) >= 12);
    assert.ok((await queueTable.locator('progress').count()) === 6);
    await queueTable.getByText('Torrent').first().waitFor();
    await queueTable.getByText('Usenet').first().waitFor();
    await queueTable.getByText('Unpack disk full').waitFor();

    // axe-core audit on Unified Queue (light + dark)
    await runAxe(page, 'Activity Queue', 'light');
    await runAxe(page, 'Activity Queue', 'dark');
    await page.evaluate(() => delete document.documentElement.dataset.theme);

    // Cross-client header sorting updates aria-sort and reorders rows.
    await queueTable.getByRole('button', { name: 'Download client', exact: true }).click();
    assert.equal(await queueTable.getByRole('columnheader', { name: 'Download client' }).getAttribute('aria-sort'), 'ascending');
    const firstClientRow = await queueTable.locator('tbody tr').first().innerText();
    assert.match(firstClientRow, /qBit Torrent/);

    // Domain filter isolates TV and Movies across both clients.
    await page.getByLabel('Queue media').selectOption('tv');
    await page.waitForFunction(() => document.querySelectorAll('table[aria-label="Activity queue"] tbody tr').length === 3);
    assert.equal(await queueTable.locator('tbody tr[data-domain="movies"]').count(), 0);
    await page.getByLabel('Queue media').selectOption('movies');
    await page.waitForFunction(() => document.querySelectorAll('table[aria-label="Activity queue"] tbody tr[data-domain="movies"]').length === 3);
    assert.equal(await queueTable.locator('tbody tr[data-domain="tv"]').count(), 0);
    await page.getByLabel('Queue media').selectOption('');
    await page.waitForFunction(() => document.querySelectorAll('table[aria-label="Activity queue"] tbody tr').length === 6);

    // Unified search matches download status, derived processing/failed state, and library titles
    // even when those terms are absent from the release filename (without server q prefiltering).
    const queueSearch = page.getByLabel('Search client downloads', { exact: true });
    await queueSearch.fill('downloading');
    await page.waitForFunction(() => document.querySelectorAll('table[aria-label="Activity queue"] tbody tr').length === 2);
    await queueSearch.fill('blocked');
    await page.waitForFunction(() => document.querySelectorAll('table[aria-label="Activity queue"] tbody tr').length === 1);
    await queueTable.getByText('Arrival.2016.2160p.REMUX-GRP').waitFor();
    await queueSearch.fill('Pilot');
    await page.waitForFunction(() => document.querySelectorAll('table[aria-label="Activity queue"] tbody tr').length === 1);
    await queueTable.getByText('Harbor.S01E01.1080p.BAD-NZB').waitFor();
    await queueSearch.fill('failed');
    await page.waitForFunction(() => document.querySelectorAll('table[aria-label="Activity queue"] tbody tr').length === 1);
    await queueTable.getByText('Harbor.S01E01.1080p.BAD-NZB').waitFor();
    await queueSearch.fill('');
    await page.waitForFunction(() => document.querySelectorAll('table[aria-label="Activity queue"] tbody tr').length === 6);

    // Queue Table Options modal: toggle unknown TV/Movie items + Size column + persistence across reload.
    const optsBtn = page.getByRole('button', { name: 'Table options', exact: true });
    await optsBtn.click();
    const optsDialog = page.getByRole('dialog', { name: 'Queue table options', exact: true });
    await optsDialog.waitFor();
    await runAxe(page, 'QueueOptionsModal', 'light');
    await runAxe(page, 'QueueOptionsModal', 'dark');
    await page.evaluate(() => delete document.documentElement.dataset.theme);
    await optsDialog.getByLabel(/Show unknown series items/).uncheck();
    await optsDialog.getByLabel(/Show unknown movie items/).uncheck();
    await optsDialog.getByLabel('Size & speed', { exact: true }).check();
    await optsDialog.getByLabel('Custom formats', { exact: true }).uncheck();
    await optsDialog.getByRole('button', { name: 'Save options', exact: true }).click();
    await optsDialog.waitFor({ state: 'hidden' });
    assert.equal(await queueTable.locator('tbody tr').count(), 4);
    assert.equal(await queueTable.getByRole('columnheader', { name: 'Size' }).count(), 1);
    assert.equal(await queueTable.getByRole('columnheader', { name: 'Custom formats' }).count(), 0);
    await page.reload();
    await queueTable.waitFor();
    assert.equal(await queueTable.locator('tbody tr').count(), 4, 'Queue table options must persist across reload');
    assert.equal(await queueTable.getByRole('columnheader', { name: 'Size' }).count(), 1);
    await optsBtn.click();
    await optsDialog.getByRole('button', { name: 'Reset defaults', exact: true }).click();
    await optsDialog.getByRole('button', { name: 'Save options', exact: true }).click();
    assert.equal(await queueTable.locator('tbody tr').count(), 6);

    // QueueFilterModal: preset filter + custom filter builder.
    const filterBtn = page.getByRole('button', { name: /^Filter queue/ });
    await filterBtn.click();
    const filterDialog = page.getByRole('dialog', { name: 'Queue filters', exact: true });
    await filterDialog.waitFor();
    await runAxe(page, 'QueueFilterModal', 'light');
    await runAxe(page, 'QueueFilterModal', 'dark');
    await page.evaluate(() => delete document.documentElement.dataset.theme);
    await filterDialog.getByLabel('Queue preset').selectOption('warnings');
    await filterDialog.getByRole('button', { name: 'Apply filters', exact: true }).click();
    assert.equal(await queueTable.locator('tbody tr').count(), 3);

    await filterBtn.click();
    await filterDialog.getByLabel('Queue preset').selectOption('all');
    await filterDialog.getByLabel('Custom filter name').fill('Usenet movies');
    await filterDialog.getByLabel('Field').selectOption('protocol');
    await filterDialog.getByLabel('Condition').selectOption('equals');
    await filterDialog.getByLabel('Value').fill('usenet');
    await filterDialog.getByRole('button', { name: 'Add rule', exact: true }).click();
    await filterDialog.getByLabel('Field').nth(1).selectOption('domain');
    await filterDialog.getByLabel('Condition').nth(1).selectOption('equals');
    await filterDialog.getByLabel('Value').nth(1).fill('movies');
    await filterDialog.getByRole('button', { name: 'Save custom filter', exact: true }).click();
    await filterDialog.getByRole('button', { name: 'Apply filters', exact: true }).click();
    assert.equal(await queueTable.locator('tbody tr').count(), 2);
    await page.getByRole('button', { name: 'Clear queue filters', exact: true }).click();
    assert.equal(await queueTable.locator('tbody tr').count(), 6);

    // Inline Manual Import launch for both Movie (blocked) and TV (unassociated) rows.
    await queueTable.getByRole('button', { name: 'Manual Import for Arrival.2016.2160p.REMUX-GRP', exact: true }).click();
    const mvImportDialog = page.getByRole('dialog', { name: 'Manual Import · Arrival.2016.2160p.REMUX-GRP', exact: true });
    await mvImportDialog.waitFor();
    await mvImportDialog.getByRole('button', { name: 'Close', exact: true }).click();
    await mvImportDialog.waitFor({ state: 'hidden' });

    await queueTable.getByRole('button', { name: 'Manual Import for Mystery.Show.S02E03.720p', exact: true }).click();
    const tvImportDialog = page.getByRole('dialog', { name: 'Manual Import · Mystery.Show.S02E03.720p', exact: true });
    await tvImportDialog.waitFor();
    await tvImportDialog.getByRole('button', { name: 'Close', exact: true }).click();
    await tvImportDialog.waitFor({ state: 'hidden' });

    // Both header and dropdown sorts survive a round trip through the saved view.
    const queueSort = page.getByLabel('Sort downloads by');
    await page.getByText('Saved Queue filters', { exact: true }).click();
    await queueTable.getByRole('button', { name: 'Download client', exact: true }).click();
    await page.getByRole('button', { name: 'Save filters', exact: true }).click();
    await queueSort.selectOption('eta');
    await page.getByRole('button', { name: 'Apply saved filters', exact: true }).click();
    assert.equal(await queueSort.inputValue(), 'client');
    await queueSort.selectOption('eta');
    await page.getByRole('button', { name: 'Update saved filter', exact: true }).click();
    await queueSort.selectOption('name');
    await page.getByRole('button', { name: 'Apply saved filters', exact: true }).click();
    assert.equal(await queueSort.inputValue(), 'eta');

    await page.getByRole('button', { name: 'Refresh queue', exact: true }).click();
    await page.getByText(/3 of 4 refresh commands accepted/).waitFor();
    await page.getByRole('alert').filter({ hasText: 'qBit Torrent · TV: Stale settings' }).waitFor();

    // Place Pilot on page five even with the maximum 100-row API page size.
    const sabTv = queueSnapshots[`${sabId}:tv`];
    const [pilot] = sabTv.items;
    sabTv.items = Array.from({ length: 400 }, (_, i) => ({
      ...pilot, association: null, association_name: null, receipt_id: null,
      download: { ...pilot.download, hash: String(i).padStart(40, '0'), name: 'Extra.' + i },
    })).concat(pilot);
    await page.evaluate(() => localStorage.setItem('hrrdarr.queue.custom-filters.v1', JSON.stringify(
      Array.from({ length: 32 }, (_, i) => ({
        id: String(i), name: 'Rule ' + i, conditions: [{ field: 'name', operator: 'contains', value: 'Extra' }],
      })),
    )));
    for (const single of [false, true]) {
      singleQueueScope = single;
      await page.reload();
      await queueTable.waitFor();
      await queueSearch.fill('Pilot');
      await queueTable.getByText('Harbor.S01E01.1080p.BAD-NZB').waitFor();
      assert.equal(await queueTable.locator('tbody tr').count(), 1);
    }
    await filterBtn.click();
    await filterDialog.getByLabel('Custom filter name').fill('Rule 33');
    await filterDialog.getByLabel('Value').fill('Hidden');
    await filterDialog.getByRole('button', { name: 'Save custom filter' }).click();
    await filterDialog.getByRole('alert').filter({ hasText: 'up to 32 queue filters' }).waitFor();
    await filterDialog.getByRole('button', { name: 'Edit', exact: true }).first().click();
    await filterDialog.getByLabel('Custom filter name').fill('Renamed');
    await filterDialog.getByRole('button', { name: 'Update custom filter' }).click();
    const persisted = await page.evaluate(() => JSON.parse(localStorage.getItem('hrrdarr.queue.custom-filters.v1')));
    assert.equal(persisted.length, 32);
    assert.equal(persisted[0].name, 'Renamed');
    await filterDialog.getByRole('button', { name: 'Apply filters' }).click();
    singleQueueScope = false;
    sabTv.items = [pilot];

    // Verify CDH & Refresh settings live under Settings -> Providers.
    await page.goto(`${origin}/#/settings/providers`);
    await page.getByRole('heading', { name: 'Completed-download handling', exact: true }).waitFor();
    await page.getByRole('heading', { name: 'Refresh schedules', exact: true }).waitFor();
    await runAxe(page, 'Download Handling Settings', 'light');
    await runAxe(page, 'Download Handling Settings', 'dark');
    await page.evaluate(() => delete document.documentElement.dataset.theme);

    // 2. History (/activity/history): single table, no duplicate <ol>, icons, HistoryDetailsModal
    await page.goto(`${origin}/#/activity/history`);
    const historyTable = page.getByRole('table', { name: 'History summary', exact: true });
    await historyTable.waitFor();
    assert.equal(await page.locator('ol.history-list').count(), 0, 'Duplicate <ol> history list must be removed');
    assert.equal(await historyTable.locator('tbody tr').count(), 3);
    assert.ok((await historyTable.locator('svg.activity-icon[aria-hidden="true"]').count()) >= 3);

    await runAxe(page, 'Activity History', 'light');
    await runAxe(page, 'Activity History', 'dark');
    await page.evaluate(() => delete document.documentElement.dataset.theme);

    const tvDetailsBtn = historyTable.getByRole('button', { name: /^Details for File imported: Harbor/ });
    await tvDetailsBtn.click();
    const historyDialog = page.getByRole('dialog', { name: /^File imported: Harbor/ });
    await historyDialog.waitFor();
    await historyDialog.getByText('/tv/Harbor/Season 1/Harbor - S01E01 - Pilot.mkv', { exact: true }).waitFor();
    await historyDialog.getByText('HarborCrew', { exact: true }).waitFor();
    await runAxe(page, 'HistoryDetailsModal (TV)', 'light');
    await runAxe(page, 'HistoryDetailsModal (TV)', 'dark');
    await page.evaluate(() => delete document.documentElement.dataset.theme);
    await page.keyboard.press('Escape');
    await historyDialog.waitFor({ state: 'hidden' });

    const mvDetailsBtn = historyTable.getByRole('button', { name: /^Details for Release grabbed: Arrival|Details for Release grabbed: Dune/ });
    await mvDetailsBtn.click();
    const mvHistoryDialog = page.getByRole('dialog', { name: /^Release grabbed: Dune/ });
    await mvHistoryDialog.waitFor();
    await mvHistoryDialog.getByText('Newznab Prime', { exact: true }).waitFor();
    await mvHistoryDialog.getByText('DuneGrp', { exact: true }).waitFor();
    await mvHistoryDialog.getByRole('button', { name: 'Close', exact: true }).click();
    await mvHistoryDialog.waitFor({ state: 'hidden' });

    // A pending filter request can replace the page with no events. The old
    // grab must not open a dialog whose failure confirmation would disappear.
    const refresh = Promise.withResolvers();
    await page.route(url => url.pathname === '/api/v1/history', async route => {
      await refresh.promise;
      await fulfillJson(route, emptyPage(50));
    }, { times: 1 });
    try {
      await page.getByRole('button', { name: 'Apply filters', exact: true }).click();
      await page.getByText('Loading history…', { exact: true }).waitFor();
      assert.equal(await mvDetailsBtn.isDisabled(), true);
    } finally {
      refresh.resolve();
    }
    await historyTable.waitFor({ state: 'hidden' });
    assert.equal(await mvHistoryDialog.count(), 0);

    // 3. Blocklist (/activity/blocklist): search, quick delete, custom filters, Table Options, Details modal
    await page.goto(`${origin}/#/activity/blocklist`);
    const blocklistTable = page.getByRole('table', { name: 'Blocklist entries', exact: true });
    await blocklistTable.waitFor();
    assert.equal(await blocklistTable.locator('tbody tr').count(), 2);

    await runAxe(page, 'Activity Blocklist', 'light');
    await runAxe(page, 'Activity Blocklist', 'dark');
    await page.evaluate(() => delete document.documentElement.dataset.theme);

    // Free-text search hits backend q parameter and filters both domains.
    const searchInput = page.getByLabel('Search blocklist', { exact: true });
    await searchInput.fill('Arrival');
    await page.waitForFunction(() => document.querySelectorAll('table[aria-label="Blocklist entries"] tbody tr').length === 1);
    await blocklistTable.getByText('Arrival.2016.2160p.REMUX-BAD').waitFor();
    assert.ok(state.blocklistQueries.some(item => item.q === 'arrival'));
    await searchInput.fill('');
    await page.waitForFunction(() => document.querySelectorAll('table[aria-label="Blocklist entries"] tbody tr').length === 2);

    // Custom filters modal
    const blFilterBtn = page.getByRole('button', { name: /^Custom filters/ });
    await blFilterBtn.click();
    const blFilterDialog = page.getByRole('dialog', { name: 'Blocklist custom filters', exact: true });
    await blFilterDialog.waitFor();
    await runAxe(page, 'BlocklistFilterModal', 'light');
    await runAxe(page, 'BlocklistFilterModal', 'dark');
    await page.evaluate(() => delete document.documentElement.dataset.theme);
    await blFilterDialog.getByLabel('Custom filter name').fill('Usenet Remux');
    await blFilterDialog.getByLabel('Field').selectOption('custom_formats');
    await blFilterDialog.getByLabel('Condition').selectOption('contains');
    await blFilterDialog.getByLabel('Value').fill('Remux');
    await blFilterDialog.getByRole('button', { name: 'Save custom filter', exact: true }).click();
    await blFilterDialog.getByRole('button', { name: 'Apply custom filters', exact: true }).click();
    assert.equal(await blocklistTable.locator('tbody tr').count(), 1);
    await page.getByRole('button', { name: 'Clear filters', exact: true }).click();
    assert.equal(await blocklistTable.locator('tbody tr').count(), 2);

    // Blocklist Table Options modal + persistence
    const blOptsBtn = page.getByRole('button', { name: 'Table options', exact: true });
    await blOptsBtn.click();
    const blOptsDialog = page.getByRole('dialog', { name: 'Blocklist table options', exact: true });
    await blOptsDialog.waitFor();
    await runAxe(page, 'BlocklistOptionsModal', 'light');
    await runAxe(page, 'BlocklistOptionsModal', 'dark');
    await page.evaluate(() => delete document.documentElement.dataset.theme);
    await blOptsDialog.getByLabel('Entries per page').selectOption('10');
    await blOptsDialog.getByLabel('Size', { exact: true }).check();
    await blOptsDialog.getByLabel('Indexer', { exact: true }).check();
    await blOptsDialog.getByLabel('Reason', { exact: true }).uncheck();
    await blOptsDialog.getByRole('button', { name: 'Save options', exact: true }).click();
    assert.equal(await blocklistTable.getByRole('columnheader', { name: 'Size' }).count(), 1);
    assert.equal(await blocklistTable.getByRole('columnheader', { name: 'Indexer' }).count(), 1);
    assert.equal(await blocklistTable.getByRole('columnheader', { name: 'Reason' }).count(), 0);
    await page.reload();
    await blocklistTable.waitFor();
    assert.equal(await blocklistTable.getByRole('columnheader', { name: 'Size' }).count(), 1);
    await blOptsBtn.click();
    await blOptsDialog.getByRole('button', { name: 'Reset defaults', exact: true }).click();
    await blOptsDialog.getByRole('button', { name: 'Save options', exact: true }).click();

    // BlocklistDetailsModal (<dialog>) for TV and Movie
    await blocklistTable.getByRole('button', { name: 'Harbor.S01E01.1080p.WEB-DL-BAD', exact: true }).click();
    const blDetailDialog = page.getByRole('dialog', { name: 'Harbor.S01E01.1080p.WEB-DL-BAD', exact: true });
    await blDetailDialog.waitFor();
    await blDetailDialog.getByText('Torznab Alpha', { exact: true }).waitFor();
    await blDetailDialog.getByText('Pilot', { exact: true }).waitFor();
    await runAxe(page, 'BlocklistDetailsModal', 'light');
    await runAxe(page, 'BlocklistDetailsModal', 'dark');
    await page.evaluate(() => delete document.documentElement.dataset.theme);
    await page.keyboard.press('Escape');
    await blDetailDialog.waitFor({ state: 'hidden' });

    // Per-row quick delete for TV entry
    await blocklistTable.getByRole('button', { name: 'Remove Harbor.S01E01.1080p.WEB-DL-BAD from blocklist', exact: true }).click();
    await page.getByRole('button', { name: 'Confirm blocklist removal', exact: true }).click();
    await page.getByText('Blocklist entries removed.').waitFor();
    assert.deepEqual(state.blocklistDeletes, [tvReceiptFail]);
    assert.equal(await blocklistTable.locator('tbody tr').count(), 1);

    // Movie entry details modal + remove from modal
    await blocklistTable.getByRole('button', { name: 'Details for Arrival.2016.2160p.REMUX-BAD', exact: true }).click();
    const mvBlDialog = page.getByRole('dialog', { name: 'Arrival.2016.2160p.REMUX-BAD', exact: true });
    await mvBlDialog.waitFor();
    assert.equal(await mvBlDialog.getByRole('link', { name: 'Arrival', exact: true }).getAttribute('href'), '#/movies/20');
    await mvBlDialog.getByRole('button', { name: 'Remove this entry', exact: true }).click();
    await page.getByRole('button', { name: 'Confirm blocklist removal', exact: true }).click();
    await page.getByText('Blocklist entries removed.').waitFor();
    assert.deepEqual(state.blocklistDeletes, [tvReceiptFail, mvReceiptBlocked]);

    assert.deepEqual(errors, []);
    console.log('PASS activity-queue-history-blocklist-browser.mjs (Queue, History, Blocklist + axe-core WCAG 2.2 AA light/dark)');
  },
);
