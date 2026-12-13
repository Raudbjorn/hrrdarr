import test from 'node:test';
import assert from 'node:assert/strict';
import {readback,nameKey,uncertainFailure} from '../src/lib/write-readback.ts';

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
  assert.deepEqual(readback({kind:'create',name:'hook one'},[A]),{kind:'applied',item:A});
  assert.deepEqual(readback({kind:'create',name:'Hook Two'},[A]),{kind:'not_applied',item:null});
  assert.equal(nameKey('ÉCOLE Hook'),'École hook');
  // SQLite lower() leaves non-ASCII letters alone, so these are distinct names server-side.
  assert.deepEqual(readback({kind:'create',name:'École'},[{...A,name:'école'}]),{kind:'not_applied',item:null});
});

test('create readback is scoped to the media domain when one is given', () => {
  // A movie list with the same name must not be mistaken for the lost TV create.
  assert.deepEqual(readback({kind:'create',name:'Shared',media:'tv'},[movieList]),{kind:'not_applied',item:null});
  assert.deepEqual(readback({kind:'create',name:'shared',media:'tv'},[movieList,tvList]),{kind:'applied',item:tvList});
  assert.deepEqual(readback({kind:'create',name:'Shared',media:'movies'},[tvList]),{kind:'not_applied',item:null});
});

test('update readback compares the expected revision of the same id', () => {
  assert.deepEqual(readback({kind:'update',id:A.id,name:A.name,revision:3},[A]),{kind:'not_applied',item:A});
  assert.deepEqual(readback({kind:'update',id:A.id,name:A.name,revision:2},[A]),{kind:'applied',item:A});
  assert.deepEqual(readback({kind:'update',id:A.id,name:A.name,revision:3},[tvList]),{kind:'missing'});
});

test('delete readback is applied only when the id is gone', () => {
  assert.deepEqual(readback({kind:'delete',id:A.id,name:A.name},[]),{kind:'applied',item:null});
  assert.deepEqual(readback({kind:'delete',id:A.id,name:A.name},[A]),{kind:'not_applied',item:A});
  // Another record with the same name does not keep a deleted id alive.
  assert.deepEqual(readback({kind:'delete',id:A.id,name:A.name},[{...A,id:tvList.id}]),{kind:'applied',item:null});
});
