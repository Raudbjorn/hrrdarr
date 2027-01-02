// Owned library_ui_fixture + in-process uTorrent Web UI mock on 127.0.0.1:0 only; never a live uTorrent.
// Drives the real ProviderPanel/ActivityPanel against real provider/command endpoints for TV and movies.
import assert from 'node:assert/strict';
import {commandReads} from './label-client-observations.mjs';
import { navigate } from './workspace.mjs';
import {createServer} from 'node:http';
import {join} from 'node:path';
import {screenshotDir} from './screenshots.mjs';
const { launchChromium } = await import('./playwright.mjs');
const origin=process.env.UI_URL;assert.equal(new URL(origin).hostname,'127.0.0.1');
const fixture=JSON.parse(process.env.UI_FIXTURE_JSON);assert.equal(new URL(fixture.api).hostname,'127.0.0.1');
// Screenshot directory comes from ./screenshots.mjs, independent of cwd.
const screenshotDirectory=await screenshotDir('utorrent-provider');
const screenshotRun=`${Date.now()}-${process.pid}`,screenshots=[];

// ---- Owned uTorrent Web UI mock: read-only subset (token page, torrent list, settings). ----
const URL_BASE='/gui',MAX_OBSERVATIONS=512,USER='ut-browser-user',TOKEN='utbrowsertoken-abc_123',COOKIE='GUID=utbrowserguid';
const PASSWORD_ORIGINAL='ut-browser-pass-original-5e1b',PASSWORD_ROTATED='ut-browser-pass-rotated-a94c';
const READ_ONLY_METHODS=new Set(['token','list','getsettings']);
const basic=password=>`Basic ${Buffer.from(`${USER}:${password}`).toString('base64')}`;
const mock={password:PASSWORD_ORIGINAL,build:43000,observations:[],unexpected:[],torrents:[]};
const names={tv:{active:'Ut.Browser.Show.S01E01.720p.WEB-DL',done:'Ut.Browser.Show.S01E02.1080p.WEB-DL'},movies:{active:'Ut.Browser.Movie.2024.720p.WEB-DL',done:'Ut.Browser.Movie.2023.1080p.BluRay'}};
const torrent=(n,name,label,permille)=>({hash:String(n).padStart(40,'0'),name,label,permille});
function seed(){
 mock.torrents=[torrent(1,names.tv.active,'tv-ut',500),torrent(2,names.tv.done,'tv-ut',1000),torrent(3,names.movies.active,'movies-ut',500),torrent(4,names.movies.done,'movies-ut',1000),torrent(5,'Foreign.Job.2020','other-app',500),torrent(6,'Foreign.Done.2020','other-app',1000)];
}
const authClass=value=>value===undefined?'none':value===basic(mock.password)?'current':[basic(PASSWORD_ORIGINAL),basic(PASSWORD_ROTATED)].includes(value)?'stale':'other';
const cells=(t,rate)=>{const c=new Array(27).fill('');Object.assign(c,{0:t.hash.toUpperCase(),1:1|8|128,2:t.name,3:1048576,4:t.permille,5:1048576*t.permille/1000,6:0,7:0,8:0,9:rate,10:30,11:t.label,12:0,13:0,14:0,15:0,16:0,17:1,18:1048576*(1000-t.permille)/1000,23:0,24:0,26:`/srv/ut/${t.label}/${t.name}`});return c;};
const server=createServer((request,response)=>{
 const url=new URL(request.url,'http://127.0.0.1');
 const send=(status,body,headers={'content-type':'application/json'})=>{response.writeHead(status,headers);response.end(typeof body==='string'?body:JSON.stringify(body));};
 request.on('data',()=>{});
 request.on('end',()=>{
  const action=url.pathname===`${URL_BASE}/token.html`?'token':url.pathname===`${URL_BASE}/`?(url.searchParams.get('action')??(url.searchParams.get('list')==='1'?'list':null)):null;
  // Record only classified credential evidence; the raw password never enters observations.
  const row={rate:1024+mock.observations.length,method:request.method,path:url.pathname,rpc:action,auth:authClass(request.headers.authorization),content_type:request.headers['content-type']};
  const reply=(status,payload,headers)=>{row.status=status;if(mock.observations.length<MAX_OBSERVATIONS)mock.observations.push(row);send(status,payload,headers);};
  if(request.method!=='GET'||!action){mock.unexpected.push(row);return reply(404,'<h1>404: Not Found</h1>',{'content-type':'text/html'});}
  if(row.auth!=='current')return reply(401,'<h1>401: Unauthorized</h1>',{'content-type':'text/html'});
  if(!READ_ONLY_METHODS.has(action)){mock.unexpected.push(row);return reply(400,'invalid request',{'content-type':'text/plain'});}
  if(action==='token')return reply(200,`<html><div id='token' style='display:none;'>${TOKEN}</div></html>`,{'content-type':'text/html','set-cookie':`${COOKIE}; path=/`});
  if(url.searchParams.get('token')!==TOKEN||request.headers.cookie!==COOKIE)return reply(400,'invalid request',{'content-type':'text/plain'});
  const result={
   list:()=>({build:mock.build,label:[],torrents:mock.torrents.map(t=>cells(t,row.rate))}),
   getsettings:()=>({build:mock.build,settings:[['dir_active_download',2,'/srv/ut'],['dir_completed_download_flag',1,'false']]}),
  }[action]();
  return reply(200,result);
 });
});
await new Promise((ok,fail)=>{server.once('error',fail);server.listen(0,'127.0.0.1',ok);});
const utPort=server.address().port,endpoint=`http://127.0.0.1:${utPort}${URL_BASE}`;
assert.ok(![8080,9091,8989,7878,8787,8686,9696,8096,32400,8083,5076,9117,10000].includes(utPort),'Mock must not occupy a live-service port');
const since=mark=>mock.observations.slice(mark);
const rpcCalls=rows=>rows.filter(row=>row.status===200).map(row=>row.rpc);
function assertReadOnly(){assert.deepEqual(mock.unexpected,[],'Mock received a mutation or unexpected request');assert.ok(mock.observations.every(row=>READ_ONLY_METHODS.has(row.rpc)),'Only read actions may be sent');assert.ok(mock.observations.length<MAX_OBSERVATIONS,'Mock observations truncated');}

const browser=await launchChromium();
const page=await browser.newPage({viewport:{width:1280,height:900}});page.setDefaultTimeout(20000);
const errors=[];page.on('pageerror',error=>errors.push(error.message));
page.on('dialog',dialog=>{errors.push(`Unexpected dialog: ${dialog.message()}`);void dialog.dismiss();});
// Secrets typed into the UI must never appear in an API response body.
const secrets=[PASSWORD_ORIGINAL,PASSWORD_ROTATED];
const leaks=[];page.on('response',async response=>{if(!new URL(response.url()).pathname.startsWith('/api/'))return;try{const body=await response.text();if(secrets.some(s=>body.includes(s)))leaks.push(new URL(response.url()).pathname);}catch{}});
// Reasoning: #907 moved Download refresh & command history to Settings -> Providers and unified Activity Queue (#908).
const editor=page.getByRole('article',{name:'Provider editor'}),activity=page.getByRole('region',{name:'Download client handling and refresh settings',exact:true});
async function screenshot(name){const path=join(screenshotDirectory,`utorrent-${name}-${screenshotRun}.png`);await page.screenshot({path,fullPage:true});screenshots.push(path);}
async function api(method,path,data,status=200){const r=await page.request[method](origin+path,{...(data===undefined?{}:{data}),timeout:40000});const text=await r.text();assert.equal(r.status(),status,text);assert.ok(!secrets.some(s=>text.includes(s)),`Secret echoed by ${path}`);return status===204?null:JSON.parse(text);}
async function until(read,accept,label,timeoutMs=30000){const end=Date.now()+timeoutMs;let last;while(Date.now()<end){last=await read();if(accept(last))return last;await page.waitForTimeout(100);}assert.fail(`${label}: ${JSON.stringify(last)}`);}
async function ready(locator){await locator.waitFor();await until(()=>locator.isEnabled(),Boolean,'Control remained disabled');}
const idle=region=>until(()=>region.getAttribute('aria-busy'),v=>v==='false','Panel readback incomplete');
// Wrapping <label>s include option text in a select's accessible name, so selects match by prefix.
const SELECTS=new Set(['Provider type','Credential action','TV recent priority','TV older priority','Movie recent priority','Movie older priority','TV initial state','Movie initial state']);
const field=label=>SELECTS.has(label)?editor.getByLabel(new RegExp(`^${label}`)):editor.getByLabel(label,{exact:true});
async function openProvider(provider){
 await navigate(page, 'Providers');
 const list=page.getByRole('complementary',{name:'Saved providers'});
 await ready(list.getByRole('button',{name:'Refresh providers',exact:true}));await list.getByRole('button',{name:'Refresh providers',exact:true}).click();
 await list.getByRole('button',{name:new RegExp(`^${provider.name} `)}).click();
 await editor.getByRole('heading',{name:provider.name,exact:true}).waitFor();await ready(field('Name'));
}
async function save(method){
 const button=editor.getByRole('button',{name:'Save and enable',exact:true});await ready(button);
 const saved=page.waitForResponse(r=>r.request().method()===method&&new URL(r.url()).pathname.startsWith('/api/v1/providers'));
 await button.click();const response=await saved;assert.equal(response.status(),method==='POST'?201:200,await response.text());
 await ready(field('Name'));return response.json();
}
// Automatic refreshes share the per-provider operation lane; a concurrent one yields 429 provider_busy,
// which the UI surfaces as an alert. Retry the user action a bounded number of times.
const BUSY_RETRIES=40,BUSY_WAIT_MS=250;let busyRetries=0;
async function testSaved(provider,status){
 const button=editor.getByRole('button',{name:'Test saved provider',exact:true});
 for(let attempt=0;attempt<=BUSY_RETRIES;attempt++){
  await ready(button);const mark=mock.observations.length;
  const reply=page.waitForResponse(r=>new URL(r.url()).pathname===`/api/v1/providers/${provider.id}/test`&&r.request().method()==='POST');
  await button.click();const response=await reply;const body=await response.json();
  if(response.status()===429&&body.error?.code==='provider_busy'){await page.getByRole('alert').filter({hasText:'Provider operation capacity is busy'}).waitFor();busyRetries++;await page.waitForTimeout(BUSY_WAIT_MS);continue;}
  assert.equal(response.status(),status,JSON.stringify(body));
  await ready(button);return {body,calls:since(mark)};
 }
 assert.fail('Saved Test stayed busy');
}
const disableSchedules=async provider=>{for(const media_type of ['tv','movies']){const prior=(await api('get','/api/v1/download-refresh/schedules')).find(s=>s.target.provider_id===provider.id&&s.target.media_type===media_type);await api('put','/api/v1/download-refresh/schedules',{target:{provider_id:provider.id,media_type},provider_revision:provider.revision,revision:prior?.revision??null,enabled:false,interval_seconds:60});}};
function assertAuth(calls,expected){assert.ok(calls.length>0,'Expected RPC traffic');for(const row of calls){assert.equal(row.auth,expected,JSON.stringify(row));assert.ok(row.path.startsWith(URL_BASE),'URL base must be preserved');}}

async function expectEditor(values){
 assert.equal(await field('Provider type').inputValue(),'utorrent');assert.equal(await field('Provider type').isDisabled(),true);
 assert.equal(await field('Endpoint').inputValue(),endpoint);
 assert.equal(await field('TV scope').isChecked(),true);assert.equal(await field('Movie scope').isChecked(),true);
 for(const [label,value] of Object.entries(values))assert.equal(typeof value==='boolean'?await field(label).isChecked():await field(label).inputValue(),value,label);
 assert.equal(await field('Credential action').inputValue(),'preserve');assert.equal(await editor.getByLabel('Password',{exact:true}).count(),0,'Password input must not be prefilled after reload');
 await editor.getByText(/Credentials: stored \(write-only\)\./).waitFor();
 const html=await page.content();assert.ok(!secrets.some(s=>html.includes(s)),'Secret rendered into the DOM');
}
const scopes=provider=>({tv:provider.settings.tv,movies:provider.settings.movies});

try{
 await page.goto(origin);
 const before=(await api('get','/api/v1/providers')).total;
 // 1. Create both scopes through the real editor.
 await navigate(page, 'Providers');
 await ready(page.getByRole('button',{name:'New provider',exact:true}));await page.getByRole('button',{name:'New provider',exact:true}).click();
 await field('Provider type').selectOption('utorrent');
 assert.equal(await editor.getByLabel('API key',{exact:true}).count(),0,'uTorrent has no API key credential');
 await editor.getByText('New provider: disabled until saved and enabled.',{exact:true}).waitFor();
 await field('Name').fill('uTorrent browser client');await field('Endpoint').fill(endpoint);
 await field('Movie scope').check();
 await field('TV download category').fill('tv-ut');
 await field('TV recent priority').selectOption('first');await field('TV older priority').selectOption('last');
 await field('Movie recent priority').selectOption('last');await field('Movie older priority').selectOption('first');
 await field('TV initial state').selectOption('forced');await field('Movie initial state').selectOption('paused');
 await field('Credential action').selectOption('replace');await field('Username').fill(USER);await field('Password').fill(PASSWORD_ORIGINAL);
 // The UI rejects an invalid or shared label before sending anything.
 await field('Movie download category').fill('Movies');
 await ready(editor.getByRole('button',{name:'Save and enable',exact:true}));await editor.getByRole('button',{name:'Save and enable',exact:true}).click();
 await page.getByRole('alert').filter({hasText:'Movie label: use 1 to 64 lowercase letters'}).waitFor();
 await field('Movie download category').fill('tv-ut');
 await editor.getByRole('button',{name:'Save and enable',exact:true}).click();
 await page.getByRole('alert').filter({hasText:'TV and movie labels must differ so each domain only sees its own downloads.'}).waitFor();
 assert.equal((await api('get','/api/v1/providers')).total,before,'Rejected drafts must not be saved');
 assert.equal(mock.observations.length,0,'Client-side rejections must not contact the client');
 await field('Movie download category').fill('movies-ut');
 await field('TV completed directory').fill('/srv/ut/tv-ut');
 await editor.getByRole('button',{name:'Test draft',exact:true}).click();
 await page.getByRole('alert').filter({hasText:/completed directory requires an imported label/i}).waitFor();
 assert.equal(mock.observations.length,0);
 await field('TV imported label').fill('done-tv');await field('Movie imported label').fill('done-movies');
 await field('Movie completed directory').fill('/srv/ut/movies-ut');
 await screenshot('editor-draft');
 const created=await save('POST');
 await disableSchedules(created);
 assert.equal(created.settings.implementation,'utorrent');assert.equal(created.settings.endpoint,endpoint);assert.equal(created.has_credentials,true);assert.equal(created.enabled,true);assert.equal(created.test_status,'never_tested');
 let stored=await api('get',`/api/v1/providers/${created.id}`);
 assert.deepEqual(scopes(stored),{
  tv:{category:'tv-ut',recent_priority:'first',older_priority:'last',add_paused:false,tags:[],utorrent_initial_state:'forced',imported_category:'done-tv',completed_directory:'/srv/ut/tv-ut'},
  movies:{category:'movies-ut',recent_priority:'last',older_priority:'first',add_paused:true,tags:[],utorrent_initial_state:'paused',imported_category:'done-movies',completed_directory:'/srv/ut/movies-ut'},
 });
 assert.equal(stored.has_credentials,true);assert.equal(stored.revision,created.revision);
 await page.reload();await openProvider(created);
 const savedValues={'TV download category':'tv-ut','TV recent priority':'first','TV older priority':'last','TV initial state':'forced','TV imported label':'done-tv','TV completed directory':'/srv/ut/tv-ut','Movie download category':'movies-ut','Movie recent priority':'last','Movie older priority':'first','Movie initial state':'paused','Movie imported label':'done-movies','Movie completed directory':'/srv/ut/movies-ut'};
 await expectEditor(savedValues);
 // 2a. Saved Test: token page, torrent list, settings, then each domain's torrent list.
 seed();
 let tested=await testSaved(created,200);
 assert.deepEqual(tested.body.result,{client_version:'build 43000',domains:['tv','movies'],warnings:[]});assert.equal(tested.body.revision,created.revision);
 assert.deepEqual(rpcCalls(tested.calls),['token','list','getsettings','list','list']);
 assertAuth(tested.calls,'current');
 const result=page.getByRole('status').filter({hasText:'Connection test result'});
 await result.getByText(`Tested revision ${created.revision}: tv, movies.`,{exact:true}).waitFor();
 await result.getByText('uTorrent build 43000. Torrent lists are readable for each configured label.',{exact:true}).waitFor();
 stored=await api('get',`/api/v1/providers/${created.id}`);assert.equal(stored.test_status,'success');assert.equal(stored.last_test.revision,created.revision);
 await editor.getByText(/^Saved test: success at .*\(revision \d+\)\.$/).waitFor();
 await screenshot('test-success');
 // 2b. A Web UI without a usable build is a distinct, visible failure.
 mock.build=0;
 tested=await testSaved(created,422);assert.equal(tested.body.error.code,'unsupported');
 await page.getByRole('alert').filter({hasText:'Client does not support the requested operation'}).waitFor();
 mock.build=43000;
 // 2c. The web server password rotates: the saved Test sends the stale credential.
 mock.password=PASSWORD_ROTATED;
 tested=await testSaved(created,502);assert.equal(tested.body.error.code,'authentication');assertAuth(tested.calls,'stale');
 assert.deepEqual(tested.calls.map(c=>c.status),[401],'Authentication failure ends the probe');
 await page.getByRole('alert').filter({hasText:'Provider rejected authentication'}).waitFor();
 stored=await api('get',`/api/v1/providers/${created.id}`);assert.equal(stored.test_status,'failure');assert.equal(stored.last_test.error_code,'authentication');
 await screenshot('test-authentication-failure');
 const beforeReplace=scopes(stored);
 await field('Credential action').selectOption('replace');await field('Username').fill(USER);await field('Password').fill(PASSWORD_ROTATED);
 const replaced=await save('PUT');assert.equal(replaced.revision,created.revision+1);assert.equal(replaced.has_credentials,true);assert.deepEqual(scopes(replaced),beforeReplace);assert.equal(replaced.settings.endpoint,endpoint);
 assert.equal(await editor.getByLabel('Password',{exact:true}).count(),0,'Secret field must clear after save');
 tested=await testSaved(replaced,200);assertAuth(tested.calls,'current');
 // 3. Edit only the movie scope; TV scope, endpoint and credentials are preserved.
 const beforeEdit=await api('get',`/api/v1/providers/${created.id}`);
 await field('Movie recent priority').selectOption('first');await field('Movie initial state').selectOption('stopped');
 const edited=await save('PUT');assert.equal(edited.revision,replaced.revision+1);
 stored=await api('get',`/api/v1/providers/${created.id}`);
 assert.deepEqual(stored.settings.tv,beforeEdit.settings.tv,'TV scope must be preserved');
 const {utorrent_initial_state,...kept}=beforeEdit.settings.movies;
 assert.deepEqual(stored.settings.movies,{...kept,recent_priority:'first',add_paused:true});
 assert.equal(stored.has_credentials,true);assert.equal(stored.settings.endpoint,endpoint);
 await page.reload();await openProvider(created);await expectEditor({...savedValues,'Movie recent priority':'first','Movie initial state':'stopped'});
 // Draft Test (API only) writes nothing.
 const mark0=mock.observations.length;
 const draft=await api('post','/api/v1/providers/test-draft',{source:null,config:{name:'Unsaved uTorrent draft',enabled:stored.enabled,priority:stored.priority,settings:stored.settings,credentials:{kind:'username_password',username:USER,password:PASSWORD_ROTATED}}});
 assert.equal(draft.source,null);assert.deepEqual(draft.result.domains,['tv','movies']);assertAuth(since(mark0),'current');
 assert.equal((await api('get','/api/v1/providers')).total,before+1,'Draft must not create a provider');
 // 4. Activity refresh for each domain renders only that category's queue and history.
 await disableSchedules(stored);
 await navigate(page, 'Providers');await idle(activity);
 const clientSelect=activity.getByLabel(/^Download client/);await ready(clientSelect);
 assert.equal(await clientSelect.getByRole('option',{name:'uTorrent browser client',exact:true}).count(),1,'uTorrent client must be selectable in Activity');
 for(const [domain,category,own,other] of [['tv','tv-ut',[1,2],[3,4,5,6]],['movies','movies-ut',[3,4],[1,2,5,6]]]){
  await navigate(page, 'Providers');await idle(activity);
  await activity.getByLabel(/^Download client/).selectOption(created.id);await idle(activity);
  await activity.getByLabel(/^Refresh media/).selectOption(domain);await idle(activity);
  const refresh=activity.getByRole('button',{name:'Refresh downloads',exact:true});await ready(refresh);
  const mark=mock.observations.length;
  const admitted=page.waitForResponse(r=>new URL(r.url()).pathname==='/api/v1/commands'&&r.request().method()==='POST');
  await refresh.click();const reply=await admitted;assert.equal(reply.status(),202,await reply.text());const command=await reply.json();
  assert.equal(command.name,'refresh_downloads');assert.deepEqual(command.target,{provider_id:created.id,media_type:domain});assert.equal(command.provider_revision,stored.revision);
  const finished=await until(()=>api('get',`/api/v1/commands/${command.id}`),c=>['succeeded','failed','cancelled'].includes(c.status),`Refresh ${domain} did not finish`);
  assert.equal(finished.status,'succeeded',JSON.stringify(finished));assert.equal(finished.items_observed,2);
  const traffic=since(mark).filter(c=>c.status===200);assertAuth(traffic,'current');
  const snapshot=await until(()=>api('get',`/api/v1/queue?provider_id=${created.id}&media_type=${domain}&limit=25&offset=0`),s=>s.command_id===command.id,`Snapshot ${domain} not from this command`);
  const calls=commandReads(traffic,snapshot.items,3,4);
  assert.deepEqual(rpcCalls(calls),['token','list','getsettings','list'],`Refresh ${domain} connects then lists torrents`);
  assert.equal(snapshot.total,2);
  assert.deepEqual(snapshot.items.map(i=>[i.download.domain,i.download.category,i.download.name,i.download.status,i.association]).sort(),[[domain,category,names[domain].active,'downloading',null],[domain,category,names[domain].done,'completed',null]].sort());
  await activity.getByRole('button',{name:'Reload download handling',exact:true}).click();await idle(activity);
  // The selected command also appears in the detail panel. Verify its history entry.
  await activity.getByRole('region',{name:'Refresh command history',exact:true}).getByText(command.id,{exact:true}).waitFor();
  assert.equal(await activity.locator('p.error').count(),0,'Download handling must render without errors');
  await navigate(page, 'Queue');
  await page.getByLabel('Queue media').selectOption(domain);
  const table=page.getByRole('table',{name:'Activity queue',exact:true});
  for(const name of [names[domain].active,names[domain].done]){const row=table.getByRole('row').filter({hasText:name});await row.waitFor();await row.getByText(`${domain==='tv'?'TV':'Movies'} · ${category}`,{exact:true}).waitFor();}
  for(const foreign of ['Foreign.Job.2020','Foreign.Done.2020'])assert.equal(await table.getByRole('row').filter({hasText:foreign}).count(),0,'Foreign torrents must not render');
  await screenshot(`activity-${domain}`);
 }
 assert.equal(await page.locator('p.error').count(),0,'Activity must render without errors');
 assertReadOnly();assert.deepEqual(leaks,[],'Secret leaked into an API response');assert.deepEqual(errors,[]);
 console.log(JSON.stringify({screenshots,mock_requests:mock.observations.length,provider_busy_retries:busyRetries,methods:[...new Set(mock.observations.map(o=>o.rpc))].sort()}));
 console.log('PASS uTorrent ProviderPanel: UI create with per-domain labels, queue placement and add-paused (invalid and shared labels rejected client-side without contacting the client), basic-auth credentials, server readback and reload round trip, saved Test success / unusable build / authentication failure with credential replacement, movie-only edit preserving TV and credentials, draft Test without persistence, and Activity refresh listing only each domain label. Owned 127.0.0.1 mock only; no live uTorrent.');
}catch(error){console.error('PAGESTATE',(await page.locator('body').innerText().catch(()=>'')).slice(0,8000));console.error('MOCK',JSON.stringify(mock.observations.slice(-40)));throw error;}
finally{try{await browser.close();}finally{const closed=new Promise(done=>server.close(()=>done()));server.closeAllConnections();await closed;}}
