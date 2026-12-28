// Opt-in real browser regression for the existing-library import wizard. Requires the owned
// library_ui_fixture and Vite proxy; see docs/library-ui.md#runnable-isolated-browser-verification.
//
// Run this against a FRESH fixture instance that no other browser scenario has touched: point
// UI_TV_ROOT/UI_MOVIE_ROOT at the fixture's own printed tv_path/movie_path. Do not reuse a
// fixture that library-browser.mjs already ran against -- it adds a series/movie whose path can
// overlap these seeded subfolders and every create below would then hit a real path conflict.
import assert from 'node:assert/strict';
import { navigate } from './workspace.mjs';
import { mkdirSync, writeFileSync } from 'node:fs';
const { launchChromium } = await import('./playwright.mjs');
const origin = process.env.UI_URL;
const tvPath = process.env.UI_TV_ROOT;
const moviePath = process.env.UI_MOVIE_ROOT;
assert.ok(origin && tvPath && moviePath, 'Set UI_URL, UI_TV_ROOT and UI_MOVIE_ROOT from your owned fixture (its printed tv_path/movie_path)');
assert.equal(new URL(origin).hostname, '127.0.0.1');

// Seed two TV folders (alphabetically Fixture < Second, so the second is the one the fixture's
// duplicate tvdb id 101 rejects) and one movie folder, each with a filename real rescan parsing
// recognizes: TV needs an SxxEyy token matching the fixture's season/episode 1; the movie needs
// its release year token.
mkdirSync(`${tvPath}/Fixture Import Show`, { recursive: true });
writeFileSync(`${tvPath}/Fixture Import Show/Fixture.Import.Show.S01E01.mkv`, Buffer.alloc(65536));
mkdirSync(`${tvPath}/Second Fixture Show`, { recursive: true });
writeFileSync(`${tvPath}/Second Fixture Show/Second.Fixture.Show.S01E01.mkv`, Buffer.alloc(65536));
mkdirSync(`${moviePath}/Fixture movie (2021)`, { recursive: true });
writeFileSync(`${moviePath}/Fixture movie (2021)/Fixture.Import.Movie.2021.1080p.WEB-DL.mkv`, Buffer.alloc(65536));

// Installed servers seed built-in profiles; this fixture has none, so add the one the wizard prefers.
const seeded = await fetch(`${origin}/api/v1/tv/quality-profiles`, {
  method: 'POST', headers: { 'content-type': 'application/json' },
  body: JSON.stringify({ name: 'HD - 720p/1080p', items: [{ kind: 'quality', quality_id: 4, allowed: true }] }),
});
assert.equal(seeded.status, 201, await seeded.text());

// A name without an episode number cannot be used, and the report must say so.
writeFileSync(`${tvPath}/Fixture Import Show/Behind the desk.mkv`, Buffer.alloc(65536));
const madeTag = await fetch(`${origin}/api/v1/tv/tags`, {
  method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ label: 'imported' }),
});
assert.equal(madeTag.status, 201);
const tag = await madeTag.json();

const browser = await launchChromium();
const page = await browser.newPage();
page.setDefaultTimeout(15000);
const errors = [];
page.on('pageerror', error => errors.push(error.message));

await page.goto(origin);
await navigate(page, 'Import existing');
const panel = page.getByRole('region', { name: 'Import existing library' });
await panel.getByRole('heading', { name: 'Import existing library' }).waitFor();

async function addAndSelectRoot(path) {
  await panel.getByLabel('Add a root folder').fill(path);
  await panel.getByRole('button', { name: 'Add root folder', exact: true }).click();
  await panel.getByRole('button', { name: new RegExp(`^${path.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}`) }).click();
}

async function matchFolder(name, title) {
  const row = panel.locator('li.row').filter({ hasText: name });
  await row.getByRole('button', { name: `Search for ${name}`, exact: true }).click();
  await row.getByRole('button', { name: new RegExp(`^${title} `) }).click();
  await row.getByText(`Matched: ${title}`, { exact: false }).waitFor();
}

// --- TV: one clean match, one deliberate duplicate to force a 409 on the second create ---
await panel.getByRole('button', { name: 'TV', exact: true }).click();
await addAndSelectRoot(tvPath);
await panel.getByRole('heading', { name: tvPath, exact: true }).waitFor();
// Replacing a pending manual query cancels it before the next result can be selected.
const firstRow = panel.locator('li.row').filter({ hasText: 'Fixture Import Show' });
const query = firstRow.getByRole('textbox');
const oldQuery = '**/api/v1/tv/series/lookup?term=old';
const oldStarted = page.waitForRequest(oldQuery);
const oldAborted = page.waitForEvent('requestfailed', r => r.url().endsWith('?term=old'));
const releaseOld = Promise.withResolvers();
await page.route(oldQuery, async route => { await releaseOld.promise; await route.abort(); }, { times: 1 });
await query.fill('old');
await firstRow.getByRole('button', { name: 'Search for Fixture Import Show' }).click();
await oldStarted;
await query.fill('Fixture Import Show');
await oldAborted;
releaseOld.resolve();
await matchFolder('Fixture Import Show', 'Fixture series');
await matchFolder('Second Fixture Show', 'Fixture series');
await panel.getByRole('button', { name: /^Review 2 selected folder/ }).click();
await panel.getByText('2 folder(s) will be created', { exact: false }).waitFor();
await panel.getByText('Another selected folder matches the same title', { exact: false }).first().waitFor();
// Imported titles need a quality profile to ever download anything, so one is preselected.
await panel.getByLabel('Quality profile for Fixture Import Show', { exact: true }).locator('option:checked')
  .filter({ hasText: 'HD - 720p/1080p' }).waitFor({ state: 'attached' });
// A shared choice reaches the selected rows only; a row's own choice stands on its own.
await panel.getByLabel('Select Second Fixture Show', { exact: true }).uncheck();
await panel.getByLabel('Series type for selected folders', { exact: true }).selectOption({ label: 'Daily' });
await panel.getByRole('button', { name: 'Apply to selected', exact: true }).click();
assert.equal(await panel.getByLabel('Series type for Fixture Import Show', { exact: true }).inputValue(), 'daily');
assert.equal(await panel.getByLabel('Series type for Second Fixture Show', { exact: true }).inputValue(), 'standard');
await panel.getByLabel('Season folders for Fixture Import Show', { exact: true }).selectOption({ label: 'No folders' });
await panel.getByLabel('Monitoring for Fixture Import Show', { exact: true }).selectOption({ label: 'Series not monitored' });
const tagCell = panel.getByRole('row').filter({ hasText: '/Fixture Import Show' }).locator('details');
await tagCell.locator('summary').click();
await tagCell.getByLabel('imported', { exact: true }).check();
await panel.getByRole('button', { name: 'Start import', exact: true }).click();

// First row must actually adopt its on-disk episode file.
const successRow = panel.locator('li.row').filter({ hasText: 'Fixture Import Show' });
await successRow.getByText('Done', { exact: true }).waitFor({ timeout: 20000 });
await successRow.getByText('Scan finished. 1 file added to the library.', { exact: true }).waitFor();
await successRow.getByText('1 video file was found but not used', { exact: true }).waitFor();
assert.match(await successRow.innerText(), /Behind the desk\.mkv: the name has no episode number/);
const imported = (await (await page.request.get(`${origin}/api/v1/tv/series`)).json()).items.find(i => i.path.endsWith('/Fixture Import Show'));
assert.equal(imported.settings.profile_name, 'HD - 720p/1080p');
assert.equal(imported.settings.series_type, 'daily');
assert.equal(imported.settings.season_folder, false);
assert.equal(imported.monitored, false);
const owners = await (await page.request.get(`${origin}/api/v1/tv/tags/${tag.id}/owners?limit=25&offset=0`)).json();
assert.deepEqual(owners.ids, [imported.id]);

// Second row (same tvdb id, different path) must fail as a definite conflict, not silently, and
// must not have blocked the first row above from completing.
const conflictRow = panel.locator('li.row').filter({ hasText: 'Second Fixture Show' });
await conflictRow.getByText('Failed to create', { exact: true }).waitFor();
assert.match(await conflictRow.innerText(), /409|conflict/i);
await conflictRow.getByRole('button', { name: /^Retry create for Second Fixture Show/ }).waitFor();

// The succeeded folder must disappear from the live unmapped scan; the failed one must remain.
// Exercise the UI's own refresh action, then verify against the real API response directly
// so this assertion does not depend on the panel's own choice to keep finished rows visible.
await panel.getByRole('button', { name: 'Refresh root folder observation', exact: true }).click();
await panel.getByText('Refreshing…').waitFor({ state: 'hidden' }).catch(() => {});
const rootsAfter = await (await page.request.get(`${origin}/api/v1/tv/root-folders`)).json();
const tvRoot = rootsAfter.items.find(r => r.path === tvPath);
assert.ok(tvRoot, 'TV root folder must still be registered');
assert.ok(tvRoot.unmapped_folders.some(f => f.name === 'Second Fixture Show'), 'Failed folder must still be unmapped on disk');
assert.ok(!tvRoot.unmapped_folders.some(f => f.name === 'Fixture Import Show'), 'Succeeded folder must no longer be unmapped on disk');

// --- Movies: single clean match, confirms the movie-domain path end to end ---
await navigate(page, 'Library');
await navigate(page, 'Import existing');
await panel.getByRole('button', { name: 'Movies', exact: true }).click();
// Stop an outstanding automatic lookup before allowing the real lookup to run.
const lookup = '**/api/v1/movies/lookup?*';
const held = page.waitForRequest(lookup);
const release = Promise.withResolvers();
await page.route(lookup, async route => {
  await release.promise;
  await route.abort();
}, { times: 1 });
await addAndSelectRoot(moviePath);
await panel.getByRole('heading', { name: moviePath, exact: true }).waitFor();
await held;
await panel.getByRole('button', { name: 'Stop matching' }).click();
release.resolve();
assert.equal(await panel.getByRole('checkbox', { name: 'Fixture movie (2021)' }).isChecked(), false);
await panel.getByRole('button', { name: /^Match .* remaining folder/ }).click();
// A fresh lookup has one exact title and year, so manual search is unnecessary.
await panel.getByText('Matched by folder name', { exact: true }).waitFor();
assert.equal(await panel.getByRole('checkbox', { name: 'Fixture movie (2021)' }).isChecked(), true);
await panel.getByRole('button', { name: /^Review 1 selected folder/ }).click();
await panel.getByRole('button', { name: 'Start import', exact: true }).click();
const movieRow = panel.locator('li.row').filter({ hasText: 'Fixture movie (2021)' });
await movieRow.getByText('Done', { exact: true }).waitFor({ timeout: 20000 });
await movieRow.getByText('Scan finished. 1 file added to the library.', { exact: true }).waitFor();

assert.deepEqual(errors, [], `Uncaught page errors: ${errors.join('; ')}`);
console.log('import-existing-browser.mjs: all assertions passed');
await browser.close();
