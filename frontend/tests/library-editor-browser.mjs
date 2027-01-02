// Owned library_ui_fixture only. Real editor and episode APIs on an isolated database.
import assert from 'node:assert/strict';
import { launchChromium } from './playwright.mjs';

const origin=process.env.UI_URL;
const fixture=JSON.parse(process.env.UI_FIXTURE_JSON);
for(const url of [origin,fixture.api]) assert.equal(new URL(url).hostname,'127.0.0.1');
const browser=await launchChromium();
const page=await browser.newPage({viewport:{width:1280,height:900}});
page.setDefaultTimeout(10000);
const errors=[];
page.on('pageerror',e=>errors.push(e.message));
const collection=page.getByRole('complementary',{name:'Library collection'});
const detail=page.getByRole('article',{name:'Library detail'});
const tags=page.getByRole('region',{name:'Library tags'});
const button=(region,name)=>region.getByRole('button',{name,exact:true});
async function api(path,data) {
  const response=await page.request.fetch(origin+'/api/v1/'+path,{method:data?'POST':'GET',data});
  assert.ok(response.ok(),await response.text());
  return response.json();
}
async function save(action,path) {
  const pending=page.waitForResponse(r=>r.url()===origin+'/api/v1/'+path&&r.request().method()==='PUT');
  await action.click();
  const reply=await pending;
  assert.equal(reply.status(),200,await reply.text());
  return reply.request().postDataJSON();
}
// Hold the PUT until Refresh library has read the old rows, then deliver the
// older GET after the successful write. Both responses come from the real API.
async function saveDuringRefresh(action,path,profile) {
  const write=origin+'/api/v1/'+path+'/editor';
  const list=url=>url.pathname==='/api/v1/'+path;
  const allowWrite=Promise.withResolvers(), deliverRead=Promise.withResolvers();
  await page.route(write, async route=>{
    await allowWrite.promise;
    await route.continue();
  });
  await page.route(list, async route=>{
    const response=await route.fetch();
    allowWrite.resolve();
    await deliverRead.promise;
    await route.fulfill({response});
  });
  try {
    const started=page.waitForRequest(write);
    const saved=save(action,path+'/editor');
    await started;
    await button(collection,'Refresh library').click();
    const request=await saved;
    await page.getByText('Saved settings for 2 selected titles.',{exact:true}).waitFor();
    assert.equal(await collection.getByText(profile.name,{exact:true}).count(),2);
    deliverRead.resolve();
    await collection.and(page.locator('[aria-busy="false"]')).waitFor();
    assert.equal(await collection.getByText(profile.name,{exact:true}).count(),2,
      'An older collection response must preserve both newly assigned profiles');
    return request;
  } finally {
    allowWrite.resolve();
    deliverRead.resolve();
    await page.unroute(write);
    await page.unroute(list);
  }
}
try {
  const seed=await page.request.post(origin+'/api/fixture/season-editor-seed');
  assert.equal(seed.status(),200,await seed.text());
  const {series,movies,episodes}=await seed.json();
  assert.equal(series.harbor,movies.triple);
  assert.equal(episodes.pilot,movies.triple);
  await page.goto(origin+'/#/tv/series/'+series.harbor);
  await page.setViewportSize({width:390,height:844});
  const facts = detail.getByRole('region',{name:'Series details'});
  await facts.getByText('Harbor Net').waitFor();
  for(const text of ['Harbor story','45 min','Drama','continuing','First aired','Next airing']) await facts.getByText(text,{exact:true}).waitFor();
  assert.match(await facts.getByRole('link',{name:'IMDb'}).getAttribute('href'),/tt1234567/);
  assert.match(await facts.getByRole('link',{name:'TVDB'}).getAttribute('href'),/97101/);
  // Each season has its own Air date header. The pilot and file assertions belong to Season 1.
  const table=detail.getByRole('region',{name:'Episode list'}).getByRole('region',{name:'Season 1',exact:true});
  await table.getByRole('columnheader',{name:'Air date'}).waitFor();
  const pilotRow=table.getByRole('row').filter({hasText:'Calendar pilot'});
  await pilotRow.getByText('Not aired yet').waitFor();
  await pilotRow.getByText('Overview',{exact:true}).click();
  await pilotRow.getByText('Pilot story',{exact:false}).first().waitFor();
  await table.getByText('HDTV-720p',{exact:true}).waitFor();
  await table.getByText('s01e02.mkv',{exact:true}).waitFor();
  await table.getByText('Full path',{exact:true}).click();
  await table.getByText('/owned-calendar/tv/harbor/s01e02.mkv',{exact:true}).waitFor();
  assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),'390px series detail overflow');
  await page.setViewportSize({width:1280,height:900});
  // Reasoning (#904): Series detail renders complete per-season collapsible accordions without
  // slicing seasons across flat 25-row pages; verify all 27 episodes across Specials, Season 1,
  // and Season 2 render intact and that reverse order reorders all seasons/episodes cleanly.
  const order = button(detail,'Highest season and episode first');
  await detail.getByText('Showing 27 of 27 episodes across 3 seasons',{exact:true}).waitFor();
  const boxes=detail.getByRole('region',{name:'Episode list'}).getByRole('checkbox');
  assert.equal(await boxes.count(),27);
  await detail.getByRole('checkbox',{name:'Select S2 E23 Harbor followup 23'}).waitFor();
  await button(detail,'Select all episodes').click();
  await order.click();
  await detail.getByText('Showing 27 of 27 episodes across 3 seasons',{exact:true}).waitFor();
  assert.equal(await order.getAttribute('aria-pressed'),'true');
  assert.equal(await button(detail,'Monitor selected episodes').count(),0);
  assert.equal(await boxes.count(),27);
  assert.match(await boxes.first().getAttribute('aria-label'),/^Select S2 E23 /);
  await order.click();
  await detail.getByRole('checkbox',{name:'Select S1 E1 Calendar pilot'}).waitFor();
  // The same text also labels the settings overview. Open the disclosure.
  const settings=detail.locator('summary').filter({hasText:/^Library settings$/});
  await settings.click();
  await detail.getByLabel('Series type',{exact:true}).selectOption('anime');
  assert.ok(await button(detail,'Unmonitor series').isDisabled(),'A title refresh must preserve unsaved settings');
  await detail.getByText('Edit multiple seasons',{exact:true}).press('Enter');
  const seasons=detail.getByRole('group',{name:'Season monitoring'});
  assert.ok(await button(seasons,'Monitor all seasons').isDisabled(),'Dirty title settings must survive seasonal editing');
  await button(detail,'Save settings').click();
  await page.getByText('Changes saved.',{exact:true}).waitFor();
  await detail.getByText('Edit multiple seasons',{exact:true}).press('Enter');
  await button(seasons,'Monitor all seasons').click();
  await seasons.getByLabel(/^Season 1/).selectOption('unmonitor');
  // Re-ordering reloads the title. The mixed selection belongs to that
  // series and must still be editable after the child component remounts.
  await order.click();
  await detail.getByRole('checkbox',{name:'Select S2 E23 Harbor followup 23'}).waitFor();
  assert.ok(await button(seasons,'Save season changes (3)').isVisible(),
    'The mixed season draft must survive episode re-ordering');
  await order.click();
  await button(seasons,'Save season changes (3)').waitFor();
  assert.ok(await button(detail,'Season 1: monitored').isDisabled(),
    'An individual season edit must not overwrite a pending mixed selection');
  // Library titles are links (#327): they navigate, so new-tab clicks and address copying must work.
  const other=collection.getByRole('link',{name:/^Calendar Daily/});
  let discard='';
  page.once('dialog',async dialog=>{discard=dialog.message();await dialog.dismiss();});
  await other.click();
  assert.equal(discard,'Discard unsaved season changes?');
  assert.ok(await button(seasons,'Save season changes (3)').isVisible());
  const mixed=await save(button(seasons,'Save season changes (3)'),'tv/series/'+series.harbor);
  assert.deepEqual(mixed.seasons,[{number:0,monitored:true},{number:1,monitored:false},{number:2,monitored:true}]);
  const all=async()=> (await api('episodes?series_id='+series.harbor+'&limit=100')).items;
  const rows=await all();
  assert.equal(rows.length,27);
  for(const e of rows) assert.equal(e.monitored,e.season!==1);
  const pilot=detail.getByRole('checkbox',{name:'Select S1 E1 Calendar pilot'});
  await pilot.check();
  const request=await save(button(detail,'Monitor selected episodes'),'episodes/monitor');
  assert.deepEqual(request,{episode_ids:[episodes.pilot],monitored:true});
  await button(detail,'Unmonitor Calendar pilot').waitFor();
  await pilot.check();
  await order.click();
  await detail.getByRole('checkbox',{name:'Select S2 E23 Harbor followup 23'}).waitFor();
  assert.equal(await button(detail,'Monitor selected episodes').count(),0,'Selections must clear across detail reloads');
  await order.click();
  for(const ep of rows.slice(25)) {
    await detail.getByRole('checkbox',{name:`Select S${ep.season} E${ep.number} ${ep.title}`}).check();
  }
  const second=await save(button(detail,'Unmonitor selected episodes'),'episodes/monitor');
  assert.deepEqual(second.episode_ids,rows.slice(25).map(e=>e.id));
  for(const [i,e] of (await all()).entries()) assert.equal(e.monitored,i<25&&(e.season!==1||e.id===episodes.pilot));
  assert.equal((await api('tv/series/'+series.harbor)).seasons.find(s=>s.number===1).monitored,false);

  // Confirmation must clear the previous owner's choices, including on return.
  await detail.getByText('Edit multiple seasons',{exact:true}).press('Enter');
  await seasons.getByLabel(/^Specials/).selectOption('unmonitor');
  assert.ok(await button(seasons,'Save season changes (1)').isVisible());
  let confirmed='';
  page.once('dialog',async dialog=>{confirmed=dialog.message();await dialog.accept();});
  await other.click();
  assert.equal(confirmed,'Discard unsaved season changes?');
  await detail.getByRole('heading',{name:'Calendar Daily',exact:true}).waitFor();
  await collection.getByRole('link',{name:/^Calendar Harbor/}).click();
  await detail.getByText('Edit multiple seasons',{exact:true}).press('Enter');
  assert.ok(await button(seasons,'Reset changes').isDisabled());

  // Two series do not share season numbers or a series switch. The last page
  // of Harbor also has explicit episode exceptions under a monitored season.
  const dailyPath='tv/series/'+series.daily;
  const off=await page.request.put(origin+'/api/v1/'+dailyPath,
    {data:{seasons:[{number:2026,monitored:false}]}});
  assert.equal(off.status(),200);
  await button(collection,'Select titles on this page').click();
  const toggle=collection.getByText('Edit seasons for selection',{exact:true});
  await toggle.press('Enter');
  const selection=collection.getByRole('group',{name:'Selected series seasons',exact:true});
  const loadSeasons=button(selection,'Load seasons');
  const saveSeasons=button(selection,'Save selected seasons');
  const reloadSeasons=button(selection,'Reload seasons');
  const harbor=selection.getByRole('group',{name:/Calendar Harbor/});
  const daily=selection.getByRole('group',{name:/Calendar Daily/});
  const special=harbor.getByLabel(/^Specials/);
  const annual=daily.getByLabel(/^Season 2026/);
  const preview=url=>url.pathname==='/api/v1/tv/series'&&url.searchParams.get('include_seasons')==='true';
  await page.route(preview,async route=>{
    const response=await route.fetch();
    const data=await response.json();
    data.items[0].media_type='movies';
    await route.fulfill({response,json:data});
  },{times:1});
  await loadSeasons.click();
  await selection.getByRole('alert').filter({hasText:'did not match'}).waitFor();
  assert.equal(await saveSeasons.count(),0);
  await loadSeasons.click();
  const choose=async()=>{
    await special.selectOption('unmonitor');
    await annual.selectOption('monitor');
  };
  await choose();
  // A second client changes only an exception while the first client is editing.
  const change=await page.request.put(origin+'/api/v1/episodes/monitor',
    {data:{episode_ids:[episodes.hidden],monitored:true}});
  assert.equal(change.status(),200);
  const endpoint=origin+'/api/v1/tv/series/bulk';
  const conflict=page.waitForResponse(endpoint);
  await saveSeasons.click();
  assert.equal((await conflict).status(),409);
  await page.getByRole('alert').filter({hasText:'Series or monitoring changed'}).waitFor();
  assert.ok(await saveSeasons.isDisabled());
  assert.equal((await api('tv/series/'+series.harbor)).seasons[0].monitored,true);
  await reloadSeasons.click();
  await choose();
  const batch=await save(saveSeasons,'tv/series/bulk');
  assert.deepEqual(batch.items.map(item=>[item.id,item.patch]).sort(),[
    [series.harbor,{seasons:[{number:0,monitored:false}]}],
    [series.daily,{seasons:[{number:2026,monitored:true}]}],
  ].sort());
  for(const item of batch.items)assert.match(item.expected_season_revision,/^[a-f0-9]{64}$/);
  await page.getByText('Saved seasons for 2 selected series.',{exact:true}).waitFor();
  await detail.getByRole('button',{name:'Specials: unmonitored',exact:true}).waitFor();
  const [a,b]=await Promise.all([api('tv/series/'+series.harbor),api(dailyPath)]);
  assert.deepEqual([a.monitored,b.monitored],[true,false]);
  assert.deepEqual(a.seasons.map(s=>s.monitored),[false,false,true]);
  assert.deepEqual(b.seasons.map(s=>s.monitored),[true]);
  for(const [i,e] of (await all()).entries())assert.equal(e.monitored,e.id===episodes.pilot||(i<25&&e.season===2));
  assert.equal((await api('movies/'+movies.triple)).monitored,true);

  // The write commits before the browser gets a mismatched receipt. Check
  // the active detail from the service, then require an explicit fresh review.
  await button(collection,'Select titles on this page').click();
  await toggle.press('Enter');
  await loadSeasons.click();
  await special.selectOption('monitor');
  await page.route(endpoint,async route=>{
    const response=await route.fetch();
    const items=await response.json();
    items[0].media_type='movies';
    await route.fulfill({response,json:items});
  },{times:1});
  const single=await save(saveSeasons,'tv/series/bulk');
  assert.deepEqual(single.items.map(item=>item.id),[series.harbor]);
  await page.getByRole('alert').filter({hasText:'unexpected titles'}).waitFor();
  await detail.getByRole('button',{name:'Specials: monitored',exact:true}).waitFor();
  assert.ok(await saveSeasons.isDisabled());
  await reloadSeasons.click();
  await special.locator('option:checked').filter({hasText:'Keep monitored'}).waitFor({state:'attached'});
  assert.ok(await saveSeasons.isDisabled());
  await button(collection,'Clear selection').click();

  for(const domain of ['tv','movies']) {
    const isTv=domain==='tv';
    const path=isTv?'tv/series':'movies';
    const profile=await api(domain+'/quality-profiles',{name:'Editor '+domain,items:[{kind:'quality',quality_id:3,allowed:true,min_size:0}],
      policy:{upgrade_allowed:false,cutoff:{kind:'quality',quality_id:3},min_format_score:0,cutoff_format_score:0,
        min_upgrade_format_score:1,language_id:isTv?null:-2,format_items:[]}});
    const tag=await api(domain+'/tags',{label:'editor-'+domain});
    if (!isTv) await page.setViewportSize({width:390,height:844});
    await page.goto(origin+'/#/'+path);
    await collection.getByRole('heading',{name:isTv?'Series':'Movies',exact:true}).waitFor();
    await button(collection,'Select titles on this page').click();
    if(!isTv)assert.equal(await toggle.count(),0);
    await collection.getByText('Edit selected titles',{exact:true}).press('Enter');
    const editor=collection.getByRole('group',{name:/2 selected/});
    if (isTv) {
      // A response from the wrong domain must never enable a profile write.
      await page.route('**/api/v1/tv/quality-profiles?*',async route=>{
        const response=await route.fetch();
        await route.fulfill({response,json:{...await response.json(),media_type:'movies'}});
      },{times:1});
      await button(editor,'Load profiles').click();
      await editor.getByRole('alert').filter({hasText:'did not match'}).waitFor();
      assert.ok(await button(editor,'Save selected titles').isDisabled());
    }
    await button(editor,'Load profiles').click();
    await editor.getByLabel(/^Quality profile/).selectOption({label:profile.name});
    const patch={quality_profile_id:profile.id};
    if(isTv) {
      await editor.getByLabel(/^New seasons/).selectOption('none');
      // Reasoning (#908): season folder copy now accurately reflects automated import + Rename support (#648).
      await editor.getByText(/Automatic imports and Rename place episodes in season and specials folders/).waitFor();
      await editor.getByLabel(/^Season folders/).selectOption({label:'Do not use folders'});
      Object.assign(patch,{monitor_new_items:'none',season_folder:false});
    } else {
      await editor.getByLabel(/^Minimum availability/).selectOption('released');
      patch.minimum_availability='released';
    }
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    const bulk=await saveDuringRefresh(button(editor,'Save selected titles'),path,profile);
    assert.deepEqual(bulk.patch,patch);
    assert.deepEqual(bulk.ids.sort(),[series.harbor,series.daily].sort());
    await page.getByText('Saved settings for 2 selected titles.',{exact:true}).waitFor();
    for(const item of (await api(path)).items) {
      for(const [key,value] of Object.entries(patch)) assert.equal(item.settings[key],value);
    }
    if(isTv) assert.equal((await api('movies/'+movies.triple)).settings.quality_profile_id,null);

    // The local edit protects only the overlapping read. A later refresh must
    // observe a profile removed through a separate API request.
    const later=await page.request.put(origin+'/api/v1/'+path+'/'+bulk.ids[0],{data:{quality_profile_id:null}});
    assert.equal(later.status(),200,await later.text());
    await button(collection,'Refresh library').click();
    await collection.and(page.locator('[aria-busy="false"]')).waitFor();
    assert.equal(await collection.getByText(profile.name,{exact:true}).count(),1);

    await button(collection,'Select titles on this page').click();
    if (isTv) {
      // Equal numeric IDs do not make a movie response a valid TV assignment.
      await page.route(origin+'/api/v1/tv/series/'+series.harbor,async route=>{
        const response=await route.fetch();
        await route.fulfill({response,json:{...await response.json(),media_type:'movies'}});
      },{times:1});
    }
    await button(collection,'Edit tags for selection').click();
    if (isTv) {
      await tags.getByRole('alert').filter({hasText:'did not match the selected titles'}).waitFor();
      assert.ok(await button(tags,'Apply tags').isDisabled());
      await button(tags,'Reload tags and assignments').click();
    }
    await tags.getByLabel(/^Tag action/).selectOption('replace');
    await tags.getByLabel(tag.label,{exact:true}).check();
    if (!isTv) {
      // The server commits, but a mismatched receipt must require a scoped readback.
      await page.route(origin+'/api/v1/movies/editor',async route=>{
        const response=await route.fetch();
        const rows=await response.json();
        rows[0].media_type='tv';
        await route.fulfill({response,json:rows});
      },{times:1});
    }
    const assigned=await save(button(tags,'Apply tags'),path+'/editor');
    assert.deepEqual(assigned.patch,{tags:{mode:'replace',ids:[tag.id]}});
    assert.deepEqual(assigned.ids.sort(),bulk.ids);
    if (!isTv) {
      await tags.getByRole('alert').filter({hasText:'Assignment outcome unknown'}).waitFor();
      assert.ok(await button(tags,'Apply tags').isDisabled());
      await button(tags,'Reload tags and assignments').click();
      await tags.getByRole('region',{name:'Current tag assignments'}).getByText(tag.label,{exact:false}).first().waitFor();
      assert.ok(await button(tags,'Apply tags').isEnabled());
    }
    for(const item of (await api(path)).items) assert.deepEqual(item.tag_ids,[tag.id]);
    if(isTv) assert.deepEqual((await api('movies/'+movies.triple)).tag_ids,[]);
  }
  assert.equal((await api('tv/series/'+series.harbor)).settings.series_type,'anime');
  await page.setViewportSize({width:390,height:844});
  await page.goto(origin+'/#/movies/'+movies.triple);
  const movieFacts=detail.getByRole('region',{name:'Movie details'});
  // Reasoning (#908): MovieFactsPanel now formats runtime via Radarr movieRuntimeFormat, defaulting to hours_minutes ('1h 38m').
  for (const text of ['1h 38m','released','Cinema','Digital','Physical']) await movieFacts.getByText(text,{exact:true}).waitFor();
  assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),'390px movie detail overflow');
  assert.deepEqual(errors,[]);
} finally {await browser.close();}
