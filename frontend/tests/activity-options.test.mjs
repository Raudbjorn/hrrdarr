import assert from 'node:assert/strict';
import test from 'node:test';
import {
  activeQueueFilterCount,
  classifyQueueStatus,
  defaultQueueActiveFilter,
  defaultQueueTableOptions,
  matchesQueueRow,
  normalizeQueueTableOptions,
  queueClientProtocol,
  sameQueueSnapshotGeneration,
  sanitizeQueueCustomFilters,
  sortQueueRows,
} from '../src/lib/queue-options.ts';
import {
  blocklistOriginLabel,
  defaultBlocklistTableOptions,
  describeBlocklistQuality,
  matchesBlocklistEntry,
  normalizeBlocklistTableOptions,
  sanitizeBlocklistCustomFilters,
} from '../src/lib/blocklist-options.ts';
import { describeEvent, historyEventIcon } from '../src/lib/history-view.ts';

const sampleRow = (over = {}) => {
  const domain = over.domain ?? 'tv';
  const item = {
    can_mark_failed: false,
    failed: false,
    can_replace: false,
    association: domain === 'tv' ? { media_type: 'episode', id: 10 } : { media_type: 'movie', id: 20 },
    association_name: domain === 'tv'
      ? { title: 'Harbor', year: 2024, episodes: [{ season: 1, number: 1, title: 'Pilot' }] }
      : { title: 'Arrival', year: 2016, episodes: [] },
    receipt_id: '00000000-0000-4000-8000-000000000001',
    processing: null,
    import_reasons: [],
    client_actions: [],
    last_control: null,
    download: {
      hash: 'a'.repeat(40),
      domain,
      name: domain === 'tv' ? 'Harbor.S01E01.1080p' : 'Arrival.2016.2160p',
      category: domain,
      status: 'downloading',
      diagnostic: null,
      progress: 0.4,
      size_bytes: 2_000_000_000,
      remaining_bytes: 1_200_000_000,
      download_bytes_per_second: 10_000_000,
      upload_bytes_per_second: 0,
      eta_seconds: 120,
      ratio: 0,
      seeding_seconds: null,
      completed: false,
      ...(over.download ?? {}),
    },
    ...(over.item ?? {}),
  };
  return {
    key: over.key ?? `${domain}:${item.download.hash}`,
    domain,
    mediaLabel: domain === 'tv' ? 'TV' : 'Movies',
    clientId: over.clientId ?? 'client-1',
    clientName: over.clientName ?? 'qBit',
    protocol: over.protocol ?? 'torrent',
    snapshot: {
      failed_at: null,
      refresh_error: null,
      target: { provider_id: over.clientId ?? 'client-1', media_type: domain },
      provider_revision: 1,
      observed_at: over.observed_at ?? 1700000000,
      command_id: 'cmd-1',
      items: [item],
      total: 1,
      limit: 25,
      offset: 0,
    },
    item,
  };
};

test('queue options normalize invalid payloads safely and retain toggles', () => {
  const defaults = defaultQueueTableOptions();
  assert.equal(defaults.pageSize, 25);
  assert.equal(defaults.showUnknownSeriesItems, true);
  assert.equal(defaults.showUnknownMovieItems, true);
  assert.deepEqual(normalizeQueueTableOptions(null), defaults);
  const custom = normalizeQueueTableOptions({
    pageSize: 50,
    showUnknownSeriesItems: false,
    showUnknownMovieItems: true,
    columns: { size: true, protocol: false, unknownCol: true },
  });
  assert.equal(custom.pageSize, 50);
  assert.equal(custom.showUnknownSeriesItems, false);
  assert.equal(custom.showUnknownMovieItems, true);
  assert.equal(custom.columns.size, true);
  assert.equal(custom.columns.protocol, false);
  assert.equal(custom.columns.status, true);
});

test('queue protocol detection handles torrent, usenet, and minimal mocks', () => {
  assert.equal(queueClientProtocol({ settings: { implementation: 'qbittorrent' } }), 'torrent');
  assert.equal(queueClientProtocol({ settings: { implementation: 'sabnzbd' } }), 'usenet');
  assert.equal(queueClientProtocol({ settings: {} }), 'unknown');
});

test('queue status classification distinguishes errors, blocked imports, warnings, importing, and transfers', () => {
  assert.equal(classifyQueueStatus(sampleRow().item).icon, 'downloading');
  assert.equal(classifyQueueStatus(sampleRow({ item: { failed: true } }).item).severity, 'danger');
  const blocked = classifyQueueStatus(sampleRow({ item: { processing: 'blocked' }, download: { completed: true, status: 'completed' } }).item);
  assert.equal(blocked.icon, 'warning');
  assert.equal(blocked.hasWarning, true);
  const stalled = classifyQueueStatus(sampleRow({ download: { status: 'stalled', diagnostic: 'stalled' } }).item);
  assert.equal(stalled.icon, 'stalled');
  assert.equal(stalled.hasWarning, true);
  assert.equal(classifyQueueStatus(sampleRow({ item: { processing: 'importing' } }).item).icon, 'importing');
});

test('queue warnings exclude normal client stages even with a descriptive message', () => {
  const warnings = { ...defaultQueueActiveFilter(), preset: 'warnings' };
  for (const diagnostic of ['metadata', 'verifying', 'repairing', 'extracting', 'moving', 'post_processing']) {
    const row = sampleRow({ download: { diagnostic, message: 'Processing' } });
    assert.equal(classifyQueueStatus(row.item).hasWarning, false, diagnostic);
    assert.equal(matchesQueueRow(row, defaultQueueTableOptions(), warnings, [], ''), false, diagnostic);
  }
  for (const diagnostic of ['error', 'missing_files', 'stalled', 'dht_disabled', 'unknown_state', 'disk_full']) {
    const row = sampleRow({ download: { diagnostic } });
    assert.equal(matchesQueueRow(row, defaultQueueTableOptions(), warnings, [], ''), true, diagnostic);
  }
});

test('queue filtering respects showUnknownSeriesItems, showUnknownMovieItems, presets, and custom rules', () => {
  const tvKnown = sampleRow({ domain: 'tv' });
  const tvUnknown = sampleRow({ domain: 'tv', item: { receipt_id: null, association: null }, download: { name: 'Unknown.Show.S01E01', hash: 'b'.repeat(40) } });
  const mvUnknown = sampleRow({ domain: 'movies', protocol: 'usenet', clientId: 'client-2', clientName: 'SAB', item: { receipt_id: null, association: null }, download: { name: 'Unknown.Film.2025', hash: 'c'.repeat(40) } });
  const opts = { ...defaultQueueTableOptions(), showUnknownSeriesItems: false };
  const baseFilter = defaultQueueActiveFilter();

  assert.equal(matchesQueueRow(tvKnown, opts, baseFilter, [], ''), true);
  assert.equal(matchesQueueRow(tvUnknown, opts, baseFilter, [], ''), false);
  assert.equal(matchesQueueRow(mvUnknown, opts, baseFilter, [], ''), true);

  const hideMovies = { ...defaultQueueTableOptions(), showUnknownMovieItems: false };
  assert.equal(matchesQueueRow(mvUnknown, hideMovies, baseFilter, [], ''), false);
  assert.equal(matchesQueueRow(tvUnknown, hideMovies, baseFilter, [], ''), true);

  const custom = sanitizeQueueCustomFilters([
    { id: 'f1', name: 'Usenet movies', conditions: [{ field: 'protocol', operator: 'equals', value: 'usenet' }, { field: 'domain', operator: 'equals', value: 'movies' }] },
    { id: 'bad', name: '', conditions: [] },
  ]);
  assert.equal(custom.length, 1);
  const withCustom = { ...baseFilter, customFilterId: 'f1' };
  assert.equal(activeQueueFilterCount(withCustom), 1);
  assert.equal(matchesQueueRow(mvUnknown, defaultQueueTableOptions(), withCustom, custom, ''), true);
  assert.equal(matchesQueueRow(tvKnown, defaultQueueTableOptions(), withCustom, custom, ''), false);

  // Free-text search preserves API status matches (paused, downloading, stalled, failed) across unified scopes.
  const pausedRow = sampleRow({ download: { name: 'Quiet.S01E01', category: 'tv', status: 'paused', hash: 'e'.repeat(40) } });
  const failedRow = sampleRow({ item: { failed: true }, download: { name: 'Broken.S01E01', category: 'tv', status: 'completed', hash: 'f'.repeat(40) } });
  assert.equal(matchesQueueRow(pausedRow, defaultQueueTableOptions(), baseFilter, [], 'paused'), true);
  assert.equal(matchesQueueRow(tvKnown, defaultQueueTableOptions(), baseFilter, [], 'downloading'), true);
  assert.equal(matchesQueueRow(tvKnown, defaultQueueTableOptions(), baseFilter, [], 'paused'), false);
  assert.equal(matchesQueueRow(failedRow, defaultQueueTableOptions(), baseFilter, [], 'failed'), true);
});

test('sameQueueSnapshotGeneration detects snapshot replacement across pages', () => {
  const base = {
    target: { provider_id: 'c1', media_type: 'tv' },
    provider_revision: 3,
    observed_at: 1700000000,
    command_id: 'cmd-1',
    failed_at: null,
    refresh_error: null,
    items: [],
    total: 40,
    limit: 25,
    offset: 0,
  };
  assert.equal(sameQueueSnapshotGeneration(base, { ...base, offset: 25 }), true);
  assert.equal(sameQueueSnapshotGeneration(base, { ...base, command_id: 'cmd-2', offset: 25 }), false);
  assert.equal(sameQueueSnapshotGeneration(base, { ...base, observed_at: 1700000060, offset: 25 }), false);
  assert.equal(sameQueueSnapshotGeneration(base, { ...base, provider_revision: 4, offset: 25 }), false);
  assert.equal(sameQueueSnapshotGeneration(base, { ...base, total: 39, offset: 25 }), false);
  assert.equal(sameQueueSnapshotGeneration(base, { ...base, target: { provider_id: 'c1', media_type: 'movies' } }), false);
});

test('unified queue sorting orders across clients and domains cleanly', () => {
  const tv = sampleRow({ domain: 'tv', clientName: 'qBit', protocol: 'torrent', download: { name: 'Zeta.S01E01', progress: 0.2, size_bytes: 500 } });
  const mv = sampleRow({ domain: 'movies', clientName: 'Aria2', protocol: 'usenet', download: { name: 'Alpha.2024', progress: 0.9, size_bytes: 2000, hash: 'd'.repeat(40) } });
  assert.deepEqual(sortQueueRows([tv, mv], 'name', false).map(r => r.item.download.name), ['Alpha.2024', 'Zeta.S01E01']);
  assert.deepEqual(sortQueueRows([tv, mv], 'client', false).map(r => r.clientName), ['Aria2', 'qBit']);
  assert.deepEqual(sortQueueRows([tv, mv], 'progress', true).map(r => r.item.download.progress), [0.9, 0.2]);
  assert.deepEqual(sortQueueRows([tv, mv], 'size', true).map(r => r.item.download.size_bytes), [2000, 500]);
  assert.deepEqual(sortQueueRows([tv, mv], 'protocol', false).map(r => r.protocol), ['torrent', 'usenet']);
});

test('blocklist options, custom filters, quality description, and matching work across TV and Movies', () => {
  const defaults = defaultBlocklistTableOptions();
  assert.equal(defaults.pageSize, 25);
  const normalized = normalizeBlocklistTableOptions({ pageSize: 100, columns: { size: true, reason: false } });
  assert.equal(normalized.pageSize, 100);
  assert.equal(normalized.columns.size, true);
  assert.equal(normalized.columns.reason, false);
  assert.equal(normalized.columns.protocol, true);

  const tvEntry = {
    id: { receipt_id: '00000000-0000-4000-8000-000000000101' },
    origin: 'failed_download',
    target: { media_type: 'tv', series_id: 10, episode_ids: [101] },
    occurred_at: '2026-12-20T12:00:00Z',
    published_at: null,
    source_title: 'Harbor.S01E01.1080p.WEB-DL-BAD',
    protocol: 'torrent',
    size_bytes: 1_500_000_000,
    quality: { quality_id: 3, revision: { version: 2, real: 1, is_repack: true } },
    languages: [1],
    library_title: 'Harbor',
    episode_titles: ['Pilot'],
    language_names: ['English'],
    custom_formats: ['HDR'],
    failure: { manual: true, scope: 'title_from_indexer', indexer: 'Torznab Alpha' },
  };
  assert.equal(blocklistOriginLabel(tvEntry), 'Marked as failed');
  assert.equal(describeBlocklistQuality(tvEntry.quality), 'Quality #3 (v2, real 1, repack)');

  const filters = sanitizeBlocklistCustomFilters([
    { id: 'bf1', name: 'HDR torrents', conditions: [{ field: 'custom_formats', operator: 'contains', value: 'HDR' }, { field: 'protocol', operator: 'equals', value: 'torrent' }] },
  ]);
  assert.equal(matchesBlocklistEntry(tvEntry, 'torznab', 'failed_download', filters[0]), true);
  assert.equal(matchesBlocklistEntry(tvEntry, 'torznab', 'source_snapshot', filters[0]), false);
  assert.equal(matchesBlocklistEntry(tvEntry, 'absent', 'all', null), false);
  // Episode names are searchable, but must not change exact library-title comparisons.
  assert.equal(matchesBlocklistEntry(tvEntry, 'Pilot', 'all', {
    id: 'library', name: 'Harbor only',
    conditions: [{ field: 'library_title', operator: 'equals', value: 'Harbor' }],
  }), true);
});

test('historyEventIcon maps native and backup events to semantic icon specs', () => {
  const grab = describeEvent({
    origin: 'native_grab',
    receipt_id: 'r1',
    client_id: 'c1',
    client_revision: 1,
    target: { media_type: 'episode', id: 5 },
    hash: 'h1',
    title: 'Harbor.S01E05',
    command_id: null,
    policy_revision: null,
    observed_at: '2026-01-02T03:04:05Z',
    failed_at: null,
    indexer: 'Idx',
    client: 'qBit',
    target_name: null,
  });
  assert.equal(grab.receiptId, 'r1');
  assert.equal(grab.sourceTitle, 'Harbor.S01E05');
  assert.deepEqual(historyEventIcon(grab), { kind: 'grab', label: 'Grabbed', tone: 'info' });

  const backupImport = describeEvent({
    origin: 'source_snapshot',
    id: { application: 'radarr', fingerprint: 'f'.repeat(8), source_id: 2 },
    event_type: 'movie_folder_imported',
    source_event_type: 3,
    target: { media_type: 'movie', id: 9 },
    occurred_at: '2026-01-02T03:04:05Z',
    source_title: 'Arrival.2016.mkv',
    download_id: null,
    quality: null,
    languages: null,
    target_name: null,
  });
  assert.deepEqual(historyEventIcon(backupImport), { kind: 'import', label: 'Imported', tone: 'success' });
});
