import test from 'node:test';
import assert from 'node:assert/strict';
import {readback,nameKey,uncertainFailure} from '../src/lib/write-readback.ts';
import {createTagSections,validDeliveries} from '../src/lib/settings-reads.ts';

const A={id:'00000000-0000-4000-8000-00000000000a',name:'Hook One',revision:3};
const tvList={id:'00000000-0000-4000-8000-00000000000b',name:'Shared',revision:1,media_type:'tv'};
const movieList={id:'00000000-0000-4000-8000-00000000000c',name:'Shared',revision:1,media_type:'movies'};

test('only definite rejections stay recoverable', () => {
  assert.equal(uncertainFailure({}),true,'lost response (no status)');
  assert.equal(uncertainFailure({status:500}),true);
  assert.equal(uncertainFailure({status:502}),true);
  assert.equal(uncertainFailure({status:400}),false);
  assert.equal(uncertainFailure({status:409}),false);
  assert.equal(uncertainFailure({status:422}),false);
});

test('create readback matches the server name rule (ASCII case folding only)', () => {
  // Another writer can claim the same name after the last list read, even with identical settings.
  assert.deepEqual(readback({kind:'create',name:'hook one',existingIds:[]},[A]),{kind:'unconfirmed',item:A});
  assert.deepEqual(readback({kind:'create',name:'Hook Two',existingIds:[A.id]},[A]),{kind:'not_applied',item:null});
  assert.equal(nameKey('ÉCOLE Hook'),'École hook');
  // SQLite lower() leaves non-ASCII letters alone, so these are distinct names server-side.
  assert.deepEqual(readback({kind:'create',name:'École',existingIds:[A.id]},[{...A,name:'école'}]),{kind:'not_applied',item:null});
});

test('create readback is scoped to the media domain when one is given', () => {
  // A movie list with the same name must not be mistaken for the lost TV create.
  const pending={kind:'create',name:'shared',media:'tv',existingIds:[movieList.id]};
  assert.deepEqual(readback(pending,[movieList]),{kind:'not_applied',item:null});
  assert.deepEqual(readback(pending,[movieList,tvList]),{kind:'unconfirmed',item:tvList});
  assert.deepEqual(readback({kind:'create',name:'Shared',media:'movies',existingIds:[]},[tvList]),{kind:'not_applied',item:null});
});

test('a new same-domain ID could be the lost create under a different name', () => {
  const pending={kind:'create',name:'Original',existingIds:[]};
  assert.equal(readback(pending,[A]).kind,'possible_rename');
  assert.equal(readback({...pending,media:'tv'},[tvList]).kind,'possible_rename');
  assert.equal(readback({...pending,media:'tv'},[movieList]).kind,'not_applied');
});

test('a known ID rules out a create, but a replacement ID cannot prove who created it', () => {
  const notification={kind:'create',name:'hook one',existingIds:[A.id]};
  assert.deepEqual(readback(notification,[A]),{kind:'not_applied',item:A});
  const list={kind:'create',name:'SHARED',media:'tv',existingIds:[movieList.id,tvList.id]};
  assert.deepEqual(readback(list,[movieList,tvList]),{kind:'not_applied',item:tvList});
  const replacement={...tvList,id:A.id};
  assert.deepEqual(readback(list,[movieList,replacement]),{kind:'unconfirmed',item:replacement});
});

test('update readback compares the expected revision of the same id', () => {
  assert.deepEqual(readback({kind:'update',id:A.id,name:A.name,revision:3},[A]),{kind:'not_applied',item:A});
  // A different writer can advance the revision before a lost 409.
  assert.deepEqual(readback({kind:'update',id:A.id,name:A.name,revision:2},[A]),{kind:'unconfirmed',item:A});
  assert.deepEqual(readback({kind:'update',id:A.id,name:A.name,revision:3},[tvList]),{kind:'missing'});
});

test('delete readback is applied only when the id is gone', () => {
  assert.deepEqual(readback({kind:'delete',id:A.id,name:A.name},[]),{kind:'applied',item:null});
  assert.deepEqual(readback({kind:'delete',id:A.id,name:A.name},[A]),{kind:'not_applied',item:A});
  // Another record with the same name does not keep a deleted id alive.
  assert.deepEqual(readback({kind:'delete',id:A.id,name:A.name},[{...A,id:tvList.id}]),{kind:'applied',item:null});
});

test('delivery readback rejects malformed rows and duplicate keys but accepts an empty journal', () => {
  const row={id:1,event_sequence:3,notification_id:A.id,event_kind:'grab',media_type:'tv',state:'pending',attempts:0,
    next_attempt_at:1,last_error:null,created_at:0,completed_at:null};
  assert.ok(validDeliveries({items:[]}));
  assert.ok(validDeliveries({items:[row]}));
  for(const bad of [null,{},row,{...row,id:2,attempts:-1},{...row,id:2,event_kind:null},{...row,id:2,media_type:'unknown'}]){
    assert.equal(validDeliveries({items:[row,bad]}),false);
  }
});

test('tag reads keep earlier choices on failure and ignore stale responses within one domain', async t => {
  const tags=createTagSections(()=>true);
  const stale=Promise.withResolvers();
  const tv={id:1,media_type:'tv',label:'Family'};
  const replies=[stale.promise,Response.json([tv]),Response.json([tv]),Response.json([null]),Response.json([])];
  t.mock.method(globalThis,'fetch',()=>replies.shift());
  const first=tags.tv.load();
  await tags.tv.load();
  stale.resolve(Response.json([]));
  await first;
  assert.deepEqual(tags.tv.items,[tv]);
  await tags.movies.load();
  assert.ok(tags.movies.error,'a tag from the wrong domain is not an empty catalog');
  assert.equal(tags.movies.loaded,false);
  await tags.tv.load();
  assert.ok(tags.tv.error);
  assert.deepEqual(tags.tv.items,[tv]);
  assert.deepEqual(tags.tv.missingIds([1,2]),[2]);
  await tags.movies.load();
  assert.equal(tags.movies.error,'');
  assert.equal(tags.movies.loaded,true);
  assert.deepEqual(tags.movies.items,[]);
});
