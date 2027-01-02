import { watchConfirms } from './playwright.mjs';
// First run of a real server through the setup wizard, up to a title added with its defaults.
// Run after a frontend build with HRRDARR_TEST_BINARY set to a debug build. Peers are loopback only.
import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { cp, mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { startPeers } from './automation-fixture.mjs';
import { withInstalledServer } from './installed-loopback.mjs';
import { launchChromium } from './playwright.mjs';
import { optionalScreenshotDir } from './screenshots.mjs';

process.umask(0o077);
const root = await mkdtemp(join(tmpdir(), 'hrr-setup-'));
const executable = join(root, 'hrrdarr'), database = join(root, 'library.db');
const key = randomBytes(32).toString('hex'), password = randomBytes(24).toString('hex');
const shots = await optionalScreenshotDir();
let peers, browser, phase = 'prepare', leaked = false;
const step = name => { phase = name; console.log(name); };
const inspect = text => { if ([key, password, peers?.password].some(secret => secret && text.includes(secret))) leaked = true; };

try {
  await cp(process.env.HRRDARR_TEST_BINARY ?? new URL('../../target/debug/hrrdarr', import.meta.url), executable);
  await cp(new URL('../dist', import.meta.url), join(root, 'web'), { recursive: true });
  peers = await startPeers(root);
  browser = await launchChromium();
  await withInstalledServer({ root, executable, database, key, inspect, metadata: peers.url + '/' }, async origin => {
    const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
    page.setDefaultTimeout(12_000);
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    page.on('console', message => inspect(message.text()));
    const button = name => page.getByRole('button', { name, exact: true });
    const field = name => page.getByLabel(name, { exact: true });
    const choice = name => page.getByRole('combobox', { name, exact: true }).locator('option:checked');
    const heading = name => page.getByRole('heading', { level: 1, name, exact: true }).waitFor();
    const alert = text => page.getByRole('alert').filter({ hasText: text }).waitFor();
    const shot = name => shots ? page.screenshot({ path: join(shots, name + '.png'), fullPage: true }) : undefined;
    const read = path => page.evaluate(async path => (await fetch(path, { headers: { 'X-CSRF-Token': localStorage.getItem('hrrdarr.session-proof') } })).json(), path);

    step('sign up and land in the wizard');
    await page.goto(origin + '/');
    await field('Setup token').fill((await readFile(database + '.setup', 'utf8')).trim());
    await field('Administrator username').fill('owner');
    await field('New password').fill(password);
    await button('Create administrator').click();
    await heading('Where is your media?');

    step('explain an unusable folder, then browse to a real one');
    await button('Continue').click();
    await alert('Choose a folder for TV, movies or both.');
    await field('TV folder').fill(join(root, 'absent'));
    await field('Movies folder').fill(join(root, 'movies'));
    await button('Continue').click();
    await alert('It must already exist');
    assert.equal(await field('TV folder').getAttribute('aria-invalid'), 'true');
    await field('TV folder').fill(root);
    await button('Browse for the TV folder').click();
    await button('tv').click();
    await page.locator('.browser code').filter({ hasText: join(root, 'tv') }).waitFor();
    await shot('1-folders');
    await button('Use this folder').click();
    assert.equal(await field('TV folder').inputValue(), join(root, 'tv'));
    // The movie folder was saved by the first attempt. Continuing must not call it a duplicate.
    await button('Continue').click();

    step('start from the recommended quality');
    await heading('What quality do you want?');
    for (const name of ['TV quality', 'Movies quality']) {
      assert.match(await choice(name).textContent(), /recommended/);
    }
    await shot('2-quality');
    await button('Continue').click();

    step('refuse to store a client that cannot connect');
    await heading('Connect a download client');
    for (const [kind, address] of [['transmission', '9091/transmission'], ['sabnzbd', '8080/sabnzbd'], ['nzbget', '6789'], ['qbittorrent', '8080']]) {
      await page.getByRole('combobox', { name: /^Client/ }).selectOption(kind);
      assert.equal(await field('Address').inputValue(), `http://127.0.0.1:${address}`);
    }
    await field('Address').fill('http://127.0.0.1:9');
    await button('Test and save').click();
    await alert('No answer from qBittorrent at http://127.0.0.1:9. Check that it is running');
    await alert('Nothing was saved.');
    assert.equal((await read('/api/v1/providers')).total, 0);
    await shot('3-client-error');
    await field('Address').fill(peers.url);
    await field('Username').fill('fixture');
    await field('Password').fill(peers.password);
    await button('Test and save').click();
    await page.getByText('Connected: qBittorrent').waitFor();
    await shot('3-client');
    await button('Continue').click();

    step('add an indexer and its release checks');
    await heading('Add an indexer');
    await field('Feed address').fill(peers.url + '/torznab');
    await field('API key').fill(peers.password);
    await button('Test and save').click();
    await page.getByText('Added: Torznab').waitFor();
    await button('Continue').waitFor();
    await shot('4-indexer');
    await button('Continue').click();
    await heading('You’re set up');
    await page.getByText('will download new releases as they appear').waitFor();
    await shot('5-finish');
    const schedules = await read('/api/v1/rss/schedules');
    assert.deepEqual(schedules.map(s => [s.target.media_type, s.enabled, s.interval_seconds]).sort(), [['movies', true, 900], ['tv', true, 900]]);
    const providers = (await read('/api/v1/providers')).items;
    assert.ok(providers.length === 2 && providers.every(provider => provider.enabled && provider.has_credentials));

    step('add a series using nothing but the saved defaults');
    await button('Add a series').click();
    await field('Search catalogue').fill('tvdb:203');
    await button('Search').click();
    await page.getByRole('button', { name: /^Search series 203 / }).click();
    const target = join(root, 'tv', 'Search series 203');
    await page.waitForFunction(path => [...document.querySelectorAll('input')].some(input => input.value === path), target);
    await choice('Quality profile for new title').filter({ hasText: 'HD - 720p/1080p' }).waitFor({ state: 'attached' });
    assert.ok(await field('Create folder if missing').isChecked());
    await shot('6-add');
    await button('Add to library').click();
    await page.getByRole('article', { name: 'Library detail' }).getByRole('heading', { name: 'Search series 203', exact: true }).waitFor();
    assert.ok((await stat(target)).isDirectory());
    const added = (await read('/api/v1/tv/series')).items[0];
    assert.equal(added.settings.profile_name, 'HD - 720p/1080p');

    step('connect files to a title: on request for a series, on adding for a movie');
    const scan = button('Scan folder for files');
    await page.getByText('Scan finished. Nothing new was found.').waitFor();
    await writeFile(join(target, 'Search.series.203.S01E01.1080p.WEB-DL.mkv'), 'fixture media');
    // A same-title detail reload must keep the in-flight scan and its eventual file count.
    const holdScan = Promise.withResolvers();
    await page.route('**/api/v1/tv/rescan-commands', async route => {
      await holdScan.promise;
      await route.continue();
    }, { times: 1 });
    // Keep the real file commit but simulate a retry reporting only its final attempt.
    await page.route('**/api/v1/tv/rescan-commands/*', async route => {
      const response = await route.fetch();
      const command = await response.json();
      if (command.status === 'succeeded') {
        await route.fulfill({ response, json: { ...command, attempts: 2, files_adopted: 0, files_removed: 0 } });
      } else await route.fulfill({ response });
    });
    await scan.click();
    try {
      await page.getByText('Requesting a scan…').waitFor();
      await button(added.monitored ? 'Unmonitor series' : 'Monitor series').click();
      await button(added.monitored ? 'Monitor series' : 'Unmonitor series').waitFor();
      assert.equal(await page.getByText('Requesting a scan…').count(), 1);
    } finally { holdScan.resolve(); }
    await page.getByText('Scan finished after a retry.').waitFor();
    await page.getByText(/^1 associated file\b/).waitFor();
    assert.equal((await read('/api/v1/tv/series')).items[0].statistics.file_count, 1);
    await button('Refresh library').click();
    await page.getByText('Refresh library only reloads the list.', { exact: false }).waitFor();
    const film = join(root, 'movies', 'Search movie 203 (2030)');
    await mkdir(film);
    await writeFile(join(film, 'Search.movie.203.2030.1080p.WEB-DL.mkv'), 'fixture media');
    await page.goto(origin + '/#/add/movies');
    await page.getByRole('textbox', { name: 'Search catalogue' }).fill('tmdb:203');
    await button('Search').click();
    await page.locator('.lookup-results').getByRole('button', { name: /^Search movie 203/ }).click();
    await page.waitForFunction(path => [...document.querySelectorAll('input')].some(input => input.value === path), film);
    await button('Add to library').click();
    await page.getByText('Scan finished. 1 file added to the library.').waitFor();
    assert.equal((await read('/api/v1/movies')).items[0].statistics.file_count, 1);

    step('a folder cannot be used while another one is still opening');
    await page.goto(origin + '/#/setup');
    await heading('Where is your media?');
    await button('Browse for the TV folder').click();
    await page.locator('.browser code').filter({ hasText: join(root, 'tv') }).waitFor();
    const hold = async (pattern) => {
      let release;
      const gate = new Promise(resolve => { release = resolve; });
      await page.route(pattern, async route => { await gate; await route.continue(); });
      return release;
    };
    const openUp = await hold('**/api/v1/filesystem?*');
    await page.getByRole('button', { name: '↑ Up' }).click();
    assert.ok(await button('Use this folder').isDisabled());
    openUp();
    await page.waitForFunction(() => [...document.querySelectorAll('button')].some(b => b.textContent === 'Use this folder' && !b.disabled));

    step('a late default for a series never fills in the movie form');
    void watchConfirms(page);
    const { library: defaults } = await read('/api/v1/config/ui');
    // Listed roots are selected without fetching by ID. Force the off-page fallback.
    for (const domain of ["tv","movies"]) {
      await page.route(`**/api/v1/${domain}/root-folders?*`, async route => {
        const response = await route.fetch();
        await route.fulfill({response, json:{...await response.json(),items:[],total:0}});
      });
    }
    const tvRequested=page.waitForRequest(`**/api/v1/tv/root-folders/${defaults.tv.root_folder_id}`);
    const releaseTv = await hold(`**/api/v1/tv/root-folders/${defaults.tv.root_folder_id}`);
    const releaseMovies = await hold(`**/api/v1/movies/root-folders/${defaults.movies.root_folder_id}`);
    const catalogue = page.getByRole('textbox', { name: 'Search catalogue' });
    await page.goto(origin + '/#/add/tv');
    await heading('Add series');
    await catalogue.fill('tvdb:203');
    await button('Search').click();
    await page.locator('.lookup-results').getByRole('button', { name: /^Search series 203/ }).click();
    await tvRequested;
    await page.goto(origin + '/#/add/movies');
    // The TV form stays mounted until the pending discard prompt is accepted.
    await heading('Add movie');
    await catalogue.fill('tmdb:203');
    await button('Search').click();
    await page.locator('.lookup-results').getByRole('button', { name: /^Search movie 203/ }).click();
    const tvAnswer = page.waitForResponse(`**/api/v1/tv/root-folders/${defaults.tv.root_folder_id}`);
    releaseTv();
    await tvAnswer;
    await page.evaluate(() => new Promise(resolve => setTimeout(resolve, 100)));
    releaseMovies();
    await page.waitForFunction(path => [...document.querySelectorAll('input')].some(input => input.value.startsWith(path)), join(root, 'movies') + '/');

    step('a series profile found deleted too late leaves the movie form its own');
    // Profile ids are separate per library, so both defaults can carry the same number.
    const sharedId = defaults.movies.quality_profile_id;
    const profileUrl = `**/api/v1/tv/quality-profiles/${sharedId}`, uiConfig = '**/api/v1/config/ui';
    await page.route(uiConfig, async route => {
      const response = await route.fetch(), settings = await response.json();
      settings.library.tv.quality_profile_id = sharedId;
      await route.fulfill({ response, json: settings });
    });
    const profileList = '**/api/v1/tv/quality-profiles?*';
    await page.route(profileList, async route => {
      const response = await route.fetch();
      await route.fulfill({ response, json: { ...await response.json(), items: [], total: 0 } });
    });
    let releaseProfile;
    const profileGate = new Promise(resolve => { releaseProfile = resolve; });
    await page.route(profileUrl, async route => { await profileGate; await route.fulfill({ status: 404, json: { error: 'not_found' } }); });
    const asked = page.waitForRequest(profileUrl);
    await page.goto(origin + '/#/add/tv');
    await heading('Add series');
    await page.reload();
    await catalogue.fill('tvdb:203');
    await button('Search').click();
    await page.locator('.lookup-results').getByRole('button', { name: /^Search series 203/ }).click();
    await asked;
    await page.goto(origin + '/#/add/movies');
    // The TV form stays mounted until the pending discard prompt is accepted.
    await heading('Add movie');
    await catalogue.fill('tmdb:203');
    await button('Search').click();
    await page.locator('.lookup-results').getByRole('button', { name: /^Search movie 203/ }).click();
    const movieProfile = choice('Quality profile for new title').filter({ hasText: 'HD - 720p/1080p' });
    await movieProfile.waitFor({ state: 'attached' });
    const profileAnswer = page.waitForResponse(profileUrl);
    releaseProfile();
    await profileAnswer;
    await page.evaluate(() => new Promise(resolve => setTimeout(resolve, 100)));
    assert.equal(await movieProfile.count(), 1);
    for (const domain of ['tv','movies']) await page.unroute(`**/api/v1/${domain}/root-folders?*`);
    await page.unroute(profileList);
    await page.unroute(profileUrl);
    await page.unroute(uiConfig);

    step('suggest the folder the saved format gives the title');
    const status = await page.evaluate(async () => {
      const headers = { 'X-CSRF-Token': localStorage.getItem('hrrdarr.session-proof'), 'Content-Type': 'application/json' };
      const naming = await (await fetch('/api/v1/movies/config/naming', { headers })).json();
      const body = JSON.stringify({ ...naming, movie_folder_format: '{Release Year} {Movie Title}' });
      return (await fetch('/api/v1/movies/config/naming', { method: 'PUT', headers, body })).status;
    });
    assert.equal(status, 200);
    await page.goto(origin + '/#/add/tv');
    await heading('Add series');
    await page.goto(origin + '/#/add/movies');
    await heading('Add movie');
    await catalogue.fill('tmdb:203');
    await button('Search').click();
    await page.locator('.lookup-results').getByRole('button', { name: /^Search movie 203/ }).click();
    const formatted = join(root, 'movies', '2030 Search movie 203');
    await page.waitForFunction(path => [...document.querySelectorAll('input')].some(input => input.value === path), formatted);

    step('never open by itself again, but stay available');
    await page.goto(origin + '/#/tv/series');
    await heading('TV series');
    await page.reload();
    await heading('TV series');
    await page.goto(origin + '/#/settings');
    await page.getByRole('link', { name: 'Run the setup wizard' }).click();
    await heading('Where is your media?');
    assert.equal(await field('TV folder').inputValue(), join(root, 'tv'));

    step('skipping keeps folders that are already registered');
    await button('Skip setup').click();
    await heading('TV series');
    const kept = (await read('/api/v1/config/ui')).library;
    assert.ok(kept.tv.root_folder_id && kept.movies.root_folder_id && kept.tv.quality_profile_id);
    await page.goto(origin + '/#/setup');
    await heading('Where is your media?');

    step('finishing without a library forgets its defaults but not the other one');
    await field('TV folder').fill('');
    await button('Continue').click();
    await heading('What quality do you want?');
    await button('Continue').click();
    await heading('Connect a download client');
    const { library } = await read('/api/v1/config/ui');
    assert.deepEqual([library.tv.root_folder_id, library.tv.quality_profile_id], [undefined, undefined]);
    assert.ok(library.movies.root_folder_id && library.movies.quality_profile_id);
    await page.reload();
    await heading('Where is your media?');

    step('the finish page does not promise release checks that are switched off');
    await page.route('**/api/v1/rss/schedules', route => route.fulfill({ json: [] }));
    await button('Continue').click();
    await heading('What quality do you want?');
    await button('Continue').click();
    await heading('Connect a download client');
    await button('Continue').click();
    await heading('Add an indexer');
    await button('Continue').click();
    await page.getByText('nothing checks for new TV and Movies releases yet').waitFor();

    step('fit a phone');
    await page.setViewportSize({ width: 390, height: 844 });
    await shot('7-phone');
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
    assert.deepEqual(errors, []);
  });
  assert.ok(!leaked, 'a secret reached process or console output');
  console.log('PASS setup wizard');
} catch (error) {
  console.error(`FAIL during: ${phase}`);
  // Playwright messages can quote form values, so print them only when nothing secret is inside.
  const text = String(error?.stack ?? error);
  console.error([key, password, peers?.password].some(secret => secret && text.includes(secret)) ? '(details withheld)' : text);
  process.exitCode = 1;
} finally {
  await browser?.close();
  await peers?.close?.();
  await rm(root, { recursive: true, force: true });
}
