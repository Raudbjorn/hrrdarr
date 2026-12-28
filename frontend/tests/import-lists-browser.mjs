// Owned library_ui_fixture only: real HTTP and real clicks against the real import-list router and
// scheduler. The fixture serves JSON feeds at ${list_origin}/feed/{tv,movies,broken}; every claim is
// read back through the production library and import-list APIs.
import assert from 'node:assert/strict';
import { navigate, workspaceLink } from './workspace.mjs';
import {join} from 'node:path';
import { lostWrite } from './lost-write.mjs';
import {screenshotDir} from './screenshots.mjs';
const { launchChromium } = await import('./playwright.mjs');
const origin=process.env.UI_URL,fixture=JSON.parse(process.env.UI_FIXTURE_JSON||'{}');
assert.equal(new URL(origin).hostname,'127.0.0.1');assert.equal(new URL(fixture.api).hostname,'127.0.0.1');
assert.ok(fixture.list_origin&&fixture.tv_path&&fixture.movie_path,'fixture must provide list_origin, tv_path and movie_path');
const artifacts=await screenshotDir('import-lists');
const TOKEN='bearer-secret-token-9f3a';
const browser=await launchChromium();
const page=await (await browser.newContext({viewport:{width:1280,height:1000}})).newPage();page.setDefaultTimeout(20000);
const errors=[];page.on('pageerror',e=>errors.push(e.message));
page.on('dialog',d=>{void d.accept();});
const panel=page.getByRole('region',{name:'Import lists',exact:true});
const exclusions=page.getByRole('region',{name:'Import list exclusions',exact:true});
async function api(method,path,data,status=200){
 const r=await page.request[method](origin+path,{...(data===undefined?{}:{data}),timeout:10000});
 const ok=Array.isArray(status)?status.includes(r.status()):r.status()===status;
 assert.ok(ok,`${method} ${path}: ${r.status()} ${await r.text()}`);
 return r.status()===204?null:r.json();
}
async function until(read,accept,label,ms=30000){
 const deadline=Date.now()+ms;let last;
 while(Date.now()<deadline){last=await read();if(accept(last))return last;await page.waitForTimeout(200);}
 assert.fail(`${label}: ${JSON.stringify(last)}`);
}
const library=async domain=>{const all=[];for(let o=0;;o+=100){const p=await api('get',`/api/v1/${domain==='tv'?'tv/series':'movies'}?limit=100&offset=${o}`);all.push(...p.items);if(all.length>=p.total||p.items.length===0)return all;}};
const lists=async()=>(await api('get','/api/v1/importlist')).items;
const items=async id=>(await api('get',`/api/v1/importlist/${id}/items?limit=100`)).items;
const noOverflow=async label=>assert.deepEqual(await page.evaluate(()=>({sw:document.documentElement.scrollWidth,iw:window.innerWidth})).then(v=>v.sw<=v.iw),true,`horizontal overflow: ${label}`);
async function rootFolder(domain,path){
 const r=await page.request.post(`${origin}/api/v1/${domain}/root-folders`,{data:{path}});
 if(r.status()===201)return r.json();
 const all=await api('get',`/api/v1/${domain}/root-folders?limit=50`);
 const found=all.items.find(x=>x.path===path);assert.ok(found,`root folder ${path}: ${r.status()}`);return found;
}
async function addList(impl,media){
 await panel.getByLabel('Implementation',{exact:true}).selectOption({label:impl});
 await panel.getByLabel('List media type',{exact:true}).selectOption(media);
 await panel.getByRole('button',{name:'Add list',exact:true}).click();
}
async function defaults(form,{profile,root,tag}){
 await form.getByLabel('Quality profile',{exact:true}).selectOption({label:profile});
 await form.getByLabel('Root folder',{exact:true}).selectOption({label:root});
 if(tag)await form.getByRole('group',{name:'Tags',exact:true}).getByLabel(tag,{exact:true}).check();
}
const status=name=>panel.getByRole('status',{name:`Sync status ${name}`,exact:true});
try{
 // Real prerequisites through public APIs.
 const profile=async(domain,name)=>api('post',`/api/v1/${domain}/quality-profiles`,{name,items:[{kind:'quality',quality_id:4,allowed:true},{kind:'quality',quality_id:3,allowed:true}]},201);
 const tvProfile=await profile('tv','Lists TV profile'),movieProfile=await profile('movies','Lists movie profile');
 const tvRoot=await rootFolder('tv',fixture.tv_path),movieRoot=await rootFolder('movies',fixture.movie_path);
 const tvTag=await api('post','/api/v1/tv/tags',{label:'from-list'},[200,201]);
 await api('post','/api/v1/movies/tags',{label:'movie-list'},[200,201]);

 await page.goto(`${origin}/#/settings/lists`);
 await panel.waitFor();
 await panel.getByText('No import lists are configured.').waitFor();
 await panel.getByText('No exclusions.').waitFor();
 // Navigation entries: settings index and workspace nav.
 await navigate(page, 'Settings');
 await page.getByRole('navigation',{name:'Settings sections',exact:true}).getByRole('link',{name:'Import lists',exact:true}).click();
 await panel.waitFor();
 assert.equal(await workspaceLink(page, 'Import lists').getAttribute('aria-current'),'page');
 await page.screenshot({path:join(artifacts,'import-lists-empty.png'),fullPage:true});

 // --- TV list: schema-driven form, write-only token, test from the draft, save.
 const implementations=await until(()=>panel.getByLabel('Implementation',{exact:true}).locator('option').allTextContents(),o=>o.length>0,'schema options');
 assert.ok(implementations.includes('Custom list'),`implementations: ${implementations}`);
 // Check the generated provider fields without contacting an external account.
 // TMDb uses different numeric codes for the same watchlist in the two domains.
 for(const [name,domain,field,code] of [['TMDb TV account','tv','TV list','3'],['TMDb movie user','movies','Movie list','1']]){
   await addList(name,domain);
   const choice=panel.getByLabel(field,{exact:true});
   assert.equal(await choice.inputValue(),code);
   assert.equal(await choice.locator('option:checked').textContent(),'Watchlist');
   await panel.getByRole('form',{name:`Add ${name}`}).getByRole('button',{name:'Cancel'}).click();
 }
 await addList('TMDb','movies');
 const tmdb=panel.getByRole('form',{name:'Add TMDb',exact:true});
 for(const type of ['person','company','keyword','list']){
   await tmdb.getByLabel('List type',{exact:true}).selectOption(type);
   await tmdb.getByLabel(`TMDb ${type} ID *`,{exact:true}).waitFor();
 }
 await tmdb.getByRole('button',{name:'Cancel'}).click();
 // The label must survive editing without converting stored numbers to strings.
 await addList('StevenLu rated movies','movies');
 const rated=panel.getByRole('form',{name:'Add StevenLu rated movies'});
 await rated.getByLabel('Rating source').selectOption({label:'Metacritic'});
 await rated.getByLabel('Name',{exact:true}).fill('Rated films');
 await rated.getByLabel('Enable automatic add',{exact:true}).uncheck();
 await rated.getByRole('button',{name:'Save',exact:true}).click();
 await panel.getByRole('button',{name:'Edit Rated films',exact:true}).click();
 assert.equal((await lists())[0].settings.source,2);
 assert.equal(await panel.getByLabel('Rating source').locator('option:checked').textContent(),'Metacritic');
 await panel.getByRole('form',{name:'Edit Rated films'}).getByRole('button',{name:'Cancel'}).click();
 await panel.getByRole('button',{name:'Delete Rated films',exact:true}).click();
 await panel.getByText('Import list "Rated films" deleted.').waitFor();
 await addList('Trakt','tv');
 const smart=panel.getByRole('form',{name:'Add Trakt'});
 await smart.getByLabel('List type',{exact:true}).selectOption('smart_list');
 assert.equal(await smart.getByLabel('Smart List ID',{exact:true}).count(),1);
 const interval=smart.getByLabel(/^Sync interval/);
 assert.equal(await interval.getAttribute('min'),'720');
 assert.equal(await interval.inputValue(),'720');
 await smart.getByRole('button',{name:'Cancel'}).click();
 // Fields follow the preset or list type, and values left in hidden fields do not block the save.
 await addList('Trakt','movies');
 const trakt=panel.getByRole('form',{name:'Add Trakt'});
 await trakt.getByLabel('Certifications',{exact:true}).fill('pg');
 await trakt.getByLabel('List type',{exact:true}).selectOption('user_list');
 for(const label of ['Certifications','Period','Years','Rating','Genres'])assert.equal(await trakt.getByLabel(label,{exact:true}).count(),0,`${label} is hidden for a movie user list`);
 await trakt.getByLabel('Username',{exact:true}).fill('someone');
 await trakt.getByLabel('List slug',{exact:true}).fill('films');
 await trakt.getByLabel(/^Client ID/).fill('fixture-client-id');
 await trakt.getByLabel('Name',{exact:true}).fill('User films');
 await trakt.getByLabel('Enable automatic add',{exact:true}).uncheck();
 await trakt.getByRole('button',{name:'Save',exact:true}).click();
 await panel.getByText('Import list "User films" saved.').waitFor();
 assert.equal('certifications' in (await lists())[0].settings,false);
 await panel.getByRole('button',{name:'Delete User films',exact:true}).click();
 await panel.getByText('Import list "User films" deleted.').waitFor();
 await addList('RSS list','movies');
 const feed=panel.getByRole('form',{name:'Add RSS list'});
 assert.equal(await feed.getByLabel('IMDb ID',{exact:true}).count(),0,'the custom preset takes no IMDb ID');
 // Human-readable labels must preserve the preset values used by the API.
 const preset=feed.getByLabel('Preset',{exact:true});
 for(const [value,label] of [['custom','Custom feed'],['imdb_list','IMDb list'],['imdb_watchlist','IMDb watchlist']]){
   assert.equal(await preset.getByRole('option',{name:label,exact:true}).getAttribute('value'),value);
 }
 await preset.selectOption('imdb_list');
 assert.equal(await feed.getByLabel('Feed URL',{exact:true}).count(),0,'an IMDb preset takes no feed URL');
 await feed.getByLabel('IMDb ID',{exact:true}).fill('ls123');
 await feed.getByLabel('Preset',{exact:true}).selectOption('custom');
 await feed.getByLabel('Feed URL',{exact:true}).fill(`${fixture.list_origin}/feed/rss`);
 await feed.getByLabel('Name',{exact:true}).fill('Film feed');
 await feed.getByLabel('Enable automatic add',{exact:true}).uncheck();
 await feed.getByRole('button',{name:'Save',exact:true}).click();
 await panel.getByText('Import list "Film feed" saved.').waitFor();
 assert.equal('imdb_id' in (await lists())[0].settings,false);
 await panel.getByRole('button',{name:'Delete Film feed',exact:true}).click();
 await panel.getByText('Import list "Film feed" deleted.').waitFor();
 // A record-only sync stores both new movies as pending even though the run succeeded.
 await addList('Custom list','movies');
 const record=panel.getByRole('form',{name:'Add Custom list'});
 await record.getByLabel('Name',{exact:true}).fill('Record movies');
 await record.getByLabel(/^List URL/).fill(`${fixture.list_origin}/feed/movies`);
 await record.getByLabel('Enable automatic add',{exact:true}).uncheck();
 await record.getByRole('button',{name:'Save',exact:true}).click();
 await panel.getByRole('button',{name:'Sync now Record movies',exact:true}).click();
 // A record-only sync previews eligible titles without adding them.
 await status('Record movies').getByText(/^Record only: 2 found · 0 already in library · 2 would be added\.$/).waitFor();
 await panel.getByRole('button',{name:'Delete Record movies',exact:true}).click();
 await panel.getByText('Import list "Record movies" deleted.').waitFor();
 await addList('Plex Watchlist RSS','movies');
 const rss=panel.getByRole('form',{name:'Add Plex Watchlist RSS'});
 assert.equal(await rss.getByLabel(/^Watchlist RSS URL/).getAttribute('type'),'password');
 await rss.getByRole('button',{name:'Cancel'}).click();
 for(const [label,media] of [['TMDb TV account','tv'],['TMDb movie user','movies']]){
   await addList(label,media);
   const account=panel.getByRole('form',{name:'Add '+label});
   await account.getByLabel('Authorize a new TMDb account').check();
   assert.equal(await account.getByLabel('TMDb application read token').getAttribute('type'),'password');
   assert.ok(await account.getByRole('button',{name:'Request TMDb approval'}).isDisabled());
   assert.ok(await account.getByRole('button',{name:'Save',exact:true}).isDisabled());
   await account.getByRole('button',{name:'Cancel'}).click();
 }
 await addList('Custom list','tv');
 const form=panel.getByRole('form',{name:'Add Custom list'});
 await form.waitFor();
 assert.equal(await form.getByLabel('Series type',{exact:true}).count(),1);
 assert.equal(await form.getByLabel('Minimum availability',{exact:true}).count(),0,'movie-only field hidden for TV');
 assert.deepEqual(await form.getByLabel('Monitor',{exact:true}).locator('option').allTextContents(),['All','None','First season only','Last season only']);
 await form.getByLabel('Name',{exact:true}).fill('TV feed');
 await form.getByLabel(/^List URL/).fill(`${fixture.list_origin}/feed/tv`);
 const token=form.getByLabel('Bearer token',{exact:true});
 assert.equal(await token.getAttribute('type'),'password');
 await token.fill(TOKEN);
 await form.getByRole('button',{name:'Save',exact:true}).click();
 assert.match(await panel.getByRole('alert').first().innerText(),/Automatic add requires a quality profile and a root folder/,'client mirror blocks auto-add without defaults');
 await defaults(form,{profile:'Lists TV profile',root:fixture.tv_path,tag:'from-list'});
 await form.getByRole('button',{name:'Test',exact:true}).click();
 await panel.getByRole('status',{name:'Test result'}).waitFor();
 assert.match(await panel.getByRole('status',{name:'Test result'}).innerText(),/Reachable: 2 items found/);
 assert.deepEqual(await lists(),[],'a draft test must not save anything');
 await page.screenshot({path:join(artifacts,'import-lists-add-form.png'),fullPage:true});
 await form.getByRole('button',{name:'Save',exact:true}).click();
 await panel.getByText('Import list "TV feed" saved.').waitFor();
 const saved=(await lists())[0];
 assert.equal(saved.media_type,'tv');assert.deepEqual(saved.secrets_configured,['bearer_token']);assert.deepEqual(saved.tag_ids,[tvTag.id]);
 assert.equal(saved.quality_profile_id,tvProfile.id);assert.equal(saved.root_folder_id,tvRoot.id);
 assert.ok(!JSON.stringify(await lists()).includes(TOKEN),'the API never returns the token');
 assert.ok(!(await page.content()).includes(TOKEN),'the DOM never contains the token');

 // --- Sync now: queued/running -> succeeded with added=2 (observed through the DOM).
 await page.evaluate(()=>{window.__seen=[];new MutationObserver(()=>{for(const el of document.querySelectorAll('[role=status][aria-label^="Sync status"]')){const t=el.textContent.split(':')[0];if(window.__seen.at(-1)!==t)window.__seen.push(t);}}).observe(document.body,{subtree:true,childList:true,characterData:true});});
 await panel.getByRole('button',{name:'Sync now TV feed',exact:true}).click();
 await status('TV feed').getByText(/^(Queued|Running)/).waitFor({timeout:4000}).catch(async()=>assert.fail(`queued/running not shown: ${await page.evaluate(()=>window.__seen)}`));
 await status('TV feed').getByText(/^Succeeded: fetched 2, added 2, already in library 0, excluded 0, unresolved 0, failed 0, pending 0/).waitFor();
 const seen=await page.evaluate(()=>window.__seen);
 assert.ok(seen.some(s=>s==='Queued'||s==='Running')&&seen.at(-1)==='Succeeded',`status sequence ${seen}`);
 await page.screenshot({path:join(artifacts,'import-lists-synced.png'),fullPage:true});
 const tvSeries=await library('tv');
 const added=tvSeries.filter(s=>[202,203].includes(s.tvdb_id));
 assert.equal(added.length,2,`series: ${JSON.stringify(tvSeries.map(s=>s.tvdb_id))}`);
 for(const s of added){assert.equal(s.settings.quality_profile_id,tvProfile.id);assert.deepEqual(s.tag_ids,[tvTag.id]);assert.ok(s.path.startsWith(fixture.tv_path),s.path);}
 const tvList=(await lists())[0];
 assert.equal(tvList.last_error,null);assert.ok(tvList.last_success_at);
 assert.deepEqual((await items(tvList.id)).map(i=>i.state),['added','added']);
 // Items view and recent syncs.
 await panel.getByRole('button',{name:'Items TV feed',exact:true}).click();
 const itemsView=panel.getByRole('group',{name:'Items for TV feed',exact:true});
 await itemsView.getByText('Search series 202').waitFor();
 assert.equal(await itemsView.getByRole('list',{name:'List items'}).getByText('Added',{exact:true}).count(),2);
 await itemsView.getByLabel('Item state',{exact:true}).selectOption('failed');
 await itemsView.getByText(/No items in this state/).waitFor();
 await itemsView.getByLabel('Item state',{exact:true}).selectOption('added');
 await itemsView.getByText('Search series 203').waitFor();
 await panel.getByRole('button',{name:'Recent syncs TV feed',exact:true}).click();
 await panel.getByRole('group',{name:'Recent syncs for TV feed',exact:true}).getByText(/\(manual\): Succeeded: fetched 2, added 2/).waitFor();
 await page.screenshot({path:join(artifacts,'import-lists-items.png'),fullPage:true});
 await panel.getByRole('button',{name:'Items TV feed',exact:true}).click();
 await panel.getByRole('button',{name:'Recent syncs TV feed',exact:true}).click();

 // --- Second sync: finished items keep their state, so nothing is added again and no duplicates appear.
 await panel.getByRole('button',{name:'Sync now TV feed',exact:true}).click();
 await status('TV feed').getByText(/^Succeeded: fetched 2, added 0, already in library 0, excluded 0, unresolved 0, failed 0, pending 0, unchanged 2/).waitFor();
 assert.equal((await library('tv')).filter(s=>[202,203].includes(s.tvdb_id)).length,2);
 assert.deepEqual((await items(tvList.id)).map(i=>i.state),['added','added'],'finished items keep their state');

 // --- Exclusion for a movie id; a movie list skips it and adds the other.
 await exclusions.getByLabel('Exclusion media type',{exact:true}).selectOption('movies');
 await exclusions.getByLabel('TMDb ID',{exact:true}).fill('202');
 await exclusions.getByLabel('Title',{exact:true}).fill('Search movie 202');
 await exclusions.getByLabel('Year (optional)',{exact:true}).fill('2021');
 await exclusions.getByRole('button',{name:'Add exclusion',exact:true}).click();
 await exclusions.getByText(/Excluded "Search movie 202" \(Movies 202\)/).waitFor();
 let ex=(await api('get','/api/v1/importlist/exclusions?media_type=movies')).items;
 assert.deepEqual(ex.map(e=>[e.external_id,e.title,e.year]),[[202,'Search movie 202',2021]]);
 await addList('Custom list','movies');
 const mform=panel.getByRole('form',{name:'Add Custom list'});
 await mform.waitFor();
 assert.equal(await mform.getByLabel('Minimum availability',{exact:true}).count(),1);
 assert.equal(await mform.getByLabel('Series type',{exact:true}).count(),0,'tv-only field hidden for movies');
 assert.deepEqual(await mform.getByLabel('Monitor',{exact:true}).locator('option').allTextContents(),['Monitored','Not monitored']);
 assert.deepEqual(await mform.getByRole('group',{name:'Tags',exact:true}).locator('label').allTextContents().then(t=>t.map(x=>x.trim())),['movie-list'],'only movie tags offered');
 await mform.getByLabel('Name',{exact:true}).fill('Movie feed');
 await mform.getByLabel(/^List URL/).fill(`${fixture.list_origin}/feed/movies`);
 await defaults(mform,{profile:'Lists movie profile',root:fixture.movie_path,tag:'movie-list'});
 await mform.getByRole('button',{name:'Save',exact:true}).click();
 await panel.getByText('Import list "Movie feed" saved.').waitFor();
 await panel.getByRole('button',{name:'Sync now Movie feed',exact:true}).click();
 await status('Movie feed').getByText(/^Succeeded: fetched 2, added 1, already in library 0, excluded 1/).waitFor();
 const movies=(await library('movies')).filter(m=>[202,203].includes(m.tmdb_id));
 assert.deepEqual(movies.map(m=>m.tmdb_id),[203],'the excluded movie is skipped and the other added');
 assert.equal(movies[0].settings.quality_profile_id,movieProfile.id);
 const movieList=(await lists()).find(l=>l.name==='Movie feed');
 assert.deepEqual((await items(movieList.id)).map(i=>[i.tmdb_id,i.state]),[[202,'excluded'],[203,'added']]);
 assert.equal(movieList.media_type,'movies');

 // --- Broken feed: edit the TV list; the failure shows the plain-language class and keeps previous state.
 const before=(await lists()).find(l=>l.name==='TV feed');
 await panel.getByRole('button',{name:'Edit TV feed',exact:true}).click();
 const eform=panel.getByRole('form',{name:'Edit TV feed'});
 await eform.waitFor();
 assert.equal(await eform.getByLabel('Bearer token',{exact:true}).inputValue(),'');
 assert.match(await eform.getByLabel('Bearer token',{exact:true}).getAttribute('placeholder'),/Configured \(leave blank to keep\)/);
 await page.screenshot({path:join(artifacts,'import-lists-edit.png'),fullPage:true});
 await eform.getByLabel(/^List URL/).fill(`${fixture.list_origin}/feed/broken`);
 await eform.getByRole('button',{name:'Test',exact:true}).click();
 await panel.getByRole('status',{name:'Test result'}).getByText(/Test failed: The list service answered with data that is not a valid list/).waitFor();
 await eform.getByRole('button',{name:'Save',exact:true}).click();
 await panel.getByText('Import list "TV feed" saved.').waitFor();
 const edited=(await lists()).find(l=>l.name==='TV feed');
 assert.deepEqual(edited.secrets_configured,['bearer_token'],'a blank secret keeps the stored one');
 assert.equal(edited.revision,before.revision+1);
 await panel.getByRole('button',{name:'Sync now TV feed',exact:true}).click();
 await status('TV feed').getByText(/^Failed: The list service answered with data that is not a valid list/).waitFor();
 const failed=(await lists()).find(l=>l.name==='TV feed');
 assert.equal(failed.last_error,'invalid_response');assert.equal(failed.last_success_at,before.last_success_at,'last success is kept');
 await panel.getByText(/Last sync .* failed: The list service answered with data that is not a valid list/).first().waitFor();
 assert.deepEqual((await items(failed.id)).map(i=>i.state),['added','added'],'previous membership is kept');
 assert.equal((await library('tv')).filter(s=>[202,203].includes(s.tvdb_id)).length,2);
 await page.screenshot({path:join(artifacts,'import-lists-failed.png'),fullPage:true});

 // --- Secrets: clear is explicit; the value is never shown.
 await panel.getByRole('button',{name:'Edit TV feed',exact:true}).click();
 await eform.getByLabel('Clear Bearer token',{exact:true}).check();
 await eform.getByRole('button',{name:'Save',exact:true}).click();
 await panel.getByText('Import list "TV feed" saved.').waitFor();
 assert.deepEqual((await lists()).find(l=>l.name==='TV feed').secrets_configured,[]);
 assert.ok(!(await page.content()).includes(TOKEN));

 // --- Sync all covers both enabled lists.
 await panel.getByRole('button',{name:'Sync all',exact:true}).click();
 await panel.getByText(/Sync requested for \d+ lists?;/).waitFor();
 await status('Movie feed').getByText(/^Succeeded: fetched 2, added 0, already in library 0, excluded 1/).waitFor();

 // --- Exclusions: add, filter, single delete, select-many bulk delete.
 for(const [media,id,title] of [['tv','9001','Excluded show A'],['tv','9002','Excluded show B']]){
  await exclusions.getByLabel('Exclusion media type',{exact:true}).selectOption(media);
  await exclusions.getByLabel('TVDB ID',{exact:true}).fill(id);
  await exclusions.getByLabel('Title',{exact:true}).fill(title);
  await exclusions.getByRole('button',{name:'Add exclusion',exact:true}).click();
  await exclusions.getByText(new RegExp(`Excluded "${title}"`)).waitFor();
 }
 await exclusions.getByLabel('Title',{exact:true}).fill('');
 await exclusions.getByLabel('TVDB ID',{exact:true}).fill('0');
 await exclusions.getByLabel('Title',{exact:true}).fill('Bad id');
 await exclusions.getByRole('button',{name:'Add exclusion',exact:true}).click();
 await exclusions.getByRole('alert').getByText(/TVDB ID must be a positive whole number/).waitFor();
 await exclusions.getByLabel('Exclusion media type filter',{exact:true}).selectOption('tv');
 await exclusions.getByText('Excluded show A').waitFor();
 await until(()=>exclusions.getByText('Search movie 202').count(),n=>n===0,'domain filter hides movie exclusions');
 await page.screenshot({path:join(artifacts,'import-lists-exclusions.png'),fullPage:true});
 await exclusions.getByRole('button',{name:'Remove exclusion Excluded show A',exact:true}).click();
 await exclusions.getByText('Exclusion for "Excluded show A" removed.').waitFor();
 assert.deepEqual((await api('get','/api/v1/importlist/exclusions?media_type=tv')).items.map(e=>e.external_id),[9002]);
 await exclusions.getByLabel('Exclusion media type filter',{exact:true}).selectOption('');
 await exclusions.getByLabel('Select all on this page').check();
 await exclusions.getByRole('button',{name:'Delete selected (2)',exact:true}).click();
 await exclusions.getByText('2 exclusions removed.').waitFor();
 await exclusions.getByText('No exclusions.').waitFor();
 assert.equal((await api('get','/api/v1/importlist/exclusions')).total,0);

 // --- Mobile: no horizontal overflow, including the edit form.
 await page.setViewportSize({width:390,height:844});
 await page.reload();await panel.waitFor();
 await panel.getByText('TV feed').first().waitFor();
 await noOverflow('list');
 await page.screenshot({path:join(artifacts,'import-lists-mobile.png'),fullPage:true});
 await panel.getByRole('button',{name:'Edit TV feed',exact:true}).click();
 await panel.getByRole('form',{name:'Edit TV feed'}).waitFor();
 await noOverflow('edit form');
 await page.screenshot({path:join(artifacts,'import-lists-mobile-edit.png'),fullPage:true});
 await panel.getByRole('button',{name:'Cancel',exact:true}).click();
 await page.setViewportSize({width:1280,height:1000});

 // --- Delete both lists; library items they added remain.
 for(const name of ['TV feed','Movie feed']){
  await panel.getByRole('button',{name:`Delete ${name}`,exact:true}).click();
  await panel.getByText(`Import list "${name}" deleted.`).waitFor();
 }
 await panel.getByText('No import lists are configured.').waitFor();
 assert.deepEqual(await lists(),[]);
 assert.equal((await library('tv')).filter(s=>[202,203].includes(s.tvdb_id)).length,2);

 // --- Each committed write loses its response, then the first explicit Reload fails.
 const lose=write=>lostWrite(page,panel,'/api/v1/importlist',write);
 const name='Lost response probe',renamed='Updated response probe';
 const probeToken=panel.getByLabel('Bearer token',{exact:true});
 const cancel=panel.getByRole('button',{name:'Cancel',exact:true});
 await addList('Custom list','tv');
 const probe=panel.getByRole('form',{name:'Add Custom list'});
 await probe.getByLabel('Name',{exact:true}).fill(name);
 await probe.getByLabel('Enabled',{exact:true}).uncheck();
 await probe.getByLabel(/^List URL/).fill(`${fixture.list_origin}/feed/tv`);
 await probeToken.fill(TOKEN);
 await lose({method:'POST',name,draft:[[probeToken,TOKEN]],notice:`Import list "${name}" exists for TV.`});
 await cancel.click();
 const created=await lists();
 assert.deepEqual(created.map(l=>[l.media_type,l.name]),[['tv',name]],'the lost POST committed exactly once');
 const {id,revision}=created[0];

 await panel.getByRole('button',{name:`Edit ${name}`,exact:true}).click();
 await panel.getByLabel('Name',{exact:true}).fill(renamed);
 await probeToken.fill('updated-probe-token');
 await lose({method:'PUT',id,name:renamed,draft:[[probeToken,'updated-probe-token']],notice:`Import list "${renamed}" has a newer saved revision.`});
 await cancel.click();
 const updated=await lists();
 assert.deepEqual(updated.map(l=>[l.id,l.revision,l.name]),[[id,revision+1,renamed]]);
 assert.deepEqual(updated[0].secrets_configured,['bearer_token']);

 await lose({method:'DELETE',id,name:renamed,notice:`Import list "${renamed}" was deleted.`});
 await panel.getByText('No import lists are configured.').waitFor();
 assert.deepEqual(await lists(),[]);
 assert.deepEqual(errors,[]);
 console.log('Import lists browser passed: add/validate/test/save, write-only token, sync queued->succeeded added=2 with profile+tag, items view, second sync adds nothing, movie exclusion skip, broken feed keeps state, secret clear, sync all, exclusion single+bulk delete, 390px no overflow, delete, committed create/update/delete with lost responses and failed then successful Reload.');
}catch(error){await page.screenshot({path:join(artifacts,'import-lists-failure.png'),fullPage:true}).catch(()=>{});throw error;}finally{await browser.close();}
