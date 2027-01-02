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
  await page.getByRole('link',{name:/^Zebra/}).first().click();
  const season = button('Season 1: monitored');
  await season.waitFor();
  for (const title of ['Zebra', 'Alpine']) await page.getByLabel('Select ' + title, {exact:true}).check();
  await button('Unmonitor selected').click();
  await page.getByText('Updated monitoring for 2 selected titles.', {exact:true}).waitFor();
  assert.ok(await season.isVisible(), 'a bulk response omits season detail');
  // Pause the write and the subsequent detail read independently. Neither may erase a new draft.
  await page.locator('summary').filter({hasText:/^Library settings$/}).click();
  await page.getByLabel('Select Zebra',{exact:true}).check();
  const preset=page.getByLabel('Episode monitoring');
  await preset.selectOption('none');
  function holdRequest(pattern) {
    const gate=Promise.withResolvers();
    const started=page.waitForRequest(pattern);
    const installed=page.route(pattern,async route=>{await gate.promise; await route.continue();},{times:1});
    return {started,installed,resume:gate.resolve};
  }
  const write=holdRequest('**/api/v1/tv/series/editor');
  await write.installed;
  await button('Apply episode monitoring').click();
  await write.started;
  assert.ok(await page.getByLabel('Series type',{exact:true}).isDisabled(),'settings locked until the preset is saved');
  const read=holdRequest(/\/api\/v1\/tv\/series\/\d+$/);
  await read.installed;
  write.resume();
  await read.started;
  assert.ok(await page.getByLabel('Select Alpine',{exact:true}).isDisabled(),'a pending detail read must not consume a new selection');
  assert.ok(await preset.isDisabled(),'a pending detail read must not clear a new preset');
  read.resume();
  await button('Season 1: unmonitored').waitFor();
  await preset.waitFor({state:'hidden'});
  assert.ok(await page.getByLabel('Select Alpine',{exact:true}).isEnabled());
  // Hold one profile page while the operator requests a newer copy.
  let release, requested;
  const firstPage = new Promise(resolve => { requested=resolve; });
  const held = new Promise(resolve => { release=resolve; });
  let requests=0;
  await page.route('**/api/v1/tv/quality-profiles?*',async route=>{
    const offset=Number(new URL(route.request().url()).searchParams.get('offset'));
    if (offset && ++requests===1) {
      requested();
      await held;
      return route.fulfill({status:500,json:{error:{message:'Old profile page'}}});
    }
    await route.fulfill({json:{items:[{id:offset+1,name:offset?'Latest page':'Initial page'}],offset,limit:50,total:51}});
  });
  await button('Add series').click();
  await page.getByLabel('Search catalogue').fill('Fixture');
  await button('Search').click();
  await page.getByRole('button', {name:/Fixture series .*/}).click();
  const next=button('Next profiles');
  await next.click();
  await firstPage;
  await next.click();
  await page.locator('option',{hasText:'Latest page'}).waitFor({state:'attached'});
  const stale=page.waitForResponse(r=>r.url().includes('/quality-profiles?') && r.status()===500);
  release();
  await stale;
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
  // The first saved root is selected and gets the title's folder, so the draft is ready to add (#457).
  await page.getByRole('combobox',{name:'Library root',exact:true}).locator('option:checked').filter({hasText:root}).waitFor({state:'attached'});
  assert.ok((await page.getByLabel('Existing library directory',{exact:true}).inputValue()).startsWith(root+'/Fixture series'));
  assert.equal(attempts,2);
  assert.ok(await input.isEnabled());
  const directory=page.getByLabel('Existing library directory',{exact:true});
  await directory.fill(root+'/missing-for-check/');
  await button('Check folder').click();
  await page.getByText(/Could not confirm an existing folder/).waitFor();
  await directory.fill(root+'/');
  await button('Check folder').click();
  await page.getByText(/Folder found/).waitFor();
  assert.equal(await button('Retry profiles').count(),0,'late failure cannot replace a newer profile page');
  assert.equal(await page.locator('option',{hasText:'Latest page'}).count(),1);
  console.log('Guided library title order, bulk detail both lost root outcomes, directory checks and stale profile rejection passed.');
} finally {
  await browser.close();
}
