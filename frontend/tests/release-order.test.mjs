import test from 'node:test';
import assert from 'node:assert/strict';
import {compareOffers} from '../src/lib/release-order.ts';

test('interactive ordering merges providers using eligibility and automatic preference',()=>{
  const offer=(indexer,rank,score,disposition='accept')=>({indexer,decision:{
    disposition,custom_formats:{score},preference:[[[rank,0,1,score],true,0,3,100],'abc']
  }});
  const rows=[offer('A',1,0),offer('B',3,300,'reject'),offer('C',1,100),offer('D',2,0)];
  const order=column=>[...rows].sort((a,b)=>compareOffers(a,b,column)).map(r=>r.indexer).join('');
  assert.equal(order('Best match'),'DCAB');
  assert.equal(order('Score'),'BCAD');
  assert.equal(order('Indexer'),'ABCD');
  delete rows[0].decision.preference;
  assert.equal(order('Best match'),'DCAB');
});
