import test from 'node:test';
import assert from 'node:assert/strict';
import {buildHistoryQuery,emptyHistoryForm,describeEvent,describeHistoryPage,describeHistoryFailure,formatCustomFormatScore,pageNavigation,NOT_RECORDED,HISTORY_NOTES} from '../src/lib/history-view.ts';
import {getHistory} from '../src/lib/api.ts';
import {showTimesIn} from '../src/lib/instant.ts';

const form=over=>({...emptyHistoryForm(),...over});
const built=over=>buildHistoryQuery(form(over));
const errors=over=>{const r=built(over);assert.equal(r.ok,false);return r.errors.join(' | ');};

test('empty form uses default limit and offset',()=>{
  const r=built({});assert.equal(r.ok,true);
  assert.deepEqual(r.query,{limit:50,offset:0});assert.equal(r.search,'limit=50&offset=0');
});
const zone=time_zone=>showTimesIn({locale:'en',time_zone,date_style:'medium',time_style:'locale'});
test('dates cover whole days in the saved time zone',()=>{
  zone('Europe/Berlin');
  const r=built({from:'2026-03-29',to:'2026-03-29'});assert.equal(r.ok,true);
  // Clocks go forward on this day, so it has 23 hours.
  assert.deepEqual([r.query.from,r.query.to],['2026-03-29T00:00:00+01:00','2026-03-30T00:00:00+02:00']);
  assert.ok(!r.search.includes('+0'));
  zone('UTC');
  assert.equal(built({from:'2026-01-02'}).query.to,undefined);
});
test('invalid and reversed dates are rejected',()=>{
  assert.match(errors({from:'2026-02-30'}),/From must be a date/);
  assert.match(errors({to:'yesterday'}),/To must be a date/);
  assert.match(errors({from:'2026-01-03',to:'2026-01-02'}),/later than To/);
});
test('season requires series; zero season is allowed with series',()=>{
  assert.match(errors({season:'1'}),/Season requires a series/);
  const r=built({seriesId:'3',season:'0'});assert.equal(r.ok,true);assert.equal(r.query.season,0);
  assert.match(errors({seriesId:'3',season:'-1'}),/Season/);
});
test('movie and TV selectors cannot be combined',()=>{
  for(const tv of [{episodeId:'1'},{seriesId:'1'},{seriesId:'1',season:'1'}])assert.match(errors({movieId:'2',...tv}),/Movie ID cannot be combined/);
  assert.match(errors({movieId:'2',mediaType:'tv'}),/media type TV/);
  assert.match(errors({episodeId:'2',mediaType:'movies'}),/cannot be combined with media type Movies/);
  assert.match(errors({seriesId:'2',mediaType:'movies'}),/media type Movies/);
  assert.equal(built({movieId:'2',mediaType:'movies'}).ok,true);
  assert.equal(built({episodeId:'2',seriesId:'1',season:'1',mediaType:'tv'}).ok,true);
});
test('a blank-looking invalid selector still counts as a conflicting selector',()=>{
  assert.match(errors({movieId:'5',episodeId:'abc'}),/must be a positive whole number/);
});
test('ids must be positive safe integers',()=>{
  for(const bad of ['0','-1','1.5','abc','9007199254740993','1e3'])assert.match(errors({movieId:bad}),/Movie ID/);
});
test('limit and offset bounds',()=>{
  assert.equal(built({limit:'1',offset:'0'}).ok,true);assert.equal(built({limit:'100',offset:'10000'}).ok,true);
  for(const l of ['0','101','-1','x','1.5'])assert.match(errors({limit:l}),/Limit/);
  for(const o of ['10001','-1','x'])assert.match(errors({offset:o}),/Offset/);
});
test('multiple errors are all reported',()=>{
  const r=built({season:'1',limit:'0',from:'nope'});assert.equal(r.ok,false);assert.equal(r.errors.length,3);
});

const source=over=>({origin:'source_snapshot',id:{application:'sonarr',fingerprint:'f'.repeat(8),source_id:7},event_type:'file_renamed',source_event_type:6,
  target:{media_type:'episode',id:5},occurred_at:'2026-01-02T03:04:05.1Z',source_title:null,download_id:null,quality:null,languages:null,target_name:undefined,...over});
const native=over=>({origin:'native_import',id:'op-1',event_type:'file_imported',target:{media_type:'movie',id:5},file:{media_type:'movies',id:5},
  source:'/in/a.mkv',destination:'/lib/a.mkv',size_bytes:123,sha256:'ab'.repeat(32),imported_at:'2026-01-02T03:04:05Z',...over});

test('native events render paths, size, hash and domain-qualified ids',()=>{
  const v=describeEvent(native());
  assert.equal(v.origin,'native_import');assert.equal(v.domain,'Movies');assert.equal(v.target,'Movie 5');
  const f=Object.fromEntries(v.facts.map(x=>[x.label,x.value]));
  assert.equal(f['Size'],'123 B');assert.equal(f['Historical file'],'Movies file 5');assert.equal(f['Destination path (as recorded)'],'/lib/a.mkv');
  assert.equal(v.sourceEventType,null);assert.deepEqual(v.warnings,[]);
});
test('equal numeric ids never merge targets or keys across domains',()=>{
  const tv=describeEvent(native({target:{media_type:'episode',id:5},file:{media_type:'tv',id:5}}));
  const mv=describeEvent(native({id:'op-2'}));
  assert.equal(tv.target,'Episode 5');assert.equal(mv.target,'Movie 5');
  const a=describeEvent(source()),b=describeEvent(source({id:{application:'radarr',fingerprint:'f'.repeat(8),source_id:7},target:{media_type:'movie',id:5}}));
  assert.notEqual(a.key,b.key);
});
test('mismatched native file domain is flagged',()=>{
  assert.equal(describeEvent(native({file:{media_type:'tv',id:5}})).warnings.length,1);
});
test('source events have no paths and show not recorded for null facts',()=>{
  const v=describeEvent(source());
  assert.equal(v.origin,'source_snapshot');assert.match(v.originLabel,/Sonarr/);
  const labels=v.facts.map(f=>f.label).join('|');
  assert.ok(!/path|SHA|Size \(bytes\)/i.test(labels.replace('Paths, size, hash, local import time','')));
  for(const l of ['Source title','Download ID','Quality','Languages'])assert.equal(v.facts.find(f=>f.label===l).value,NOT_RECORDED);
});
test('source facts render when present, including empty language list',()=>{
  const v=describeEvent(source({source_title:'T',download_id:'D1',quality:{quality_id:7,revision:{version:2,real:1,is_repack:true}},languages:[1,2]}));
  const f=Object.fromEntries(v.facts.map(x=>[x.label,x.value]));
  assert.equal(f['Source title'],'T');assert.equal(f['Quality'],'Quality ID 7, revision v2, real 1, repack');assert.equal(f['Languages'],'ID 1, ID 2');
  assert.equal(describeEvent(source({languages:[]})).facts.find(x=>x.label==='Languages').value,'none');
  assert.match(describeEvent(source({quality:{quality_id:3,revision:null}})).facts.find(x=>x.label==='Quality').value,/revision not recorded/);
});
test('source code 6 is a rename for TV and a deletion for movies; semantic type and code both shown',()=>{
  const tv=describeEvent(source());
  assert.equal(tv.eventLabel,'File renamed');assert.equal(tv.sourceEventType,'6');assert.match(tv.sourceCodeNote,/rename for TV/);
  const mv=describeEvent(source({id:{application:'radarr',fingerprint:'abcd1234',source_id:8},event_type:'file_deleted',target:{media_type:'movie',id:9}}));
  assert.equal(mv.eventLabel,'File deleted');assert.equal(mv.sourceEventType,'6');assert.match(mv.sourceCodeNote,/deletion for movies/);
  assert.equal(describeEvent(source({source_event_type:1,event_type:'grabbed'})).sourceCodeNote,null);
});
const receipt=over=>({origin:'native_grab',receipt_id:'r1',client_id:'c1',client_revision:1,target:{media_type:'episode',id:5},hash:'h1',title:'Harbor.S01E05',
  command_id:null,policy_revision:null,observed_at:'2026-01-02T03:04:05Z',failed_at:null,indexer:'Indexer',client:null,
  target_name:{title:'Harbor',year:null,episodes:[{season:1,number:5,title:null}]},...over});
test('release columns distinguish missing evidence from an empty format match',()=>{
  const release_facts={quality:'WEBDL-1080p',languages:['English','French'],custom_formats:['HDR','Atmos'],release_group:'Crew'};
  const movie=describeEvent(receipt({target:{media_type:'movie',id:5},release_facts}));
  assert.deepEqual(movie.columns.map(f=>f.value),['WEBDL-1080p','English, French','HDR, Atmos','Crew']);
  assert.equal(describeEvent(receipt({release_facts:{...release_facts,custom_formats:[]}})).columns[2].value,'none');
  assert.ok(describeEvent(source()).columns.every(f=>!f.recorded));
});
test('only eligible native grabs carry the exact failure receipt for their domain',()=>{
  const grab=receipt({command_id:'refresh',policy_revision:3,can_mark_failed:true});
  for(const [media_type,target] of [['tv',grab.target],['movies',{media_type:'movie',id:5}]]){
    assert.deepEqual(describeEvent({...grab,target}).markFailed,{
      receipt_id:'r1',provider_id:'c1',provider_revision:1,media_type,target,command_id:'refresh',policy_revision:3,title:grab.title
    });
  }
  for(const event of [source({event_type:'grabbed'}),{...grab,origin:'native_failure'},{...grab,command_id:null},{...grab,can_mark_failed:false}]){
    assert.equal(describeEvent(event).markFailed,null);
  }
});
test('grabs, failures and blocked imports name the release, its source and the reason',()=>{
  const facts=v=>Object.fromEntries(v.facts.map(x=>[x.label,x.value]));
  const grab=describeEvent(receipt());
  assert.equal(grab.eventLabel,'Release grabbed');assert.equal(grab.target,'Harbor · S01E05');
  assert.equal(facts(grab)['Release'],'Harbor.S01E05');assert.equal(facts(grab)['Indexer'],'Indexer');assert.equal(facts(grab)['Download client'],'Deleted client');
  const failure=describeEvent(receipt({origin:'native_failure',failed_at:'2026-01-02T04:00:00Z'}));
  assert.equal(failure.eventLabel,'Download failed');assert.equal(failure.time,'2026-01-02T04:00:00Z');
  const blocked=describeEvent(receipt({origin:'native_blocked',blocked_at:'2026-01-02T05:00:00Z',error_code:'quality_rejected',reasons:['hc021_x','not_quality_upgrade']}));
  assert.equal(blocked.eventLabel,'Import blocked');assert.equal(facts(blocked)['Reason'],'This release would not improve quality');
  assert.equal(new Set([grab,failure,blocked].map(v=>v.key)).size,3);
  assert.equal(describeEvent(receipt({target_name:null})).target,'Episode 5 (no longer in the library)');
});
test('retained actions show both paths or the ignore reason without offering a retry',()=>{
  const action={version:1,title:'Harbor',target:{media_type:'episode',id:5},target_name:null,occurred_at:'2026-01-02T04:00:00Z'};
  const items=[
    {...action,origin:'native_rename',id:1,folder:false,old_path:'/old.mkv',new_path:'/new.mkv'},
    {...action,origin:'native_ignored',id:2,release_title:'Harbor.S01E05',download_id:'dl',reason:'Ignored by user'},
  ];
  const page=describeHistoryPage({items,total:2,limit:50,offset:0});
  assert.equal(page.kind,'ready');
  const [rename,ignored]=page.view.events;
  assert.deepEqual(rename.facts.map(f=>f.value),['Harbor','/old.mkv','/new.mkv']);
  assert.equal(ignored.facts.find(f=>f.label==='Reason').value,'Ignored by user');
  assert.equal(ignored.markFailed,null);
});
test('page view validates shape and computes range and navigation',()=>{
  const ok=describeHistoryPage({items:[native(),source()],total:120,limit:50,offset:50});
  assert.equal(ok.kind,'ready');assert.equal(ok.view.rangeLabel,'Showing 51–52 of 120');
  assert.equal(ok.view.prevOffset,0);assert.equal(ok.view.nextOffset,100);
  assert.equal(describeHistoryPage({items:[],total:0,limit:50,offset:0}).view.rangeLabel,'No events');
  for(const bad of [null,{},{items:[{origin:'x',target:{media_type:'movie',id:1}}],total:1,limit:1,offset:0},{items:[],total:-1,limit:1,offset:0},
    {items:[{...native(),target:{media_type:'series',id:1}}],total:1,limit:1,offset:0}])
    assert.equal(describeHistoryPage(bad).kind,'error');
});
test('pagination stops at the offset cap',()=>{
  assert.deepEqual(pageNavigation(30000,100,9900),{prevOffset:9800,nextOffset:10000,beyondOffsetCap:false});
  assert.deepEqual(pageNavigation(30000,100,10000),{prevOffset:9900,nextOffset:null,beyondOffsetCap:true});
  assert.deepEqual(pageNavigation(10,50,0),{prevOffset:null,nextOffset:null,beyondOffsetCap:false});
});
test('error codes map to retry advice',()=>{
  const bad=describeHistoryFailure({error:'bad',code:'invalid_history_query',status:400});
  assert.equal(bad.retryable,false);assert.equal(bad.code,'invalid_history_query');assert.match(bad.advice,/Change the filters/);
  const big=describeHistoryFailure({error:'big',code:'history_response_limit',status:413});
  assert.equal(big.retryable,false);assert.match(big.advice,/Narrow/);
  const slow=describeHistoryFailure({error:'slow',code:'history_timeout',status:503});
  assert.equal(slow.retryable,true);assert.match(slow.advice,/five-second/);
  const ise=describeHistoryFailure({error:'x',code:'internal',status:500});
  assert.equal(ise.retryable,true);assert.equal(ise.status,500);
  const net=describeHistoryFailure({error:'timeout'});
  assert.equal(net.code,'unknown');assert.equal(net.retryable,true);
});
test('limits wording states commit semantics, path caveat and non-snapshot paging',()=>{
  const text=HISTORY_NOTES.join(' ');
  assert.match(text,/joined the library/);assert.match(text,/only while it is blocked/);assert.match(text,/cleanup/);assert.match(text,/currently exists/);assert.match(text,/not a frozen snapshot/);
});
test('getHistory sends a GET with encoded plus and surfaces envelope codes',async()=>{
  const old=globalThis.fetch,calls=[];
  try{
    globalThis.fetch=async(path,options)=>{calls.push({path,options});return new Response(JSON.stringify({error:{code:'history_timeout',message:'slow'}}),{status:503});};
    const q={limit:50,offset:0,from:'2026-01-02T00:00:00+02:00'};
    const r=await getHistory(q);
    assert.match(calls[0].path,/^\/api\/v1\/history\?/);assert.match(calls[0].path,/%2B02%3A00/);
    assert.equal(calls[0].options.method,undefined);assert.equal(calls[0].options.body,undefined);
    assert.equal(r.ok,false);assert.equal(r.code,'history_timeout');assert.equal(r.status,503);
    await getHistory();assert.equal(calls[1].path,'/api/v1/history');
  }finally{globalThis.fetch=old;}
});
test('history view extracts custom format scores and native_grab mark-failed context',()=>{
  assert.equal(formatCustomFormatScore(null),NOT_RECORDED);
  assert.equal(formatCustomFormatScore(0),'0');
  assert.equal(formatCustomFormatScore(45),'+45');
  assert.equal(formatCustomFormatScore(-10),'-10');
  const grab=describeEvent(receipt({command_id:'cmd-1',policy_revision:3,can_mark_failed:true,custom_format_score:45,custom_formats:['WEB-DL',{id:2,name:'x265'}]}));
  assert.equal(grab.customFormatScore,45);
  assert.deepEqual(grab.customFormats,['WEB-DL','x265']);
  assert.deepEqual(grab.markFailed,{receipt_id:'r1',provider_id:'c1',provider_revision:1,media_type:'tv',target:{media_type:'episode',id:5},command_id:'cmd-1',policy_revision:3,title:'Harbor.S01E05'});
  const failed=describeEvent(receipt({origin:'native_failure',failed_at:'2026-01-02T04:00:00Z'}));
  assert.equal(failed.markFailed,null);
});
