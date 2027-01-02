import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {activeNavHref,parseHash,hashFor,libraryHash,scanHash,slugHash,permalinkHash,titleSlug,matchesTitleSlug,VIEW_IDS,VIEW_PATHS,SETTINGS_SECTIONS,UNAVAILABLE_SECTIONS,MAX_DISPLAY_LENGTH,MAX_HASH_LENGTH} from '../src/lib/routes.ts';

// Movie discovery is addressable independently of the current library.
// System status is a directly addressable view, separate from health diagnostics.
// The four system destinations share diagnostics data and have distinct deep links.
// TV lookup language is distinct from local metadata consumers.
// Tasks has its own System route so sign-in can restore an interrupted command.
// Setup is addressable so it can be run again from Settings.
// Reasoning (#908): split #/settings/indexers and #/settings/downloadclients into dedicated
// views while retaining #/settings/providers as a compatibility alias.
const EXPECTED_VIEWS=['setup','tasks','events','logs','update-logs','updates','discover','metadatasource','library','statistics','ui','status','health','backup','providers','indexers','download-clients','activity','blocklist','rss','qualities','profiles','naming','import-existing','custom-formats','tags','media-management','general','history','wanted-missing','wanted-cutoff','calendar','collections','autotagging','notifications','metadata','import-lists'];

test('table covers exactly the existing views',()=>{
  assert.deepEqual([...VIEW_IDS].sort(),[...EXPECTED_VIEWS].sort());
  assert.equal(hashFor('tasks'),'#/system/tasks');
  assert.equal(hashFor('indexers'),'#/settings/indexers');
  assert.equal(hashFor('download-clients'),'#/settings/downloadclients');
  assert.equal(hashFor('providers'),'#/settings/providers');
  assert.deepEqual(parseHash('#/settings/indexers'),{kind:'view',view:'indexers'});
  assert.deepEqual(parseHash('#/settings/downloadclients'),{kind:'view',view:'download-clients'});
  assert.deepEqual(parseHash('#/settings/providers'),{kind:'view',view:'providers'});
});

test('every view round-trips and has a unique path',()=>{
  const paths=new Set();
  for(const view of VIEW_IDS){
    assert.deepEqual(parseHash(hashFor(view)),{kind:'view',view},view);
    paths.add(VIEW_PATHS[view]);
  }
  assert.equal(paths.size,VIEW_IDS.length);
  assert.equal(hashFor('library'),'#/');
});

test('an import root needs a library and a positive safe folder ID',()=>{
  for(const domain of ['tv','movies']) {
    assert.deepEqual(parseHash(`#/add/import/${domain}/7`),{kind:'import-root',domain,id:7});
  }
  for(const path of ['7','radio/7','tv/0','movies/01','movies/9007199254740992','tv%2F7','tv/7/8']) {
    assert.equal(parseHash('#/add/import/'+path).kind,'not-found',path);
  }
});

test('wanted routes use the reference paths',()=>{
  assert.deepEqual(parseHash('#/wanted/missing'),{kind:'view',view:'wanted-missing'});
  assert.deepEqual(parseHash('#/wanted/cutoffunmet'),{kind:'view',view:'wanted-cutoff'});
  assert.equal(parseHash('#/wanted/cutoff').kind,'not-found');
});

test('calendar route uses the reference path',()=>{
  assert.deepEqual(parseHash('#/calendar'),{kind:'view',view:'calendar'});
  assert.deepEqual(parseHash('#/calendar/'),{kind:'view',view:'calendar'});
  assert.deepEqual(parseHash('#/collections'),{kind:'view',view:'collections'});
  assert.deepEqual(parseHash('#/settings/autotagging'),{kind:'view',view:'autotagging'});
  assert.equal(parseHash('#/calendar/month').kind,'not-found');
});

test('empty hashes map to library',()=>{
  for(const h of ['','#','#/','/']) assert.deepEqual(parseHash(h),{kind:'view',view:'library'},h);
});

test('settings index with and without trailing slash',()=>{
  for(const h of ['#/settings','#/settings/','#/settings?x=1']) assert.deepEqual(parseHash(h),{kind:'settings-index'},h);
});

test('normalization: trailing slash, query, case sensitivity',()=>{
  assert.deepEqual(parseHash('#/settings/tags/'),{kind:'view',view:'tags'});
  assert.deepEqual(parseHash('#/activity/queue?page=2'),{kind:'view',view:'activity'});
  assert.equal(parseHash('#/Settings/Tags').kind,'not-found');
  assert.equal(parseHash('#/settings//tags').kind,'not-found');
  assert.equal(parseHash('#/settings%2Ftags').kind,'not-found');
  assert.deepEqual(parseHash('#/settings/%74ags'),{kind:'view',view:'tags'});
});

test('deep links retain the domain, safe ID or receipt identity without segment injection',()=>{
  for(const [domain,path] of [['tv','tv/series'],['movies','movies']]) {
    assert.deepEqual(parseHash(`#/${path}`),{kind:'collection',domain});
    assert.deepEqual(parseHash(`#/${path}/%31`),{kind:'detail',domain,id:1});
    assert.deepEqual(parseHash(`#/add/${domain}`),{kind:'add',domain});
    for(const invalid of ['0','01','-1','1.0','1e2','9007199254740992','1%2F2','1%00','1/2']) {
      assert.equal(parseHash(`#/${path}/${invalid}`).kind,'not-found',invalid);
    }
  }
  const id='2c4c6bd4-f9e4-4cf9-836c-4af99fe19da7';
  assert.deepEqual(parseHash(`#/activity/queue/receipts/${id}`),{kind:'receipt',id});
  for(const invalid of ['1',id+'a',id.replace('-',''),id+'%2Fmore','not-a-receipt']) {
    assert.equal(parseHash(`#/activity/queue/receipts/${invalid}`).kind,'not-found');
  }
});

test('a downloaded-folder scan has an address in its own library',()=>{
  const id='2c4c6bd4-f9e4-4cf9-836c-4af99fe19da7';
  assert.equal(scanHash('tv',id),`#/tv/series/scans/${id}`);
  for(const domain of ['tv','movies']) assert.deepEqual(parseHash(scanHash(domain,id)),{kind:'scan',domain,id});
  for(const invalid of ['1',id+'a',id+'%2Fmore','']) assert.equal(parseHash(`#/movies/scans/${invalid}`).kind,'not-found',invalid);
});

test('unknown paths are not-found with a display path',()=>{
  assert.deepEqual(parseHash('#/nope'),{kind:'not-found',path:'/nope'});
  assert.deepEqual(parseHash('#/settings/nope/deeper'),{kind:'not-found',path:'/settings/nope/deeper'});
});

test('overlong hashes are rejected and display is bounded',()=>{
  const r=parseHash('#/'+'a'.repeat(MAX_HASH_LENGTH*4));
  assert.equal(r.kind,'not-found');
  assert.ok(Array.from(r.path).length<=MAX_DISPLAY_LENGTH+1);
  assert.equal(parseHash('#'+'/a'.repeat(MAX_HASH_LENGTH)).kind,'not-found');
  const long=parseHash('#/'+'b'.repeat(200));
  assert.equal(long.kind,'not-found');
  assert.ok(Array.from(long.path).length<=MAX_DISPLAY_LENGTH+1);
});

test('malformed percent-encoding does not throw',()=>{
  for(const h of ['#/%E0%A4%A','#/%','#/settings/%zz','#/%C0%AF']){
    let r;assert.doesNotThrow(()=>{r=parseHash(h);},h);
    assert.equal(r.kind,'not-found',h);
  }
});

test('script-looking and control characters are shown only as bounded text',()=>{
  const r=parseHash('#/%3Cscript%3Ealert(1)%3C%2Fscript%3E');
  assert.equal(r.kind,'not-found');
  assert.ok(r.path.length<=MAX_DISPLAY_LENGTH+1);
  const c=parseHash('#/a%00b%0Ac%1Bd%E2%80%AEe');
  assert.equal(c.kind,'not-found');
  assert.doesNotMatch(c.path,/[\u0000-\u001f\u007f-\u009f‮]/);
  assert.equal(parseHash('#/<img src=x onerror=alert(1)>').kind,'not-found');
});

test('non-string input is treated as empty',()=>{
  assert.deepEqual(parseHash(undefined),{kind:'view',view:'library'});
});

test('settings index lists only implemented views and no unavailable section',()=>{
  assert.ok(SETTINGS_SECTIONS.length>0);
  const seen=new Set();
  for(const s of SETTINGS_SECTIONS){
    assert.ok(VIEW_IDS.includes(s.view),s.view);
    assert.ok(VIEW_PATHS[s.view].startsWith('/settings/'),s.view);
    assert.equal(seen.has(s.view),false);seen.add(s.view);
  }
  // Backup has a system route; import lists has its own settings route.
  // The local metadata writer is now a navigable settings section.
  assert.deepEqual(parseHash('#/settings/metadata'),{kind:'view',view:'metadata'});
  assert.ok(SETTINGS_SECTIONS.some(s=>s.view==='metadata'&&s.label==='Metadata'));
  assert.ok(SETTINGS_SECTIONS.some(s=>s.view==='indexers'&&s.label==='Indexers'));
  assert.ok(SETTINGS_SECTIONS.some(s=>s.view==='download-clients'&&s.label==='Download clients'));
  assert.equal(SETTINGS_SECTIONS.some(s=>s.view==='providers'),false);
  // Logs and updates moved to System. Settings must not advertise broken routes.
  assert.deepEqual(UNAVAILABLE_SECTIONS,[]);
  for(const [name,path] of [['events','events'],['logs','logs/files'],['update-logs','logs/files/update'],['updates','updates']]){
    assert.equal(hashFor(name),'#/system/'+path);
  }
  const labels=SETTINGS_SECTIONS.map(s=>s.label.toLowerCase());
  for(const name of UNAVAILABLE_SECTIONS) assert.equal(labels.includes(name.toLowerCase()),false,name);
  for(const bad of ['importlists','backup','updates','logs']) assert.equal(parseHash(`#/settings/${bad}`).kind,'not-found',bad);
});

test('components render path as text and link real anchors',()=>{
  const nf=readFileSync(new URL('../src/lib/NotFound.svelte',import.meta.url),'utf8');
  const si=readFileSync(new URL('../src/lib/SettingsIndex.svelte',import.meta.url),'utf8');
  assert.doesNotMatch(nf+si,/\{@html/);
  assert.match(si,/<a href=\{hashFor\(section\.view\)\}>/);
  assert.match(si,/(?:aria-label="Settings sections"|aria-label=\{tr\("Settings sections"\)\})/);
});

test('slug routes parse series and movie slugs while keeping reserved and invalid segments rejected',()=>{
  assert.deepEqual(parseHash('#/series/breaking-bad'),{kind:'detail-slug',domain:'tv',slug:'breaking-bad'});
  assert.deepEqual(parseHash('#/series/24'),{kind:'detail-slug',domain:'tv',slug:'24'});
  assert.deepEqual(parseHash('#/movies/the-matrix'),{kind:'detail-slug',domain:'movies',slug:'the-matrix'});
  assert.deepEqual(parseHash('#/movies/2001-a-space-odyssey'),{kind:'detail-slug',domain:'movies',slug:'2001-a-space-odyssey'});
  assert.equal(parseHash('#/series/scans').kind,'not-found');
  assert.equal(parseHash('#/movies/scans').kind,'not-found');
  assert.equal(parseHash('#/series/Bad-Case').kind,'not-found');
  assert.equal(parseHash('#/movies/1e2').kind,'not-found');
  assert.equal(slugHash('tv','breaking-bad'),'#/series/breaking-bad');
  assert.equal(slugHash('movies','the-matrix'),'#/movies/the-matrix');
  assert.equal(titleSlug("Bob's Burgers & Fries",123),'bobs-burgers-and-fries');
  assert.equal(titleSlug('日本語',456),'456');
  assert.equal(matchesTitleSlug({media_type:'tv',title:'Breaking Bad',year:2008,tvdb_id:81189},'breaking-bad'),true);
  assert.equal(matchesTitleSlug({media_type:'movies',title:'The Matrix',year:1999,tmdb_id:603},'the-matrix-1999'),true);
  assert.equal(matchesTitleSlug({media_type:'movies',title:'The Matrix',year:1999,tmdb_id:603},'dune'),false);
});

test('permalinkHash round-trips numeric, non-ASCII, and reserved titles without misrouting',()=>{
  const cases=[
    {item:{id:7,media_type:'movies',title:'1917',year:2019,tmdb_id:530915},expected:'#/movies/movie-1917',slug:'movie-1917'},
    {item:{id:8,media_type:'movies',title:'300',year:2006,tmdb_id:1271},expected:'#/movies/movie-300',slug:'movie-300'},
    {item:{id:9,media_type:'movies',title:'日本語',year:2021,tmdb_id:456},expected:'#/movies/movie-456',slug:'movie-456'},
    {item:{id:10,media_type:'movies',title:'Scans',year:2020,tmdb_id:789},expected:'#/movies/scans-2020',slug:'scans-2020'},
    {item:{id:11,media_type:'movies',title:'Scans',year:null,tmdb_id:790},expected:'#/movies/movie-scans',slug:'movie-scans'},
    {item:{id:12,media_type:'tv',title:'Scans',year:null,tvdb_id:791},expected:'#/series/series-scans',slug:'series-scans'},
    {item:{id:13,media_type:'movies',title:'1e2',year:null,tmdb_id:792},expected:'#/movies/movie-1e2',slug:'movie-1e2'},
    {item:{id:1,media_type:'tv',title:'Breaking Bad',year:2008,tvdb_id:81189},expected:'#/series/breaking-bad',slug:'breaking-bad'},
    {item:{id:2,media_type:'tv',title:'24',year:2001,tvdb_id:76290},expected:'#/series/24',slug:'24'},
    {item:{id:3,media_type:'movies',title:'The Matrix',year:1999,tmdb_id:603},expected:'#/movies/the-matrix',slug:'the-matrix'},
  ];
  for(const {item,expected,slug} of cases){
    const hash=permalinkHash(item);
    assert.equal(hash,expected);
    assert.deepEqual(parseHash(hash),{kind:'detail-slug',domain:item.media_type,slug});
    assert.equal(matchesTitleSlug(item,slug),true);
  }
  const noIdNonAscii={id:14,media_type:'movies',title:'日本語',year:null,tmdb_id:null};
  assert.equal(permalinkHash(noIdNonAscii),libraryHash('movies',14));
  assert.deepEqual(parseHash(permalinkHash(noIdNonAscii)),{kind:'detail',domain:'movies',id:14});
});

test('activeNavHref retains aria-current target for detail-slug routes alongside numeric detail routes',()=>{
  assert.equal(activeNavHref(parseHash('#/series/breaking-bad')),libraryHash('tv'));
  assert.equal(activeNavHref(parseHash('#/movies/the-matrix')),libraryHash('movies'));
  assert.equal(activeNavHref(parseHash('#/tv/series/12')),libraryHash('tv'));
  assert.equal(activeNavHref(parseHash('#/movies/12')),libraryHash('movies'));
  assert.equal(activeNavHref(parseHash('#/add/tv')),'#/add/tv');
  assert.equal(activeNavHref(parseHash('#/settings')),'#/settings');
  assert.equal(activeNavHref(parseHash('#/activity/queue/receipts/2c4c6bd4-f9e4-4cf9-836c-4af99fe19da7')),hashFor('activity'));
  assert.equal(activeNavHref(parseHash('#/add/import/tv/7'),'#/add/import/tv/7'),'#/add/import/tv/7');
  assert.equal(activeNavHref(parseHash('#/does-not-exist')),'');
});
