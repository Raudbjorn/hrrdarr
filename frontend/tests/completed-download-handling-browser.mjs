import { watchConfirms } from './playwright.mjs';
// Owned fresh library_ui_fixture + Vite proxy only. Backend flow/recovery tests remain separate.
import assert from 'node:assert/strict';
import { navigate } from './workspace.mjs';
const { launchChromium } = await import('./playwright.mjs');
const origin=process.env.UI_URL,remote=process.env.UI_PROVIDER_ORIGIN;
assert.equal(new URL(origin).hostname,'127.0.0.1');assert.equal(new URL(remote).hostname,'127.0.0.1');
const heldReads=[];
const browser=await launchChromium(),page=await browser.newPage();page.setDefaultTimeout(15000);void watchConfirms(page);const errors=[];page.on('pageerror',e=>errors.push(e.message));
// Reasoning: #907 moved Completed-download handling, Download processing, and Refresh schedules to Settings -> Providers (#908).
const activity=page.getByRole('region',{name:'Download client handling and refresh settings',exact:true}),master=page.getByRole('region',{name:'Completed-download handling',exact:true}),processing=page.getByRole('region',{name:'Completed downloads',exact:true});
const get=async path=>{const r=await page.request.get(`${origin}${path}`);assert.equal(r.status(),200,await r.text());return r.json();};
const until=async(fn,accept,label)=>{const end=Date.now()+15000;while(Date.now()<end){const v=await fn();if(accept(v))return v;await page.waitForTimeout(100);}assert.fail(label);};
// Reload itself may be enabled during a child write; wait for the entire shared readback boundary.
const idle=()=>until(async()=>await activity.getAttribute('aria-busy')==='false',Boolean,'Activity did not finish shared readback');
const saveMaster=async enabled=>{await idle();await master.getByLabel('Enable completed-download handling',{exact:true}).setChecked(enabled);await master.getByRole('button',{name:'Save completed-download handling',exact:true}).click();await activity.getByText('Completed-download domain setting saved.',{exact:true}).waitFor();await idle();};
try{
 await page.goto(origin);await navigate(page, 'Providers');
 for(const domain of ['tv','movies']){
  await master.getByLabel('Completed-download media').selectOption(domain);await idle();
  const fresh=await get(`/api/v1/${domain}/completed-download-handling`);assert.equal(fresh.enabled,true);assert.equal(fresh.defined,false);assert.equal(fresh.effective_scopes,0);
  await master.getByText('Default setting (not explicitly defined). No native edit recorded. Desired domain imports: on.',{exact:true}).waitFor();
  await saveMaster(true);const explicit=await get(`/api/v1/${domain}/completed-download-handling`);assert.equal(explicit.defined,true);assert.equal(explicit.locally_edited,true);
  await page.reload();await navigate(page, 'Providers');await master.getByLabel('Completed-download media').selectOption(domain);await idle();assert.equal((await get(`/api/v1/${domain}/completed-download-handling`)).revision,explicit.revision);
  await saveMaster(false);assert.equal((await get(`/api/v1/${domain}/completed-download-handling`)).locally_edited,true);await saveMaster(true);
 }
 await navigate(page, 'Providers');await page.getByRole('button',{name:'New provider',exact:true}).click();
 await page.getByLabel('Provider type').selectOption('qbittorrent');await page.getByLabel('Name',{exact:true}).fill('CDH browser shared');await page.getByLabel('Endpoint',{exact:true}).fill(remote);await page.getByLabel('Movie scope',{exact:true}).check();await page.getByLabel('TV download category').fill('tv');await page.getByLabel('Movie download category').fill('movies');
 // Provider templates deliberately start disabled. Enabling this owned client is explicit user intent.
 await page.getByRole('article',{name:'Provider editor'}).getByText('New provider: disabled until saved and enabled.',{exact:true}).waitFor();
 await page.getByLabel('Credential action').selectOption('replace');await page.getByLabel('Username',{exact:true}).fill('fixture-user');await page.getByLabel('Password',{exact:true}).fill('fixture-good');await page.getByRole('button',{name:'Save and enable',exact:true}).click();await page.getByText('Provider saved. Test it to check the saved connection.',{exact:true}).waitFor();
 const provider=(await get('/api/v1/providers')).items.find(p=>p.name==='CDH browser shared');assert.ok(provider);assert.equal(provider.enabled,true,'The saved client must be explicitly enabled before asserting effective imports');
 // Simulate an old stopped schedule without changing the live fixture's worker.
 const schedulePath=origin+'/api/v1/download-refresh/schedules';
 await page.route(schedulePath,async route=>{
  const response=await route.fetch(), rows=await response.json();
  await route.fulfill({response,json:rows.map(row=>row.target.provider_id===provider.id&&row.target.media_type==='tv'?{...row,enabled:false,error_code:'provider_changed'}:row)});
 });
 await navigate(page, 'Queue');
 await page.getByText(/CDH browser shared .* TV: Automatic refresh stopped/).waitFor();
 assert.equal(await page.getByText(/Movies: Automatic refresh stopped/).count(),0);
 await page.unroute(schedulePath);
 await navigate(page, 'Providers');
 await activity.getByLabel('Download client').selectOption(provider.id);
 for(const domain of ['tv','movies']){
  await master.getByLabel('Completed-download media').selectOption(domain);await idle();
  if(domain==='tv'){
   // Intercept only the processing records. The Rust test exercises the real receipt transitions.
   const url=origin+'/api/v1/download-processing';
   const pack='11111111-1111-4111-8111-111111111111',single='22222222-2222-4222-8222-222222222222';
   const items=[[pack,[4,5,6,7,8,9]],[single,[1]]].map(([receipt_id,episode_ids])=>({
    receipt_id,target:{media_type:'tv',series_id:1,episode_ids},
    target_name:{title:'Series',year:null,episodes:episode_ids.map(number=>({season:1,number,title:null}))},status:'blocked',provider_revision:provider.revision,
    error_code:'source_unavailable',reasons:[],preflight_attempts:1,total_preflight_attempts:1,
   }));
   let broken=false;
   const records=url+'?*';
   await page.route(records,route=>route.fulfill({json:{items:broken?[{...items[0],target:null,target_name:null}]:items,total:2,offset:0,limit:25}}));
   await page.route(url,route=>{
    assert.deepEqual(route.request().postDataJSON().receipt_ids,[pack]);
    items[0].status='queued';
    return route.fulfill({json:[items[0]]});
   });
   const cancel=url+'/'+pack+'/cancel';
   await page.route(cancel,route=>{
    items[0].status='cancelled';
    return route.fulfill({json:items[0]});
   });
   await processing.getByText('Series · S01E04 to S01E09 (6 episodes): blocked',{exact:true}).waitFor();
   await processing.getByRole('button',{name:'Retry import of Series · S01E01'}).waitFor();
   await processing.getByRole('button',{name:'Retry import of Series · S01E04 to S01E09 (6 episodes)'}).click();
   await processing.getByRole('button',{name:'Cancel import of Series · S01E04 to S01E09 (6 episodes)'}).click();
   await processing.getByText('Series · S01E04 to S01E09 (6 episodes): cancelled').waitFor();
   broken=true;
   await processing.getByRole('alert').filter({hasText:'Import processing records could not be displayed'}).waitFor();
   broken=false;
   await processing.getByRole('button',{name:'Reload processing records'}).click();
   await processing.getByRole('button',{name:'Retry import of Series · S01E01'}).waitFor();
   for(const path of [records,url,cancel])await page.unroute(path);
  }
  const path=`/api/v1/download-processing/policies/${provider.id}/${domain}`;
  let policy=await get(path);const initialMaster=await get(`/api/v1/${domain}/completed-download-handling`),initialProvider=await get(`/api/v1/providers/${provider.id}`);
  const initialState=JSON.stringify({domain,master:initialMaster,policy,provider:{id:initialProvider.id,revision:initialProvider.revision,enabled:initialProvider.enabled,configured:!!initialProvider.settings[domain]}});
  assert.equal(initialMaster.enabled,true,initialState);assert.equal(initialProvider.enabled,true,initialState);assert.equal(policy.enabled_override,null,initialState);assert.equal(policy.enabled,true,initialState);assert.equal(policy.mode_override,null,initialState);assert.equal(policy.mode,'hardlink',initialState);assert.equal(policy.observation_enabled,true,initialState);
  await processing.getByLabel('Completed-download imports',{exact:true}).selectOption('off');await processing.getByLabel('Import transfer',{exact:true}).selectOption('copy');await processing.getByRole('button',{name:'Save import policy',exact:true}).click();await processing.getByText('Completed-download policy saved.',{exact:true}).waitFor();await idle();
  policy=await get(path);assert.equal(policy.enabled_override,false);assert.equal(policy.mode,'copy');assert.equal(policy.enabled,false);
  await saveMaster(false);await saveMaster(true);assert.equal((await get(path)).enabled,false);
  await processing.getByLabel('Completed-download imports',{exact:true}).selectOption('inherit');await processing.getByRole('button',{name:'Save import policy',exact:true}).click();await idle();await until(()=>get(path),p=>p.enabled_override===null&&p.enabled,'override reset failed');assert.equal((await get(path)).mode,'copy');
  // uncheck() returns without actionability checks if the old disabled checkbox is already false.
  // Complete policy readback first so this edits the current inherited schedule, not its old DOM.
  await idle();await activity.getByLabel('Request automatic observation',{exact:true}).uncheck();await activity.getByLabel('Interval seconds',{exact:true}).fill('123');assert.equal(await activity.getByLabel('Request automatic observation',{exact:true}).isChecked(),false);
  const disabledScheduleRequest=page.waitForRequest(request=>new URL(request.url()).pathname==='/api/v1/download-refresh/schedules'&&request.method()==='PUT');await activity.getByRole('button',{name:'Save refresh schedule',exact:true}).click();const disabledScheduleBody=(await disabledScheduleRequest).postDataJSON();assert.equal(disabledScheduleBody.enabled,false,JSON.stringify(disabledScheduleBody));await activity.getByText('Refresh schedule saved.',{exact:true}).waitFor();await idle();
  let schedule=(await get('/api/v1/download-refresh/schedules')).find(s=>s.target.provider_id===provider.id&&s.target.media_type===domain);assert.equal(schedule.intent,'explicit');assert.equal(schedule.requested_enabled,false);assert.equal(schedule.interval_seconds,123);assert.equal((await get(path)).observation_suppressed,false);
  await activity.getByRole('button',{name:'Delete schedule',exact:true}).click();await activity.getByRole('button',{name:'Confirm delete schedule',exact:true}).click();await activity.getByText('Automatic observation suppressed. Existing imports remain.',{exact:true}).waitFor();await idle();assert.equal((await get(path)).observation_suppressed,true);
  await saveMaster(false);await saveMaster(true);assert.equal((await get(path)).observation_suppressed,true);
  await activity.getByRole('button',{name:'Use automatic schedule (60 seconds)',exact:true}).click();await activity.getByText('Automatic schedule restored.',{exact:true}).waitFor();await idle();schedule=(await get('/api/v1/download-refresh/schedules')).find(s=>s.target.provider_id===provider.id&&s.target.media_type===domain);assert.equal(schedule.intent,'inherited');assert.equal(schedule.interval_seconds,60);assert.equal((await get(path)).observation_suppressed,false);
  // Explicit observation stays enabled with domain imports off; requested/effective are independent.
  await activity.getByLabel('Request automatic observation',{exact:true}).check();await activity.getByLabel('Interval seconds',{exact:true}).fill('86400');await activity.getByRole('button',{name:'Save refresh schedule',exact:true}).click();await idle();await saveMaster(false);assert.equal((await get(path)).enabled,false);assert.equal((await get(path)).observation_enabled,true);await saveMaster(true);
  // Both independent drafts retain their captured revisions when a provider changes elsewhere.
  await processing.getByLabel('Completed-download imports',{exact:true}).selectOption('off');await activity.getByLabel('Interval seconds',{exact:true}).fill('4321');
  let releaseOldRead,oldReadHeld,oldReadFinished,oldReadResult,oldReadRevision;
  const oldReadGate=new Promise(resolve=>releaseOldRead=resolve),oldReadStarted=new Promise(resolve=>oldReadHeld=resolve),oldReadDone=new Promise(resolve=>oldReadFinished=resolve);let holdNext=domain==='tv';const providerReadPattern=`**/api/v1/providers/${provider.id}`;
  if(holdNext){
   heldReads.push({release:releaseOldRead,done:oldReadDone});
   await page.route(providerReadPattern,async route=>{
    if(!holdNext||route.request().method()!=='GET')return route.continue();holdNext=false;
    try{const response=await route.fetch();assert.equal(response.status(),200);oldReadRevision=(await response.json()).revision;oldReadHeld();await oldReadGate;await route.fulfill({response});oldReadResult={ok:true};}
    catch(error){oldReadResult={ok:false,error:String(error)};oldReadHeld();}
    finally{oldReadFinished();}
   });
   await navigate(page, 'Library');await navigate(page, 'Providers');await oldReadStarted;assert.ok(oldReadRevision,'Held provider snapshot must be fetched before the competing mutation');
  }
  await navigate(page, 'Providers');await page.getByRole('complementary',{name:'Saved providers'}).getByRole('button',{name:/^CDH browser shared\b/}).click();await page.getByLabel('Priority',{exact:true}).fill(domain==='tv'?'2':'3');await page.getByRole('button',{name:'Save and enable',exact:true}).click();await page.getByText('Provider saved. Test it to check the saved connection.',{exact:true}).waitFor();
  // Save's toast precedes related readback/onchange. Wait for that revision invalidation,
  // then finish the held response before unroute can alter its interception lifecycle.
  await until(()=>page.getByRole('button',{name:'New provider',exact:true}).isEnabled(),Boolean,'Provider mutation readback did not finish');
  if(domain==='tv')assert.ok((await get(`/api/v1/providers/${provider.id}`)).revision>oldReadRevision,'Old snapshot must predate the completed provider change');
  releaseOldRead();if(domain==='tv'){await until(()=>oldReadResult,Boolean,'Held provider read did not settle');await oldReadDone;assert.equal(oldReadResult.ok,true,JSON.stringify(oldReadResult));await page.unroute(providerReadPattern);}
  await processing.getByText('Saved settings changed. Your draft is retained; check processing status before saving.',{exact:true}).waitFor();await activity.getByText('Schedule or provider changed. Your draft is retained; reload settings before saving.',{exact:true}).waitFor();assert.equal(await processing.getByLabel('Completed-download imports',{exact:true}).inputValue(),'off');assert.equal(await activity.getByLabel('Interval seconds',{exact:true}).inputValue(),'4321');
  await processing.getByRole('button',{name:'Check processing status',exact:true}).click();await processing.getByText('Saved policy and related settings checked. Review before another action.',{exact:true}).waitFor();await activity.getByRole('button',{name:'Reload schedule settings',exact:true}).click();await idle();
  // A committed policy write with a lost response cannot be cleared by navigating away.
  const policyPattern=`**/api/v1/download-processing/policies/${provider.id}/${domain}`;let policyWrites=0;
  await page.route(policyPattern,async route=>{if(route.request().method()!=='PUT')return route.continue();policyWrites++;assert.equal((await route.fetch()).status(),200);await route.abort('failed');});
  await processing.getByLabel('Completed-download imports',{exact:true}).selectOption('off');await processing.getByRole('button',{name:'Save import policy',exact:true}).click();await processing.getByRole('alert').filter({hasText:'The request may have committed.'}).waitFor();await page.unroute(policyPattern);
  assert.equal(await page.getByRole('button',{name:'New provider',exact:true}).isDisabled(),true);await navigate(page, 'Library');await navigate(page, 'Providers');await processing.getByRole('button',{name:'Check processing status',exact:true}).click();await processing.getByText('Saved policy and related settings checked. Review before another action.',{exact:true}).waitFor();assert.equal(policyWrites,1);assert.equal(await processing.getByLabel('Completed-download imports',{exact:true}).inputValue(),'off');
  await processing.getByLabel('Completed-download imports',{exact:true}).selectOption('inherit');await processing.getByRole('button',{name:'Save import policy',exact:true}).click();await idle();
  // An accepted policy response is insufficient when the processing-status read fails.
  let acceptedPolicy=false,statusFailures=0,acceptedWrites=0;const statusPattern='**/api/v1/download-processing?*';
  await page.route(policyPattern,async route=>{if(route.request().method()!=='PUT')return route.continue();acceptedWrites++;const response=await route.fetch();assert.equal(response.status(),200);acceptedPolicy=true;await route.fulfill({response});});
  await page.route(statusPattern,route=>{if(!acceptedPolicy)return route.continue();statusFailures++;return route.fulfill({status:503,contentType:'application/json',body:JSON.stringify({error:{code:'processing_storage_error',message:'Owned status read failure'}})});});
  await processing.getByLabel('Completed-download imports',{exact:true}).selectOption('off');await processing.getByRole('button',{name:'Save import policy',exact:true}).click();await processing.getByText('Write accepted; related settings or processing status readback incomplete. Check processing status.',{exact:true}).waitFor();assert.ok(statusFailures>0);assert.equal(await processing.getByRole('button',{name:'Save import policy',exact:true}).isDisabled(),true);
  assert.equal(await page.getByRole('button',{name:'New provider',exact:true}).isDisabled(),true);await navigate(page, 'Library');await navigate(page, 'Providers');await idle();
  const checkStatus=processing.getByRole('button',{name:'Check processing status',exact:true});await until(()=>checkStatus.isEnabled(),Boolean,'Initial status read did not finish');
  const failuresBeforeReconcile=statusFailures;const failedReconcileResponse=page.waitForResponse(response=>new URL(response.url()).pathname==='/api/v1/download-processing'&&response.request().method()==='GET'&&response.status()===503);
  await checkStatus.click();await (await failedReconcileResponse).finished();await until(async()=>statusFailures>failuresBeforeReconcile&&await checkStatus.isEnabled(),Boolean,'Explicit failed reconciliation did not finish');
  await processing.getByRole('alert').filter({hasText:'The request may have committed.'}).waitFor();assert.equal(await processing.getByRole('button',{name:'Save import policy',exact:true}).isDisabled(),true);
  await page.unroute(statusPattern);await page.unroute(policyPattern);await processing.getByRole('button',{name:'Check processing status',exact:true}).click();await processing.getByText('Saved policy and related settings checked. Review before another action.',{exact:true}).waitFor();assert.equal(acceptedWrites,1);assert.equal(await processing.getByLabel('Completed-download imports',{exact:true}).inputValue(),'off');await processing.getByLabel('Completed-download imports',{exact:true}).selectOption('inherit');await processing.getByRole('button',{name:'Save import policy',exact:true}).click();await idle();
  // Schedule response loss uses the same full readback and cross-panel lock.
  const schedulePattern='**/api/v1/download-refresh/schedules';let scheduleWrites=0;
  await page.route(schedulePattern,async route=>{if(route.request().method()!=='PUT')return route.continue();scheduleWrites++;assert.equal((await route.fetch()).status(),200);await route.abort('failed');});
  await activity.getByLabel('Interval seconds',{exact:true}).fill('5432');await activity.getByRole('button',{name:'Save refresh schedule',exact:true}).click();await activity.getByRole('alert').filter({hasText:'The request may have committed. Related writes'}).waitFor();await page.unroute(schedulePattern);assert.equal(await page.getByRole('button',{name:'New provider',exact:true}).isDisabled(),true);await activity.getByRole('button',{name:'Reload download handling',exact:true}).click();await idle();assert.equal(scheduleWrites,1);assert.equal(await activity.getByLabel('Interval seconds',{exact:true}).inputValue(),'5432');
  // Reset is a CAS write too: a concurrent explicit winner must survive the stale reset.
  const scheduleBefore=(await get('/api/v1/download-refresh/schedules')).find(s=>s.target.provider_id===provider.id&&s.target.media_type===domain);
  assert.equal((await page.request.put(`${origin}/api/v1/download-refresh/schedules`,{data:{target:scheduleBefore.target,revision:scheduleBefore.revision,provider_revision:scheduleBefore.provider_revision,enabled:false,interval_seconds:6543}})).status(),200);
  await activity.getByRole('button',{name:'Use automatic schedule (60 seconds)',exact:true}).click();await activity.getByText('Schedule or provider changed. Your draft is retained; reload settings before saving.',{exact:true}).waitFor();assert.equal((await get('/api/v1/download-refresh/schedules')).find(s=>s.target.provider_id===provider.id&&s.target.media_type===domain).interval_seconds,6543);await activity.getByRole('button',{name:'Reload download handling',exact:true}).click();await idle();
  // A lost DELETE cannot be mistaken for an ordinary absent schedule before explicit readback.
  let deletes=0;await page.route(schedulePattern,async route=>{if(route.request().method()!=='DELETE')return route.continue();deletes++;assert.ok((await route.fetch()).ok());await route.abort('failed');});await activity.getByRole('button',{name:'Delete schedule',exact:true}).click();await activity.getByRole('button',{name:'Confirm delete schedule',exact:true}).click();await activity.getByRole('alert').filter({hasText:'The request may have committed. Related writes'}).waitFor();await page.unroute(schedulePattern);assert.equal(await activity.getByRole('button',{name:'Use automatic schedule (60 seconds)',exact:true}).isDisabled(),true);await activity.getByRole('button',{name:'Reload download handling',exact:true}).click();await idle();assert.equal(deletes,1);assert.equal((await get(path)).observation_suppressed,true);
  // A known accepted reset still requires complete related readback; a 503 cannot unlock it.
  let resetAccepted=false;await page.route('**/api/v1/download-refresh/schedules/inherit',async route=>{const result=await route.fetch();assert.ok(result.ok());resetAccepted=true;await route.fulfill({response:result});});const failingMaster=`**/api/v1/${domain}/completed-download-handling`;await page.route(failingMaster,route=>resetAccepted&&route.request().method()==='GET'?route.fulfill({status:503,contentType:'application/json',body:'{"error":{"code":"cdh_storage_error","message":"Owned readback failure"}}'}):route.continue());
  await activity.getByRole('button',{name:'Use automatic schedule (60 seconds)',exact:true}).click();await activity.getByRole('alert').filter({hasText:'The request may have committed. Related writes'}).waitFor();assert.equal(await master.getByRole('button',{name:'Save completed-download handling',exact:true}).isDisabled(),true);await page.unroute('**/api/v1/download-refresh/schedules/inherit');await page.unroute(failingMaster);await activity.getByRole('button',{name:'Reload download handling',exact:true}).click();await idle();
  // Retain the original draft through navigation and reject a concurrent winning edit.
  await master.getByLabel('Enable completed-download handling',{exact:true}).uncheck();await navigate(page, 'Library');await navigate(page, 'Providers');assert.equal(await master.getByLabel('Enable completed-download handling',{exact:true}).isChecked(),false);
  const current=await get(`/api/v1/${domain}/completed-download-handling`);assert.equal((await page.request.put(`${origin}/api/v1/${domain}/completed-download-handling`,{data:{enabled:true,revision:current.revision}})).status(),200);
  await master.getByRole('button',{name:'Save completed-download handling',exact:true}).click();await master.getByText('Domain setting changed. Your draft is retained; reload download handling before saving.',{exact:true}).waitFor();assert.equal(await master.getByLabel('Enable completed-download handling',{exact:true}).isChecked(),false);await activity.getByRole('button',{name:'Reload download handling',exact:true}).click();await idle();
  // Committed write with a lost response remains locked across workspace navigation.
  let writes=0;const pattern=`**/api/v1/${domain}/completed-download-handling`;
  await page.route(pattern,async route=>{if(route.request().method()!=='PUT')return route.continue();writes++;const result=await route.fetch();assert.equal(result.status(),200);await route.abort('failed');});
  await master.getByLabel('Enable completed-download handling',{exact:true}).uncheck();await master.getByRole('button',{name:'Save completed-download handling',exact:true}).click();await activity.getByRole('alert').filter({hasText:'The request may have committed.'}).waitFor();assert.equal(await master.getByRole('button',{name:'Save completed-download handling',exact:true}).isDisabled(),true);await page.unroute(pattern);
  // Batch operations must stay locked until the lost write is reconciled.
  assert.equal(await page.getByRole('button',{name:'Test all enabled clients',exact:true,includeHidden:true}).isDisabled(),true);
  assert.equal(await page.getByRole('button',{name:'New provider',exact:true}).isDisabled(),true);await navigate(page, 'Library');await navigate(page, 'Providers');assert.equal(await master.getByRole('button',{name:'Save completed-download handling',exact:true}).isDisabled(),true);
  const other=domain==='tv'?'movies':'tv';await page.route(`**/api/v1/${other}/completed-download-handling`,route=>route.fulfill({status:503,contentType:'application/json',body:JSON.stringify({error:{code:'cdh_storage_error',message:'Owned readback failure'}})}));await activity.getByRole('button',{name:'Reload download handling',exact:true}).click();await idle();assert.equal(await master.getByRole('button',{name:'Save completed-download handling',exact:true}).isDisabled(),true);await page.unroute(`**/api/v1/${other}/completed-download-handling`);await activity.getByRole('button',{name:'Reload download handling',exact:true}).click();await idle();assert.equal(writes,1);assert.equal(await master.getByLabel('Enable completed-download handling',{exact:true}).isChecked(),false);await saveMaster(true);
 }
 // Unknown provider creation requires explicit matching-record adoption, never another POST.
 await navigate(page, 'Providers');await page.getByRole('button',{name:'New provider',exact:true}).click();await page.getByLabel('Provider type').selectOption('qbittorrent');await page.getByLabel('Name',{exact:true}).fill('CDH uncertain creation');await page.getByLabel('Endpoint',{exact:true}).fill(remote);await page.getByLabel('TV download category').fill('uncertain-tv');
 let creations=0;await page.route('**/api/v1/providers',async route=>{if(route.request().method()!=='POST')return route.continue();creations++;assert.equal((await route.fetch()).status(),201);await route.abort('failed');});await page.getByRole('button',{name:'Save disabled',exact:true}).click();await page.getByRole('alert').filter({hasText:'Creation outcome unknown.'}).waitFor();await page.unroute('**/api/v1/providers');await page.getByRole('button',{name:'Refresh providers',exact:true}).click();
 await page.getByRole('complementary',{name:'Saved providers'}).getByRole('button',{name:/^CDH browser shared\b/}).click();await page.getByText('This saved provider does not match the pending creation. Review matching records; another creation will not be sent.',{exact:true}).waitFor();assert.equal(await page.getByRole('button',{name:'New provider',exact:true}).isDisabled(),true);await page.getByRole('button').filter({hasText:'CDH uncertain creation'}).click();await until(()=>page.getByRole('button',{name:'New provider',exact:true}).isEnabled(),Boolean,'Matching provider adoption remained locked');assert.equal(creations,1);
 const created=(await get('/api/v1/providers')).items.find(p=>p.name==='CDH uncertain creation');assert.ok(created);assert.equal(created.enabled,false);
 // Each unknown update/delete stays attached to its own provider even after list navigation.
 for(const method of ['PUT','DELETE']){
  const pattern=`**/api/v1/providers/${created.id}*`;let writes=0;
  await page.route(pattern,async route=>{if(route.request().method()!==method)return route.continue();writes++;const response=await route.fetch();assert.ok(response.ok());await route.abort('failed');});
  if(method==='PUT'){await page.getByLabel('Priority',{exact:true}).fill('7');await page.getByRole('button',{name:'Save disabled',exact:true}).click();await page.getByRole('alert').filter({hasText:'The response was lost or unreadable.'}).waitFor();}else{await page.getByRole('button',{name:'Delete provider',exact:true}).click();await page.getByRole('button',{name:'Confirm delete configuration',exact:true}).click();await page.getByRole('alert').filter({hasText:'Deletion may have completed.'}).waitFor();}
  await page.unroute(pattern);await page.getByRole('complementary',{name:'Saved providers'}).getByRole('button',{name:/^CDH browser shared\b/}).click();await page.getByText('Reload the provider with the unresolved write before selecting another provider.',{exact:true}).waitFor();assert.equal(await page.getByRole('button',{name:'New provider',exact:true}).isDisabled(),true);
  assert.equal(await master.getByRole('button',{name:'Save completed-download handling',exact:true}).isDisabled(),true);await page.getByRole('button',{name:'Reload saved provider',exact:true}).click();await until(()=>page.getByRole('button',{name:'New provider',exact:true}).isEnabled(),Boolean,'Provider outcome not reconciled');assert.equal(writes,1);
 }
 // Keyboard activation and readiness: an explicitly disabled provider cannot enable imports.
 await page.getByRole('complementary',{name:'Saved providers'}).getByRole('button',{name:/^CDH browser shared\b/}).click();await page.getByText('Saved status: Enabled.',{exact:true}).waitFor();await page.getByRole('button',{name:'Save disabled',exact:true}).focus();await page.keyboard.press('Enter');await page.getByText('Provider saved. Test it to check the saved connection.',{exact:true}).waitFor();await idle();await processing.getByLabel('Completed-download imports',{exact:true}).selectOption('on');assert.equal(await processing.getByRole('button',{name:'Save import policy',exact:true}).isDisabled(),true);await processing.getByRole('button',{name:'Check processing status',exact:true}).click();await processing.getByText('Saved policy and related settings checked. Review before another action.',{exact:true}).waitFor();
 await page.getByText('Saved status: Disabled.',{exact:true}).waitFor();await page.getByLabel('Movie scope',{exact:true}).uncheck();await page.getByRole('button',{name:'Save and enable',exact:true}).click();await page.getByText('Provider saved. Test it to check the saved connection.',{exact:true}).waitFor();await processing.getByText('No current policy is available for this provider scope. Retained drafts cannot grant import authority.',{exact:true}).waitFor();assert.equal(await processing.getByRole('button',{name:'Save import policy',exact:true}).isDisabled(),true);assert.equal(await activity.getByRole('button',{name:'Use automatic schedule (60 seconds)',exact:true}).isDisabled(),true);
 await page.setViewportSize({width:390,height:844});assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));assert.deepEqual(errors,[]);
 console.log('PASS CDH UI: TV/movie no-provider default/defined/native intent, inherited/explicit policy retaining hardlink, explicit disabled versus suppressed observation, both resets, independent observation with master off, dirty navigation/CAS and lost-write shared locks/complete readback.');
}catch(error){
 try{const diagnostic=await page.evaluate(()=>({visibleText:document.body.innerText.slice(0,16000),processingSections:document.querySelectorAll('[aria-labelledby="processing-heading"]').length,selects:[...document.querySelectorAll('select')].map(select=>({label:select.labels?.[0]?.textContent?.trim(),value:select.value,disabled:select.disabled})),alerts:[...document.querySelectorAll('[role="alert"]')].map(node=>node.textContent)}));console.error('CDH browser failure diagnostics:',JSON.stringify({pageErrors:errors,...diagnostic}));}
 catch(diagnosticError){console.error('CDH diagnostic capture failed:',String(diagnosticError));}
 throw error;
}finally{
 // Release and join owned handlers before closing the page, preserving any original failure.
 for(const held of heldReads)held.release();
 let joinTimer;const joined=await Promise.race([Promise.all(heldReads.map(held=>held.done)).then(()=>true),new Promise(resolve=>joinTimer=setTimeout(()=>resolve(false),5000))]);clearTimeout(joinTimer);if(!joined)console.error('Held provider route cleanup did not settle within 5 seconds');
 await browser.close();
}
