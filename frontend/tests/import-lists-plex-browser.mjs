import { watchConfirms } from './playwright.mjs';
// Owned library_ui_fixture only: real HTTP and real clicks/keys against the real import-list router,
// scheduler and authorization endpoints (#121). plex.tv is the fixture's owned fake on loopback; a
// PIN is approved with POST /api/fixture/plex, as a user signing in on plex.tv would. Checks a Plex
// list saved without a token, plex.tv sign-in by keyboard (link, PIN, live status), approval picked
// up by polling, a sync with the issued token, a 390 px pending layout, cancel keeping the grant,
// disconnect, that no token reaches the page, and that a MyAnimeList answer landing on the app
// root opens the import lists and is completed once.
import assert from 'node:assert/strict';
import {join} from 'node:path';
import { screenshotDir } from './screenshots.mjs';
const { launchChromium } = await import('./playwright.mjs');
const origin=process.env.UI_URL,fixture=JSON.parse(process.env.UI_FIXTURE_JSON||'{}');
assert.equal(new URL(origin).hostname,'127.0.0.1');assert.equal(new URL(fixture.api).hostname,'127.0.0.1');
assert.ok(fixture.tv_path,'fixture must provide tv_path');
const artifacts=await screenshotDir('import-lists-plex');
const SECRETS=['fixture-plex-token'];
const browser=await launchChromium();
const page=await (await browser.newContext({viewport:{width:1280,height:1000}})).newPage();page.setDefaultTimeout(20000);
const errors=[];page.on('pageerror',e=>errors.push(e.message));
const dialogs=[];void watchConfirms(page, message => { dialogs.push(message); return true; });
const panel=page.getByRole('region',{name:'Import lists',exact:true});
async function api(method,path,data,status=200){
 const r=await page.request[method](origin+path,{...(data===undefined?{}:{data}),timeout:10000});
 const ok=Array.isArray(status)?status.includes(r.status()):r.status()===status;
 assert.ok(ok,`${method} ${path}: ${r.status()} ${await r.text()}`);
 return r.status()===204?null:r.json();
}
const plex=control=>api('post','/api/fixture/plex',control);
async function noLeaks(label){
 const html=await page.content();
 for(const s of SECRETS)assert.ok(!html.includes(s),`${s} rendered (${label})`);
}
const NAME='Plex watchlist TV';
const group=()=>panel.getByRole('group',{name:`Authorization for ${NAME}`,exact:true});
const authStatus=()=>panel.getByRole('status',{name:`Authorization status ${NAME}`,exact:true});
const syncStatus=()=>panel.getByRole('status',{name:`Sync status ${NAME}`,exact:true});
async function press(locator){await locator.focus();await page.keyboard.press('Enter');}
let listId='';
const latestRun=async()=>(await api('get',`/api/v1/importlist/${listId}/runs?limit=1`)).items[0]??null;
async function syncNow(expected){
 const before=(await latestRun())?.id;
 await press(panel.getByRole('button',{name:`Sync now ${NAME}`,exact:true}));
 const deadline=Date.now()+45000;let run=null;
 while(Date.now()<deadline){run=await latestRun();if(run&&run.id!==before&&(run.status==='succeeded'||run.status==='failed'))break;await page.waitForTimeout(250);}
 assert.ok(run&&run.id!==before&&run.status!=='queued'&&run.status!=='running',`run did not finish: ${JSON.stringify(run)}`);
 await syncStatus().getByText(expected).waitFor({timeout:15000});
 return run;
}
/** Starts a plex.tv sign-in by keyboard and checks what the page offers while it is pending. */
async function startSignIn(buttonName){
 await press(group().getByRole('button',{name:buttonName,exact:true}));
 const pin=group().getByLabel('Plex PIN',{exact:true});
 await pin.waitFor();
 const code=await pin.innerText();
 assert.match(code,/^fixturepin\d+$/);
 const link=group().getByRole('link',{name:'Sign in with plex.tv (opens a new tab)',exact:true});
 const href=await link.getAttribute('href');
 assert.ok(href.startsWith('https://app.plex.tv/auth#?clientID=hrrdarr-'),href);
 assert.ok(href.includes(`&code=${code}&`),href);
 assert.equal(await link.getAttribute('target'),'_blank');assert.equal(await link.getAttribute('rel'),'noopener noreferrer');
 await panel.getByRole('status',{name:`Authorization progress ${NAME}`,exact:true}).getByText(`Sign in on Plex and approve PIN ${code}. Waiting for approval.`).waitFor();
 assert.match(await group().innerText(),/The PIN expires in \d+:\d\d\. Approval is checked every 3 s\./);
 assert.equal(await group().getByRole('button',{name:'Check approval now',exact:true}).count(),1);
 await noLeaks('pending');
 return code;
}
try{
 const tvProfile=await api('post','/api/v1/tv/quality-profiles',{name:'Plex TV profile',items:[{kind:'quality',quality_id:4,allowed:true},{kind:'quality',quality_id:3,allowed:true}]},201);
 let tvRoot=await page.request.post(`${origin}/api/v1/tv/root-folders`,{data:{path:fixture.tv_path}});
 tvRoot=tvRoot.status()===201?await tvRoot.json():(await api('get','/api/v1/tv/root-folders?limit=50')).items.find(r=>r.path===fixture.tv_path);
 assert.ok(tvRoot&&tvProfile.id);

 // A Plex list is saved without a token; signing in needs a saved list.
 await page.goto(`${origin}/#/settings/lists`);
 await panel.waitFor();
 await panel.getByLabel('Implementation',{exact:true}).selectOption({label:'Plex watchlist'});
 await panel.getByLabel('List media type',{exact:true}).selectOption('tv');
 await panel.getByRole('button',{name:'Add list',exact:true}).click();
 const form=panel.getByRole('form',{name:'Add Plex watchlist'});
 await form.waitFor();
 assert.match(await form.innerText(),/after signing in with plex\.tv or with a pasted Plex token/);
 await form.getByLabel('Name',{exact:true}).fill(NAME);
 assert.equal(await form.getByLabel(/^Plex token/).inputValue(),'');
 await form.getByLabel('Quality profile',{exact:true}).selectOption({label:'Plex TV profile'});
 await form.getByLabel('Root folder',{exact:true}).selectOption({label:fixture.tv_path});
 await form.getByRole('button',{name:'Save',exact:true}).click();
 await panel.getByText(`Import list "${NAME}" saved.`).waitFor();
 const list=(await api('get','/api/v1/importlist')).items.find(l=>l.name===NAME);
 assert.ok(list);listId=list.id;
 assert.equal(list.interval_minutes,360,'the Plex minimum (6 h) is the default');

 // Without a token or a grant the sync fails on settings, not on the network.
 assert.equal((await syncNow(/^Failed: The list settings are incomplete or invalid/)).error_code,'invalid_settings');

 // Open the authorization group by keyboard; sign in with plex.tv; approve there.
 const toggle=panel.getByRole('button',{name:`Authorization ${NAME}`,exact:true});
 assert.equal(await toggle.getAttribute('aria-expanded'),'false');
 await press(toggle);
 assert.equal(await toggle.getAttribute('aria-expanded'),'true');
 await authStatus().getByText('Not connected. Syncs use a saved Plex token or public list, if any.').waitFor();
 await startSignIn('Connect with Plex');
 await page.screenshot({path:join(artifacts,'plex-connect-pending.png'),fullPage:true});
 await plex({approve:true});
 await authStatus().getByText(/^Connected with Plex\. This authorization does not expire; disconnect to stop using it\./).waitFor({timeout:20000});
 await panel.getByRole('status',{name:'Authorization notice',exact:true}).getByText('Connected with Plex. Syncs now use this authorization.').waitFor();
 assert.equal(await group().getByLabel('Plex PIN',{exact:true}).count(),0,'the PIN is gone once approved');
 const connected=await api('get',`/api/v1/importlist/${list.id}/authorization`);
 assert.deepEqual([connected.method,connected.state,connected.session.status,connected.expires_at,connected.refresh_after],['pin','connected','approved',null,null]);
 const fake=await plex({});
 assert.equal(fake.identifiers,1,'one stable plex.tv client identifier for the PIN and its checks');

 // The grant's token reads the watchlist.
 assert.equal((await syncNow(/^Succeeded: fetched 1, added 1/)).added,1);
 const series=(await api('get','/api/v1/tv/series?limit=100')).items;
 assert.ok(series.some(s=>s.tvdb_id===202),`series ${JSON.stringify(series.map(s=>s.tvdb_id))}`);
 await noLeaks('connected');
 await page.screenshot({path:join(artifacts,'plex-connected.png'),fullPage:true});

 // A second sign-in at 390 px, then cancelled: the existing grant is kept.
 await page.setViewportSize({width:390,height:900});
 await startSignIn('Reconnect with Plex');
 const fits=await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth);
 assert.ok(fits,'no horizontal overflow at 390 px');
 await page.screenshot({path:join(artifacts,'plex-mobile-pending.png'),fullPage:true});
 await press(group().getByRole('button',{name:'Cancel authorization',exact:true}));
 await panel.getByRole('status',{name:'Authorization notice',exact:true}).getByText(/Authorization cancelled\. The existing connection, if any, is unchanged\./).waitFor();
 await authStatus().getByText(/^Connected with Plex/).waitFor();
 await page.setViewportSize({width:1280,height:1000});
 assert.equal((await syncNow(/^Succeeded: fetched 1/)).status,'succeeded');

 // Disconnect (confirmed) forgets the grant here; the list returns to needing a token.
 await press(group().getByRole('button',{name:'Disconnect',exact:true}));
 await authStatus().getByText('Not connected. Syncs use a saved Plex token or public list, if any.').waitFor();
 assert.ok(dialogs.some(d=>d.startsWith(`Disconnect "${NAME}" from Plex? `)),`dialogs ${dialogs}`);
 assert.equal((await api('get',`/api/v1/importlist/${list.id}/authorization`)).state,'none');
 assert.equal((await syncNow(/^Failed: The list settings are incomplete or invalid/)).error_code,'invalid_settings');
 assert.ok((await api('get','/api/v1/tv/series?limit=100')).items.some(s=>s.tvdb_id===202),'library data survives a disconnect');
 await noLeaks('disconnected');

 // A MyAnimeList redirect lands on the app root (its redirect URL cannot carry a fragment). The
 // app opens the import lists, whose panel posts the answer once and drops it from the address.
 // This state names no list here, so the completion is refused and the refusal is shown.
 const completions=[];
 page.on('request',r=>{if(new URL(r.url()).pathname==='/api/v1/importlist/authorization/complete')completions.push({method:r.method(),body:r.postData()});});
 const STATE='0123456789abcdef0123456789abcdef'+'fedcba9876543210fedcba9876543210';
 await page.goto(`${origin}/?code=fixture-mal-code&state=${STATE}`);
 await panel.waitFor();
 await panel.getByRole('alert').getByText('This authorization answer is not valid, has expired or was already used. Start again.').waitFor();
 assert.deepEqual(completions,[{method:'POST',body:JSON.stringify({state:STATE,code:'fixture-mal-code'})}]);
 const landed=new URL(page.url());
 assert.equal(landed.search,'','the answer is removed from the address');
 assert.equal(landed.hash,'#/settings/lists');
 assert.ok(!(await page.content()).includes('fixture-mal-code'),'the answer is not rendered');
 await page.reload();
 await panel.waitFor();
 await page.waitForTimeout(500);
 assert.equal(completions.length,1,'the answer is never posted again');
 assert.deepEqual(errors,[]);
 console.log('Plex sign-in browser passed: tokenless save, keyboard sign-in with plex.tv link and PIN, approval picked up by polling, sync with the issued token, 390px pending layout, cancel keeps the grant, disconnect, no token in the page, MyAnimeList answer on the app root completed once from the import lists.');
}catch(error){await page.screenshot({path:join(artifacts,'plex-failure.png'),fullPage:true}).catch(()=>{});throw error;}finally{await browser.close();}
