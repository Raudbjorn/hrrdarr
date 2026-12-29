// Owned library_ui_fixture only: real HTTP, no installed services. The command worker is
// stopped before any search is admitted, so Wanted searches stay queued and never reach a
// provider; assertions read the durable commands back through the production API.
import assert from 'node:assert/strict';
import { workspaceLink } from './workspace.mjs';
import {join} from 'node:path';
import {screenshotDir} from './screenshots.mjs';
const { launchChromium } = await import('./playwright.mjs');
const origin=process.env.UI_URL,fixture=JSON.parse(process.env.UI_FIXTURE_JSON||'{}');
assert.equal(new URL(origin).hostname,'127.0.0.1');
assert.equal(new URL(fixture.api).hostname,'127.0.0.1');
const artifacts=await screenshotDir('wanted');
const browser=await launchChromium();
const page=await browser.newPage({locale:'en-US',timezoneId:'UTC'});page.setDefaultTimeout(20000);
const errors=[];page.on('pageerror',error=>errors.push(error.message));
let groupConfirmation = '';
page.on('dialog',dialog=>{
 if(groupConfirmation && dialog.type()==='confirm' && dialog.message().includes(groupConfirmation)){
   groupConfirmation=''; void dialog.accept(); return;
 }
 errors.push(`Unexpected dialog: ${dialog.message()}`);void dialog.dismiss();});
// Times follow the default preferences: the browser's zone and clock.
const shown=(iso,time=true)=>new Intl.DateTimeFormat('en-US',{timeZone:'UTC',dateStyle:'medium',...(time?{timeStyle:'medium'}:{})}).format(new Date(iso));
async function api(method,path,data,status=200){
 const response=await page.request[method](origin+path,{...(data===undefined?{}:{data}),timeout:10000});
 assert.equal(response.status(),status,`${method} ${path}: ${await response.text()}`);return status===204?null:response.json();
}
async function until(read,accept,label,timeoutMs=20000){
 const deadline=Date.now()+timeoutMs;let last;
 while(Date.now()<deadline){last=await read();if(accept(last))return last;await page.waitForTimeout(100);}
 assert.fail(`${label}: ${JSON.stringify(last)}`);
}
const wanted=page.getByRole('region',{name:'Wanted',exact:true});
const search=wanted.getByRole('region',{name:'Wanted search',exact:true});
const table=name=>wanted.getByRole('table',{name,exact:true});
async function rowsOf(name){await table(name).waitFor();await until(()=>table(name).getAttribute('aria-busy'),v=>v==='false','Table stayed busy');return table(name).getByRole('row').allInnerTexts();}
async function chooseProviders(indexer){
 const select=search.getByLabel(/^Wanted search indexer/);
 await until(()=>select.locator('option').allTextContents(),opts=>opts.some(o=>o.trim()===indexer.name),'Indexer option missing');
 await select.selectOption(indexer.id);
 assert.equal(await search.getByLabel(/^Wanted download client/).inputValue(),'');
}
async function admitted(click){
 const response=page.waitForResponse(r=>r.request().method()==='POST'&&/^\/api\/v1\/(tv|movies)\/wanted\/search$/.test(new URL(r.url()).pathname));
 await click();const reply=await response;assert.equal(reply.status(),202,await reply.text());return reply.json();
}
// Both failure boundaries retain the original TV endpoint and body, including search-all.
async function uncertainAdmission(click, admittedBeforeLoss){
 const endpoint='**/api/v1/tv/wanted/search';let originalBody,originalReceipt;
 const loseResponse=async route=>{
  originalBody=route.request().postDataJSON();
  if(admittedBeforeLoss){const response=await route.fetch();assert.equal(response.status(),202);originalReceipt=await response.json();}
  await route.abort('failed');
 };
 await page.route(endpoint,loseResponse);
 try{
  await click();
  await search.getByRole('button',{name:'Retry same search request',exact:true}).waitFor();
  const moviesSwitch=wanted.getByRole('navigation',{name:'Wanted media type'}).getByRole('button',{name:'Movies',exact:true});
  assert.equal(await moviesSwitch.isDisabled(),true,'An uncertain TV request must prevent changing its target domain');
  await moviesSwitch.dispatchEvent('click');
  assert.equal(await moviesSwitch.getAttribute('aria-pressed'),'false','The handler also rejects domain changes while pending');
 }finally{await page.unroute(endpoint,loseResponse);}
 const request=page.waitForRequest(r=>r.method()==='POST'&&new URL(r.url()).pathname==='/api/v1/tv/wanted/search');
 const receipt=await admitted(()=>search.getByRole('button',{name:'Retry same search request',exact:true}).click());
 assert.deepEqual((await request).postDataJSON(),originalBody,'Retry preserves the exact request identity and selection');
 assert.equal(receipt.replayed,admittedBeforeLoss);
 return originalReceipt??receipt;
}
async function commandsFor(type,id){return (await api('get',`/api/v1/search/commands?target_type=${type}&target_id=${id}`)).items;}
try{
 // Stop the shared worker first: admitted searches must stay queued in this owned fixture.
 await api('post','/api/fixture/stop-command-worker',undefined,204);
 const download=category=>({category,imported_category:null,recent_priority:0,older_priority:0,tags:[]});
 await api('post','/api/v1/providers',{name:'Wanted client',enabled:true,priority:1,settings:{implementation:'qbittorrent',endpoint:fixture.provider_origin,tv:download('tv'),movies:download('movies')},credentials:{kind:'username_password',username:'fixture-user',password:'fixture-good'}},201);
 const indexer=await api('post','/api/v1/providers',{name:'Wanted indexer',enabled:true,priority:1,settings:{implementation:'torznab',endpoint:`${fixture.provider_origin}/torznab`,tv:{categories:[5030],anime_categories:[]},movies:{categories:[2000]}},credentials:{kind:'api_key',api_key:'fixture-good'}},201);
 const profile=domain=>api('post',`/api/v1/${domain}/quality-profiles`,{name:`Wanted ${domain}`,items:[{kind:'quality',quality_id:4,allowed:true},{kind:'quality',quality_id:3,allowed:true}],policy:{upgrade_allowed:true,cutoff:{kind:'quality',quality_id:3},min_format_score:0,cutoff_format_score:0,min_upgrade_format_score:1,language_id:domain==='movies'?-1:null,format_items:[]}},201);
 const tvProfile=await profile('tv'),movieProfile=await profile('movies');
 const seeded=await api('post','/api/fixture/wanted-seed',{tv_profile_id:tvProfile.id,movie_profile_id:movieProfile.id});
 const {episodes,movies}=seeded;
 assert.equal(episodes.pilot,movies.alpha,'Fixture keeps colliding numeric episode/movie IDs');

 await page.goto(`${origin}/#/wanted/missing`);
 await wanted.getByRole('heading',{name:'Wanted',exact:true}).waitFor();
 assert.equal(await workspaceLink(page, 'Missing').getAttribute('aria-current'),'page');
 let rows=await rowsOf('Missing episodes');
 assert.equal(rows.length,3,rows.join('\n'));
 assert.ok(rows[1].includes('Wanted pilot')&&rows[1].includes('S01E01')&&rows[1].includes(shown('2020-01-01',false)),rows[1]);
 assert.ok(rows[2].includes('Wanted second'));
 assert.ok(!rows.join('\n').includes('Wanted future'),'Future episodes are not missing');
 await wanted.getByText('Showing 1–2 of 2 missing episodes.',{exact:false}).waitFor();
 // Last searched column: native fact, never-searched explicit; the time is machine-readable.
 assert.ok(rows[0].includes('Last searched'),rows[0]);
 assert.ok(rows[1].includes(shown('2023-11-14T22:13:20Z')),rows[1]);
 assert.ok(rows[2].includes('Never searched'),rows[2]);
 assert.equal(await table('Missing episodes').locator('time[datetime="2023-11-14T22:13:20Z"]').count(),1);
 const sortBy=wanted.getByLabel('Sort by',{exact:true}),direction=wanted.getByLabel('Sort direction',{exact:true});
 await sortBy.selectOption('last_search');
 await until(async()=>(await rowsOf('Missing episodes')).slice(1).map(r=>r.includes('Wanted second')?'second':'pilot').join(),v=>v==='second,pilot','Never searched first ascending');
 const tvSorted=await api('get','/api/v1/tv/wanted/missing?sort=last_search');
 assert.deepEqual(tvSorted.items.map(i=>[i.target.id,i.last_search_time,i.last_search_source]),[[episodes.second,null,null],[episodes.pilot,'2023-11-14T22:13:20Z','native']]);
 await direction.selectOption('desc');
 await until(async()=>(await rowsOf('Missing episodes')).slice(1).map(r=>r.includes('Wanted second')?'second':'pilot').join(),v=>v==='pilot,second','Never searched last descending');
 await direction.selectOption('asc');await sortBy.selectOption('air_date');
 rows=await until(()=>rowsOf('Missing episodes'),r=>r.length===3&&r[1].includes('Wanted pilot'),'Air date sort restored');
 if(artifacts)await page.screenshot({path:join(artifacts,'wanted-tv-missing-desktop.png'),fullPage:true});

 // Keyboard selection, then search selected with default client selection.
 const pilot=table('Missing episodes').getByRole('checkbox',{name:/^Select Wanted Harbor S01E01 Wanted pilot$/});
 await pilot.focus();await page.keyboard.press('Space');assert.equal(await pilot.isChecked(),true);
 await chooseProviders(indexer);
 const selected=await uncertainAdmission(()=>search.getByRole('button',{name:'Search selected (1)',exact:true}).click(),false);
 assert.deepEqual(selected.commands.map(c=>c.target),[{media_type:'episode',id:episodes.pilot}]);
 await search.getByText('Queued 1 episode for automatic search; 1 matched.',{exact:true}).waitFor();
 let stored=await commandsFor('episode',episodes.pilot);
 assert.equal(stored.length,1);assert.equal(stored[0].id,selected.commands[0].command_id);
 assert.deepEqual([stored[0].mode,stored[0].status,stored[0].source.selection_kind,stored[0].source.indexer_id],['automatic','queued','default',indexer.id]);
 assert.equal((await commandsFor('movie',movies.alpha)).length,0,'Episode search never targets the equal-numbered movie');
 await search.getByRole('list',{name:'Queued searches'}).getByText(`episode ${episodes.pilot}: queued`,{exact:true}).waitFor();

 // Search all: confirmation is explicit; the active pilot search is skipped, not duplicated.
 await search.getByRole('button',{name:'Search all',exact:true}).click();
 const confirm=search.getByRole('alertdialog',{name:'Search all missing episodes?'});
 // Larger lists now defer excess work instead of failing the entire request.
 await confirm.getByText(/across this list \(2 now\), up to 1024 per batch/).waitFor();
 await confirm.getByRole('button',{name:'Cancel search all',exact:true}).click();
 assert.equal(await confirm.count(),0);
 assert.equal((await commandsFor('episode',episodes.second)).length,0,'Cancelling confirmation admits nothing');
 await search.getByRole('button',{name:'Search all',exact:true}).click();
 const all=await uncertainAdmission(()=>confirm.getByRole('button',{name:'Confirm search all',exact:true}).click(),true);
 assert.deepEqual([all.matched,all.skipped_active,all.admitted],[2,1,1]);
 assert.deepEqual(all.commands.map(c=>c.target),[{media_type:'episode',id:episodes.second}]);
 // The retry returns the durable receipt, so its summary reports replay rather than fresh admission counts.
 await search.getByText('Earlier identical request read back: 1 episode already queued for search.',{exact:true}).waitFor();
 assert.equal((await commandsFor('episode',episodes.pilot)).length,1);
 assert.equal((await commandsFor('episode',episodes.second)).length,1);

 // Both existing searches are still active. Expanding the selected pilot to its
 // season and series must reuse the same monitored members without duplicating either.
 for(const [label,expected] of [['Search season 1','Wanted Harbor, season 1'],['Search series','Wanted Harbor']]){
   await pilot.check();
   groupConfirmation=expected;
   const group=await admitted(()=>search.getByRole('button',{name:label,exact:true}).click());
   assert.equal(groupConfirmation,'');
   assert.deepEqual([group.matched,group.skipped_active,group.admitted],[2,2,0]);
   assert.deepEqual((await api('get',`/api/v1/tv/wanted/search/${group.request_id}`)).commands,[]);
 }
 // Cutoff unmet TV via the route switch.
 await wanted.getByRole('navigation',{name:'Wanted lists'}).getByRole('button',{name:'Cutoff unmet',exact:true}).click();
 await until(()=>page.evaluate(()=>location.hash),hash=>hash==='#/wanted/cutoffunmet','Cutoff route');
 assert.equal(await workspaceLink(page, 'Cutoff').getAttribute('aria-current'),'page');
 rows=await rowsOf('Cutoff unmet episodes');
 assert.equal(rows.length,2,rows.join('\n'));
 assert.ok(rows[1].includes('Wanted low quality')&&rows[1].includes('HDTV-720p'),rows[1]);
 assert.ok(rows[1].includes(shown('2024-01-01T00:00:00Z')+' (imported)'),'Imported snapshot value is labelled as imported: '+rows[1]);
 assert.ok(!rows.join('\n').includes('Wanted good quality'));
 await wanted.getByLabel('Monitoring filter',{exact:true}).selectOption('unmonitored');
 await wanted.getByText('No cutoff unmet episodes for this filter.',{exact:false}).waitFor();
 await wanted.getByLabel('Monitoring filter',{exact:true}).selectOption('monitored');
 await rowsOf('Cutoff unmet episodes');

 // Movies cutoff: search all admits the typed movie target only.
 await wanted.getByRole('navigation',{name:'Wanted media type'}).getByRole('button',{name:'Movies',exact:true}).click();
 rows=await rowsOf('Cutoff unmet movies');
 assert.equal(rows.length,2,rows.join('\n'));assert.ok(rows[1].includes('Wanted Charlie')&&rows[1].includes('HDTV-720p'));
 await chooseProviders(indexer);
 await search.getByRole('button',{name:'Search all',exact:true}).click();
 const movieAll=await admitted(()=>search.getByRole('alertdialog',{name:'Search all cutoff unmet movies?'}).getByRole('button',{name:'Confirm search all',exact:true}).click());
 assert.deepEqual(movieAll.commands.map(c=>c.target),[{media_type:'movie',id:movies.charlie}]);
 stored=await commandsFor('movie',movies.charlie);assert.equal(stored.length,1);assert.equal(stored[0].source.media_type,'movies');
 await search.getByText('Queued 1 movie for automatic search; 1 matched.',{exact:true}).waitFor();
 await search.getByRole('button',{name:'Check search status',exact:true}).click();
 await search.getByText(/^Status of 1 searches: 1 queued\./).waitFor();

 // Movies missing: unavailable movies stay listed; the availability filter uses the policy.
 await wanted.getByRole('navigation',{name:'Wanted lists'}).getByRole('button',{name:'Missing',exact:true}).click();
 rows=await rowsOf('Missing movies');
 assert.equal(await workspaceLink(page, 'Missing').getAttribute('aria-current'),'page');
 assert.equal(rows.length,3,rows.join('\n'));
 assert.ok(rows[1].includes('Wanted Alpha')&&rows[1].includes('Available'));
 assert.ok(rows[2].includes('Wanted Bravo')&&rows[2].includes('Not yet available (released)'));
 await wanted.getByLabel('Availability filter',{exact:true}).selectOption('available');
 await until(async()=>(await rowsOf('Missing movies')).length,n=>n===2,'Availability filter');
 await wanted.getByLabel('Availability filter',{exact:true}).selectOption('all');
 await until(async()=>(await rowsOf('Missing movies')).length,n=>n===3,'Availability reset');
 rows=await rowsOf('Missing movies');
 assert.ok(rows[1].includes(shown('2025-06-15T15:06:40Z')),'Movie fact is its own, not the equal-numbered episode\'s: '+rows[1]);
 assert.ok(rows[2].includes('Never searched'),rows[2]);
 await wanted.getByLabel('Sort by',{exact:true}).selectOption('last_search');
 await until(async()=>(await rowsOf('Missing movies')).slice(1).map(r=>r.includes('Wanted Bravo')?'bravo':'alpha').join(),v=>v==='bravo,alpha','Movies: never searched first');
 const sorted=await api('get','/api/v1/movies/wanted/missing?sort=last_search');
 assert.deepEqual(sorted.items.map(i=>[i.target.id,i.last_search_source]),[[movies.bravo,null],[movies.alpha,'native']]);
 await wanted.getByLabel('Sort by',{exact:true}).selectOption('title');
 await until(async()=>(await rowsOf('Missing movies')).slice(1).map(r=>r.includes('Wanted Bravo')?'bravo':'alpha').join(),v=>v==='alpha,bravo','Title sort restored');

 // Selection actions use the existing monitoring writes and refresh membership.
 await table('Missing movies').getByRole('checkbox',{name:'Select Wanted Bravo (2099)',exact:true}).check();
 await wanted.getByRole('button',{name:'Unmonitor selected',exact:true}).click();
 await wanted.getByText('Unmonitored 1 movie.',{exact:true}).waitFor();
 await until(async()=>(await rowsOf('Missing movies')).length,n=>n===2,'Unmonitored movie leaves the monitored list');
 assert.equal((await api('get',`/api/v1/movies/${movies.bravo}`)).monitored,false);
 await wanted.getByLabel('Monitoring filter',{exact:true}).selectOption('unmonitored');
 await until(async()=>(await rowsOf('Missing movies')).join('\n'),t=>t.includes('Wanted Bravo')&&t.includes('Unmonitored'),'Unmonitored partition');
 if(artifacts)await page.screenshot({path:join(artifacts,'wanted-movies-missing-desktop.png'),fullPage:true});

 // Strict server validation is visible as an error state, not an empty list.
 const invalid=await page.request.get(`${origin}/api/v1/tv/wanted/missing?limit=0`);
 assert.equal(invalid.status(),400);assert.equal((await invalid.json()).error.code,'invalid_wanted_query');

 await page.setViewportSize({width:390,height:844});
 await wanted.getByRole('navigation',{name:'Wanted media type'}).getByRole('button',{name:'TV',exact:true}).click();
 await rowsOf('Missing episodes');
 // The narrow table must fit its container even when longer titles are populated.
 assert.ok(await table('Missing episodes').evaluate(node=>node.parentElement.scrollWidth<=node.parentElement.clientWidth));
 await wanted.getByLabel('Select all on this page',{exact:true}).waitFor();
 if(artifacts)await page.screenshot({path:join(artifacts,'wanted-tv-missing-mobile.png'),fullPage:true});
 // A held title names its download. The holder is added to the real response here; the API
 // side, with a real download, is covered by tests/library_suite/wanted_api.rs.
 const receiptId='0b6f4d0e-3c55-4c0a-9f0e-6f2f0f5c1a11',missing='**/api/v1/tv/wanted/missing?*';
 const holdPilot=async route=>{
  const response=await route.fetch(),body=await response.json();
  for(const item of body.items)if(item.target.id===episodes.pilot)item.held_by={receipt_id:receiptId,title:'Wanted.Harbor.S01E01.720p.HDTV.x264-HELD'};
  await route.fulfill({response,json:body});
 };
 await page.route(missing,holdPilot);
 await page.reload();
 rows=await rowsOf('Missing episodes');
 assert.ok(rows[1].includes('Held by Wanted.Harbor.S01E01.720p.HDTV.x264-HELD'),rows[1]);
 assert.ok(!rows[2].includes('Held by'),rows[2]);
 assert.ok(await table('Missing episodes').evaluate(node=>node.parentElement.scrollWidth<=node.parentElement.clientWidth),'A long release name must not widen the narrow table');
 if(artifacts)await page.screenshot({path:join(artifacts,'wanted-tv-held-mobile.png'),fullPage:true});
 await page.setViewportSize({width:1280,height:900});
 if(artifacts)await page.screenshot({path:join(artifacts,'wanted-tv-held-desktop.png'),fullPage:true});
 await table('Missing episodes').getByRole('link',{name:'Wanted.Harbor.S01E01.720p.HDTV.x264-HELD',exact:true}).click();
 await until(()=>page.evaluate(()=>location.hash),hash=>hash===`#/activity/queue/receipts/${receiptId}`,'Holder link');
 await page.unroute(missing,holdPilot);
 assert.deepEqual(errors,[]);
 console.log(JSON.stringify({wanted_browser:'passed',episode_commands:[selected.commands[0].command_id,all.commands[0].command_id],movie_command:movieAll.commands[0].command_id}));
}finally{await browser.close();}
