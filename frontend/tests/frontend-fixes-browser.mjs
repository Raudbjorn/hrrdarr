// Self-contained Playwright browser regression for Package 2 frontend fixes:
// 1. WorkspaceNav detail-slug aria-current="page"
// 2. 1–0 pagination guards (ReleaseProfilesPanel, ActivityPanel, SeriesStatistics)
// 3. selectBySlug pagination beyond 200 items
// 4. App-level unresolved write / request UUID banner across SearchGrabPanel, ImportPanel, SettingsWriteState
// 5. Cross-domain 409 library_conflict path collision link
// 6. CustomFormatPanel atomic PUT/DELETE /custom-formats/bulk calls
// 7. IndexerOptionsPanel RSS sync interval control (while #/system/rss stays working)
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { INDEXER_ID, OP_ID, mockFrontendApi } from './frontend-fixes-fixture.mjs';
import { launchChromium } from './playwright.mjs';
import { navigate, workspaceLink } from './workspace.mjs';

const frontendDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const VITE_START_MS = 30_000;
const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

function startVite() {
  const env = { ...process.env };
  delete env.HRRDARR_API_ORIGIN;
  const child = spawn(
    process.execPath,
    [path.join(frontendDir, 'node_modules/vite/bin/vite.js'), '--host', '127.0.0.1', '--port', '0', '--bypass-lock'],
    { cwd: frontendDir, stdio: ['ignore', 'pipe', 'pipe'], env },
  );
  return new Promise((resolve, reject) => {
    let out = '';
    const timer = setTimeout(() => {
      child.kill('SIGTERM');
      reject(new Error(`Vite did not start in time:\n${out}`));
    }, VITE_START_MS);
    const onData = (chunk) => {
      out += chunk.toString().replace(/\x1b\[[0-9;]*m/g, '');
      const match = out.match(/http:\/\/127\.0\.0\.1:(\d+)\//);
      if (match) {
        clearTimeout(timer);
        resolve({ child, url: `http://127.0.0.1:${match[1]}` });
      }
    };
    child.stdout.on('data', onData);
    child.stderr.on('data', onData);
    child.on('exit', (code) => {
      clearTimeout(timer);
      reject(new Error(`Vite exited early (${code}):\n${out}`));
    });
  });
}

const { child: vite, url: origin } = await startVite();
let browser;
try {
  browser = await launchChromium();
  const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
  page.setDefaultTimeout(12_000);
  const pageErrors = [];
  page.on('pageerror', (err) => pageErrors.push(err.message));
  page.on('dialog', (d) => void d.accept());

  const state = await mockFrontendApi(page);

  // ===== 1 & 3a. WorkspaceNav detail-slug aria-current + selectBySlug > 200 items =====
  await page.goto(`${origin}/#/series/breaking-bad`);
  await page.getByRole('heading', { name: 'Breaking Bad', level: 2, exact: true }).waitFor();
  assert.equal(await workspaceLink(page, 'TV').getAttribute('aria-current'), 'page');
  assert.equal(await workspaceLink(page, 'Movies').getAttribute('aria-current'), null);

  await workspaceLink(page,'Queue').getByText('6',{exact:true}).waitFor();
  await workspaceLink(page,'Health').getByText('2',{exact:true}).waitFor();
  const episodes = page.getByRole('region',{name:'Episode list'});
  await episodes.getByRole('progressbar',{name:'Season 1'}).waitFor();
  const openPilot = episodes.getByRole('button',{name:'Details for Pilot'});
  await episodes.locator('summary').first().click();
  assert.ok(await openPilot.isHidden());
  await episodes.locator('summary').first().click();
  await openPilot.click();
  const episodeDialog = page.getByRole('dialog',{name:/S1 E1/});
  await episodeDialog.getByText('Opening episode',{exact:true}).waitFor();
  const historyRead = page.waitForRequest(r=>new URL(r.url()).searchParams.get('episode_id')==='91' && r.url().includes('/history?'));
  await episodeDialog.getByRole('button',{name:'History',exact:true}).click();
  await historyRead;
  await episodeDialog.getByText('No episode history.').waitFor();
  assert.equal(state.searchRequests.length,0);
  state.providersMode='single';
  const autoDownload = episodes.getByRole('button',{name:'Search and download best match for Pilot'});
  for (const mode of ['interactive','automatic']) {
    const command = page.waitForRequest(r=>r.url().endsWith('/search/commands') && r.method()==='POST');
    if(mode==='interactive')await episodeDialog.getByRole('button',{name:'Search',exact:true}).click();
    else await autoDownload.click();
    const input = (await command).postDataJSON();
    assert.equal(input.mode,mode);
    assert.deepEqual(input.target,{media_type:'episode',id:91});
    await episodeDialog.getByText(/Search accepted/).waitFor();
    await page.keyboard.press('Escape');
    await episodeDialog.waitFor({state:'hidden'});
  }
  assert.equal(state.searchRequests.length,2);
  state.searchRequests=[];
  state.providersMode='empty';

  await page.goto(`${origin}/#/movies/deep-catalog-film`);
  await page.getByRole('heading', { name: 'Deep Catalog Film', level: 2, exact: true }).waitFor();
  assert.equal(await workspaceLink(page, 'Movies').getAttribute('aria-current'), 'page');
  assert.equal(await workspaceLink(page, 'TV').getAttribute('aria-current'), null);
  assert.deepEqual(state.movieSlugOffsets, [0, 200, 400], 'selectBySlug must paginate past 200 items');

  // ===== 3b. App-level unresolved write UUID banner (SearchGrabPanel, ImportPanel, SettingsWriteState) =====
  state.providersMode = 'single';
  await page.getByRole('button', { name: 'Search movie releases', exact: true }).click();
  const grabSection = page.getByRole('region', { name: 'Search and download', exact: true });
  await grabSection.getByLabel(/^Download search indexer/).selectOption(INDEXER_ID);
  state.searchWriteFail502 = true;
  await grabSection.getByRole('button', { name: 'Search to choose a download', exact: true }).click();
  const banner = page.getByTestId('unresolved-write-banner');
  await banner.waitFor();
  const searchBannerRow = banner.locator('[data-unresolved-key^="search:movie:412"]');
  await searchBannerRow.waitFor();
  const searchUuid = await searchBannerRow.getAttribute('data-request-id');
  assert.equal(searchUuid, state.searchRequests[0].request_id, 'Banner must show exact search request_id UUID');

  // Assert banner renders ABOVE the active panel in DOM/layout order.
  const above = await page.evaluate(() => {
    const b = document.querySelector('[data-testid="unresolved-write-banner"]');
    const h = [...document.querySelectorAll('main h1')].find((el) => !el.closest('[hidden]'));
    return !!b && !!h && b.getBoundingClientRect().top <= h.getBoundingClientRect().top;
  });
  assert.equal(above, true, 'Unresolved write banner must render above the active panel');

  // Survives route transition to Settings, then explicit Dismiss hides it without retrying.
  await navigate(page, 'Settings');
  await searchBannerRow.waitFor();
  assert.equal(await searchBannerRow.getAttribute('data-request-id'), searchUuid);
  await searchBannerRow.getByRole('button', { name: 'Dismiss', exact: true }).click();
  await banner.waitFor({ state: 'hidden' });
  assert.equal(state.searchRequests.length, 1, 'Dismiss must never auto-retry');

  // ImportPanel uncertain execution -> banner displays operationId UUID, survives navigation, Reconcile reconciles.
  await page.goto(`${origin}/#/movies/412`);
  await page.getByRole('heading', { name: 'Deep Catalog Film', level: 2, exact: true }).waitFor();
  await page.getByRole('button', { name: 'Import movie', exact: true }).click();
  const manual = page.getByRole('region', { name: 'Manual import', exact: true });
  // Choose through the server listing and verify the same source reaches the import draft.
  await manual.getByRole('button',{name:'Browse source files'}).click();
  const picker=page.getByRole('dialog',{name:'Choose a server file'});
  await picker.getByRole('button',{name:'incoming/'}).click();
  await picker.getByRole('button',{name:'deep.mkv'}).click();
  assert.equal(await manual.getByLabel('Source file',{exact:true}).inputValue(),'/incoming/deep.mkv');
  await manual.getByLabel('Destination file', { exact: true }).fill('/media/movies/deep-catalog-film/deep.mkv');
  await manual.getByRole('button', { name: 'Preview import', exact: true }).click();
  await manual.getByRole('button', { name: 'Execute import', exact: true }).waitFor();
  state.importExecuteFail502 = true;
  state.importReconcileFail503 = true;
  await manual.getByRole('button', { name: 'Execute import', exact: true }).click();
  const importRow = banner.locator(`[data-unresolved-key="import:${OP_ID}"]`);
  await importRow.waitFor();
  assert.equal(await importRow.getAttribute('data-request-id'), OP_ID);
  assert.equal(await importRow.innerText().then((t) => t.includes('/incoming/deep.mkv')), false, 'Banner must not leak paths/secrets');
  const reconcilesBefore = state.importReconcileCalls;
  await navigate(page, 'Settings');
  await importRow.waitFor();
  state.importReconcileFail503 = false;
  await importRow.getByRole('button', { name: 'Reconcile', exact: true }).click();
  await importRow.waitFor({ state: 'hidden' });
  assert.equal(state.importExecuteCalls, 1, 'Reconcile must never re-execute import');
  assert.ok(state.importReconcileCalls > reconcilesBefore, 'Reconcile must run readback');

  // SettingsWriteState (Tags) -> banner shows UUID, survives route transition, clears after Reload tags.
  await navigate(page, 'Tags');
  const tagsPanel = page.getByRole('region', { name: 'Tags settings', exact: true });
  await tagsPanel.getByLabel('Tag label', { exact: true }).fill('pending-tag');
  state.tagWriteFail502 = true;
  await tagsPanel.getByRole('button', { name: 'Create tag', exact: true }).click();
  const tagRow = banner.locator('[data-unresolved-key="settings:tags:tv"]');
  await tagRow.waitFor();
  const tagUuid = await tagRow.getAttribute('data-request-id');
  assert.match(tagUuid ?? '', UUID_RE);
  await navigate(page, 'Settings');
  await tagRow.waitFor();
  await tagRow.getByRole('button', { name: 'Reconcile', exact: true }).click();
  await tagsPanel.getByRole('button', { name: 'Reload tags', exact: true }).click();
  await tagRow.waitFor({ state: 'hidden' });

  // ===== 2. Zero-total / offset>0 pagination (never renders 1–0) =====
  state.providersMode = 'empty';
  await navigate(page, 'Profiles');
  await page.getByRole('navigation', { name: 'Profile sections' }).getByRole('button', { name: 'Release profiles', exact: true }).click();
  const rp = page.getByRole('region', { name: 'Release profiles', exact: true });
  await rp.getByRole('button', { name: 'New release profile', exact: true }).click();
  await rp.getByText('No scoped indexers on this page.', { exact: true }).waitFor();
  assert.equal(await rp.getByText(/1–0/).count(), 0, 'ReleaseProfilesPanel must never render 1–0');
  assert.equal(await rp.getByText(/Indexer choices from provider records/).count(), 0);
  await rp.getByRole('button', { name: 'Cancel release edit', exact: true }).click();

  state.providersMode = 'many';
  await navigate(page, 'Queue');
  const act = page.getByRole('region', { name: 'Activity', exact: true });
  await act.getByRole('button', { name: 'Next clients', exact: true }).click();
  await act.getByText('Providers 26–30 of 30; only download clients shown.').waitFor();
  state.providersMode = 'empty';
  await act.getByRole('button', { name: 'Reload activity', exact: true }).click();
  await act.getByText('Providers 0 of 0; only download clients shown.').waitFor();
  assert.equal(await act.getByText(/\d+–0/).count(), 0, 'ActivityPanel must never render N–0');

  await navigate(page, 'Statistics');
  const tvStats = page.getByRole('region', { name: 'TV series', exact: true });
  await tvStats.getByText('Series, seasons and episodes', { exact: true }).click();
  await tvStats.getByText('1–10 of 12', { exact: true }).waitFor();
  // Shrink to total === 0 while advancing to offset 10 so offset > 0 && total === 0 is exercised directly.
  state.seriesStatsEmpty = true;
  await tvStats.getByRole('button', { name: 'Next series', exact: true }).click();
  await tvStats.getByText('No series on this page.', { exact: true }).waitFor();
  await tvStats.getByText('0 of 0', { exact: true }).waitFor();
  assert.equal(await tvStats.getByText(/\d+–0/).count(), 0, 'SeriesStatistics must never render N–0');

  // ===== 3c. Cross-domain 409 library_conflict path collision link =====
  await page.goto(`${origin}/#/add/movies`);
  await page.getByLabel('Search catalogue', { exact: true }).fill('Colliding Film');
  await page.getByRole('button', { name: 'Search', exact: true }).click();
  await page.locator('.lookup-results button').first().click();
  await page.getByRole('combobox', { name: /^Library root/ }).selectOption('catalog');
  await page.getByLabel('Existing library directory', { exact: true }).fill('/media//shared-folder/');
  await page.getByRole('button', { name: 'Add to library', exact: true }).click();
  const conflictLink = page.getByRole('link', { name: 'Open existing Shared TV Show (TV)', exact: true });
  await conflictLink.waitFor();
  assert.equal(await conflictLink.getAttribute('href'), '#/tv/series/77');
  await conflictLink.click();
  await page.getByRole('heading', { name: 'Shared TV Show', level: 2, exact: true }).waitFor();

  // ===== 4. CustomFormatPanel atomic PUT/DELETE bulk endpoints =====
  await navigate(page, 'Custom formats');
  const cf = page.locator('section').filter({ has: page.getByRole('heading', { name: 'Custom formats', exact: true }) });
  await cf.getByLabel('Select CF Alpha', { exact: true }).check();
  await cf.getByLabel('Select CF Beta', { exact: true }).check();
  await cf.getByRole('button', { name: 'Include selected when renaming', exact: true }).click();
  await cf.getByText('Included 2 custom formats when renaming.', { exact: true }).waitFor();

  await cf.getByLabel('Select CF Alpha', { exact: true }).check();
  await cf.getByLabel('Select CF Beta', { exact: true }).check();
  await cf.getByRole('button', { name: 'Exclude selected when renaming', exact: true }).click();
  await cf.getByText('Excluded 2 custom formats from renaming.', { exact: true }).waitFor();

  await cf.getByLabel('Select CF Alpha', { exact: true }).check();
  await cf.getByLabel('Select CF Beta', { exact: true }).check();
  await cf.getByRole('button', { name: 'Delete selected formats', exact: true }).click();
  await cf.getByText('Deleted 2 custom formats.', { exact: true }).waitFor();

  assert.deepEqual(state.cfCalls, [
    { method: 'PUT', path: '/api/v1/tv/custom-formats/bulk', body: { ids: [1, 2], include_when_renaming: true } },
    { method: 'PUT', path: '/api/v1/tv/custom-formats/bulk', body: { ids: [1, 2], include_when_renaming: false } },
    { method: 'DELETE', path: '/api/v1/tv/custom-formats/bulk', body: { ids: [1, 2] } },
  ]);

  // ===== 5. IndexerOptionsPanel RSS sync interval (and #/system/rss stays working) =====
  state.providersMode = 'single';
  await navigate(page, 'Providers');
  await page.getByText('Global indexer options', { exact: true }).click();
  const options = page.getByRole('region', { name: 'Global indexer options', exact: true });
  const rssInput = options.getByLabel('RSS sync interval (minutes)', { exact: true });
  await rssInput.waitFor();
  assert.equal(await rssInput.inputValue(), '15');
  await rssInput.fill('25');
  await options.getByRole('button', { name: 'Save RSS sync interval', exact: true }).click();
  await options.getByText('TV RSS sync interval saved (25 minutes).', { exact: true }).waitFor();
  assert.equal(state.rssSaves.length, 1);
  assert.equal(state.rssSaves[0].interval_seconds, 1500);
  assert.equal(state.rssSaves[0].enabled, true);

  await options.getByRole('combobox', { name: 'Indexer library' }).selectOption('movies');
  await page.waitForFunction(() => {
    const input = document.querySelector('section[aria-label="Global indexer options"] input[min="10"]');
    return input && input.value === '30';
  });
  await rssInput.fill('45');
  await options.getByRole('button', { name: 'Save RSS sync interval', exact: true }).click();
  await options.getByText('Movie RSS sync interval saved (45 minutes).', { exact: true }).waitFor();
  assert.equal(state.rssSaves.length, 2);
  assert.equal(state.rssSaves[1].interval_seconds, 2700);
  assert.equal(state.rssSaves[1].target.media_type, 'movies');

  // Verify #/system/rss still works unchanged and reflects the saved 25-minute TV schedule (1500s).
  await navigate(page, 'RSS');
  const rssPanel = page.getByRole('region', { name: 'RSS automation', exact: true });
  await rssPanel.getByText(/every 1500s/).waitFor();

  await page.keyboard.press('?');
  await page.getByRole('dialog',{name:'Keyboard shortcuts'}).waitFor();
  await page.keyboard.press('Escape');
  await page.keyboard.press('s');
  const quick=page.getByRole('dialog',{name:'Quick search'});
  await quick.getByPlaceholder('Search your library').fill('Shared TV Show');
  await quick.getByRole('button',{name:/Shared TV Show/}).click();
  await page.getByRole('heading',{name:'Shared TV Show',exact:true,level:2}).waitFor();
  assert.equal(new URL(page.url()).hash,'#/tv/series/77');
  await navigate(page,'Providers');
  await page.getByText('Download client actions',{exact:true}).click();
  const testIndexers=page.waitForRequest(r=>r.url().endsWith('/providers/testall'));
  await page.getByRole('button',{name:'Test all enabled indexers'}).click();
  assert.deepEqual((await testIndexers).postDataJSON(),{media_type:'tv',kind:'indexer'});
  await page.getByText('Indexer tests finished.').waitFor();
  await navigate(page,'Connect');
  await page.getByRole('button',{name:'Test all enabled notifications'}).click();
  await page.getByText('Demo hook: TV: delivered').waitFor();
  await navigate(page,'Import lists');
  await page.getByRole('button',{name:'Test all enabled lists'}).click();
  await page.getByText(/Demo feed: Reachable: 8 items/).waitFor();

  assert.deepEqual(pageErrors, [], `Page errors: ${pageErrors.join('; ')}`);
  console.log('PASS frontend-fixes browser: WorkspaceNav detail-slug, 1–0 pagination guards, selectBySlug >200, App unresolved write UUID banner, cross-domain 409 conflict link, CustomFormat atomic bulk, and IndexerOptions RSS sync interval.');
} finally {
  await browser?.close();
  vite.kill('SIGTERM');
}
