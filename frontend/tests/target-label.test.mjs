import test from 'node:test';
import assert from 'node:assert/strict';
import {providerLabel,targetLabel} from '../src/lib/target-label.ts';

const episode=(season,number,title=`Part ${number}`)=>({season,number,title});
const show=(...episodes)=>({title:'Harbor',year:2020,episodes});

test('a named target reads as its title, whichever API shape carries it',()=>{
  const movie={title:'Harbor',year:2020,episodes:[]};
  assert.equal(targetLabel({media_type:'movie',id:1},movie),'Harbor (2020)');
  assert.equal(targetLabel({media_type:'movies',movie_id:1},{...movie,year:null}),'Harbor');
  assert.equal(targetLabel({media_type:'episode',id:1},show(episode(1,6,'Pilot'))),'Harbor · S01E06 “Pilot”');
  assert.equal(targetLabel({media_type:'episode',id:1},show(episode(1,6,null))),'Harbor · S01E06');
  assert.equal(targetLabel({media_type:'episode',id:1},show(episode(0,3,'Extra'))),'Harbor · Special 3 “Extra”');
});

test('several episodes stay short',()=>{
  const target={media_type:'tv',series_id:1,episode_ids:[1,2]};
  assert.equal(targetLabel(target,show(episode(1,1),episode(1,2))),'Harbor · S01E01, S01E02');
  assert.equal(targetLabel(target,show(...[1,2,3,4].map(n=>episode(2,n)))),'Harbor · S02E01 to S02E04 (4 episodes)');
});

test('a removed target or provider says so and keeps the target ID',()=>{
  assert.equal(targetLabel({media_type:'episode',id:24},null),'Episode 24 (no longer in the library)');
  assert.equal(targetLabel({media_type:'tv',series_id:1,episode_ids:[7,8]},null),'Episode 7, 8 (no longer in the library)');
  assert.equal(targetLabel({media_type:'movies',movie_id:5},null),'Movie 5 (no longer in the library)');
  assert.equal(providerLabel(null,'indexer'),'Deleted indexer');
  assert.equal(providerLabel('Fake SAB','client'),'Fake SAB');
});
