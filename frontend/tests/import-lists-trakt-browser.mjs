import { watchConfirms } from './playwright.mjs';
// Owned library_ui_fixture only: real HTTP and real clicks/keys against the real import-list router,
// scheduler and authorization endpoints (#71). Trakt is the fixture's owned fake on loopback; a code
// is approved with POST /api/fixture/trakt, as a user approving on trakt.tv would. Checks device
// authorization by keyboard, live status regions, refresh rejection -> reconnect alert without data
// loss, reconnect, disconnect, mobile layout, and that no token or device code reaches the page.
import assert from 'node:assert/strict';
import {join} from 'node:path';
import { screenshotDir } from './screenshots.mjs';
const { launchChromium } = await import('./playwright.mjs');
const origin=process.env.UI_URL,fixture=JSON.parse(process.env.UI_FIXTURE_JSON||'{}');
assert.equal(new URL(origin).hostname,'127.0.0.1');assert.equal(new URL(fixture.api).hostname,'127.0.0.1');
assert.ok(fixture.tv_path,'fixture must provide tv_path');
const artifacts=await screenshotDir('import-lists-trakt');
const SECRETS=['fixture-access-','fixture-refresh-','fixture-device-code','fixture-client-id'];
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
const trakt=control=>api('post','/api/fixture/trakt',control);
async function noLeaks(label){
 const html=await page.content();
 for(const s of SECRETS)assert.ok(!html.includes(s),`${s} rendered (${label})`);
}
const NAME='Trakt watchlist';
const group=()=>panel.getByRole('group',{name:`Authorization for ${NAME}`,exact:true});
const authStatus=()=>panel.getByRole('status',{name:`Authorization status ${NAME}`,exact:true});
const syncStatus=()=>panel.getByRole('status',{name:`Sync status ${NAME}`,exact:true});
async function press(locator){await locator.focus();await page.keyboard.press('Enter');}
async function approveByKeyboard(buttonName){
 await press(group().getByRole('button',{name:buttonName,exact:true}));
 await group().getByLabel('Trakt user code',{exact:true}).waitFor();
 assert.equal(await group().getByLabel('Trakt user code',{exact:true}).innerText(),'FIX-7101');
 const link=group().getByRole('link',{name:'https://trakt.example/activate',exact:true});
 assert.equal(await link.getAttribute('href'),'https://trakt.example/activate');
 assert.equal(await link.getAttribute('target'),'_blank');assert.equal(await link.getAttribute('rel'),'noopener noreferrer');
 await panel.getByRole('status',{name:`Authorization progress ${NAME}`,exact:true}).getByText('Enter code FIX-7101 at https://trakt.example/activate. Waiting for approval.').waitFor();
 assert.match(await group().innerText(),/The code expires in \d+:\d\d\. Approval is checked every 1 s\./);
 await noLeaks('pending');
 await page.screenshot({path:join(artifacts,`trakt-${buttonName.startsWith('Re')?'reconnect':'connect'}-pending.png`),fullPage:true});
 // Approval at the service: the panel's sequential polling notices it on its own.
 await trakt({approve:true});
 await authStatus().getByText(/^Connected with Trakt\. The token is refreshed automatically after /).waitFor();
 await panel.getByRole('status',{name:'Authorization notice',exact:true}).getByText('Connected with Trakt. Syncs now use this authorization.').waitFor();
 assert.equal(await group().getByLabel('Trakt user code',{exact:true}).count(),0,'the code is gone once approved');
}
let listId='';
const latestRun=async()=>(await api('get',`/api/v1/importlist/${listId}/runs?limit=1`)).items[0]??null;
// Clicks Sync now, waits through the API for that new run to finish, then for the DOM to show it.
async function syncNow(expected){
 const before=(await latestRun())?.id;
 await press(panel.getByRole('button',{name:`Sync now ${NAME}`,exact:true}));
 const deadline=Date.now()+45000;let run=null;
 while(Date.now()<deadline){run=await latestRun();if(run&&run.id!==before&&(run.status==='succeeded'||run.status==='failed'))break;await page.waitForTimeout(250);}
 assert.ok(run&&run.id!==before&&run.status!=='queued'&&run.status!=='running',`run did not finish: ${JSON.stringify(run)}`);
 await syncStatus().getByText(expected).waitFor({timeout:15000});
 return run;
}
try{
 const tvProfile=await api('post','/api/v1/tv/quality-profiles',{name:'Trakt TV profile',items:[{kind:'quality',quality_id:4,allowed:true},{kind:'quality',quality_id:3,allowed:true}]},201);
 let tvRoot=await page.request.post(`${origin}/api/v1/tv/root-folders`,{data:{path:fixture.tv_path}});
 tvRoot=tvRoot.status()===201?await tvRoot.json():(await api('get','/api/v1/tv/root-folders?limit=50')).items.find(r=>r.path===fixture.tv_path);
 assert.ok(tvRoot&&tvProfile.id);

 await page.goto(`${origin}/#/settings/lists`);
 await panel.waitFor();
 await panel.getByLabel('Implementation',{exact:true}).selectOption({label:'Trakt'});
 await panel.getByLabel('List media type',{exact:true}).selectOption('tv');
 await panel.getByRole('button',{name:'Add list',exact:true}).click();
 const form=panel.getByRole('form',{name:'Add Trakt'});
 await form.waitFor();
 assert.match(await form.innerText(),/connect the saved list with Trakt/);
 await form.getByLabel('Name',{exact:true}).fill(NAME);
 await form.getByLabel('List type',{exact:true}).selectOption('user_watchlist');
 await form.getByLabel(/^Username/).fill('me');
 await form.getByLabel(/^Client ID/).fill('fixture-client-id');
 assert.equal(await form.getByLabel(/^Redirect URI/).inputValue(),'urn:ietf:wg:oauth:2.0:oob');
 await form.getByLabel('Quality profile',{exact:true}).selectOption({label:'Trakt TV profile'});
 await form.getByLabel('Root folder',{exact:true}).selectOption({label:fixture.tv_path});
 await form.getByRole('button',{name:'Save',exact:true}).click();
 await panel.getByText(`Import list "${NAME}" saved.`).waitFor();
 const list=(await api('get','/api/v1/importlist')).items.find(l=>l.name===NAME);
 assert.ok(list);listId=list.id;

 // Without authorization the private watchlist is refused (no static token configured).
 assert.equal((await syncNow(/^Failed: The list service rejected the credentials/)).error_code,'authentication');

 // Open the authorization group by keyboard; connect; approve.
 const toggle=panel.getByRole('button',{name:`Authorization ${NAME}`,exact:true});
 assert.equal(await toggle.getAttribute('aria-expanded'),'false');
 await press(toggle);
 assert.equal(await toggle.getAttribute('aria-expanded'),'true');
 await authStatus().getByText(/^Not connected\. Syncs use the static access token/).waitFor();
 await approveByKeyboard('Connect with Trakt');
 const connected=await api('get',`/api/v1/importlist/${list.id}/authorization`);
 assert.equal(connected.state,'connected');assert.equal(connected.session.status,'approved');
 assert.equal((await syncNow(/^Succeeded: fetched 1, added 1/)).added,1);
 const series=(await api('get','/api/v1/tv/series?limit=100')).items;
 assert.ok(series.some(s=>s.tvdb_id===202),`series ${JSON.stringify(series.map(s=>s.tvdb_id))}`);
 await page.screenshot({path:join(artifacts,'trakt-connected.png'),fullPage:true});

 // The refresh token is refused when the token is due: reconnect required, nothing removed.
 await trakt({reject_refresh:true,expire_list:list.id});
 // Reasoning (#121): the sync error is shared by every grant provider, so it names no service; the
 // authorization status below still names Trakt.
 assert.equal((await syncNow(/^Failed: The account authorization must be renewed\. Open Authorization and reconnect; nothing was removed\./)).error_code,'reconnect_required');
 await press(toggle);await press(toggle); // re-read the status
 await panel.getByRole('alert',{name:`Reconnect required ${NAME}`,exact:true}).waitFor();
 await authStatus().getByText(/^Reconnect required: Trakt refused the stored refresh token/).waitFor();
 assert.equal(await panel.getByRole('status',{name:`Authorization progress ${NAME}`,exact:true}).count(),0,'a stale approval is not shown beside a reconnect requirement');
 assert.ok((await api('get','/api/v1/tv/series?limit=100')).items.some(s=>s.tvdb_id===202),'library data survives');
 assert.equal((await api('get',`/api/v1/importlist/${list.id}/items?limit=10`)).total,1,'list membership survives');
 await noLeaks('reconnect required');
 await page.screenshot({path:join(artifacts,'trakt-reconnect-required.png'),fullPage:true});

 // Reconnect and resume.
 await trakt({reject_refresh:false});
 await approveByKeyboard('Reconnect with Trakt');
 assert.equal(await panel.getByRole('alert',{name:`Reconnect required ${NAME}`,exact:true}).count(),0);
 assert.equal((await syncNow(/^Succeeded: fetched 1/)).status,'succeeded');

 // A due token refreshes once during the sync.
 const before=await trakt({});
 await trakt({expire_list:list.id});
 assert.equal((await syncNow(/^Succeeded: fetched 1/)).status,'succeeded');
 const after=await trakt({});
 assert.equal(after.refreshes,before.refreshes+1,'one refresh');

 // Mobile layout with a pending code.
 await page.setViewportSize({width:390,height:900});
 await press(group().getByRole('button',{name:'Reconnect with Trakt',exact:true}));
 await group().getByLabel('Trakt user code',{exact:true}).waitFor();
 const fits=await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth);
 assert.ok(fits,'no horizontal overflow at 390 px');
 await page.screenshot({path:join(artifacts,'trakt-mobile-pending.png'),fullPage:true});
 await press(group().getByRole('button',{name:'Cancel authorization',exact:true}));
 await panel.getByRole('status',{name:'Authorization notice',exact:true}).getByText(/Authorization cancelled\. The existing connection, if any, is unchanged\./).waitFor();
 await authStatus().getByText(/^Connected with Trakt/).waitFor();
 await page.setViewportSize({width:1280,height:1000});

 // Disconnect (confirmed) forgets the connection locally.
 await press(group().getByRole('button',{name:'Disconnect',exact:true}));
 await authStatus().getByText(/^Not connected\./).waitFor();
 assert.ok(dialogs.some(d=>/Disconnect "Trakt watchlist" from Trakt\?/.test(d)),`dialogs ${dialogs}`);
 assert.equal((await api('get',`/api/v1/importlist/${list.id}/authorization`)).state,'none');
 await noLeaks('disconnected');
 assert.deepEqual(errors,[]);
 console.log('Trakt authorization browser passed: keyboard connect, live code/link/countdown, approval picked up by sequential polling, sync with the issued token, refresh rejection -> reconnect alert with data kept, reconnect, one refresh on a due token, 390px pending layout, cancel keeps connection, disconnect, no tokens in the page.');
}catch(error){await page.screenshot({path:join(artifacts,'trakt-failure.png'),fullPage:true}).catch(()=>{});throw error;}finally{await browser.close();}
