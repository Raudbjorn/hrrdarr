import test from 'node:test';
import assert from 'node:assert/strict';
import {ALL_SOURCES,ageLabel,batchFor,canSearch,defaultsPreview,discoveryParams,freshnessLabel,posterPath,refreshActive,sourceBadges} from '../src/lib/discovery-view.ts';

const defaults={root:8,rootPath:'/films',profile:9,profileName:'HD',monitored:true,availability:'announced',tags:[5,3,5],tagLabels:new Map([[3,'kids'],[5,'4k']]),search:true};
const movie={tmdb_id:1,title:'One',year:2001,folder:'One (2001)',folder_final:true,imdb_id:null,list_count:2,trending:true,popular:false,recommended:true,recommended_by:3};

test('query sends only disabled sources and the first page revision', () => {
  assert.equal(discoveryParams({q:'x',sort:'rank',offset:25,limit:25,...ALL_SOURCES,revision:4}).toString(),'sort=rank&offset=25&limit=25&q=x&revision=4');
  assert.equal(discoveryParams({lists:false,trending:true,popular:false}).toString(),'sort=title&offset=0&limit=25&lists=false&popular=false');
});
test('badges name every source of a deduplicated candidate', () => {
  assert.deepEqual(sourceBadges(movie),['2 lists','Trending','Recommended by 3 library movies']);
  assert.deepEqual(sourceBadges({...movie,list_count:1,trending:false,popular:true,recommended_by:1}),['1 list','Popular','Recommended']);
  assert.deepEqual(sourceBadges({...movie,list_count:0,trending:false,recommended:false}),[]);
});
test('freshness covers never, running, per-source ages and staleness', () => {
  const feed={revision:2,refreshed_at:1000,trending_at:1000,popular_at:400,recommendations_at:null,stale:false,refresh:null};
  assert.equal(ageLabel(null,5),'never');
  assert.equal(ageLabel(1000,1030),'just now');
  assert.equal(ageLabel(1000,1000+7200),'2 h ago');
  assert.equal(ageLabel(0,2*86_400),'2 days ago');
  assert.equal(freshnessLabel(feed,1000+120),'Suggestions refreshed 2 min ago (Trending 2 min ago, popular 12 min ago, recommended never).');
  assert.match(freshnessLabel({...feed,stale:true},90_000),/more than a day old/);
  assert.match(freshnessLabel({...feed,revision:0,refreshed_at:null},0),/not been fetched yet/);
  const running={...feed,refresh:{id:'a',status:'running'}};
  assert.equal(refreshActive(running),true);
  assert.match(freshnessLabel(running,0),/^Refreshing/);
  assert.equal(refreshActive({refresh:{id:'a',status:'failed'}}),false);
  assert.equal(refreshActive(null),false);
});
test('the defaults preview lists every setting that will apply', () => {
  assert.deepEqual(defaultsPreview(defaults).map(r=>[r.label,r.value]),[
    ['Root folder','/films'],['Quality profile','HD'],['Monitoring','Monitored'],['Minimum availability','Announced'],
    ['Tags','kids, 4k'],['Search','Search for each added movie'],
  ]);
  const unmonitored={...defaults,monitored:false,tags:[],rootPath:undefined,profileName:undefined};
  assert.deepEqual(defaultsPreview(unmonitored).map(r=>r.value),['Not chosen','Not chosen','Not monitored','Announced','None','No search']);
  assert.equal(canSearch(unmonitored),false);
});
test('batches carry the revision, deduplicated tags and search only when it can apply', () => {
  const picked=[{tmdb_id:1,title:'One',year:2001,folder:'x'}];
  assert.deepEqual(batchFor('add',picked,7,defaults),{action:'add',movies:[{tmdb_id:1,title:'One',year:2001}],revision:7,root_folder_id:8,quality_profile_id:9,minimum_availability:'announced',monitored:true,tags:[3,5],search_on_add:true});
  assert.equal(batchFor('add',picked,7,{...defaults,monitored:false}).search_on_add,false);
  assert.equal(batchFor('add',picked,7,{...defaults,search:false}).search_on_add,false);
  assert.equal(batchFor('add',picked,7,{...defaults,root:null}),null);
  assert.equal(batchFor('add',picked,7,{...defaults,rootPath:undefined}),null);
  assert.deepEqual(batchFor('exclude',picked,0,{...defaults,root:null}),{action:'exclude',movies:[{tmdb_id:1,title:'One',year:2001}],revision:0});
  assert.equal(batchFor('exclude',[],0,defaults),null);
  assert.equal(batchFor('exclude',Array(26).fill(picked[0]),0,defaults),null);
});
test('posters use the shared artwork route', () => {
  assert.equal(posterPath(603),'/api/v1/artwork/movie/603/poster');
});
