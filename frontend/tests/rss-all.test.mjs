import test from 'node:test';
import assert from 'node:assert/strict';
import {runAllRss} from '../src/lib/rss-all.ts';

const indexer = {id:'one',name:'First',enabled:true,revision:4,settings:{implementation:'newznab',tv:{enable_rss:true},movies:null}};
const providers = [indexer,{...indexer,enabled:false,id:'off'}, {...indexer,id:'client',settings:{implementation:'qbittorrent',tv:{}}},
  {...indexer,id:'search',settings:{implementation:'torznab',tv:{enable_rss:false}}},indexer,{...indexer,id:'two',name:'Second'}];
const page = async offset => ({ok:true,data:{items:providers.slice(offset,offset+2),offset,limit:2,total:providers.length}});
test('all RSS uses each eligible indexer once across pages, preserving default selection and revision',async()=>{
  const requests=[];
  const create=async input=>{requests.push(input);return {ok:true};};
  await runAllRss('movies',page,create,()=>true);
  assert.deepEqual(requests,[]);
  const result=await runAllRss('tv',page,create,()=>true);
  assert.equal(result.accepted,2);
  assert.deepEqual(requests,['one','two'].map(indexer_id=>({priority:'normal',target:{media_type:'tv',indexer_id,indexer_revision:4,client_selection:{kind:'default'}}})));
});
test('all RSS stops on uncertain writes and never retries them',async()=>{
  let calls=0;
  const result=await runAllRss('tv',page,async()=>{calls++;return {ok:false,error:'Lost reply'};},()=>true);
  assert.equal(calls,1);
  assert.equal(result.uncertain,true);
  assert.match(result.error,/First: Lost reply/);
});
