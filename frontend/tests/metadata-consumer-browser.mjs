// Run after npm --prefix frontend run build. Fulfill the entire synthetic
// origin from the build directory and an in-memory API, without a proxy.
import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import { launchChromium } from './playwright.mjs';
import { exportMetadata } from './metadata-consumer-ui.mjs';
const browser = await launchChromium();
try {
  const page = await browser.newPage({ serviceWorkers: 'block', viewport: { width: 390, height: 844 } });
  page.setDefaultTimeout(6000);
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const origin = 'http://127.0.0.1';
  const writes = [];
  const saved = new Map();
  // The options each writer offers, with Sonarr's or Radarr's defaults (as the server lists them).
  const defaults = (domain, key) =>
    domain === 'tv'
      ? key === 'plex'
        ? { plex_match_file: true }
        : key === 'kodi'
          ? { series_metadata: true, series_episode_guide: false, series_url: false, episode_image_thumb: false, episode_metadata: true, series_images: true, season_images: true, episode_images: true }
          : { episode_metadata: true, series_images: true, season_images: true, episode_images: true }
      : key === 'mediabrowser'
        ? { movie_metadata: true }
        : key === 'kodi'
          ? { movie_metadata: true, movie_nfo: false, movie_metadata_language: 1, movie_url: false, collection_name: true, movie_images: true, certification_country: 'global' }
          : { movie_metadata: true, movie_images: true, certification_country: 'global' };
  for (const [domain, implementation] of [
    ['tv', 'plex'],
    ['movies', 'mediabrowser'],
  ])
    saved.set(
      domain,
      ['wdtv', 'roksbox', 'kodi', implementation].map((key) => ({
        implementation: key,
        revision: 1,
        enabled: false,
        episode_mappings: false,
        options: defaults(domain, key),
      })),
    );
  // One failed automatic write per domain, cleared by the retry endpoint.
  const jobs = new Map(
    ['tv', 'movies'].map((domain) => [
      domain,
      {
        pending: 0,
        failed: [
          {
            owner_id: 8,
            title: 'Title',
            error: 'metadata_file_user_owned',
            path: '/storage/' + domain + '/library/' + (domain === 'tv' ? 'tvshow.nfo' : 'movie.xml'),
            attempts: 0,
            updated_at: 1,
          },
        ],
      },
    ]),
  );
  const retries = [];
  const server = await import('node:http');
  const { once } = await import('node:events');
  const local = server.createServer({ requestTimeout: 10000, headersTimeout: 5000 }, async (req, res) => {
    const path = new URL(req.url, origin).pathname;
    const json = (data, status = 200) => {
      res.writeHead(status, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify(data));
    };
    const [, , , domain, kind, implementation, action] = path.split('/');
    const tv = domain === 'tv';
    const pageOf = (...items) => ({ items, total: items.length, offset: 0, limit: 25 });
    const root = '/storage/' + domain;
    if (domain === 'episodes')
      return json(pageOf({ id: 17, series_id: 8, season: 1, number: 1, title: 'Pilot', has_file: true }));
    if (!saved.has(domain)) return json({}, 404);
    if (kind === 'languages' && !tv)
      return json([{value: -2, label:'Original'}, {value:-1, label:'Any'}, {value:0, label:'Unknown'}, {value:1,label:'English'}, {value:9,label:'Icelandic'}]);
    if (kind === 'root-folders') return json(pageOf({ media_type: domain, id: 11, path: root }, { media_type: domain, id: 12, path: root + "2" }));
    if (kind === 'series' || !kind)
      return json(
        pageOf({
          media_type: domain,
          id: 8,
          path: root + '/library',
          title: 'Title',
          year: 2024,
          tag_ids: [],
          settings: {},
          seasons: [],
          // The successful companion exports below need a media file.
          statistics: { file_count: 1, known_size_file_count: 0, size_on_disk: 0 },
        }, { media_type: domain, id: 9, path: root + '/Empty', title: 'Empty', year: 2021, settings: {}, tag_ids: [], seasons: [], statistics: { file_count: 0 } }),
      );
    if (kind !== 'metadata-consumers') return json({}, 404);
    const consumers = saved.get(domain);
    if (req.method === 'GET') return json({ consumers, jobs: jobs.get(domain) });
    const setting = consumers.find((row) => row.implementation === implementation);
    if (!setting && implementation !== 'retry') return json({}, 404);
    const chunks = [];
    let size = 0;
    for await (const chunk of req) {
      size += chunk.length;
      if (size > 4096) return json({}, 413);
      chunks.push(chunk);
    }
    let input;
    try {
      input = JSON.parse(Buffer.concat(chunks).toString());
    } catch {
      return json({}, 400);
    }

    if (implementation === 'retry' && req.method === 'POST') {
      retries.push([domain, input]);
      const state = jobs.get(domain);
      const retried = state.failed.filter((row) => input.owner_id === undefined || row.owner_id === input.owner_id);
      state.failed = state.failed.filter((row) => !retried.includes(row));
      state.pending += retried.length;
      return json({ retried: retried.length });
    }
    if (req.method === 'PUT') {
      writes.push([domain, 'settings', input]);
      Object.assign(setting, input, {
        options: { ...setting.options, ...input.options },
        revision: setting.revision + 1,
      });
      return json(setting);
    }
    const target = action === 'write' ? input.target : input;
    const primary = implementation === 'kodi' && !target?.episode_id && !target?.use_movie_filename;
    const file_name = primary
      ? tv
        ? 'tvshow.nfo'
        : 'movie.nfo'
      : implementation === 'plex'
        ? '.plexmatch'
        : implementation === 'mediabrowser'
          ? 'movie.xml'
          : (tv ? 'Season 01/Pilot' : 'Film') + (implementation === 'kodi' ? '.nfo' : '.xml');
    const proof = domain + '-' + implementation + '-proof';
    if (action === 'preview') {
      if (input.library_id !== 8 || input.root_folder_id !== 11 || input.revision !== setting.revision)
        return json({}, 409);
      if (implementation === 'mediabrowser' && !setting.options.movie_metadata)
        return json({ error: { code: 'metadata_option_disabled', message: 'metadata_option_disabled' } }, 409);
      return json({
        proof,
        file_name,
        unchanged: writes.some(([d, k]) => d === domain && k === 'file'),
        content: '<sample>Metadata & preview</sample>',
      });
    }
    if (action === 'write') {
      writes.push([domain, 'file', input]);
      return json({ file_name, created: true });
    }
    return json({}, 404);
  });
  local.maxConnections = 32;
  local.listen(0, '127.0.0.1');
  await once(local, 'listening');
  try {
    const site = 'http://127.0.0.1:' + local.address().port;
    const guards = new Map();
    await page.route('**/*', async (route) => {
      const url = new URL(route.request().url());
      if (url.origin !== site) return route.abort();
      if (url.pathname.includes('/metadata-consumers')) {
        // Observe the guard before the response can clear the in-flight state.
        const action = url.pathname.split('/').at(-1);
        if (!guards.has(action)) guards.set(action, await page.evaluate(() =>
          !window.dispatchEvent(new Event('beforeunload', { cancelable: true }))));
      }
      if (url.pathname.startsWith('/api/')) return route.continue();
      if (url.pathname === '/' || /^\/assets\/[A-Za-z0-9_.-]+$/.test(url.pathname)) {
        return route.fulfill({
          path: fileURLToPath(
            new URL('../dist' + (url.pathname === '/' ? '/index.html' : url.pathname), import.meta.url),
          ),
        });
      }
      return route.fulfill({ status: 404, body: '' });
    });
    await page.goto(site + '/#/settings/metadata');
    // A failed automatic write is listed with its reason and path, and can be queued again.
    {
      const writesRegion = page.getByRole('region', { name: 'Automatic writes' });
      await writesRegion.getByText('0 titles queued · 1 failed').waitFor();
      await writesRegion.getByText('A file you created or edited is at this path.', { exact: false }).waitFor();
      await writesRegion.getByText('/storage/tv/library/tvshow.nfo').waitFor();
      await writesRegion.getByRole('button', { name: 'Retry Title' }).click();
      await page.getByText('1 queued again. Writes run when the library is idle.').waitFor();
      await writesRegion.getByText('1 title queued').waitFor();
      assert.equal(await writesRegion.getByRole('button', { name: 'Retry all failed writes' }).count(), 0);
      assert.deepEqual(retries.splice(0), [['tv', { owner_id: 8 }]]);
    }
    for (const category of ['tv', 'movies']) {
      for (const { implementation } of saved.get(category)) {
        const result = await exportMetadata(
          page,
          { category, id: 8, root: '/storage/' + category },
          implementation,
        );
        assert.equal(result.content, '<sample>Metadata & preview</sample>');
        assert.equal(await page.locator('pre sample').count(), 0);
        assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
        assert.deepEqual(writes.splice(0), [
          [
            category,
            'settings',
            {
              revision: 1,
              enabled: true,
              episode_mappings: implementation === 'plex',
              options: defaults(category, implementation),
            },
          ],
          [
            category,
            'file',
            {
              target: {
                library_id: 8,
                root_folder_id: 11,
                revision: 2,
                ...(category === 'tv' && implementation !== 'plex' ? { episode_id: 17 } : {}),
                ...(category === 'movies' && implementation === 'kodi' ? { use_movie_filename: true } : {}),
              },
              proof: category + '-' + implementation + '-proof',
            },
          ],
        ]);
      }
    }
    // Only companion documents require the movie file. A similarly named root is not its parent.
    {
      const panel = page.getByRole('region', { name: 'Metadata files' });
      const label = (name) => panel.getByLabel(name, { exact: true });
      const preview = panel.getByRole('button', { name: 'Preview metadata file', exact: true });
      for (const writer of ['Roksbox', 'WDTV', 'Kodi']) {
        await panel.getByRole('button', { name: writer, exact: true }).click();
        await panel.getByRole('heading', { name: writer + ' for movies' }).waitFor();
        await panel.getByRole('combobox', { name: 'Library title', exact: true }).selectOption('9');
        await panel.getByRole('combobox', { name: 'Parent library root', exact: true }).selectOption('11');
        if (writer === 'Kodi') {
          assert.equal(await preview.isEnabled(), true);
          await label('Use movie filename for the NFO').check();
        }
        await panel.getByText(writer + ' names this document after the movie file. Empty (2021) has no file yet. Import one first.').waitFor();
        assert.equal(await preview.isDisabled(), true);
        await panel.getByRole('combobox', { name: 'Library title', exact: true }).selectOption('8');
        await panel.getByRole('combobox', { name: 'Parent library root', exact: true }).selectOption('12');
        await panel.getByText("The title's folder is not directly inside /storage/movies2. Choose /storage/movies.").waitFor();
        assert.equal(await preview.isDisabled(), true);
        await panel.getByRole('combobox', { name: 'Parent library root', exact: true }).selectOption('11');
        assert.equal(await preview.isEnabled(), true);
      }
    }
    // Writer options: only the selected writer's are listed, a change marks the form unsaved, the
    // saved revision carries it, and a preview of a document the options turn off says so.
    {
      const panel = page.getByRole('region', { name: 'Metadata files' });
      const label = (name) => panel.getByLabel(name, { exact: true });
      await panel.getByRole('button', { name: 'Kodi', exact: true }).click();
      await panel.getByRole('heading', { name: 'Kodi for movies' }).waitFor();
      assert.equal(await label('Series images').count(), 0);
      assert.equal(await label('Add the collection name').isChecked(), true);
      const language = panel.getByRole('combobox', {name:'Movie metadata language',exact:true});
      assert.deepEqual(await language.locator('option').allTextContents(), ['Original','English','Icelandic']);
      await language.selectOption('9');
      await panel.getByRole('combobox', {name:'Certification country',exact:true}).selectOption('gb');
      await label('Name the document movie.nfo').check();
      await label('Add the collection name').uncheck();
      await panel.getByText('Revision 2 · Unsaved changes').waitFor();
      await panel.getByRole('button', { name: 'Save metadata settings', exact: true }).click();
      await panel.getByText('Metadata settings saved.').waitFor();
      await panel.getByText('Revision 3', { exact: true }).waitFor();
      assert.deepEqual(writes.splice(0), [
        [
          'movies',
          'settings',
          {
            revision: 2,
            enabled: true,
            episode_mappings: false,
            options: { ...defaults('movies', 'kodi'), movie_metadata_language: 9, certification_country: 'gb', movie_nfo: true, collection_name: false },
          },
        ],
      ]);
      await panel.getByRole('button', { name: 'Media Browser', exact: true }).click();
      await panel.getByRole('heading', { name: 'Media Browser for movies' }).waitFor();
      await label('Movie metadata').uncheck();
      await panel.getByRole('button', { name: 'Save metadata settings', exact: true }).click();
      await panel.getByText('Metadata settings saved.').waitFor();
      await panel.getByRole('combobox', { name: 'Library title', exact: true }).selectOption('8');
      await panel.getByRole('combobox', { name: 'Parent library root', exact: true }).selectOption({ label: '/storage/movies' });
      await panel.getByRole('button', { name: 'Preview metadata file', exact: true }).click();
      await panel.getByText("This writer's options turn that file off.").waitFor();
      assert.doesNotMatch(await panel.getByRole('alert').innerText(), /metadata_option_disabled/);
      await panel.getByText('Technical details').click();
      await panel.getByText('metadata_option_disabled', { exact: true }).waitFor();
      writes.splice(0);
    }
    {
      const panel = page.getByRole('region',{name:'Metadata files'});
      await panel.getByRole('button',{name:'TV',exact:true}).click();
      await panel.getByRole('button',{name:'Kodi',exact:true}).click();
      await panel.getByRole('heading',{name:'Kodi for TV'}).waitFor();
      await panel.getByLabel('Season images',{exact:true}).uncheck();
      await panel.getByLabel('Episode images',{exact:true}).uncheck();
      await panel.getByLabel('Add the episode image URL to the NFO').check();
      await panel.getByRole('button',{name:'Save metadata settings'}).click();
      await panel.getByText('Metadata settings saved.').waitFor();
      assert.deepEqual(writes.splice(0)[0][2].options, {
        ...defaults('tv','kodi'), season_images:false, episode_images:false, episode_image_thumb:true,
      });
    }
    assert.deepEqual(errors, []);
    assert.equal(guards.get('metadata-consumers'), false, 'initial read');
    assert.equal(guards.get('preview'), false, 'read-only preview');
    assert.equal(guards.get('retry'), true, 'requeue write');
    console.log(
      'PASS mobile metadata settings, writer options, failed automatic writes and retry, escaped preview, lost acknowledgements and unchanged file readback',
    );
  } finally {
    local.close();
    local.closeAllConnections();
  }
} finally {
  await browser.close();
}
