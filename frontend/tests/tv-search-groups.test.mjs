import assert from 'node:assert/strict';
import test from 'node:test';
import { canRetry, pendingSearch, resolved, searchScope, validGroups, visibleGroups } from '../src/lib/tv-search-groups.ts';

const input = {series_id:7,request_id:crypto.randomUUID(),season:0};
const request = {action:'start',input,saved:100};
const group = {id:crypto.randomUUID(),series_id:7,request_id:input.request_id,season:0,created_at:5,status:'queued',total:3,completed:0,cancelled:0,failed:0};

test('restore the exact request for this series and preserve specials',()=>{
  const raw=JSON.stringify(request);
  assert.deepEqual(pendingSearch(raw,7),request);
  assert.equal(pendingSearch(raw,8),null);
  assert.equal(pendingSearch('{',7),null);
  for(const season of [null,-1,65536,'0']) assert.equal(pendingSearch(JSON.stringify({...request,input:{...input,season}}),7),null);
  assert.equal(searchScope(0),'Specials');
  assert.equal(searchScope(null),'Whole series');
  assert.ok(canRetry(request,101));
  assert.equal(canRetry(request,99),false);
  assert.equal(canRetry(request,100+7*86400000),false);
});
test('reconcile starts by full scope and cancellations by terminal group only',()=>{
  assert.ok(resolved(request,[group]));
  for(const diff of [{season:null},{series_id:6},{request_id:crypto.randomUUID()}]) assert.equal(resolved(request,[{...group,...diff}]),false);
  const cancel={action:'cancel',id:group.id,seriesId:7,saved:100};
  assert.deepEqual(pendingSearch(JSON.stringify(cancel),7),cancel);
  assert.equal(resolved(cancel,[group]),false);
  assert.equal(resolved(cancel,[{...group,id:crypto.randomUUID(),status:'cancelled'}]),false);
  assert.equal(resolved(cancel,[{...group,status:'cancelled'}]),true);
});
test('retain all active groups, bound recent history and reject wrong-owner or malformed progress',()=>{
  const done=Array.from({length:9},()=>({...group,id:crypto.randomUUID(),status:'succeeded',completed:3}));
  assert.ok(validGroups([group,...done],7));
  assert.deepEqual(visibleGroups([...done,group]),[group,...done.slice(0,5)]);
  for(const bad of [null,[group,group],[{...group,series_id:8}],[{...group,completed:4}],[{...group,season:-1}]]) assert.equal(validGroups(bad,7),false);
});
