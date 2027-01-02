import assert from 'node:assert/strict';
import test from 'node:test';
import { compareOffers, columns } from '../src/lib/release-order.ts';
import {
  MAX_CUSTOM_RELEASE_PRESETS,
  MAX_CUSTOM_RELEASE_STORAGE_CHARS,
  decodeCustomPresets,
  decodeIndexerFlags,
  evaluateCustomRule,
  matchReleaseHistory,
  matchesReleaseFilters,
  releaseLanguages,
  resolveReleaseProtocol,
  saveCustomReleaseFilters,
} from '../src/lib/release-filters.ts';

function makeOffer(overrides = {}) {
  return {
    indexer: 'Alpha',
    protocol: 'torrent',
    metadata: {
      title: 'Harbor.S01E01.1080p.WEB-DL-GRP',
      size_bytes: 2 * 1024 * 1024 * 1024,
      published_at: '2026-12-01T10:00:00Z',
      categories: [5030],
      seeders: 25,
      leechers: 2,
      peers: 27,
      languages: ['English'],
      ...(overrides.metadata ?? {}),
    },
    decision: {
      disposition: 'accept',
      target: null,
      reasons: [],
      not_before: null,
      quality_id: 3,
      indexer_flags: 0,
      parsed: {
        title: 'Harbor',
        year: 2024,
        numbering: null,
        quality_name: 'WEBDL-1080p',
        edition: null,
        revision: null,
        revision_marker: false,
        technical_start: null,
        languages: ['English'],
      },
      custom_formats: { format_ids: [], score: 0 },
      held_by: null,
      ...(overrides.decision ?? {}),
    },
    ...overrides,
    metadata: {
      title: 'Harbor.S01E01.1080p.WEB-DL-GRP',
      size_bytes: 2 * 1024 * 1024 * 1024,
      published_at: '2026-12-01T10:00:00Z',
      categories: [5030],
      seeders: 25,
      leechers: 2,
      peers: 27,
      languages: ['English'],
      ...(overrides.metadata ?? {}),
    },
    decision: {
      disposition: 'accept',
      target: null,
      reasons: [],
      not_before: null,
      quality_id: 3,
      indexer_flags: 0,
      parsed: {
        title: 'Harbor',
        year: 2024,
        numbering: null,
        quality_name: 'WEBDL-1080p',
        edition: null,
        revision: null,
        revision_marker: false,
        technical_start: null,
        languages: ['English'],
      },
      custom_formats: { format_ids: [], score: 0 },
      held_by: null,
      ...(overrides.decision ?? {}),
    },
  };
}

test('indexer flags decode TV and movie bitmasks distinctly', () => {
  assert.deepEqual(decodeIndexerFlags(1 | 8 | 256, 'tv'), ['Freeleech', 'Internal', 'Subtitles']);
  assert.deepEqual(decodeIndexerFlags(1 | 8 | 32 | 2048, 'movies'), [
    'Freeleech',
    'PTP Golden',
    'Internal',
    'Nuked',
  ]);
  assert.deepEqual(decodeIndexerFlags(0, 'tv'), []);
  assert.deepEqual(decodeIndexerFlags(undefined, 'movies'), []);
});

test('protocol, languages, and history helpers resolve accurately', () => {
  const usenet = makeOffer({ protocol: 'usenet', metadata: { seeders: null, leechers: null, peers: null, languages: ['French'] }, decision: { parsed: { languages: ['English', 'french'] } } });
  assert.equal(resolveReleaseProtocol(usenet), 'usenet');
  assert.deepEqual(releaseLanguages(usenet), ['English', 'french']);

  const inferredTorrent = makeOffer({ protocol: undefined, metadata: { seeders: 10, leechers: 1, peers: 11 } });
  assert.equal(resolveReleaseProtocol(inferredTorrent), 'torrent');

  const history = [
    { origin: 'native_grab', title: 'Harbor.S01E01.1080p.WEB-DL-GRP', observed_at: '2026-12-01T12:00:00Z' },
    { origin: 'native_failure', title: 'Harbor.S01E01.1080p.WEB-DL-GRP', failed_at: '2026-12-01T13:00:00Z', observed_at: '2026-12-01T12:00:00Z' },
    { origin: 'native_import', source: '/dl/Other.Release.mkv', destination: '/tv/Other.Release.mkv', imported_at: '2026-12-02T00:00:00Z' },
  ];
  // Failure takes priority over grab for the same release title.
  assert.equal(matchReleaseHistory('Harbor.S01E01.1080p.WEB-DL-GRP', history).status, 'failed');
  assert.equal(matchReleaseHistory('Other.Release', history).status, 'imported');
  assert.equal(matchReleaseHistory('Brand.New.Release', history).status, 'none');
});

test('columns include Protocol, Languages, Indexer flags, History, and Rejections and sort deterministically', () => {
  for (const col of ['Protocol', 'Languages', 'Score', 'Indexer flags', 'History', 'Rejections']) {
    assert.ok(columns.includes(col), `missing column ${col}`);
  }
  const history = [
    { origin: 'native_grab', title: 'B.Release', observed_at: '2026-12-01T12:00:00Z' },
  ];
  const a = makeOffer({ indexer: 'A', protocol: 'usenet', metadata: { title: 'A.Release', languages: ['Spanish'] }, decision: { disposition: 'reject', reasons: ['quality_not_allowed'], indexer_flags: 1, parsed: { languages: ['Spanish'] } } });
  const b = makeOffer({ indexer: 'B', protocol: 'torrent', metadata: { title: 'B.Release', languages: ['English'] }, decision: { disposition: 'accept', reasons: [], indexer_flags: 0, parsed: { languages: ['English'] } } });

  assert.deepEqual([a, b].sort((x, y) => compareOffers(x, y, 'Protocol')).map(r => r.indexer), ['B', 'A']);
  assert.deepEqual([a, b].sort((x, y) => compareOffers(x, y, 'Languages')).map(r => r.indexer), ['B', 'A']);
  assert.deepEqual([b, a].sort((x, y) => compareOffers(x, y, 'Indexer flags', { domain: 'tv' })).map(r => r.indexer), ['A', 'B']);
  assert.deepEqual([a, b].sort((x, y) => compareOffers(x, y, 'History', { history })).map(r => r.indexer), ['B', 'A']);
  assert.deepEqual([a, b].sort((x, y) => compareOffers(x, y, 'Rejections')).map(r => r.indexer), ['B', 'A']);
});

test('built-in filters and custom release rules evaluate AND/OR conditions and validate presets', () => {
  const freeleech = makeOffer({
    protocol: 'torrent',
    metadata: { title: 'Arrival.2016.2160p.REMUX-FL', size_bytes: 5000 * 1024 * 1024, seeders: 40 },
    decision: { indexer_flags: 1 | 32, custom_formats: { format_ids: [7], score: 250 }, parsed: { quality_name: 'Remux-2160p', languages: ['English'] } },
  });
  const hist = matchReleaseHistory(freeleech.metadata.title, []);
  const formats = new Map([[7, 'HDR10']]);

  assert.equal(
    matchesReleaseFilters(
      freeleech,
      {
        query: 'hdr10',
        disposition: 'accept',
        protocol: 'torrent',
        language: 'English',
        indexerFlag: 'Freeleech',
        history: 'none',
        customMatch: 'all',
        customRules: [
          { field: 'score', operator: 'gte', value: '200' },
          { field: 'seeders', operator: 'gte', value: '10' },
          { field: 'title', operator: 'not_contains', value: 'CAM' },
        ],
      },
      'movies',
      hist,
      formats,
    ),
    true,
  );

  assert.equal(
    evaluateCustomRule(freeleech, { field: 'score', operator: 'lte', value: '100' }, 'movies', hist),
    false,
  );

  const presets = decodeCustomPresets(
    JSON.stringify([
      { name: 'High Score', match: 'all', rules: [{ field: 'score', operator: 'gte', value: '100' }] },
      { name: 'Bad Field', match: 'all', rules: [{ field: 'evil', operator: 'equals', value: '1' }] },
      { name: 'high score', match: 'any', rules: [{ field: 'protocol', operator: 'equals', value: 'usenet' }] },
    ]),
  );
  assert.equal(presets.length, 1);
  assert.equal(presets[0].name, 'High Score');
});

test('history matching preserves dotted release groups like .NTb while stripping recognized media extensions', () => {
  const history = [
    { origin: 'native_import', source: '/downloads/Harbor.S01E01.1080p.WEB-DL.NTb.mkv', destination: '/tv/Harbor/S01E01.mkv', imported_at: '2026-12-01T12:00:00Z' },
  ];
  assert.equal(matchReleaseHistory('Harbor.S01E01.1080p.WEB-DL.NTb', history).status, 'imported');
  assert.equal(matchReleaseHistory('Harbor.S01E01.1080p.WEB-DL.GROUP', history).status, 'none');
});

test('saveCustomReleaseFilters rejects >24 presets and oversized payloads without corrupting storage', () => {
  const backing = new Map();
  const prev = globalThis.localStorage;
  globalThis.localStorage = {
    getItem: k => backing.get(k) ?? null,
    setItem: (k, v) => { backing.set(k, String(v)); },
    removeItem: k => { backing.delete(k); },
  };
  try {
    const valid24 = Array.from({ length: MAX_CUSTOM_RELEASE_PRESETS }, (_, i) => ({
      name: `Preset ${i + 1}`,
      match: 'all',
      rules: [{ field: 'title', operator: 'contains', value: `v${i}` }],
    }));
    assert.equal(saveCustomReleaseFilters(valid24), true);
    assert.equal(decodeCustomPresets(backing.get('hrrdarr.release-filters.v1')).length, MAX_CUSTOM_RELEASE_PRESETS);

    // 25th preset must be rejected instead of truncating the 24th.
    const over25 = [...valid24, { name: 'Preset 25', match: 'all', rules: [{ field: 'title', operator: 'contains', value: 'x' }] }];
    assert.equal(saveCustomReleaseFilters(over25), false);
    assert.equal(decodeCustomPresets(backing.get('hrrdarr.release-filters.v1')).length, MAX_CUSTOM_RELEASE_PRESETS);

    // Maximum UI-permitted payload (24 presets x 12 rules x 120-char values) saves AND reloads all 24 cleanly.
    const maxValid = Array.from({ length: MAX_CUSTOM_RELEASE_PRESETS }, (_, i) => ({
      name: `Max ${i + 1} ${'x'.repeat(50)}`,
      match: 'all',
      rules: Array.from({ length: 12 }, () => ({ field: 'title', operator: 'contains', value: 'a'.repeat(120) })),
    }));
    assert.ok(JSON.stringify(maxValid).length <= MAX_CUSTOM_RELEASE_STORAGE_CHARS);
    assert.equal(saveCustomReleaseFilters(maxValid), true);
    assert.equal(decodeCustomPresets(backing.get('hrrdarr.release-filters.v1')).length, MAX_CUSTOM_RELEASE_PRESETS);

    // Oversized serialized payload (> MAX_CUSTOM_RELEASE_STORAGE_CHARS) is rejected before writing.
    const oversized = Array.from({ length: MAX_CUSTOM_RELEASE_PRESETS }, (_, i) => ({
      name: `Huge ${i + 1}`,
      match: 'all',
      rules: Array.from({ length: 12 }, () => ({ field: 'title', operator: 'contains', value: 'z'.repeat(250) })),
    }));
    assert.ok(JSON.stringify(oversized).length > MAX_CUSTOM_RELEASE_STORAGE_CHARS);
    assert.equal(saveCustomReleaseFilters(oversized), false);
    // Existing 24 valid presets remain intact.
    assert.equal(decodeCustomPresets(backing.get('hrrdarr.release-filters.v1')).length, MAX_CUSTOM_RELEASE_PRESETS);
  } finally {
    if (prev === undefined) delete globalThis.localStorage;
    else globalThis.localStorage = prev;
  }
});
