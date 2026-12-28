import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {blankDraft,draftFromList,buildInput,legacyAiringNote} from '../src/lib/import-list-draft.ts';

// Settings a saved list lacks are filled from schema defaults when it is opened. An edit must not
// submit them while they still hold those defaults: the server then keeps its own behaviour, which
// for an AniList list saved before the airing filters existed is "import every airing status".
const field=(over)=>({name:'x',label:'X',kind:'text',required:false,secret:false,help:'',default:null,options:[],discontinued_options:[],min:null,max:null,max_length:512,...over});
const AIRING=[['airing_finished',true],['airing_releasing',true],['airing_not_yet_released',false],['airing_cancelled',false],['airing_hiatus',false]];
const anilist={implementation:'anilist',label:'AniList',description:'',domains:['tv'],default_interval_minutes:720,min_interval_minutes:720,fields:[
  field({name:'username',label:'Username',required:true,max_length:64}),
  field({name:'status',label:'Status',kind:'select',options:['all','current','multiple'],default:'current'}),
  field({name:'import_current',label:'Import watching',kind:'boolean',default:true}),
  ...AIRING.map(([name,value])=>field({name,label:name,kind:'boolean',default:value})),
]};
const saved=(settings)=>({id:'11111111-1111-4111-8111-111111111111',name:'Anime',implementation:'anilist',media_type:'tv',enabled:true,enable_automatic_add:false,search_on_add:false,monitor:'all',quality_profile_id:null,root_folder_id:null,minimum_availability:null,series_type:'standard',season_folder:true,interval_minutes:720,tag_ids:[],revision:3,settings,secrets_configured:[],last_sync_at:null,last_success_at:null,last_error:null,created_at:1,updated_at:1});
const legacy=()=>saved({username:'alice',status:'current'});
const airingKeys=(settings)=>Object.keys(settings).filter(k=>k.startsWith('airing_')).sort();

test('an unchanged edit of a legacy AniList list submits no airing settings',()=>{
  const d=draftFromList(legacy(),anilist);
  // The form still shows the defaults it filled in.
  assert.equal(d.settings.airing_finished,true);assert.equal(d.settings.airing_hiatus,false);
  d.name='Renamed';
  const r=buildInput(d,anilist);
  assert.equal(r.ok,true,r.error);
  assert.deepEqual(airingKeys(r.data.settings),[]);
  // Settings the list was saved with are still submitted.
  assert.equal(r.data.settings.username,'alice');assert.equal(r.data.settings.status,'current');
  // Other settings the list lacked and the edit left at their defaults are omitted too.
  assert.equal('import_current' in r.data.settings,false);
  assert.match(legacyAiringNote(d,anilist),/saved before airing filters existed/);
});

test('changing one airing filter submits that filter; the server fills the rest as shown',()=>{
  const d=draftFromList(legacy(),anilist);
  d.settings.airing_hiatus=true;
  const r=buildInput(d,anilist);
  assert.equal(r.ok,true,r.error);
  // Submitting any airing key opts the list into filtering. The server fills the others with the
  // same defaults the form displayed, so the saved filters are exactly what the user saw.
  assert.deepEqual(r.data.settings.airing_hiatus,true);
  assert.deepEqual(airingKeys(r.data.settings),['airing_hiatus']);
  assert.equal(legacyAiringNote(d,anilist),'');
  // Changing it back to its default is no change at all.
  d.settings.airing_hiatus=false;
  assert.deepEqual(airingKeys(buildInput(d,anilist).data.settings),[]);
});

test('lists that already have the settings, and new lists, submit every setting',()=>{
  const explicit=Object.fromEntries([['username','alice'],['status','current'],['import_current',true],...AIRING]);
  const d=draftFromList(saved(explicit),anilist);
  assert.deepEqual(d.defaulted,{});
  const r=buildInput(d,anilist);
  assert.deepEqual(airingKeys(r.data.settings),AIRING.map(([n])=>n).sort());
  assert.equal(legacyAiringNote(d,anilist),'');
  const fresh=blankDraft(anilist);fresh.settings.username='bob';fresh.enableAutomaticAdd=false;
  const created=buildInput(fresh,anilist);
  assert.equal(created.ok,true,created.error);
  assert.deepEqual(airingKeys(created.data.settings),AIRING.map(([n])=>n).sort());
  assert.equal(legacyAiringNote(fresh,anilist),'');
});

test('a still-defaulted setting is validated with its value but left to the server',()=>{
  // Cross-field checks see the filled-in value; only the request omits it.
  const d=draftFromList(saved({username:'alice'}),anilist);
  const r=buildInput(d,anilist);
  assert.equal(r.ok,true,r.error);
  assert.deepEqual(Object.keys(r.data.settings),['username']);
});

test('the panel shows the legacy airing note',()=>{
  const panel=readFileSync(new URL('../src/lib/ImportListsPanel.svelte',import.meta.url),'utf8');
  assert.match(panel,/legacyAiringNote\(draft,impl\)/);
});
