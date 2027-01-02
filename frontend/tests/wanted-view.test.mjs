import test from 'node:test';
import assert from 'node:assert/strict';
import {defaultOptions,sortChoices,wantedQuery,episodeLabel,formatDate,lastSearchLabel,searchBody,seasonPackGroups,selectedIds,receiptSummary,retainVisible,sameWantedWork,cutoffLabel,monitoredLabel,availabilityLabel} from '../src/lib/wanted-view.ts';
import { showTimesIn } from '../src/lib/instant.ts';
// Fixed zone and preferences: these labels follow the saved display settings now.
process.env.TZ = 'UTC';
showTimesIn({locale:'en-GB',time_zone:'UTC',date_style:'medium',time_style:'twenty_four'});

const episode={target:{media_type:'episode',id:7},series_id:1,series_title:'Harbor',series_monitored:true,series_type:'standard',season:1,season_monitored:true,number:2,absolute_episode_number:14,scene_season_number:null,scene_episode_number:null,scene_absolute_episode_number:null,title:'Pilot',monitored:true,effective_monitored:true,air_date:null,air_date_utc:'2020-01-01T00:00:00Z',aired_end_at:1577838600,last_search_time:null,last_search_source:null,profile_id:1,file:null,cutoff:null};

test('defaults differ by domain and match the server',()=>{
  assert.deepEqual(defaultOptions('tv'),{limit:50,offset:0,monitored:'monitored',sort:'air_date',direction:'asc',availability:'all'});
  assert.equal(defaultOptions('movies').sort,'title');
});

test('sort choices only include server-supported keys',()=>{
  assert.deepEqual(sortChoices('tv','missing').map(c=>c.value),['air_date','series_title','last_search']);
  assert.deepEqual(sortChoices('movies','cutoff').map(c=>c.value),['title','year','in_cinemas','digital_release','physical_release','last_search','quality']);
  for(const domain of ['tv','movies'])for(const kind of ['missing','cutoff'])assert.ok(sortChoices(domain,kind).some(c=>c.value==='last_search'&&c.label==='Last searched'));
  assert.ok(sortChoices('tv','cutoff').some(c=>c.value==='quality'));
  assert.ok(!sortChoices('movies','missing').some(c=>c.value==='quality'||c.value==='air_date'));
});

test('query strings never send inapplicable keys and clamp bounds',()=>{
  assert.equal(wantedQuery('tv','missing',{...defaultOptions('tv'),availability:'available'}),'limit=50&offset=0&monitored=monitored&sort=air_date&direction=asc');
  assert.equal(wantedQuery('movies','missing',{...defaultOptions('movies'),availability:'unavailable'}),'limit=50&offset=0&monitored=monitored&sort=title&direction=asc&availability=unavailable');
  assert.equal(new URLSearchParams(wantedQuery('movies','cutoff',{...defaultOptions('movies'),availability:'available'})).has('availability'),false);
  const q=new URLSearchParams(wantedQuery('tv','missing',{...defaultOptions('tv'),limit:1000,offset:-5,sort:'quality'}));
  assert.deepEqual([q.get('limit'),q.get('offset'),q.get('sort')],['100','0','air_date']);
});

test('episode labels preserve specials, anime absolute and scene numbering',()=>{
  assert.equal(episodeLabel(episode),'S01E02');
  assert.equal(episodeLabel({...episode,season:0,number:3}),'Special 3');
  assert.equal(episodeLabel({...episode,series_type:'anime'}),'S01E02 · absolute 14');
  assert.equal(episodeLabel({...episode,scene_season_number:2,scene_episode_number:5}),'S01E02 · scene S02E05');
});

test('dates render as UTC days and unknown stays unknown',()=>{
  assert.equal(formatDate('2020-01-01T23:30:00Z'),'1 Jan 2020');
  assert.equal(formatDate('2020-01-01 23:30:00'),'1 Jan 2020');
  assert.equal(formatDate(null),'Unknown');
  assert.equal(formatDate('garbage'),'Unknown');
});

test('labels explain monitoring, cutoff and availability facts',()=>{
  assert.equal(monitoredLabel({...episode,effective_monitored:false,series_monitored:false}),'Series unmonitored');
  assert.equal(monitoredLabel({...episode,effective_monitored:false,monitored:false}),'Episode unmonitored');
  assert.equal(cutoffLabel({...episode,file:{id:1,path:'/x',quality_id:4,quality_name:'HDTV-720p'},cutoff:{profile_id:1,quality_rank:1,threshold_rank:2,basis:'first_allowed'}}),'HDTV-720p (rank 1 below 2, upgrades disabled)');
  assert.equal(availabilityLabel({availability:'unavailable',minimum_availability:'released'}),'Not yet available (released)');
  // An unset minimum counts as released, so it is named like one.
  assert.equal(availabilityLabel({availability:'unavailable',minimum_availability:null}),'Not yet available (released)');
});

test('search bodies and selections are canonical',()=>{
  assert.deepEqual(selectedIds(new Set([9,2,-1,2.5,4])),[2,4,9]);
  const body=searchBody('r',"missing",{kind:'ids',ids:[1]},{id:'i',revision:3},{kind:'default'});
  assert.deepEqual(body,{request_id:'r',kind:'missing',selection:{kind:'ids',ids:[1]},indexer_id:'i',indexer_revision:3,client_selection:{kind:'default'},priority:'normal'});
  assert.deepEqual([...retainVisible(new Set([1,2,3]),[2,3,4])],[2,3]);
});

test('the same work keeps its identity so a discarded request cannot be admitted twice',()=>{
  const body=searchBody('first',"missing",{kind:'ids',ids:[1]},{id:'i',revision:3},{kind:'default'});
  const again=searchBody('second',"missing",{kind:'ids',ids:[1]},{id:'i',revision:3},{kind:'default'});
  assert.equal(sameWantedWork(body,again),true);
  assert.equal(sameWantedWork(body,{...again,request_id:'first'}),true);
  assert.equal(sameWantedWork(body,{...again,selection:{kind:'ids',ids:[2]}}),false);
  assert.equal(sameWantedWork(body,{...again,indexer_id:'other'}),false);
  assert.equal(sameWantedWork(body,{...again,client_selection:{kind:'explicit',provider_id:'c',provider_revision:1}}),false);
  assert.equal(sameWantedWork(body,{...again,kind:'cutoff'}),false);
});

test('receipt summaries state counts and replay honestly',()=>{
  assert.equal(receiptSummary({request_id:'r',media_type:'tv',kind:'missing',replayed:false,matched:3,skipped_active:1,admitted:2,commands:[]}),'Queued 2 episodes for automatic search; 3 matched; 1 skipped because a search is already active.');
  assert.equal(receiptSummary({request_id:'r',media_type:'movies',kind:'cutoff',replayed:true,matched:null,skipped_active:null,admitted:1,commands:[]}),'Earlier identical request read back: 1 movie already queued for search.');
});

test('held titles are reported apart from active searches, also on replay',()=>{
  const receipt={request_id:'r',media_type:'tv',kind:'missing',replayed:false,matched:1,skipped_active:0,skipped_held:2,deferred:0,admitted:1,commands:[]};
  assert.equal(receiptSummary(receipt),'Queued 1 episode for automatic search; 1 matched. 2 episodes not searched because a download already covers them.');
  assert.equal(receiptSummary({...receipt,media_type:'movies',replayed:true,skipped_held:1}),'Earlier identical request read back: 1 movie already queued for search. 1 movie not searched because a download already covers it.');
});

test('last search labels distinguish never, native and imported facts',()=>{
  assert.equal(lastSearchLabel(episode),'Never searched');
  assert.equal(lastSearchLabel({...episode,last_search_time:'2023-11-14T22:13:20Z',last_search_source:'native'}),'14 Nov 2023, 22:13:20');
  assert.equal(lastSearchLabel({...episode,last_search_time:'2024-01-01T00:00:00Z',last_search_source:'imported'}),'1 Jan 2024, 00:00:00 (imported)');
  assert.equal(lastSearchLabel({...episode,last_search_time:'garbage',last_search_source:'native'}),'Never searched');
  assert.equal(new URLSearchParams(wantedQuery('movies','cutoff',{...defaultOptions('movies'),sort:'last_search',direction:'desc'})).get('sort'),'last_search');
});

test('saved Wanted filters retain only valid options for this list and restart on page one', async () => {
  const {savedWantedOptions, defaultOptions} = await import('../src/lib/wanted-view.ts');
  const options = {...defaultOptions('movies'), availability:'available', direction:'desc'};
  const raw = JSON.stringify({...options, offset:100, selection:[1,2], request_id:'previous'});
  assert.deepEqual(savedWantedOptions(raw,'movies','missing'),options);
  assert.equal(savedWantedOptions(raw,'tv','missing'),null);
  assert.equal(savedWantedOptions(raw,'movies','cutoff'),null);
  for(const invalid of ['{', '[]', 'null', JSON.stringify({...options,limit:1}), JSON.stringify({...options,sort:'quality'})])
    assert.equal(savedWantedOptions(invalid,'movies','missing'),null);
});

test('deferred work remains visible on replay', () => {
  for (const replayed of [false, true]) {
    assert.match(receiptSummary({media_type:'movies',replayed,matched:1024,admitted:1024,skipped_active:0,deferred:166}), /166 deferred.*Search all again/);
  }
});

test('all-indexer search bodies omit indexer_id and season-pack grouping detects multi-episode seasons', () => {
  const allBody = searchBody('r-all', 'missing', { kind: 'all', monitored: 'monitored' }, null, { kind: 'default' });
  assert.equal('indexer_id' in allBody, false);
  assert.equal('indexer_revision' in allBody, false);
  assert.deepEqual(allBody.selection, { kind: 'all', monitored: 'monitored' });

  const items = [
    { ...episode, target: { media_type: 'episode', id: 10 }, series_id: 1, series_title: 'Harbor', season: 1, number: 1 },
    { ...episode, target: { media_type: 'episode', id: 11 }, series_id: 1, series_title: 'Harbor', season: 1, number: 2 },
    { ...episode, target: { media_type: 'episode', id: 12 }, series_id: 1, series_title: 'Harbor', season: 0, number: 1 },
    { ...episode, target: { media_type: 'episode', id: 13 }, series_id: 1, series_title: 'Harbor', season: 0, number: 2 },
    { ...episode, target: { media_type: 'episode', id: 20 }, series_id: 2, series_title: 'Beacon', season: 2, number: 1 },
  ];
  // Specials (season 0) and single-episode seasons are excluded; 2+ episodes in season >= 1 are grouped.
  assert.deepEqual(seasonPackGroups(items, new Set([10, 11, 12, 13, 20])), [
    { seriesId: 1, seriesTitle: 'Harbor', season: 1, episodeIds: [10, 11] },
  ]);
  assert.deepEqual(seasonPackGroups(items, new Set([10, 20])), []);
});
