// Run from frontend with node tests/ranked-releases-browser.mjs.
import assert from 'node:assert/strict';
import { createServer } from 'vite';
import { launchChromium } from './playwright.mjs';
import { randomUUID } from 'node:crypto';

const server = await createServer({
  server: { port: 0, hmr: false },
  plugins: [
    {
      name: 'release-panel-fixture',
      resolveId(id) {
        if (id === '/panel.js') return id;
      },
      load(id) {
        if (id === '/panel.js') {
          return `
            import {mount} from 'svelte';
            import Panel from '/src/lib/ReleaseSearchPanel.svelte';
            mount(Panel,{target:document.body,props:{target:{media_type:location.hash.slice(1),id:1},label:'Fixture',onsettings(){}}});
          `;
        }
      },
    },
  ],
});

let browser;
try {
  await server.listen();
  browser = await launchChromium();
  for (const media of ['episode', 'movie']) {
    const page = await browser.newPage();
    page.setDefaultTimeout(8000);
    const pageErrors = [];
    page.on('pageerror', e => pageErrors.push(e.message));

    const providers = [
      { id: randomUUID(), name: 'Alpha', revision: 1, enabled: true, settings: { implementation: 'newznab', tv: { enable_interactive_search: true, enable_automatic_search: true }, movies: { enable_interactive_search: true, enable_automatic_search: true } } },
      { id: randomUUID(), name: 'Beta', revision: 1, enabled: true, settings: { implementation: 'torznab', tv: { enable_interactive_search: true, enable_automatic_search: true }, movies: { enable_interactive_search: true, enable_automatic_search: true } } },
      { id: randomUUID(), name: 'Disabled', revision: 1, enabled: true, settings: { implementation: 'newznab', tv: { enable_interactive_search: false, enable_automatic_search: false }, movies: { enable_interactive_search: false, enable_automatic_search: false } } },
    ];
    const commands = new Map();
    const createdInputs = [];
    const list = items => ({ items, limit: 25, total: items.length, offset: 0 });

    await page.route('**/fixture', r =>
      r.fulfill({ contentType: 'text/html', body: '<body><script type="module" src="/panel.js"></script></body>' }),
    );
    await page.route('**/api/v1/**', r => {
      const req = r.request();
      const url = new URL(req.url());
      const path = url.pathname;
      const reply = json => r.fulfill({ json });
      if (path.endsWith('/custom-formats')) return reply([{ id: 4, name: 'Repack/Proper' }]);
      if (path.endsWith('/history')) {
        return reply(
          list([
            {
              origin: 'native_grab',
              title: 'Original',
              observed_at: '2026-12-01T10:00:00Z',
              receipt_id: randomUUID(),
              client_id: randomUUID(),
              client_revision: 1,
              target: { media_type: media, id: 1 },
              hash: 'a'.repeat(40),
              command_id: null,
              policy_revision: null,
              failed_at: null,
              can_mark_failed: false,
              vanished: false,
              released: false,
              indexer: 'Alpha',
              client: null,
              target_name: null,
              release_facts: { quality: null, languages: null, custom_formats: null, release_group: null },
            },
          ]),
        );
      }
      if (path.endsWith('/providers')) {
        const offset = Number(url.searchParams.get('offset'));
        return reply({ items: providers.slice(offset, offset + 25), total: 3, offset, limit: 25 });
      }
      if (path.endsWith('/commands')) {
        if (req.method() === 'GET') return reply(list([...commands.values()]));
        const input = req.postDataJSON();
        createdInputs.push(input);
        const id = input.request_id;
        const provider = providers.find(p => p.id === input.indexer_id) ?? providers[0];
        const command = {
          ...input,
          id,
          source: {
            media_type: media === 'episode' ? 'tv' : 'movies',
            indexer_id: provider.id,
            indexer_revision: provider.revision,
            selection_kind: 'default',
            client_id: null,
            client_revision: null,
          },
          indexer_name: input.indexer_id ? provider.name : 'Alpha',
          status: 'succeeded',
          attempts: 1,
          created_at: 1700000000,
          fetch_complete: true,
          fetched: 2,
          error_code: null,
          selected_candidate_id: null,
          selected_candidate_status: null,
          selected_candidate_error_code: null,
          selected_candidate_reasons: [],
          selected_client_id: null,
          selected_client_name: null,
          selected_client_attempts: [],
        };
        commands.set(id, command);
        return reply(command);
      }
      if (path.endsWith('/results')) {
        const id = path.split('/').at(-2);
        return reply(
          list([
            {
              id: randomUUID(),
              command_id: id,
              indexer_id: providers[1].id,
              indexer_name: 'Beta',
              protocol: 'torrent',
              expires_at: 2100000000,
              selected_candidate_id: null,
              metadata: {
                title: 'Repack',
                published_at: '2026-12-01T12:00:00Z',
                size_bytes: 2147483648,
                categories: [5030],
                seeders: 18,
                leechers: 2,
                peers: 20,
                languages: ['English'],
              },
              decision: {
                disposition: 'accept',
                target: null,
                reasons: [],
                not_before: null,
                quality_id: 3,
                indexer_flags: 1,
                parsed: { title: 'Fixture', year: null, numbering: null, quality_name: 'WEBDL-1080p', edition: null, revision: null, revision_marker: false, technical_start: null, languages: ['English'] },
                custom_formats: { format_ids: [4], score: 100 },
                preference: [[[1, 0, 1, 100], true, 0, 0, 0], ''],
              },
            },
            {
              id: randomUUID(),
              command_id: id,
              indexer_id: providers[0].id,
              indexer_name: 'Alpha',
              protocol: 'usenet',
              expires_at: 2100000000,
              selected_candidate_id: null,
              metadata: {
                title: 'Original',
                published_at: '2026-11-29T12:00:00Z',
                size_bytes: 1073741824,
                categories: [5030],
                seeders: null,
                leechers: null,
                peers: null,
                languages: ['French'],
              },
              decision: {
                disposition: 'reject',
                target: null,
                reasons: ['quality_not_allowed'],
                not_before: null,
                quality_id: 5,
                indexer_flags: 0,
                parsed: { title: 'Fixture', year: null, numbering: null, quality_name: 'HDTV-720p', edition: null, revision: null, revision_marker: false, technical_start: null, languages: ['French'] },
                custom_formats: { format_ids: [], score: 0 },
                preference: [[[1, 0, 1, 0], true, 0, 0, 0], ''],
              },
            },
          ]),
        );
      }
      return reply(commands.get(path.split('/').at(-1)));
    });

    await page.goto(server.resolvedUrls.local[0] + 'fixture#' + media);
    const panel = page.getByRole('region', { name: 'Release search', exact: true });
    // Auto-runs interactive search across all enabled indexers on open (no Review only split).
    await panel.getByText('Repack/Proper').waitFor();
    assert.equal(await panel.getByRole('heading', { name: 'Review only' }).count(), 0);
    assert.equal(createdInputs.length, 1);
    assert.equal(createdInputs[0].mode, 'interactive');
    assert.equal(createdInputs[0].indexer_id, undefined);
    assert.equal(createdInputs[0].indexers, undefined);
    // Automatic multi-indexer search is enabled for All enabled indexers.
    assert.equal(await panel.getByRole('button', { name: 'Search and download best match', exact: true }).isEnabled(), true);
    assert.deepEqual(await panel.locator('tbody td:first-child strong').allTextContents(), ['Repack', 'Original']);

    // Verify new columns and accessible rejection popover.
    await panel.getByRole('cell', { name: 'Freeleech' }).waitFor();
    await panel.getByRole('cell', { name: /Grabbed/ }).waitFor();
    const rejBtn = panel.getByRole('button', { name: 'Rejection details for Original', exact: true });
    await rejBtn.click();
    await panel.getByRole('region', { name: 'Rejection reasons for Original', exact: true }).getByText(/quality_not_allowed/).waitFor();
    await page.keyboard.press('Escape');
    assert.equal(await panel.getByRole('region', { name: 'Rejection reasons for Original', exact: true }).count(), 0);

    // Sort by Score (desc then asc) and Title.
    await panel.getByRole('columnheader', { name: 'Score' }).getByRole('button').click();
    await panel.getByRole('columnheader', { name: /Score/ }).getByRole('button').click();
    assert.deepEqual(await panel.locator('tbody td:first-child strong').allTextContents(), ['Original', 'Repack']);
    await panel.getByLabel('Sort releases by').selectOption('Title');
    assert.deepEqual(await panel.locator('tbody td:first-child strong').allTextContents(), ['Original', 'Repack']);

    // Filter by Protocol, Language, Indexer flag, and Decision.
    await panel.getByLabel('Protocol', { exact: true }).selectOption('torrent');
    assert.deepEqual(await panel.locator('tbody td:first-child strong').allTextContents(), ['Repack']);
    await panel.getByLabel('Protocol', { exact: true }).selectOption('');
    await panel.getByLabel('Filter releases').fill('rePACK');
    assert.deepEqual(await panel.locator('tbody td:first-child strong').allTextContents(), ['Repack']);
    await panel.getByLabel('Decision', { exact: true }).selectOption('reject');
    await panel.getByText('No releases match these filters.').waitFor();

    assert.deepEqual(pageErrors, []);
    await page.close();
  }
} finally {
  await browser?.close();
  await server.close();
}
