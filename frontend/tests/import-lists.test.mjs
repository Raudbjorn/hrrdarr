import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {blankDraft,draftFromList,buildInput,buildExclusion,describeTest,describeRun,describeError,describeTaskFailure,describeSearch,monitorOptions,domainFields,withDomain,supportedDomains,listStatus,formatTime,pollDelay,isRunActive,isRunResumable,ERROR_MESSAGES,validHttpUrl,pageCount,minimumInterval,fieldApplies,fieldOptions} from '../src/lib/import-list-draft.ts';
import {listImportLists,getImportListSchema,createImportList,updateImportList,deleteImportList,testImportListDraft,testSavedImportList,syncImportList,syncAllImportLists,resumeImportListRun,listImportListRuns,listImportListItems,listImportListExclusions,addImportListExclusion,deleteImportListExclusion,bulkDeleteImportListExclusions} from '../src/lib/api.ts';
import {parseHash,hashFor,SETTINGS_SECTIONS,UNAVAILABLE_SECTIONS} from '../src/lib/routes.ts';
import { showTimesIn } from '../src/lib/instant.ts';
// Fixed zone and preferences: these labels follow the saved display settings now.
process.env.TZ = 'UTC';
showTimesIn({locale:'en-GB',time_zone:'UTC',date_style:'medium',time_style:'twenty_four'});

const field=(over)=>({name:'x',label:'X',kind:'text',required:false,secret:false,help:'',default:null,options:[],discontinued_options:[],min:null,max:null,max_length:512,...over});
const custom={implementation:'custom',label:'Custom list',description:'',domains:['tv','movies'],default_interval_minutes:360,min_interval_minutes:5,fields:[
  field({name:'url',label:'List URL',kind:'url',required:true}),
  field({name:'bearer_token',label:'Bearer token',secret:true}),
]};
const trakt={implementation:'trakt',label:'Trakt',description:'',domains:['tv'],default_interval_minutes:720,min_interval_minutes:60,fields:[
  field({name:'access_token',label:'Access token',secret:true,required:true}),
  field({name:'limit',label:'Limit',kind:'number',min:1,max:100,default:20}),
  field({name:'kind',label:'Kind',kind:'select',options:['watchlist','popular'],default:'watchlist'}),
  field({name:'flag',label:'Flag',kind:'boolean',default:false}),
]};
const ID='11111111-1111-4111-8111-111111111111';
async function withFetch(stub,run){const original=globalThis.fetch;globalThis.fetch=stub;try{await run();}finally{globalThis.fetch=original;}}
const json=(value,status=200)=>new Response(JSON.stringify(value),{status});
function valid(media='tv'){const d=blankDraft(custom,media);d.settings.url='http://feeds.example/list';d.qualityProfileId='3';d.rootFolderId='4';return d;}

test('blank drafts use implementation defaults and the chosen domain',()=>{
  const d=blankDraft(trakt);
  assert.equal(d.media,'tv');assert.equal(d.intervalMinutes,720);assert.equal(d.settings.limit,20);assert.equal(d.settings.kind,'watchlist');
  assert.equal(d.enableAutomaticAdd,true);assert.equal(d.searchOnAdd,false);assert.deepEqual(d.secrets,{});
  assert.equal(blankDraft(custom,'movies').media,'movies');
  assert.deepEqual(supportedDomains(trakt),['tv']);
});

test('monitor options and visible controls are domain scoped',()=>{
  assert.deepEqual(monitorOptions('tv').map(o=>o.value),['all','none','first_season','last_season','future','recent','missing','existing','pilot','monitor_specials','unmonitor_specials']);
  assert.deepEqual(monitorOptions('movies').map(o=>o.value),['all','none','movie_and_collection']);
  assert.deepEqual(domainFields('tv'),{seriesType:true,seasonFolder:true,minimumAvailability:false});
  assert.deepEqual(domainFields('movies'),{seriesType:false,seasonFolder:false,minimumAvailability:true});
  const tv=valid();tv.monitor='pilot';tv.monitorNewItems='none';tv.tagIds=[1];
  assert.equal(buildInput(tv,custom).data.monitor_new_items,'none');
  const m=withDomain(tv,'movies');
  assert.equal(m.monitor,'all');assert.deepEqual(m.tagIds,[]);assert.equal(m.qualityProfileId,'');assert.equal(m.rootFolderId,'');
  assert.equal(withDomain(tv,'tv'),tv);
  const movie=valid('movies');movie.monitor='movie_and_collection';
  assert.equal(buildInput(movie,custom).data.monitor,'movie_and_collection');
  assert.equal(withDomain(movie,'tv').monitor,'all');
});

test('buildInput emits domain-specific fields only',()=>{
  const tv=buildInput(valid('tv'),custom);
  assert.equal(tv.ok,true,tv.error);
  assert.equal(tv.data.series_type,'standard');assert.equal(tv.data.season_folder,true);assert.equal('minimum_availability' in tv.data,false);
  assert.equal(tv.data.media_type,'tv');assert.equal(tv.data.quality_profile_id,3);assert.equal(tv.data.root_folder_id,4);assert.equal(tv.data.interval_minutes,360);
  const mv=buildInput(valid('movies'),custom);
  assert.equal(mv.ok,true);
  assert.equal(mv.data.minimum_availability,'released');assert.equal('series_type' in mv.data,false);assert.equal('season_folder' in mv.data,false);
  const bad=valid('movies');bad.monitor='first_season';
  assert.match(buildInput(bad,custom).error,/Movie lists monitor/);
});

test('buildInput mirrors server validation',()=>{
  const cases=[
    [d=>{d.name='';},/Name requires/],[d=>{d.name=' x';},/Name requires/],[d=>{d.name='a'.repeat(129);},/Name requires/],[d=>{d.name='a\nb';},/Name requires/],
    [d=>{d.intervalMinutes=4;},/Interval must/],[d=>{d.intervalMinutes=43201;},/Interval must/],[d=>{d.intervalMinutes=5.5;},/Interval must/],[d=>{d.intervalMinutes='';},/Interval must/],
    [d=>{d.qualityProfileId='';},/Automatic add requires/],[d=>{d.rootFolderId='';},/Automatic add requires/],[d=>{d.rootFolderId='-1';},/must be positive/],
    [d=>{d.tagIds=[1,1];},/distinct/],[d=>{d.tagIds=[0];},/distinct/],
    [d=>{d.settings.url='';},/List URL is required/],[d=>{d.settings.url='ftp://x';},/http\(s\) URL/],[d=>{d.settings.url='http://u:p@host/x';},/without credentials/],[d=>{d.settings.url='http://h/x#frag';},/fragment/],[d=>{d.settings.url=' http://h/x';},/surrounding whitespace/],
    [d=>{d.secrets.bearer_token=' tok';},/surrounding whitespace/],
  ];
  for(const [mutate,pattern] of cases){const d=valid();mutate(d);const r=buildInput(d,custom);assert.equal(r.ok,false,String(pattern));assert.match(r.error,pattern);}
  // record-only lists need no profile or root; disabled lists neither
  const record=valid();record.enableAutomaticAdd=false;record.qualityProfileId='';record.rootFolderId='';assert.equal(buildInput(record,custom).ok,true);
  const off=valid();off.enabled=false;off.qualityProfileId='';assert.equal(buildInput(off,custom).ok,true);
  assert.equal(validHttpUrl('https://a.example:8080/x?y=1'),true);
  const unsupported=valid('movies');assert.match(buildInput(unsupported,trakt).error,/does not support the Movies domain/);
});

test('number select and boolean settings are validated and typed',()=>{
  const d=blankDraft(trakt);d.secrets.access_token='t';d.qualityProfileId='1';d.rootFolderId='1';
  let r=buildInput(d,trakt);assert.equal(r.ok,true,r.error);assert.deepEqual(r.data.settings,{limit:20,kind:'watchlist',flag:false});
  d.settings.limit='50';r=buildInput(d,trakt);assert.equal(r.data.settings.limit,50);
  for(const limit of [0,101,1.5]){d.settings.limit=limit;assert.match(buildInput(d,trakt).error,/whole number/);}
  d.settings.limit=20;d.settings.kind='nope';assert.match(buildInput(d,trakt).error,/must be one of/);
  d.settings.kind='popular';d.settings.flag=true;assert.equal(buildInput(d,trakt).data.settings.flag,true);
  d.interval_minutes=undefined;d.intervalMinutes=59;assert.match(buildInput(d,trakt).error,/from 60/);
});

test('secrets are write-only: blank keeps, typed replaces, clear nulls, none are echoed',()=>{
  const d=valid();
  let r=buildInput(d,custom);assert.deepEqual(r.data.secrets,{});assert.equal('bearer_token' in r.data.settings,false);
  d.secrets.bearer_token='tok-123';r=buildInput(d,custom);assert.deepEqual(r.data.secrets,{bearer_token:'tok-123'});assert.equal(JSON.stringify(r.data.settings).includes('tok-123'),false);
  d.secrets={};d.cleared=['bearer_token'];r=buildInput(d,custom,['bearer_token']);assert.deepEqual(r.data.secrets,{bearer_token:null});
  // typed value wins over clear
  d.secrets.bearer_token='new';r=buildInput(d,custom,['bearer_token']);assert.deepEqual(r.data.secrets,{bearer_token:'new'});
  // required secret: stored satisfies a blank edit, clearing does not, create needs a value
  const t=blankDraft(trakt);t.qualityProfileId='1';t.rootFolderId='1';
  assert.match(buildInput(t,trakt).error,/Access token is required/);
  assert.equal(buildInput(t,trakt,['access_token']).ok,true);
  assert.deepEqual(buildInput(t,trakt,['access_token']).data.secrets,{});
  t.cleared=['access_token'];assert.match(buildInput(t,trakt,['access_token']).error,/Access token is required/);
});

test('drafts from saved lists never receive secret values',()=>{
  const list={id:ID,name:'My list',implementation:'custom',media_type:'movies',enabled:true,enable_automatic_add:false,search_on_add:true,monitor:'none',quality_profile_id:7,root_folder_id:null,minimum_availability:'in_cinemas',series_type:null,season_folder:null,interval_minutes:60,tag_ids:[4],revision:5,settings:{url:'http://h/x'},secrets_configured:['bearer_token'],last_sync_at:null,last_success_at:null,last_error:null,created_at:1,updated_at:1};
  const d=draftFromList(list,custom);
  assert.deepEqual(d.secrets,{});assert.deepEqual(d.cleared,[]);
  assert.equal(d.media,'movies');assert.equal(d.revision,5);assert.equal(d.qualityProfileId,'7');assert.equal(d.rootFolderId,'');
  assert.equal(d.minimumAvailability,'in_cinemas');assert.equal(d.enableAutomaticAdd,false);assert.deepEqual(d.tagIds,[4]);
  assert.equal(JSON.stringify(d).includes('bearer'),false);
  const r=buildInput(d,custom,list.secrets_configured);
  assert.equal(r.ok,true,r.error);assert.equal(r.data.revision,5);assert.deepEqual(r.data.secrets,{});
});

test('error classes have plain-language messages and unknown classes stay generic',()=>{
  for(const code of ['authentication','rate_limited','timeout','transport','server_error','rejected','redirect','host_denied','invalid_response','resource_limit','invalid_settings','unsupported','not_configured','credentials_locked'])
    assert.ok(ERROR_MESSAGES[code]&&!ERROR_MESSAGES[code].includes('_'),code);
  assert.match(describeError('invalid_response'),/not a valid list/);
  assert.match(describeError('metadata_unavailable'),/details.*retry/i);
  assert.match(describeError('library_conflict'),/conflict.*library/i);
  assert.match(describeError('storage_unavailable'),/storage.*retry/i);
  assert.match(describeError('source_series_missing'),/series.*source/i);
  assert.match(describeError('add_rejected'),/rejected/i);
  assert.match(describeError('something_new'),/unrecognised/);
  assert.equal(describeError(null),'');
});

test('test and run outcomes are summarised without remote content',()=>{
  assert.match(describeTest({ok:true,item_count:2,error:null}),/2 items found/);
  assert.match(describeTest({ok:true,item_count:1,error:null}),/1 item found/);
  assert.match(describeTest({ok:false,item_count:null,error:'authentication'}),/Test failed: .*credentials/);
  const run={id:ID,list_id:ID,media_type:'tv',origin:'manual',status:'succeeded',fetched:true,attempts:1,items_fetched:2,added:2,existing:0,excluded:0,unresolved:0,failed:0,pending:0,error_code:null,created_at:1,started_at:1,completed_at:2};
  assert.match(describeRun(run),/Succeeded: fetched 2, added 2/);
  // A retained unresolved item is fetched again without a new outcome. Pending belongs to the live list.
  const partial={...run,items_fetched:3,added:0,failed:2,pending:0};
  assert.equal(describeRun(partial),'Completed with 2 failures: fetched 3, added 0, already in library 0, excluded 0, unresolved 0, failed 2, pending 0, unchanged 1.');
  // Record-only runs finish without processing new items. Older snapshots have no stored pending count.
  const recorded={...run,added:0,pending:2};
  assert.equal(describeRun({...recorded,existing:2,pending:0},true,true),'Record only: 2 found · 2 already in library · 0 would be added.');
  assert.match(describeRun({...recorded,excluded:1,pending:1},true,true),/1 excluded · 1 would be added/);
  assert.match(describeRun(recorded,false,true),/pending or unchanged/);
  assert.match(describeRun(recorded),/pending 2\.$/);
  assert.match(describeRun({...recorded,pending:1}),/pending 1, unchanged 1\.$/);
  assert.match(describeRun({...partial,pending:4},false),/pending or unchanged 1\.$/);
  assert.match(describeRun({...partial,failed:1}),/^Completed with 1 failure:/);
  assert.match(describeRun({...run,status:'queued'}),/Queued/);assert.match(describeRun({...run,status:'running',pending:1}),/Running.*pending 1/);
  assert.match(describeRun({...run,status:'failed',error_code:'invalid_response'}),/Failed: .*not a valid list/);
  assert.equal(isRunActive({status:'queued'}),true);assert.equal(isRunActive({status:'running'}),true);assert.equal(isRunActive({status:'failed'}),false);assert.equal(isRunActive(undefined),false);
});

test('a run stopped after repeated interruptions is explained and offers resume',()=>{
  const run={id:ID,list_id:ID,media_type:'tv',origin:'manual',status:'failed',fetched:true,attempts:0,items_fetched:3,added:1,existing:0,excluded:0,unresolved:0,failed:0,pending:2,error_code:'interrupted',created_at:1,started_at:1,completed_at:2,interruptions:3};
  assert.ok(ERROR_MESSAGES.interrupted&&!ERROR_MESSAGES.interrupted.includes('_'));
  assert.match(describeRun(run),/Failed: The sync stopped repeatedly.*paused.*Resume.*pending 2/);
  assert.match(listStatus({last_sync_at:1700000000,last_error:'interrupted',last_success_at:null}),/stopped repeatedly/);
  assert.equal(isRunResumable(run),true);
  assert.equal(isRunResumable({...run,error_code:'timeout'}),false);
  assert.equal(isRunResumable({...run,status:'queued',error_code:null}),false);
  assert.equal(isRunResumable(undefined),false);
});

test('list status, time formatting and polling back-off are bounded',()=>{
  assert.equal(listStatus({last_sync_at:null,last_error:null,last_success_at:null}),'Not synced yet');
  assert.match(listStatus({last_sync_at:1700000000,last_error:'timeout',last_success_at:null}),/failed: .*too long/);
  assert.match(listStatus({last_sync_at:1700000000,last_error:null,last_success_at:1700000000}),/14 Nov 2023, 22:13:20 succeeded/);
  assert.equal(formatTime(0),'never');assert.equal(formatTime(null),'never');
  assert.equal(pollDelay(0),1000);assert.ok(pollDelay(10)>1000);assert.equal(pollDelay(100000),5000);
  assert.equal(pageCount(0,25),1);assert.equal(pageCount(26,25),2);
});

test('exclusion form validation mirrors the server',()=>{
  const ok=buildExclusion('movies','202','Search movie 202','2021');
  assert.deepEqual(ok,{ok:true,data:{media_type:'movies',external_id:202,title:'Search movie 202',year:2021}});
  assert.equal('year' in buildExclusion('tv','5','X','').data,false);
  for(const [id,title,year] of [['0','X',''],['abc','X',''],['1.5','X',''],['9007199254740993','X',''],['1','',''],['1',' X',''],['1','a\tb',''],['1','X','0'],['1','X','10000'],['1','X','20x']])
    assert.equal(buildExclusion('tv',id,title,year).ok,false,`${id}/${title}/${year}`);
});

test('client stubs use the documented routes and methods',async()=>{
  const calls=[];
  await withFetch(async(url,init)=>{calls.push([String(url),init?.method??'GET',init?.body?JSON.parse(init.body):undefined]);return init?.method==='DELETE'?new Response(null,{status:204}):json({items:[],runs:[],skipped:0});},async()=>{
    await listImportLists();await getImportListSchema();await createImportList({name:'a'});await updateImportList(ID,{name:'a'});await deleteImportList(ID);
    await testImportListDraft({draft:{name:'a'},existing_id:ID});await testSavedImportList(ID);await syncImportList(ID);await syncAllImportLists();
    await listImportListRuns(ID,3);await listImportListItems(ID,{state:'added',limit:10,offset:20});await listImportListItems(ID);
    await listImportListExclusions({media_type:'movies',limit:5,offset:10});await listImportListExclusions();
    await addImportListExclusion({media_type:'tv',external_id:5,title:'X'});await deleteImportListExclusion(9);await bulkDeleteImportListExclusions([1,2]);
    await resumeImportListRun(ID,ID);
  });
  assert.deepEqual(calls.map(c=>c.slice(0,2)),[
    ['/api/v1/importlist','GET'],['/api/v1/importlist/schema','GET'],['/api/v1/importlist','POST'],[`/api/v1/importlist/${ID}`,'PUT'],[`/api/v1/importlist/${ID}`,'DELETE'],
    ['/api/v1/importlist/test','POST'],[`/api/v1/importlist/${ID}/test`,'POST'],[`/api/v1/importlist/${ID}/sync`,'POST'],['/api/v1/importlist/sync','POST'],
    [`/api/v1/importlist/${ID}/runs?limit=3`,'GET'],[`/api/v1/importlist/${ID}/items?state=added&limit=10&offset=20`,'GET'],[`/api/v1/importlist/${ID}/items?limit=50&offset=0`,'GET'],
    ['/api/v1/importlist/exclusions?media_type=movies&limit=5&offset=10','GET'],['/api/v1/importlist/exclusions?limit=50&offset=0','GET'],
    ['/api/v1/importlist/exclusions','POST'],['/api/v1/importlist/exclusions/9','DELETE'],['/api/v1/importlist/exclusions/bulk','DELETE'],
    [`/api/v1/importlist/${ID}/runs/${ID}/resume`,'POST']]);
  assert.deepEqual(calls[5][2],{draft:{name:'a'},existing_id:ID});
  assert.deepEqual(calls[16][2],{ids:[1,2]});
});

test('client stubs reject malformed ids and arguments without a request',async()=>{
  let n=0;
  await withFetch(async()=>{n++;return json({});},async()=>{
    for(const r of [
      await updateImportList('nope',{}),await deleteImportList('../x'),await testSavedImportList('1'),await syncImportList('x'),
      await testImportListDraft({draft:{},existing_id:'bad'}),await listImportListRuns('x'),await listImportListRuns(ID,0),await listImportListRuns(ID,33),
      await listImportListItems('x'),await listImportListItems(ID,{state:'weird'}),await listImportListItems(ID,{limit:501}),await listImportListItems(ID,{offset:-1}),
      await listImportListExclusions({media_type:'music'}),await listImportListExclusions({limit:0}),
      await deleteImportListExclusion(0),await deleteImportListExclusion(1.5),await bulkDeleteImportListExclusions([]),await bulkDeleteImportListExclusions([1,1]),await bulkDeleteImportListExclusions([1,-2]),
      await bulkDeleteImportListExclusions(Array.from({length:501},(_,i)=>i+1)),
      await resumeImportListRun(ID,'../x'),await resumeImportListRun('x',ID),
    ]) assert.equal(r.ok,false);
  });
  assert.equal(n,0);
});

test('server errors surface as results with the stable code',async()=>{
  await withFetch(async()=>json({error:{code:'import_list_not_found',message:'Import list does not exist'}},404),async()=>{
    const r=await syncImportList(ID);
    assert.equal(r.ok,false);assert.equal(r.error,'Import list does not exist');assert.equal(r.status,404);assert.equal(r.code,'import_list_not_found');
  });
});

test('the import lists route is listed under settings and no longer unavailable',()=>{
  assert.deepEqual(parseHash(hashFor('import-lists')),{kind:'view',view:'import-lists'});
  assert.equal(hashFor('import-lists'),'#/settings/lists');
  assert.ok(SETTINGS_SECTIONS.some(s=>s.view==='import-lists'&&s.label==='Import lists'));
  assert.equal(UNAVAILABLE_SECTIONS.includes('Import lists'),false);
});

test('the panel and app wire the route without innerHTML',()=>{
  const panel=readFileSync(new URL('../src/lib/ImportListsPanel.svelte',import.meta.url),'utf8');
  const app=readFileSync(new URL('../src/App.svelte',import.meta.url),'utf8');
  assert.equal(/innerHTML|\{@html/.test(panel),false);
  // App.svelte replaced individual *Visited booleans with a typed `visited` map keyed by ViewId,
  // preserving lazy mounting of ImportListsPanel on first visit.
  assert.match(app,/visited\['import-lists'\]/);assert.match(app,/<ImportListsPanel \/>/);
  assert.match(panel,/Configured \(leave blank to keep\)/);
});


test('search admission distinguishes blocked requests from submitted work without claiming a download',()=>{
  assert.equal(describeSearch(null,null),'');
  assert.match(describeSearch('pending','no_search_indexer'),/Enable an automatic-search indexer/);
  assert.match(describeSearch('pending','command_history_full'),/retry when capacity/);
  assert.equal(describeSearch('admitted',null),'Search submitted. Check Activity for results.');
});

// Trakt device authorization (#71): pure status text, server-paced poll delays, routes.
import {describeAuthorization,describeSession,sessionActive,authorizationPollDelay,secondsLeft,formatCountdown,RECONNECT_REASONS,SESSION_ERRORS,AUTH_POLL_MIN_MS} from '../src/lib/import-list-draft.ts';
import {getImportListAuthorization,startImportListAuthorization,pollImportListAuthorization,cancelImportListAuthorization,disconnectImportListAuthorization} from '../src/lib/api.ts';
const authz=(over={})=>({list_id:ID,method:'device',state:'none',reason:null,connected_at:null,refreshed_at:null,expires_at:null,refresh_after:null,session:null,server_time:1000,...over});
const pending=(over={})=>({status:'pending',user_code:'AB12-CD34',verification_url:'https://trakt.tv/activate',interval_seconds:5,expires_at:1600,next_poll_at:1005,error_code:null,created_at:1000,...over});

test('authorization states read as plain language and never as remote content',()=>{
  assert.match(describeAuthorization(authz()),/Not connected\. Syncs use the static access token/);
  assert.match(describeAuthorization(authz({state:'connected',refresh_after:1_700_000_000})),/Connected with Trakt\. The token is refreshed automatically after 14 Nov 2023, 22:13:20/);
  assert.match(describeAuthorization(authz({state:'refreshing'})),/being refreshed/);
  for(const reason of Object.keys(RECONNECT_REASONS)){
    const text=describeAuthorization(authz({state:'reconnect_required',reason}));
    assert.ok(text.startsWith('Reconnect required: ')&&text.includes(RECONNECT_REASONS[reason])&&/keeps its items/.test(text),text);
  }
  assert.match(describeAuthorization(authz({state:'reconnect_required',reason:'something_new'})),/can no longer be used/);
  assert.equal(describeSession(authz()),'');
  assert.equal(describeSession(authz({session:pending()})),'Enter code AB12-CD34 at https://trakt.tv/activate. Waiting for approval.');
  assert.match(describeSession(authz({session:pending({error_code:'slow_down'})})),/interval was widened/);
  assert.match(describeSession(authz({server_time:1600,session:pending()})),/expired before it was approved/);
  // Reasoning: approval text now requires the connection it produced (state connected).
  assert.match(describeSession(authz({state:'connected',session:pending({status:'approved'})})),/approved/);
  // Reasoning: a stale approval must not contradict a later reconnect requirement or disconnect.
  assert.equal(describeSession(authz({state:'reconnect_required',reason:'refresh_rejected',session:pending({status:'approved'})})),'');
  assert.equal(describeSession(authz({state:'none',session:pending({status:'approved'})})),'');
  assert.match(describeSession(authz({session:pending({status:'denied'})})),/denied on Trakt/);
  assert.match(describeSession(authz({session:pending({status:'expired'})})),/expired/);
  for(const code of ['already_used','invalid_code','client_rejected','invalid_response'])
    assert.equal(describeSession(authz({session:pending({status:'failed',error_code:code})})),SESSION_ERRORS[code]);
  assert.match(describeError('reconnect_required'),/must be renewed.*nothing was removed/);
  assert.match(describeError('authorization_refreshing'),/will retry/);
});

test('the panel waits for the server poll fence and stops at expiry',()=>{
  assert.equal(sessionActive(authz({session:pending()})),true);
  assert.equal(sessionActive(authz({server_time:1600,session:pending()})),false);
  assert.equal(sessionActive(authz({session:pending({status:'approved'})})),false);
  assert.equal(sessionActive(authz()),false);
  // Five seconds to the fence, plus a quarter second of slack.
  assert.equal(authorizationPollDelay(authz({session:pending()})),5250);
  // A fence already passed still waits the minimum; one beyond expiry waits only until expiry.
  assert.equal(authorizationPollDelay(authz({session:pending({next_poll_at:900})})),AUTH_POLL_MIN_MS);
  assert.equal(authorizationPollDelay(authz({session:pending({next_poll_at:5000,expires_at:1010})})),10_250);
  assert.equal(secondsLeft(1600,1000.4),599);assert.equal(secondsLeft(1000,2000),0);
  assert.equal(formatCountdown(599),'9:59');assert.equal(formatCountdown(5),'0:05');assert.equal(formatCountdown(-3),'0:00');
});

test('authorization client stubs use the documented routes and reject bad ids',async()=>{
  const calls=[];
  await withFetch(async(url,init)=>{calls.push([String(url),init?.method??'GET',init?.body]);return json(authz());},async()=>{
    for(const r of [await getImportListAuthorization(ID),await startImportListAuthorization(ID),await pollImportListAuthorization(ID),await cancelImportListAuthorization(ID),await disconnectImportListAuthorization(ID)])
      assert.equal(r.ok,true);
    for(const r of [await getImportListAuthorization('x'),await startImportListAuthorization('../x'),await pollImportListAuthorization(''),await cancelImportListAuthorization('1'),await disconnectImportListAuthorization('nope')])
      assert.equal(r.ok,false);
  });
  assert.deepEqual(calls,[
    [`/api/v1/importlist/${ID}/authorization`,'GET',undefined],[`/api/v1/importlist/${ID}/authorization`,'POST',undefined],
    [`/api/v1/importlist/${ID}/authorization/poll`,'POST',undefined],[`/api/v1/importlist/${ID}/authorization/session`,'DELETE',undefined],
    [`/api/v1/importlist/${ID}/authorization`,'DELETE',undefined]]);
});

test('the authorization section is accessible and renders the verification address as text or a safe link',()=>{
  const panel=readFileSync(new URL('../src/lib/ImportListsPanel.svelte',import.meta.url),'utf8');
  assert.match(panel,/(?:aria-label=\{`Authorization status \$\{l\.name\}`\}|aria-label=\{tr\('Authorization status \{0\}', \{ 0: l\.name \}\)\})/);
  assert.match(panel,/(?:role="alert" aria-label=\{`Reconnect required \$\{l\.name\}`\}|role="alert" aria-label=\{tr\('Reconnect required \{0\}', \{ 0: l\.name \}\)\})/);
  assert.match(panel,/rel="noopener noreferrer"/);
  assert.match(panel,/linkable\(auth\.session\.verification_url\)/);
  assert.match(panel,/aria-expanded=\{authFor===l\.id\}/);
  // The countdown ticks every second, so it is not a live region.
  assert.doesNotMatch(panel,/role="status"[^>]*>\{formatCountdown/);
});

test('chunked search progress distinguishes pending, partial, admitted and blocked work',()=>{
  const p=(search_progress,total,done,queued)=>({search_progress,search_targets_total:total,search_targets_admitted:done,search_commands_admitted:queued});
  assert.equal(describeSearch('pending',null,p('pending',null,null,null)),'Search waiting to start.');
  assert.match(describeSearch('pending','command_history_full',p('pending',null,null,null)),/Search waiting: .*capacity/);
  const partial=describeSearch('pending','command_history_full',p('partial',1026,256,256));
  assert.match(partial,/partly submitted \(256 of 1026 targets, 256 searches queued\)/);
  assert.match(partial,/Waiting: .*capacity/);
  assert.doesNotMatch(partial,/Search submitted/);
  assert.equal(describeSearch('admitted',null,p('admitted',1026,1026,1026)),'Search submitted (1026 of 1026 targets, 1026 searches queued). Check Activity for results.');
  assert.equal(describeSearch('admitted',null,p('admitted',null,null,null)),'Search submitted. Check Activity for results.');
  assert.match(describeSearch('pending','no_search_indexer',p('blocked',1026,256,512)),/Search blocked after 256 of 1026 targets, 512 searches queued: Enable an automatic-search indexer/);
  assert.match(describeSearch('pending','key_unavailable',p('blocked',null,null,null)),/^Search blocked: /);
  assert.ok(!ERROR_MESSAGES.search_on_add_target_limit.includes('_'));
});

test('TMDb TV drafts validate the selected list, relative dates and credit roles before submission',()=>{
  const spec=(implementation,fields)=>({...trakt,implementation,fields,default_interval_minutes:360,min_interval_minutes:360});
  const number=name=>field({name,kind:'number'});
  const list=spec('tmdb_tv_list',[number('list_id'),number('account_list_id')]);
  const draft=blankDraft(list);draft.enableAutomaticAdd=false;
  assert.equal(buildInput(draft,list).ok,false);
  draft.settings.list_id=41;
  assert.deepEqual(buildInput(draft,list).data.settings,{list_id:41});
  draft.settings.account_list_id=42;
  assert.equal(buildInput(draft,list).ok,false);
  delete draft.settings.list_id;
  assert.deepEqual(buildInput(draft,list).data.settings,{account_list_id:42});
  const discover=spec('tmdb_tv_discover',[number('air_date_min_days'),number('air_date_max_days')]);
  const dates=blankDraft(discover);dates.enableAutomaticAdd=false;
  dates.settings={air_date_min_days:4,air_date_max_days:-2};
  assert.equal(buildInput(dates,discover).ok,false);
  dates.settings.air_date_min_days=-14;
  assert.equal(buildInput(dates,discover).ok,true);
  const person=spec('tmdb_tv_person',[field({name:'include_cast',kind:'boolean',default:true}),field({name:'writing',kind:'boolean',default:false})]);
  const roles=blankDraft(person);roles.enableAutomaticAdd=false;roles.settings.include_cast=false;
  assert.equal(buildInput(roles,person).ok,false);
  roles.settings.writing=true;
  assert.deepEqual(buildInput(roles,person).data.settings,{include_cast:false,writing:true});
});

test('Smart List modes enforce the polling minimum advertised by the generated schema',()=>{
  const impl={...trakt,fields:[
    field({name:'list_type',kind:'select',options:['popular','smart_list'],option_minimum_minutes:{smart_list:720},default:'popular'}),
    field({name:'smart_list_id',kind:'text'}),
  ]};
  const draft=blankDraft(impl);draft.enableAutomaticAdd=false;draft.intervalMinutes=60;
  assert.equal(buildInput(draft,impl).ok,true);
  draft.settings.list_type='smart_list';
  assert.match(buildInput(draft,impl).error,/720/);
  draft.intervalMinutes=720;draft.settings.smart_list_id='other/path';
  assert.match(buildInput(draft,impl).error,/Smart List ID/);
  draft.settings.smart_list_id='weekly-3';
  assert.equal(buildInput(draft,impl).ok,true);
});

// The mode fields and their options as the server's schema declares them (src/import_lists/providers).
const select=(name,options,value=null)=>field({name,label:name,kind:'select',options,default:value});
const texts=(...names)=>names.map(name=>field({name,label:name}));
const provider=(implementation,domains,fields)=>({...custom,implementation,label:implementation,domains,fields});
const rssList=provider('rss',['tv','movies'],[{...select('preset',['custom','imdb_list','imdb_watchlist'],'custom'),discontinued_options:['imdb_list','imdb_watchlist']},field({name:'url',label:'Feed URL',kind:'url'}),...texts('imdb_id')]);
const traktList=provider('trakt',['tv','movies'],[
  select('list_type',['popular','trending','anticipated','watched','recommended','boxoffice','user_watchlist','user_watched','user_collection','user_list','smart_list'],'popular'),
  select('period',['weekly','monthly','all']),select('watchlist_sort',['rank','added']),select('watched_progress',['all','completed']),
  ...texts('years','rating','genres','certifications','username','list_slug','smart_list_id'),field({name:'limit',label:'limit',kind:'number',default:100})]);
const tmdbList=provider('tmdb',['movies'],[
  select('list_type',['popular','top_rated','upcoming','now_playing','list','person','company','keyword'],'popular'),field({name:'target_id',label:'target_id',kind:'number'}),
  ...texts('vote_average_min'),field({name:'vote_count_min',label:'vote_count_min',kind:'number'}),select('certification',['G','PG']),...texts('with_genres','without_genres','with_companies','without_companies','original_language')]);
const anilistList=provider('anilist',['tv'],[select('status',['all','current','multiple'],'current'),...['import_current','import_completed','airing_finished'].map(name=>field({name,label:name,kind:'boolean',default:true}))]);
const shown=(impl,media,settings)=>impl.fields.map(f=>f.name).filter(name=>fieldApplies(impl,settings,media,name));

test('only the fields the chosen preset or list type uses are shown',()=>{
  assert.deepEqual(shown(rssList,'movies',{preset:'custom'}),['preset','url']);
  assert.deepEqual(shown(rssList,'movies',{}),['preset','url'],'an unset preset is the server default, custom');
  for(const preset of ['imdb_list','imdb_watchlist'])assert.deepEqual(shown(rssList,'movies',{preset}),['preset','imdb_id']);
  const filters=['years','rating','genres'];
  const trakt={
    popular:[filters,[...filters,'certifications']],boxoffice:[filters,[...filters,'certifications']],
    watched:[['period',...filters],['period',...filters,'certifications']],recommended:[['period',...filters],['period',...filters,'certifications']],
    user_watchlist:[['watchlist_sort',...filters,'username'],['watchlist_sort','username']],
    user_watched:[['watched_progress',...filters,'username'],['username']],
    user_collection:[['username'],['username']],user_list:[[...filters,'username','list_slug'],['username','list_slug']],
    smart_list:[['smart_list_id'],['smart_list_id']],
  };
  for(const [list_type,[tv,movies]] of Object.entries(trakt)){
    assert.deepEqual(shown(traktList,'tv',{list_type}),['list_type',...tv,'limit'],`tv ${list_type}`);
    assert.deepEqual(shown(traktList,'movies',{list_type}),['list_type',...movies,'limit'],`movies ${list_type}`);
  }
  const all=tmdbList.fields.map(f=>f.name);
  assert.deepEqual(shown(tmdbList,'movies',{list_type:'upcoming'}),all.filter(n=>n!=='target_id'));
  assert.deepEqual(shown(tmdbList,'movies',{list_type:'person'}),['list_type','target_id']);
  assert.deepEqual(shown(anilistList,'tv',{status:'current'}),['status','airing_finished']);
  assert.deepEqual(shown(anilistList,'tv',{status:'multiple'}),anilistList.fields.map(f=>f.name));
});

test('TMDb requires the ID of the selected target before submission',()=>{
  const draft=blankDraft(tmdbList,'movies');
  draft.enableAutomaticAdd=false;
  draft.settings.list_type='person';
  assert.equal(buildInput(draft,tmdbList).error,'TMDb person ID is required.');
});

test('values of fields that no longer apply stay in the draft but are not submitted',()=>{
  const settings=(impl,media,values)=>{
    const d=blankDraft(impl,media);d.enableAutomaticAdd=false;Object.assign(d.settings,values);
    const r=buildInput(d,impl);assert.equal(r.ok,true,r.error);return r.data.settings;
  };
  assert.deepEqual(settings(rssList,'movies',{url:'https://feeds.example/rss',imdb_id:'ls1'}),{preset:'custom',url:'https://feeds.example/rss'});
  assert.deepEqual(settings(rssList,'movies',{preset:'imdb_list',url:'not a url',imdb_id:'ls1'}),{preset:'imdb_list',imdb_id:'ls1'},'a hidden invalid value cannot block saving');
  assert.deepEqual(settings(traktList,'movies',{list_type:'user_list',username:'u',list_slug:'s',certifications:'pg',years:'2020',period:'weekly'}),{list_type:'user_list',username:'u',list_slug:'s',limit:100});
  assert.deepEqual(settings(tmdbList,'movies',{list_type:'person',target_id:5,vote_count_min:3,certification:'PG'}),{list_type:'person',target_id:5});
  assert.deepEqual(settings(tmdbList,'movies',{list_type:'company',with_companies:'1|2',without_companies:'3',vote_count_min:3}),{list_type:'company',with_companies:'1|2',without_companies:'3'});
  assert.deepEqual(settings(anilistList,'tv',{import_current:false}),{status:'current',airing_finished:true});
});

test('closed presets and movie-only list types are not offered',()=>{
  const [preset]=rssList.fields,[type]=traktList.fields;
  assert.deepEqual(fieldOptions(rssList,preset,'tv'),['custom']);
  assert.deepEqual(fieldOptions(rssList,preset,'movies'),['custom']);
  // A saved list still shows the preset it has.
  assert.deepEqual(fieldOptions(rssList,preset,'movies','imdb_list'),['custom','imdb_list']);
  assert.equal(fieldOptions(traktList,type,'tv').includes('boxoffice'),false);
  assert.equal(fieldOptions(traktList,type,'movies').includes('boxoffice'),true);
  const d=blankDraft(rssList,'movies');d.settings.preset='imdb_list';d.settings.imdb_id='ls1';
  const tv=withDomain(d,'tv',rssList);
  assert.equal(tv.settings.preset,'custom');
  assert.equal(d.settings.preset,'imdb_list','the original draft is not mutated');
});

test('TMDb approval uses POST bodies and keeps credentials out of API URLs',async()=>{
  const {startTmdbGrant,createTmdbList,loadTmdbLists}=await import('../src/lib/api.ts');
  const draft={name:'TV',implementation:'tmdb_tv_account',settings:{account_list_type:0}};
  const calls=[];
  await withFetch(async(url,init)=>{
    calls.push([url,init.method,JSON.parse(init.body)]);
    return calls.length===1?json('approval'):json({id:ID},201);
  },async()=>{
    const request=await startTmdbGrant('read');
    assert.equal(request.data,'approval');
    assert.equal((await createTmdbList('read',request.data,draft)).data.id,ID);
    await loadTmdbLists('user','token');
  });
  assert.deepEqual(calls,[
    ['/api/v1/importlist/tmdb/request','POST',{app_token:'read'}],
    ['/api/v1/importlist/tmdb/complete','POST',{app_token:'read',request_token:'approval',draft}],
    ['/api/v1/importlist/tmdb/lists','POST',{account_id:'user',access_token:'token'}],
  ]);
});

test('RSS movie lists take the longer Radarr minimum; TV lists keep the provider floor',()=>{
  const rss={...custom,implementation:'rss',label:'RSS list',min_interval_minutes:360,domain_min_interval_minutes:[{media_type:'movies',minutes:720}]};
  assert.equal(minimumInterval(rss,{},'movies'),720);
  assert.equal(minimumInterval(rss,{},'tv'),360);
  // Schemas from older servers without the field fall back to the provider minimum.
  assert.equal(minimumInterval(custom,{},'movies'),5);
  const draft=blankDraft(rss);draft.media='movies';draft.monitor='none';draft.enableAutomaticAdd=false;draft.settings.url='https://example.com/feed.xml';
  draft.intervalMinutes=360;
  const rejected=buildInput(draft,rss);
  assert.equal(rejected.ok,false);
  assert.match(rejected.error,/from 720 to/);
  draft.intervalMinutes=720;
  assert.equal(buildInput(draft,rss).ok,true,JSON.stringify(buildInput(draft,rss)));
});

test('an unset optional select is omitted rather than rejected; a required one still needs a choice',()=>{
  const spec={...custom,fields:[field({name:'url',label:'URL',kind:'url',required:true}),field({name:'period',label:'Period',kind:'select',options:['weekly','monthly'],default:null}),field({name:'mode',label:'Mode',kind:'select',required:true,options:['a','b'],default:null})]};
  const d=blankDraft(spec);d.enableAutomaticAdd=false;d.settings.url='https://example.com/list.json';
  assert.match(buildInput(d,spec).error,/^Mode is required/);
  d.settings.mode='a';
  const ok=buildInput(d,spec);
  assert.equal(ok.ok,true,JSON.stringify(ok));
  assert.deepEqual(ok.data.settings,{url:'https://example.com/list.json',mode:'a'});
  d.settings.period='';
  assert.deepEqual(buildInput(d,spec).data.settings,{url:'https://example.com/list.json',mode:'a'});
  d.settings.period='yearly';
  assert.match(buildInput(d,spec).error,/^Period must be one of weekly, monthly/);
});

test('a new or re-domained draft starts at the domain minimum, so the default interval saves',()=>{
  const rss={...custom,implementation:'rss',label:'RSS list',default_interval_minutes:360,min_interval_minutes:360,domain_min_interval_minutes:[{media_type:'movies',minutes:720}]};
  assert.equal(blankDraft(rss,'tv').intervalMinutes,360);
  const movie=blankDraft(rss,'movies');
  assert.equal(movie.intervalMinutes,720);
  movie.monitor='none';movie.enableAutomaticAdd=false;movie.settings.url='https://example.com/feed.xml';
  assert.equal(buildInput(movie,rss).ok,true,'the untouched default interval validates');
  const tv=blankDraft(rss,'tv');
  assert.equal(withDomain(tv,'movies',rss).intervalMinutes,720,'switching to movies raises it');
  assert.equal(withDomain({...tv,intervalMinutes:1440},'movies',rss).intervalMinutes,1440,'a longer interval is kept');
  assert.equal(withDomain(withDomain(tv,'movies',rss),'tv',rss).intervalMinutes,720,'switching back never lowers it');
});

test('only individual import list failures use list wording in Tasks', () => {
  for (const code of ['invalid_settings', 'transport', 'authentication', 'rejected'])
    assert.equal(describeTaskFailure('list-123', code), describeError(code));
  for (const detail of [null, '15 fetched, 0 added', 'constructor'])
    assert.equal(describeTaskFailure('list-123', detail), '');
  assert.equal(describeTaskFailure('backup', 'transport'), '');
});

test('environment-backed OAuth app credentials satisfy UI validation without loosening user tokens', () => {
  const envGuide = (provider, env_configured) => ({
    provider, registration_url: 'https://example.com', env_vars: ['HRRDARR_TEST'], env_configured, instructions: 'setup',
  });
  const tmdbEnv = {
    ...custom, implementation: 'tmdb', domains: ['movies'], default_interval_minutes: 720, min_interval_minutes: 720,
    oauth_setup: envGuide('tmdb', true),
    fields: [field({ name: 'access_token', label: 'Read access token', required: true, secret: true })],
  };
  const d = blankDraft(tmdbEnv, 'movies'); d.enableAutomaticAdd = false;
  assert.equal(buildInput(d, tmdbEnv, []).ok, true, 'env-backed TMDb list saves/edits without stored secret');
  const tmdbNoEnv = { ...tmdbEnv, oauth_setup: envGuide('tmdb', false) };
  assert.match(buildInput(d, tmdbNoEnv, []).error, /Read access token is required/);
  // Account lists still require a per-user grant token even when HRRDARR_TMDB_ACCESS_TOKEN is set.
  const tmdbAcct = { ...tmdbEnv, implementation: 'tmdb_movie_user' };
  const ad = blankDraft(tmdbAcct, 'movies'); ad.enableAutomaticAdd = false;
  assert.match(buildInput(ad, tmdbAcct, []).error, /Read access token is required/);
  // Simkl env default satisfies client_id only, not the user access_token.
  const simklEnv = {
    ...custom, implementation: 'simkl', domains: ['tv'], default_interval_minutes: 60, min_interval_minutes: 60,
    oauth_setup: envGuide('simkl', true),
    fields: [
      field({ name: 'client_id', label: 'Client ID', required: true, secret: true }),
      field({ name: 'access_token', label: 'Access token', required: true, secret: true }),
    ],
  };
  const sd = blankDraft(simklEnv, 'tv'); sd.enableAutomaticAdd = false;
  assert.match(buildInput(sd, simklEnv, []).error, /Access token is required/);
  assert.equal(buildInput(sd, simklEnv, ['access_token']).ok, true);
});
