import assert from 'node:assert/strict';
import test from 'node:test';
import { createServer } from 'vite';
import { previewSnapshot } from '../src/lib/api.ts';

test('snapshot preview sends the original bytes and never applies changes', async t => {
  const file = new Blob(['SQLite format 3']);
  const fetch = t.mock.method(globalThis, 'fetch', async () => Response.json({ error: 'invalid snapshot' }, { status: 400 }));
  for (const application of ['sonarr', 'radarr']) {
    const result = await previewSnapshot(application, file, application === 'sonarr');
    assert.equal(result.error, 'invalid snapshot');
    const [path, init] = fetch.mock.calls.at(-1).arguments;
    const url = new URL(path, 'https://example.org');
    assert.equal(url.pathname, '/api/v1/migrations');
    assert.deepEqual(Object.fromEntries(url.searchParams), { application, dry_run: 'true', import_providers: String(application === 'sonarr') });
    assert.equal(init.method, 'POST');
    assert.equal(new Headers(init.headers).get('content-type'), 'application/octet-stream');
    assert.equal(init.body, file);
  }
  assert.equal((await previewSnapshot('sonarr', new Blob(), false)).ok, false);
  assert.equal(fetch.mock.callCount(), 2);
});

test('dry run shows aggregate totals separately from each unsupported entry and provider conflict', async t => {
  const server = await createServer({ server: { middlewareMode: true, hmr: false }, appType: 'custom' });
  t.after(() => server.close());
  const { render } = await server.ssrLoadModule('svelte/server');
  const { default: Report } = await server.ssrLoadModule('/src/lib/SnapshotReport.svelte');
  const report = {
    application: 'radarr', schema_version: 243, fingerprint: 'abc123', applied: false, dry_run: true,
    mapped: 12, duplicates: 8, metadata_backfilled: 7, conflicts: 3, missing_file_records: 5,
    policy: 'Existing records are retained.',
    unsupported: ['Notifications', 'ImportLists', 'NamingConfig', 'UnknownSettings'].map((table, i) => ({ table, rows: i + 1, columns: ['Field' + i, '<unknown>'] })),
    provider_conflicts: [{ table: 'Indexers', source_id: 42, reason: 'ambiguous', candidates: 2, blocking: true }],
  };
  const text = render(Report, { props: { report } }).body.replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ');
  assert.match(text, /Mapped 12 .*Duplicates 8 .*Metadata backfilled 7 .*Blocking conflicts 3 .*Missing file records 5 .*Unsupported entries 4/);
  for (const { table, rows, columns } of report.unsupported) {
    assert.ok(text.includes(`${table} ${rows} ${columns[0]}, &lt;unknown>`), text);
  }
  assert.match(text, /Indexers 42 ambiguous 2 Yes/);
  assert.ok(text.includes(report.policy));
});
