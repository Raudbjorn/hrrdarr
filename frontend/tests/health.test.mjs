import test from 'node:test';
import assert from 'node:assert/strict';
import {getHealth,listHealthCommands,getHealthCommand,createHealthCommand,cancelHealthCommand,getHealthTransitions} from '../src/lib/api.ts';
const id='aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';
test('native health requests preserve scopes, strict admission, bounded pages, membership status and empty cancel body',async()=>{
 const old=globalThis.fetch,calls=[];
 globalThis.fetch=async(path,options)=>{calls.push({path,options});return new Response('{}');};
 try{
  for(const scope of ['all','tv','movies','system']){await getHealth(scope,127);await createHealthCommand(scope);await listHealthCommands(scope,128,'retry_wait');}
  for(let n=0;n<4;n++){
   const scope=['all','tv','movies','system'][n];assert.equal(calls[n*3].path,`/api/v1/health?scope=${scope}&limit=16&offset=127`);assert.equal(calls[n*3].options.method,undefined);
   assert.deepEqual(JSON.parse(calls[n*3+1].options.body),{scope,priority:'normal'});assert.equal(calls[n*3+1].options.method,'POST');
   assert.equal(calls[n*3+2].path,`/api/v1/health/commands?scope=${scope}&limit=20&offset=128&status=retry_wait`);
  }
  await getHealthCommand(id);await cancelHealthCommand(id);assert.equal(calls.at(-1).options.method,'POST');assert.equal(calls.at(-1).options.body,undefined);assert.equal(calls.at(-1).path,`/api/v1/health/commands/${id}/cancel`);
  await getHealthTransitions(9007199254740991);assert.equal(calls.at(-1).path,'/api/v1/health/transitions?after_sequence=9007199254740991&limit=16');
  const count=calls.length;
  for(const attempt of [getHealth('bad'),getHealth('all',128),getHealth('tv',-1),getHealth('movies',1.5),listHealthCommands('all',129),listHealthCommands('all',0,'bad'),createHealthCommand('bad'),getHealthCommand('../other'),cancelHealthCommand('bad'),getHealthTransitions(-1),getHealthTransitions(9007199254740992)])assert.equal((await attempt).ok,false);
  assert.equal(calls.length,count);
 }finally{globalThis.fetch=old;}
});
test('health failures remain Result errors and never automatically retry mutations',async()=>{
 const old=globalThis.fetch;let calls=0;
 try{
  for(const status of [409,429,413,503]){
   globalThis.fetch=async()=>{calls++;return new Response(JSON.stringify({error:{code:'health_fixture',message:'Fixture error'}}),{status});};
   const before=calls,result=await createHealthCommand('all');assert.deepEqual(result,{ok:false,error:'Fixture error',code:'health_fixture',status});assert.equal(calls,before+1);
  }
  globalThis.fetch=async()=>{calls++;return new Response('invalid');};let before=calls;assert.equal((await cancelHealthCommand(id)).ok,false);assert.equal(calls,before+1);
  globalThis.fetch=async()=>{calls++;throw new Error('network unavailable');};before=calls;assert.deepEqual(await createHealthCommand('tv'),{ok:false,error:'The connection to hrrdarr was lost before it answered.'});assert.equal(calls,before+1);
 }finally{globalThis.fetch=old;}
});
test('manual health tracking reads bounded pages and verifies every requested generation in one epoch',async()=>{
 const {getHealthRequestObservation,healthRequestObserved,healthRequestProgress}=await import('../src/lib/api.ts');
 const epoch='aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';
 const checks=Array.from({length:18},(_,n)=>({identity:{scope:n<9?'movies':'tv',check_key:`check_${String(n).padStart(2,'0')}`},generation:3,observed_generation:3,observed_epoch:epoch,evaluation:'current',last_error:null}));
 const identities=checks.map(check=>check.identity);
 const page=offset=>({total:18,offset,limit:16,lifecycle:{epoch},coverage:{identities},checks:checks.slice(offset,offset+16)});
 const admission={selection:checks.map(check=>({identity:check.identity,generation:3}))};
 const old=globalThis.fetch,calls=[];let failure='',reads=0;
 globalThis.fetch=async url=>{
  calls.push(url);reads++;const value=page(Number(new URL(url,'http://fixture.invalid').searchParams.get('offset')));
  if(failure==='http')return new Response('{}',{status:503});
  if(failure==='epoch')value.lifecycle.epoch='bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb';
  if(failure==='registry')value.coverage.identities=identities.slice(1);
  if(failure==='missing')value.checks=value.checks.slice(1);
  return Response.json(value);
 };
 try{
  let result=await getHealthRequestObservation(page(0));assert.equal(result.ok,true);assert.equal(reads,1);assert.equal(new URL(calls[0],'http://fixture.invalid').searchParams.get('offset'),'16');
  assert.equal(result.data.checks.length,18);assert.equal(healthRequestObserved(admission,result.data,epoch),true);
  // The hidden eighteenth identity must independently satisfy the generation, epoch and current-state requirements.
  for(const patch of [{observed_generation:2},{observed_generation:null},{observed_epoch:'old'},{evaluation:'stale'},{last_error:'check_failed'}]){
   const changed=structuredClone(result.data);Object.assign(changed.checks[17],patch);assert.equal(healthRequestObserved(admission,changed,epoch),false);
  }
  assert.equal(healthRequestObserved(admission,result.data,'new'),false);
  // A failed check still waits while its batch retries; afterwards it is the request's outcome.
  const progress=(patch,observed=epoch)=>{const changed=structuredClone(result.data);Object.assign(changed.checks[17],patch);const {waiting,skipped,failed}=healthRequestProgress(admission,changed,observed);return [waiting,failed.map(token=>token.identity.check_key),...(skipped?[skipped]:[])];};
  assert.deepEqual(progress({}),[0,[]]);
  assert.deepEqual(progress({last_error:'check_failed',evaluation:'failed',pending_reasons:4}),[1,[]]);
  assert.deepEqual(progress({last_error:'check_failed',evaluation:'failed',pending_reasons:0}),[0,['check_17']]);
  // A cancelled run, or one that gave up first, leaves nothing pending and keeps the earlier result.
  assert.deepEqual(progress({observed_generation:2,evaluation:'current',pending_reasons:0}),[0,[],1]);
  assert.deepEqual(progress({observed_generation:2,pending_reasons:4}),[1,[]]);
  assert.deepEqual(progress({},'new'),[18,[]]);
  for(failure of ['http','epoch','registry','missing'])assert.equal((await getHealthRequestObservation(page(0))).ok,false,failure);
  failure='';reads=0;assert.equal((await getHealthRequestObservation()).ok,true);assert.equal(reads,2);
  reads=0;assert.equal((await getHealthRequestObservation({...page(0),total:129})).ok,false);assert.equal(reads,0);
  // 'all' selects a registry but can never identify an individual check (0042).
  for(const scope of ['all','unregistered']) {
   const invalid=structuredClone(page(0));
   invalid.coverage.identities[0].scope=scope;
   assert.equal((await getHealthRequestObservation(invalid)).ok,false);
   assert.equal(reads,0,'Reject invalid registry scopes before loading further pages');
  }
  const maximum=Array.from({length:128},(_,n)=>({...checks[0],identity:{scope:'tv',check_key:`bounded_${n}`}}));
  globalThis.fetch=async url=>{reads++;const offset=Number(new URL(url,'http://fixture.invalid').searchParams.get('offset'));return Response.json({...page(offset),total:128,coverage:{identities:maximum.map(check=>check.identity)},checks:maximum.slice(offset,offset+16)});};
  assert.equal((await getHealthRequestObservation()).data.checks.length,128);assert.equal(reads,8);
 }finally{globalThis.fetch=old;}
});
test('health overview keeps scope, joins split issues and rejects incomplete reads',async()=>{
 const {getHealthOverview}=await import('../src/lib/api.ts');
 const identities=Array.from({length:17},(_,index)=>({scope:'movies',check_key:'check_'+index}));
 const checks=identities.map((identity,index)=>({identity,last_error:index===4?'failed':null}));
 const old=globalThis.fetch;
 const urls=[];
 let change='';
 globalThis.fetch=async url=>{
   urls.push(url);
   const offset=Number(new URL(url,'http://fixture.invalid').searchParams.get('offset'));
   const data={
     offset,limit:16,total:17,coverage:{identities},lifecycle:{epoch:id},
     checks:checks.slice(offset,offset+16),issues:[{identity:identities[offset]}],
     summary:{total:17,non_ok:2,failed:1}
   };
   // Valid JSON null is still an incomplete page. A refresh must settle as a
   // Result so the UI can report stale observations and continue polling.
   if((change==='null first'&&!offset) || (change==='null later'&&offset))return Response.json(null);
   if(offset) {
     if(change==='missing')data.issues=[];
     if(change==='bad check')data.checks=[null];
     if(change==='bad coverage')data.coverage={identities:[null]};
     if(change==='duplicate')data.issues.push(data.issues[0]);
     if(change==='wrong page')data.issues[0].identity=identities[1];
     if(change==='worker update')data.summary.non_ok=1;
     if(change==='failure count')data.summary.failed=0;
     if(change==='restart')data.lifecycle.epoch='new';
     if(change==='unavailable')return new Response('{}',{status:503});
   }
   return Response.json(data);
 };
 try {
   const overview=await getHealthOverview('movies');
   assert.deepEqual(overview.data.issues.map(issue=>issue.identity),[identities[0],identities[16]]);
   assert.deepEqual(overview.data.checks,checks);
   assert.deepEqual(urls,[0,16].map(offset=>'/api/v1/health?scope=movies&limit=16&offset='+offset));
   for(change of ['missing','bad check','bad coverage','duplicate','wrong page','worker update','failure count','restart','unavailable','null first','null later']) {
     assert.equal((await getHealthOverview('movies')).ok,false,change);
   }
 }finally{globalThis.fetch=old;}
});
