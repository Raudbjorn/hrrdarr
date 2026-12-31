import test from 'node:test';
import assert from 'node:assert/strict';
import {blankDraft,buildInput,describeDelivery,describeError,describeTest,describeNotificationAuthorization,describeNotificationSession,draftFromNotification,supportedTriggers,notificationGrantLabel,notificationRedirectAnswer,landsNotificationAnswer,completionNotice,TV_TRIGGERS,MOVIE_TRIGGERS} from '../src/lib/notification-draft.ts';
import {listNotifications,createNotification,updateNotification,deleteNotification,testNotificationDraft,testSavedNotification,listNotificationDeliveries,getNotificationAuthorization,startNotificationAuthorization,pollNotificationAuthorization,cancelNotificationAuthorization,disconnectNotificationAuthorization,completeNotificationAuthorization,appAddress} from '../src/lib/api.ts';
import {sessionActive,redirectAnswer,landsAuthorizationAnswer} from '../src/lib/import-list-draft.ts';
import {parseHash,hashFor,SETTINGS_SECTIONS} from '../src/lib/routes.ts';

// Server event tables (catalog::EVENTS) for the fixtures below: email and X have no rename.
const MESSAGE_TV=['grab','import','import_complete','add','file_delete','delete','health_issue','health_restored','application_update','manual_interaction'];
const MESSAGE_MOVIES=MESSAGE_TV.filter(e=>e!=='import_complete');
const FULL_TV=[...MESSAGE_TV,'rename'],FULL_MOVIES=[...MESSAGE_MOVIES,'rename'];
const field=(over)=>({name:'x',label:'X',kind:'text',required:false,secret:false,help:'',default:null,options:[],min:null,max:null,max_length:512,...over});
const gotify={implementation:'gotify',label:'Gotify',description:'',kind:'message',domains:['tv','movies'],tv_events:FULL_TV,movie_events:FULL_MOVIES,fields:[
  field({name:'server_url',label:'Server URL',kind:'url',required:true}),
  field({name:'app_token',label:'Application token',secret:true,required:true}),
  field({name:'priority',label:'Priority',kind:'number',min:0,max:10,default:5}),
]};
const pushsafer={implementation:'pushsafer',label:'Pushsafer',description:'',kind:'message',domains:['movies'],tv_events:[],movie_events:FULL_MOVIES,fields:[field({name:'private_key',label:'Key',secret:true,required:true})]};
async function withFetch(stub,run){const original=globalThis.fetch;globalThis.fetch=stub;try{await run();}finally{globalThis.fetch=original;}}
const json=(value,status=200)=>new Response(JSON.stringify(value),{status});

test('trigger tables are domain specific',()=>{
  const tv=TV_TRIGGERS.map(t=>t.key),movie=MOVIE_TRIGGERS.map(t=>t.key);
  assert.ok(tv.includes('on_series_add')&&!tv.includes('on_movie_added'));
  assert.ok(movie.includes('on_movie_added')&&!movie.includes('on_series_add'));
  assert.ok(tv.includes('on_import_complete')&&!movie.includes('on_import_complete'));
});

test('rename triggers are labelled without a missing-executor caveat',()=>{
  // The rename command executor now settles rename_commands, which emits rename events.
  for(const table of [TV_TRIGGERS,MOVIE_TRIGGERS]){
    assert.equal(table.find(t=>t.key==='on_rename')?.label,'On rename');
  }
});

test('blank drafts start in a supported domain with defaults',()=>{
  const d=blankDraft(gotify);
  assert.equal(d.tv.on,true);assert.equal(d.movies.on,false);assert.equal(d.settings.priority,5);
  const m=blankDraft(pushsafer);assert.equal(m.tv.on,false);assert.equal(m.movies.on,true);
});

test('custom headers preserve lines without allowing controls in other secrets',()=>{
  const impl={...gotify,implementation:'ntfy',fields:[field({name:'headers',secret:true}),field({name:'access_token',secret:true})]};
  const d=blankDraft(impl);
  d.secrets.headers='X-Tenant: test\nX-Key: secret';
  assert.deepEqual(buildInput(d,impl).data.secrets,{headers:d.secrets.headers});
  d.secrets.access_token='token\nextra';
  assert.equal(buildInput(d,impl).ok,false);
  d.secrets={headers:'X-Key: secret\rInjected: no'};
  assert.equal(buildInput(d,impl).ok,false);
});

test('buildInput validates like the server and keeps secrets write-only',()=>{
  const d=blankDraft(gotify);
  assert.equal(buildInput(d,gotify).ok,false,'required url and secret');
  d.settings.server_url='http://gotify.local';
  assert.match(buildInput(d,gotify).error,/Application token is required/);
  d.secrets.app_token='tok';
  const ok=buildInput(d,gotify);
  assert.equal(ok.ok,true);
  assert.deepEqual(ok.data.secrets,{app_token:'tok'});
  assert.equal(ok.data.settings.app_token,undefined);
  assert.equal(ok.data.movies,undefined);assert.deepEqual(ok.data.tv.tag_ids,[]);
  // edit: blank keeps, stored satisfies required, clearing a required secret fails
  const e=blankDraft(gotify);e.settings.server_url='https://g.example';e.revision=3;
  const kept=buildInput(e,gotify,['app_token']);assert.equal(kept.ok,true);assert.deepEqual(kept.data.secrets,{});assert.equal(kept.data.revision,3);
  e.cleared=['app_token'];assert.equal(buildInput(e,gotify,['app_token']).ok,false);
  for(const bad of [{priority:11},{priority:1.5},{server_url:'ftp://x'},{server_url:' http://x'}]){
    const c=blankDraft(gotify);c.secrets.app_token='t';c.settings={server_url:'http://g',...bad};
    assert.equal(buildInput(c,gotify).ok,false,JSON.stringify(bad));
  }
  const noscope=blankDraft(gotify);noscope.tv.on=false;noscope.settings.server_url='http://g';noscope.secrets.app_token='t';
  assert.match(buildInput(noscope,gotify).error,/at least one/);
  const upgrade=blankDraft(gotify);upgrade.settings.server_url='http://g';upgrade.secrets.app_token='t';upgrade.tv.triggers.on_upgrade=true;
  assert.match(buildInput(upgrade,gotify).error,/requires its base trigger/);
  upgrade.tv.triggers.on_import=true;assert.equal(buildInput(upgrade,gotify).ok,true);
  const wrong=blankDraft(pushsafer);wrong.tv.on=true;wrong.secrets.private_key='k';
  assert.match(buildInput(wrong,pushsafer).error,/does not support the tv domain/);
  const tags=blankDraft(gotify);tags.settings.server_url='http://g';tags.secrets.app_token='t';tags.tv.tagIds=[1,1];
  assert.match(buildInput(tags,gotify).error,/distinct/);
});

test('a cleared optional number is omitted, not sent as zero',()=>{
  const d=blankDraft(gotify);d.settings.server_url='http://gotify.local';d.secrets.app_token='tok';
  // Svelte's bind:value yields null for an emptied type=number input.
  d.settings.priority=null;
  const ok=buildInput(d,gotify);
  assert.equal(ok.ok,true);
  assert.equal('priority' in ok.data.settings,false);
  const topic=field({name:'topic_id',label:'Topic',kind:'number',min:1,max:100});
  const telegram={...gotify,fields:[topic]};
  const t=blankDraft(telegram);t.settings.topic_id=null;
  assert.equal(buildInput(t,telegram).ok,true,'min 1 must not reject a cleared field');
  t.settings.topic_id=0;
  assert.match(buildInput(t,telegram).error,/whole number from 1/);
});

test('only the triggers an implementation delivers are offered or sent',()=>{
  const x={implementation:'twitter',label:'X',description:'',kind:'message',domains:['tv','movies'],tv_events:MESSAGE_TV,movie_events:MESSAGE_MOVIES,fields:[
    field({name:'recipient_id',label:'Recipient ID'}),field({name:'access_token',label:'Access token',secret:true,required:true}),
  ]};
  const tv=supportedTriggers(TV_TRIGGERS,x.tv_events).map(t=>t.key);
  assert.ok(!tv.includes('on_rename')&&tv.includes('on_import_complete')&&tv.includes('on_upgrade'));
  assert.ok(supportedTriggers(TV_TRIGGERS,gotify.tv_events).some(t=>t.key==='on_rename'));
  const plexMovies=supportedTriggers(MOVIE_TRIGGERS,['import','rename','file_delete','delete']).map(t=>t.key);
  assert.deepEqual(plexMovies,['on_import','on_upgrade','on_rename','on_movie_delete','on_movie_file_delete','on_movie_file_delete_for_upgrade']);
  for(const def of [...TV_TRIGGERS,...MOVIE_TRIGGERS])assert.ok(!/no updater/.test(def.label),def.label);
  const d=blankDraft(x);d.name='X';d.settings.recipient_id='42';d.secrets.access_token='t';
  d.tv.on=true;d.tv.triggers.on_rename=true;
  assert.match(buildInput(d,x).error,/TV: X does not deliver "On rename"/);
  d.tv.triggers.on_rename=false;d.tv.triggers.on_grab=true;
  assert.equal(buildInput(d,x).ok,true);
});

test('secret URL fields are checked as URLs before save',()=>{
  const discord={implementation:'discord',label:'Discord',description:'',kind:'message',domains:['tv','movies'],tv_events:FULL_TV,movie_events:FULL_MOVIES,fields:[
    field({name:'webhook_url',label:'Webhook URL',kind:'url',secret:true,required:true,max_length:2048}),
  ]};
  const d=blankDraft(discord);d.secrets.webhook_url='not a url';
  assert.match(buildInput(d,discord).error,/Webhook URL must be an http\(s\) URL/);
  d.secrets.webhook_url='https://discord.com/api/webhooks/1/x';
  const ok=buildInput(d,discord);
  assert.equal(ok.ok,true);
  assert.deepEqual(ok.data.secrets,{webhook_url:'https://discord.com/api/webhooks/1/x'});
});

test('drafts from saved notifications never receive secret values',()=>{
  const n={id:'11111111-1111-4111-8111-111111111111',name:'Phone',implementation:'gotify',enabled:true,revision:2,settings:{server_url:'http://g',priority:5},secrets_configured:['app_token'],tv:{triggers:{on_grab:true},tag_ids:[4]},movies:null,created_at:1,updated_at:1};
  const d=draftFromNotification(n,gotify);
  assert.deepEqual(d.secrets,{});assert.equal(d.tv.triggers.on_grab,true);assert.equal(d.tv.triggers.on_import,false);assert.deepEqual(d.tv.tagIds,[4]);assert.equal(d.movies.on,false);
});

test('test outcomes are summarised without remote content',()=>{
  assert.equal(describeTest({id:null,name:'x',results:[{media_type:'tv',status:'delivered',error:null},{media_type:'movies',status:'failed',error:'authentication'}]}),'TV: delivered; Movies: failed (authentication)');
  assert.equal(describeTest({id:null,name:'x',results:[{media_type:'tv',status:'failed',error:'script_not_allowed'}]}),'TV: failed (script_not_allowed: the script path is not listed in the server setting HRRDARR_ALLOWED_SCRIPT_PATHS)');
  assert.equal(describeError('script_failed'),'script_failed');
  assert.equal(describeError('constructor'),'constructor','unknown codes, including prototype names, pass through');
});

test('delivery journal lines show held script deliveries with the allowlist hint',()=>{
  const d={id:1,event_sequence:1,notification_id:'n',event_kind:'add',media_type:'tv',state:'pending',attempts:0,next_attempt_at:0,last_error:'script_not_allowed',created_at:0,completed_at:null};
  assert.equal(describeDelivery(d),'add (tv): held, 0 attempts, script_not_allowed: the script path is not listed in the server setting HRRDARR_ALLOWED_SCRIPT_PATHS');
  // Same wording as before for every other state, which the browser suite matches.
  assert.equal(describeDelivery({...d,state:'delivered',attempts:1,last_error:null}),'add (tv): delivered, 1 attempt');
  assert.equal(describeDelivery({...d,state:'pending',attempts:2,last_error:'server_error',media_type:null}),'add: pending, 2 attempts, server_error');
  assert.equal(describeDelivery({...d,state:'failed',attempts:1,last_error:'script_not_allowed'}),'add (tv): failed, 1 attempt, script_not_allowed: the script path is not listed in the server setting HRRDARR_ALLOWED_SCRIPT_PATHS');
});

test('client stubs use the documented routes and validate ids',async()=>{
  const id='11111111-1111-4111-8111-111111111111',calls=[];
  await withFetch(async(url,init)=>{calls.push([String(url),init?.method??'GET']);return init?.method==='DELETE'?new Response(null,{status:204}):json({items:[]});},async()=>{
    await listNotifications();await createNotification({name:'a'});await updateNotification(id,{name:'a'});await deleteNotification(id);
    await testNotificationDraft({draft:{name:'a'}});await testSavedNotification(id);await listNotificationDeliveries(5);
  });
  assert.deepEqual(calls,[
    ['/api/v1/notifications','GET'],['/api/v1/notifications','POST'],[`/api/v1/notifications/${id}`,'PUT'],[`/api/v1/notifications/${id}`,'DELETE'],
    ['/api/v1/notifications/test','POST'],[`/api/v1/notifications/${id}/test`,'POST'],['/api/v1/notifications/deliveries?limit=5','GET']]);
  assert.equal((await updateNotification('nope',{})).ok,false);
  assert.equal((await deleteNotification('../x')).ok,false);
  assert.equal((await listNotificationDeliveries(0)).ok,false);
});

test('the connect route is listed under settings',()=>{
  assert.deepEqual(parseHash(hashFor('notifications')),{kind:'view',view:'notifications'});
  assert.ok(SETTINGS_SECTIONS.some(s=>s.view==='notifications'));
});

test('trakt authorization routes and status wording never show tokens',async()=>{
  const id='11111111-1111-4111-8111-111111111111',calls=[];
  await withFetch(async(url,init)=>{calls.push([String(url),init?.method??'GET']);return json({});},async()=>{
    await getNotificationAuthorization(id);await startNotificationAuthorization(id);await pollNotificationAuthorization(id);
    await cancelNotificationAuthorization(id);await disconnectNotificationAuthorization(id);
  });
  const base=`/api/v1/notifications/${id}/authorization`;
  assert.deepEqual(calls,[[base,'GET'],[base,'POST'],[`${base}/poll`,'POST'],[`${base}/session`,'DELETE'],[base,'DELETE']]);
  assert.equal((await startNotificationAuthorization('../x')).ok,false);
  const status={notification_id:id,method:'device',state:'none',reason:null,connected_at:null,refreshed_at:null,expires_at:null,refresh_after:null,session:null,server_time:100};
  assert.match(describeNotificationAuthorization(status),/static token/);
  assert.match(describeNotificationAuthorization({...status,state:'reconnect_required',reason:'refresh_ambiguous'}),/may already be spent.*Deliveries fail/);
  const session={status:'pending',user_code:'UC01-XY',verification_url:'https://trakt.tv/activate',interval_seconds:5,expires_at:700,next_poll_at:105,error_code:null,created_at:100};
  const pending={...status,session};
  assert.ok(sessionActive(pending));
  assert.equal(describeNotificationSession(pending),'Enter code UC01-XY at https://trakt.tv/activate. Waiting for approval.');
  assert.ok(!sessionActive({...pending,server_time:700}));
  assert.match(describeNotificationSession({...pending,session:{...session,status:'failed',error_code:'client_rejected'}}),/save the notification/);
  // A pending device session keeps polling after a transient failure.
  assert.match(describeNotificationSession({...pending,session:{...session,error_code:'transport'}}),/Trakt could not be reached; checking continues/);
  assert.equal(describeNotificationSession({...status,state:'connected',session:{...session,status:'approved'}}),'Authorization approved. The notification is connected.');
  assert.equal(describeError('reconnect_required'),'reconnect_required: the account connection must be renewed; open Authorization and reconnect');
});

test('x redirect answers are relayed once to the notifications and never mistaken for a list answer',async()=>{
  const id='22222222-2222-4222-8222-222222222222';
  const state=id.replaceAll('-','')+'ab'.repeat(32),listState='cd'.repeat(32);
  assert.equal(state.length,96);
  assert.deepEqual(notificationRedirectAnswer(`https://hrrdarr.example/?state=${state}&code=c1`),{state,code:'c1'});
  assert.deepEqual(notificationRedirectAnswer(`?code=c1&state=${state}`),{state,code:'c1'});
  for(const bad of [`?state=${listState}&code=c1`,`?state=${state}`,`?state=${state}&code=a%20b`,'','?error=access_denied']){
    assert.equal(notificationRedirectAnswer(bad),null,bad);
  }
  // Each view claims only its own answers.
  assert.ok(landsNotificationAnswer(`?state=${state}&code=c1`,''));
  assert.ok(!landsNotificationAnswer(`?state=${state}&code=c1`,'#/notifications'));
  assert.ok(!landsAuthorizationAnswer(`?state=${state}&code=c1`,'')&&redirectAnswer(`?state=${state}&code=c1`)===null);
  assert.ok(!landsNotificationAnswer(`?state=${listState}&code=c1`,''));
  const calls=[];
  await withFetch(async(url,init)=>{calls.push([String(url),init?.method??'GET',init?.body]);return json({});},async()=>{
    await completeNotificationAuthorization(state,'c1');
  });
  assert.deepEqual(calls,[['/api/v1/notifications/authorization/complete','POST',JSON.stringify({state,code:'c1'})]]);

  assert.equal(notificationGrantLabel('twitter'),'X');
  assert.equal(notificationGrantLabel('trakt'),'Trakt');
  assert.equal(notificationGrantLabel('plex'),'Plex.tv');
  const status={notification_id:id,method:'redirect',state:'none',reason:null,connected_at:null,refreshed_at:null,expires_at:null,refresh_after:null,session:null,server_time:100};
  const session={status:'pending',user_code:'browser',verification_url:'https://x.com/i/oauth2/authorize?state=s',interval_seconds:2,expires_at:700,next_poll_at:102,error_code:null,created_at:100};
  assert.equal(describeNotificationSession({...status,session},'X'),'Approve access on X; it then sends you back here to complete the authorization.');
  assert.equal(describeNotificationSession({...status,method:'device',session},'Plex.tv'),'Waiting for approval on Plex.tv.');
  assert.match(describeNotificationSession({...status,session:{...session,status:'failed',error_code:'code_rejected'}},'X'),/X refused the authorization code.*30 seconds/);
  assert.match(describeNotificationSession({...status,session:{...session,status:'expired'}},'X'),/authorization expired/);
  // A failed exchange ends the session: no check follows, so the user is told to start again.
  for(const code of ['server_error','timeout','transport','rejected']){
    const text=describeNotificationSession({...status,session:{...session,status:'failed',error_code:code}},'X');
    assert.match(text,/^X .*Start again\.$/,code);
    assert.doesNotMatch(text,/checking continues/,code);
  }
  assert.match(describeNotificationAuthorization({...status,state:'reconnect_required',reason:'refresh_rejected'},'X'),/^Reconnect required: X refused/);
  assert.match(describeNotificationAuthorization({...status,state:'connected',refresh_after:200},'X'),/^Connected with X\./);
});

test('the suggested callback URL is this app under its URL base',()=>{
  const saved={document:globalThis.document,location:globalThis.location};
  try{
    globalThis.location={origin:'https://hrrdarr.example'};
    globalThis.document={querySelector:()=>null};
    assert.equal(appAddress(),'https://hrrdarr.example/');
    globalThis.document={querySelector:sel=>sel==='meta[name="hrrdarr-base"]'?{content:'/media'}:null};
    assert.equal(appAddress(),'https://hrrdarr.example/media/');
  }finally{
    for(const [k,v] of Object.entries(saved)){if(v===undefined)delete globalThis[k];else globalThis[k]=v;}
  }
});

test('an approved X answer is reported from the status read after it',()=>{
  const id='22222222-2222-4222-8222-222222222222';
  const base={notification_id:id,method:'redirect',reason:null,connected_at:100,refreshed_at:null,expires_at:7300,refresh_after:3700,server_time:100};
  const session={status:'approved',user_code:'browser',verification_url:'https://x.com/i/oauth2/authorize',interval_seconds:2,expires_at:700,next_poll_at:102,error_code:null,created_at:100};
  const approved={...base,state:'connected',session};
  assert.match(completionNotice(approved,{...approved,session:null}),/^Connected with X\./);
  // A save while the answer was on its way ended the connection: the answer's success is not repeated.
  for(const later of [{...base,state:'none',connected_at:null,session:null},{...base,state:'reconnect_required',reason:'refresh_rejected',session:null}]){
    const text=completionNotice(approved,later);
    assert.match(text,/connection ended\. Connect again\.$/,later.state);
    assert.doesNotMatch(text,/^Connected/,later.state);
  }
  assert.match(completionNotice(approved,null),/could not be read again/);
  // A refused answer is reported as such whatever the later status (an older connection may remain).
  const refused={...base,state:'connected',session:{...session,status:'failed',error_code:'code_rejected'}};
  assert.match(completionNotice(refused,approved),/^X authorization not completed: X refused the authorization code/);
});
