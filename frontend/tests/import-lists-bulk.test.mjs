import test from 'node:test';
import assert from 'node:assert/strict';
import {blankBulkForm,buildBulkEdit,refsOf,selectionDomains,describeBulkFailure,describeBulkDone} from '../src/lib/import-list-bulk.ts';
import {bulkUpdatePending,bulkDeletePending,bulkReadback,describeBulkReadback,forDomain} from '../src/lib/import-list-bulk.ts';
import {bulkEditImportLists,bulkDeleteImportLists,IMPORT_LIST_MAX_BULK} from '../src/lib/api.ts';

const A='11111111-1111-4111-8111-111111111111',B='22222222-2222-4222-8222-222222222222',M='33333333-3333-4333-8333-333333333333';
const list=(id,media='tv',over={})=>({id,media_type:media,revision:3,implementation:'custom',interval_minutes:360,tag_ids:[],...over});
const tv=[list(A),list(B,'tv',{revision:5})],mixed=[list(A),list(M,'movies')];
const min=()=>5;
const form=over=>({...blankBulkForm(),...over});
async function withFetch(stub,run){const original=globalThis.fetch;globalThis.fetch=stub;try{await run();}finally{globalThis.fetch=original;}}

test('only chosen settings are sent, with each list at the revision it was read',()=>{
  const r=buildBulkEdit(tv,form({enabled:'off',monitor:'first_season',seasonFolder:'on',intervalMinutes:' 720 ',tagMode:'add',tagIds:[7,7,9]}),min);
  assert.equal(r.ok,true);
  assert.deepEqual(r.edit,{lists:[{id:A,revision:3},{id:B,revision:5}],enabled:false,monitor:'first_season',season_folder:true,interval_minutes:720,tags:{mode:'add',ids:[7,9]}});
  assert.deepEqual(refsOf(tv),r.edit.lists);
  assert.deepEqual(selectionDomains(mixed),['movies','tv']);
});

test('a setting the selection cannot take is refused with a reason, not sent',()=>{
  const cases=[
    [mixed,{minimumAvailability:'released'},/movie lists only/],
    [[list(M,'movies')],{seriesType:'anime'},/TV lists only/],
    [mixed,{monitor:'last_season'},/TV lists only/],
    [mixed,{qualityProfileId:'4'},/one media type/],
    [mixed,{rootFolderId:'2'},/one media type/],
    [mixed,{tagMode:'add',tagIds:[1]},/one media type/],
    [tv,{qualityProfileId:'x'},/Choose a quality profile/],
    [tv,{tagMode:'remove',tagIds:[]},/at least one tag/],
    [tv,{},/at least one setting/],
    [[],{enabled:'on'},/Select 1 to 64/],
  ];
  for(const [lists,over,message] of cases){const r=buildBulkEdit(lists,form(over),min);assert.equal(r.ok,false,JSON.stringify(over));assert.match(r.error,message);}
  // Monitoring all/none and on/off toggles apply to both domains.
  assert.equal(buildBulkEdit(mixed,form({monitor:'none',automaticAdd:'on',searchOnAdd:'off'}),min).ok,true);
  // Replacing tags with none clears them.
  assert.deepEqual(buildBulkEdit(tv,form({tagMode:'replace'}),min).edit.tags,{mode:'replace',ids:[]});
});

test('the interval floor is the highest provider minimum in the selection',()=>{
  const floors={[A]:360,[B]:720};
  const minimumFor=l=>floors[l.id];
  assert.match(buildBulkEdit(tv,form({intervalMinutes:'400'}),minimumFor).error,/720 to 43200/);
  assert.equal(buildBulkEdit(tv,form({intervalMinutes:'720'}),minimumFor).edit.interval_minutes,720);
  assert.equal(buildBulkEdit(tv,form({intervalMinutes:720}),minimumFor).edit.interval_minutes,720,'a numeric value from a number input');
  assert.equal(buildBulkEdit(tv,form({intervalMinutes:null,enabled:'on'}),minimumFor).edit.interval_minutes,undefined,'an emptied number input keeps the interval');
  for(const bad of ['43201','7.5','abc','-1'])assert.equal(buildBulkEdit(tv,form({intervalMinutes:bad}),minimumFor).ok,false,bad);
});

test('failures explain that nothing was applied',()=>{
  assert.match(describeBulkFailure('An import list changed since it was read; reload and retry'),/Nothing was applied|nothing was applied/);
  assert.match(describeBulkFailure('Interval must be 720 to 43200 minutes'),/^Nothing was applied: Interval/);
  assert.equal(describeBulkDone(1),'Updated 1 import list.');
  assert.equal(describeBulkDone(2),'Updated 2 import lists.');
});

test('bulk API calls validate targets locally and use PUT and DELETE on /bulk',async()=>{
  const seen=[];
  await withFetch(async(url,init)=>{seen.push([String(url),init.method,init.body]);return init.method==='DELETE'?new Response(null,{status:204}):new Response(JSON.stringify({items:[]}),{status:200});},async()=>{
    assert.equal((await bulkEditImportLists({lists:[{id:A,revision:3}],enabled:false})).ok,true);
    assert.equal((await bulkDeleteImportLists([{id:A,revision:3},{id:B,revision:1}])).ok,true);
    for(const bad of [[],[{id:A,revision:3},{id:A.toUpperCase(),revision:3}],[{id:'nope',revision:1}],[{id:A,revision:0}],Array.from({length:IMPORT_LIST_MAX_BULK+1},(_,i)=>({id:`${String(i).padStart(8,'0')}-1111-4111-8111-111111111111`,revision:1}))]){
      const r=await bulkDeleteImportLists(bad);assert.equal(r.ok,false);assert.match(r.error,/distinct import lists/);
    }
  });
  assert.equal(seen.length,2,'invalid targets never reach the network');
  assert.match(seen[0][0],/\/api\/v1\/importlist\/bulk$/);assert.equal(seen[0][1],'PUT');
  assert.deepEqual(JSON.parse(seen[1][2]),{lists:[{id:A,revision:3},{id:B,revision:1}]});assert.equal(seen[1][1],'DELETE');
});

test('an unknown bulk outcome is decided by the saved targets, never assumed rolled back',()=>{
  const a={id:'a',revision:3,media_type:'tv'},b={id:'b',revision:5,media_type:'tv'};
  const edit=bulkUpdatePending([a,b]);
  assert.deepEqual(edit,{kind:'bulk_update',targets:[{id:'a',revision:3},{id:'b',revision:5}],count:2});
  assert.equal(bulkReadback(edit,[a,b]),'not_applied');
  assert.equal(bulkReadback(edit,[{...a,revision:4},{...b,revision:6}]),'unconfirmed');
  assert.equal(bulkReadback(edit,[a]),'unconfirmed','a missing target is not proof either way');
  assert.match(describeBulkReadback(edit,'not_applied'),/2 selected import lists are unchanged, so nothing was applied/);
  assert.match(describeBulkReadback(edit,'unconfirmed'),/can’t confirm/);
  const del=bulkDeletePending([a,b]);
  assert.equal(bulkReadback(del,[]),'applied');
  assert.equal(bulkReadback(del,[a,b]),'not_applied');
  assert.equal(bulkReadback(del,[b]),'unconfirmed');
  assert.match(describeBulkReadback(del,'applied'),/were deleted/);
});

test('switching the selection to the other media type clears values that type cannot take',()=>{
  const f={...blankBulkForm(),enabled:'on',seriesType:'anime',seasonFolder:'off',monitor:'first_season',qualityProfileId:'4',rootFolderId:'2',tagMode:'add',tagIds:[7],intervalMinutes:'720'};
  const movies=forDomain(f,'movies');
  assert.equal(movies.seriesType,'');assert.equal(movies.seasonFolder,'');assert.equal(movies.monitor,'');
  assert.equal(movies.qualityProfileId,'');assert.equal(movies.rootFolderId,'');assert.equal(movies.tagMode,'');assert.deepEqual(movies.tagIds,[]);
  assert.equal(movies.enabled,'on','domain-free values are kept');assert.equal(movies.intervalMinutes,'720');
  const tv=forDomain({...blankBulkForm(),minimumAvailability:'released',monitor:'none'},'tv');
  assert.equal(tv.minimumAvailability,'');assert.equal(tv.monitor,'none');
  assert.equal(forDomain({...blankBulkForm(),monitor:'all'},null).monitor,'all');
});
