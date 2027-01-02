import { watchConfirms } from './playwright.mjs';
// Owned library_ui_fixture only: real HTTP and real clicks; every claim is read back through the
// production collections and library APIs. The fixture metadata mock serves the graph for tmdb 7000.
import assert from 'node:assert/strict';
import {join} from 'node:path';
import {screenshotDir} from './screenshots.mjs';
const { launchChromium } = await import('./playwright.mjs');
const origin=process.env.UI_URL,fixture=JSON.parse(process.env.UI_FIXTURE_JSON||'{}');
assert.equal(new URL(origin).hostname,'127.0.0.1');
assert.equal(new URL(fixture.api).hostname,'127.0.0.1');
const artifacts=await screenshotDir('collections');
const browser=await launchChromium();
const context=await browser.newContext({viewport:{width:1280,height:1000}});
const page=await context.newPage();page.setDefaultTimeout(20000);
const errors=[];page.on('pageerror',error=>errors.push(error.message));
let discardDraft=false;
void watchConfirms(page, message => {
 if(discardDraft && message==='Discard the current add form?'){
  discardDraft=false; return true;
 }
 errors.push(`Unexpected dialog: ${message}`);return false;});
async function api(method,path,data,status=200){
 const response=await page.request[method](origin+path,{...(data===undefined?{}:{data}),timeout:10000});
 assert.equal(response.status(),status,`${method} ${path}: ${await response.text()}`);return status===204?null:response.json();
}
async function until(read,accept,label,ms=20000){
 const deadline=Date.now()+ms;let last;
 while(Date.now()<deadline){last=await read();if(accept(last))return last;await page.waitForTimeout(150);}
 assert.fail(`${label}: ${JSON.stringify(last)}`);
}
try{
 const seed=await api('post','/api/fixture/collections-seed',{});
 const CID=seed.collection_id;
 const tag=await api('post','/api/v1/movies/tags',{label:'saga-added'},200).catch(async()=>api('post','/api/v1/movies/tags',{label:'saga-added'},201));
 const collection=()=>api('get',`/api/v1/movies/collections/${CID}`);
 const libraryMovies=async()=>{const all=[];for(let o=0;;o+=100){const p=await api('get',`/api/v1/movies?limit=100&offset=${o}`);all.push(...p.items);if(all.length>=p.total||p.items.length===0)return all;}};
 const inCollection=async()=>{const c=await collection();const ids=new Set(c.movies.map(m=>m.movie_id).filter(x=>x!==null));return (await libraryMovies()).filter(m=>ids.has(m.id));};

 // The worker may enqueue an automatic refresh right after seeding; let it settle so the manual run is unambiguous.
 await until(async()=>(await api('get','/api/v1/movies/collections/refresh-commands?limit=5')).items.length,n=>n>0,'automatic refresh enqueued',5000).catch(()=>{});
 await until(async()=>(await api('get','/api/v1/movies/collections/refresh-commands?limit=5')).items.some(c=>['queued','running','retry_wait'].includes(c.status)),active=>!active,'automatic refresh settles',30000);
 // Simulate a pending first fetch on the first list read. The retry uses the real worker.
 const listPattern='**/api/v1/movies/collections?*';
 await page.route(listPattern,async route=>{
   const response=await route.fetch();
   const list=await response.json();
   const first=list.items.find(c=>c.id===CID);
   Object.assign(first,{graph_complete:false,last_info_sync:null,refresh_failed:false});
   await route.fulfill({response,json:list});
 },{times:1});
 await page.goto(`${origin}/#/collections`);
 const region=page.getByRole('region',{name:'Collections',exact:true});
 await region.waitFor();
 const row=region.getByRole('list',{name:'Collection list'}).getByRole('listitem').filter({hasText:'Fixture Saga'});
 await row.waitFor();
 await row.getByText('Members not loaded yet').waitFor();
 assert.doesNotMatch(await row.innerText(),/in library|missing|downloaded/);
 const retry=page.waitForRequest(r=>r.method()==='POST' && r.url().endsWith('/collections/refresh-commands'));
 await row.getByRole('button',{name:'Refresh Fixture Saga'}).click();
 assert.deepEqual((await retry).postDataJSON(),{collection_id:CID});
 await row.getByText(/1 of \d in library/).waitFor();
 assert.match(await row.innerText(),/1 of \d in library/);
 assert.match(await row.innerText(),/No policy configured/);
 await page.screenshot({path:join(artifacts,'collections-list.png'),fullPage:true});

 // Monitoring before the policy is complete is rejected by the server and shown verbatim.
 await row.getByRole('checkbox',{name:'Monitor Fixture Saga',exact:true}).click();
 await region.getByRole('alert').filter({hasText:'requires a quality profile, root folder and minimum availability'}).waitFor();
 assert.equal((await collection()).monitored,false);
 assert.equal(await row.getByRole('checkbox',{name:'Monitor Fixture Saga',exact:true}).isChecked(),false);

 // Configure the policy through the detail editor.
 await row.getByRole('button',{name:/Details for Fixture Saga/}).click();
 const detail=region.getByRole('region',{name:'Collection details'});
 const form=detail.getByRole('form',{name:'Collection settings'});
 await form.waitFor();
 await form.getByLabel('Quality profile').selectOption({label:'Collection profile'});
 await form.getByLabel('Root folder').selectOption({label:seed.movie_root});
 await form.getByLabel('Minimum availability').selectOption('released');
 await form.getByLabel(/Search on add/).check();
 await form.getByLabel('saga-added').check();
 // A saved-policy readback must finish before a new draft can be edited.
 let releaseReadback, readbackStarted;
 const readbackGate=new Promise(resolve=>{releaseReadback=resolve;});
 const readbackPending=new Promise(resolve=>{readbackStarted=resolve;});
 const detailUrl=`**/api/v1/movies/collections/${CID}`;
 const delayReadback=async route=>{
  if(route.request().method()!=='GET'){await route.continue();return;}
  const response=await route.fetch();readbackStarted();
  await readbackGate;await route.fulfill({response});
 };
 await page.route(detailUrl,delayReadback);
 await form.getByRole('button',{name:'Save settings'}).click();
 await readbackPending;
 assert.equal(await form.getByLabel('Minimum availability').isDisabled(),true);
 assert.equal(await form.getByRole('button',{name:'Save settings'}).isDisabled(),true);
 releaseReadback();
 await region.getByRole('status').filter({hasText:'Collection settings saved.'}).waitFor();
 await page.unroute(detailUrl,delayReadback);
 assert.equal(await form.getByLabel('Minimum availability').isEnabled(),true);
 const configured=await collection();
 assert.equal(configured.quality_profile_id,seed.quality_profile_id);
 assert.equal(configured.root_folder_path,seed.movie_root);
 assert.equal(configured.minimum_availability,'released');
 assert.equal(configured.search_on_add,true);
 assert.deepEqual(configured.tag_ids,[tag.id]);
 assert.equal(configured.monitored,false);
 await page.screenshot({path:join(artifacts,'collections-configured.png'),fullPage:true});

 // Refresh: command runs against the mock metadata service and the collection gains missing members.
 await region.getByRole('button',{name:'Refresh collections',exact:true}).click();
 await region.locator('[data-refresh-status="succeeded"]').waitFor();
 assert.match(await region.locator('[data-refresh-status]').innerText(),/Refresh succeeded: 1 collection checked, 0 failed, 0 movies added/);
 const refreshed=await until(collection,c=>c.movie_count===3,'collection members after refresh');
 assert.equal(refreshed.missing_movie_count,2);
 assert.equal(refreshed.library_movie_count,1);
 assert.ok(refreshed.last_info_sync);
 assert.deepEqual(refreshed.movies.filter(m=>m.movie_id===null).map(m=>m.title).sort(),['Fixture Saga Three','Fixture Saga Two']);
 assert.equal((await inCollection()).length,1,'unmonitored collection adds nothing to the library');
 const missingList=detail.getByRole('list',{name:'Missing movies'});
 await until(()=>missingList.getByRole('listitem').count(),n=>n===2,'two missing movies shown');
 assert.match(await missingList.innerText(),/Fixture Saga Two \(2003\)/);
 assert.doesNotMatch(await row.innerText(),/Never synced/);
 // Detail facts (#122): graph-sourced original title, certification, ratings and overview; progress;
 // artwork routes fall back to text while no artwork is cached.
 const two=missingList.getByRole('listitem').filter({hasText:'Fixture Saga Two'});
 const twoText=await two.innerText();
 for(const fact of [/Original title: Saga Dos/,/Rated PG/,/TMDb 6\.8 \(120 votes\)/,/The second fixture film\./,/Available to add/])assert.match(twoText,fact);
 assert.equal(refreshed.progress.total,3);
 assert.equal(refreshed.progress.available,2);
 await until(()=>detail.locator('[data-collection-progress]').innerText(),t=>/0 of 3 downloaded/.test(t),'collection progress shown');
 assert.equal(await detail.getByRole('group',{name:'Collection progress'}).locator('progress').getAttribute('value'),'0');
 assert.ok(await detail.getByText('No poster').count()>=1,'missing artwork falls back to text');
 // Exclusion editor round trip through the import-list exclusion API, read back from the server.
 await two.getByRole('button',{name:'Exclude Fixture Saga Two',exact:true}).click();
 await region.getByRole('status').filter({hasText:'Fixture Saga Two excluded from automatic additions.'}).waitFor();
 const excludedMember=(await until(collection,c=>c.movies.find(m=>m.tmdb_id===7002)?.state==='excluded','member excluded')).movies.find(m=>m.tmdb_id===7002);
 const listed=await api('get','/api/v1/importlist/exclusions?media_type=movies&limit=500');
 assert.ok(listed.items.some(e=>e.id===excludedMember.exclusion.list_exclusion_id&&e.external_id===7002));
 await two.getByRole('button',{name:'Remove exclusion for Fixture Saga Two',exact:true}).click();
 await region.getByRole('status').filter({hasText:'Exclusion removed for Fixture Saga Two.'}).waitFor();
 const restored=await until(collection,c=>c.movies.find(m=>m.tmdb_id===7002)?.state==='available','member exclusion removed');
 assert.equal(restored.movies.find(m=>m.tmdb_id===7002).exclusion,null);
 assert.equal(restored.movie_count,3,'exclusion edits never change membership');
 assert.equal((await inCollection()).length,1,'exclusion edits add nothing to the library');
 await page.screenshot({path:join(artifacts,'collections-refreshed.png'),fullPage:true});

 // Add just one member. The fixture root is virtual, so override it with a catalog-only path.
 await missingList.getByRole('button',{name:'Add Fixture Saga Three',exact:true}).click();
 const add=page.locator('.add-section');
 await add.getByRole('heading',{name:'Fixture Saga Three'}).waitFor();
 await until(()=>add.getByRole('combobox',{name:'Library root',exact:true}).inputValue(),v=>v===String(configured.root_folder_id),'collection root');
 assert.ok(await add.getByLabel('Create folder if missing').isChecked());
 assert.ok(await add.getByLabel('Search on add',{exact:false}).isChecked());
 await add.getByLabel('saga-added').waitFor();
 assert.ok(await add.getByLabel('saga-added').isChecked());
 assert.equal(await add.getByLabel('Minimum availability').inputValue(),'released');
 // A hidden draft for the same movie must lose both parent and child edits on discard.
 await add.getByLabel('saga-added').uncheck();
 await add.getByRole('combobox',{name:'Library root',exact:true}).selectOption('catalog');
 await page.goto(origin+'/#/collections');
 await row.getByRole('button',{name:/Details for Fixture Saga/}).click();
 discardDraft=true;
 await missingList.getByRole('button',{name:'Add Fixture Saga Three',exact:true}).click();
 await add.getByLabel('saga-added').waitFor();
 assert.equal(discardDraft,false);
 assert.ok(await add.getByLabel('saga-added').isChecked());
 await until(()=>add.getByRole('combobox',{name:'Library root',exact:true}).inputValue(),v=>v===String(configured.root_folder_id),'restored collection root');
 await add.getByLabel('Minimum availability').selectOption('in_cinemas');
 await add.getByRole('combobox',{name:'Library root',exact:true}).selectOption('catalog');
 await add.getByLabel('Existing library directory').fill(seed.movie_root+'/Three');
 await add.getByLabel('Monitor new title').check();
 await add.getByLabel('Search on add',{exact:false}).uncheck();
 const submitted=page.waitForResponse(r=>r.request().method()==='POST'&&r.url().endsWith('/movies/lookup'));
 await add.getByRole('button',{name:'Add to library'}).click();
 const response=await submitted;
 assert.equal(response.status(),201,await response.text());
 const single=await collection();
 assert.equal(single.monitored,false);
 assert.equal(single.library_movie_count,2);
 assert.equal(single.movies.find(m=>m.tmdb_id===7003).search_request,null);
 assert.equal(single.movies.find(m=>m.tmdb_id===7002).movie_id,null);
 assert.equal((await response.json()).settings.minimum_availability,'in_cinemas');
 await page.goto(origin+'/#/collections');
 await row.getByRole('button',{name:/Details for Fixture Saga/}).click();
 await form.waitFor();

 // Monitoring still adopts the other missing member with the collection policy.
 await row.getByRole('checkbox',{name:'Monitor Fixture Saga',exact:true}).check();
 await region.getByRole('status').filter({hasText:'Fixture Saga monitored.'}).waitFor();
 const monitored=await until(collection,c=>c.monitored&&c.library_movie_count===3,'collection monitored with 3 library movies');
 assert.equal(monitored.missing_movie_count,0);
 const movies=await inCollection();
 assert.equal(movies.length,3);
 for(const m of movies.filter(m=>m.id!==seed.movie_id)){
  assert.ok(m.path.startsWith(seed.movie_root),`added movie path ${m.path}`);
  assert.equal(m.settings.quality_profile_id,seed.quality_profile_id);
  assert.deepEqual(m.tag_ids,[tag.id]);
  assert.equal(m.monitored,true);
 }
 await until(()=>detail.getByRole('list',{name:'Movies in library'}).getByRole('listitem').count(),n=>n===3,'three library members shown');
 await page.screenshot({path:join(artifacts,'collections-monitored.png'),fullPage:true});

 // One-shot unmonitor of library movies.
 await detail.getByRole('button',{name:'Unmonitor library movies',exact:true}).click();
 await region.getByRole('status').filter({hasText:'Library movies unmonitored.'}).waitFor();
 await until(async()=>(await inCollection()).every(m=>!m.monitored),ok=>ok,'library movies unmonitored');
 assert.equal((await collection()).monitored,true,'collection stays monitored');
 await detail.getByRole('button',{name:'Monitor library movies',exact:true}).click();
 await region.getByRole('status').filter({hasText:'Library movies monitored.'}).waitFor();
 await until(async()=>(await inCollection()).every(m=>m.monitored),ok=>ok,'library movies monitored again');
 await detail.getByRole('button',{name:'Unmonitor library movies',exact:true}).click();
 await until(async()=>(await inCollection()).every(m=>!m.monitored),ok=>ok,'library movies unmonitored (final)');

 // A bulk edit updates the open editor without replacing unrelated tags or collection monitoring.
 await region.getByRole('checkbox',{name:'Select Fixture Saga',exact:true}).check();
 const bulk=region.getByRole('group',{name:'Edit selected collections'});
 await bulk.getByLabel('Monitor library movies').selectOption({label:'Yes'});
 await bulk.getByLabel('Quality profile').selectOption({label:'Collection profile'});
 await bulk.getByLabel('Root folder').selectOption({label:seed.movie_root});
 await bulk.getByLabel('Minimum availability').selectOption('announced');
 await bulk.getByLabel('Search on add').selectOption({label:'No'});
 await bulk.getByRole('button',{name:'Review changes'}).click();
 await page.keyboard.press('Escape');
 assert.equal((await collection()).minimum_availability,'released');
 await bulk.getByRole('button',{name:'Review changes'}).click();
 await bulk.getByRole('button',{name:'Confirm changes'}).click();
 await region.getByRole('status').filter({hasText:'Saved settings for 1 selected collection.'}).waitFor();
 const edited=await collection();
 assert.equal(edited.monitored,true);
 assert.equal(edited.search_on_add,false);
 assert.equal(edited.minimum_availability,'announced');
 assert.deepEqual(edited.tag_ids,configured.tag_ids);
 assert.equal(await form.getByLabel('Minimum availability').inputValue(),'announced');
 assert.ok((await inCollection()).every(m=>m.monitored));

 // Bulk unmonitor of the collection.
 await region.getByRole('button',{name:'Unmonitor selected',exact:true}).click();
 await until(async()=>(await collection()).monitored,m=>m===false,'bulk unmonitor');

 // Filter: monitored filter hides it, unmonitored shows it.
 await region.getByLabel('Show').selectOption('monitored');
 await region.getByText('No collections match this filter.').waitFor();
 await region.getByLabel('Show').selectOption('unmonitored');
 await row.waitFor();

 // Persistence across reload.
 await page.reload();
 await page.getByRole('region',{name:'Collections',exact:true}).waitFor();
 const row2=page.getByRole('list',{name:'Collection list'}).getByRole('listitem').filter({hasText:'Fixture Saga'});
 await row2.waitFor();
 assert.match(await row2.innerText(),/1 of 3 in library|3 of 3 in library/);
 await until(()=>row2.innerText(),t=>/Collection profile/.test(t),'profile name resolved after lookups load');
 // Reload must show the bulk policy, not the earlier single-collection draft.
 assert.match(await row2.innerText(),/Announced/);
 assert.doesNotMatch(await row2.innerText(),/search on add/);
 assert.equal(await row2.getByRole('checkbox',{name:'Monitor Fixture Saga',exact:true}).isChecked(),false);
 await page.screenshot({path:join(artifacts,'collections-reloaded.png'),fullPage:true});

 // The fixture serves collection summaries but no individual detail for this member.
 const member=movies.find(m=>m.tmdb_id===7002);
 assert.equal((await api('get',`/api/v1/movies/${member.id}`)).collection_metadata_pending,true);
 await page.goto(`${origin}/#/movies/${member.id}`);
 const metadata=page.getByRole('region',{name:'Metadata refresh',exact:true});
 await metadata.getByText('Full movie details have not loaded yet.',{exact:false}).waitFor();
 await metadata.getByRole('button',{name:'Refresh metadata',exact:true}).click({trial:true});
 // Reasoning (#904): duplicated inline Movie history was removed from MovieFactsPanel.svelte;
 // verify single canonical movie history loads through the unified History tab.
 assert.equal(await page.getByRole('region',{name:'Movie history'}).count(),0);
 const historyResponse=page.waitForResponse(response=>{
   const url=new URL(response.url());
   return url.pathname.endsWith('/api/v1/history') && url.searchParams.get('media_type')==='movies'
     && url.searchParams.get('movie_id')===String(member.id);
 });
 await page.getByRole('tab',{name:'History',exact:true}).click();
 assert.equal((await historyResponse).status(),200);
 await page.getByRole('region',{name:/^History for /}).getByText(/No history events recorded for/).waitFor();
 const facts=page.getByRole('region',{name:'Movie details',exact:true});
 const trailers=facts.getByRole('link',{name:'View trailers on TMDB'});
 await trailers.waitFor();
 assert.equal(await trailers.getAttribute('href'),'https://www.themoviedb.org/movie/7002/videos');
 // A plain navigation in the same turn supersedes the pending detail target
 // before Svelte mounts the panel. It must not inherit the movie's collection.
 const saga=facts.getByRole('button',{name:'Fixture Saga',exact:true});
 await saga.evaluate(button=>{
   button.click();
   document.querySelector('a[href="#/collections"]').click();
 });
 await region.getByRole('button',{name:/Details for Fixture Saga/}).waitFor();
 assert.equal(await detail.count(),0);
 await page.goto(`${origin}/#/movies/${member.id}`);
 await saga.waitFor();
 // A movie deep link must open the requested collection, not just its list.
 const opened=page.waitForResponse(response=>new URL(response.url()).pathname===`/api/v1/movies/collections/${CID}`);
 await saga.click();
 assert.equal((await opened).status(),200);
 await detail.getByRole('heading',{name:'Fixture Saga',exact:true}).waitFor();
 assert.deepEqual(errors,[]);
 console.log(JSON.stringify({collections_browser:'passed',collection:CID,library_movies:(await inCollection()).map(m=>m.id)}));
}finally{await browser.close();}
