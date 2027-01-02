// Real schedule, worker and library endpoints. Only TheXEM and SkyHook are loopback fixtures.
import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { launchChromium } from './playwright.mjs';

const {UI_URL: origin, UI_METADATA_ORIGIN: metadata, UI_SCRATCH: scratch} = process.env;
for (const peer of [origin, metadata]) assert.equal(new URL(peer).hostname, '127.0.0.1');
assert.ok(scratch?.startsWith('/'));
const browser = await launchChromium();
try {
  const page = await browser.newPage();
  page.setDefaultTimeout(16000);
  const errors = [], updates = [];
  page.on('pageerror', e => errors.push(e.message));
  page.on('request', r => {
    if (r.method() === 'PUT' && r.url().includes('/tv/scene-refresh/')) updates.push(r.postDataJSON().enabled);
  });
  async function seed(domain, id, settings) {
    const path = scratch + '/scene-' + domain;
    await mkdir(path);
    const response = await page.request.post(origin + '/api/v1/' + (domain === 'tv' ? 'tv/series' : 'movies') + '/lookup', {
      data: {[id]: 101, path, settings}
    });
    assert.equal(response.status(), 201, await response.text());
    return (await response.json()).id;
  }
  const id = await seed('tv','tvdb_id',{use_scene_numbering:true});
  assert.equal(await seed('movies','tmdb_id',{}), id);
  const mode = async value => assert.equal((await page.request.post(metadata+'/fixture-metadata-mode?mode='+value)).status(), 204);
  await mode(1);
  await page.goto(origin);
  const collection = page.getByRole('complementary',{name:'Library collection'});
  // Library titles are links (#327): they navigate, so new-tab clicks and address copying must work.
  await collection.getByRole('link',{name:/Fixture series/}).click();
  const panel = page.getByRole('region',{name:'Metadata refresh'});
  const button = name => panel.getByRole('button',{name,exact:true});
  await panel.getByText('Scene mapping refresh disabled', {exact:true}).press('Enter');
  await button('Enable scene refresh').click();
  // Shared scene coordinates are valid. Verify both rows before changing the fixture.
  await panel.getByText('Verified scene numbers for 2 episodes.').waitFor();
  const shared=await page.request.get(origin+'/api/v1/episodes?series_id='+id);
  assert.deepEqual((await shared.json()).items.map(e=>[e.scene_season_number,e.scene_episode_number]),[[2,1],[2,1]]);
  await button('Disable scene refresh').click();
  await mode(0);
  await button('Enable scene refresh').click();
  await panel.getByText('Verified scene numbers for 2 episodes.').waitFor();
  const episodes = await page.request.get(origin+'/api/v1/episodes?series_id='+id+'&limit=25');
  assert.equal(episodes.status(), 200);
  assert.deepEqual((await episodes.json()).items.map(e=>[e.scene_season_number,e.scene_episode_number]),[[2,1],[2,2]]);
  await page.getByRole('navigation',{name:'Library type'}).getByRole('button',{name:'Movies',exact:true}).click();
  await collection.getByRole('link',{name:/Fixture movie/}).click();
  await panel.getByText('Movie library refresh every 24 hours').waitFor();
  assert.equal(await panel.getByText(/Scene mapping refresh/).count(),0);
  assert.deepEqual(updates,[true,false,true]);
  assert.deepEqual(errors,[]);
  console.log('Scene refresh verified shared and distinct reads, persisted TV coordinates and isolated movie controls.');
} finally {
  await browser.close();
}
