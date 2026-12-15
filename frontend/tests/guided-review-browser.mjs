// Run against a fresh library_ui_fixture through its own Vite proxy.
import assert from 'node:assert/strict';
import { launchChromium } from './playwright.mjs';

const origin = process.env.UI_URL;
const root = process.env.UI_TV_ROOT;
assert.equal(new URL(origin).hostname, '127.0.0.1');
assert.ok(root && process.env.UI_SCRATCH && root.startsWith(process.env.UI_SCRATCH + '/'));
const browser = await launchChromium();
try {
  const page = await browser.newPage();
  page.setDefaultTimeout(8000);
  const button = name => page.getByRole('button', {name, exact:true});
  const endpoint = '/api/v1/tv/series';
  for (const [index, title] of ['Zebra', 'Alpine'].entries()) {
    const saved = await page.request.post(origin + endpoint, {data:{
      title, path:root + '/' + title, tvdb_id:80000 + index,
      settings:{seasons:[{number:1,monitored:true}]}
    }});
    assert.ok(saved.ok(), 'seed two titles with reversed insertion order');
  }
  await page.goto(origin + '/#/tv/series');
  const names = page.locator('input[aria-label^="Select "]');
  const first = () => names.first().getAttribute('aria-label');
  await page.getByLabel('Select Zebra', {exact:true}).waitFor();
  assert.equal(await first(), 'Select Alpine', 'Title uses alphabetical ordering from the first request');
  const descending = page.waitForResponse(r => new URL(r.url()).pathname === endpoint);
  await button('Descending').click();
  await descending;
  await page.waitForFunction(() => document.querySelector('input[aria-label^="Select "]')?.getAttribute('aria-label') === 'Select Zebra');
  await page.getByRole('button',{name:/^Zebra/}).first().click();
  const season = button('Season 1: monitored');
  await season.waitFor();
  for (const title of ['Zebra', 'Alpine']) await page.getByLabel('Select ' + title, {exact:true}).check();
  await button('Unmonitor selected').click();
  await page.getByText('Updated monitoring for 2 selected titles.', {exact:true}).waitFor();
  assert.ok(await season.isVisible(), 'a bulk response omits season detail');
  await button('Add series').click();
  await page.getByLabel('Search catalogue').fill('Fixture');
  await button('Search').click();
  await page.getByRole('button', {name:/Fixture series .*/}).click();
  const input = page.getByLabel('Library root path',{exact:true});
  const save = button('Save library root');
  const check = button('Check saved roots');
  let attempts = 0;
  await page.route('**/api/v1/tv/root-folders', async route => {
    if (route.request().method() !== 'POST') return route.continue();
    // Lose the first request before commit, then only the response to the explicit retry.
    if (++attempts === 2) assert.ok((await route.fetch()).ok());
    await route.abort();
  });
  const draft = '  ' + root.replace('/tv', '//tv') + '/  ';
  await input.fill(draft);
  await save.click();
  await check.click();
  await page.getByText('No matching saved root. Review the path before saving again.').waitFor();
  assert.equal(await input.inputValue(),draft);
  assert.equal(attempts,1);
  await save.click();
  await check.click();
  await page.waitForFunction(() => document.querySelector('select option:checked') && document.querySelector('input[placeholder="/library/title"]')?.value.endsWith('/tv/'));
  assert.equal(await page.getByLabel('Existing library directory',{exact:true}).inputValue(),root+'/');
  assert.equal(attempts,2);
  assert.ok(await input.isEnabled());
  console.log('Guided library title order, bulk detail and both lost root outcomes passed.');
} finally {
  await browser.close();
}
