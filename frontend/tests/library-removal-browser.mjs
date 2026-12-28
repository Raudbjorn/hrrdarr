// Only run on the disposable library_ui_fixture.
import assert from 'node:assert/strict';
import {launchChromium} from './playwright.mjs';

const origin = process.env.UI_URL;
assert.equal(new URL(origin).hostname, '127.0.0.1');
const browser = await launchChromium();
try {
  const page = await browser.newPage();
  page.setDefaultTimeout(15000);
  const seed = await page.request.post(origin + '/api/fixture/season-editor-seed');
  assert.equal(seed.status(), 200);
  const {series, movies} = await seed.json();
  const button = name => page.getByRole('button', {name, exact: true});
  const status = async path => (await page.request.get(origin + '/api/v1/' + path)).status();
  const confirm = async path => {
    const response = page.waitForResponse(r => r.request().method() === 'DELETE' && r.url() === origin + '/api/v1/' + path);
    await button('Remove and keep files').click();
    const result = await response;
    assert.equal(result.status(), 204, await result.text());
    await page.getByRole('dialog').waitFor({state:'hidden'});
  };
  const tv = 'tv/series/' + series.harbor;
  await page.goto(origin + '/#/' + tv);
  await button('Remove from library').click();
  assert.ok(await page.getByLabel('Keep files on disk').isChecked());
  await button('Cancel').click();
  assert.equal(await status(tv), 200);
  await button('Remove from library').click();
  await page.getByLabel(/Exclude from import lists/).check();
  await confirm(tv);
  assert.equal(await status(tv), 404);
  assert.equal(await status('movies/' + movies.triple), 200);
  await page.goto(origin + '/#/movies');
  for (const title of ['Calendar Movie','Calendar Unmonitored Movie']) {
    await page.getByRole('checkbox',{name:'Select ' + title,exact:true}).check();
  }
  await button('Remove selected from library').click();
  await confirm('movies/bulk');
  assert.equal(await status('movies/' + movies.triple), 404);
  assert.equal(await status('tv/series/' + series.daily), 200);
  console.log('Cancelled, removed one series with exclusion and removed two selected movies.');
} finally {
  await browser.close();
}
