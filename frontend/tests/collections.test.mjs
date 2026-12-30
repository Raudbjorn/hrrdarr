import test from 'node:test';
import assert from 'node:assert/strict';
import {policyComplete,draftOf,policyPatch,draftDirty,monitorPatch,libraryMonitorPatch,toggleId,listQuery,pageCount,countsLabel,lastSyncLabel,policySummary,isActive,isTerminal,statusText,refreshSummary,searchRequestText,pendingSearchesLabel,searchesOutstanding,visibleSelection,nextSearchPollDelay,SEARCH_POLL_MIN_MS,SEARCH_POLL_MAX_MS,PAGE_SIZE} from '../src/lib/collections-view.ts';
import { showTimesIn } from '../src/lib/instant.ts';
import { bulkPolicyPatch, movieTrailers } from '../src/lib/collections-view.ts';

test('movie trailer links only use positive numeric TMDB identities on the fixed host',()=>{
  assert.equal(movieTrailers(201),'https://www.themoviedb.org/movie/201/videos');
  for(const id of [null,0,-1,1.5,Number.MAX_SAFE_INTEGER+1,'//other.test','201?redirect=evil'])
    assert.equal(movieTrailers(id),null);
});

test('bulk policy preserves untouched fields and separates movie and collection monitoring',()=>{
  assert.deepEqual(bulkPolicyPatch({}),{});
  assert.deepEqual(bulkPolicyPatch({monitor_movies:false,search_on_add:false}),{monitor_movies:false,search_on_add:false});
  const changes={monitored:false,monitor_movies:true,quality_profile_id:4,root_folder_id:2,minimum_availability:'released',search_on_add:true};
  assert.deepEqual(bulkPolicyPatch(changes),changes);
  assert.deepEqual(bulkPolicyPatch({monitored:undefined,quality_profile_id:undefined,root_folder_id:2}),{root_folder_id:2});
});
// Fixed zone and preferences: these labels follow the saved display settings now.
process.env.TZ = 'UTC';
showTimesIn({locale:'en-GB',time_zone:'UTC',date_style:'medium',time_style:'twenty_four'});

const base={id:1,tmdb_id:7,title:'Saga',overview:null,monitored:false,search_on_add:false,quality_profile_id:null,root_folder_id:null,root_folder_path:null,minimum_availability:null,tag_ids:[],last_info_sync:null,movie_count:3,library_movie_count:1,missing_movie_count:2,movies:[]};
const full={...base,quality_profile_id:4,root_folder_id:2,root_folder_path:'/m',minimum_availability:'released',tag_ids:[5,3],search_on_add:true};

test('policy completeness mirrors the server rule',()=>{
  assert.equal(policyComplete(base),false);
  assert.equal(policyComplete({...full,minimum_availability:null}),false);
  assert.equal(policyComplete({...full,root_folder_id:null}),false);
  assert.equal(policyComplete(full),true);
});
test('draft round trip and patch building',()=>{
  const d=draftOf(full);
  assert.deepEqual(d,{qualityProfileId:'4',rootFolderId:'2',minimumAvailability:'released',searchOnAdd:true,tagIds:[3,5]});
  assert.deepEqual(policyPatch(d),{quality_profile_id:4,root_folder_id:2,minimum_availability:'released',search_on_add:true,tag_ids:[3,5]});
  assert.deepEqual(policyPatch(draftOf(base)),{quality_profile_id:null,root_folder_id:null,minimum_availability:null,search_on_add:false,tag_ids:[]});
  assert.equal(policyPatch({...d,minimumAvailability:'bogus',qualityProfileId:'x'}).minimum_availability,null);
  assert.equal(policyPatch({...d,qualityProfileId:'x'}).quality_profile_id,null);
  assert.deepEqual(policyPatch({...d,tagIds:[5,5,3]}).tag_ids,[3,5]);
});
test('dirty detection ignores tag order and duplicates',()=>{
  const d=draftOf(full);
  assert.equal(draftDirty(d,full),false);
  assert.equal(draftDirty({...d,tagIds:[5,3,3]},full),false);
  assert.equal(draftDirty({...d,tagIds:[3]},full),true);
  assert.equal(draftDirty({...d,searchOnAdd:false},full),true);
  assert.equal(draftDirty({...d,rootFolderId:''},full),true);
});
test('one-shot patches',()=>{
  assert.deepEqual(monitorPatch(true),{monitored:true});
  assert.deepEqual(libraryMonitorPatch(false),{monitor_movies:false});
});
test('toggleId adds sorted and removes',()=>{
  assert.deepEqual(toggleId([3,1],2,true),[1,2,3]);
  assert.deepEqual(toggleId([1,2],1,false),[2]);
  assert.deepEqual(toggleId([1,2],2,true),[1,2]);
});
test('list query and paging',()=>{
  assert.deepEqual(listQuery('all','  ',0),{limit:PAGE_SIZE,offset:0});
  assert.deepEqual(listQuery('monitored',' saga ',2),{limit:PAGE_SIZE,offset:2*PAGE_SIZE,monitored:true,q:'saga'});
  assert.equal(listQuery('unmonitored','',-3).offset,0);
  assert.equal(listQuery('unmonitored','',0).monitored,false);
  assert.equal(listQuery('all','x'.repeat(500),0).q.length,100);
  assert.equal(pageCount(0),1);assert.equal(pageCount(26),2);assert.equal(pageCount(25),1);
});
test('labels',()=>{
  // A known member is not proof that the list is complete.
  assert.equal(countsLabel({...base,graph_complete:false}),'Members not loaded yet');
  assert.match(countsLabel({...base,graph_complete:true,refresh_failed:true}),/^Member refresh failed/);
  assert.equal(countsLabel({...base,graph_complete:true}),'1 of 3 in library, 2 missing');
  assert.equal(lastSyncLabel(null),'Never synced');
  assert.equal(lastSyncLabel('garbage'),'Never synced');
  assert.equal(lastSyncLabel('2026-10-18T12:34:56Z'),'Synced 18 Oct 2026, 12:34:56');
  const names=new Map([[4,'HD']]);
  assert.equal(policySummary(base,names),'No policy configured');
  assert.equal(policySummary(full,names),'HD · /m · Released · search on add · 2 tags');
  assert.match(policySummary({...full,root_folder_id:null,root_folder_path:null,tag_ids:[]},new Map()),/profile 4 · no root folder .*\(incomplete\)$/);
});
test('refresh command status text',()=>{
  const cmd={id:'a',name:'refresh_collections',origin:'api',attempts:1,created_at:1,started_at:null,completed_at:null,error_code:null,collections_checked:1,collections_failed:0,movies_added:2,searches_requested:0,searches_pending:0};
  for(const s of ['queued','running','retry_wait'])assert.equal(isActive(s),true,s);
  for(const s of ['succeeded','failed','cancelled'])assert.equal(isTerminal(s),true,s);
  assert.equal(statusText('retry_wait'),'Waiting to retry');
  assert.equal(refreshSummary({...cmd,status:'running'}),'Refresh running.');
  assert.equal(refreshSummary({...cmd,status:'succeeded'}),'Refresh succeeded: 1 collection checked, 0 failed, 2 movies added.');
  // Reasoning: searches are now durable intents; the summary reports requested work and how much is unfinished.
  assert.match(refreshSummary({...cmd,status:'succeeded',searches_requested:2,searches_pending:1}),/, 2 searches requested \(1 not finished\)\.$/);
  assert.match(refreshSummary({...cmd,status:'succeeded',searches_requested:1,searches_pending:0}),/, 1 search requested \(0 not finished\)\.$/);
  assert.match(refreshSummary({...cmd,status:'failed',error_code:'metadata_unavailable'}),/Refresh failed: .* Error: metadata_unavailable\.$/);
});
test('search-on-add intent states are explained',()=>{
  const req={status:'pending',skip_reason:null,error_code:null,next_attempt_at:0,active_searches:0};
  assert.equal(searchRequestText(null),'');
  assert.equal(searchRequestText(req),'search queued');
  assert.equal(searchRequestText({...req,error_code:'no_search_indexer'}),'search waiting: no enabled movie indexer has automatic search; retrying automatically');
  assert.equal(searchRequestText({...req,error_code:'command_history_full'}),'search waiting: the command queue has no room for background searches; retrying automatically');
  assert.equal(searchRequestText({...req,error_code:'metadata_pending'}),'search waiting: fetching movie details first; retrying automatically');
  assert.equal(searchRequestText({...req,error_code:'metadata_refresh_failed'}),'search waiting: movie details could not be refreshed; retrying automatically');
  assert.equal(searchRequestText({...req,error_code:'something_new'}),'search waiting: something_new; retrying automatically');
  assert.equal(searchRequestText({...req,status:'admitted',next_attempt_at:null,active_searches:2}),'searching (2 indexers)');
  assert.equal(searchRequestText({...req,status:'admitted',next_attempt_at:null}),'search done');
  assert.equal(searchRequestText({...req,status:'skipped',skip_reason:'excluded',next_attempt_at:null}),'search skipped (movie excluded)');
  assert.equal(searchRequestText({...req,status:'skipped',skip_reason:'metadata_unavailable',next_attempt_at:null}),'search skipped (movie details unavailable)');
  assert.equal(pendingSearchesLabel({searches_pending:1}),'1 search-on-add search not finished');
  assert.equal(pendingSearchesLabel({searches_pending:3}),'3 search-on-add searches not finished');
});
test('search progress polling runs only while work is outstanding and backs off within bounds',()=>{
  assert.equal(searchesOutstanding(null,[]),false);
  assert.equal(searchesOutstanding({searches_pending:0},[{searches_pending:0}]),false);
  assert.equal(searchesOutstanding({searches_pending:1},[]),true);
  assert.equal(searchesOutstanding(null,[{searches_pending:0},{searches_pending:2}]),true);
  const delays=[SEARCH_POLL_MIN_MS];
  for(let i=0;i<8;i++)delays.push(nextSearchPollDelay(delays.at(-1)));
  assert.deepEqual(delays.slice(0,5),[2000,4000,8000,16000,30000]);
  assert.ok(delays.every(d=>d>=SEARCH_POLL_MIN_MS&&d<=SEARCH_POLL_MAX_MS));
  assert.equal(nextSearchPollDelay(0),4000);
});
test('list replacement, including search-progress polls, keeps only visible selections',()=>{
  // A poll under the Monitored filter can drop a row another client unmonitored; its id must not
  // stay selected, or a bulk action would re-monitor the hidden collection.
  assert.deepEqual(visibleSelection([1,2,3],[{id:1},{id:3},{id:4}]),[1,3]);
  assert.deepEqual(visibleSelection([2],[]),[]);
  assert.deepEqual(visibleSelection([],[{id:1}]),[]);
});

// ---- Collection detail (#122): progress, ratings, titles, artwork and the exclusion editor ----
import {MEMBER_STATES,memberStateText,downloadedPercent,progressLabel,ratingsLabel,titleLines,artworkSrc,exclusionInput,exclusionAction} from '../src/lib/collections-view.ts';

const progress={total:6,in_library:2,monitored:1,downloaded:1,no_file:1,excluded:1,announced:1,available:1,unknown:1};
test('progress states partition the total and label only present states',()=>{
  assert.equal(MEMBER_STATES.reduce((n,s)=>n+progress[s],0),progress.total);
  assert.equal(progressLabel(progress),'1 of 6 downloaded · 1 in library, no file · 1 available to add · 1 announced · 1 release unknown · 1 excluded');
  assert.equal(progressLabel({...progress,no_file:0,available:0,announced:0,unknown:0,excluded:0,total:1}),'1 of 1 downloaded');
  assert.equal(downloadedPercent(progress),17);
  assert.equal(downloadedPercent({downloaded:0,total:0}),0);
  assert.equal(downloadedPercent({downloaded:9,total:3}),100);
  assert.equal(memberStateText('no_file'),'In library, no file');
});
test('ratings name sources and scale percent sources',()=>{
  assert.equal(ratingsLabel([]),'');
  assert.equal(ratingsLabel([{source:'tmdb',value:7.46,votes:1200,rating_type:'user'},{source:'rotten_tomatoes',value:91,votes:0,rating_type:'critic'},{source:'custom',value:5,votes:1,rating_type:null}]),
    'TMDb 7.5 (1,200 votes) · Rotten Tomatoes 91% · custom 5.0 (1 vote)');
});
test('translated title leads and the original title is kept',()=>{
  assert.deepEqual(titleLines({title:'Arc One',translated_title:'Boginn eitt',original_title:'Arco Uno'}),{primary:'Boginn eitt',secondary:['Arc One','Original title: Arco Uno']});
  assert.deepEqual(titleLines({title:'Arc One',translated_title:null,original_title:'Arc One'}),{primary:'Arc One',secondary:[]});
  assert.deepEqual(titleLines({title:'Arc',translated_title:null,original_title:null}),{primary:'Arc',secondary:[]});
});
test('only same-origin artwork routes become image sources',()=>{
  assert.equal(artworkSrc('/api/v1/artwork/movie/201/poster'),'/api/v1/artwork/movie/201/poster');
  assert.equal(artworkSrc('/api/v1/artwork/person/7/headshot'),'/api/v1/artwork/person/7/headshot');
  assert.equal(artworkSrc('/api/v1/artwork/series/101/poster'),'/api/v1/artwork/series/101/poster');
  for(const bad of [null,undefined,'','https://image.tmdb.org/t/p/x.jpg','//evil/api/v1/artwork/movie/1/poster','/api/v1/artwork/movie/0/poster','/api/v1/artwork/movie/1/../x','javascript:alert(1)'])
    assert.equal(artworkSrc(bad),null,String(bad));
});
test('exclusion editor actions follow the member exclusion',()=>{
  const m={tmdb_id:204,title:' Arc Four ',year:2030,exclusion:null};
  assert.deepEqual(exclusionInput(m),{media_type:'movies',external_id:204,title:'Arc Four',year:2030});
  assert.deepEqual(exclusionInput({...m,year:null}),{media_type:'movies',external_id:204,title:'Arc Four'});
  assert.equal(exclusionInput({...m,tmdb_id:null}),null);
  assert.equal(exclusionInput({...m,title:'  '}),null);
  assert.deepEqual(exclusionAction(m),{kind:'add'});
  assert.deepEqual(exclusionAction({...m,exclusion:{list_exclusion_id:9,imported:true}}),{kind:'remove',id:9});
  assert.deepEqual(exclusionAction({...m,exclusion:{list_exclusion_id:null,imported:true}}),{kind:'imported'});
  assert.deepEqual(exclusionAction({...m,tmdb_id:null}),{kind:'none'});
});
